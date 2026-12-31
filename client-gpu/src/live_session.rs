// SPDX-License-Identifier: LGPL-3.0-or-later
//! Asynchronous live Protocol 767/777 session and renderer-facing world state.
//! Socket operations happen on a worker thread; `poll` never performs I/O.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use megu_client::audio_out::{
    AudioCmd, AudioCmdRing, AudioRuntime, AudioSessionConfig, AudioSinkKind,
    SOUND_CATEGORY_AMBIENT, SOUND_CATEGORY_MASTER, SOUND_CATEGORY_RECORD, SOUND_CATEGORY_WEATHER,
};
use megu_client::kinetic_sync::{
    decode_kinetic_sync_payload, is_kinetic_channel_id, KineticSyncPayload,
    KineticSyncReassembler, KineticSyncRecord, KineticSyncStore,
};
use megu_client::mod_assets_meta::{
    decode_mrs1_frame, ClientModRegistry, ModMetaReport, ModTranslationTable,
    CHANNEL_MOD_REGISTRY_SYNC,
};
use megu_client::online_auth::OnlineAuthOptions;
use megu_client::protocol::{
    decode_boss_bar_action, decode_item_stack_components, handle_transfer_packet, offline_uuid,
    pack_position, parse_entity_metadata, parse_uuid, write_string, write_varint,
    ClientCustomChannelEvent, ClientPlayEvent, CustomPayloadInbox, DecodedBossBarAction,
    DecodedMagicCastState, DecodedMagicSync, DecodedMotionTrigger, DecodedParticleOptions,
    DimensionMeta, EntityMetaValue, ItemStackComponents, NbtValue, PlayEvent,
    PlayerInfoUpdateEntry, ProtocolClient, SeasonWireSync, TeleportSync, TransferTarget,
    VibrationSource, WireReader, WireRecipeBookUpdate, WireSoundEvent, WireStopSound,
};
use megu_client::render::ClientVfxHost;
use megu_ui::hud_widgets::{ChatClickEvent, ChatHoverEvent, ChatLine, ChatSpan};
use megu_ui::recipe_browser::{RecipeCategory, RecipeIndex};

use megu_client::render_graph::GpuPipelineKind;
use megu_client::session::{AudioStats, DeathLoopState, WorldAcousticSnapshot};
use megu_client::sound_assets::{
    situational_music, MusicCommand, MusicContext, MusicDimension, MusicManager, MusicTrack,
    MUSIC_CREDITS, MUSIC_UNDER_WATER,
};
use megu_client::spatial_audio::{SpatialAudioPreset, SpatialSubtitleCue, SubtitleDirection};
use megu_client::visual_facts;
use megu_client::world::{
    block_state_base_name, is_cutout_mipped_block, pack_vertices, protocol_767_entity_name,
    quantize_pos_4096, sort_translucent, BlockAtlasSpriteLookup, BlockTable, TrackedEntity,
    WorldState, RESPAWN_KEEP_ALL, RESPAWN_KEEP_ATTRIBUTES, RESPAWN_KEEP_TRACKED_DATA,
};
use megu_client_mesh::asset_pipeline::{CompiledAssetBundle, ResourcePackLayer};
use megu_client_mesh::atlas::{AtlasMip, PackedAtlas, SpriteAnimation, SpritePlacement};
use megu_client_mesh::ber_instancing::{
    vanilla_particle_unit, VanillaLevelParticleBurst, VanillaParticleKind, VanillaParticlePayload,
    VanillaParticleWorld,
};
use megu_client_mesh::builtin_shadow_wgsl::BuiltinShadowQuality;
use megu_client_mesh::dynamic_light_resolver::{
    evaluate_modulated_intensity, resolve_block_light_emitter, resolve_entity_light_emitter,
    resolve_item_light_emitter, BlockLightInput, LightModulation, ResolvedLightEmitter,
};
use megu_client_mesh::entity_rig::{
    classify_entity_rig, EntityRigArchetype, EntityRigSpec, PLAYER_ENTITY_TYPE_ID,
};
use megu_client_mesh::firework_particles::{
    FireworkCue, FireworkExplosion, FireworkRng, FAR_BLAST_DISTANCE_SQUARED,
};
use megu_client_mesh::media_canvas_cache::CanvasQuadInput;
use megu_client_mesh::mesher::{
    torch_flame_kind, torch_flame_world_offset, BlockVisualEnhancementResult, BlockVisualInput,
    VanillaPlusPipelineConfig,
};
use megu_client_mesh::model_baker::blockstate::{self, BlockStateDef, BlockStateResolution};
use megu_client_mesh::model_baker::{bake_model, ResourcePackModelStack};
use megu_client_mesh::tactile_effects::{
    compute_environment_audio_hint, evaluate_night_sky_drama, CameraMicroOffset,
    EnvironmentAudioHint, FluidEntryEvent, GroundSurfaceKind, ImpactMaterial, LeafCanopyKind,
    NightSkyDrama, TactileEffectsConfig, TactileEffectsSim,
};
use megu_client_mesh::vanilla_block_models::{parse_block_state_name, VanillaBlockModelCatalog};
use megu_client_mesh::vanilla_plus_3d::ExtrudedQuad;
use megu_client_mesh::vanilla_plus_nature::{
    compute_cloud_lighting, generate_layered_voxel_clouds, tick_nature_ambience, ActiveSeasonKind,
    CloudLighting, NatureAmbienceEnv, NatureAmbienceState, NatureModRegistry, SeasonAmbienceInput,
    CLOUD_CELL_BLOCKS, CLOUD_SCROLL_BLOCKS_PER_TICK,
};
use megu_client_mesh::{
    box_in_frustum, section_index, BakedTerrainFace, BuiltSectionMesh, Direction, DirectionBuckets,
    Quad, SectionCoord, DIRECTION_BUCKETS, EDGE, SECTION_CELLS,
};
use megu_kernel::player_physics::{
    relative_input, step_player_physics, PlayerInputState, PlayerPhysicsState, SurfaceKind,
};
use megu_kernel::qol_gameplay::{
    evaluate_looking_at_hud, HarvestTool, LookingAtBlock, LookingAtEntity, LookingAtHudInfo,
    LookingAtTarget,
};
use megu_kernel::raycast::{
    raycast_blocks, raycast_entities, EntityRayHit, FluidClipMode, RayBlockShapes, RayHit,
};
use megu_kernel::Aabb;
use megu_kernel::CommandDispatcher;
use megu_proto::claims_wire::{
    decode_claims_s2c, encode_claims_c2s, ClaimsClientAction, ClaimsS2cMessage,
    CHANNEL_MEGU_CLAIMS_V1,
};
use megu_proto::entity_metadata::{flags as shared_flag, meta_index};
use megu_proto::item_components::VerifiedComponent;
use megu_proto::mod_wire as proto_mod_wire;
use megu_proto::seamless_portal::SEAMLESS_PORTAL_CHANNEL;
use megu_proto::subworld_wire::legacy_dimension_id;
use megu_proto::voice_relay::{decode_voice_config, VoiceConfigNotice, VOICE_CONFIG_CHANNEL};
use megu_ui::block_inspector_hud::BlockInspectorTelemetry;
use megu_ui::death_screen::DeathScreenState;
use megu_ui::magic_hud::{CastBarState, CooldownSlotState, MagicHudState, StatusBadgeState};
use megu_ui::state::{
    tr, CompactDebugHudData, CompactDebugHudPreset, HudCombat, HudMap, HudMapIcon, HudState,
    HudSubtitle, UiLang, UiState,
};
use megu_ui::subtitle_hud::{SubtitleArrow, DEFAULT_TTL_SECS};
use mod_offload::portal_link::{
    quaternion_apply as portal_quaternion_apply, BodyCrossingOutcome, PortalLinkError,
    PortalLinkTable, RigidBodyPose, DEFAULT_CROSSING_HYSTERESIS, PORTAL_LINK_MAGIC,
};

// Re-exported so embedders and tests keep the historical
// `live_session::{hw_adaptive_engine,sys_metrics}` paths while the crate
// compiles the canonical `megu-core` sources exactly once.
pub use megu_client::protocol::ClientInformationOptions;
pub use megu_core::{hw_adaptive_engine, sys_metrics};
pub(crate) use render_data::fx::block_face_sprites;

use megu_core::coords::CoordMap;
use megu_core::dye_and_items::{parse_dye_family_item, DyeFamily};
use megu_core::math::Mth;
use megu_core::math_opt_engine::{
    DiscountedUcbAutotuner, P2QuantileEstimator, PidBudgetController,
};
use megu_core::pose_ray::PlayerPoseKind;

use crate::atmosphere::{
    voxel_clouds_to_geometry_flagged, voxel_clouds_to_geometry_styled, AtmosphereParams,
    BiomeAtmosphereBlender, ChunkFadeTracker, CloudGeometryStyle, CLOUD_RENDER_ALPHA,
};
use crate::subworld_render::{
    box_mesh, quat_from_axis_angle, InstancedPartBatch, InstancedPartRecord, SubWorldRenderBank,
    SubWorldRenderEntry, SubWorldTransform, SubworldOwner, TerrainVertex, MAT_FLAG_CLOUD,
    PORTAL_CLIP_DISABLED,
};
use crate::subworld_sync::{
    decode_sync_frame_detailed, encode_helm_cmd, SubWorldHelmCmd, SUBWORLD_HELM_CHANNEL,
    SUBWORLD_SYNC_CHANNEL, SUBWORLD_SYNC_MAGIC,
};
use crate::SecretString;
use hw_adaptive_engine::{
    build_unified_optimization_plan, detect_host_hardware_caps, detect_universal_hardware_profile,
    select_compute_strategy, ComputeKernelMode, ComputeStrategy, DomainKind,
    DomainSpecializationPlan, GpuComputeParadigm, HostHardwareCaps, KernelAutotuner,
    PagedSectionPool, SpeculativeChunkPrefetcher, SpeculativeState, UnifiedOptimizationPlan,
};
use sys_metrics::{sample_host_metrics, CpuSampler, FrameTimingStats};

use crate::crack_overlay_pass::{
    crack_fallback_cube, crack_quads, CrackQuad, CrackTarget, CRACK_STAGE_MAX,
};
use crate::mesh_pool::{MeshJob, MeshJobPool, MeshResult, SectionMeshLane};
use crate::renderer::{
    external_packed_digest, portal_half_space_clip_plane, translucent_order_digest,
    EntityNameplate, ExternalSectionMesh, FirstPersonUseKind, FirstPersonViewmodel,
    GameplayScreenOverlay, GpuRenderer, StainedCasterVertex, FACE_CUTOUT_MIPPED,
    FACE_TINT_GRASS_TOP,
};
use crate::Camera;

mod assets;
pub(crate) use assets::jar_version_ids;
use assets::*;
pub use assets::{
    discover_asset_layers, split_compiled_bundle, AssetDiscovery, CompiledAssetMeta,
    PendingAtlasPixels,
};
mod audio;
use audio::*;
pub use audio::{AmbientSoundTelemetry, PrecipitationColumnFacts};
mod channels;
use channels::*;
mod chat;
use chat::*;
pub use chat::{ChatMessageKey, ServerCommandSuggestions};
mod connection;
use connection::*;
pub use connection::{SessionPaths, SessionStatus, CONNECT_VIEW_DISTANCE};
pub(crate) use connection::{WorkerCommand, WorkerMessage};
mod containers;
use containers::*;
pub(crate) use containers::{encode_sign_update_payload, nbt_text};
pub use containers::{
    loom_selectable_patterns, stonecutter_menu_recipes, RecipeBookClientState,
    RecipeBookSettingsState,
};
mod data;
use data::*;
pub use data::{
    banner_pattern_catalog, biome_audio_catalog, vanilla_block_mining_rejected_rows,
    BannerPatternCatalog, BiomeAudioCatalog, BiomeAudioSpec, BiomeMoodSpec, BiomeMusicSpec,
};
mod gameplay;
pub use gameplay::magic_hud_from_sync;
mod hud;
use hud::*;
pub use hud::{
    CrosshairPick, ItemCooldown, LiveAdvancement, LiveAdvancementProgress, LiveBossBar,
    LiveBossBarView, LiveEntityMeta, LiveHotbarStack, LiveHudFeed, LiveMobEffect, LiveOpenScreen,
    LivePlayerAbilities, LiveScoreboard, LiveStatusEffectView, ScoreboardObjectiveMeta,
    COMPACT_DEBUG_HUD_SYS_SAMPLE_INTERVAL_MS,
};
mod kinetic;
pub use kinetic::KineticPartSpec;
use kinetic::*;
mod media;
use media::*;
pub use media::{media_canvas_direction, MediaLane, GUI_BRIDGE_CHANNEL, MEDIA_CHANNEL};
mod metrics;
use metrics::*;
pub use metrics::{gpu_indirect_policy, ClientDomainHints};
mod modsync;
pub use modsync::{
    compute_live_mod_sync_diff, decode_msy1_manifest, live_mod_sync_root_hash,
    scan_local_mod_sync_inventory, LiveModSyncDiff, LiveModSyncEntry, CHANNEL_MOD_SYNC_V1,
};
mod net_send;
mod physics;
use physics::*;
pub use physics::{
    bob_view_offsets, LocalHurtAnimation, LocalPhysicsOutput, PlayerMovement, PlayerPose,
    RenderFramePose, SurvivalMovementInput, ViewBob, ViewBobOffsets, GAME_MODE_ADVENTURE,
    GAME_MODE_CREATIVE, GAME_MODE_SPECTATOR,
};
mod play_events;
mod render_data;
use render_data::*;
pub use render_data::{
    cloud_deck_spec, is_cloud_subworld_id, item_dynamic_light_spec, CloudDeckMode, CloudDeckSpec,
    DynamicLightSpec, EntityContactShadowQuad, EntityShadowQuad, LocalCapeInputs, LocalRenderPose,
    WalkAnimationState, CLOUD_DECK_IDS, CLOUD_SUBWORLD_ID, CLOUD_SUBWORLD_ID_ALTO,
    CLOUD_SUBWORLD_ID_CIRRUS, FIREWORK_EXPLODE_STATUS, MAX_CONTACT_SHADOW_QUADS,
    MAX_DYNAMIC_LIGHTS,
};
mod subworld;
use subworld::*;
mod util;
use util::*;
pub use util::{
    clone_item_for_block, clone_item_for_entity, item_stack_dyed_tint, item_stack_has_foil,
    parse_spawner_mob_id, vanilla_overlay_coords, vanilla_overlay_pack, vanilla_overlay_texel,
    vanilla_overlay_u, vanilla_overlay_v, vanilla_spawner_miniature_scale,
    vanilla_spawner_spin_degrees, VANILLA_OVERLAY_NONE, VANILLA_OVERLAY_NO_WHITE_U,
    VANILLA_OVERLAY_RED_V, VANILLA_OVERLAY_TEXTURE_SIZE, VANILLA_OVERLAY_WHITE_V,
    VANILLA_SPAWNER_MINIATURE_ANCHOR, VANILLA_SPAWNER_MINIATURE_DROP,
    VANILLA_SPAWNER_MINIATURE_LIFT, VANILLA_SPAWNER_MINIATURE_SCALE,
    VANILLA_SPAWNER_MINIATURE_TILT_DEG, VANILLA_SPAWNER_SPIN_DEGREES_PER_UNIT,
};
mod world_mirror;
use world_mirror::*;
pub use world_mirror::{
    ExternalSectionsDelta, WorldBorderStatus, MAX_LOD_DIRTY_COLUMNS_PER_SYNC,
    MAX_LOD_SERVER_COLUMNS,
};
pub(crate) use world_mirror::insert_lod_server_column;
#[cfg(test)]
mod tests;

/// Owns UI-facing world data on the event-loop thread. The worker owns its socket.
pub struct LiveSession {
    incoming: Receiver<WorkerMessage>,
    outgoing: SyncSender<WorkerCommand>,
    /// `WorkerCommand` pushes the bounded worker channel refused, counted by
    /// [`LiveSession::send_cmd`] so a wedged or dead worker stays observable.
    outgoing_cmd_drops: std::cell::Cell<u64>,
    _offline_sender: Option<SyncSender<WorkerMessage>>,
    /// Drained on demand in offline fixtures so packet-producing public
    /// methods obey bounded queue semantics without a socket worker.
    offline_command_receiver: Option<Receiver<WorkerCommand>>,
    /// Ground bit attached to the newest accepted movement command. This is
    /// the same value the worker writes into `move_player_pos_rot` (`0x1b`).
    pub last_movement_on_ground: Option<bool>,
    pub status: SessionStatus,
    /// Bounded packet history reserved for instant replay capture.
    pub replay_ring: crate::replay_ring::PacketReplayRing,
    replay_started: Instant,
    pub world: WorldState,
    audio: AudioRuntime,
    acoustic_world: WorldAcousticSnapshot,
    entity_positions: BTreeMap<i32, [f64; 3]>,
    /// `ExperienceOrb`'s decoded XP value per live entity id — the
    /// `add_experience_orb` `count` field, stored by
    /// [`Self::set_experience_orb_value`] and read by `window.rs` through
    /// [`Self::experience_orb_value`] when it builds the orb's
    /// `EntityRigPose::experience_value`.
    experience_orb_values: BTreeMap<i32, i32>,
    /// Vanilla rig classification per tracked entity id, populated on
    /// `add_entity` through `classify_entity_rig` (all 130 EntityType ids).
    entity_rigs: BTreeMap<i32, EntityRigSpec>,
    /// `add_entity` spawns per wire entity-type id that
    /// `classify_entity_rig` rejected — the population the draw path's
    /// `GenericProxy` fallback covers. Bounded by distinct wire ids so an
    /// audit can name what fell through; `unclassified_entity_spawns` holds
    /// the true total either way.
    pub unclassified_entity_types: BTreeMap<u32, u64>,
    /// Total `add_entity` spawns that produced no `entity_rigs` entry.
    pub unclassified_entity_spawns: u64,
    /// Decoded equipment patches per `(entity_id, equipment_slot)` from
    /// `set_equipment`, decoded through `decode_item_stack_components`.
    entity_equipment: BTreeMap<(i32, u8), ItemStackComponents>,
    /// Scalar metadata surfaced per entity from `set_entity_data`
    /// (`parse_entity_metadata`) — flags, air, custom name, pose, health,
    /// absorption and item-entity stacks.
    pub entity_metadata: BTreeMap<i32, LiveEntityMeta>,
    /// Client-ticked `LivingEntity.fallFlyTicks` / `Entity.swimAmount`
    /// reconstruction per entity — vanilla computes both on the 20 Hz
    /// game-tick accumulator from the same shared flags/pose bits the
    /// server sends, so they ride the same accumulator here.
    entity_motion: BTreeMap<i32, EntityMotionFacts>,
    entity_motion_accumulator: f32,
    /// `true` while the physics lane owns the single 20 Hz clock: the
    /// physics step advances entity-motion facts and the arm swing once per
    /// drained tick, so `tick_gameplay_frame` must not advance a second copy.
    pub(in crate::live_session) physics_clock_active: bool,
    /// Active mob effects per entity from `update_mob_effect` /
    /// `remove_mob_effect` (bounded per entity).
    pub mob_effects: BTreeMap<i32, BTreeMap<i32, LiveMobEffect>>,
    /// Latest sneak key state mirrored from [`PlayerMovement::sneak`] —
    /// feeds `interact`'s secondary-action flag.
    pub sneaking: bool,
    /// Vanilla `LocalPlayer.isSprinting()` — the persistent sprint entity
    /// state `aiStep` maintains. It, not the raw sprint key, feeds the
    /// physics speed modifier, the FOV kick and the `player_command`
    /// START/STOP_SPRINTING wire flag.
    pub sprinting: bool,
    /// Vanilla `LocalPlayer.sprintTriggerTime`: ticks left in the
    /// double-tap-forward window (`Options.sprintWindow`, seven ticks).
    sprint_trigger_time: i32,
    /// Forward-impulse edge tracker: the double-tap window arms on a fresh
    /// forward press and is consumed by the next press inside the window.
    forward_held: bool,
    /// `Entity.horizontalCollision` latched by the previous physics step —
    /// the run-sprint stop gate reads the last move's collision, matching
    /// vanilla `aiStep` (the decision runs before this tick's `Entity.move`).
    last_collided_horizontal: bool,
    /// Local-movement physics mirror advanced by [`Self::predict_movement`]
    /// (sneak edge prevention runs inside `step_player_physics`).
    physics_state: PlayerPhysicsState,
    physics_accumulator: f32,
    /// Latched `START_FALL_FLYING` request from [`Self::try_start_elytra`],
    /// consumed by the next 20 Hz step. Vanilla
    /// `Player.tryToStartFallFlying` sets the local shared flag (7) before the
    /// packet leaves, so the glide is predicted here instead of waiting for
    /// the server's entity data to come back.
    start_elytra_requested: bool,
    prev_pose: Option<PlayerPose>,
    prev_eye_height: f32,
    prev_walk_bob_phase: f32,
    was_on_ground: bool,
    was_submerged: bool,
    walk_dist: f32,
    next_step_dist: f32,
    fall_velocity_y: f32,
    walk_bob_phase: f32,
    /// Vanilla `Entity.walkDist`: `+0.6 × horizontal distance` per tick, the
    /// phase `GameRenderer.bobView` evaluates `sin(walkDist × π)` at.
    walk_distance: f32,
    prev_walk_distance: f32,
    /// Vanilla `LivingEntity.strideDistance`: `min(0.1, speed)` chased at
    /// `0.4` per tick, the amplitude `bobView` scales both axes by.
    stride_distance: f32,
    prev_stride_distance: f32,
    eye_height: f32,
    status_effect_accumulator: f32,
    mining: MiningState,
    /// Crack decal geometry per `(state id, world position)`. Vanilla
    /// re-tessellates the targeted block every frame, but the geometry only
    /// depends on the state and the multipart selector salt, so it is baked
    /// once per targeted block and shared by `Arc` with the render pass.
    crack_decals: CrackDecalCache,
    item_use: ItemUseState,
    /// `LivingEntity.swinging` (`aJ`): a swing stays in flight until
    /// `swing_time` reaches `getCurrentSwingDuration` (`C()`).
    swinging: bool,
    /// `LivingEntity.swingTime` (`aL`): `swing()` installs `-1` and each
    /// entity tick advances it toward the duration before wrapping to
    /// `0`; `updateSwingTime` (`eR`) divides it into `attack_anim`.
    swing_time: i32,
    /// `LivingEntity.attackAnim` (`aS`): the `swing_time / duration`
    /// sawtooth — it never stores `1.0`; the negative-delta wrap in
    /// [`Self::local_swing_progress`] renders the final `5/6 → 1.0` climb.
    attack_anim: f32,
    /// `LivingEntity.oAttackAnim` (`aR`): `baseTick`'s copy of the
    /// previous tick's `attackAnim`; `getAttackAnim(partial)` lerps
    /// `o_attack_anim → attack_anim` across the tick.
    o_attack_anim: f32,
    attack_cooldown: f32,
    attack_speed: f32,
    hurt_flash_alpha: f32,
    /// Vanilla `Options.autoJump`: triggers a jump when walking horizontally
    /// into a 1-block solid obstacle with 2 blocks of headroom above it.
    auto_jump: bool,
    /// Vanilla `Options.simulationDistance` (`5..=32` chunks, default `12`):
    /// bounds client-side particle/ambient/entity simulation radius.
    simulation_distance: u8,
    /// Vanilla `Options.prioritizeChunkUpdates` (`0 = None`, `1 = Nearby`,
    /// `2 = Threaded / Player-Affected`).
    prioritize_chunk_updates: u8,
    /// Local player's `Entity.ticksFrozen` (`DATA_TICKS_FROZEN`, metadata
    /// index 7, `0..=140`). Vanilla derives both frost channels from it:
    /// `getPercentFrozen()` (`Gui`'s powder-snow camera outline) and
    /// `isFullyFrozen()` (the frozen heart family). It is carried here
    /// because a respawn creates a new player entity whose counter starts at
    /// zero — see [`Self::reset_dimension`].
    pub ticks_frozen: i32,
    /// Local player's `hurt_animation` play event — vanilla
    /// `LivingEntity.hurtTime`/`hurtDuration` plus the attack direction the
    /// window's `GameRenderer.bobHurt` tilt reads.
    local_hurt: Option<LocalHurtAnimation>,
    thunder_flash: f32,
    /// `LocalPlayer.spinningEffectIntensity` (the confusion and
    /// Nether-portal distortion channel) and `Gui.vignetteBrightness` (the
    /// darkness vignette), both stepped once per 20 Hz game tick. Weather
    /// never feeds either — see [`megu_ui::screen_effects`].
    screen_effects: megu_ui::screen_effects::ScreenEffectsState,
    ambient_bgm_clock: f32,
    /// Vanilla `gva`/`MusicManager`: owns `next_song_delay`, the playing
    /// channel's sound and the delay RNG, ticked once per 20 Hz game tick.
    music_manager: MusicManager,
    /// `Screen.getBackgroundMusic()` hint: the credits/win screen owns the
    /// music while it is up (`MUSIC_CREDITS`), so the situational picker never
    /// competes with it.
    music_credits: bool,
    /// 20 Hz accumulator for [`LiveSession::tick_menu_music`], the title and
    /// loading screens' own `MusicManager` step.
    menu_music_accumulator: f32,
    /// Live vanilla language table (`assets/minecraft/lang/<code>.json`) the
    /// subtitle overlay translates the sound definitions' `subtitles.*` keys
    /// through — vanilla `Component.translatable`, resolved by the live
    /// `LanguageManager`. `RefCell` so [`LiveSession::set_subtitle_translations`]
    /// can take `&self` like every other setting hand-off.
    subtitle_translations: RefCell<Option<Arc<HashMap<String, String>>>>,
    riding_vehicle: Option<i32>,
    /// Passenger attachment offset relative to the mount's feet
    /// (`Entity.positionRider`'s `getPassengerRidingPosition` minus the
    /// passenger's own `getVehicleAttachmentPoint`). The server owns the
    /// per-seat table, so the client only learns the offset from the server's
    /// own seat position packets while riding; zero means "not named yet" and
    /// the seat anchor is the mount's own transform.
    ride_seat_offset: [f64; 3],
    /// Server corrections that arrived while the local player was riding:
    /// `0x3f` player-position packets (setbacks and re-seats). Vanilla has no
    /// counter, but a riding setback is exactly the "corrections fight
    /// prediction" symptom this lane is about, so it is counted and logged
    /// instead of being swallowed.
    pub ride_setbacks: u32,
    /// `0x31` `move_vehicle` snap-backs: the server refused the mount move and
    /// re-stated the mount's authoritative transform (`handleMoveVehicle`).
    pub mount_corrections: u32,
    sleeping: bool,
    /// Entity the crosshair ray currently rests on (see `refresh_target`).
    pub looking_at_entity: Option<i32>,
    /// Server's open-container instruction, if any.
    pub open_screen: Option<LiveOpenScreen>,
    /// Namespace-generic clientbound `custom_payload` inbox: every valid
    /// `namespace:path` channel outside megu's typed `megu:*` family is
    /// validated, tracked and surfaced here (see
    /// [`megu_client::protocol::CustomPayloadInbox`]).
    pub custom_payload_inbox: CustomPayloadInbox,
    /// Decoded `megu:claims_v1` S2C messages in arrival order — the claim
    /// batch/metadata stream [`Self::drain_claims_s2c`] hands to the claims
    /// screen, bounded so a hostile or chatty server cannot grow the session.
    /// `RefCell` because the drain is a read-shaped hand-off from the window.
    claims_s2c_queue: RefCell<VecDeque<ClaimsS2cMessage>>,
    /// `true` once a decodable `megu:claims_v1` frame arrived: proof the
    /// connected server speaks the claim channel even when it never
    /// `minecraft:register`ed it.
    claims_server_announced: bool,
    /// Malformed `megu:claims_v1` frames, counted so a dropped update is never
    /// mistaken for a server that sent nothing.
    pub claims_s2c_frames_rejected: u32,
    /// Latest decoded `megu:voice_v1` (`VCFG`) proximity-voice notice: the
    /// server's `VCR1` UDP port, this session's 16-byte auth secret and the
    /// two earshot radii. `None` on a vanilla server, so the opt-in voice lane
    /// never opens a socket until a server actually advertises a relay.
    voice_config: Option<VoiceConfigNotice>,
    /// Malformed `megu:voice_v1` frames, counted so a dropped notice is never
    /// mistaken for a server that never offered a relay. Rejection is
    /// fail-closed: a bad frame leaves the previous notice (if any) in place and
    /// never half-applies fields.
    pub voice_config_frames_rejected: u32,
    /// IP of the game server this session connected to — the host half of the
    /// `VCR1` relay address, since [`megu_proto::voice_relay::VoiceConfigNotice`]
    /// carries only the port (the relay shares the game host). Reported once by
    /// the network worker through [`WorkerMessage::ServerPeer`]; `None` until
    /// then and on offline fixtures.
    server_peer_ip: Option<IpAddr>,
    /// Locally toggled crafter grid state, keyed by `(window, slot)`.
    crafter_disabled_slots: BTreeMap<(u8, i32), bool>,
    /// `container_set_data` properties keyed by `(window_id, property)` —
    /// persisted even when no `open_screen` matches (late opens, window-0
    /// sync) so a screen opened after the updates still shows them.
    pub container_properties: BTreeMap<(i32, i16), i16>,
    /// `player_abilities` mirror — creative flight/invulnerability and
    /// fly/walk speeds synced from the server (see [`LivePlayerAbilities`]).
    pub player_abilities: LivePlayerAbilities,
    /// Server-pushed resource-pack UUIDs, most recent last; a `resource_pack_pop`
    /// with no UUID clears the whole stack (bounded at 32 like vanilla's
    /// pack list which practically never exceeds a handful).
    pub server_resource_packs: VecDeque<[u8; 16]>,
    /// The latest play-phase `ping` id the server sent (answered by the
    /// worker at read time — the field records that the event arrived so
    /// tests/debug tooling can observe it).
    pub last_server_ping: Option<i32>,
    /// Server-stored cookies from `store_cookie` (`0x6b`), capped at vanilla's
    /// 5120-byte payload and 256-entry store limit.
    pub server_cookies: BTreeMap<String, Vec<u8>>,
    /// The latest play-phase `cookie_request` key the server asked for
    /// (answered by the worker at read time via `cookie_response`).
    pub last_cookie_request: Option<String>,
    /// Active server-issued ghost recipe for the open container window:
    /// `(window_id, recipe id)` from `place_ghost_recipe`. Cleared by the next
    /// container click and by `container_close`, exactly as the screen's
    /// `RecipeBookComponent.ghostRecipe` is.
    pub ghost_recipe: Option<(u8, String)>,
    /// Vanilla `ClientRecipeBook` mirror: the per-book open/filter settings and
    /// the unlocked/highlighted recipe ids the server reported.
    pub recipe_book: RecipeBookClientState,
    /// Smoothed forced camera orientation target from `player_look_at`
    /// `(pose yaw, pitch)` in protocol degrees.
    player_look_at_target: Option<(f32, f32)>,
    /// In-flight play-phase ping probe `(nonce, send time)`.
    pending_ping_probe: Option<(i64, Instant)>,
    last_ping_probe_at: Instant,
    ping_probe_nonce: i64,
    /// Latest `pong_response` round-trip latency in milliseconds.
    pub pong_rtt_ms: Option<u32>,
    /// Wall-clock start of the active server chunk batch.
    chunk_batch_started_at: Option<Instant>,
    /// Duration of the most recent completed chunk batch.
    pub chunk_batch_last_ms: Option<u32>,
    /// The view distance last announced via `client_information`; the
    /// settings screen resends on change through
    /// [`Self::resend_client_information`].
    pub client_view_distance: i8,
    /// The option fields last announced alongside
    /// [`Self::client_view_distance`]; dedup for
    /// [`Self::sync_client_information`].
    client_information_options: ClientInformationOptions,
    /// `true` while [`Self::client_view_distance`] +
    /// [`Self::client_information_options`] hold values not yet sent on
    /// the wire — set by [`Self::sync_client_information`] and flushed by
    /// [`Self::flush_client_information`] once the session reaches
    /// `Playing` (the configuration-phase packet cannot carry UI
    /// options, so the first play-phase announce delivers them).
    client_information_dirty: bool,
    /// Maximum number of chat lines retained in the HUD scrollback.
    chat_history_limit: usize,
    /// Scoreboard mirror fed by `set_objective`/`set_score`/
    /// `set_display_objective`/`reset_score`.
    pub scoreboard: LiveScoreboard,
    /// Tab-list roster fed by `player_info_update`/`player_info_remove`.
    pub player_info: BTreeMap<[u8; 16], PlayerInfoUpdateEntry>,
    /// Live boss bars keyed by packet UUID.
    pub boss_bars: BTreeMap<[u8; 16], LiveBossBar>,
    /// `set_titles_animation` timing (ticks): fade-in, stay, fade-out.
    pub title_times: Option<[i32; 3]>,
    /// `set_title_text` raw anonymous-NBT title.
    pub title_text_nbt: Option<Vec<u8>>,
    /// `set_subtitle_text` raw anonymous-NBT subtitle.
    pub subtitle_text_nbt: Option<Vec<u8>>,
    /// Decoded plain text of the latest title/subtitle packets.
    pub title_text: Option<String>,
    pub subtitle_text: Option<String>,
    /// Bumped on every title-related packet so the UI can `show()` once on
    /// the event edge instead of re-arming per frame.
    pub title_revision: u64,
    /// Block under the crosshair ray as `(block_pos, registry_name)` —
    /// the Jade-style looking-at overlay's live feed.
    pub looking_at_block: Option<([i32; 3], String)>,
    /// The kernel `qol_gameplay` projection of the live crosshair
    /// target — name, mod badge and detail lines refreshed every frame
    /// alongside `looking_at_block`/`looking_at_entity`.
    pub looking_at_hud: Option<LookingAtHudInfo>,
    /// `set_action_bar_text` raw anonymous-NBT action-bar line.
    pub actionbar_nbt: Option<Vec<u8>>,
    /// Validated `transfer` reconnect target, if the server issued one.
    pub pending_transfer: Option<TransferTarget>,
    /// `open_sign_editor` instruction waiting for the window to lift it
    /// into `UiState::sign_editor`: `(block_pos, is_front)`.
    pending_sign_editor: Option<((i32, i32, i32), bool)>,
    /// `open_book` instructions waiting for the window's book-screen host,
    /// in arrival order. Bounded because only one book screen can be open.
    pending_open_book_hands: VecDeque<u8>,
    /// Vanilla use-item/container sequence counter echoed on `use_item`,
    /// `use_item_on`, `player_action`, and `container_click` packets.
    use_item_sequence: i32,
    /// Transaction counter for `block_entity_tag_query` (`0x01`) — the debug
    /// query a creative Ctrl-pick block uses to clone block-entity NBT.
    tag_query_sequence: i32,
    /// In-flight Ctrl-pick block-entity queries, keyed by the position that
    /// asked and valued by the transaction id the reply will echo. The answer
    /// itself arrives on `WorldState::tag_query_responses` (`tag_query`, S2C
    /// `0x6e`), which this map joins on.
    pending_tag_queries: BTreeMap<[i32; 3], i32>,
    /// Block positions each in-flight interaction sequence may have
    /// predicted: `use_item_on` records the clicked block plus the
    /// face-adjacent placement cell, `player_action` (dig) records the
    /// dig target. `block_changed_ack` drains every entry at or below
    /// the acknowledged sequence and re-dirties the touched sections so
    /// stale predictions reconcile against the authoritative world —
    /// vanilla's ghost-block fix under latency and protected regions.
    pending_interaction_seqs: BTreeMap<i32, Vec<[i32; 3]>>,
    /// Highest `block_changed_ack` sequence seen (diagnostics/tests).
    pub highest_acknowledged_sequence: i32,
    /// Server `set_center_chunk` view anchor — the prefetch cone anchors
    /// here instead of at the last pose when the server moves the view
    /// center (vehicles, forced spectate, teleport lag).
    pub view_center_chunk: Option<(i32, i32)>,
    /// Per-item-registry-id cooldown state from `cooldown` S2C packets:
    /// `remaining_ticks`/`total_ticks` at 20 Hz, mirrored into
    /// `hud.item_cooldowns` as the hotbar wipe fraction.
    item_cooldowns: BTreeMap<i32, ItemCooldown>,
    /// Count of `container_click` commands the worker queue refused because
    /// it was full. A refused click never reaches the server, so the UI's
    /// prediction is unconfirmed: the window watches this counter and
    /// restores its slots from [`Self::open_screen`] /
    /// [`Self::player_inventory`] instead of leaving ghost items behind.
    pub dropped_container_clicks: u64,
    /// Latest `command_suggestions` reply awaiting chat-bar consumption
    /// (`transaction_id` matches [`Self::request_command_suggestion`]).
    pub command_suggestions: Option<ServerCommandSuggestions>,
    /// Revision bumped per stored reply — the window polls it once per
    /// frame instead of diffing the payload.
    pub command_suggestions_rev: u64,
    /// Monotonic C2S `command_suggestion` transaction counter.
    command_suggestion_tx: i32,
    /// Server-declared custom chat-completion words
    /// (`custom_chat_completions` S2C actions add/remove/set).
    pub custom_chat_completions: BTreeSet<String>,
    /// Revision for [`Self::custom_chat_completions`] mirroring into the
    /// chat bar's word set.
    pub custom_chat_completions_rev: u64,
    /// Deletion keys parallel to `hud.chat_lines`: `Some(index,
    /// signature)` for `player_chat` lines, `None` for unsigned/system
    /// lines. `delete_chat` retracts by signature (or index fallback);
    /// `reset_chat` clears both. Kept in sync by
    /// [`Self::reconcile_chat_keys`] even when host code appends to
    /// `hud.chat_lines` directly.
    chat_log_keys: std::collections::VecDeque<Option<ChatMessageKey>>,
    /// Launcher filesystem paths this session resolves assets against
    /// (`--gameDir`/`--assetsDir`/`--assetIndex`/`--version`/
    /// `--resourcePackDir`). Empty means env-lookup defaults only.
    pub session_paths: SessionPaths,
    /// Asset store root actually handed to the audio runtime (CLI wins over
    /// `MEGU_ASSETS_DIR`).
    pub resolved_assets_dir: Option<PathBuf>,
    /// Asset index id actually handed to the audio runtime (CLI wins over
    /// `MEGU_ASSET_INDEX`).
    pub resolved_asset_index: Option<String>,
    /// Window-0 player-inventory slot mirror: `container_set_content` /
    /// `container_set_slot` targeting window 0 lands here even without an
    /// `open_screen` — the `E`-key inventory renders from it.
    pub player_inventory: BTreeMap<i32, ItemStackComponents>,
    /// Window-0 carried (cursor) stack, when the server set one.
    pub player_carried: Option<ItemStackComponents>,
    /// `state_id` of the latest window-0 content sync (echoed on clicks).
    pub player_inventory_state_id: i32,
    /// `update_advancements` tree mirror keyed by advancement id.
    pub advancements: BTreeMap<String, LiveAdvancement>,
    /// `update_advancements` progress mirror keyed by advancement id.
    pub advancement_progress: BTreeMap<String, LiveAdvancementProgress>,
    /// Tab the server last selected via `select_advancements_tab`, or the
    /// tab we announced when opening the screen.
    pub advancements_tab: Option<String>,
    /// Resident metadata of the lazily compiled resource-pack bundle
    /// (atlas placements + blockstates + model stack + animations) built
    /// once when `MEGU_RESOURCE_PACK_DIR` points at a pack root
    /// containing `assets/`; absent env keeps the procedural fallback.
    /// The multi-MiB RGBA payloads never live here — they exist only in
    /// [`Self::pending_atlas_pixels`] until `upload_block_atlas` drops
    /// them, so steady state holds zero CPU atlas bytes and VRAM is the
    /// sole owner of atlas texels.
    pub atlas_meta: Option<CompiledAssetMeta>,
    /// CPU-side atlas RGBA + mip chain awaiting
    /// `GpuRenderer::upload_block_atlas`. Cleared to `None` the moment the
    /// upload is consumed — the GPU texture is then the only copy. A
    /// `SurfaceError::Lost` re-derives the payloads on demand through
    /// [`Self::request_atlas_reload`].
    pub pending_atlas_pixels: Option<PendingAtlasPixels>,
    asset_bundle_tried: bool,
    /// Result channel of the off-thread `megu-asset-bundle` compile armed by
    /// [`Self::request_asset_bundle`]. `Some` exactly while a worker is
    /// building; [`Self::poll_asset_bundle`] drains it with a non-blocking
    /// `try_recv`, so the frame thread never waits on the JAR decode, the
    /// atlas pack or the block-model parse that used to run at world join.
    asset_bundle_rx: Option<mpsc::Receiver<CompiledAssetBundleOutcome>>,
    /// Frames the window's full-reconcile bridge stays armed after a bundle
    /// landed. Attaching the catalog dirties every world section, and the
    /// bounded per-poll drain re-derives their meshes over the next frames —
    /// the renderer must re-read them or it keeps drawing the fallback
    /// geometry it already uploaded. Capped by
    /// `assets::ASSET_BUNDLE_REMESH_FRAMES`.
    pub asset_bundle_remesh_frames: u32,
    /// `WorldState::metrics.sections_rebuilt` the bridge last reconciled at —
    /// a full reconcile runs only when the drain actually rebuilt a section,
    /// so quiet frames cost one compare.
    pub asset_bundle_remesh_rebuilt: u64,
    /// Lifetime count of bridge reconciles — proves the seam ran.
    pub asset_bundle_remesh_syncs: u64,
    /// Per-item `getUseDuration`/`getUseAnimation`, as the `item_use` section of
    /// the pinned graphics-facts artifact. The artifact has one reader,
    /// [`visual_facts`], so this is a reference into the process-wide parse
    /// rather than a table of its own. `None` leaves the item's duration
    /// unresolved, which the hand renders as "no eat pose" rather than a guessed
    /// duration (audit HP-4).
    item_use_facts: Option<&'static visual_facts::ItemUseFacts>,
    /// UI item-icon atlas (`item_id → uv` + RGBA) packed from the same
    /// decoded `assets/*/textures/{item,block}` sprites the block atlas
    /// pass consumed — `window.rs` uploads `rgba` once and keeps the uv
    /// map for `UiCommand::ItemIcon` tessellation.
    pub item_icon_atlas: Option<megu_ui::draw::ItemIconAtlas>,
    /// Set when a bundle landed but `GpuRenderer::upload_block_atlas`
    /// has not consumed it yet (window.rs owns the GPU upload).
    pub asset_bundle_pending_upload: bool,
    /// Source-by-source record of the last asset discovery pass — which
    /// JAR/packs loaded, what they contributed, and what was skipped.
    pub asset_discovery: AssetDiscovery,
    /// Client-side command dispatcher seeded with the vanilla command-name
    /// set; `complete_suggestions` feeds chat autocomplete while typing.
    pub commands: CommandDispatcher,
    player_entity_id: Option<i32>,
    /// The account uuid this session joined with — `LocalPlayer`'s
    /// skin/slim parity key. `connect_with_paths_and_auth` seeds it from
    /// the login uuid; [`Self::set_local_player_uuid`] covers sessions the
    /// window assembles itself (offline fixtures, attached hosts). `None`
    /// resolves the all-zero uuid downstream, which still yields a valid
    /// default skin — never a missing player.
    local_player_uuid: Option<[u8; 16]>,
    /// The account name this session logged in with. The player list is the
    /// authoritative label once the server names the local player, so this is
    /// only the fallback [`Self::local_player_identity`] returns before that.
    local_player_name: String,
    /// Wire-shaped render mirror of the local player. Vanilla constructs
    /// `LocalPlayer` client-side at login (`ClientPacketListener.handleLogin`)
    /// — no `add_entity` ever arrives for it — so the spawn facts the
    /// entity render chain consumes are synthesized here from the pose and
    /// physics this session already simulates. Refreshed by
    /// [`Self::sync_local_player_render`].
    local_player_tracked: Option<TrackedEntity>,
    /// `yBodyRot` for [`Self::local_player_tracked`]: vanilla turns the
    /// body toward the movement heading while the player moves and holds
    /// it while idle. `None` until the first sync seeds it from look yaw.
    local_body_yaw_deg: Option<f32>,
    /// Permission level reported by the server for the local player.
    pub permission_level: u8,
    /// Death & respawn loop state — `player_combat_kill` /
    /// `set_health(<=0)` mark death, `respawn`/`set_health(>0)` clear it,
    /// and the window reads this to drive `Screen::Death` plus the
    /// input lock.
    pub death: DeathLoopState,
    /// Local player game mode mirrored from `game_event` id 3
    /// (`change_game_mode`): 0 survival, 1 creative, 2 adventure,
    /// 3 spectator. Drives the HUD vitals gate (`hud.game_mode`).
    pub game_mode: i32,
    /// `game_event` id 11 (`enable_respawn_screen`): `false` is
    /// vanilla's immediate respawn — the death screen never opens and
    /// `PERFORM_RESPAWN` re-requests automatically on death.
    pub respawn_screen_enabled: bool,
    /// `game_event` id 4 (`win_game`) with `value != 0` asks the client
    /// to roll credits before the respawn. Recorded for the future
    /// credits surface; cleared on `respawn`/`login` via
    /// [`Self::reset_dimension`].
    pub pending_end_credits: bool,
    pub hud: HudState,
    pub magic: MagicHudState,
    pub vfx: ClientVfxHost,
    pub motion: Option<DecodedMotionTrigger>,
    pub pose: Option<PlayerPose>,
    /// Frame pose derived by the window after this frame's physics/look
    /// update ([`RenderFramePose`]). Both crosshair raycasts, the mining
    /// target, and the block outline read it so a pick always matches the
    /// frame that is on screen; `None` falls back to the raw pose.
    render_frame_pose: Option<RenderFramePose>,
    pub camera_sync: Option<PlayerPose>,
    pub terrain_dirty: bool,
    /// Sections play events flagged since the last renderer sync —
    /// `GpuRenderer::update_live_terrain_tracked` reconciles exactly this
    /// set instead of scanning every world section. Column-level events
    /// (chunk data/unload, light updates) mark the column plus the four
    /// lateral neighbor columns so `MeshCache`'s boundary invalidation can
    /// never escape the tracked set.
    pub dirty_terrain_coords: BTreeSet<SectionCoord>,
    /// A non-incremental world transition (dimension reset, first sync)
    /// demands one legacy full reconcile before dirty tracking is trusted.
    pub terrain_full_sync: bool,
    /// The last poll crossed the translucent re-sort threshold, so
    /// resident-section orders may have changed outside the dirty set —
    /// the renderer runs its cheap order sweep on the next sync.
    pub terrain_order_sweep: bool,
    /// Upload payloads the off-thread `MeshJob::SectionMesh` lane and the
    /// same-frame priority-0 lane produced for sections `WorldState` has
    /// not re-derived yet. `window.rs` snapshots this into
    /// `GpuRenderer::external_sections` ahead of every terrain reconcile;
    /// entries are pruned each poll once their `content_epoch` or
    /// `world_revision` moves on.
    pub external_sections: BTreeMap<SectionCoord, ExternalSectionMesh>,
    /// Revision bumped on every `external_sections` mutation — the
    /// renderer mirror compares it against its synced revision and
    /// skips the delivery outright on steady frames (zero map clones).
    pub external_sections_rev: u64,
    /// Renderer-bound per-coord changes accumulated since the last
    /// [`Self::take_external_sections_delta`] drain — latest write wins
    /// per coord, so the drain carries each touched section exactly once
    /// no matter how many mutations landed between frames.
    external_section_delta: ExternalSectionsDelta,
    /// Worker-emitted official baked model faces by section. Entries are
    /// installed only after the matching packed mesh result passes the
    /// lane revision check, then shared into `ExternalSectionMesh` for the
    /// renderer's shaped-terrain upload lane.
    pub baked_sections: HashMap<SectionCoord, Arc<[BakedTerrainFace]>>,
    /// Worker-emitted fallback quads the packed integer-grid format cannot
    /// represent, by section — the crossing diagonal planes of plants above
    /// all. Shares the baked sidecar's install/remove lifecycle so the two
    /// can never disagree about which lane owns a section's shaped geometry.
    pub unpacked_sections: HashMap<SectionCoord, Arc<[Quad]>>,
    /// Bumped whenever shaped terrain provenance changes (worker face
    /// sidecar install/removal or external-section clear). Render-side
    /// caches key rebuilds off their section mesh revisions; this counter
    /// is the session-visible proof that the sidecar domain moved.
    pub shaped_terrain_revision: u64,
    /// Catalog/sprite table captured when the runtime asset bundle was
    /// built. Retained so the lazily-spawned section mesh pool receives
    /// the same configuration as the synchronous world mesher.
    block_model_catalog: Option<Arc<VanillaBlockModelCatalog>>,
    preloaded_block_model_catalog: Option<Arc<VanillaBlockModelCatalog>>,
    block_model_sprite_lookup: Option<Arc<BTreeMap<String, u32>>>,
    /// World-side coords whose CPU mesh copies were released after VRAM
    /// upload. A fresh renderer (device loss / surface re-create) owns no
    /// GPU copy of them, so [`Self::requeue_cpu_released_sections`]
    /// re-dirties the set and the mesh lanes rebuild the payloads.
    cpu_released_world_coords: BTreeSet<SectionCoord>,
    /// Lazily-spawned worker pool for `MeshJob::SectionMesh` bulk
    /// meshing — created only when a dirty tail actually exceeds the
    /// inline rebuild budget, so quiet or headless sessions never pay a
    /// thread.
    section_mesh_workers: Option<MeshJobPool>,
    /// `(coord, epoch)` bookkeeping deduplicating in-flight `SectionMesh`
    /// jobs and dropping results a newer dirty mark superseded.
    section_mesh_lane: SectionMeshLane,
    /// Off-thread lane candidates: coords the play events marked dirty
    /// that are still unmeshed and loaded. Pruned by
    /// [`Self::submit_offthread_sections`] each poll.
    offthread_candidates: BTreeSet<SectionCoord>,
    /// Per-poll scratch holding [`Self::offthread_candidates`] in
    /// submission order. Retained across polls so ranking a large dirty
    /// tail reuses one allocation instead of collecting a fresh `Vec`
    /// every frame — the candidate set is far wider than the per-poll
    /// submit cap, so that copy dominated the lane's fixed cost.
    offthread_order: Vec<SectionCoord>,
    /// Megu Settings → Video → Lazy Cave Meshing (default off pending
    /// central measurement): gates every meshing drain — the two
    /// `rebuild_dirty_bounded_ordered` calls and the off-thread
    /// `SectionMesh` candidate set — to sections the renderer's portal
    /// BFS can reach plus a one-ring prefetch. Already-built meshes are
    /// untouched; deferred sections stay dirty until wanted.
    pub lazy_cave_meshing: bool,
    /// Last computed wanted set — `Some` only while the toggle is on and
    /// a recompute has run. `mesh_cache.set_wanted_sections` mirrors it
    /// into the drains.
    mesh_wanted: Option<BTreeSet<SectionCoord>>,
    /// Camera section the current `mesh_wanted` was computed for.
    mesh_wanted_camera: Option<SectionCoord>,
    /// `WorldState::visibility_revision` the current `mesh_wanted`
    /// reflects.
    mesh_wanted_graph_rev: u64,
    /// When `mesh_wanted` was last recomputed — the 1 Hz fallback tick
    /// and the rate limit for mesh-install-triggered recomputes.
    mesh_wanted_at: Instant,
    /// A poll rebuilt sections since the last recompute: newly measured
    /// protrusion metadata can extend the renderer's reachable set, so
    /// the wanted set recomputes (rate-limited) on the next poll.
    mesh_wanted_rebuild_pending: bool,
    /// F3 gauge: dirty coords currently outside `mesh_wanted` (0 while
    /// the toggle is off).
    pub lazy_deferred_sections: usize,
    /// Wall time of the last poll's mesh-rebuild drains in
    /// milliseconds — the F3 "mesh build ms" reading.
    pub mesh_build_ms_last_poll: f64,
    /// `MeshJob::SectionMesh` jobs accepted by the worker queue,
    /// cumulative — proves the off-thread lane submits live.
    pub offthread_mesh_submitted: u64,
    /// `SectionMesh` results the drain accepted and published into
    /// [`Self::external_sections`], cumulative.
    pub offthread_mesh_completed: u64,
    /// `SectionMesh` results dropped because their section re-dirtied
    /// after the snapshot (stale revision), cumulative.
    pub offthread_mesh_stale: u64,
    /// Sections the priority-0 near-player lane rebuilt inline this
    /// session — the 0-frame-latency block-edit path.
    pub priority_zero_meshes: u64,
    /// Frame-budget governor override on [`Self::mesh_rebuild_budget`]
    /// (`usize::MAX` = unlimited): window.rs clamps it live per
    /// [`ThrottleStage`].
    pub governor_rebuild_cap: usize,
    /// Lifetime count of sections meshed by the camera-frustum +
    /// distance-ordered dirty drain in [`Self::poll`] — proves the
    /// ordered rebuild path executes live.
    pub ordered_rebuilds_count: u64,
    pub vfx_admitted: u64,
    pub vfx_rejected: u64,
    pub animation_packets: u64,
    pub animation_rejected: u64,
    pub motion_packets: u64,
    pub chat_message: Option<String>,
    pub hw_caps: HostHardwareCaps,
    pub compute_strategy: ComputeStrategy,
    pub paged_sections: PagedSectionPool,
    pub prefetcher: SpeculativeChunkPrefetcher,
    pub metrics_probe: CpuSampler,
    pub frame_timings: FrameTimingStats,
    /// Latest cached `/proc` + DRM host snapshot; refreshed at most every
    /// [`COMPACT_DEBUG_HUD_SYS_SAMPLE_INTERVAL_MS`] of accumulated frame time while
    /// the compact debug HUD is enabled.
    compact_debug_hud_host: Option<sys_metrics::HostMetricsSnapshot>,
    /// Frame milliseconds accumulated since the last host-metric sample.
    compact_debug_hud_sys_accum_ms: f32,
    /// Lifetime count of `sample_host_metrics` calls — the throttled
    /// `/proc`/DRM reads the compact debug HUD would otherwise do every frame.
    pub sys_sample_count: u64,
    /// Adaptive packed-nibble kernel autotuner seeded from
    /// `compute_strategy` and fed real frame WORK times (swapchain
    /// backpressure excluded) by
    /// `record_frame_and_refresh_compact_debug_hud` and real mesh-batch durations
    /// by [`Self::poll`].
    kernel_autotuner: KernelAutotuner,
    /// Counted `kernel_autotuner.observe_sample` feeds — proves the
    /// feedback loop actually executes live, not just exists.
    autotuner_sample_count: u64,
    /// Polls elapsed since the last kernel challenger probe; reaching
    /// [`KERNEL_PROBE_INTERVAL_POLLS`] arms one poll under the
    /// alternate [`ComputeKernelMode`].
    kernel_probe_polls: u64,
    /// The kernel mode this poll actually dispatches under —
    /// `kernel_autotuner.selected_mode()` on ordinary polls, the
    /// challenger mode during a probe. `observe_sample` credits the
    /// executed mode, never the incumbent by default, so challenger
    /// observations can actually flip `selected`.
    executed_kernel_mode: ComputeKernelMode,
    /// Counted challenger-probe dispatches — proves the probe loop
    /// executes live, not just exists.
    kernel_probe_count: u64,
    /// Jain–Chlamtac `P²` streaming frame-WORK-time quantiles (136 bytes
    /// each, zero heap): P95 feeds the anti-windup budget PID and the
    /// window's upload-budget edge; P99 is the live 1%-low telemetry.
    /// Work time excludes swapchain-acquire backpressure — see
    /// [`Self::record_frame_and_refresh_compact_debug_hud`].
    frame_p2_p95: P2QuantileEstimator,
    frame_p2_p99: P2QuantileEstimator,
    /// Anti-windup PID regulating the per-poll mesh-rebuild budget
    /// scale toward a 60 FPS-class frame WORK time from the streaming P95.
    pid_budget: PidBudgetController,
    /// Latest PID output in `[0.05, 1.0]`; `1.0` until the P² P95
    /// bootstraps its five markers. `mesh_rebuild_budget` multiplies
    /// by this.
    budget_scale: f64,
    /// Garivier–Moulines discounted-UCB bandit over four background
    /// mesh-drain profiles (`ducb_submit_cap` arm → off-thread
    /// submission cap). [`Self::poll`] consumes `select_arm` live each
    /// poll, executes that profile's drain bound, and credits the arm
    /// with the real frame/mesh timings it produced — so the bandit
    /// prices profiles by measured outcome and re-explores them when a
    /// regime switch (scene density, thermal) decays the stale winner.
    ducb: DiscountedUcbAutotuner<4>,
    /// The drain-profile arm [`Self::poll`] is executing this poll —
    /// `ducb.select_arm()` consumed live, then fed the timings that
    /// profile produced.
    ducb_arm_selected: usize,
    /// Counted `ducb.observe` feeds alongside `autotuner_sample_count`.
    ducb_sample_count: u64,
    /// Unified optimization policy resolved from the detected profile
    /// (refreshed by [`Self::apply_compute_strategy`]); the renderer
    /// consumes its `chunk_mesh`/`gpu_cull`/`shadow` projections.
    unified_plan: UnifiedOptimizationPlan,
    /// The three domain projections client-gpu applies: `chunk_mesh`
    /// (`Meshing` — arena record ordering), `gpu_cull` (`Lighting` —
    /// visibility/occlusion dispatch), `shadow` (`ShadowRendering`).
    domain_hints: ClientDomainHints,
    /// Times [`Self::apply_compute_strategy`] pushed the session strategy
    /// into a renderer.
    compute_strategy_apply_count: u64,
    /// Bounded `(window_id, recipe, make_all)` log of accepted
    /// `place_recipe` requests — the observable edge between the UI's
    /// `+` dispatch and the worker channel.
    pub place_recipe_requests: Vec<(u8, String, bool)>,
    /// Bounded `(book_type, open, filtering)` log of accepted
    /// `recipe_book_change_settings` requests — the same observable edge for
    /// the book toggle/filter button.
    pub recipe_book_settings_requests: Vec<(i32, bool, bool)>,
    /// Bounded log of accepted `recipe_book_seen_recipe` ids.
    pub recipe_book_seen_requests: Vec<String>,
    /// Per-deck integer-cell key each layered voxel-cloud mesh was last
    /// generated for: `(cloud_cx, cloud_cz, scroll_cell, cloud_layers,
    /// cloud_height_bits)`. Between key hits only the sub-cell X offset
    /// changes, which slides through the existing `SubWorld` model
    /// matrix instead of rebuilding the mesh. The
    /// [`generate_layered_voxel_clouds_with_atmosphere`] gate
    /// (`has_skylight` + `density >= MIN_SKY_ATMOSPHERE`) is evaluated
    /// before the deck loop — a closed gate drops every deck, so a
    /// dimension swap or orbit-ascent blend cannot reuse a stale sheet.
    cloud_deck_cache: [CloudDeckCache; 3],
    /// How many cloud decks `refresh_voxel_clouds` keeps resident and how
    /// they're shaded — set by `window.rs` from `CloudMode` x
    /// `VisualStylePreset`. `Vanilla` preserves the classic single-deck
    /// behaviour (greedy-meshed, no parallax/bob/hybrid optics).
    pub cloud_deck_mode: CloudDeckMode,
    has_vanilla_cloud_texture: bool,
    /// Composed frames that reused the cached cloud mesh with a
    /// matrix-only sub-cell scroll slide.
    pub cloud_mesh_reuses: u64,
    pub atmosphere_blender: BiomeAtmosphereBlender,
    pub chunk_fades: ChunkFadeTracker,
    pub subworlds: SubWorldRenderBank,
    /// Live mod portal gate table decoded from `PLK1`. Empty on vanilla and
    /// on portal-free modded sessions; while empty the refresh below is a
    /// constant-time no-op and every sub-world keeps `PORTAL_CLIP_DISABLED`.
    portal_links: PortalLinkTable,
    /// Malformed PLK1 frames seen on the live subworld channel. Direct callers
    /// receive the decode error from [`Self::apply_portal_links_payload`]; the
    /// network arm cannot return one, so it exposes the rejection here.
    pub portal_link_frames_rejected: u64,
    /// Center-of-mass hull facts keyed by `(subworld_id, dimension_id)` from
    /// SW6D records. The render bank stores pivot-adjusted model transforms,
    /// so these are the authoritative inputs for portal crossing evaluation.
    subworld_portal_bodies: BTreeMap<(u64, u32), SubWorldPortalBodyFacts>,
    /// Dimension-scoped keys of mirror entries this session synthesized.
    /// Tracking them separately prevents a real SW6D entry for the same key
    /// from being mistaken for a client-generated reflection.
    portal_mirror_keys: BTreeSet<PortalMirrorKey>,
    /// Entries whose `clip_keep` was assigned by the portal pass and therefore
    /// needs explicit reset when the straddle ends.
    portal_clipped_keys: BTreeSet<PortalSubworldKey>,
    /// Raw `DimId` slot of the dimension the last accepted SW6D record
    /// stream belongs to. Vanilla dimensions resolve from the dimension
    /// name directly; this covers custom dimensions, whose names hash into
    /// the legacy high-bit id space rather than a small registry slot.
    last_sw6d_record_dim: Option<u32>,
    /// Bodies in the latest refresh whose extents came from mesh bounds
    /// because no SW6D voxel/pivot facts exist. Network hulls should keep this
    /// at zero; nonzero is the observable sign of the fallback path.
    pub portal_body_geometry_fallbacks: usize,
    /// Raw `megu:portal_seamless_v1` (`MSP1`) frames captured by
    /// [`Self::apply_custom`], drained each frame by the window into the
    /// seamless dimension-transfer state machine. Bounded so a burst
    /// cannot grow without limit.
    seamless_portal_frames: VecDeque<Vec<u8>>,
    /// Raw `megu:mod_menu_open_v1` (`DMO1`) frames captured by
    /// [`Self::apply_custom`] in arrival order. The window owns the decode
    /// (`megu_ui::gui_bridge::decode_dynamic_menu_open`) and the runtime
    /// container screen it opens, so a malformed frame is reported where the
    /// screen would have been built. Bounded like the seam frames.
    mod_menu_frames: VecDeque<Vec<u8>>,
    /// `DMO1` frames dropped because [`Self::mod_menu_frames`] was full — the
    /// observable half of that bound.
    pub mod_menu_frames_dropped: u64,
    /// Newest decoded `megu:gui_v1` (`GGB1`) Tier-2 mod GUI batch. Decoded
    /// in [`Self::apply_custom`] the frame it arrives and taken by the
    /// window through [`Self::take_gui_bridge_batch`]; `None` — the vanilla
    /// default — keeps the HUD's lowering hook free.
    gui_bridge_batch: Option<megu_ui::gui_bridge::GuiBridgeBatch>,
    /// `megu:gui_v1` frames the codec refused (over caps, unbalanced
    /// scissors, truncated). The observable half of the fail-closed path:
    /// a rejected batch never reaches the draw list.
    pub gui_bridge_frames_rejected: u64,
    /// `FoodData.getSaturationLevel()` from the authoritative
    /// `set_health` packet, food-scale points. Vanilla's HUD never draws
    /// it; the opt-in hunger/saturation preview is the only consumer.
    pub food_saturation: f32,
    /// `megu:media_v1` (`MMV1`) wall-canvas lane: the chunk reassembler, the
    /// decoded texture cache and the resident placements.
    pub media: MediaLane,
    /// `ClientLevelData.is_flat` mirrored from the protocol client on
    /// `JoinGame`/`Respawn` via [`WorkerMessage::WorldFlat`] — `true`
    /// when the server spawned the client into a flat-worldgen
    /// dimension. Read by the window to drive
    /// `GpuRenderer::set_world_is_flat`.
    world_is_flat: bool,
    subworld_sync_received_at: Option<Instant>,
    /// SW6D-flagged sub-world the local player pilots (pose `flags` bit
    /// [`SUBWORLD_POSE_PLAYER_ABOARD`]); `None` while the latest snapshot
    /// marks no sub-world as player-controlled.
    player_subworld_id: Option<u64>,
    /// Monotone revision bumped whenever any HUD-visible field mutates
    /// (chat, scoreboard, actionbar, title, health/hunger/hotbar,
    /// subtitle, magic HUD). The window's sync skips the `HudState`
    /// clone while the revision is unchanged.
    pub hud_revision: u64,
    /// The last `hud_revision` the window consumed via
    /// [`Self::sync_hud_to`]; `u64::MAX` until the first sync.
    pub last_synced_hud_revision: u64,
    /// Lifetime count of skipped HUD clones — proves the revision gate
    /// fires on idle frames.
    pub hud_sync_skips: u64,
    /// Registered kinetic parts keyed by stable part id; resolved into
    /// [`InstancedPartRecord`]s by [`Self::sync_kinetic_network_rpm`].
    kinetic_parts: BTreeMap<u32, KineticPartSpec>,
    /// Live wire positions to their render-part ids. Coordinate-keyed and
    /// touched per part per frame, so it hashes through `CoordMap`'s
    /// zero-seeded word mixer instead of SipHash.
    kinetic_pos_to_id: CoordMap<(i32, (i32, i32, i32)), u32>,
    /// Latest wire telemetry for the active dimension, keyed by world position.
    kinetic_telemetry: CoordMap<(i32, i32, i32), KineticSyncRecord>,
    /// Dimension-scoped telemetry mirror keyed `(dimension_id, pos)`; the
    /// legacy render map above contains only the active dimension.
    kinetic_telemetry_dimensioned: CoordMap<(i32, (i32, i32, i32)), KineticSyncRecord>,
    /// Dimension/generation-aware chunked snapshot reassembler (`KNT1`).
    kinetic_reassembler: KineticSyncReassembler,
    /// Lifecycle store keyed by `(dimension_id, pos)` shared with mesh consumers.
    kinetic_sync_store: KineticSyncStore,
    /// Live angle accumulator, independent for each wire-synchronized part.
    kinetic_live_angles: CoordMap<u32, f32>,
    /// Per-`mesh_kind` scratch record lists retained between syncs — the
    /// swap in `sync_kinetic_network_rpm` trades the fresh list for the
    /// batch's stale one, so steady-state frames allocate nothing.
    kinetic_scratch: BTreeMap<u32, Vec<InstancedPartRecord>>,
    /// Current shared kinetic network speed in RPM.
    pub kinetic_network_rpm: f32,
    /// Seconds of accumulated network run time; `phase = phase0 +
    /// rpm * ratio * TAU/60 * t` reads from it.
    kinetic_time_secs: f32,
    /// Allocating counter for `register_kinetic_part` return ids.
    next_kinetic_part_id: u32,
    /// `mesh_kind` per block-state name whose rotating template is the block's
    /// own JAR-baked model (`mesh_kind >= KINETIC_FIRST_JAR_MESH_KIND`).
    kinetic_jar_template_kinds: BTreeMap<String, u32>,
    /// Block-state names the block-model catalog had no geometry for at the last
    /// attempt. Cleared whenever a catalog is (re)attached, so a late JAR load
    /// upgrades a fallback part instead of leaving it on the procedural shape.
    kinetic_jar_template_misses: BTreeSet<String>,
    /// Next `mesh_kind` for a JAR-baked kinetic template.
    next_kinetic_jar_kind: u32,
    /// Kinetic parts rendering the block's own JAR model.
    kinetic_jar_template_parts: u64,
    /// Kinetic parts that fell back to the procedural family template because the
    /// block had no loaded JAR model — the observable half of that fallback.
    kinetic_fallback_template_parts: u64,
    /// Block names that took the procedural fallback (logged once per name).
    kinetic_fallback_block_names: BTreeSet<String>,
    pub vanilla_plus_cfg: VanillaPlusPipelineConfig,
    pub nature_mod_registry: NatureModRegistry,
    /// Latest `megu:mod_registry_sync_v1` (`MRS1`) frame — maps dynamic
    /// block-state ids (at/past the vanilla table) and item ids to their
    /// real `namespace:name`s for the goggles HUD and looking-at overlay.
    pub mod_registry: Option<ClientModRegistry>,
    /// `MRS1` frames that failed to decode (diagnostics parity with
    /// `vfx_rejected`/`animation_rejected`).
    pub mod_registry_rejected: u64,
    /// Latest structured server/local mod-sync mismatch (`MSY1` consumer).
    pub mod_sync_diff: Option<LiveModSyncDiff>,
    /// `MSY1` frames rejected by the bounded consumer.
    pub mod_sync_rejected: u64,
    /// Root hash already acknowledged through `MSH1`; repeat matching
    /// manifests do not spam the bounded worker queue.
    mod_sync_ack_root: Option<[u8; 32]>,
    /// Mod-JAR `assets/*/lang` translation table loaded for `ui_locale`;
    /// `None` until first use so connect stays lazy.
    mod_translations: Option<ModTranslationTable>,
    /// Generated `resourcepacks/megu_auto_ja_jp` overlay, active only when
    /// the pack is present in the configured bottom-to-top pack stack.
    auto_translation_overlay: Option<BTreeMap<String, String>>,
    /// UI locale code the window pushes (`settings.locale.code()`),
    /// normalized the way `ModTranslationTable::load` expects.
    ui_locale: String,
    /// The latest decoded `SSN1` season sync, or `None` before the first
    /// `megu:season_v1` frame (and on seasonless dimensions).
    pub latest_season: Option<SeasonWireSync>,
    /// Live seasonal ambience input derived from `latest_season`; the
    /// neutral seasonless fallback until a Season Mod frame arrives.
    pub season_ambience: SeasonAmbienceInput,
    /// Retained nature-ambience particle simulation, ticked once per world
    /// tick inside [`Self::poll`] from `nature_env` + `season_ambience`.
    pub nature_ambience: NatureAmbienceState,
    /// Vanilla `level_particles` billboard store — the packet particle
    /// stage. Bounded by
    /// [`MAX_VANILLA_PARTICLES`](megu_client_mesh::ber_instancing::MAX_VANILLA_PARTICLES)
    /// (vanilla's per-render-layer `ParticleEngine` cap), ticked once per
    /// world tick inside [`Self::poll`], and cleared with the level on a
    /// dimension change the way vanilla rebuilds its `ParticleEngine`.
    pub vanilla_particles: VanillaParticleWorld,
    /// Monotonic counter mixing the packet jitter stream, so two identical
    /// `level_particles` bodies do not produce identical particles.
    level_particle_sequence: u64,
    /// World-sampled ambience spawn hints. The render loop refreshes the
    /// site lists each frame; [`Self::poll`] feeds in the camera `origin`
    /// and the live `season_ambience`.
    pub nature_env: NatureAmbienceEnv,
    /// Atmosphere target with the season tint stripped: the value the
    /// blender would hold if no `SSN1` frame had ever arrived.
    base_atmosphere_target: AtmosphereParams,
    /// The target last installed by the season path, used to detect an
    /// external `set_target` between two season frames.
    seasoned_atmosphere_target: Option<AtmosphereParams>,
    /// Opt-in tactile & sky micro-effect configuration. The default is
    /// `TactilePreset::Off`, which keeps the engine completely silent
    /// until `set_tactile_config` installs `Subtle`/`Fancy`.
    tactile_config: TactileEffectsConfig,
    /// Retained tactile-effect particle sim seeded with the session's
    /// VFX hardware tier; ticked once per world tick inside
    /// [`Self::poll`] and stepped per frame by `step_tactile_frame`.
    tactile_sim: TactileEffectsSim,
    /// Latest deterministic night-sky layer (shooting stars + aurora
    /// bands) evaluated in `step_tactile_frame` from the live season.
    latest_night_sky_drama: NightSkyDrama,
    /// Latest opt-in camera micro-physics offset; exact zero while the
    /// preset is `Off` or `subtle_camera_motion` is disabled.
    latest_camera_micro_offset: CameraMicroOffset,
    /// Latest environment audio occlusion/reverb/muffle hint.
    latest_audio_hint: EnvironmentAudioHint,
    /// Listener-underwater flag streamed to the dedicated mix thread's
    /// `AudioCmd::UpdateListener`; the window layer derives it from
    /// [`Self::latest_audio_hint`]'s `underwater_lowpass`.
    listener_submerged: bool,
    /// Monotonic event counter seeding deterministic effect hashing for
    /// the `on_*` emit entry points.
    tactile_event_tick: u64,
    /// Pose captured by the previous `step_tactile_frame`, used to derive
    /// camera micro-physics velocities from the live pose stream.
    tactile_last_pose: Option<PlayerPose>,
    /// Seconds since [`Self::tactile_last_pose`] last moved — the interval
    /// the latched velocity was measured over.
    tactile_pose_age: f32,
    /// Velocity latched from the last pose move, held across the sub-tick
    /// frames between physics ticks.
    tactile_camera_velocity: (f32, f32),
    /// Landing impulse queued by `on_footstep_or_landing`, consumed by
    /// the next `step_tactile_frame` camera-dip step.
    tactile_landing_impulse: f32,
    last_motion_delta: [f64; 2],
    /// One-refresh 360-degree prefetch boost ring emitted at a teleport
    /// arrival anchor before velocity-cone lookahead resumes.
    prefetch_arrival_ring: BTreeMap<(i32, i32), f32>,
    /// Jump delta already consumed as a teleport, so repeated refreshes of
    /// the same movement sample do not keep resetting the forward cone.
    prefetch_last_jump_delta: Option<[f64; 2]>,
    last_vfx_tick: Instant,
    last_animation_tick: Instant,
    /// Client-side wall-clock seconds driving `.mcmeta` sprite animation.
    /// Vanilla reticks `TextureManager` once per client tick (50 ms)
    /// regardless of server `time_of_day`, so this runs off `poll`'s own
    /// heartbeat rather than `world_time_ticks` (which wraps at 24 000
    /// and follows server `set_time` jumps).
    atlas_anim_clock: f64,
    last_atlas_anim_tick: Instant,
    /// Section-revision + mutation-counter-keyed cache for the ±8
    /// placed-block dynamic-light scan — `RefCell` so the
    /// `&self`-only [`Self::collect_dynamic_lights`] signature stays
    /// unchanged while steady-state frames skip the 4,913-cell sweep
    /// entirely.
    placed_light_scan: RefCell<PlacedLightScanCache>,
    nature_ambience_scan: RefCell<NatureAmbienceScanCache>,
    /// Injected biome audio catalog for fixtures; `None` resolves the
    /// process-wide [`biome_audio_catalog`].
    biome_audio_catalog_override: Option<&'static BiomeAudioCatalog>,
    /// `BiomeAmbientSoundsHandler.moodLevel`: the ramping dark-enclosure
    /// meter (`0.0..=1.0`) that fires the biome's `mood_sound` when full.
    cave_mood: f32,
    /// `AmbientSoundHandler` bookkeeping for
    /// `UnderwaterAmbientSoundHandler`: whether the
    /// `ambient.underwater.loop` channel is sounding, how many ticks the eye
    /// has stayed submerged, and the additions re-roll cooldown.
    underwater_ambience_active: bool,
    underwater_ticks: u32,
    underwater_additions_cooldown: u32,
    /// `LevelRenderer.rainSoundTime` slice: ticks until the rain ambience may
    /// play again.
    rain_sound_cooldown: u32,
    /// Deterministic `RandomSource` stand-in for the ambience lanes; vanilla
    /// draws from an unseeded source, Megu seeds it so replays and tests stay
    /// bit-stable (the rule [`MusicManager`] already keeps).
    ambience_rng: u64,
    /// Emission telemetry for the three client-side ambience lanes — none of
    /// them has a packet to count, so a silenced lane must be visible.
    pub ambient_telemetry: AmbientSoundTelemetry,
    /// Newest decoded `megu:lod_v1` column summary per chunk, bounded by
    /// [`MAX_LOD_SERVER_COLUMNS`]. `LodManager` stores summaries built from
    /// section views (`insert_column`) and has no frame-ingest entry point
    /// yet, so server columns land here decoded until that seam exists.
    /// Stays on `std::collections::HashMap`: the crate-private
    /// [`Self::lod_server_columns`] accessor in `world_mirror` returns
    /// `&HashMap<..>`, so moving this map to `CoordMap` would change an
    /// existing signature outside this module. The two revision maps below
    /// carry no such accessor and do move.
    lod_server_columns: HashMap<(i32, i32), megu_client::lod::LodFrame>,
    /// Per-column revision the LOD summary was last built from, so a steady
    /// frame summarizes nothing. Chunk-keyed and read once per drawn column
    /// per frame, so it hashes through `CoordMap`.
    lod_column_revisions: CoordMap<(i32, i32), u64>,
    /// Chunk columns whose summary input moved since the last LOD pass —
    /// block edits mark the edited column (and its face-adjacent neighbours
    /// across a chunk border) here. `lod_world_epoch` deliberately ignores
    /// block edits, because folding one grass/water update into it forced a
    /// full loaded-column sweep (~26k section lookups) on the next frame.
    lod_dirty_columns: BTreeSet<(i32, i32)>,
    /// Content revision of the `megu:lod_v1` frame backing a column that has
    /// no full-detail world data: the frame ledger's accepted count when that
    /// column's latest frame was stored. Renderers key cached column geometry
    /// on [`Self::lod_column_content_revision`] so a stored frame that did not
    /// change never re-meshes.
    lod_frame_column_revisions: CoordMap<(i32, i32), u64>,
    /// Moves every time the set of columns backed by full-detail geometry
    /// changes — an off-thread lane mesh published, a synchronous rebuild
    /// landed, a section/column unloaded, or the dimension reset. See
    /// [`Self::lod_full_detail_epoch`].
    lod_full_detail_epoch: u64,
    /// World mutation epoch the last LOD pass ran at — the gate that makes a
    /// steady frame zero work instead of a per-column revision sweep.
    lod_sync_epoch: Option<u64>,
    /// `megu:lod_v1` frame ledger: accepted, rejected, dropped, and the
    /// accepted count the last [`LiveSession::sync_lod_columns`] consumed.
    pub lod_frames_accepted: u64,
    pub lod_frames_rejected: u64,
    pub lod_frames_dropped: u64,
    lod_frames_synced: u64,
    /// Data-driven per-state top/side average colors sampled directly from the
    /// loaded block texture atlas (`upload_pending_atlas`), so distant LOD
    /// renders every vanilla/resource-pack/mod block in its true texture color
    /// even without `assets/map_colors_1211.json`.
    pub(in crate::live_session) lod_state_palette: HashMap<u32, LodStatePaletteEntry>,
    pub(in crate::live_session) lod_palette_epoch: u64,
    /// When `true` (inside [`Self::poll`]'s packet drain loop), chunk/block
    /// handlers coalesce expensive acoustic and prefetcher refreshes to run
    /// at most once after the loop instead of once per packet.
    defer_poll_side_effects: bool,
    poll_acoustics_dirty: bool,
    poll_prefetcher_dirty: bool,
}

/// Alpha-weighted average sRGB colors of one block state's top and side faces,
/// extracted directly from the loaded [`megu_client_mesh::PackedAtlas`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::live_session) struct LodStatePaletteEntry {
    pub top_rgb: [u8; 3],
    pub side_rgb: [u8; 3],
    /// True when the side face must NOT be biome-tinted (e.g. `grass_block`).
    pub side_untinted: bool,
}
