// SPDX-License-Identifier: LGPL-3.0-or-later
//! `winit` 0.30 window + input loop for the GPU client.
//!
//! The owners below are split by responsibility; `window.rs` keeps the shared
//! import surface, `GpuApp` itself and the module wiring.

// ---- module tree ----
mod assets;
mod camera;
mod claims;
mod frame;
mod gpu;
mod handler;
mod hud;
mod input;
mod lifecycle;
mod lod_requests;
mod modsync;
mod multiplayer;
mod persistence;
mod portal;
mod screens;
mod settings;
mod singleplayer;
mod staging;
mod text_input;
mod title;
mod ui_action;
mod voice;
#[cfg(test)]
mod tests;

// ---- shared import surface (re-globbed by every owner module) ----
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use crate::world_facts;
use megu_client::audio_out::AudioCmd;
use megu_client::audio_qol::{
    check_tool_durability_warning, ToolDurability, ZoomState, DEFAULT_ZOOM_SMOOTHING_RATE,
};
use megu_client::friend_client::{FriendGuestBridge, FriendHostEvent, FriendHostSession};
use megu_client::friends_store::{
    format_sas_code, load_or_create_identity, parse_sas_code, verify_sas_code,
    FriendShareMode as StoreShareMode, FriendsStore,
};
use megu_client::integrated;
use megu_client::protocol::{
    decode_item_stack_components, encode_item_stack_components, encode_slot_stack,
    ItemStackComponents, NbtValue, WireReader,
};
use megu_client::render::{FrameBudgetGovernor, RenderConfig, ThrottleStage};
use megu_client::server_list::{ServerEntry, ServerListStore};
use megu_client::settings::CloudMode;
use megu_client::settings::{
    normalize_input_name, BoundAction, ClientSettings, CrashReportMode as ClientCrashReportMode,
    DistantHorizon, HostMinimapMode, HostPlayerRadarScope, KeyContext, ParticleLevel,
    QualityPreset, VanillaAction,
};
use megu_client::spatial_audio::{AcousticEnvironment, SpatialAudioPreset, TerrainEchoProbe};
use megu_client::visual_facts;
use megu_client::voice_client::{Vcr1VoiceClient, VoiceClientConfig, VoiceConnectionState};
use megu_client::world::{
    entity_type_registry_name, protocol_767_entity_name, TrackedBlockEntity, TrackedEntity,
};
use megu_client::zsh_command_bar::{is_allowed_chat_character, ZshCommandBar};
use megu_client_mesh::ber_instancing::{
    beacon_beam_yaw, ber_material_slot_specs, build_extended_ber_mesh,
    build_sign_ber_mesh_with_glyphs, classify_vanilla_ber_extended, default_extended_ber_state,
    BeamSection, BerBellMount, BerChestKind, BerDyeColor, BerMaterialRole, VanillaBerExtendedKind,
    VanillaBerExtendedState, VanillaBerFacing, VanillaParticleQuad, VanillaParticleWorld,
    MAX_BEACON_BEAM_SECTIONS, VANILLA_EXTENDED_BER_KINDS,
};
use megu_client_mesh::builtin_shadow_wgsl::{BuiltinShadowQuality, RenderScalePreset};
use megu_client_mesh::entity_aux_visuals::{
    end_crystal_beam_height, end_crystal_beam_quads, guardian_beam_quads,
    lightning_bolt_quads_into, EntityAuxQuad, GUARDIAN_BEAM_DURATION,
};
#[cfg(test)]
use megu_client_mesh::entity_rig::build_entity_rig_mesh_with_mouth_item;
use megu_client_mesh::entity_rig::{
    build_entity_rig_mesh_with_pose, classify_entity_rig_or_fallback, dropped_item_layer_count,
    dropped_item_layer_offsets, dropped_item_pose, dropped_item_seed, entity_rig_orientation,
    rotation_y, translucent_shell_slot, vanilla_cape_angles, EntityPose, EntityRigArchetype,
    EntityRigPose, EntityRigSpec, ARMOR_SLOT_CHEST, ARMOR_SLOT_FEET, ARMOR_SLOT_HEAD,
    ARMOR_SLOT_LEGS, EXPERIENCE_ORB_ENTITY_TYPE_ID, PLAYER_ENTITY_TYPE_ID,
};
use megu_client_mesh::firework_particles::pack_vanilla_particle_light;
use megu_client_mesh::tactile_effects::{
    TactileEffectsConfig, TactileParticle, TactileParticleKind, TactilePreset,
};
use megu_client_mesh::vanilla_plus_3d::{ExtrudedMesh, ExtrudedQuad};
use megu_client_mesh::vanilla_plus_nature::{
    AmbientParticle, AmbientParticleKind, AmbientSeasonSignal, AmbientVfxDirector,
    AmbientVfxPreset, LeafCanopySite, NatureParticle, NatureParticleKind, SeasonAmbienceInput,
    SunbeamCell, VfxBudgetTier, WeatherKind,
};
use megu_client_mesh::vfx_engine::{ParticleDraw, ParticleOrientation, VfxFrameOutput};
use megu_client_mesh::{entity_passes_render_gate, ChunkUploadBudget, SectionCoord};
use megu_core::hash::{Fnv1a64, FNV1A64_OFFSET_BASIS, FNV1A64_PRIME};
use megu_core::math::Mth;
use megu_core::math_opt_foundation::exp_decay_exact;
use megu_core::rev::UiLayer;
use megu_core::sys_metrics::{sample_host_metrics, CpuSampler, HostMetricsSnapshot};
use megu_kernel::debug_chords::{
    build_chunk_border_lines, build_entity_hitbox_lines, finish_gamemode_switcher,
    format_advanced_tooltip_lines, handle_f3_chord, DebugChordAction, DebugChordContext,
    DebugChordState, DebugLine, DebugTarget, F3Chord, GameMode as DebugGameMode, PlayerDebugInfo,
};
use megu_kernel::entity_interp::SkyFogOutput;
use megu_kernel::Aabb;
use megu_proto::claims_wire::{
    ClaimsClientAction, ClaimsS2cMessage, ClaimsUiMetadata, ClaimsWireBatch, ClaimsWireCell,
    WireCostPreview, WireOwnerKind,
};
use megu_proto::frl_e2ee::{parse_friend_id, FriendAllowlist, Frl3GuestToken, Frl3Identity};
use megu_proto::seamless_portal::{
    cross_portal_step, decode_seamless_portal_packet, plan_recursive_portal_views,
    ClosingRiftEffect, EndArrivalComfortCurve, PortalChunkPayload, SeamlessDimTransitionState,
    SeamlessGateSpec, SeamlessPortalPacket, CLOSING_RIFT_SECS, MAX_PORTAL_RECURSION_DEPTH,
    SEAMLESS_PORTAL_CHANNEL,
};
use megu_proto::voice_relay::{VoiceConfigNotice, VoiceGroupKind};
use megu_ui::claims_ui::{
    ClaimChunkCell, ClaimCostPreview, ChunkClaimState, ClaimsUiAction, ClaimsUiState,
    PlayerTrustEntry, TrustPermissions,
};
use megu_ui::container_screen::{
    menu_schema, menu_schema_or_generic, ContainerScreenState, ContainerSlotHotkey, DragState,
    GuiSpace,
    InventorySortState, MenuScreenKind, MenuScreenSchema, MerchantOfferView, PlayerPaperDollView,
    RecipeBookEntry, RecipeBookKind, RecipeBookTab, RecipeBookUiState, SlotDef, SlotKind,
    UiItemStack, WorkstationAction, RECIPE_BOOK_ALL_TAB,
};
use megu_ui::draw::tessellate_draw_list;
use megu_ui::draw::{text_width, UiColor, UiCommand, UiDrawList, UiRect};
use megu_ui::gui_bridge::{lower_bridge_batch_to_draw_list, GuiBridgeBatch};
use megu_ui::hud_widgets::{F3DebugOverlay, ScoreboardEntry};
use megu_ui::magic_hud::LookingAtBlockState;
use megu_ui::mod_manager::BuiltinQolFeature;
use megu_ui::recipe_browser::{
    BrowserTab, DetailMode, ItemEntry, Recipe, RecipeBrowserAction, RecipeBrowserState,
    RecipeCategory, RecipeIndex,
};
use megu_ui::sign_and_chat::SignEditorState;
use megu_ui::state::{invite_code_display, tr, HudNametag, ScoreboardState, TitleOverlayState};
use megu_ui::state::{
    AdvancementFrame, AdvancementNode, AdvancementTab, CloudSetting,
    CrashReportMode as UiCrashReportMode, DisconnectedScreenState, FriendListEntry,
    FriendShareMode as UiShareMode, FriendsScreenState, GpuBackend, LodMode, MinimapMode,
    MultiplayerScreenState, MultiplayerServerEntry, PlayerRadarScope, Screen, UiAction,
    UiInputEvent, UiKey, UiSettings, UiState, VideoPreset, VisualStylePreset, VisualStyleSettings,
    WorldLaunchOptions, KEYBIND_MEGU_CLAIMS, KEYBIND_VOICE_MUTE, KEYBIND_VOICE_MUTE_DEFAULT,
    KEYBIND_VOICE_PTT, KEYBIND_VOICE_PTT_DEFAULT,
};
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{DeviceEvent, DeviceId, ElementState, Ime, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
#[cfg(all(unix, not(target_os = "macos")))]
use winit::platform::wayland::WindowAttributesExtWayland;
#[cfg(all(unix, not(target_os = "macos")))]
use winit::platform::x11::WindowAttributesExtX11;
use winit::window::{CursorGrabMode, Fullscreen, Window, WindowAttributes, WindowId};
use crate::atmosphere::{
    blend_dimension_crossfade, BiomeAtmosphereBlender, CameraFluid, ChunkFadeTracker,
};
use crate::clipboard::{ClipboardOutcome, SystemClipboard};
use crate::entity_appearance::{
    ArmorTrim, EntityAppearanceQuery, EntityArmorTrims, EntityEquipmentSlots, EntityOverlayKind,
    EntityVisualLayers, EquipmentItem, RuntimeEntityAppearanceAtlas,
};
use crate::entity_fx_pass::{entity_overlay, overlay_mix, EntityFxLitGeometry, EntityFxLitLane};
use crate::hdr_tonemap::HdrTonemapConfig;
use crate::held_item_model::HeldItemModelIndex;
use crate::item_visuals_3d::{
    build_winit_window_icon, builtin_entity_mesh, discover_official_builtin_packs,
    merged_end_credits_lines, upgrade_item_icon_atlas_with_3d_block_faces, SpriteRgba,
    BLOCK_THIRD_PERSON_RIGHT_HAND,
};
use crate::live_session::{
    jar_version_ids, ClientInformationOptions, CloudDeckMode, CrosshairPick,
    EntityContactShadowQuad, EntityShadowQuad, LiveSession, LiveStatusEffectView, PlayerMovement,
    PlayerPose, RenderFramePose, SessionPaths, SessionStatus, ViewBobOffsets, CLOUD_SUBWORLD_ID,
};
use crate::panorama_pass::vanilla_panorama_angles_with_speed;
use crate::renderer::{
    build_nested_portal_camera_uniforms, build_portal_camera_uniforms, inventory_paper_doll_light,
    item_frame_map_light, item_frame_map_pose, one_handed_map_pose, request_gpu_device,
    two_handed_map_pose, EntityOutlineTriangle, FirstPersonUseKind,
    FirstPersonViewmodel, GpuRenderer, InventoryPaperDollDraw, InventoryPaperDollVertex,
    LiveMapStageRequest, LiveMapSurfaceKind, MapPoseOp,
    SeamlessPortalPassConfig, ShaderpackAttempt, StainedCasterVertex, ITEM_FRAME_GLOW_MAP_LIGHT,
};
use crate::subworld_sync::SubWorldHelmCmd;
use crate::title_branding::{
    configured_title_jar, resolve_title_jar, title_mod_jars, TitleBrandingAssets,
};
use crate::vanilla_official_extras::{default_skin_for_uuid, VanillaOfficialExtras};
use crate::viewmodel_pass::{
    third_person_held_item_chain, viewmodel_transform_chain_with, ArmModel, HandArm, HandTransform,
    HandTransformChain, HandTransformOp,
};
use crate::{
    detect_display_server_kind, fingerprint_draw_list, preferred_alpha_mode,
    present_mode_for, select_display_presentation_policy, vanilla_mouse_deg_per_px, Camera,
    DisplayPresentationPolicy, GpuCliConfig, MoveInput,
};
use crate::vanilla_i18n_data::VanillaLanguageTable;

// ---- owner re-exports ----
use self::assets::*;
use self::camera::*;
use self::claims::*;
use self::gpu::*;
use self::handler::*;
use self::hud::*;
use self::input::*;
use self::modsync::*;
use self::multiplayer::*;
use self::persistence::*;
use self::portal::*;
use self::screens::container::*;
use self::screens::creative::*;
use self::settings::*;
use self::singleplayer::*;
use self::staging::ber::*;
use self::staging::entity::*;
use self::staging::fx::*;
use self::text_input::*;
use self::title::*;

// ---- crate-visible API preserved from the pre-split single module ----
pub use self::assets::upgrade_ui_item_icon_atlas_with_3d_blocks;
pub use self::camera::CameraController;
pub use self::camera::CameraMode;
pub use self::camera::FovModifierInputs;
pub use self::camera::HurtTilt;
pub use self::camera::resolve_lod_config;
pub use self::hud::banner_pattern_layers_unrendered;
pub use self::input::BoundInputs;
pub use self::input::ModKeybindPress;
pub use self::input::ModKeybindProvider;
pub use self::input::WindowInputEvent;
pub use self::input::WindowInputRouter;
pub use self::modsync::SoftReloadReport;
pub use self::modsync::SoftReloadSummary;
pub use self::modsync::profile_activation_diff_line;
pub use self::modsync::soft_reload_summary_line;
pub use self::portal::PortalWorldView;
pub use self::portal::SeamlessGateCrossing;
pub use self::screens::book::book_hotbar_slot;
pub use self::screens::container::PLAYER_INVENTORY_MENU_ID;
pub use self::screens::container::PLAYER_INVENTORY_SCHEMA;
pub use self::screens::container::decode_merchant_result_slot;
pub(crate) use self::screens::container::decode_stack_component;
pub use self::screens::creative::vanilla_creative_catalog;
pub use self::screens::recipe::RecipeFocus;
pub(crate) use self::settings::configured_resource_pack_stack;
pub use self::text_input::should_send_sign_update;
pub use self::text_input::sign_face_lines;
pub use self::title::MEGU_CONTRIBUTE_URL;
pub use self::title::MEGU_REPORT_URL;
pub use self::title::MEGU_SUPPORT_URL;
pub use self::title::MEGU_WEBSITE_URL;
pub use self::title::apply_megu_default_links;
pub use self::title::menu_panorama_is_visible;
pub use self::title::title_panorama_is_visible;

/// Window title.
pub const WINDOW_TITLE: &str = "Megu 1.21.1";

/// The `ApplicationHandler` `EventLoop::run_app` drives.
pub struct GpuApp {
    config: GpuCliConfig,
    live: Option<LiveSession>,
    rain_wetness: RainWetnessRamp,
    active: Option<ActiveWindow>,
    camera: Camera,
    /// Double-precision eye position matching [`Self::camera`], fed into
    /// [`GpuRenderer::set_camera_precise`] so large world coordinates keep
    /// full sub-block precision in `camera_anchor` / `camera_frac` and the
    /// view matrix instead of jittering at `f32` ulps.
    camera_eye_f64: [f64; 3],
    camera_controller: CameraController,
    /// `LivingEntity.deathTime` in seconds: the window counts from the frame
    /// `is_dead()` latches, capped at the vanilla 20-tick death zoom.
    death_clock_secs: f32,
    spectator_view: Option<SpectatorView>,
    keys: Keys,
    input_router: WindowInputRouter,
    debug_messages: Vec<String>,
    focused: bool,
    occluded: bool,
    scale_factor: f64,
    cursor_grabbed: bool,
    paused: bool,
    show_diagnostics: bool,
    mouse_pos: (i32, i32),
    left_mouse_held: bool,
    right_mouse_held: bool,
    /// Vanilla `Minecraft.missTime` — left-click attack lockout after an air
    /// miss (10 ticks) or while a screen is open (`10_000`).
    miss_time: u32,
    /// Vanilla `Minecraft.rightClickDelay` — the 4-tick gate that spaces
    /// repeated uses while the right button stays held.
    right_click_delay: RightClickDelay,
    /// Fractional 20 Hz accumulator folding the frame clock into
    /// [`RightClickDelay`] ticks and the held-use clock.
    use_repeat_accum: f32,
    /// Seconds the use button has been held — the
    /// `LivingEntity.getTicksUsingItem()` behind the bow-draw FOV row.
    use_hold_secs: f32,
    /// `GameRenderer.bobHurt` tilt the render camera carries this frame.
    hurt_tilt: HurtTilt,
    gui_modifiers: u8,
    gui_left_held: bool,
    gui_right_held: bool,
    last_container_click: Option<(Instant, i16)>,
    /// Fractional scroll accumulators for smooth trackpad deltas
    /// (`MouseHandler.accumulatedScrollX`/`Y`).
    scroll_accum_x: f32,
    scroll_accum_y: f32,
    /// `F3 + H` state the container/inventory slots were last filled with —
    /// a toggle has to re-decorate already-rendered stacks, and the
    /// `state_id` gate alone would keep the old tooltips.
    container_tooltip_advanced: bool,
    screenshot_pending: bool,
    screenshot_sequence: u64,
    /// A latched `Ctrl+A` on a text surface whose model has no caret
    /// (`TextSurface`): the next insert replaces that surface's whole content,
    /// which is the observable half of `EditBox.selectAll`. `None` outside that
    /// window; `consume_select_all` clears it on the next insert and drops it
    /// if focus moved to a different surface.
    text_select_all: Option<TextSurface>,
    container_screen: Option<ContainerScreenState>,
    /// The accepted `megu:mod_menu_open_v1` (`DMO1`) descriptor whose runtime
    /// container screen is up. A mod `MenuType` has no `minecraft:menu` registry
    /// id, so the server opens it by sending its own slot/bar table once — this
    /// is the owned schema the screen and its `DataSlot` bars are driven from.
    dynamic_menu_open: Option<megu_ui::gui_bridge::DynamicMenuOpen>,
    /// `(bar index, fill)` the last `DataSlot` route produced for
    /// [`Self::dynamic_menu_open`] — the observable output of
    /// [`megu_ui::gui_bridge::apply_dynamic_data_slot`], which is the same
    /// `bar_fraction` the painter reads.
    dynamic_menu_bar_fills: Vec<(usize, f32)>,
    /// A runtime menu screen was just created and still needs the session's slot
    /// content replayed into it (the server's `open_screen` state id may already
    /// match, so the pointer-identity/state-id gates would skip the fill).
    dynamic_menu_needs_content: bool,
    container_suspended_for_recipe: bool,
    creative_inventory: Option<megu_ui::creative_screen::CreativeInventoryState>,
    /// Per-frame scratch for the inventory paper doll: the well's viewport,
    /// its orthographic clip matrix and the player rig geometry handed to
    /// [`crate::renderer::GpuRenderer::set_inventory_paper_doll`]. Owned here
    /// so a steady `E`/creative screen reuses one vertex and one index buffer
    /// on the CPU side as well as in the renderer's ring.
    paper_doll_draw: crate::renderer::InventoryPaperDollDraw,
    /// The pointer button currently held on the creative screen, so a drag
    /// keeps being delivered as the same `dragMode` vanilla armed it with.
    creative_drag_button: Option<MouseButton>,
    /// The creative screen's process-wide catalog and label rows were installed.
    creative_assets_installed: bool,
    book_editor: Option<megu_ui::gameplay_screens::BookEditorState>,
    credits_screen: Option<megu_ui::gameplay_screens::EndCreditsState>,
    credits_ack_pending: bool,
    merchant_offer_signature: Option<(u8, u64)>,
    /// Cache key of the recipe-book snapshot synced onto the open container
    /// screen: `(window_id, book ordinal, unlocked, highlighted, inventory,
    /// open/filter flags)`. Rebuilding it walks the whole loaded recipe index, so
    /// it is rebuilt only when one of those inputs changes — including the
    /// book's own open/filter bits, which the toggle mirrors locally.
    recipe_book_signature: Option<(u8, i32, usize, usize, usize, u8)>,
    /// `container_screen` currently holds the client-side window-0 player
    /// inventory opened by `E` (not a server `open_screen`).
    own_inventory_open: bool,
    /// Last `live.dropped_container_clicks` value the container surface was
    /// reconciled against — a bump means a predicted click never reached the
    /// worker and the slots must be restored from authority.
    seen_container_click_drops: u64,
    chat_bar: Option<ZshCommandBar>,
    /// Latest `complete_suggestions` hit for the open chat bar's `/`-input.
    chat_suggestions: Vec<String>,
    /// `command_suggestion` transaction id the last Tab press sent —
    /// replies carrying any other id are stale and ignored.
    pending_suggestion_tx: Option<i32>,
    /// Revision counters already folded into `chat_bar` from the live
    /// session's suggestion/completion mirrors.
    seen_suggestions_rev: u64,
    seen_completions_rev: u64,
    /// Fractional-tick accumulator driving `LiveSession::tick_item_cooldowns`
    /// at 20 Hz from the frame clock.
    cooldown_tick_accum: f32,
    /// Physical Shift state while the chat bar owns the keyboard —
    /// Shift+Tab cycles completions backwards (kept off `keys.down`
    /// so sneak edge tracking stays untouched by chat input).
    chat_shift_held: bool,
    /// Settings as last loaded/saved through `client-app`
    /// (`megu-client.toml` under `--gameDir`, `.` when unset) — the base
    /// `ui_to_client_settings` overlays the UI's mapped keys onto so
    /// file-only fields (shader pack, report endpoint) survive a save.
    persisted_settings: megu_client::settings::ClientSettings,
    /// Bound mod `KeyMapping` presses awaiting the mod bridge, in press order
    /// (bounded by [`MOD_KEYBIND_PRESS_LIMIT`]).
    mod_keybind_presses: Vec<ModKeybindPress>,
    /// Host hook that extracts the `KeyMapping`s the loaded mod JARs register.
    ///
    /// DEBT(mod-keybind-extractor): `mod-adapter-core::extract_jar_key_mappings`
    /// owns the scan, but `mod-adapter-core` is not an edge of this crate — it
    /// is a `mod-suite`-gated dependency of the root crate, and neither
    /// `client-app` nor `client-ui` re-exports it — so the window cannot call
    /// the scanner itself. The seam is this function pointer: whoever adds the
    /// crate edge installs a provider that runs the extractor over
    /// [`title_mod_jars`] and maps `ExtractedModKeyMapping` onto
    /// [`ModKeybindDescriptor`]. Until then no mod binding is registered and the
    /// Controls list simply shows none.
    mod_keybind_provider: Option<ModKeybindProvider>,
    active_shaderpack_path: Option<String>,
    /// `(directional_shadow_gameplay, lazy_catchup_gameplay)` as the running
    /// integrated server last accepted them — `None` until the first apply, so
    /// boot never forwards a command.
    ///
    /// The pair is the forwarding dedup: both toggles also reach a *new* server
    /// through [`Self::apply_integrated_server_env`], and a live session accepts
    /// them through `/megu shadowlight` and `/megu lazycatchup`. An unchanged
    /// value therefore costs one compare, and only a real flip sends a command.
    forwarded_gameplay_toggles: Option<(bool, bool)>,
    /// The live `VCR1` proximity-voice client — `None` in every pure-vanilla
    /// configuration, because nothing constructs one until
    /// `settings.audio.proximity_voice_enabled` is on *and* the server's
    /// `megu:voice_v1` notice plus the game host address are both known.
    /// Dropping it (through [`Self::shutdown_proximity_voice`]) releases the
    /// non-blocking UDP socket and reaps the microphone capture child.
    voice_client: Option<Vcr1VoiceClient>,
    /// `KEYBIND_VOICE_PTT` hold state as of the last press/release — the
    /// `ptt_held` half of `Vcr1VoiceClient::pump`'s microphone gate. Cleared
    /// whenever a screen takes the keyboard or the window loses focus, so a
    /// held key can never leave the microphone open behind a menu.
    voice_ptt_held: bool,
    /// Relay UDP port whose last `Vcr1VoiceClient::connect` failed (or whose
    /// relay refused the auth secret), kept so the frame loop retries once per
    /// backoff window instead of spawning a capture child every frame. Reset on
    /// a settings flip, on session reconnect and on a new notice.
    voice_connect_failed_port: Option<u16>,
    /// The secret of the notice that failed, paired with
    /// [`Self::voice_connect_failed_port`]: a rotated secret is a *new* relay
    /// identity and must be tried immediately, whatever the previous one did.
    voice_connect_failed_secret: Option<[u8; 16]>,
    /// When the recorded failure may be retried; `None` while a failure is
    /// recorded means the lane gave up and waits for a different notice.
    voice_connect_retry_at: Option<Instant>,
    /// Consecutive failed connects (bind error or refused secret) against the
    /// recorded relay identity — see [`VOICE_MAX_FAILED_ATTEMPTS`].
    voice_failed_attempts: u8,
    /// Floor between two connect attempts (`VOICE_MIN_CONNECT_INTERVAL`), so a
    /// churning notice cannot fork a capture child every frame.
    voice_last_connect_at: Option<Instant>,
    /// Decoded voice frames the audio runtime refused (a saturated command ring,
    /// or no mix thread to receive them). Dropped rather than blocking the frame
    /// loop, and counted so the drop is observable instead of silent.
    voice_frames_dropped: u64,
    /// `settings.audio.proximity_voice_enabled` as the *current session* last
    /// saw it — the edge detector that advertises `megu:voice_v1` once when the
    /// player opts in (or when a session attaches while it is already on) and
    /// shuts the client down when they opt back out. Reset on attach, so a new
    /// session is asked for its own notice instead of inheriting the previous
    /// one's.
    voice_enabled_applied: bool,
    /// `true` once this session's `minecraft:register` for `megu:voice_v1` went
    /// out in the play phase. Registration is a play-phase packet, so the
    /// advertise is retried per frame until the connection reaches `Playing`
    /// instead of being fired once and lost during login.
    voice_channel_announced: bool,
    /// Where [`persisted_settings`](Self::persisted_settings) writes.
    settings_path: std::path::PathBuf,
    /// Debounced atomic writer for `persisted_settings` — dirty-only,
    /// byte-compare, temp-file + rename (`SettingsSaveGuard`).
    settings_save_guard: megu_client::settings::SettingsSaveGuard,
    /// OS clipboard backend + in-process fallback (see
    /// [`crate::clipboard`]): `CopyInvite`/`Ctrl+C` writes and `Ctrl+V`
    /// reads land here, degrading to the in-app buffer when no display
    /// or clipboard tool exists.
    clipboard: SystemClipboard,
    /// Last delivered `ModifiersChanged` state — `Ctrl` (and `Cmd` on
    /// macOS) gates the copy/paste chords on text surfaces.
    modifiers: ModifiersState,
    /// Live IME composition state from `Ime::Enabled`/`Preedit`/`Commit`/
    /// `Disabled` — preedit text + clamped cursor byte range plus the
    /// candidate-window anchor rect pushed through
    /// `set_ime_cursor_area`. Reset on disable/focus loss so a stale
    /// composition can never double-insert.
    ime_state: crate::linux_desktop::ImeCompositionState,
    /// Last `set_ime_allowed` pushed to the window: `true` while a text
    /// surface owns typing, `false` during raw WASD gameplay so the IME
    /// can never hijack movement keys.
    ime_allowed: bool,
    /// Platforms that echo `Ime::Commit` again inside the following
    /// `KeyEvent.text` would double-insert; the commit string + instant
    /// is recorded so the keyboard path can swallow the echo.
    last_ime_commit: Option<(String, Instant)>,
    /// Tiling-WM focus/grab recovery policy seeded from the detected
    /// [`crate::linux_desktop::LinuxCompositor`]: focus loss and pointer
    /// exit release the grab cleanly, focus gain / pointer re-entry
    /// re-arm it in the compositor's preferred `CursorGrabMode` order
    /// (Hyprland/Sway/Niri/COSMIC lock first; X11 WMs and Gamescope
    /// confine first).
    tiling_grab_policy: crate::linux_desktop::TilingGrabPolicy,
    /// Last `WindowEvent::DroppedFile` payload, staged for the alpha.4
    /// `DropPayloadClassifier` wiring — recorded plus surfaced as a
    /// localized status notice, never silently executed.
    last_dropped_file: Option<std::path::PathBuf>,
    /// QoL container sorter armed by the `SortInventory` keybind.
    inventory_sort: InventorySortState,
    /// Opt-in inventory helpers (`seamless_qol.auto_replenish` /
    /// `seamless_qol.quick_stack_nearby`) latched by
    /// [`Self::arm_builtin_qol_gates`]. Both stay `false` until the player
    /// opts in, so a vanilla session never sends an extra click.
    inventory_helpers: InventoryHelperGates,
    /// Item name of the selected hotbar stack on the frame it ran out —
    /// the depletion signal [`LiveSession::plan_auto_replenish`] refills.
    /// `None` while nothing waits for a refill.
    depleted_hotbar_item: Option<String>,
    /// Last non-empty selected hotbar stack, so the frame it disappears is
    /// observable. Only maintained while the auto-replenish gate is armed.
    last_hotbar_item: Option<String>,
    /// Latch for the opt-in Shulker/Bundle tooltip peek so toggling it
    /// refreshes the open container's tooltips on the same frame.
    container_tooltip_peek: bool,
    /// Inputs the last workstation selector projection was built from —
    /// `(menu id, window id, slot 0..=2 item ids, recipe count)`. The
    /// stonecutter scan and the loom tag expansion only re-run when this
    /// changes, so an open menu costs one projection per slot edit instead of
    /// one per frame.
    workstation_selector_signature: Option<(u32, u8, [u32; 3], usize)>,
    /// Launcher filesystem paths handed to every `LiveSession` this app
    /// spawns (`--gameDir`/`--assetsDir`/`--assetIndex`/`--version`/
    /// `--resourcePackDir`).
    session_paths: SessionPaths,
    /// Confirmed, non-blocking server-scoped Modrinth synchronization.
    mod_sync_worker: Option<crate::mod_sync_auto::ModSyncWorker>,
    mod_sync_generation: u64,
    shader_options_open: bool,
    /// Exact-candidate missing-dependency resolver; network resolution is
    /// always off-thread and only its result fills the consent UI.
    missing_dep_worker: Option<MissingDependencyConsentWorker>,
    /// Exact resolved candidates backing the visible consent rows. Kept
    /// host-side because the UI deliberately receives only display-safe
    /// fields; approval must reuse these project/version ids rather than
    /// resolving a second, potentially different Modrinth candidate set.
    missing_dep_plan: Option<crate::mod_sync_auto::MissingDependencyConsentPlan>,
    /// Background PLaMo install/translation worker (the model process itself
    /// remains transient inside `mod_translator`).
    plamo_worker: Option<PlamoWorker>,
    /// Foreground transactional download of consent-approved dependencies.
    missing_dep_download_worker: Option<MissingDependencyDownloadWorker>,
    /// Explicit resource-pack stack in bottom-to-top order. Entries are file
    /// names under `resourcepacks/` or official built-in ids; it mirrors
    /// `options.txt` and lets the generated translation pack flip instantly.
    resource_pack_selection: Vec<String>,
    /// Last display locale whose vanilla/lang asset tables were loaded.
    active_ui_locale: String,
    /// Content snapshot used to produce Diff UX #4 counters.
    soft_reload_asset_baseline: Option<SoftReloadAssetSnapshot>,
    /// Singleplayer world currently hosted by this process, when known.
    active_singleplayer_world: Option<String>,
    /// Root fingerprint of the last MSY1 mismatch already surfaced.
    last_mod_sync_root_fp: Option<u64>,
    /// Asset-store bootstrap for cache-only vanilla installs (P1.1).
    vanilla_assets_bootstrap: Option<DeferredVanillaAssetsBootstrap>,
    /// Single serialized background lane for every frame-reachable filesystem
    /// action (see [`DiskJob`]); `None` only when its thread could not start.
    disk_lane: Option<DiskLane>,
    /// A replay save is waiting on the lane's index scan — a second request in
    /// that window would pick the same `replay-<n>` name.
    pending_replay_save: bool,
    /// True after a cache-only asset bootstrap has been requested once.
    vanilla_assets_bootstrap_attempted: bool,
    last_server_address: Option<String>,
    /// Boot-time recipe-browser ingest report (mod JARs + vanilla client
    /// JAR + datapacks); empty when no `--gameDir` was supplied.
    recipe_ingest: crate::recipe_ingest::IngestReport,
    /// CPU-side `item_id → uv` map for `UiCommand::ItemIcon`
    /// tessellation; the RGBA payload is uploaded to the renderer once
    /// and dropped (VRAM owns texels, matching the block atlas).
    item_icon_atlas: megu_ui::draw::ItemIconAtlas,
    /// The atlas pixels as the jar item models baked them. The first-person
    /// hand textures and every re-upload after an opt-in flip read this
    /// snapshot, so the invented isometric icon rewrite can never become the
    /// held item's surface.
    item_icon_atlas_vanilla_rgba: Vec<u8>,
    /// `true` once `item_icon_atlas.rgba` reached the renderer — upload
    /// happens once per asset-bundle build, never per frame.
    item_icon_atlas_uploaded: bool,
    /// `3D Blocks & Skins` value the uploaded icons were staged with, so
    /// flipping the switch re-stages the atlas on the next frame instead of
    /// needing a reload.
    item_icon_atlas_3d_applied: bool,
    /// `player_inventory_state_id` the browser's `inventory` mirror was
    /// last rebuilt from — `-1` forces a first sync.
    recipe_inventory_state: i32,
    /// Hit regions produced by the in-container recipe overlay's last
    /// `render_overlay` call — click/hover routing reads this each frame.
    recipe_overlay_regions: Vec<megu_ui::recipe_browser::RecipeHitRegion>,
    /// Locale the lang ingest currently covers — a language change
    /// re-runs `ingest_lang_into_ui` once so localized item names and
    /// search follow the new display language.
    lang_ingested_locale: String,
    /// Locale the session's subtitle table was loaded for — the latch that
    /// keeps a display-language change from re-reading the lang document on
    /// every unrelated settings apply.
    subtitle_lang_locale: Option<String>,
    /// Locale the UI's full Vanilla `minecraft/lang/<code>.json` table was
    /// last loaded for (`None` until first load or after asset invalidation).
    ui_translations_locale: Option<String>,
    /// The `subtitles.*` rows currently installed on the session, retained so a
    /// session attached after boot is seeded without re-reading the asset.
    subtitle_translations: Option<Arc<HashMap<String, String>>>,
    /// Last-synced `megu:claims_v1` claim state. The overlay is a projection of
    /// this mirror, so S2C deltas that arrive before the player opens the screen
    /// are shown the moment they do.
    claims_mirror: ClaimsMirrorState,
    /// Clean-room runtime `MEGU EDITION` title branding (wordmark +
    /// patched edition strip, merged splash pool) loaded once at boot —
    /// the built-in splash set with no banner when no local client JAR
    /// is discoverable.
    title_branding: TitleBrandingAssets,
    /// Session-deterministic splash pick seed (FNV-1a over the launch
    /// config — never `SystemTime`).
    splash_seed: u64,
    /// Integrated `megu` server guard while a singleplayer world runs.
    singleplayer_server: Option<integrated::SingleplayerServer>,
    /// Friend-relay host session while an invite code is live.
    friend_host: Option<FriendHostSession>,
    /// Friend-relay guest bridge while joined through an invite code.
    friend_bridge: Option<FriendGuestBridge>,
    /// `FRL3` device identity from `<gameDir>/megu-identity.key` — the
    /// 256-bit static key behind the player's `megu-id:`.
    frl_identity: Option<Frl3Identity>,
    /// `megu-friends.toml` mirror: share mode, saved relay, allowlist.
    friends_store: Option<FriendsStore>,
    /// Live `FRL3-FRIEND` host-share worker while Host World Sharing is
    /// on; owns the relay session and the per-guest loopback pipes.
    friend_share: Option<FriendShareWorker>,
    /// The minted 128-bit guest token bound to one friend's allowlist
    /// slot for the current share session; cleared when sharing stops.
    guest_link_grant: Option<GuestLinkGrant>,
    /// `(host megu-id, six-digit SAS)` of the latest friend join, for
    /// the Friends screen's pairing readout.
    friend_join_sas: Option<(String, u32)>,
    /// Background vanilla client-JAR bootstrap (manifest fetch +
    /// SHA-1-verified download) spawned at boot when no local JAR was
    /// found; polled non-blockingly from the event loop.
    vanilla_bootstrap: Option<crate::vanilla_bootstrap::VanillaJarBootstrap>,
    server_blocks_bootstrap: Option<crate::vanilla_bootstrap::VanillaJarBootstrap>,
    /// Verified `blocks_1211.json` the background worker installed, carried
    /// into integrated-server launches so the UI thread never re-downloads it.
    bootstrapped_blocks_json: Option<std::path::PathBuf>,
    /// Human-readable reason the last `blocks_1211.json` bootstrap failed.
    server_blocks_error: Option<String>,
    /// In-flight `start_singleplayer_world` launch worker, polled from
    /// `about_to_wait` — the UI thread never waits on the server spawn.
    pending_singleplayer_launch: Option<PendingSingleplayerLaunch>,
    /// In-flight background world teardown (`LiveSession` + integrated
    /// `SingleplayerServer` graceful save/exit) so Save & Quit returns to the
    /// title screen immediately without stalling the UI thread. Joined before
    /// launching a new singleplayer world or exiting the process.
    pending_world_teardown: Option<std::thread::JoinHandle<()>>,
    /// `true` once the bootstrap was spawned (or deliberately skipped) so
    /// a `Failed` download is not retried on every surface re-creation.
    bootstrap_attempted: bool,
    /// Version id the bootstrap targets — progress/status text.
    bootstrap_version: String,
    /// The exact progress line this app last placed in
    /// `ui.title_status`, so a real `status_line` message is never
    /// overwritten by download progress.
    bootstrap_banner: Option<String>,
    /// Last live `title_revision` applied to `ui.hud.title_overlay`.
    title_seen_rev: u64,
    /// Fractional-tick accumulator driving `TitleOverlayState::tick` at 20/s.
    title_tick_accum: f32,
    /// Packet-revision-gated hotbar and boss-bar styling alongside the
    /// legacy HUD state. Cleared on attach, even if revisions coincide.
    live_hud_metadata: Option<LiveHudMetadata>,
    live_ui_locale: Option<megu_core::i18n::BuiltinLocale>,
    /// Dirty-checked cache for the generic block-inspector HUD card so steady
    /// frames skip string formatting and layout rebuilds completely.
    inspector_hud_cache: Option<Box<BlockInspectorHudCache>>,
    /// Change set of the published status-effect HUD rows — steady frames skip
    /// the localized-name projection entirely.
    hud_effects_cache: HudEffectsCache,
    /// Reused `(distance_sq, entity id)` ranking buffer for the nametag pass: the
    /// frame ranks every in-range labelled entity here, keeps the nearest
    /// `MAX_NAMETAGS`, and only then resolves anchors and label text.
    nametag_candidates: Vec<(f64, i32)>,
    ui: UiState,
    /// Revision bus feeding the retained UI cache: the window bumps a
    /// `UiLayer` only when that layer's draw-list fingerprint moved, so
    /// a chat tick never re-tessellates the container layer.
    ui_layer_bus: megu_core::rev::UiLayerBus,
    /// Per-layer retained tessellation cache — replaces the old
    /// fingerprint-gated whole-list re-tessellate. See
    /// [`UiRetainedCache`](megu_ui::retained_cache::UiRetainedCache) for
    /// the zero-alloc/zero-upload contract.
    ui_retained: megu_ui::retained_cache::UiRetainedCache,
    /// Last fingerprint per `UiLayer` index — the host-side change
    /// detector that drives `ui_layer_bus` bumps.
    ui_layer_fps: [u64; 7],
    /// Retained layer lists composited beside `ui_draw_list` each frame:
    /// mod HUD (goggles, magic HUD, hotbar glint), vanilla overlay
    /// (container, recipe browser sidebar, advancements, container glint) and the
    /// mod-GUI bridge batch.
    ui_modhud_list: UiDrawList,
    ui_overlay_list: UiDrawList,
    ui_modoverlay_list: UiDrawList,
    /// Bridge and manifest setters and sprite-atlas reloads invalidate
    /// the retained ModOverlay command stream.
    mod_overlay_layout: Option<ModOverlayLayout>,
    /// Dirty-key hash for `Screen::InGameHud`: steady frames skip rebuilding
    /// `ui_draw_list` and re-fingerprinting `UiLayer::Screen` when unchanged.
    screen_ui_dirty_key: Option<u64>,
    /// Font revision last folded into `UiLayer::Screen`'s fingerprint so font
    /// reloads force a screen-layer bump even when HUD state is unchanged.
    ui_screen_font_revision: Option<u64>,
    /// Decoded vanilla `widget/*` sprite atlas re-keyed to the contract
    /// `SpriteId` table — empty on clean-room installs (the
    /// `vanilla_widgets` vector chrome then draws everything). Uploaded
    /// to GPU `ui_quad` binding 5 once per JAR arrival.
    gui_sprite_atlas: megu_ui::draw::GuiSpriteAtlas,
    /// Complete decoded local 1.21.1 asset bundle, retained for retries,
    /// translations, player cosmetics and credits text.
    vanilla_runtime_assets: Option<crate::vanilla_assets_bridge::VanillaRuntimeAssets>,
    /// Shared `VanillaBlockModelCatalog` moved out of `vanilla_runtime_assets`
    /// so `LiveSession` reuses the already-parsed JAR catalog without parsing
    /// the vanilla JAR twice or retaining duplicate ASTs.
    shared_block_model_catalog:
        Option<Arc<megu_client_mesh::vanilla_block_models::VanillaBlockModelCatalog>>,
    vanilla_official_extras: Option<VanillaOfficialExtras>,
    entity_appearance: Option<RuntimeEntityAppearanceAtlas>,
    /// `(uuid, content fingerprint)` of the arm-skin RGBA last pushed to
    /// the first-person viewmodel pass. The fingerprint dedups the
    /// per-frame skin refresh without depending on remote-player
    /// appearance revisions.
    viewmodel_arm_skin_uploaded: Option<([u8; 16], u64, bool)>,
    player_skin_cache: Option<crate::player_skins::PlayerSkinCache>,
    /// `true` once the JAR scan for `gui_sprite_atlas` ran — bootstrap
    /// completion re-arms it.
    gui_sprites_loaded: bool,
    /// Key of the roster + resolved skins last packed into `gui_sprite_atlas` as
    /// 8x8 hold-Tab player faces; `None` until the first pack and after any
    /// atlas reload.
    tab_faces_key: Option<u64>,
    render_config: RenderConfig,
    /// Safely detected OS monitor refresh rate (Hz) for `Match Monitor`
    /// pacing without forcing VSync.
    monitor_refresh_hz: Option<u32>,
    policy: DisplayPresentationPolicy,
    governor: FrameBudgetGovernor,
    /// Throttle stage the last `apply_governor_stage` call applied — the log
    /// transition gate, so a stage change prints one line instead of one per
    /// frame. `None` before the first observation.
    governor_stage: Option<ThrottleStage>,
    /// User-requested shadow quality / render scale, restored when the
    /// governor steps back to `ThrottleStage::Full`.
    user_shadow_quality: BuiltinShadowQuality,
    user_render_scale: RenderScalePreset,
    /// Renderer upload budget captured at init; `TrimRebuilds` swaps in a
    /// 1-section / 32 KiB cap and `Full` restores this baseline.
    baseline_upload_budget: Option<ChunkUploadBudget>,
    /// Throttled host-RAM probe feeding the live OOM guard
    /// (`UiSettings.video.ram_budget_mib`): `sample_host_metrics` is
    /// fail-safe — unsupported platforms simply report `None` fields
    /// and the guard idles.
    host_ram_probe: CpuSampler,
    /// Frame-time accumulator gating the ~2 Hz host-metrics resample.
    host_ram_sample_accum_ms: f32,
    /// Latest F3 overlay contents and when they were built — refreshed
    /// at most every `F3_REFRESH` so steady frames never re-populate
    /// it; the cached copy is mirrored into `ui.hud.debug_overlay`
    /// every frame so `sync_hud_to`'s wholesale clone can't stomp it.
    f3_overlay: F3DebugOverlay,
    f3_overlay_built: Option<Instant>,
    /// Host-metrics probe for the F3 `Mem:` line — the overlay's 10 Hz
    /// cadence keeps `/proc` reads cheap.
    f3_metrics_probe: CpuSampler,
    /// `true` once the local-Minecraft font probe produced a
    /// `GlyphAtlas` components installed; each stays retryable until its
    /// own late bootstrap asset arrives.
    vanilla_ascii_loaded: bool,
    vanilla_unifont_loaded: bool,
    /// Mouse deltas accumulated while the loop slept, applied once
    /// immediately before `render_frame` derives the view camera — the
    /// late-latch: input sampled as close to the draw as possible.
    pending_mouse_delta: (f64, f64),
    /// Last window-space cursor position observed while grabbed with
    /// `raw_mouse_input == false`, used to derive smooth cursor deltas.
    last_grabbed_cursor_pos: Option<(f64, f64)>,
    /// Armed whenever a session attaches: the next live frame on any
    /// `GpuRenderer` that has not seen a full strategy push applies the
    /// session's connect-time `ComputeStrategy` (GPU indirect/Hi-Z/MDI
    /// on capable adapters, fail-closed elsewhere).
    live_strategy_pending: bool,
    /// Pooled HUD draw list — `UiState::render_into` refills it in place
    /// so steady frames allocate nothing (text payloads recycle inside
    /// the list).
    ui_draw_list: UiDrawList,
    /// Active Tier-2 mod GUI batch (`client-ui` `gui_bridge` ABI): a
    /// client mod records its draw ops here and the HUD pass lowers them
    /// straight into `ui_draw_list`. `Default` is empty, so the hook is
    /// free until a mod host feeds it through [`Self::set_gui_bridge_batch`].
    gui_bridge_batch: GuiBridgeBatch,
    /// Declarative mod-UI manifest (`megu_core::ui_contract::ModUiManifest`)
    /// rendered through `client-ui`'s shared Vanilla widget kit into the
    /// `ModOverlay` retained layer — `None` when no mod manifest is up.
    mod_ui_manifest: Option<megu_core::ui_contract::ModUiManifest>,
    /// Monotonic epoch for time-driven 2D HUD shimmer (enchantment
    /// glint): `Instant`, never `SystemTime`, so every overlay stays
    /// deterministic under replay and headless tests.
    ui_anim_epoch: Instant,
    /// Opt-in distant-LOD column summary manager (`None` when `LodMode::Off`
    /// so the Pure Vanilla default allocates nothing and performs zero LOD work).
    lod_manager: Option<megu_client::lod::LodManager>,
    /// Last camera chunk column staged into `LodTerrainPass`; `None` forces a
    /// rebuild when LOD activates or after a dimension reset.
    lod_last_camera_chunk: Option<(i32, i32)>,
    /// Last [`LiveSession::lod_full_detail_epoch`] observed by the LOD ring:
    /// advancing this epoch forces an immediate rebuild so newly meshed
    /// full-detail chunks evict their flat LOD placeholders on the next frame.
    lod_full_detail_epoch_seen: u64,
    /// Reusable distant-LOD vertex/index scratch buffers (empty when `LodMode::Off`).
    lod_vertices_scratch: Vec<megu_client_mesh::lod::LodVertex>,
    lod_indices_scratch: Vec<u32>,
    /// Distant-LOD ring geometry per chunk column. Rebuilding the ring only
    /// re-meshes the columns whose summary revision or tier moved, so a chunk
    /// crossing never decodes and re-emits the whole ring in one frame.
    lod_column_meshes: BTreeMap<(i32, i32), CachedLodColumn>,
    /// Columns awaiting a `megu:lod_v1` `LOD1` answer, with retry TTL and
    /// outgoing `REQ1` token bucket ([`lod_requests::LodRequestTracker`]).
    lod_requested_columns: lod_requests::LodRequestTracker,
    /// Reusable unified world-item batches (drops, item frames, 3rd-person held items).
    world_item_buffers: staging::world_items::WorldItemStageBuffers,
    /// `true` while columns still await a (re)mesh after the per-frame budget
    /// ran out — the next frame continues the batch.
    lod_mesh_pending: bool,
    /// `true` when `lod_column_meshes` changed since the last GPU upload.
    lod_stage_dirty: bool,
    /// Timestamp of the last `stage_lod_mesh` upload so incoming LoD column
    /// waves coalesce instead of re-uploading the full ring every frame.
    lod_last_stage: Option<Instant>,
    /// Per-frame live-particle staging scratch (tactile + ambience + VFX1
    /// billboards) — cleared and refilled only while particles exist.
    particle_scratch: Vec<VanillaParticleQuad>,
    /// Ambient weather VFX (`vanilla_plus_nature`): preset-driven by the
    /// visual style — `Off` under `Vanilla`, `Natural` under `MeguNatural`.
    /// Ticked on the render clock in `stage_live_scene_assets`; its
    /// particles join the billboard stream in `stage_live_particles`.
    ambient_vfx: AmbientVfxDirector,
    /// Last [`AmbientSeasonSignal`] installed on `ambient_vfx` — the
    /// director only re-sanitizes when the derived signal actually moves.
    ambient_season_sent: AmbientSeasonSignal,
    /// World tick of the last seasonal ambient emit pass (leaves, sunbeam
    /// motes) — emission runs on the 20 Hz world clock, never per frame.
    ambient_emit_tick: u64,
    /// Ridge/cliff [`TerrainEchoProbe`]s marched through the loaded chunk
    /// columns on the throttled probe cadence.
    acoustic_probes: Vec<TerrainEchoProbe>,
    /// `world_time_ticks / ACOUSTIC_PROBE_TICKS` epoch of the last probe
    /// march (`u64::MAX` forces a scan on the first live frame).
    acoustic_probe_epoch: u64,
    /// Last [`AcousticEnvironment`] submitted to the mix thread — the
    /// frame rebuild is submitted only when the snapshot actually changed.
    acoustic_env_sent: Option<AcousticEnvironment>,
    subworld_light_scratch: Vec<(u64, u8, u8)>,
    debug_line_scratch: Vec<DebugLine>,
    /// `true` while the renderer's particle ring holds a non-empty
    /// upload — an all-clear frame stages `[]` once, then stays free.
    live_particles_staged: bool,
    /// Live entity + block-entity mesh staging cache (20 Hz throttle —
    /// the server tick cadence positions actually move at).
    entity_render_cache: LiveEntityRenderCache,
    /// Retained lit-lane staging geometry — cleared and refilled every
    /// frame so the beams/shell path allocates nothing once warm.
    entity_fx_lit_scratch: EntityFxLitGeometry,
    /// Phase-1 seamless dimension transfer (`megu:portal_seamless_v1`)
    /// client state machine: standby prefetch + committed crossfade.
    /// Fed by [`Self::apply_seamless_portal_channel`], advanced by the
    /// monotonic frame delta, and consumed by the render path for the
    /// sky/fog blend and the loading-overlay suppression.
    seamless_portal: SeamlessDimTransitionState,
    /// Timestamp of the previous physical Space press — the vanilla
    /// ~7-tick double-jump window used by `LiveSession::toggle_flight`
    /// (key repeats are filtered upstream, so every `Pressed` is real).
    last_space_press: Option<Instant>,
    /// Last helm frame pushed to the session's worker — dispatch is
    /// change-only (a released stick is one zeroed frame, not a stream)
    /// and unbinding emits a single control release.
    last_subworld_helm: Option<SubWorldHelmCmd>,
    last_frame: Instant,
    frame_start: Instant,
    /// Wall time the last `get_current_texture` spent blocked on swapchain
    /// backpressure (vsync/Fifo queue depth). Subtracted from the frame's
    /// elapsed so adaptive work budgets see frame WORK, never pacing waits.
    swapchain_acquire_wait: Duration,
    /// Frame work (`render_frame` elapsed minus acquire wait) of the last
    /// completed frame — the sample the mid-frame controller feeds use,
    /// since this frame's own work is only known after submit.
    last_frame_work: Duration,
    /// Per-phase microsecond timings for the current frame
    /// `[advance, sync_scene, stage_assets, ui, draw]` (telemetry only).
    frame_phase_us: [u32; 5],
    fatal: Option<String>,
    /// Multi-dimension seamless-gate registry + bounded destination
    /// chunk cache (`megu:portal_seamless_v1` tags 0x05-0x07), fed by
    /// [`Self::apply_seamless_portal_channel`] and consumed by the
    /// portal pass config staging in [`Self::draw_surface_frame`].
    portal_world: PortalWorldView,
    /// Dimension `portal_world` currently serves — a change (respawn,
    /// committed transfer) drops every registered gate and its chunks.
    portal_world_dim: Option<String>,
    /// Previous frame's eye position for [`PortalWorldView::detect_crossing`].
    portal_prev_eye: Option<[f64; 3]>,
    /// Last one-way (End-entry) gate this client walked through — the
    /// source rectangle the closing rift seals, kept until the transfer
    /// that lands the player on the platform arrives as a
    /// `CommitTransfer`.
    seamless_one_way_gate: Option<SeamlessGateSpec>,
    /// One-way End arrival comfort settle
    /// (`megu_proto::seamless_portal::EndArrivalComfortCurve`): armed on a
    /// one-way End crossing and advanced per frame by [`Self::advance_seamless_one_way_effects`],
    /// consumed by [`Self::prepare_frame_camera`]. `None` — the pure
    /// vanilla path — while the Seamless Portals module is off or once the
    /// settle has finished.
    end_arrival_comfort: Option<EndArrivalComfortCurve>,
    /// The closing spatial rift the one-way End transfer leaves behind
    /// (`ClosingRiftEffect`), staged for
    /// [`GpuRenderer::set_seamless_portal_closing_rift`] while it runs and
    /// dropped the frame it seals (or the frame the module turns off).
    closing_rift: Option<ClosingRiftEffect>,
}

/// Run the windowed client. Returns `Err` text when the event loop or GPU
/// setup fails (e.g. no display — use `--headless-probe` there).
pub fn run(config: GpuCliConfig) -> Result<(), String> {
    let event_loop = EventLoop::new().map_err(|e| format!("EventLoop::new: {e}"))?;
    let mut app = GpuApp::new(config);
    event_loop
        .run_app(&mut app)
        .map_err(|e| format!("run_app: {e}"))?;
    match app.fatal.take() {
        Some(fatal) => Err(fatal),
        None => Ok(()),
    }
}
