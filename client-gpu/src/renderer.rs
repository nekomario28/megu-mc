// SPDX-License-Identifier: LGPL-3.0-or-later
//! Real `wgpu` renderer: packed-vertex terrain pipelines, the `client-ui`
//! RGBA overlay blit, a depth-buffered camera, and a device-validated Megu
//! native WGSL shaderpack hook that never crashes — any rejection falls back
//! to the built-in pipeline with a human-readable notice.
#[cfg(test)]
mod tests;
// --- renderer submodules (generated; edit the module files, not this list) ---
mod arena_upload;
mod atlas_pipelines;
mod atlas_upload;
mod capture;
mod compact_vertex;
mod device;
mod entity_meshes;
mod entity_staging;
mod error;
mod frame;
mod frame_uniforms;
mod gpu_culling;
mod gpu_errors;
mod growth;
mod init;
mod lod_and_maps;
mod map;
mod overlays;
mod paper_doll;
mod pipeline;
mod pipeline_states;
mod pipelines;
mod portal;
mod portal_frames;
mod post_chain_frames;
mod rings;
mod section_geometry;
mod shadow;
mod shadow_csm;
mod shadow_frames;
mod sky_and_frame;
mod sky_env;
mod terrain_streaming;
mod terrain_types;
mod ui_upload;
mod uniforms;
mod world_env;
pub use arena_upload::CullVerdicts;
pub use arena_upload::TRANSLUCENT_META_WGSL;
pub use arena_upload::TransferTopologyBudget;
pub use arena_upload::UploadStagingRing;
pub use arena_upload::aabb_in_frustum_pvertex;
pub use arena_upload::frustum_planes_from_view_proj;
pub use arena_upload::hard_floor_upload_budget;
pub use arena_upload::is_subpixel_section;
pub use arena_upload::morton3d;
pub use arena_upload::opaque_section_sort_key;
pub use arena_upload::region_center_dist2;
pub use arena_upload::region_opaque_wgsl;
pub use arena_upload::section_frustum_visible;
pub use arena_upload::section_morton_key;
pub use arena_upload::sort_regions_front_to_back;
pub use arena_upload::translucent_batched_terrain_wgsl;
pub use capture::screenshot_output_path;
pub use capture::spawn_rgba_png_write;
pub use capture::write_rgba_png;
pub use compact_vertex::compact_arena_representable;
pub use compact_vertex::compact_arena_words;
pub use compact_vertex::compact_caster_wgsl;
pub use compact_vertex::compact_pack_terrain_wgsl;
pub use compact_vertex::compact_terrain_wgsl;
pub use compact_vertex::cutout_camrel_wgsl;
pub use compact_vertex::region_section_word;
pub use compact_vertex::stage_compact_verts;
pub use compact_vertex::stage_compact_verts_with_smooth_lighting;
pub use device::AdapterReport;
pub use device::GpuDevice;
pub use device::adapter_report;
pub use device::clamp_requested_limits;
pub use device::format_adapter_report;
pub use device::gpu_device_for_test;
pub use device::gpu_required;
pub use device::negotiated_device_limits;
pub use device::optional_device_features;
pub use device::probe_adapters;
pub use device::request_gpu_device;
pub use device::skip_without_gpu;
pub use entity_meshes::BerMaterialSlot;
pub use entity_meshes::EntityBerGeometry;
pub use entity_meshes::TexturedEntityBerMesh;
pub use entity_meshes::append_entity_flame_quads;
pub use entity_meshes::build_entity_ber_geometry;
pub use entity_meshes::build_entity_ber_geometry_into;
pub use entity_meshes::lit_subworld_mesh;
pub use entity_meshes::vanilla_light_brightness;
pub use error::RendererError;
pub use gpu_errors::GpuErrorClass;
pub use gpu_errors::GpuErrorCounts;
pub use gpu_errors::describe_gpu_error;
pub use gpu_errors::gpu_error_class;
pub use gpu_errors::gpu_error_counts;
pub use gpu_errors::record_gpu_device_lost;
pub use gpu_errors::record_gpu_error;
pub use growth::GrowBuffer;
pub use growth::MeshBuffers;
pub use growth::RING_CAPACITY_FLOOR;
pub use growth::grow_capacity;
pub use growth::typed_buffer;
pub use map::HELD_MAP_ITEM_SCALE;
pub use map::HELD_MAP_PARCHMENT_MAX;
pub use map::HELD_MAP_PARCHMENT_MIN;
pub use map::HELD_MAP_PARCHMENT_VERTS;
pub use map::HELD_MAP_PIXEL_SCALE;
pub use map::ITEM_FRAME_GLOW_MAP_LIGHT;
pub use map::LiveMapStageRequest;
pub use map::LiveMapSurfaceKind;
pub use map::MAP_DECORATION_LABEL_SCALE_MAX;
pub use map::MAP_DECORATION_LABEL_TEXT_LIFT;
pub use map::MAP_DECORATION_LABEL_Z;
pub use map::MAP_DECORATION_QUAD_XY;
pub use map::MAP_DECORATION_Z_STEP;
pub use map::MAP_GUI_FULLBRIGHT_LIGHT;
pub use map::MAP_SURFACE_EDGE;
pub use map::MAP_SURFACE_VERTS;
pub use map::MAP_SURFACE_Z;
pub use map::MapDecorationFact;
pub use map::MapDecorationFacts;
pub use map::MapPoseOp;
pub use map::MapStageVertex;
pub use map::VANILLA_BORDER_SCROLL_PERIOD_MS;
pub use map::WORLD_BORDER_GROWING_RGB;
pub use map::WORLD_BORDER_SHRINKING_RGB;
pub use map::WORLD_BORDER_STATIONARY_RGB;
pub use map::WORLD_BORDER_UV_WRAP_BLOCKS;
pub use map::WorldBorderBounds;
pub use map::WorldBorderQuad;
pub use map::first_person_map_quads;
pub use map::forcefield_scroll;
pub use map::held_map_item_pose;
pub use map::held_map_tilt;
pub use map::item_frame_map_light;
pub use map::item_frame_map_pose;
pub use map::item_frame_map_quads;
pub use map::map_decoration_depth;
pub use map::map_decoration_facts;
pub use map::map_decoration_facts_unavailable_reason;
pub use map::map_decoration_label_pose;
pub use map::map_decoration_label_scale;
pub use map::map_decoration_pose;
pub use map::map_decoration_renders;
pub use map::one_handed_map_pose;
pub use map::two_handed_map_pose;
pub use map::world_border_margin_blocks;
pub use map::world_border_wall_alpha;
pub use map::world_border_walls;
pub use overlays::EntityOutlineTriangle;
pub use overlays::FirstPersonUseKind;
pub use overlays::FirstPersonViewmodel;
pub use overlays::GAMEPLAY_OVERLAY_WGSL;
pub use overlays::GameplayScreenOverlay;
pub use paper_doll::DEBUG_LINE_QUAD_VERTICES;
pub use paper_doll::DEBUG_LINE_TOPOLOGY;
pub use paper_doll::DebugLineUniforms;
pub use paper_doll::INVENTORY_PREVIEW_LIGHT_0;
pub use paper_doll::INVENTORY_PREVIEW_LIGHT_1;
pub use paper_doll::InventoryPaperDollDraw;
pub use paper_doll::InventoryPaperDollPass;
pub use paper_doll::InventoryPaperDollVertex;
pub use paper_doll::MAX_DEBUG_LINES;
pub use paper_doll::SELECTION_OUTLINE_ALPHA;
pub use paper_doll::block_atlas_sampler_for_mipmap_levels;
pub use paper_doll::block_selection_outline_lines;
pub use paper_doll::clamp_paper_doll_viewport;
pub use paper_doll::debug_line_width_px;
pub use paper_doll::inventory_paper_doll_light;
pub use pipeline::RenderPipelineDesc;
pub use pipeline::build_render_pipeline;
pub use pipeline::make_bind_group;
pub use pipeline::make_bind_group_layout;
pub use pipeline::make_index_buffer;
pub use pipeline::make_pipeline_layout;
pub use pipeline::make_shader;
pub use pipeline::make_uniform_buffer;
pub use pipeline::make_vertex_buffer;
pub use pipeline::sampler_bgl_entry;
pub use pipeline::storage_bgl_entry;
pub use pipeline::texture_bgl_entry;
pub use pipeline::uniform_bgl_entry;
pub use pipeline_states::OFFSCREEN_FORMAT;
pub use pipeline_states::select_composed_depth_store_op;
pub use pipeline_states::select_depth_store_op;
pub use portal::MAX_SEAMLESS_PORTAL_GATES;
pub use portal::MAX_SEAMLESS_PORTAL_VIEWS;
pub use portal::PORTAL_COMPOSITE_WGSL;
pub use portal::PORTAL_STENCIL_WGSL;
pub use portal::SeamlessPortalPassConfig;
pub use portal::build_nested_portal_camera_uniforms;
pub use portal::build_portal_camera_uniforms;
pub use portal::portal_half_space_clip_plane;
pub use rings::UNTEXTURED_PARTICLE_UV;
pub use section_geometry::ExternalSectionMesh;
pub use section_geometry::FluidSurface;
pub use section_geometry::LiveSectionGeometry;
pub use section_geometry::QUAD_DIAGONAL_FLIP_BIT;
pub use section_geometry::QUAD_INDEX_PATTERN;
pub use section_geometry::apply_external_sections_delta;
pub use section_geometry::external_packed_digest;
pub use section_geometry::external_section_valid;
pub use section_geometry::quad_index_pattern;
pub use section_geometry::rotate_opaque_quads_for_shared_index;
pub use section_geometry::section_geometry;
pub use section_geometry::translucent_order_digest;
pub use shadow::composed_shadow_wgsl;
pub use shadow::shaped_cutout_lit_wgsl;
pub use shadow::sky_wgsl;
pub use shadow::sky_wgsl_f16;
pub use shadow::sky_wgsl_with_moon_phase;
pub use shadow::subworld_caster_digest;
pub use shadow::terrain_wgsl;
pub use shadow::terrain_wgsl_f16;
pub use shadow_csm::CascadeOrtho;
pub use shadow_csm::aabb_in_cascade;
pub use shadow_csm::cascade_world_aabb;
pub use shadow_csm::draw_light_mask;
pub use shadow_csm::region_world_aabb;
pub use sky_and_frame::CaptureFrameMeta;
pub use sky_and_frame::CapturedFrame;
pub use sky_and_frame::ComposedFrame;
pub use sky_and_frame::F3SectionStats;
pub use sky_and_frame::SKY_DEPTH_COMPARE;
pub use terrain_types::EntityNameplate;
pub use terrain_types::LOD_TERRAIN_VERTEX_BYTES;
pub use terrain_types::LOD_TERRAIN_VERTEX_LAYOUT;
pub use terrain_types::LOD_TERRAIN_WGSL;
pub use terrain_types::LitTerrainVertex;
pub use terrain_types::LodTerrainVertex;
pub use terrain_types::MAX_ENTITY_NAMEPLATES;
pub use terrain_types::MAX_ENTITY_NAMEPLATE_QUADS;
pub use terrain_types::NAMEPLATE_FILL_UV;
pub use terrain_types::NAMEPLATE_WGSL;
pub use terrain_types::NameplateQuad;
pub use terrain_types::NameplateUniforms;
pub use terrain_types::ShaderpackAttempt;
pub use terrain_types::StainedCasterVertex;
pub use terrain_types::VANILLA_NAME_TAG_BACKGROUND_ARGB;
pub use terrain_types::VANILLA_NAME_TAG_DISTANCE_SQR;
pub use terrain_types::VANILLA_NAME_TAG_LINE_HEIGHT_PX;
pub use terrain_types::VANILLA_NAME_TAG_OPAQUE_ARGB;
pub use terrain_types::VANILLA_NAME_TAG_SCALE;
pub use terrain_types::VANILLA_NAME_TAG_SEE_THROUGH_ARGB;
pub use terrain_types::VANILLA_NAME_TAG_VERTICAL_OFFSET;
pub use terrain_types::WaterVertex;
pub use terrain_types::argb_to_rgba;
pub use terrain_types::nameplate_quads;
pub use uniforms::FrameUniforms;
pub use uniforms::SectionUniforms;
pub use uniforms::TERRAIN_VERTEX_LAYOUT;
pub(crate) use arena_upload::view_proj_row_major;
pub(crate) use capture::map_rgba_readback;
pub(crate) use entity_meshes::entity_quad_tint;
pub(crate) use pipeline_states::DEPTH_FORMAT;
pub(crate) use pipeline_states::depth_state;
pub(crate) use rings::particle_uv_rect;
pub(crate) use section_geometry::FACE_CUTOUT_MIPPED;
pub(crate) use section_geometry::FACE_TINT_GRASS_TOP;
use arena_upload::ArenaSlot;
use arena_upload::BFS_PROTRUSION_SCAN_BLOCKS;
use arena_upload::BakedBatchCounts;
use arena_upload::COMPOSITE_IDENTITY;
use arena_upload::CompletedSectionGeometry;
use arena_upload::CullBfsSlot;
use arena_upload::CullBfsSlotsKey;
use arena_upload::CullCacheKey;
use arena_upload::CullSectionSoa;
use arena_upload::HIZ_RESPLAT_CADENCE;
use arena_upload::HIZ_RESPLAT_EPSILON;
use arena_upload::RegionArena;
use arena_upload::TerrainBundleKey;
use arena_upload::TranslucentBatchCounts;
use arena_upload::UiBundleKey;
use arena_upload::camera_focal_y_px;
use arena_upload::emitted_section_count;
use arena_upload::order_regions;
use arena_upload::push_aux_lit_draw;
use arena_upload::push_baked_quad_draw;
use arena_upload::push_lit_draw;
use arena_upload::push_translucent_ber_draw;
use arena_upload::section_draw_mask;
use arena_upload::section_protrusion;
use arena_upload::strategy_upload_defaults;
use atlas_pipelines::AnimatedSprite;
use atlas_pipelines::AtlasGpu;
use atlas_pipelines::CompositeGpu;
use atlas_pipelines::CutoutGpu;
use atlas_pipelines::LIT_TERRAIN_VERTEX_LAYOUT;
use atlas_pipelines::LitTerrainGpu;
use atlas_pipelines::STAINED_CASTER_LAYOUT;
use atlas_pipelines::SharpenGpu;
use atlas_pipelines::SpriteIndexCache;
use atlas_pipelines::SpriteLookup;
use atlas_pipelines::StainedGpu;
use atlas_pipelines::UI_QUAD_VERTEX_LAYOUT;
use atlas_pipelines::UiQuadGpu;
use atlas_pipelines::UiQuadVertex;
use atlas_pipelines::WATER_VERTEX_LAYOUT;
use atlas_pipelines::WaterGpu;
use atlas_pipelines::sprite_index_of;
use atlas_pipelines::ui_quad_wgsl;
use atlas_pipelines::visual_env_bind_group;
use capture::GPU_READBACK_TIMEOUT;
use capture::decoded_texture_is_valid;
use capture::upload_color_texture;
use capture::upload_data_texture;
use capture::upload_world_image;
use compact_vertex::REGION_VERTEX_BYTES;
use device::adapter_is_software_fallback;
use entity_meshes::build_entity_ber_geometry_mapped_into;
use entity_staging::PrecipitationColumnCache;
use map::CanvasStageTexture;
use map::LiveMapStage;
use map::MAP_EDGE;
use map::MapStageGpu;
use map::MapStageTexture;
use map::compose_map_pixels;
use map::viewmodel_map_projection;
use overlays::composite_optics_lane;
use overlays::env_tone_wetness;
use overlays::gameplay_overlay_for_style;
use overlays::rasterize_outline_triangle;
use pipeline_states::ALPHA_BLEND;
use pipeline_states::CASTER_FRAME_REL_WGSL;
use pipeline_states::debug_line_depth_stencil;
use pipeline_states::lod_terrain_depth_stencil;
use pipeline_states::translucent_section_distance2;
use pipeline_states::translucent_section_order;
use portal::PortalGateUniformGpu;
use portal::PortalGroupSelect;
use portal::PortalPassUniformBlock;
use portal::PortalRiftUniformGpu;
use portal::PortalTargetGpu;
use portal::SeamlessPortalPassGpu;
use portal::pack_portal_rift_uniform;
use portal::portal_depth_bounds;
use portal::portal_gate_uniform;
use portal::portal_group_matches;
use rings::DynamicGeometryRing;
use rings::MAX_DYNAMIC_QUADS;
use rings::ParticleBillboardGpu;
use rings::ParticleInstanceRing;
use rings::append_dynamic_quad;
use rings::dynamic_geometry_digest;
use rings::particle_instancing_supported;
use rings::partition_terrain_instances;
use rings::stage_dynamic_geometry;
use rings::stage_particle_instances;
use section_geometry::LiveTerrainSection;
use section_geometry::PendingSectionUpload;
use section_geometry::ShapedTerrainGeometry;
#[cfg(test)]
use section_geometry::append_baked_face;
use section_geometry::{append_baked_face_with_smooth_lighting, append_unpacked_quad_with_smooth_lighting};
use section_geometry::build_translucent_tail;
use section_geometry::decode_packed_local;
use section_geometry::face_cutout_mipped_mask;
use section_geometry::face_tint_mask;
use section_geometry::reorder_tail_streams;
use section_geometry::shaped_section_transform;
use section_geometry::shaped_terrain_entry_id;
use shadow::SHADOW_UNIFORM_REL_OFFSET;
use shadow::ShadowGpu;
use shadow::fnv1a_u64;
use shadow::subworld_casters_dirty;
use shadow::water_surface_wgsl;
use shadow_csm::CascadeBundle;
use shadow_csm::CascadeBundleKey;
use shadow_csm::GpuIndirectBuffers;
use shadow_csm::GpuIndirectRun;
use shadow_csm::StableShadow;
use shadow_csm::apply_lighting_feature_flags;
use shadow_csm::build_stable_shadow_uniforms;
use shadow_csm::cascade_ortho_hash;
use shadow_csm::graph_key_stamp;
use shadow_csm::pack_region_indirect_records;
use shadow_csm::pack_shadow_uniforms;
use shadow_csm::push_shadow_model;
use shadow_csm::record_shadow_cascade;
use shadow_csm::water_fallback_uniforms;
use shadow_csm::write_indirect_record_diff;
use sky_and_frame::ComposedDrawScratch;
use sky_and_frame::ComposedWorldTarget;
use sky_and_frame::HeldMapTexture;
use sky_and_frame::OffscreenTarget;
use sky_and_frame::PostFramePlan;
use sky_and_frame::PostFxGpu;
use sky_and_frame::ScaledTarget;
use sky_and_frame::SkyGpu;
use sky_and_frame::StellarSkyGpu;
use sky_and_frame::post_frame_plan_for;
use terrain_types::LodTerrainPass;
use terrain_types::NameplateGpu;
use terrain_types::PACK_SUBWORLD_PASS_NAMES;
use terrain_types::PackSubworldGpu;
use terrain_types::TerrainBuffers;
use terrain_types::create_nameplate_gpu;
use terrain_types::decode_water_vertex;
use uniforms::LightTextureEnv;
use uniforms::SKY_KIND_END;
use uniforms::SKY_KIND_NONE;
use uniforms::SkyFrameUniforms;
use uniforms::VANILLA_MIN_BUILD_Y;
use uniforms::composite_atmo_lane;
use uniforms::effective_grading_tier;
use uniforms::fog_shape_bit;
use uniforms::frame_sky_output;
use uniforms::srgb_rgb_to_linear;
// --- end renderer submodules ---

mod title_branding;
use title_branding::TitleBrandingGpu;

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use crate::atmosphere::PrecipitationSheet;
use bytemuck::{Pod, Zeroable};
use megu_client::shaders::{
    validate_wgsl_module, WgslStage, TERRAIN_OPAQUE_WGSL, TERRAIN_TRANSLUCENT_WGSL,
};
use megu_client::settings::CloudMode;
use megu_client::world::WorldState;
use megu_client_mesh::atlas::{
    blend_frame_pixels, extract_sprite_levels, AtlasMip, AtlasTileRect, PackedAtlas,
    SpriteAnimation, SpritePixelLevels,
};
use megu_client_mesh::ber_instancing::{VanillaParticleQuad, VanillaParticleWorld};
use megu_client_mesh::builtin_shadow_wgsl::{
    build_shadow_uniforms_celestial, compute_cascade_splits, compute_region_light_mask,
    compute_sun_direction, negotiate_builtin_shadow_quality, pack_lighting_feature_flags,
    pack_vfx1_lights, BuiltinShadowQuality, CascadeConfig, DirtyOnlyShadowCache, EclipseMode,
    RenderScalePreset, ShadowCacheDecision, ShadowCamera, ShadowDirtyReason, ShadowUniforms,
    VfxLightUniforms, MEGU_SHADOW_CASTERS_WGSL, MEGU_SHADOW_CUTOUT_DEPTH_WGSL,
    MEGU_SHADOW_DEPTH_WGSL, MEGU_SHADOW_SAMPLING_WGSL, MEGU_SKY_ATMOSPHERE_WGSL,
    MEGU_SPATIAL_SHARPEN_WGSL, MEGU_STAINED_GLASS_SHADOW_COLOR_WGSL, MEGU_TERRAIN_LIT_WGSL,
    MEGU_WATER_SURFACE_WGSL,
};
use megu_client_mesh::color::SrgbRgb8;
use megu_client_mesh::compact_vertex::{
    CompactVoxelVertex, COMPACT_VERTEX_MAX_EDGE, COMPACT_VERTEX_MAX_STATE_ID,
    COMPACT_VERTEX_MAX_TINT, COMPACT_VERTEX_MAX_Y_FIXED, COMPACT_VERTEX_WGSL_UNPACK,
};
use megu_client_mesh::ffi::PackedVertex;
use megu_client_mesh::vanilla_plus_3d::{
    quad_alpha_byte, ExtrudedMesh, ExtrudedQuad, QUAD_ALPHA_LANE_MASK,
};
use megu_client_mesh::vanilla_plus_nature::{
    evaluate_weather_cloud_conditions, WeatherForecastState,
};
use megu_client_mesh::vfx_engine::DynamicColoredLight;
use megu_client_mesh::wgsl_common::{SRGB_DECODE_WGSL, SRGB_ENCODE_WGSL};
use megu_client_mesh::compact_vertex::emit_wgsl_baked_quad_pull;
use megu_client_mesh::{
    ao_brightness, box_in_frustum, face_dir_direction, BakedTerrainFace, ChunkUploadBudget,
    Direction, DirectionBuckets, HiZPyramid, Layer, Light, Quad, RenderRegions, SectionCoord,
    SectionGraph, DIRECTION_BUCKETS, DIRECTION_BUCKET_UNASSIGNED, EDGE, REGION_X, REGION_Y,
    REGION_Z,
};
use megu_client_mesh::{
    is_megu_wgsl_pack, BackendResolution, GpuCapabilities, GpuShaderCaps, MeguWgslPack, PassKind,
    PipelineStage, RenderBackendPreference, ShaderPackSource,
};
use megu_core::coords::{CoordMap, CoordSet, DimIndex, SectionKey};
use megu_core::hash::{
    Fnv1a64, FNV1A64_OFFSET_BASIS as FNV1A_OFFSET, FNV1A64_PRIME as FNV1A_PRIME,
};
use megu_core::math_opt_engine::{morton3d_encode, morton3d_signed, projected_sphere_diameter_px};
use megu_core::math_opt_foundation::{LipschitzTileClassifier, TileSignDecision};
use megu_core::mesh_elision::FramePacingUploadRing;
use megu_core::render_cs::{
    bfs_visible_sections, visible_face_mask_protrusion, BfsScratch, FaceDir, RenderGraph,
    ResourceDesc, SectionRenderMetadata, SectionVisBits,
};
use megu_kernel::debug_chords::{voxel_shape_edges, DebugLine};
use megu_kernel::entity_interp::{SkyFogOutput, VanillaFogShape};
use megu_kernel::Aabb;
use megu_proto::seamless_portal::{
    oblique_clip_projection, portal_virtual_camera, ClosingRiftEffect, PortalVirtualCamera,
    SeamlessGateSpec,
};
use megu_ui::draw::{font_atlas, UiMesh, UiRect};
use megu_ui::state::{HudMap, HudMapIcon, VisualStylePreset};
// `Options.graphicsMode` ids: one source for the vanilla enum, shared with the
// settings bag that serializes it to `options.txt`.
use megu_ui::vanilla_options::{GRAPHICS_MODE_FABULOUS, GRAPHICS_MODE_FANCY, GRAPHICS_MODE_FAST};

use crate::vanilla_atlas_extras::VanillaAtlasExtras;
use winit::event_loop::OwnedDisplayHandle;

use crate::atmosphere::{
    AtmosphereParams, BiomeAtmosphereBlender, ChunkFadeTracker, VolumetricFrame,
    VolumetricLightConfig, VolumetricLightPass,
};
use crate::crack_overlay_pass::{BlockBreakCrackPass, CrackTarget};
use crate::gpu_hiz::{CullStats, CullUniforms, GpuHizCuller, IndirectArgs, SectionGpuRecord};
use crate::gpu_texture::{
    block_atlas_sampler, create_linear_data_texture, create_srgb_color_texture,
    linear_color_sampler, pixel_art_sampler, shadow_compare_sampler, vanilla_lightmap_sampler,
    write_rgba8_subresource,
};
use crate::hdr_tonemap::{HdrPostPipeline, HdrTonemapConfig, HDR_INPUT_FORMAT};
use crate::live_session::hw_adaptive_engine::{
    detect_universal_hardware_profile, select_compute_strategy, ComputeStrategy,
    GpuComputeParadigm, MemoryFootprintClass, MemoryTransferStrategy,
};
use crate::live_session::{is_cloud_subworld_id, ExternalSectionsDelta, LiveSession};
use crate::mat4_mul;
use crate::menu_blur::MenuBlur;
use crate::mesh_pool::{
    build_hiz_stream, compute_opaque_bucket_ranges, HiZSplatSection, MeshJob, MeshJobPool,
    MeshResult,
};
use crate::panorama_pass::TitlePanoramaPass;
use crate::post_chain::{
    PostChainInput, PostChainRuntime, PostChainSpec, ProgramSpec, VANILLA_ENTITY_OUTLINE_POST_JSON,
};
use crate::subworld_render::{
    lit_wgsl, pack_particle_billboard, BakedBatchPlan, BakedSectionDraw, CompositeDrawUniforms,
    CompositeEnvUniforms, DebugLineVertex, ParticleBillboardPack, ParticleInstance,
    ShapedPackedGpu, SubWorldGpuCache, SubWorldRenderBank, SubWorldRenderEntry, SubWorldTransform,
    SubworldOwner, TerrainVertex, TranslucentArena, TranslucentSectionDraw, VfxLightsGpu,
    BAKED_SECTION_META_BYTES,
    COMPOSITE_TERRAIN_WGSL,
    DEBUG_LINE_VERTEX_LAYOUT, DEBUG_LINE_WGSL, DRAW_UNIFORM_STRIDE, LIT_VERTEX_LAYOUT,
    PARTICLE_BILLBOARD_CORNERS, PARTICLE_BILLBOARD_INDICES, PARTICLE_INSTANCE_LAYOUT,
    PARTICLE_QUAD_LAYOUT, PART_INSTANCE_LAYOUT, PORTAL_CLIP_DISABLED,
    SHAPED_CUTOUT_MIPPED_BIT, SHAPED_SPRITE_INDEX_MASK, TRANSLUCENT_SECTION_META_BYTES,
};
use crate::vanilla_jar::VanillaParticleTextureAtlas;
use crate::vanilla_world_assets::{
    DecodedRgbaTexture, VanillaEnvTexture, VanillaMiscOverlay, VanillaWorldAssets,
};
use crate::viewmodel_pass::{draws_hand, ArmModel, FirstPersonViewmodelPass, HandSide};
use crate::world_env_pass::{
    sample_cloud_shadow_attenuation_with, stellar_sky_gpu_uniform, CelestialWeatherFrame,
    HybridCloudShadingParams, StellarSkyFrame, StellarSkyGpuUniform, StellarSkyProfile,
    TexturedCelestialWeatherPass, TexturedGameplayOverlayPass, STELLAR_SKY_WGSL,
};
use crate::{
    build_index_buffer, gpu_capabilities_for, gpu_shader_caps_for, mat4_mul_vec4,
    negotiate_pipeline, pack_quads_to_vertices, wgpu_backends_for, Camera, DemoScene, Mat4,
};

// ---------------------------------------------------------------------------
// Error surface (everything is a String inside; the type exists for callers)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Headless probe (also the `--headless-probe` printer's data source)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Device context (adapter + device + negotiated pipeline)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// GPU-dependent test contract (`MEGU_REQUIRE_GPU`)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// GPU error telemetry (`on_uncaptured_error` + device-lost sink)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Uniform + vertex layouts (mirror shaders.rs / packed.rs field-for-field)
// ---------------------------------------------------------------------------

/// `m * T(t)` for column-major `Mat4`: the matrix that first translates by
/// `t` and then applies `m`. With `t = camera_pos` it yields the
/// camera-relative projection `view_proj_rel` — a camera-relative position
/// `rel` satisfies `rel + camera_pos = world`, so
/// `(view_proj * T(cam)) * rel == view_proj * world` exactly, while `rel`
/// itself stays in the small coordinates f32 represents precisely.
fn mat4_translate(m: &Mat4, t: [f32; 3]) -> Mat4 {
    let mut out = *m;
    for row in 0..4 {
        out[3][row] += m[0][row] * t[0] + m[1][row] * t[1] + m[2][row] * t[2];
    }
    out
}

/// Split `position` into the `(anchor, frac)` pair the terrain WGSL decode
/// consumes: `anchor` is `floor(position)` as `i32` — an exact block
/// coordinate — and `frac = position - anchor` stays in `[0, 1)`, so
/// `anchor + frac` rebuilds the eye without ever forming an absolute f32
/// world position. Non-finite input collapses to the origin like the rest
/// of the camera plumbing.
fn camera_anchor_frac(position: [f32; 3]) -> ([i32; 3], [f32; 3]) {
    let mut anchor = [0i32; 3];
    let mut frac = [0.0f32; 3];
    for axis in 0..3 {
        let v = if position[axis].is_finite() {
            position[axis]
        } else {
            0.0
        };
        anchor[axis] = v.floor() as i32;
        frac[axis] = v - anchor[axis] as f32;
    }
    (anchor, frac)
}

/// [`camera_anchor_frac`] in `f64`: the same `(anchor, frac)` split, taken
/// from the authoritative `f64` eye.
///
/// The f32 path already quantizes the eye to f32 before the split, so at
/// vanilla's far coordinates (`X = 1e6`, where one f32 step is 0.0625 blocks)
/// the fraction is whatever the rounded position happened to be. Splitting the
/// f64 eye instead keeps `frac` — the only part the WGSL decode reads — at full
/// sub-block precision. Non-finite input collapses to the origin exactly like
/// the f32 helper.
fn camera_anchor_frac_f64(eye: [f64; 3]) -> ([i32; 3], [f32; 3]) {
    let mut anchor = [0i32; 3];
    let mut frac = [0.0f32; 3];
    for axis in 0..3 {
        let v = if eye[axis].is_finite() {
            eye[axis]
        } else {
            0.0
        };
        anchor[axis] = v.floor() as i32;
        frac[axis] = (v - f64::from(anchor[axis])) as f32;
    }
    (anchor, frac)
}

// ---------------------------------------------------------------------------
// 12-byte `CompactVoxelVertex` terrain stream (16B -> 12B upload format)
// ---------------------------------------------------------------------------

/// Fixed demo time for the legacy camera-free entry points
/// (`render_to_view`, scene-only tests): vanilla noon. Live paths pass the
/// authoritative `world_time_ticks` through
/// [`GpuRenderer::render_to_view_with_env`] instead.
const DEMO_WORLD_TIME_TICKS: u64 = 6000;

// ---------------------------------------------------------------------------
// Shaderpack device hook
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// The renderer
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Distant-horizon LOD terrain (`megu_client_mesh::lod`)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Vanilla 3-D entity nameplates (`EntityRenderer.renderNameTag`)
// ---------------------------------------------------------------------------

const CUTOUT_MIPPED_FACE: u32 = 1 << 30;
const SPRITE_INDEX_MASK: u32 = CUTOUT_MIPPED_FACE - 1;
const NO_FACE_SPRITE: u32 = SPRITE_INDEX_MASK;

/// Rendered-frame intervals kept for the upload budget's P95 adaptation.
const UPLOAD_P95_WINDOW: usize = 120;

// ---------------------------------------------------------------------------
// Inventory paper doll: the player's live 3-D rig inside the preview well
// ---------------------------------------------------------------------------

pub struct GpuRenderer {
    ctx: GpuDevice,
    target_format: wgpu::TextureFormat,
    frame_layout: wgpu::BindGroupLayout,
    frame_bind_group: wgpu::BindGroup,
    frame_ubo: wgpu::Buffer,
    section_ubo: wgpu::Buffer,
    terrain_pipeline: wgpu::RenderPipeline,
    translucent_pipeline: wgpu::RenderPipeline,
    /// Region-vertex variant of `terrain_pipeline` for the no-camera
    /// plain path's arena draws.
    terrain_region_pipeline: wgpu::RenderPipeline,
    /// Distant-horizon LOD terrain (`megu_client_mesh::lod`).
    lod_terrain: Option<LodTerrainPass>,
    fog_view_distance_blocks: Option<f32>,
    /// Vanilla `Options.graphicsMode`: `0` Fast, `1` Fancy, `2` Fabulous!.
    /// Published by the window through [`Self::set_graphics_mode`]; the
    /// constructor default is vanilla's own (`1`, Fancy).
    graphics_mode: u8,
    ui_pipeline: wgpu::RenderPipeline,
    ui_layout: wgpu::BindGroupLayout,
    ui_bind_group: Option<wgpu::BindGroup>,
    held_map_texture: Option<HeldMapTexture>,
    held_map_viewport: Option<UiRect>,
    /// W8 live post chain: the visual-style preset gating every
    /// `MeguNatural`-only stage (HDR tonemap, volumetric shafts, wetness
    /// sheen). Defaults to [`VisualStylePreset::Vanilla`]; the window
    /// publishes the active preset through [`Self::set_visual_style`].
    visual_style: VisualStylePreset,
    /// SCR-BG-1 menu background blur (`GameRenderer.processBlurEffect`):
    /// lazily built [`MenuBlur`] plus the caller's per-frame gate. The
    /// window sets `active` only while a non-HUD GUI screen is open —
    /// HUD-only frames never pay for the pass.
    menu_blur: Option<MenuBlur>,
    menu_blur_active: bool,
    menu_blur_radius: u32,
    /// Glowing-entity count published by the session; `> 0` runs the
    /// `entity_outline` post chain once per frame.
    glowing_entity_count: usize,
    /// Optional CPU silhouette mask (`width*height*4` RGBA, alpha = entity
    /// coverage) staged by the session for the `entity_outline` chain's
    /// `final` input. `None` runs the chain over a transparent mask —
    /// cleanly inert until a mask producer lands.
    entity_outline_mask: Option<(u32, u32, Vec<u8>)>,
    /// Compiled `entity_outline` chain. It owns its size and its ping-pong
    /// targets, so a frame-size change is a [`PostChainRuntime::resize`] and
    /// never a recompile.
    entity_outline: Option<PostChainRuntime>,
    /// Latched when the embedded `entity_outline` document fails to
    /// compile — stops per-frame re-parse/retry while glowing entities
    /// remain.
    entity_outline_failed: bool,
    /// `MeguNatural`-only GPU stages, allocated lazily on the first
    /// opted-in frame and dropped again when the preset returns to
    /// `Vanilla`.
    hdr_pipeline: Option<HdrPostPipeline>,
    /// The HDR grade the pipeline is built from — [`Self::set_hdr_tonemap_config`]
    /// owns it, so a host preset can publish exposure/bloom instead of the
    /// renderer baking in `HdrTonemapConfig::default()` forever.
    hdr_config: HdrTonemapConfig,
    volumetric_pass: Option<VolumetricLightPass>,
    /// Full-res size `volumetric_pass` was built for (its scatter target
    /// is fixed at construction).
    volumetric_size: (u32, u32),
    /// Last observed "the volumetric stage wants a shadow map it does not
    /// have" state. It is a *transition* latch, not a per-frame test: the
    /// fallback notice fires once when the state flips, never every frame.
    volumetric_shadow_missing: bool,
    /// Live rain wetness `0.0..=1.0` published by
    /// [`Self::render_to_view_with_env_and_rain`]; folded into
    /// `env.tone.y` only while [`Self::visual_style`] is `MeguNatural`.
    rain_wetness: f32,
    /// Shared offscreen/LDR/HDR targets + blit pipelines for every post
    /// stage; `None` until the first frame that needs one.
    post_fx: Option<PostFxGpu>,
    /// This frame's [`PostFramePlan`], computed at the top of
    /// [`Self::render_to_view_with_env_and_rain`] so the world encode and
    /// the depth-graph consumer set agree on whether post passes exist.
    post_frame: PostFramePlan,
    /// 3D live-map staging: CPU quad soup + per-batch model/texture
    /// waiting for the next composed or viewmodel pass to drain them.
    pending_map_stages: Vec<LiveMapStage>,
    /// World-border walls staged by [`Self::set_world_border`]: one extra
    /// batch on the textured world-quad lane, drained by the same call that
    /// drains the live maps.
    world_border_stage: Option<LiveMapStage>,
    /// Wall quads the last `set_world_border` staged, for diagnostics/tests.
    world_border_staged_quads: usize,
    /// `misc/forcefield.png` view — the world-border wall sheet. `None` until
    /// the vanilla asset pack uploads, which keeps the lane empty instead of
    /// drawing an untextured sheet.
    forcefield_view: Option<wgpu::TextureView>,
    /// `megu:media_v1` wall canvases staged by [`Self::set_media_canvases`]:
    /// one textured world-quad batch per resident texture key, drained by the
    /// same call that drains the live maps.
    pending_canvas_stages: Vec<LiveMapStage>,
    /// Unified world-space textured items (dropped items, item frames, third-person held items).
    pending_world_item_stages: Vec<LiveMapStage>,
    /// Uploaded canvas textures, keyed by content address and tier.
    canvas_stage_textures: Vec<CanvasStageTexture>,
    /// Composed map textures uploaded by [`Self::stage_live_maps`],
    /// cached by `Arc<HudMap>` identity like `held_map_texture`.
    map_stage_textures: Vec<MapStageTexture>,
    map_stage_gpu: Option<MapStageGpu>,
    ui_texture: Option<wgpu::Texture>,
    ui_view: Option<wgpu::TextureView>,
    ui_sampler: wgpu::Sampler,
    ui_size: (u32, u32),
    /// GPU tessellated-quad UI overlay: `tessellate_draw_list` output
    /// uploaded as small vertex/index buffers instead of a per-frame
    /// `w*h*4` CPU raster + texture write.
    ui_quad: UiQuadGpu,
    /// Runtime `MEGU EDITION` title branding quads + splash, drawn in
    /// the UI overlay pass only on the title screen.
    title_branding: TitleBrandingGpu,
    /// Raw `[x, y, u, v, r, g, b, a]` image of a mesh that is not a retained
    /// composite; it uploads with one `bytemuck::cast_slice`.
    ui_quad_vertex_scratch: Vec<[f32; 8]>,
    /// Composed frames that drew the UI via the GPU quad pipeline.
    pub ui_gpu_quad_frames: u64,
    /// Composed frames that also drew the `MEGU EDITION` title branding
    /// quads or splash — zero off the title screen.
    pub title_branding_frames: u64,
    /// Frames that wrote a CPU-rasterized RGBA framebuffer texture
    /// ([`Self::update_ui_framebuffer`]); the live window path keeps this
    /// at zero once the quad pipeline carries the UI.
    pub ui_cpu_raster_uploads: u64,
    /// GUI-sprite-atlas quads the most recent UI overlay draw submitted. Zero
    /// when the frame drew no overlay, and zero when every quad it drew
    /// sampled the font sheet instead — the difference between "textured GUI
    /// chrome" and "flat fallback rectangles" a capture has to report.
    pub ui_frame_sprite_quads: u32,
    /// Item-icon-atlas quads the same draw submitted.
    pub ui_frame_item_icon_quads: u32,
    /// Font-sheet/white-tile quads the same draw submitted.
    pub ui_frame_solid_quads: u32,
    depth_texture: Option<wgpu::Texture>,
    depth_view: Option<wgpu::TextureView>,
    depth_size: (u32, u32),
    /// Camera last submitted by the regular window/offscreen entry point.
    window_camera: Cell<Option<Camera>>,
    /// This frame's seamless-gate portal pass configs, staged by
    /// [`Self::set_seamless_portal_pass_configs`] from the window's
    /// `PortalWorldView`. Empty ⇒ the portal passes never encode —
    /// the `Vanilla` preset's zero-cost path.
    seamless_portal_configs: Vec<SeamlessPortalPassConfig>,
    /// Lazily-created stencil-mask + composite GPU state; `None` until
    /// the first frame that stages at least one visible gate.
    seamless_portal_pass: Option<SeamlessPortalPassGpu>,
    /// Per-gate destination-view targets, indexed parallel to the
    /// visible prefix of `seamless_portal_configs`.
    portal_targets: Vec<PortalTargetGpu>,
    /// Closing spatial rift for a one-way transition this frame, staged by
    /// [`Self::set_seamless_portal_closing_rift`]. `None` renders the plain
    /// full-frame portal composite; there is no separate pass either way.
    seamless_portal_closing_rift: Option<ClosingRiftEffect>,
    /// Vanilla sky/fog state [`Self::set_camera`] resolved for this frame —
    /// the single producer both the frame UBO and the sky dome read.
    frame_sky: Option<crate::atmosphere::VanillaSkyState>,
    scene: Option<TerrainBuffers>,
    live_sections: CoordMap<SectionCoord, LiveTerrainSection>,
    /// Resident sections carrying decoded water geometry — incremented
    /// on install, decremented on every remove/retain drop, so the
    /// composed pass's "any water?" question is O(1) instead of an
    /// O(N) `live_sections` values scan every frame.
    pub water_sections: usize,
    opaque_fallback_sections: usize,
    /// Retained sort buffer for the windowed frame-P95 read —
    /// `upload_frame_p95_us` refills it instead of collecting a fresh
    /// `Vec` every rendered frame.
    upload_p95_scratch: Vec<f64>,
    /// Last windowed frame-P95 [`Self::begin_render_upload_frame`] measured,
    /// in microseconds — the same observation `observe_frame_p95_ms`
    /// adapts `upload_budget` on. `window.rs` forwards it into the live
    /// world's `MeshCache::report_frame_time_p95_us` so the mesher-side
    /// `ChunkUploadBudget` gets the identical feedback edge.
    last_upload_frame_p95_us: f64,
    /// Last time the driver pipeline cache was flushed to disk — the
    /// periodic half of the shutdown/periodic persist contract.
    pipeline_cache_save_at: std::time::Instant,
    /// Retained coord list for `drain_pending_uploads`' P0-first
    /// ordering — refilled in two passes instead of `partition` +
    /// `chain` allocating a pair of vectors per drain.
    upload_drain_scratch: Vec<SectionCoord>,
    /// Retained coord list for the camera-driven translucent-order sweep —
    /// the stale residents collected in one pass, then re-walked outside
    /// the `live_sections` borrow. Keeps its capacity across frames, so a
    /// continuous camera pan allocates nothing on the streaming path.
    order_sweep_scratch: Vec<SectionCoord>,
    /// Per-frame admission controller for live-section GPU uploads, seeded
    /// from the adaptive compute strategy in [`Self::new`] and replaceable
    /// via [`Self::apply_compute_strategy`]/[`Self::set_upload_budget`].
    upload_budget: ChunkUploadBudget,
    /// Section meshes queued by [`Self::update_live_terrain`] awaiting
    /// budget admission on a rendered frame. `BTreeMap` keeps the drain
    /// order deterministic.
    pending_uploads: BTreeMap<SectionCoord, PendingSectionUpload>,
    /// Snapshot of [`LiveSession::external_sections`] the window copies in
    /// before each reconcile: upload payloads the off-thread/priority-0
    /// mesh lanes produced for sections `WorldState` has not published
    /// yet. An entry is authoritative while its coord is still loaded and
    /// has no `packed_meshes` entry; the world publish retires it.
    pub external_sections: BTreeMap<SectionCoord, ExternalSectionMesh>,
    /// Worker-produced official baked-model face sidecars mirrored beside
    /// `external_sections`; keyed by section and shared by `Arc`, so delta
    /// sync stays cheap and uploads are revision-gated.
    external_baked_sections: CoordMap<SectionCoord, Arc<[BakedTerrainFace]>>,
    /// Worker-produced fallback quads the packed format cannot carry (a
    /// plant's crossing diagonal planes above all), mirrored on the same delta
    /// stream as the baked faces so the external lane draws exactly the shaped
    /// geometry the worker built.
    external_unpacked_sections: CoordMap<SectionCoord, Arc<[Quad]>>,
    /// CPU-side shaped-terrain draw entries, one opaque/cutout and one
    /// translucent entry per section when replacement geometry exists.
    shaped_terrain_bank: SubWorldRenderBank,
    /// GPU mirror dedicated to static shaped terrain (kept separate from
    /// moving contraption sub-worlds so either domain can sync without
    /// evicting the other). One vertex-pulled baked-quad arena: no
    /// per-section vertex buffer and no index buffer at all.
    shaped_terrain_gpu: ShapedPackedGpu,
    /// Retained staging list of this frame's visible baked sections, handed to
    /// [`ShapedPackedGpu::prepare_draw_batches`] before the world pass opens
    /// and read back by the recording phase for any matrix fallback.
    baked_section_scratch: Vec<BakedSectionDraw>,
    /// What the last prepare staged: the two indirect runs and the alpha
    /// run's byte offset.
    baked_batch_plan: BakedBatchPlan,
    /// Whether this device can submit the batched baked sections as indirect
    /// draws with a per-section `first_instance` — the adapter must report
    /// `INDIRECT_EXECUTION` and grant `INDIRECT_FIRST_INSTANCE`. Without both,
    /// the same staged batches are submitted one tight `draw()` loop, which
    /// still costs no per-section bind group and no per-section uniform.
    baked_mdi_supported: bool,
    /// Sections drawn by [`Self::baked_batch_plan`]'s matrix fallback last
    /// time it was prepared — reserved draw slots only (vanilla never has
    /// any: every shaped section is a pure translation).
    baked_matrix_fallbacks: usize,
    /// `multi_draw_indirect` calls the baked-quad batches issued, cumulative
    /// (telemetry/test surface).
    pub baked_mdi_draws: u64,
    /// Sections submitted through the indirect args buffer, cumulative.
    pub baked_mdi_sections_submitted: u64,
    /// Sections submitted one `draw()` at a time out of the same staged batch
    /// (adapter without indirect multi-draw, or a section whose transform needs
    /// its own matrix), cumulative.
    pub baked_direct_batched_draws: u64,
    /// Shared translucent terrain arena: one vertex stream, one index stream,
    /// one metadata table and one indirect args buffer for every live section
    /// with water/ice/stained-glass geometry.
    translucent_arena: TranslucentArena,
    /// Retained staging list of this frame's visible translucent sections, in
    /// the far-to-near order [`Self::sort_visible_translucent_sections`]
    /// produced, handed to [`TranslucentArena::prepare_batches`] before the
    /// world pass opens.
    translucent_section_scratch: Vec<TranslucentSectionDraw>,
    /// Draws the last [`Self::prepare_translucent_batches`] staged.
    translucent_batch_draws: u32,
    /// `multi_draw_indexed_indirect` calls the translucent batch issued,
    /// cumulative (telemetry/test surface).
    pub translucent_mdi_draws: u64,
    /// Sections submitted through the translucent indirect args buffer,
    /// cumulative.
    pub translucent_mdi_sections_submitted: u64,
    /// Sections submitted one `draw_indexed()` at a time out of the same staged
    /// batch (adapter without indirect multi-draw), cumulative. Still one
    /// pipeline, one bind-group set and one vertex/index buffer pair for the
    /// whole batch.
    pub translucent_direct_batched_draws: u64,
    /// `(mesh/content revision, atlas epoch, constantAmbientLight,
    /// smooth_lighting)` per section currently mirrored in
    /// `shaped_terrain_bank`; equality skips all conversion work.
    shaped_terrain_revisions: CoordMap<SectionCoord, (u64, u64, bool, bool)>,
    /// Cumulative shaped-terrain vertex uploads admitted through the
    /// revision-gated lane (test/telemetry surface).
    pub shaped_terrain_uploads: u64,
    /// `LiveSession::external_sections_rev` the mirror is synced to —
    /// `None` until the first [`Self::sync_external_sections_from`]
    /// (a fresh attach mirrors the full map once).
    external_sections_rev: Option<u64>,
    /// Full `external_sections` mirrors (first attach / defensive
    /// fallback), cumulative — must stay ≤ 1 per renderer lifetime in
    /// steady sessions.
    pub external_section_full_syncs: u64,
    /// Delta applies (only changed coords cloned), cumulative.
    pub external_section_delta_syncs: u64,
    /// Frames the revision gate skipped the sync outright, cumulative.
    pub external_section_sync_skips: u64,
    /// Retained Hi-Z splat section list: `mem::take`n into each
    /// `MeshJob::HiZDepth`, drained on the worker and returned via
    /// `MeshResult::HiZDepth::sections` — capacity survives the
    /// round-trip so steady frames allocate nothing.
    hiz_splat_scratch: Vec<HiZSplatSection>,
    mesh_result_scratch: Vec<MeshResult>,
    /// Worker-returned splat buffers recycled into `hiz_splat_scratch`,
    /// cumulative — proves the capacity round-trip executes live.
    pub hiz_splat_recycled: u64,
    /// Visibility graphs mirrored from the world on the last
    /// [`Self::update_live_terrain`] pass; feeds the composed frame's
    /// zero-alloc [`bfs_visible_sections`] portal flood. Empty until the
    /// first terrain sync.
    section_graphs: CoordMap<SectionCoord, SectionGraph>,
    /// Per-section render descriptors mirrored on the same events as
    /// `section_graphs`: `has_protruding_bounds`/`max_protrusion_blocks`
    /// (measured at mesh build) drive the BFS protrusion scan and the
    /// `section_draw_mask` box expansion, `has_non_axis_geometry` keeps
    /// their custom-bucket geometry unconditionally drawn. `vis_bits`
    /// here is unused — portal connectivity always comes from
    /// `section_graphs`.
    section_render_meta: CoordMap<SectionCoord, SectionRenderMetadata>,
    /// Reusable BFS state for [`bfs_visible_sections`] — `clear` keeps
    /// the queue/map allocations, so steady frames perform zero heap
    /// traffic in the portal flood.
    bfs_scratch: BfsScratch,
    /// Caller-owned `out` of the same BFS — the reachable `SectionKey` set
    /// for the current flood, drained into `cull_result`'s bitmask.
    bfs_out: Vec<SectionKey>,
    /// Inputs the retained `bfs_out` was flooded with: the camera's
    /// containing section and `cull_world_revision`. The flood is
    /// view-independent, so a camera-only change reuses the retained
    /// reachable set instead of re-running the BFS.
    cull_flood_key: Option<(i32, i32, i32, u64)>,
    /// Composed frames that reused a retained `bfs_out` flood.
    pub cull_flood_reuses: u64,
    /// Dirty-coord refresh passes that kept `section_graphs` instead of
    /// rebuilding it, cumulative — proves the incremental sync path ran.
    pub section_graph_partial_syncs: u64,
    /// Byte-paced upload ring mirroring `pending_uploads`' coord set:
    /// the drain's non-P0 ordering comes from its proximity-score heap
    /// and `drain_frame_budget` caps staged bytes per frame; payloads
    /// stay in `pending_uploads`. Stale entries (dropped by reconcile or
    /// a P0 install) self-heal on the next drain.
    upload_ring: FramePacingUploadRing<()>,
    /// Player chunk column `(cx, cz)` that `upload_ring` priorities were last
    /// scored against; moving to a new chunk re-scores pending uploads so near
    /// sections always upload before stale far ones.
    upload_ring_anchor_chunk: Option<(i32, i32)>,
    /// Retained `drain_frame_budget` output — refilled every drain.
    upload_ring_scratch: Vec<(SectionKey, ())>,
    /// Last compiled composed-frame [`RenderGraph`]'s answer to "does a
    /// post-world pass consume the depth attachment": drives
    /// `depth_store_op`. `None` before the first compiled frame keeps the
    /// conservative `Store`.
    graph_depth_consumed: Option<bool>,
    /// Size and consumers of the last successfully compiled depth graph.
    depth_graph_key: Option<((u32, u32), bool, bool, bool)>,
    /// Dead passes culled by the most recent render-graph compile,
    /// cumulative.
    pub render_graph_culled_passes: u64,
    /// Transient bytes the last compiled graph proved aliasable into
    /// shared slots, cumulative — the render-graph VRAM report.
    pub render_graph_aliased_bytes: u64,
    /// Composed-frame render graphs compiled, cumulative.
    pub render_graph_compiles: u64,
    /// Hi-Z occlusion pyramid consulted after the graph/frustum test in
    /// the composed pass. The background worker pool rebuilds it from each
    /// frame's drawn occluder depth (`hiz_source_vp` records the
    /// view-projection it was splatted with); an embedder may also install
    /// one manually via [`Self::set_hiz_pyramid`], which pauses automatic
    /// updates until cleared.
    hiz_pyramid: Option<HiZPyramid>,
    /// View-projection the auto-built pyramid was splatted with. `Some`
    /// only for worker-produced pyramids — the pyramid is applied to
    /// frames with the identical matrix so a stale camera never
    /// false-culls. `None` marks an embedder-installed pyramid, which is
    /// applied unconditionally.
    hiz_source_vp: Option<Mat4>,
    /// An embedder-installed (`set_hiz_pyramid(Some)`) pyramid is present:
    /// automatic rebuild jobs pause and installs skip until `set_hiz_pyramid(None)`.
    hiz_manual: bool,
    /// Terrain residency changed since the last Hi-Z job — occluders moved.
    hiz_dirty: bool,
    /// View-projection the last accepted splat job was submitted with —
    /// the motion gate's reference (`None` until the first submit).
    hiz_submit_vp: Option<Mat4>,
    /// Frames since the last accepted splat job — the cadence arm of the
    /// motion gate forces a resubmit once a slow sub-epsilon drift has
    /// starved the worker this long.
    hiz_submit_age: u32,
    /// Splat jobs the motion gate skipped, cumulative — proves the
    /// epsilon/cadence gate executes on real frames.
    pub hiz_resplat_skips: u64,
    /// Revision counter bumped whenever the installed-pyramid inputs to the
    /// cull pass change (`hiz_pyramid`/`hiz_source_vp`/`hiz_manual`).
    hiz_revision: u64,
    /// Revision counter bumped whenever live-section residency or the
    /// mirrored visibility-graph set changes; part of the cull cache key.
    cull_world_revision: u64,
    /// Order-independent stamp of `section_graphs` keys from the last
    /// [`Self::update_live_terrain`] — detects graph-only world changes.
    cull_graphs_stamp: u64,
    /// Retained culled-section verdicts: the cached result while
    /// `cull_cache_key` is `Some`, and the zero-alloc scratch the next
    /// recompute refills — one bit per SoA slot instead of a SipHash
    /// `HashSet` insert per culled coord.
    cull_result: CullVerdicts,
    /// Retained SoA bounds + bitmasks for the SIMD batch frustum cull —
    /// resynced lazily on `cull_world_revision` changes only.
    cull_soa: CullSectionSoa,
    /// SoA bound-array rebuilds, cumulative — proves the resync stays
    /// revision-gated (steady camera frames never repack).
    pub cull_soa_resyncs: u64,
    /// Inputs that produced `cull_result`: unchanged inputs reuse the
    /// cached set directly (`cull_cache_hits += 1`, ~0 µs).
    cull_cache_key: Option<CullCacheKey>,
    /// Hi-Z culled count associated with `cull_result`.
    cull_hiz_count: u64,
    /// Sub-pixel fast-reject count associated with `cull_result`.
    cull_subpixel_count: u64,
    /// Composed frames that reused the cached cull result verbatim.
    pub cull_cache_hits: u64,
    /// Ordinary camera-rotation cull misses that re-scattered the retained
    /// portal flood without a single `HashMap` probe.
    pub cull_bfs_slot_scans: u64,
    /// Retained `(flood key, SoA revision)` the flat
    /// [`CullBfsSlot`] list was resolved from — both inputs are
    /// view-independent, so a rotation reuses the list verbatim.
    cull_bfs_slots_key: Option<CullBfsSlotsKey>,
    /// Flat portal-flood-reached slot list, in `bfs_out` order.
    cull_bfs_slots: Vec<CullBfsSlot>,
    /// Times the flat slot list was rebuilt, cumulative.
    pub cull_bfs_slot_rebuilds: u64,
    /// Instanced `draw_indexed` calls the most recent composed pass
    /// emitted for `InstancedPartBatch` streams (per-pass value, not
    /// cumulative): 2,000 same-kind parts still cost 1 draw.
    pub instanced_kinetic_draws: u64,
    /// Shared vertex arenas over `RenderRegions`' 8x4x8 grid feeding
    /// the composed opaque path's merged bucket draws.
    region_arenas: BTreeMap<[i32; 3], RegionArena>,
    /// Region-arena opaque path toggle; `false` falls back to per-section
    /// opaque buffers (A/B pixel comparison and bring-up).
    arena_enabled: bool,
    /// The one global opaque index stream: [`QUAD_INDEX_PATTERN`]
    /// repeated with a +4 stride per quad. Every opaque quad draw —
    /// per-section and arena-resident alike — indexes it positionally
    /// (`first_index = first_quad * 6`), so no per-section or per-region
    /// index buffers exist and 100% of opaque quads share this stream.
    shared_quad_index_buffer: wgpu::Buffer,
    /// Indices currently resident in `shared_quad_index_buffer`; grows
    /// geometrically to cover the largest referenced extent.
    shared_quad_index_capacity: u32,
    /// Persistent `MAP_WRITE | COPY_SRC` staging ring all chunk/arena
    /// uploads copy through — zero `create_buffer` calls in steady state.
    staging_ring: UploadStagingRing,
    /// GPU compute Hi-Z pyramid + section culler (audit V4), lazily
    /// created at the frame depth resolution.
    gpu_hiz: Option<GpuHizCuller>,
    /// GPU section-cull dispatches run through [`GpuHizCuller`].
    pub gpu_hiz_cull_calls: u64,
    /// Sections the GPU culler proved invisible, cumulative.
    pub gpu_hiz_culled: u64,
    /// Opt-in GPU-driven opaque arena submission (audit
    /// `GPU-INDIRECT-AND-OPT-WIRE`): [`LiveSession`](crate::live_session::LiveSession)
    /// enables it once the adapter proves `INDIRECT_EXECUTION`; the
    /// composed pass then culls arena sections into an indirect args
    /// buffer and submits `*_indexed_indirect` with zero CPU readback.
    pub gpu_indirect_enabled: bool,
    /// Whether the adapter reports `DownlevelFlags::INDIRECT_EXECUTION`
    /// — required for `draw_indexed_indirect`/`multi_draw_indexed_indirect`.
    indirect_execution_supported: bool,
    /// Grow-only indirect buffers, allocated on the first enabled frame.
    gpu_indirect: Option<GpuIndirectBuffers>,
    /// Morton Z-order tie-break inside each camera-distance ring (the
    /// `chunk_mesh` domain plan's `use_morton_layout` projection).
    pub morton_order_enabled: bool,
    /// View-projection the live GPU pyramid was last built under: Hi-Z
    /// rejects stay armed only while it matches the active camera, so a
    /// camera cut can never false-cull through stale depth.
    gpu_hiz_frame_vp: Option<Mat4>,
    /// Composed frames whose opaque pass submitted GPU indirect draws.
    pub gpu_indirect_draw_passes: u64,
    /// Section records submitted to the GPU cull, cumulative.
    pub gpu_indirect_sections_submitted: u64,
    /// Retained pack scratch for [`Self::encode_gpu_indirect_cull`]'s
    /// `SectionGpuRecord` list — `mem::take`n, refilled and returned each
    /// indirect frame so steady frames allocate nothing.
    gpu_indirect_record_scratch: Vec<SectionGpuRecord>,
    /// Retained pack scratch for the matching record coords.
    gpu_indirect_coord_scratch: Vec<SectionCoord>,
    /// Refilled on a pack miss, then swapped with the submitted run list.
    gpu_indirect_run_scratch: Vec<GpuIndirectRun>,
    /// Retained scratch for one region's sorted `(coord, slot)` list —
    /// cleared and refilled per region inside the repack loop so no
    /// per-region `Vec` is allocated on miss frames.
    gpu_indirect_slot_scratch: Vec<(SectionCoord, ArenaSlot)>,
    /// `queue.write_buffer` calls against the indirect
    /// `SectionGpuRecord` buffer, cumulative — one per coalesced dirty
    /// span, zero on frames whose record pack is unchanged.
    pub gpu_indirect_record_uploads: u64,
    /// `SectionGpuRecord` bytes uploaded to the indirect buffer,
    /// cumulative.
    pub gpu_indirect_record_bytes_uploaded: u64,
    /// Indirect frames whose record diff was empty — the record buffer
    /// upload was skipped entirely (0 bytes, 0 `write_buffer` calls).
    pub gpu_indirect_record_uploads_skipped: u64,
    /// Frame-depth pyramid builds recorded after composed world passes.
    pub gpu_hiz_pyramid_builds: u64,
    /// Frame-P95 observations fed to the upload budget through the P95
    /// edges ([`Self::observe_frame_p95_ms`] and the internal
    /// render-interval measurement), cumulative.
    pub upload_budget_p95_observations: u64,
    /// `true` once an external frame-cost feed exists — the window's
    /// `observe_frame_p95_ms` calls carry frame WORK time (swapchain
    /// backpressure excluded), while this renderer's own
    /// `upload_frame_ms` ring measures render-to-render intervals that
    /// are vsync-quantized like the frame period. Once latched, the
    /// external feed owns [`ChunkUploadBudget::adapt`] and the internal
    /// interval measurement keeps only feeding the diagnostic
    /// `last_upload_frame_p95_us`.
    external_p95_feed: bool,
    /// Transfer-layer sizing from the memory topology
    /// ([`MemoryTransferStrategy`] x [`MemoryFootprintClass`]) — never a
    /// quality dial.
    transfer_budget: TransferTopologyBudget,
    /// Host RAM class feeding [`TransferTopologyBudget::for_topology`];
    /// seeded from the detected profile at construction.
    memory_footprint_class: MemoryFootprintClass,
    /// Payloads staged through [`Self::staging_ring`], cumulative.
    pub staging_ring_uploads: u64,
    /// Staging slot buffers allocated, cumulative (warm-up +
    /// reconfiguration only — constant in steady state).
    pub staging_ring_allocs: u64,
    /// Staged writes the per-frame DMA cap deferred, cumulative.
    pub staging_ring_dma_defers: u64,
    /// Shared empty vertex buffer for arena-resident sections (their
    /// opaque geometry lives in the region arena).
    empty_vertex_buffer: wgpu::Buffer,
    /// Shared empty index buffer for arena-resident sections.
    empty_index_buffer: wgpu::Buffer,
    /// Bounded worker pool speculatively building section geometry and
    /// the live Hi-Z pyramid (`mesh_worker_threads` sized).
    mesh_pool: MeshJobPool,
    /// Worker-built geometry for uploads still pending admission, keyed
    /// by section; stale entries (superseded packed payloads) are dropped
    /// at drain time.
    completed_geometry: CoordMap<SectionCoord, CompletedSectionGeometry>,
    /// Rendered-frame intervals (ms) feeding [`ChunkUploadBudget::adapt`].
    upload_frame_ms: VecDeque<f64>,
    /// Instant of the previous rendered frame for interval measurement.
    last_render_instant: Option<Instant>,
    /// Mesh-worker concurrency hint from the last applied compute
    /// strategy: foreground threads reserved for the meshing critical path.
    pub mesh_worker_threads: u32,
    /// Times [`Self::apply_compute_strategy`] configured the renderer.
    compute_strategy_apply_count: u64,
    /// Live-section uploads admitted through the budget, cumulative.
    pub admitted_uploads: u64,
    /// Upload admissions the budget rejected and deferred, cumulative.
    pub deferred_uploads: u64,
    /// Sections skipped by the composed pass's visibility checks on the
    /// most recent frame.
    pub last_frame_culled_sections: usize,
    /// Lifetime total of sections skipped before GPU draw submission.
    pub culled_sections: u64,
    /// Section-geometry jobs handed to the background pool, cumulative.
    pub bg_mesh_jobs_submitted: u64,
    /// Worker results drained by the render thread, cumulative — proves
    /// the background mesh path actually executed.
    pub bg_mesh_jobs_completed: u64,
    /// Live Hi-Z pyramids installed from worker splats, cumulative.
    pub hiz_frames_updated: u64,
    /// Sections culled by the Hi-Z pyramid, cumulative.
    pub hiz_culled_sections: u64,
    /// Sections dropped by the O(1) sub-pixel fast reject
    /// (`is_subpixel_section` → `projected_sphere_diameter_px`),
    /// cumulative — proves the closed-form projection runs live.
    pub subpixel_culled_sections: u64,
    /// Non-empty (section, direction-bucket) draws skipped by the facing
    /// mask before GPU submission, cumulative.
    pub direction_buckets_skipped: u64,
    /// Merged `draw_indexed` calls the region-arena opaque path emitted,
    /// cumulative.
    pub region_arena_draws: u64,
    /// Group-0 bind switches the arena path saved relative to one bind
    /// per drawn section, cumulative.
    pub bind_group_switches_saved: u64,
    /// Pre-recorded opaque-terrain bundle and the inputs that produced
    /// it — identical camera/cull/fade/shadow state replays it in a
    /// single `execute_bundles` call instead of the Rust draw loop.
    terrain_bundle: Option<wgpu::RenderBundle>,
    terrain_bundle_key: Option<TerrainBundleKey>,
    /// Counter deltas captured while recording `terrain_bundle`, re-applied
    /// on each replay so the totals keep reflecting what the pass drew.
    terrain_bundle_stats: (u64, u64, usize, usize),
    /// Composed frames that replayed the cached opaque-terrain bundle.
    pub terrain_bundle_hits: u64,
    /// Composed frames that re-recorded the opaque-terrain bundle.
    pub terrain_bundle_records: u64,
    /// Pre-recorded UI-quad bundle and the buffer/count key it was
    /// recorded with — unchanged UI content replays it verbatim.
    ui_bundle: Option<wgpu::RenderBundle>,
    ui_bundle_key: Option<UiBundleKey>,
    /// Frames the UI overlay replayed the cached quad bundle.
    pub ui_bundle_hits: u64,
    /// `queue.write_buffer` calls skipped because the byte payload was
    /// identical to what the buffer already holds (frame/env/lights
    /// UBOs and the steady-state draw UBO).
    pub ubo_writes_skipped: u64,
    /// Slot-range partial vertex uploads through the region arenas,
    /// cumulative — replaces the old whole-buffer re-uploads.
    pub region_partial_uploads: u64,
    /// CPU-side opaque vertex bytes no longer retained after upload
    /// (region slots serialize straight into staged partial writes, and
    /// per-section opaque geometry drops after buffer creation).
    pub cpu_opaque_bytes_freed: u64,
    /// Reused scratch for `PackedVertex` → 12-byte compact staging —
    /// steady-state uploads allocate nothing.
    compact_vertex_bytes: Vec<u8>,
    /// Quads that fell outside the compact section-local domain and
    /// uploaded as degenerate zero vertices, cumulative.
    pub compact_unrepresentable_quads: u64,
    /// CPU mesh bytes the resident set would have pinned before the
    /// post-upload lifetime drop — full packed mesh + translucent order
    /// per installed section, plus released external payloads —
    /// cumulative.
    pub cpu_mesh_bytes_freed: u64,
    /// Order-only translucent rewrites applied to resident GPU buffers
    /// (no full re-upload), cumulative.
    pub translucent_order_rewrites: u64,
    /// Byte mirrors of the last frame/env/lights uniform uploads for
    /// the skip-on-unchanged dedup.
    last_frame_ubo_bytes: Vec<u8>,
    last_env_ubo_bytes: Vec<u8>,
    last_lights_ubo_bytes: Vec<u8>,
    /// The packed point lights uploaded for the current frame — the
    /// CPU-side mirror the per-draw `params2.xy` masks are built from.
    frame_packed_lights: VfxLightsGpu,
    /// Bumped whenever `write_lights_ubo_dedup` performs a real upload —
    /// part of the terrain bundle key so recorded draw masks can never
    /// outlive the light set they were culled against.
    lights_epoch: u64,
    /// Section uniform + bind group shared by sections the composed pass
    /// never reaches (arena-resident opaque with no translucent stream):
    /// installing them costs zero GPU objects.
    empty_section_uniform: wgpu::Buffer,
    empty_bind_group: wgpu::BindGroup,
    /// Bumped by [`Self::set_terrain`]; part of the terrain bundle key.
    scene_revision: u64,
    /// Player world position for the upload drain's Priority-0 path.
    player_position: [f32; 3],
    composite: CompositeGpu,
    debug_line_pipeline: wgpu::RenderPipeline,
    /// `LineWidth` / `ScreenSize` lanes the outline and debug-line vertex
    /// stage expands each segment with. Refreshed from the frame's own
    /// target size before the draw.
    debug_line_uniform: wgpu::Buffer,
    debug_line_uniform_bg: wgpu::BindGroup,
    /// Separate uniform for Vanilla `debugLineStrip(1.0)` hairlines (F3+G chunk
    /// borders, F3+B hitboxes, leashes) so both widths coexist in one pass.
    debug_hairline_uniform: wgpu::Buffer,
    debug_hairline_uniform_bg: wgpu::BindGroup,
    debug_lines: Option<(wgpu::Buffer, u32, usize)>,
    debug_hairlines: Option<(wgpu::Buffer, u32, usize)>,
    debug_line_vertices: Vec<DebugLineVertex>,
    entity_ber: Option<DynamicGeometryRing>,
    entity_ber_scratch: EntityBerGeometry,
    /// Translucent BER bucket (`beaconBeam` glow planes, end-portal and
    /// end-gateway surfaces): own ring because it draws on the `lit_alpha`
    /// pipeline with no depth write, after the opaque entity/BER stream.
    entity_ber_translucent: Option<DynamicGeometryRing>,
    /// Vanilla's entity auxiliary quads — the burning-body flame billboards
    /// `EntityRenderDispatcher.renderFlame` emits — sample the **blocks**
    /// atlas (`Sheets.cutoutBlockSheet`), so they cannot ride `entity_ber`'s
    /// entity-atlas bind group. Own ring, own draw, same pass and pipeline.
    entity_flame: Option<DynamicGeometryRing>,
    entity_flame_scratch: EntityBerGeometry,
    particles: Option<DynamicGeometryRing>,
    particle_alphas: Vec<f32>,
    particle_vertex_scratch: Vec<TerrainVertex>,
    particle_index_scratch: Vec<u32>,
    /// Instanced billboard path: per-frame `ParticleInstance` records
    /// staged into `particle_instances` — replaces the CPU quad staging
    /// whenever `particle_instancing` is on.
    particle_instances: Option<ParticleInstanceRing>,
    particle_instance_scratch: Vec<ParticleInstance>,
    /// `true` when the billboard pipeline exists and instancing is
    /// enabled — [`Self::set_particle_instancing_enabled`] can force the
    /// CPU quad path for parity testing or pathological adapters.
    particle_instancing: bool,
    /// `ParticleInstance` records written to the billboard ring
    /// (cumulative — the per-frame bound is `MAX_DYNAMIC_QUADS`).
    pub particle_instance_uploads: u64,
    /// Input quads/particles dropped by the `MAX_DYNAMIC_QUADS`
    /// per-frame upload bound (cumulative, both paths).
    pub particle_instances_capped: u64,
    /// `set_particle_*` calls routed through the CPU quad path — forced
    /// fallback plus quads outside the instanced bilinear model.
    pub particle_cpu_fallbacks: u64,
    /// Steady frames served from already-allocated dynamic-geometry
    /// ring buffers (`stage_dynamic_geometry` reuse hits).
    pub dynamic_ring_reuses: u64,
    /// Vertex/index buffer objects the dynamic rings have created
    /// (warm-up + capacity growth only — constant in steady state).
    pub dynamic_buffer_allocs: u64,
    subworld_gpu: SubWorldGpuCache,
    offscreen_target: Option<OffscreenTarget>,
    offscreen_readback: Option<wgpu::Buffer>,
    scaled_target: Option<ScaledTarget>,
    /// Edge-adaptive 5-tap spatial sharpen pass used for the
    /// `render_scale < Native100` upscale (created lazily on first use).
    sharpen: Option<SharpenGpu>,
    /// Dedicated `MEGU_WATER_SURFACE_WGSL` pass — created the first frame
    /// any live section carries decoded water geometry, `None` otherwise.
    water: Option<WaterGpu>,
    /// Current biome underwater tint/filter for the water-only uniform lane.
    water_depth_tint: [f32; 4],
    /// `MEGU_TERRAIN_LIT_WGSL` receiver path: created lazily on the first
    /// [`Self::upload_lit_terrain`] call (the decoded-vertex stream is for
    /// explicit lit uploads, not the packed section path).
    lit_terrain: Option<LitTerrainGpu>,
    /// Grow-only staged vertex buffer behind [`Self::lit_terrain`].
    /// `upload_lit_terrain` runs on every shadow-active frame that has entity
    /// or BER geometry, so a fresh `create_buffer` per frame would churn two
    /// VRAM allocations every frame; the payload is overwritten in place with
    /// `queue.write_buffer` and the buffer is recreated only on geometric
    /// growth. Capacity is an element count ([`TerrainVertex`] records).
    lit_terrain_vb: Option<wgpu::Buffer>,
    lit_terrain_vb_cap: usize,
    /// Index-buffer twin of [`Self::lit_terrain_vb`] (`u32` element count).
    lit_terrain_ib: Option<wgpu::Buffer>,
    lit_terrain_ib_cap: usize,
    /// Vanilla 3-D entity nameplates staged for the frame
    /// (`EntityRenderer.renderNameTag`), already in world-space billboard
    /// triangles by [`nameplate_quads`].
    entity_nameplates: Vec<NameplateQuad>,
    /// Lazily created GPU state of the nameplate lane; `None` until the first
    /// frame that has at least one plate.
    nameplate_gpu: Option<NameplateGpu>,
    /// Epoch of the last `ShadowGpu` creation — `lit_terrain`'s group-0
    /// bind group holds depth-texture refs that go stale on rebuild.
    shadow_gpu_epoch: u64,
    /// Pending stained-glass casters the lazy `MEGU_STAINED_GLASS_SHADOW_COLOR_WGSL`
    /// pass uploads on the next shadow encode (`None`/`empty` = zero cost).
    pending_stained_casters: Vec<StainedCasterVertex>,
    /// Sections whose latest mesh data completed VRAM upload — the window
    /// loop drains this and calls
    /// `WorldState::release_uploaded_section_cpu_copies` on each.
    uploaded_section_coords: Vec<SectionCoord>,
    /// Bumped by `upload_block_atlas` — the cutout caster's atlas bind
    /// group holds texture/storage-buffer refs that go stale on reload.
    atlas_epoch: u64,
    /// The negotiated built-in shadow quality (`negotiate_builtin_shadow_quality`
    /// output); `Off` unless [`Self::set_shadow_quality`] ran.
    pub shadow_quality: BuiltinShadowQuality,
    /// Water appearance tier the section terrain path is currently built
    /// against: [`FluidSurface::Vanilla`] (default) keeps fluids on the
    /// atlased translucent path, [`FluidSurface::Stylised`] opts into the
    /// bespoke water pass. Style-driven — [`FluidSurface::for_visual_style`] —
    /// unless `MEGU_FLUID_SURFACE` pinned an
    /// `fluid_surface_override`. Section geometry is built off-thread
    /// against this value, so a change surfaces through
    /// [`Self::take_fluid_surface_changed`] and the host re-stages its loaded
    /// sections.
    pub fluid_surface: FluidSurface,
    /// Preserved `MEGU_FLUID_SURFACE` value: `Some` pins the tier for the
    /// renderer's lifetime so a preset switch cannot override an explicit
    /// operator choice, `None` lets [`Self::set_visual_style`] drive it.
    fluid_surface_override: Option<FluidSurface>,
    /// `fluid_surface` changed since the host last asked — the re-stage
    /// signal for already-loaded section geometry.
    fluid_surface_dirty: bool,
    /// Render-scale preset for the composed world pass (`Native100` = the
    /// world and the UI overlay both render at target resolution).
    pub render_scale: RenderScalePreset,
    shadow_cache: DirtyOnlyShadowCache,
    shadow: Option<ShadowGpu>,
    shadow_active: bool,
    last_shadow_camera: Option<[f32; 9]>,
    /// Zero-alloc FNV-1a digest of the caster set the shadow pass last saw
    /// ([`subworld_caster_digest`]); `EMPTY_CASTER_DIGEST` until a sync
    /// records real caster state.
    last_shadow_casters: u64,
    /// Epoch bumped whenever `subworld_gpu.sync` lands real geometry or
    /// instance changes — recorded cascade bundles fold it into their
    /// key because buffer replacement leaves recorded slices stale even
    /// when counts/transforms match.
    subworld_gpu_epoch: u64,
    /// Number of shadow depth passes completed (one per cache re-render).
    pub shadow_rerender_count: u64,
    /// Number of composed frames that reused an existing shadow texture.
    pub shadow_reuse_count: u64,
    /// Decision the [`DirtyOnlyShadowCache`] returned for the most recent
    /// composed frame (`FirstFrame` until one renders).
    pub last_shadow_decision: ShadowCacheDecision,
    /// Rotation-invariant shadow state built for the current frame
    /// ([`build_stable_shadow_uniforms`] — light orthos depend on camera
    /// position, sun, and clip planes only, never yaw/pitch).
    frame_stable_shadow: Option<StableShadow>,
    /// Light-space ortho volumes each cascade's depth map was last
    /// rendered with — sampling matrices and the per-cascade caster AABB
    /// cull both come from these, not the live frame's values.
    rendered_orthos: [CascadeOrtho; 3],
    /// Light view-proj matrices matching the rendered depth maps, per
    /// cascade; written into the receiver uniform every frame so spread
    /// updates keep unrendered cascades sampling their own maps.
    rendered_lvp: [[[f32; 4]; 4]; 3],
    /// Cascades whose ortho drifted since their last render — bit per
    /// layer, drained one per frame on non-emergency updates.
    pending_cascade_layers: u8,
    /// Camera position the current frame's shadow matrices were built
    /// against — the anchor the `shadow_rel` camera-relative matrices in
    /// the shadow receiver/caster uniform tails are computed with.
    shadow_frame_camera_pos: [f32; 3],
    /// Composed frames where a pure yaw/pitch camera rotation (static
    /// position, sun, world) reused the shadow map — the
    /// rotation-invariant orthos make the reuse bit-exact.
    pub shadow_rotation_reuses: u64,
    /// Caster draws skipped by the per-cascade light-space AABB test
    /// (region arenas and loose sections outside the cascade volume).
    pub shadow_regions_culled: u64,
    /// `draw_indexed` calls recorded into cascade render bundles,
    /// cumulative — proves arena-resident casters ride the region-merged
    /// path (a handful of range draws per region, not one per section).
    pub shadow_caster_draws: u64,
    /// Bytes written to the shadow caster draw pool on the most recent
    /// `encode_shadow_map` — one 256-byte identity record plus any
    /// sub-world model matrices, instead of one record per section.
    pub shadow_caster_ubo_bytes: u64,
    /// Fullscreen depth-equal sky pass drawn after opaque terrain.
    sky: SkyGpu,
    /// GPU paradigm from host hardware detection — drives depth-store
    /// policy (TBDR discard) for the composed pass.
    gpu_paradigm: GpuComputeParadigm,
    /// Composed frames whose depth attachment was `Discard`ed after use
    /// (TBDR on-chip tile depth, no writeback).
    pub tbdr_depth_discards: u64,
    /// The active shaderpack hook verdict (or `None` for built-in).
    pub shaderpack: ShaderpackAttempt,
    /// User brightness multiplier, `50..=200` percent.
    gamma_pct: u16,
    smooth_lighting: bool,
    /// Vanilla `Options.clouds`: Off / Fast slab / Fancy 3D mesh + depth prepass.
    clouds_mode: CloudMode,
    /// Vanilla `Options.mipmapLevels` (`0..=4`), clamped on setter.
    mipmap_levels: u8,
    /// Sky-light daylight factor for the `Shadows: Off` entity/BER
    /// fallback tint — refreshed every composed frame in
    /// [`Self::prepare_shadow`] from the live light map's full-block-light
    /// sample. Defaults to full daylight before the first frame encodes.
    entity_light_daylight: f32,
    /// The live Vanilla 16×16 light map. Rebuilt only when its
    /// [`crate::lightmap::LightTextureParams`] key changes, so terrain and
    /// entity shading read one authoritative table.
    light_texture: crate::lightmap::LightTexture,
    /// Settings -> Video `comfort_exposure` toggle — packed into the
    /// `camera_forward.w` feature lane (`MEGU_TERRAIN_LIT_WGSL`) and the
    /// shared `env.optics.x` lane (`COMPOSITE_TERRAIN_WGSL`) every
    /// `prepare_shadow`/env write so section terrain finally reads it too.
    /// Defaults off, matching `VideoSettings::default()` in the UI settings.
    comfort_exposure: bool,
    /// Settings -> Video `indirect_light_bounce` toggle — same packed lanes,
    /// gating the dynamic-light multi-bounce lobe and the terrain hemisphere
    /// lift. Defaults off, matching `VideoSettings::default()`.
    indirect_light_bounce: bool,
    /// Settings -> Shaders `night_sky` toggle — gates the sky dome's
    /// star field via `celestial_params.x` every `prepare_shadow`
    /// (default on: vanilla night skies show stars).
    night_sky_enabled: bool,
    /// Pack-supplied `gbuffers_*` pipelines for Create sub-worlds and
    /// kinetic parts (`None` = built-in `COMPOSITE_LIT_WGSL` path).
    pack_subworld: Option<PackSubworldGpu>,
    /// Latest notice line the HUD/diagnostics can display.
    pub notice: Option<String>,
    first_person_viewmodel: FirstPersonViewmodel,
    offhand_viewmodel: FirstPersonViewmodel,
    gameplay_screen_overlay: GameplayScreenOverlay,
    viewmodel_pass: FirstPersonViewmodelPass,
    offhand_viewmodel_pass: Option<FirstPersonViewmodelPass>,
    crack_overlay_pass: BlockBreakCrackPass,
    panorama_pass: TitlePanoramaPass,
    celestial_weather_pass: TexturedCelestialWeatherPass,
    textured_overlay_pass: TexturedGameplayOverlayPass,
    viewmodel_depth_texture: Option<wgpu::Texture>,
    viewmodel_depth_view: Option<wgpu::TextureView>,
    viewmodel_depth_size: (u32, u32),
    title_panorama_active: bool,
    title_panorama_yaw_rad: f32,
    title_panorama_pitch_rad: f32,
    title_panorama_fade_alpha: f32,
    viewmodel_uv_rect: Option<[f32; 4]>,
    viewmodel_enchanted: bool,
    offhand_viewmodel_uv_rect: Option<[f32; 4]>,
    offhand_viewmodel_enchanted: bool,
    viewmodel_light_rgb: [f32; 3],
    viewmodel_time_secs: f32,
    world_env_dimension_kind: u8,
    draw_textured_cloud_deck: bool,
    world_env_rain_level: f32,
    /// Vanilla `Level.getThunderLevel(partial)`, already rain-scaled.
    world_env_thunder_level: f32,
    /// Vanilla `ClientLevel.getSkyFlashTime()`, the remaining flash ticks.
    world_env_sky_flash_ticks: u32,
    /// `Camera.getFluidInCamera()` for this frame's render camera — selects
    /// the `FogType` the fog colour and range producers resolve.
    world_env_camera_fluid: crate::atmosphere::CameraFluid,
    world_env_snowy: bool,
    fog_modifiers: (f32, bool, bool, bool, bool, bool),
    world_env_moon_phase: u8,
    world_env_sun_dir: [f32; 3],
    world_env_time_secs: f32,
    /// Local sky-light enclosure `0..=1` probed by the window each frame —
    /// folded into the volumetric frame's `cave_amount` so entering a dark
    /// cave drives cave mist even when the atmosphere's own medium factor
    /// reads clear air.
    world_env_cave_amount: f32,
    /// `ClientLevelData.isFlat` — `getClearColorScale` returns `1.0` for a
    /// flat world and `0.03125` otherwise, scaling the void darkening.
    world_is_flat: bool,
    /// Vanilla `LevelRenderer.renderSnowAndRain`'s column window — the
    /// `MOTION_BLOCKING` surface, biome precipitation and per-column light of
    /// the 21×21 columns around the camera, rebuilt when the integer camera
    /// column or the section revision moves.
    precipitation_columns: PrecipitationColumnCache,
    /// Frames encoded with the open-sky fallback instead of real columns
    /// (title/panorama, device-loss restart, an empty world). The production
    /// path must keep this at `0` while a world is loaded.
    precipitation_open_sky_frames: u64,
    /// Settings -> Visual `stellar_night_sky` toggle — opt-in procedural
    /// Milky Way/aurora pass over `STELLAR_SKY_WGSL`. `false` (the
    /// `Vanilla` default) keeps [`Self::stellar_sky_gpu`] unallocated and
    /// nothing drawn.
    stellar_night_sky: bool,
    /// Lazily-allocated stellar pass; rebuilt if the target format
    /// changes (surface reconfigure).
    stellar_sky_gpu: Option<StellarSkyGpu>,
    /// Settings -> Visual `hybrid_cubic_clouds` toggle — opt-in drifting
    /// cubic decks that soften `VolumetricFrame::sun_intensity` through
    /// `sample_cloud_shadow_attenuation`. `false` returns exactly `1.0`,
    /// bit-identical in `Vanilla`.
    hybrid_cubic_clouds: bool,
    /// `HybridCloudShadingParams` for the live cloud-shadow field — the
    /// nature pack's canonical weather defaults.
    hybrid_cloud_params: HybridCloudShadingParams,
    /// Last [`StellarSkyGpuUniform`] uploaded, kept for diagnostics and
    /// tests; `None` until an enabled composed frame encodes one.
    last_stellar_uniform: Option<StellarSkyGpuUniform>,
    /// Diagnostics/test override for the stellar sky's exposure feed;
    /// `Some(ev)` pins `StellarSkyProfile::exposure_ev`, `None` restores
    /// the live `HdrPostPipeline::adapted_ev()` read. Live rendering
    /// never sets this.
    stellar_exposure_ev_override: Option<f32>,
    /// Live cold-biome `0..=1` aurora gate sampled by the window from
    /// the camera biome's vanilla climate temperature.
    world_env_cold_biome: f32,
    /// This frame's camera forward look vector (unit-ish, raw basis
    /// row) staged by `set_camera`/`render_offscreen_composed_frame` so
    /// `resolve_frame_sky` — which runs `&self` — can feed the dawn/dusk
    /// sunrise-fog look-axis tint and the night-vision fog lift.
    frame_camera_forward: [f32; 3],
    /// `MobEffectInstance` fog drivers for `FogRenderer`'s
    /// `MobEffectFogFunction` pair (`ger$a`/`ger$b`): Blindness remaining
    /// duration in ticks (`u32::MAX` reads as `INFINITE_DURATION`) and
    /// Darkness remaining ticks plus its `getBlendFactor` ramp. `None`
    /// marks the effect absent.
    fog_blindness_ticks: Option<u32>,
    fog_darkness_ticks: Option<u32>,
    fog_darkness_blend: f32,
    /// Biome `getSkyColor` / `getFogColor` / `getWaterFogColor` at the
    /// camera, sRGB `0.0..=1.0`; plains constants until
    /// `set_biome_sky_fog_colors` runs.
    biome_sky_rgb: [f32; 3],
    biome_fog_rgb: [f32; 3],
    biome_water_fog_rgb: [f32; 3],
    /// Scratch for the far-to-near translucent section sort — reused every
    /// frame so the composed pass allocates nothing per frame.
    translucent_sort_scratch: Vec<(f32, SectionCoord)>,
    /// Night Vision lane of the light map (`GameRenderer.getNightVisionScale`).
    light_night_vision: f32,
    /// Darkness lane (`updateLightTexture`'s `f6`).
    light_darkness: f32,
    /// Boss-fight world darkening (`GameRenderer.getDarkenWorldAmount`).
    light_darken_world: f32,
    /// `LightTexture.blockLightRedFlicker`, advanced once per client tick.
    block_flicker: f32,
    /// Client tick `block_flicker` was last advanced at.
    block_flicker_tick: Option<u64>,
    spyglass_alpha: f32,
    biome_tint: [f32; 3],
    biome_tint_strength: f32,
    entity_atlas_texture: wgpu::Texture,
    /// Additive, lightmap-free entity overlay lane (`armorEntityGlint` + `eyes`).
    entity_overlay_pass: crate::entity_overlay_pass::EntityOverlayPass,
    /// `state_sprites` rows [`Self::set_block_state_face_sprites`] appends past
    /// the last block state, carrying vanilla's fluid sheets: `block/water_still`
    /// on Up/Down and `block/water_flow` on the sides, and the lava pair.
    ///
    /// Vanilla resolves a `Layer::Fluid` quad's sprite from the *fluid*, not
    /// from the block whose cell the fluid sits in
    /// (`LiquidBlockRenderer.getBlockSprite(FluidState)`; the block's own sprite
    /// is never consulted for a fluid face). A submerged seagrass or kelp cell
    /// still packs the host block's `state_id`, so its water surface used to
    /// resolve `seagrass` out of `state_sprites` and paint a solid block
    /// texture across the water. These two rows are the fix's authoritative
    /// target: `terrain_streaming` rewrites every `Layer::Fluid` vertex's
    /// `state_id` to the row of its own fluid before upload. The sprite *ids*
    /// come from the uploaded atlas, so a resource pack that replaces
    /// `block/water_still` moves the row with it.
    ///
    /// `None` when the loaded atlas has no such sprites (a jar-less or
    /// degraded install); the vertex keeps the host block's sprite then, exactly
    /// as before.
    water_fluid_state_id: Option<u32>,
    lava_fluid_state_id: Option<u32>,
    /// `RenderType.lightning()` lane — untextured additive bolt quads.
    entity_fx_pass: crate::entity_fx_pass::EntityFxPass,
    /// Wall clock (seconds) the glint texture matrix scrolls on. Staged by
    /// [`Self::set_entity_overlay_clock`] every frame, never by the 20 Hz
    /// entity staging cadence.
    entity_overlay_clock: f32,
    /// `InventoryScreen` / `CreativeModeInventoryScreen` 3-D player preview:
    /// the player rig drawn inside the panel's preview well, scissored and
    /// depth-cleared on top of the UI pass.
    inventory_paper_doll: InventoryPaperDollPass,
    /// Frames [`Self::inventory_paper_doll`] actually drew into the target —
    /// the lane's observable state, `0` while no inventory screen is open.
    inventory_paper_doll_frames: u64,
    particle_atlas_texture: wgpu::Texture,
    particle_atlas_frames: Option<VanillaParticleTextureAtlas>,
    entity_env_bg: wgpu::BindGroup,
    particle_env_bg: wgpu::BindGroup,
    /// Group 2 for `ParticleRenderType.TERRAIN_SHEET` quads: the same layout
    /// bound to the *blocks* atlas, which is where vanilla draws `block`
    /// debris (`TerrainParticle.getRenderType`). Rebuilt by
    /// [`Self::upload_block_atlas`].
    particle_terrain_env_bg: wgpu::BindGroup,
    /// Instance range `0..particle_terrain_instances` of the billboard ring
    /// samples the blocks atlas.
    particle_terrain_instances: u32,
    /// Per-instance terrain-sheet flag, pushed in lockstep with
    /// `particle_instance_scratch`.
    particle_instance_terrain: Vec<bool>,
    /// Terrain-sheet quads in the CPU quad stream — always the leading run,
    /// mirroring the instanced partition.
    particle_terrain_quads: usize,
    /// Retained billboard expansion for [`Self::set_particle_world`]'s
    /// non-instanced branch: the world's particles are expanded into quads
    /// through the same `append_particle_world_billboards` producer as the
    /// public quad API, without a fresh `Vec` per frame.
    particle_world_quad_scratch: Vec<VanillaParticleQuad>,
    destroy_stage_textures: Vec<wgpu::Texture>,
    world_env_textures: BTreeMap<VanillaEnvTexture, wgpu::Texture>,
    world_overlay_textures: BTreeMap<VanillaMiscOverlay, wgpu::Texture>,
    block_break_targets: Vec<CrackTarget>,
}

/// Byte stride of one sprite's `SpriteFrame` slot in the `atlas_rects`
/// table (a `rect` vec4 plus the `anim` aux vec4).
const ATLAS_SPRITE_FRAME_BYTES: u64 = 32;

// ---------------------------------------------------------------------------
// SHADER_F16 half-precision fragment variants (capability-gated)
// ---------------------------------------------------------------------------

fn fnv1a_u32(hash: &mut u64, value: u32) {
    fnv1a_u64(hash, u64::from(value));
}

/// Digest of the empty bank — the `last_shadow_casters` seed, so a bank
/// that never gains casters produces no spurious invalidation.
const EMPTY_CASTER_DIGEST: u64 = FNV1A_OFFSET;

// ---------------------------------------------------------------------------
// Rotation-invariant CSM ortho + sky uniform machinery
// ---------------------------------------------------------------------------

fn v3_dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn v3_scale(a: [f32; 3], k: f32) -> [f32; 3] {
    [a[0] * k, a[1] * k, a[2] * k]
}

fn v3_add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

impl GpuRenderer {
    /// Encode the whole world pass (terrain + sub-worlds + instanced parts)
    /// into `target.view` at `target.size`, clearing to the atmosphere
    /// horizon. `target.view_proj` must already match the target aspect.
    ///
    /// `MEGU_SKY_ATMOSPHERE_WGSL` needs a separate fullscreen pass with its
    /// own group-0 shadow uniform; this pass currently clears the sky and uses
    /// group 0 for terrain frame/section data. `MEGU_WATER_SURFACE_WGSL`
    /// requires float3 world-position and per-vertex `depth_hint` inputs
    /// (currently inverted skylight, not scene depth),
    /// whereas translucent terrain uploads packed block vertices without a
    /// water-depth attribute. Both require dedicated integration work.
    fn encode_composed_world(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: &ComposedWorldTarget<'_>,
    ) {
        self.ensure_depth(target.size.0, target.size.1);
        self.prepare_depth_graph(target.size);
        self.write_water_and_sky_uniforms(target);
        self.begin_render_upload_frame();
        self.cull_live_sections(&target.view_proj, target.camera_position, target.focal_y_px);
        self.culled_sections += self.cull_result.len() as u64;
        self.last_frame_culled_sections = self.cull_result.len();
        self.submit_hiz_job(&target.view_proj, target.camera_position);
        let indirect =
            self.encode_gpu_indirect_cull(encoder, &target.view_proj, target.camera_position);

        // The CPU and GPU paths share the retained region ordering buffer.
        // Move scratch out while recording so GPU resources can be borrowed
        // independently of the CPU data staged for upload.
        let mut scratch = std::mem::take(&mut self.composite.frame_scratch);
        scratch.draws.clear();
        self.prepare_opaque_terrain_bundle(target, &mut scratch, !indirect);
        // The baked-quad batch stages its metadata table and indirect args
        // before the pass opens: both uploads and any growth need `&mut self`,
        // which the recording phase cannot borrow.
        self.prepare_baked_section_batches(target);
        self.record_composed_world_pass(encoder, target, &mut scratch, indirect);
        self.encode_composed_post_world(encoder, target);
        if self.gpu_hiz.is_some() {
            self.encode_gpu_hiz_build(encoder);
            self.gpu_hiz_frame_vp = Some(target.view_proj);
        }
        self.ctx.queue.write_buffer(
            &self.composite.draw_ubo,
            0,
            bytemuck::cast_slice(&scratch.draws),
        );
        self.composite.frame_scratch = scratch;
    }

    fn prepare_depth_graph(&mut self, size: (u32, u32)) {
        // Composed-frame render graph: the transient frame depth plus
        // every post-world consumer registered this frame. The compiled
        // plan's `lifetime(frame_depth)` answers "does anything past the
        // world pass still read the attachment" — the dead-pass-culled,
        // alias-coloured view of the same dependency the depth store op
        // needs — and the aliasing telemetry reports how much transient
        // VRAM the frame's pass set could share.
        let (width, height) = size;
        let gpu_hiz = self.gpu_hiz.is_some();
        let world_env = !self.title_panorama_active;
        // `post_frame.hdr` is only set under `MeguNatural`, so a Vanilla
        // frame adds no pass and no dependency here.
        let volumetric = self.post_frame.hdr;
        let key = (size, gpu_hiz, world_env, volumetric);
        if self.depth_graph_key == Some(key) {
            return;
        }
        let mut graph = RenderGraph::new();
        let frame_depth = graph.add_transient_resource(ResourceDesc {
            bytes: u64::from(width) * u64::from(height) * 4,
            kind_tag: 1, // depth32 target family
        });
        let world_pass = graph.add_pass("composed-world", &[], &[frame_depth], true);
        if gpu_hiz {
            // The GPU Hi-Z culler reads the depth attachment after the
            // pass to build next frame's pyramid — a real downstream
            // consumer forcing depth writeback.
            graph.add_pass("gpu-hiz-depth-build", &[frame_depth], &[], true);
        }
        if world_env {
            // `world_env_pass` samples the world depth attachment for
            // celestial bodies, precipitation and clouds. Registering it as
            // a reader is mandatory on TBDR: without this edge the first
            // frame's depth tile may be discarded before the pass runs.
            graph.add_pass("world-env-pass", &[frame_depth], &[], true);
        }
        if volumetric {
            // `VolumetricLightPass::encode` marches the full-res depth in a
            // post-world encoder — same cross-encoder read contract as
            // `world-env-pass`, so the store op must keep the tile alive.
            graph.add_pass("volumetric-light", &[frame_depth], &[], true);
        }
        match graph.compile() {
            Ok(compiled) => {
                self.depth_graph_key = Some(key);
                self.render_graph_compiles += 1;
                self.render_graph_culled_passes += compiled.culled_passes.len() as u64;
                self.render_graph_aliased_bytes += compiled.vram_saved_bytes;
                let world_pos = compiled
                    .order
                    .iter()
                    .position(|&pass| pass == world_pass)
                    .unwrap_or(0) as u32;
                self.graph_depth_consumed = compiled
                    .lifetime(frame_depth)
                    .map(|(_, last)| last > world_pos);
            }
            Err(_) => {
                // A failed compile must never drop the depth writeback —
                // fail closed so the attachment stays readable.
                self.depth_graph_key = None;
                self.graph_depth_consumed = Some(true);
            }
        }
    }

    fn write_water_and_sky_uniforms(&mut self, target: &ComposedWorldTarget<'_>) {
        // Lazily stand up the dedicated water pass the first frame any
        // resident section carries decoded water geometry, and refresh
        // its shadow-uniform (stable frame state when shadow resources
        // are active, else a local fallback from the live world clock).
        // The gate is the resident geometry, not the current tier: a vanilla
        // world never decodes that stream, so the pass and its shader are
        // never created, and a live tier switch keeps drawing the stream the
        // already-staged sections carry until the host re-stages them.
        if self.water_sections > 0 {
            self.ensure_water();
            let mut uniforms = self
                .frame_stable_shadow
                .map(|s| s.uniforms)
                .unwrap_or_else(|| {
                    water_fallback_uniforms(
                        target.view_proj,
                        target.camera_position,
                        target.world_time_ticks,
                    )
                });
            // The water shader does not use camera-right. Reuse its existing
            // vec4 only in this water-specific UBO to pass the same biome
            // depth tint/filter as underwater fog, without a new binding.
            uniforms.camera_right = self.water_depth_tint;
            // Water does not sample shadow cascades or `camera_up`; carry the
            // frame's exact terrain fog color (linear) and range/shape so
            // distant water blends seamlessly into the horizon without a new
            // binding.
            if let Some(sky) = self.frame_sky {
                let fog_lin = srgb_rgb_to_linear(sky.fog_rgb);
                uniforms.camera_up = [fog_lin[0], fog_lin[1], fog_lin[2], 1.0];
                uniforms.cascade_splits = [
                    sky.fog_range.0,
                    sky.fog_range.1,
                    fog_shape_bit(sky.fog_shape),
                    0.0,
                ];
            } else {
                uniforms.camera_up = [0.0; 4];
                uniforms.cascade_splits = [0.0; 4];
            }
            let water = self.water.as_ref().expect("ensured");
            self.ctx.queue.write_buffer(
                &water.uniform,
                0,
                bytemuck::bytes_of(&pack_shadow_uniforms(&uniforms)),
            );
        }
        if let Some(stable) = &self.frame_stable_shadow {
            // The dome reads only camera vectors, sun, render/celestial
            // params — all carried by the frame's stable uniform build.
            self.ctx.queue.write_buffer(
                &self.sky.uniform,
                0,
                bytemuck::bytes_of(&pack_shadow_uniforms(&stable.uniforms)),
            );
        }
        let kind = match self
            .frame_sky
            .map(|sky| sky.sky_kind)
            .unwrap_or(crate::atmosphere::VanillaSkyKind::Normal)
        {
            crate::atmosphere::VanillaSkyKind::Normal => 0.0,
            crate::atmosphere::VanillaSkyKind::None => SKY_KIND_NONE,
            crate::atmosphere::VanillaSkyKind::End => SKY_KIND_END,
        };
        let sky_rgb = self
            .frame_sky
            .map(|sky| sky.sky_rgb)
            .unwrap_or(megu_kernel::VANILLA_PLAINS_SKY_RGB);
        // The dome fades toward the same `FogRenderer` output the world pass
        // clears and fogs with, over the `FOG_SKY` range that producer
        // resolved — never a second, shader-side constant.
        let fog_rgb = self
            .frame_sky
            .map(|sky| sky.fog_rgb)
            .unwrap_or(megu_kernel::VANILLA_PLAINS_FOG_RGB);
        let sky_fog_range = self
            .frame_sky
            .map(|sky| sky.sky_fog_range)
            .unwrap_or_else(|| {
                megu_kernel::entity_interp::vanilla_sky_fog_distances(
                    megu_kernel::entity_interp::VanillaFogKind::Air { thick_fog: false },
                    crate::vanilla_render_distance_blocks(12),
                )
            });
        let frame = SkyFrameUniforms {
            color: [sky_rgb[0], sky_rgb[1], sky_rgb[2], kind],
            fog: [fog_rgb[0], fog_rgb[1], fog_rgb[2], 1.0],
            fog_range: [sky_fog_range.0, sky_fog_range.1, 0.0, 0.0],
        };
        self.ctx
            .queue
            .write_buffer(&self.sky.frame, 0, bytemuck::bytes_of(&frame));
    }

    fn prepare_opaque_terrain_bundle(
        &mut self,
        target: &ComposedWorldTarget<'_>,
        scratch: &mut ComposedDrawScratch,
        include_arenas: bool,
    ) {
        // Indirect draws depend on mutable args buffers, and fades bake
        // into draw uniforms. Neither can use the recorded commands.
        if !include_arenas || target.chunk_fades.any_fading() {
            self.terrain_bundle = None;
            self.terrain_bundle_key = None;
            return;
        }
        // Opaque-terrain bundle key: every input the recorded commands
        // depend on. `world_revision` covers residency/graph/cull-set
        // changes (and arena buffer replacement bumps it too), the
        // view-proj bits pin the camera and culled set, `fades_active`
        // gates caching entirely — animated fades bake into draw
        // uniforms and must re-encode every frame.
        let camera_position = target.camera_position;
        let camera_section = SectionCoord(
            (camera_position[0] / EDGE as f32).floor() as i32,
            (camera_position[1] / EDGE as f32).floor() as i32,
            (camera_position[2] / EDGE as f32).floor() as i32,
        );
        let mut view_proj_bits = [0u32; 16];
        for (dst, src) in view_proj_bits
            .iter_mut()
            .zip(target.view_proj.iter().flatten())
        {
            *dst = src.to_bits();
        }
        // Indirect draws carry no per-section uniforms, so bundles are
        // only eligible when the CPU path owns the frame — recording an
        // indirect-args submission would snapshot a buffer handle the
        // next frame's record rebuild may have grown past.
        let key = TerrainBundleKey {
            camera_section: (camera_section.0, camera_section.1, camera_section.2),
            view_proj_bits,
            world_revision: self.cull_world_revision,
            hiz_revision: self.hiz_revision,
            scene_revision: self.scene_revision,
            atlas_epoch: self.atlas_epoch,
            fades_active: false,
            shadow_active: self.shadow_active,
            shadow_gpu_epoch: self.shadow_gpu_epoch,
            draw_capacity: self.composite.draw_capacity,
            target_format: self.target_format,
            lights_epoch: self.lights_epoch,
        };
        if self.terrain_bundle_key == Some(key) && self.terrain_bundle.is_some() {
            self.terrain_bundle_hits += 1;
            scratch
                .draws
                .extend_from_slice(&self.composite.terrain_draw_scratch);
            return;
        }
        let mut encoder =
            self.ctx
                .device
                .create_render_bundle_encoder(&wgpu::RenderBundleEncoderDescriptor {
                    label: Some("terrain-opaque-bundle"),
                    color_formats: &[Some(self.target_format)],
                    depth_stencil: Some(wgpu::RenderBundleDepthStencil {
                        format: DEPTH_FORMAT,
                        depth_read_only: false,
                        stencil_read_only: true,
                    }),
                    sample_count: 1,
                    multiview: None,
                });
        let stats = self.encode_opaque_terrain(&mut encoder, target, scratch, true);
        self.terrain_bundle = Some(encoder.finish(&wgpu::RenderBundleDescriptor {
            label: Some("terrain-opaque-bundle"),
        }));
        self.composite
            .terrain_draw_scratch
            .clone_from(&scratch.draws);
        self.terrain_bundle_key = Some(key);
        self.terrain_bundle_stats = stats;
        self.terrain_bundle_records += 1;
    }

    /// Record CPU opaque draws into the live pass or its cached bundle.
    fn encode_opaque_terrain<'a>(
        &'a self,
        pass: &mut impl wgpu::util::RenderEncoder<'a>,
        target: &ComposedWorldTarget<'_>,
        frame_scratch: &mut ComposedDrawScratch,
        include_arenas: bool,
    ) -> (u64, u64, usize, usize) {
        let gpu = &self.composite;
        let shadow = self.active_shadow_gpu();
        let opaque_pipeline = shadow.map_or(&gpu.terrain_opaque_pipeline, |s| &s.terrain_color);
        let region_pipeline =
            shadow.map_or(&gpu.terrain_region_pipeline, |s| &s.terrain_region_color);
        let draw_bg = &gpu.draw_bg;
        let scratch = &mut frame_scratch.draws;
        let scene = self.scene.as_ref();
        let live_sections = &self.live_sections;
        let region_arenas = &self.region_arenas;
        // O(#regions): the resident subset of `live_sections`, used both to
        // gate the per-section fallback walk and (indirect) to know how many
        // sections still need bucket draws.
        let arena_resident_sections: usize =
            region_arenas.values().map(|arena| arena.slots.len()).sum();
        let shared_index = &self.shared_quad_index_buffer;
        let culled_sections = &self.cull_result;
        let camera_position = target.camera_position;
        let render_meta = &self.section_render_meta;
        let chunk_fades = target.chunk_fades;
        let frame_bind_group = &self.frame_bind_group;
        let env_bind_group = &gpu.env_bg;
        let shadow_receiver_bg = shadow.map(|s| &s.receiver_bg);
        let view_proj = &target.view_proj;
        let lights = &self.frame_packed_lights;
        // Bundle-recorded passes start with empty bind-group state, so the
        // environment (group 2) and optional shadow receiver (group 3) the
        // composite pipeline layouts expect are bound here once — the same
        // bind the inline pass relied on persisting from before the loop.
        pass.set_bind_group(2, Some(env_bind_group), &[]);
        if let Some(receiver) = shadow_receiver_bg {
            pass.set_bind_group(3, Some(receiver), &[]);
        }
        let mut skipped_buckets = 0u64;
        let mut arena_draws = 0u64;
        let mut arena_sections = 0usize;
        let mut arena_regions = 0usize;
        let mut slot = |model: Mat4, fade: f32, alpha: f32, light_mask: u64| -> u32 {
            let index = scratch.len();
            scratch.push(CompositeDrawUniforms {
                mvp: mat4_mul(view_proj, &model),
                model,
                params: [fade, alpha, 0.0, 0.0],
                params2: [
                    f32::from_bits(light_mask as u32),
                    f32::from_bits((light_mask >> 32) as u32),
                    0.0,
                    0.0,
                ],
                // Terrain lanes never straddle a gate: the clip is only for
                // sub-world draws, which reach it through `push_lit_draw`.
                clip_keep: PORTAL_CLIP_DISABLED,
                _stride_pad: [0.0; 20],
            });
            index as u32 * DRAW_UNIFORM_STRIDE
        };
        // Opaque terrain: the demo scene, then every live section —
        // arena-resident sections as merged per-region bucket draws,
        // the rest through per-section buffers with the same facing
        // cull applied per bucket.
        pass.set_pipeline(opaque_pipeline);
        if let Some(scene) = scene {
            if scene.opaque_index_count > 0 {
                let off = slot(COMPOSITE_IDENTITY, 1.0, 1.0, 0);
                pass.set_bind_group(0, Some(frame_bind_group), &[]);
                pass.set_bind_group(1, Some(draw_bg), &[off]);
                pass.set_vertex_buffer(0, Some(scene.opaque_vertices.slice(..)));
                pass.set_index_buffer(scene.opaque_indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..scene.opaque_index_count, 0, 0..1);
            }
        }
        // S4 shared region arena: one bind group + buffer pair per
        // 8x4x8 region; seven direction-bucket record sets merge into a few
        // draws per region, all indexed positionally into the one shared
        // canonical quad index buffer.
        if include_arenas && !region_arenas.is_empty() {
            pass.set_pipeline(region_pipeline);
            pass.set_index_buffer(shared_index.slice(..), wgpu::IndexFormat::Uint32);
            // Front-to-back: nearest regions rasterize first so hardware
            // Early-Z/Hi-Z rejects occluded far terrain before it shades.
            order_regions(
                &mut frame_scratch.region_order,
                region_arenas.keys().copied(),
                camera_position,
            );
            for &(_, origin) in &frame_scratch.region_order {
                let arena = &region_arenas[&origin];
                if arena.draw_empty() {
                    continue;
                }
                // Every merged run in this arena shades within one region
                // AABB — one sphere∩AABB pass gives the per-draw light mask
                // the WGSL walk ANDs against `light_count.yz`.
                let (region_min, region_max) = region_world_aabb(origin);
                let region_mask = draw_light_mask(region_min, region_max, lights);
                let mut bound = false;
                for (bucket, records) in arena.bucket_records.iter().enumerate() {
                    // Merged run of consecutive kept records sharing
                    // one fade value: (start, end, fade_bits).
                    let mut run: Option<(u32, u32, u32)> = None;
                    for record in records {
                        let coord = &record.coord;
                        let culled = culled_sections.contains(coord);
                        let kept = !culled
                            && section_draw_mask(
                                *coord,
                                camera_position,
                                section_protrusion(render_meta, *coord),
                            ) >> bucket
                                & 1
                                != 0;
                        if !kept {
                            if !culled {
                                skipped_buckets += 1;
                            }
                            if let Some((start, end, fade_bits)) = run.take() {
                                let off = slot(
                                    COMPOSITE_IDENTITY,
                                    f32::from_bits(fade_bits),
                                    1.0,
                                    region_mask,
                                );
                                pass.set_bind_group(1, Some(draw_bg), &[off]);
                                pass.draw_indexed(start..end, 0, 0..1);
                                arena_draws += 1;
                            }
                            continue;
                        }
                        if !bound {
                            pass.set_bind_group(0, Some(&arena.bind_group), &[]);
                            pass.set_vertex_buffer(0, Some(arena.vertex_buffer.slice(..)));
                            bound = true;
                        }
                        let fade = chunk_fades.fade_alpha(coord.0, coord.2);
                        match run {
                            Some((start, end, bits))
                                if end == record.start && bits == fade.to_bits() =>
                            {
                                run = Some((start, record.end, bits));
                            }
                            _ => {
                                if let Some((start, end, bits)) = run.take() {
                                    let off = slot(
                                        COMPOSITE_IDENTITY,
                                        f32::from_bits(bits),
                                        1.0,
                                        region_mask,
                                    );
                                    pass.set_bind_group(1, Some(draw_bg), &[off]);
                                    pass.draw_indexed(start..end, 0, 0..1);
                                    arena_draws += 1;
                                }
                                run = Some((record.start, record.end, fade.to_bits()));
                            }
                        }
                    }
                    if let Some((start, end, bits)) = run.take() {
                        let off = slot(COMPOSITE_IDENTITY, f32::from_bits(bits), 1.0, region_mask);
                        pass.set_bind_group(1, Some(draw_bg), &[off]);
                        pass.draw_indexed(start..end, 0, 0..1);
                        arena_draws += 1;
                    }
                }
                arena_sections += emitted_section_count(
                    &arena.bucket_records,
                    culled_sections,
                    camera_position,
                    render_meta,
                    &mut frame_scratch.arena_emitted,
                );
                arena_regions += usize::from(bound);
            }
            // Restore the per-section pipeline for the fallback path.
            pass.set_pipeline(opaque_pipeline);
        }
        // Steady frame with every live section arena-resident: the walk
        // below would visit each section only to reject it on `arena`, so the
        // O(N) scan is skipped outright. The resident count is O(#regions) and
        // the arena's slots are the resident subset of `live_sections`, so
        // equality is the exact "all resident" test.
        let fallback_sections = if arena_resident_sections == live_sections.len() {
            None
        } else {
            Some(live_sections.iter())
        };
        let mut per_section_index_bound = false;
        for (coord, section) in fallback_sections.into_iter().flatten() {
            if section.arena.is_some()
                || culled_sections.contains(coord)
                || section.opaque_index_total == 0
            {
                continue;
            }
            if !per_section_index_bound {
                // The fallback path draws the same canonical pattern — the
                // shared buffer serves local index space identically.
                pass.set_index_buffer(shared_index.slice(..), wgpu::IndexFormat::Uint32);
                per_section_index_bound = true;
            }
            let fade = chunk_fades.fade_alpha(coord.0, coord.2);
            let min = [
                coord.0 as f32 * EDGE as f32,
                coord.1 as f32 * EDGE as f32,
                coord.2 as f32 * EDGE as f32,
            ];
            // The section's 16³ box is the tightest possible draw AABB —
            // one sphere∩AABB pass narrows its light walk to the lights
            // that can actually reach it.
            let edge = EDGE as f32;
            let section_mask =
                draw_light_mask(min, [min[0] + edge, min[1] + edge, min[2] + edge], lights);
            match section.opaque_bucket_ranges {
                Some(ranges) => {
                    let draw_mask = section_draw_mask(
                        *coord,
                        camera_position,
                        section_protrusion(render_meta, *coord),
                    );
                    for (bucket, &(start, count)) in ranges.iter().enumerate() {
                        if count == 0 {
                            continue;
                        }
                        if draw_mask >> bucket & 1 == 0 {
                            skipped_buckets += 1;
                            continue;
                        }
                        let off = slot(COMPOSITE_IDENTITY, fade, 1.0, section_mask);
                        pass.set_bind_group(0, Some(&section.bind_group), &[]);
                        pass.set_bind_group(1, Some(draw_bg), &[off]);
                        pass.set_vertex_buffer(0, Some(section.terrain.opaque_vertices.slice(..)));
                        pass.draw_indexed(start..start + count, 0, 0..1);
                    }
                }
                None => {
                    let off = slot(COMPOSITE_IDENTITY, fade, 1.0, section_mask);
                    pass.set_bind_group(0, Some(&section.bind_group), &[]);
                    pass.set_bind_group(1, Some(draw_bg), &[off]);
                    pass.set_vertex_buffer(0, Some(section.terrain.opaque_vertices.slice(..)));
                    pass.draw_indexed(0..section.terrain.opaque_index_count, 0, 0..1);
                }
            }
        }
        (skipped_buckets, arena_draws, arena_sections, arena_regions)
    }

    fn record_composed_world_pass(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: &ComposedWorldTarget<'_>,
        scratch: &mut ComposedDrawScratch,
        use_indirect: bool,
    ) {
        let ComposedWorldTarget {
            view, clear_rgb, ..
        } = *target;
        // Sort visible translucent sections while `&mut self` is unborrowed
        // (before `pass` holds `&self.depth_view`). Same window: drain the
        // world-space staged live maps staged by `stage_live_maps`, and stage
        // the translucent batch in that sorted order so the recording phase
        // submits it without touching the device.
        self.sort_visible_translucent_sections(target.camera_position);
        self.prepare_translucent_batches(target);
        let mut map_stages = if target.record_live_maps {
            self.take_map_stages(false)
        } else {
            Vec::new()
        };
        // The world border rides the same textured-quad lane (one extra
        // batch, its own `Repeat` sampler): translucent, no depth write, so it
        // composites over the terrain it encloses exactly like vanilla's
        // `renderWorldBorder`.
        if let Some(border) = self.world_border_stage.take() {
            map_stages.push(border);
        }
        // `megu:media_v1` wall canvases ride the same textured-quad lane, one
        // batch per resident texture key.
        map_stages.append(&mut self.pending_canvas_stages);
        map_stages.append(&mut self.pending_world_item_stages);
        // Lazily build the map-stage GPU and pre-size its pipeline/vertex
        // buffer here: once `pass` opens it holds shared `self` borrows
        // (`depth_view`, the opaque-terrain `&'a self`), so no `&mut self`
        // work can happen inside the pass.
        if !map_stages.is_empty() {
            if self.map_stage_gpu.is_none() {
                self.map_stage_gpu = Some(MapStageGpu::new(
                    &self.ctx.device,
                    self.ctx.pipeline_cache(),
                ));
            }
            if let Some(gpu) = self.map_stage_gpu.as_mut() {
                gpu.prepare_stages(&self.ctx.device, target.format, &map_stages);
            }
        }
        let depth_store = self.depth_store_op();
        if depth_store == wgpu::StoreOp::Discard {
            self.tbdr_depth_discards += 1;
        }
        // W11 opt-in stellar sky: stage the uniform + lazily allocate the
        // pass BEFORE the render pass opens (`&mut self` is unavailable
        // inside it). The draw itself lands right after the sky dome so
        // it composites onto the same depth-1.0 sky pixels.
        let stellar_draw = self.prepare_stellar_sky_frame(target);
        self.prepare_entity_nameplates(&target.view_proj);
        let depth_view = self.depth_view.as_ref().expect("depth ensured");
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("composed-world"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: f64::from(clear_rgb[0]),
                        g: f64::from(clear_rgb[1]),
                        b: f64::from(clear_rgb[2]),
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: depth_store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let (skipped_buckets, mut arena_draws, mut arena_sections, mut arena_regions) =
            if let Some(bundle) = &self.terrain_bundle {
                pass.execute_bundles(std::iter::once(bundle));
                // Bundle execution clears the bind groups needed by later draws.
                pass.set_bind_group(2, &self.composite.env_bg, &[]);
                if let Some(shadow) = self.active_shadow_gpu() {
                    pass.set_bind_group(3, &shadow.receiver_bg, &[]);
                }
                self.terrain_bundle_stats
            } else {
                self.encode_opaque_terrain(&mut pass, target, scratch, !use_indirect)
            };
        if use_indirect {
            let indirect = self.gpu_indirect.as_ref().expect("indirect draws prepared");
            arena_sections += self.record_indirect_terrain(
                &mut pass,
                &target.view_proj,
                &mut scratch.draws,
                indirect,
            );
            arena_draws += indirect.cached_runs.len() as u64;
            arena_regions += indirect.cached_runs.len();
        }
        // `MEGU_TERRAIN_LIT_WGSL` receiver draws — explicitly
        // uploaded decoded-vertex terrain with sky/block light in
        // the attribute word (the packed section path stays on the
        // atlas composite pipelines).
        if let Some(lit) = &self.lit_terrain {
            // The staging buffers are retained on the renderer, so an entry
            // with a staged count always has both handles.
            let staged = self
                .lit_terrain_vb
                .as_ref()
                .zip(self.lit_terrain_ib.as_ref())
                .filter(|_| lit.index_count > 0);
            if let Some((vertices, indices)) = staged {
                pass.set_pipeline(&lit.pipeline);
                pass.set_bind_group(0, &lit.bind_group, &[]);
                pass.set_vertex_buffer(0, vertices.slice(..));
                pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..lit.index_count, 0, 0..1);
            }
        }
        // Distant-horizon LOD terrain (`LodMode::Medium`/`Far`): the far ring
        // draws with the full-detail terrain's depth contract, so a real chunk
        // always wins a coplanar comparison, and it lands before the sky dome's
        // depth-1.0 pass so the dome skips the pixels it covers. The uniform
        // this pipeline reads is the shared frame UBO, which the opaque streams
        // above left bound to a section group — re-bind it explicitly.
        if let Some(lod) = self.lod_terrain.as_ref().filter(|lod| lod.index_count > 0) {
            pass.set_bind_group(0, &self.frame_bind_group, &[]);
            lod.record(&mut pass);
        }
        // Sky dome behind all opaque geometry: the depth-1.0
        // fullscreen triangle passes `CompareFunction::Equal` only on
        // untouched pixels, so terrain-occluded sky never runs a
        // fragment — identical final image, minimal sky shading.
        pass.set_pipeline(&self.sky.pipeline);
        pass.set_bind_group(0, &self.sky.bind_group, &[]);
        pass.draw(0..3, 0..1);
        // W11 opt-in stellar sky: same depth-1.0 equality contract as the
        // dome, so stars only land on untouched sky pixels and never
        // brighten terrain. Additive `SRC_ALPHA, ONE` composites the
        // Milky Way/aurora emitters over the resolved dome colour.
        if stellar_draw {
            let gpu = self
                .stellar_sky_gpu
                .as_ref()
                .expect("stellar pass prepared above");
            pass.set_pipeline(&gpu.pipeline);
            pass.set_bind_group(0, &gpu.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        // Vanilla `LevelRenderer.renderSky` paints the dark void plane below
        // `horizon_height` inside the sky phase — after the sky dome (and
        // opaque terrain's depth) but BEFORE entities, translucent terrain,
        // and particles so alpha-blended world geometry composites over it.
        if !self.title_panorama_active {
            let aspect = target.size.0.max(1) as f32 / target.size.1.max(1) as f32;
            let env_frame =
                self.celestial_weather_frame(&target.camera, aspect, target.world_time_ticks);
            self.celestial_weather_pass
                .record_sky_void_plane(&mut pass, &env_frame);
            pass.set_bind_group(2, &self.composite.env_bg, &[]);
            if let Some(shadow) = self.active_shadow_gpu() {
                pass.set_bind_group(3, &shadow.receiver_bg, &[]);
            }
        }

        // All depth-writing world objects precede glass and water. Alpha
        // sub-worlds, particles and debug lines draw over those surfaces.
        let draws = &mut scratch.draws;
        let (instanced_draws, mut baked) = self.record_opaque_objects(&mut pass, target, draws);
        let translucent = self.record_translucent_terrain(&mut pass, target, draws);
        self.record_alpha_subworlds(&mut pass, target, draws);
        let baked_alpha = self.record_shaped_entries(&mut pass, target, draws, true);
        baked.mdi_draws += baked_alpha.mdi_draws;
        baked.batched_sections += baked_alpha.batched_sections;
        baked.direct_draws += baked_alpha.direct_draws;
        self.record_particles_and_debug_lines(&mut pass, &target.view_proj, target.size, draws);
        // World-space live maps (item frames) draw last inside the world
        // pass: depth-tested against scene depth, over debug lines —
        // matching vanilla's entity-pass placement closely enough that
        // the paper quad occludes correctly in both directions.
        if !map_stages.is_empty() {
            if let Some(gpu) = self.map_stage_gpu.as_ref() {
                gpu.record_stages(
                    &self.ctx.device,
                    &self.ctx.queue,
                    &mut pass,
                    &map_stages,
                    &target.view_proj,
                    target.format,
                );
            }
        }
        drop(pass);

        self.direction_buckets_skipped += skipped_buckets;
        self.region_arena_draws += arena_draws;
        self.bind_group_switches_saved += arena_sections.saturating_sub(arena_regions) as u64;
        self.instanced_kinetic_draws = instanced_draws;
        self.baked_mdi_draws += baked.mdi_draws;
        self.baked_mdi_sections_submitted += baked.batched_sections;
        self.baked_direct_batched_draws += baked.direct_draws;
        self.translucent_mdi_draws += translucent.mdi_draws;
        self.translucent_mdi_sections_submitted += translucent.batched_sections;
        self.translucent_direct_batched_draws += translucent.direct_draws;
        self.gpu_indirect_draw_passes += u64::from(use_indirect);
    }

    fn record_indirect_terrain(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view_proj: &Mat4,
        draws: &mut Vec<CompositeDrawUniforms>,
        indirect: &GpuIndirectBuffers,
    ) -> usize {
        let gpu = &self.composite;
        let shadow = self.active_shadow_gpu();
        pass.set_pipeline(shadow.map_or(&gpu.terrain_region_pipeline, |s| &s.terrain_region_color));
        pass.set_index_buffer(
            self.shared_quad_index_buffer.slice(..),
            wgpu::IndexFormat::Uint32,
        );
        let index = draws.len();
        draws.push(CompositeDrawUniforms {
            mvp: *view_proj,
            model: COMPOSITE_IDENTITY,
            params: [1.0, 1.0, 0.0, 0.0],
            params2: [0.0; 4],
            clip_keep: PORTAL_CLIP_DISABLED,
            _stride_pad: [0.0; 20],
        });
        let off = index as u32 * DRAW_UNIFORM_STRIDE;
        let mut sections = 0;
        for run in &indirect.cached_runs {
            let arena = &self.region_arenas[&run.origin];
            pass.set_bind_group(0, Some(&arena.bind_group), &[]);
            pass.set_bind_group(1, Some(&gpu.draw_bg), &[off]);
            pass.set_vertex_buffer(0, Some(arena.vertex_buffer.slice(..)));
            if run.count > 1 {
                pass.multi_draw_indexed_indirect(
                    &indirect.args,
                    u64::from(run.first) * 20,
                    run.count,
                );
            } else {
                pass.draw_indexed_indirect(&indirect.args, u64::from(run.first) * 20);
            }
            sections += run.count as usize;
        }
        sections
    }

    fn record_opaque_objects(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        target: &ComposedWorldTarget<'_>,
        draws: &mut Vec<CompositeDrawUniforms>,
    ) -> (u64, BakedBatchCounts) {
        let gpu = &self.composite;
        let subworld_gpu = &self.subworld_gpu;
        let entries = subworld_gpu.entries().filter(|entry| {
            entry.dim == target.subworld_dim
                && !(entry.index_count == 0
                    || entry.alpha < 0.999
                    || is_cloud_subworld_id(entry.id))
        });
        let mut entries = entries.peekable();
        if entries.peek().is_some() {
            let lit_opaque_pipeline = self.subworld_lit_pipeline(false).clone();
            pass.set_pipeline(&lit_opaque_pipeline);
            pass.set_bind_group(0, &gpu.lit_frame_bg, &[]);
            for entry in entries {
                self.record_lit_entry(pass, &target.view_proj, draws, entry, 1.0, false);
            }
        }
        let baked = self.record_shaped_entries(pass, target, draws, false);
        let instanced_pipeline = self
            .active_pack_subworld()
            .and_then(|p| p.instanced.as_ref())
            .unwrap_or_else(|| {
                self.active_shadow_gpu()
                    .map_or(&gpu.instanced_pipeline, |s| &s.instanced_color)
            });
        let mut instanced_draws = 0;
        // Opaque GPU-instanced mechanical parts (Create water
        // wheels, cogwheels, shafts, presses).
        let mut drew_instanced = false;
        for batch in subworld_gpu.batches() {
            if batch.index_count == 0
                || batch.instance_count == 0
                || batch.dim != target.subworld_dim
            {
                continue;
            }
            if !drew_instanced {
                pass.set_pipeline(instanced_pipeline);
                pass.set_bind_group(0, &gpu.lit_frame_bg, &[]);
                drew_instanced = true;
            }
            let model = batch.transform.model_matrix();
            let off = push_lit_draw(
                draws,
                &target.view_proj,
                model,
                1.0,
                1.0,
                0,
                0.0,
                false,
                batch.clip_keep,
            );
            pass.set_bind_group(1, &gpu.draw_bg, &[off]);
            pass.set_vertex_buffer(0, batch.template_vertex_buffer().slice(..));
            pass.set_vertex_buffer(1, batch.instance_buffer().slice(..));
            pass.set_index_buffer(
                batch.template_index_buffer().slice(..),
                wgpu::IndexFormat::Uint32,
            );
            pass.draw_indexed(0..batch.index_count, 0, 0..batch.instance_count);
            instanced_draws += 1;
        }
        // Opaque entities and block entities.
        let entity_ber = &self.entity_ber;
        if self.lit_terrain.is_none() {
            // Vanilla `EntityRenderDispatcher.render` runs `renderFlame`
            // *before* the entity's own model: the flame sheets write depth
            // first, so the body then draws over all but their silhouette
            // edges and the stack above its head.
            if let Some(mesh) = &self.entity_flame {
                pass.set_pipeline(self.subworld_lit_pipeline(false));
                pass.set_bind_group(0, &gpu.lit_frame_bg, &[]);
                // `Sheets.cutoutBlockSheet()` — the blocks atlas, never the
                // entity sheet the model below binds.
                pass.set_bind_group(2, &gpu.env_bg, &[]);
                let off = push_aux_lit_draw(draws, &target.view_proj);
                pass.set_bind_group(1, &gpu.draw_bg, &[off]);
                pass.set_vertex_buffer(0, mesh.vertices.slice(..));
                pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..mesh.index_count, 0, 0..1);
            }
            if let Some(mesh) = entity_ber {
                pass.set_pipeline(self.subworld_lit_pipeline(false));
                pass.set_bind_group(0, &gpu.lit_frame_bg, &[]);
                pass.set_bind_group(2, &self.entity_env_bg, &[]);
                let off = push_lit_draw(
                    draws,
                    &target.view_proj,
                    COMPOSITE_IDENTITY,
                    1.0,
                    1.0,
                    0,
                    0.0,
                    false,
                    PORTAL_CLIP_DISABLED,
                );
                pass.set_bind_group(1, &gpu.draw_bg, &[off]);
                pass.set_vertex_buffer(0, mesh.vertices.slice(..));
                pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..mesh.index_count, 0, 0..1);
                pass.set_bind_group(2, &gpu.env_bg, &[]);
            }
        }
        // Translucent BER (`RenderType.beaconBeam`'s glow planes, the
        // end-portal and end-gateway surfaces) draws straight after the opaque
        // entity/BER stream: same entity-atlas bind group, but the `lit_alpha`
        // pipeline — blended with `translucent_transparency` and no depth
        // write, so a beam fades over the world behind it instead of occluding
        // it. Vanilla's own order is `LevelRenderer`'s block-entity phase,
        // whose translucent render types land in the same slot.
        if let Some(mesh) = self.entity_ber_translucent.as_ref() {
            if mesh.index_count > 0 {
                pass.set_pipeline(self.subworld_lit_pipeline(true));
                pass.set_bind_group(0, &gpu.lit_frame_bg, &[]);
                pass.set_bind_group(2, &self.entity_env_bg, &[]);
                let off = push_translucent_ber_draw(draws, &target.view_proj);
                pass.set_bind_group(1, &gpu.draw_bg, &[off]);
                pass.set_vertex_buffer(0, mesh.vertices.slice(..));
                pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..mesh.index_count, 0, 0..1);
                pass.set_bind_group(2, &gpu.env_bg, &[]);
            }
        }
        // Additive, lightmap-free entity overlays (`armorEntityGlint` foil and
        // the `eyes` layers) land straight after the lit entity stream and
        // before translucent terrain — vanilla's entity phase. They are
        // independent of the shadow receiver, so the lit-terrain path above
        // does not own them.
        self.entity_overlay_pass.encode(pass);
        self.entity_fx_pass.encode(pass);
        // Vanilla `EntityRenderer.renderNameTag` runs inside the entity phase,
        // after the model and its layers.
        self.record_entity_nameplates(pass);

        if !self.title_panorama_active && !self.block_break_targets.is_empty() {
            self.crack_overlay_pass
                .encode(pass, &self.ctx.queue, target.view_proj);
        }
        (instanced_draws, baked)
    }

    /// Stage this frame's visible baked sections into the group-3 metadata
    /// table and the indirect args buffer.
    ///
    /// Runs before the world pass opens because buffer growth needs the device
    /// and `queue.write_buffer` needs `&mut self`; the recording phase then
    /// only reads the staged batch. Culling and the chunk fade are resolved
    /// here, where the frame's [`ChunkFadeTracker`] and cull set live, so the
    /// staging list is exactly the set the per-section loop used to visit.
    fn prepare_baked_section_batches(&mut self, target: &ComposedWorldTarget<'_>) {
        let mut staged = std::mem::take(&mut self.baked_section_scratch);
        staged.clear();
        for entry in self.shaped_terrain_gpu.entries() {
            if entry.quad_count == 0 || self.cull_result.contains(&entry.coord) {
                continue;
            }
            let coord = entry.coord;
            staged.push(BakedSectionDraw {
                transform: entry.transform,
                fade: target.chunk_fades.fade_alpha(coord.0, coord.2),
                alpha: entry.alpha,
                first_quad: entry.first_quad,
                quad_count: entry.quad_count,
            });
        }
        self.baked_batch_plan = self.shaped_terrain_gpu.prepare_draw_batches(
            &self.ctx.device,
            &self.ctx.queue,
            &self.composite.baked_quad_layout,
            &staged,
        );
        self.baked_matrix_fallbacks =
            self.shaped_terrain_gpu.matrix_fallback_indices().len();
        self.baked_section_scratch = staged;
    }

    /// Stage this frame's visible translucent sections into the arena's group-3
    /// metadata table and indirect args buffer.
    ///
    /// Runs before the world pass opens because buffer growth needs the device
    /// and `queue.write_buffer` needs `&mut self`; the recording phase then only
    /// reads the staged batch. The list is exactly
    /// [`Self::translucent_sort_scratch`]'s far-to-near order — vanilla draws
    /// translucent chunks back to front, and indirect submissions execute in
    /// buffer order — filtered to sections the arena actually holds and the
    /// chunk fade resolved here, where the frame's [`ChunkFadeTracker`] lives.
    fn prepare_translucent_batches(&mut self, target: &ComposedWorldTarget<'_>) {
        let mut staged = std::mem::take(&mut self.translucent_section_scratch);
        staged.clear();
        for (_, coord) in &self.translucent_sort_scratch {
            let Some(slot) = self.translucent_arena.slot(*coord).copied() else {
                continue;
            };
            if slot.index_count == 0 {
                continue;
            }
            staged.push(TranslucentSectionDraw {
                coord: *coord,
                fade: target.chunk_fades.fade_alpha(coord.0, coord.2),
                first_vertex: slot.first_vertex,
                first_index: slot.first_index,
                index_count: slot.index_count,
            });
        }
        self.translucent_batch_draws = self.translucent_arena.prepare_batches(
            &self.ctx.device,
            &self.ctx.queue,
            &self.composite.translucent_meta_layout,
            &staged,
            self.biome_tint,
            self.biome_tint_strength,
        );
        self.translucent_section_scratch = staged;
    }

    /// Stage the translucent batch for the no-camera fallback.
    ///
    /// That path has neither a [`ChunkFadeTracker`] nor a cull set — the
    /// per-section loop it used to run had no eye to sort against either — so
    /// every resident section stages with the neutral fade, in ascending coord
    /// order so the submission is deterministic rather than hash-ordered.
    fn prepare_neutral_translucent_batches(&mut self) {
        let mut staged = std::mem::take(&mut self.translucent_section_scratch);
        staged.clear();
        for coord in self.live_sections.keys() {
            let Some(slot) = self.translucent_arena.slot(*coord).copied() else {
                continue;
            };
            if slot.index_count == 0 {
                continue;
            }
            staged.push(TranslucentSectionDraw {
                coord: *coord,
                fade: 1.0,
                first_vertex: slot.first_vertex,
                first_index: slot.first_index,
                index_count: slot.index_count,
            });
        }
        staged.sort_by_key(|draw| draw.coord);
        self.translucent_batch_draws = self.translucent_arena.prepare_batches(
            &self.ctx.device,
            &self.ctx.queue,
            &self.composite.translucent_meta_layout,
            &staged,
            self.biome_tint,
            self.biome_tint_strength,
        );
        self.translucent_section_scratch = staged;
    }

    /// Resident translucent sections, as the arena sees them (telemetry/test
    /// surface).
    pub fn translucent_arena_section_count(&self) -> usize {
        self.translucent_arena.section_count()
    }

    /// Arena vertex capacity in 12-byte `CompactVoxelVertex` records.
    pub fn translucent_arena_vertex_capacity(&self) -> usize {
        self.translucent_arena.vertex_capacity()
    }

    /// Arena index capacity in `u32` units.
    pub fn translucent_arena_index_capacity(&self) -> usize {
        self.translucent_arena.index_capacity()
    }

    /// Camera re-sorts that rewrote a section's own vertex and index slices in
    /// place — the proof that a translucent order change creates no buffer.
    pub fn translucent_arena_in_place_resorts(&self) -> u64 {
        self.translucent_arena.in_place_resorts()
    }

    /// Spans the `base_vertex` guard refused (defect signal, expected zero).
    pub fn translucent_arena_base_vertex_clamps(&self) -> u64 {
        self.translucent_arena.base_vertex_clamps()
    }

    /// Section coords the last prepared translucent batch submits, in
    /// submission order — vanilla's far-to-near order, as data.
    pub fn translucent_batch_order(&self) -> &[SectionCoord] {
        self.translucent_arena.staged_order()
    }

    /// Draw-uniform records [`Self::composited_draw_reservation`] reserves for
    /// one composed pass. The translucent lane's proof that it no longer scales
    /// with the resident water/glass section count.
    pub fn composed_draw_reservation(&self, use_indirect: bool) -> usize {
        self.composited_draw_reservation(use_indirect)
    }

    /// Draw one phase of the staged baked-quad batch.
    ///
    /// One group-3 bind and one draw-uniform record cover every section in the
    /// phase: the section's origin, chunk fade and alpha arrive from the
    /// group-3 metadata table, selected by `@builtin(instance_index)`, so no
    /// section needs its own `set_bind_group(1)`, its own `draw_ubo` entry or
    /// its own CPU-side `model_matrix()`. `multi_draw_indirect` submits the
    /// phase in one call where the adapter grants it; otherwise the identical
    /// args are replayed as one tight `draw()` each.
    fn record_shaped_entries(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        target: &ComposedWorldTarget<'_>,
        draws: &mut Vec<CompositeDrawUniforms>,
        alpha: bool,
    ) -> BakedBatchCounts {
        let mut counts = BakedBatchCounts::default();
        // One shared arena spans every shaped section, so there is exactly one
        // group-3 bind for the whole phase and one pipeline switch per
        // opaque/translucent half — no per-section vertex or index buffer.
        let Some(quad_arena) = self.shaped_terrain_gpu.bind_group() else {
            return counts;
        };
        let plan = self.baked_batch_plan;
        let phase_count = if alpha {
            plan.alpha_count
        } else {
            plan.opaque_count
        };
        let args = if alpha {
            self.shaped_terrain_gpu.alpha_draw_args()
        } else {
            self.shaped_terrain_gpu.opaque_draw_args()
        };
        let fallbacks = self.shaped_terrain_gpu.matrix_fallback_indices();
        let phase_fallback = |index: u32| -> bool {
            self.baked_section_scratch
                .get(index as usize)
                .is_some_and(|section| section.is_translucent() == alpha)
        };
        let fallback_draws = fallbacks
            .iter()
            .copied()
            .filter(|&index| phase_fallback(index))
            .count();
        if phase_count == 0 && fallback_draws == 0 {
            return counts;
        }
        let pipeline = if alpha {
            &self.composite.shaped_packed_alpha_pipeline
        } else {
            // The cutout pipeline discards transparent plant and model texels.
            &self.composite.shaped_packed_pipeline
        };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &self.composite.lit_frame_bg, &[]);
        pass.set_bind_group(3, quad_arena, &[]);
        if phase_count > 0 {
            let shared = push_baked_quad_draw(draws, &target.view_proj, COMPOSITE_IDENTITY);
            pass.set_bind_group(1, &self.composite.draw_bg, &[shared]);
            let indirect = self
                .shaped_terrain_gpu
                .indirect_buffer()
                .filter(|_| self.baked_mdi_supported);
            if let Some(indirect) = indirect {
                let offset = if alpha { plan.alpha_offset } else { 0 };
                pass.multi_draw_indirect(indirect, offset, phase_count);
                counts.mdi_draws += 1;
                counts.batched_sections += u64::from(phase_count);
            } else {
                for record in args {
                    pass.draw(
                        record.first_vertex..record.first_vertex + record.vertex_count,
                        record.first_instance..record.first_instance + 1,
                    );
                }
                counts.direct_draws += u64::from(phase_count);
            }
        }
        // Sections whose placement is not a pure translation cannot fold into
        // the shared identity-model uniform: they keep their own matrix draw
        // and still read fade/alpha from their metadata slot.
        for &index in fallbacks.iter().filter(|&&index| phase_fallback(index)) {
            let Some(section) = self.baked_section_scratch.get(index as usize) else {
                continue;
            };
            let offset =
                push_baked_quad_draw(draws, &target.view_proj, section.transform.model_matrix());
            pass.set_bind_group(1, &self.composite.draw_bg, &[offset]);
            let first_vertex = section.first_quad * 6;
            pass.draw(
                first_vertex..first_vertex + section.quad_count * 6,
                index..index + 1,
            );
            counts.direct_draws += 1;
        }
        // Group 3 belongs to the shadow receiver for every pipeline that
        // shares `pack_lit_layout`, so hand it back rather than leaving the
        // quad arena bound for a later pack draw.
        if let Some(shadow) = self.active_shadow_gpu() {
            pass.set_bind_group(3, &shadow.receiver_bg, &[]);
        }
        counts
    }

    fn record_lit_entry(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view_proj: &Mat4,
        draws: &mut Vec<CompositeDrawUniforms>,
        entry: &crate::subworld_render::GpuSubWorldEntry,
        fade: f32,
        vertex_light: bool,
    ) {
        let model = entry.transform.model_matrix();
        let off = push_lit_draw(
            draws,
            view_proj,
            model,
            fade,
            entry.alpha,
            entry.world_light,
            0.0,
            vertex_light,
            entry.clip_keep,
        );
        pass.set_bind_group(1, &self.composite.draw_bg, &[off]);
        pass.set_vertex_buffer(0, entry.vertex_buffer().slice(..));
        pass.set_index_buffer(entry.index_buffer().slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..entry.index_count, 0, 0..1);
    }

    fn active_shadow_gpu(&self) -> Option<&ShadowGpu> {
        self.shadow.as_ref().filter(|_| self.shadow_active)
    }

    fn active_pack_subworld(&self) -> Option<&PackSubworldGpu> {
        // Pack modules that use the receiver layout require live cascades.
        self.pack_subworld
            .as_ref()
            .filter(|p| !p.needs_shadow || self.active_shadow_gpu().is_some())
    }

    /// Prepare the nameplate GPU pipeline, uniform, and vertex buffer before
    /// the composed-world render pass opens (`&mut self` is unavailable inside
    /// the pass).
    fn prepare_entity_nameplates(&mut self, view_proj: &Mat4) {
        if self.entity_nameplates.is_empty() {
            if let Some(gpu) = self.nameplate_gpu.as_mut() {
                gpu.vertex_count = 0;
            }
            return;
        }
        let mut gpu = match self.nameplate_gpu.take() {
            Some(gpu) => gpu,
            None => {
                let font_view = self.ui_quad.font_view.clone();
                let font_sampler = self.ui_quad.font_sampler.clone();
                create_nameplate_gpu(
                    &self.ctx.device,
                    self.target_format,
                    &font_view,
                    font_sampler,
                    self.ctx.pipeline_cache(),
                )
            }
        };
        self.ctx.queue.write_buffer(
            &gpu.uniform,
            0,
            bytemuck::bytes_of(&NameplateUniforms {
                view_proj: *view_proj,
            }),
        );
        gpu.vertices = typed_vertex_buffer(
            &self.ctx.device,
            &self.ctx.queue,
            "entity-nameplates",
            &self.entity_nameplates,
        );
        gpu.vertex_count = self.entity_nameplates.len() as u32;
        self.nameplate_gpu = Some(gpu);
    }

    /// Draw the staged nameplate triangles (vanilla's entity-phase name tags).
    fn record_entity_nameplates(&self, pass: &mut wgpu::RenderPass<'_>) {
        let Some(gpu) = self.nameplate_gpu.as_ref() else {
            return;
        };
        if gpu.vertex_count == 0 {
            return;
        }
        pass.set_pipeline(&gpu.pipeline);
        pass.set_bind_group(0, &gpu.bind_group, &[]);
        pass.set_vertex_buffer(0, gpu.vertices.slice(..));
        pass.draw(0..gpu.vertex_count, 0..1);
    }

    fn subworld_lit_pipeline(&self, alpha: bool) -> &wgpu::RenderPipeline {
        let pack = self.active_pack_subworld();
        let shadow = self.active_shadow_gpu();
        if alpha {
            pack.and_then(|p| p.lit_alpha.as_ref()).unwrap_or_else(|| {
                shadow.map_or(&self.composite.lit_alpha_pipeline, |s| &s.lit_alpha_color)
            })
        } else {
            pack.and_then(|p| p.lit.as_ref())
                .unwrap_or_else(|| shadow.map_or(&self.composite.lit_pipeline, |s| &s.lit_color))
        }
    }

    fn sort_visible_translucent_sections(&mut self, camera: [f32; 3]) {
        // Vanilla draws translucent chunks back-to-front; `live_sections`
        // is a `HashMap`, so collect the visible sections into the scratch
        // vec and sort far-to-near by squared distance to each section
        // centre (`coord * 16 + 8`), `coord` ascending on ties — the draw
        // order stays deterministic and allocates nothing per frame.
        let scratch = &mut self.translucent_sort_scratch;
        scratch.clear();
        for (coord, section) in self.live_sections.iter() {
            if self.cull_result.contains(coord) || section.terrain.translucent_index_count == 0 {
                continue;
            }
            scratch.push((translucent_section_distance2(*coord, camera), *coord));
        }
        scratch.sort_by(translucent_section_order);
    }

    fn record_translucent_terrain(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        target: &ComposedWorldTarget<'_>,
        draws: &mut Vec<CompositeDrawUniforms>,
    ) -> TranslucentBatchCounts {
        let gpu = &self.composite;
        // The standalone test scene still owns its per-section stream, so it
        // keeps the per-section lane: one section uniform, one dynamic-offset
        // draw record, one draw.
        if let Some(terrain) = self
            .scene
            .as_ref()
            .filter(|terrain| terrain.translucent_index_count > 0)
        {
            pass.set_pipeline(&gpu.terrain_alpha_pipeline);
            let off = push_lit_draw(
                draws,
                &target.view_proj,
                COMPOSITE_IDENTITY,
                1.0,
                1.0,
                0,
                0.0,
                false,
                PORTAL_CLIP_DISABLED,
            );
            pass.set_bind_group(0, &self.frame_bind_group, &[]);
            pass.set_bind_group(1, &gpu.draw_bg, &[off]);
            pass.set_vertex_buffer(0, terrain.translucent_vertices.slice(..));
            pass.set_index_buffer(
                terrain.translucent_indices.slice(..),
                wgpu::IndexFormat::Uint32,
            );
            pass.draw_indexed(0..terrain.translucent_index_count, 0, 0..1);
        }
        let counts = self.record_translucent_batches(pass, &target.view_proj, draws);

        // Dedicated water pass: decoded world-space stream through
        // `MEGU_WATER_SURFACE_WGSL` (waves, depth tint, sun/moon
        // specular via the shadow uniform written above). Encoded
        // after every opaque stream so the surface depth-tests
        // against and alpha-blends over submerged water wheels,
        // shafts, contraptions and entities.
        //
        // The gate is the *loaded geometry*, not the current tier: the vanilla
        // tier routes fluid quads through the terrain translucent draw above,
        // so a vanilla-staged world carries no water stream and the pipeline is
        // never created. A tier switch after sections were staged keeps drawing
        // whatever stream those sections were decoded into until the host
        // re-stages them — the alternative is water vanishing mid-session,
        // which the re-stage signal ([`Self::take_fluid_surface_changed`])
        // exists to prevent.
        let water_pass = self.water.is_some() && self.water_sections > 0;
        if let Some(water) = self.water.as_ref().filter(|_| water_pass) {
            let mut pipeline_set = false;
            for (coord, section) in &self.live_sections {
                if self.cull_result.contains(coord) || section.terrain.water_index_count == 0 {
                    continue;
                }
                if !pipeline_set {
                    pass.set_pipeline(&water.pipeline);
                    pass.set_bind_group(0, &water.bind_group, &[]);
                    pipeline_set = true;
                }
                pass.set_vertex_buffer(0, section.terrain.water_vertices.slice(..));
                pass.set_index_buffer(
                    section.terrain.water_indices.slice(..),
                    wgpu::IndexFormat::Uint32,
                );
                pass.draw_indexed(0..section.terrain.water_index_count, 0, 0..1);
            }
        }
        counts
    }

    /// Draw the staged translucent batch: one pipeline, one group-0 frame bind,
    /// one shared draw uniform, one group-3 metadata table, one vertex buffer
    /// and one index buffer for every visible translucent section of the frame.
    ///
    /// The staged args are in the far-to-near order
    /// [`Self::sort_visible_translucent_sections`] produced, and
    /// `multi_draw_indexed_indirect` preserves submission order, so vanilla's
    /// back-to-front blend is bit-identical to the per-section lane this
    /// replaces. Each section's own back-to-front quad order rides its index
    /// stream; its origin, chunk fade and biome tint ride its group-3 record.
    fn record_translucent_batches(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view_proj: &Mat4,
        draws: &mut Vec<CompositeDrawUniforms>,
    ) -> TranslucentBatchCounts {
        let mut counts = TranslucentBatchCounts::default();
        let Some(meta) = self.translucent_arena.bind_group() else {
            return counts;
        };
        let args = self.translucent_arena.draw_args();
        let draw_count = self.translucent_batch_draws.min(args.len() as u32);
        if draw_count == 0 {
            return counts;
        }
        let (Some(vertices), Some(indices)) = (
            self.translucent_arena.vertex_buffer(),
            self.translucent_arena.index_buffer(),
        ) else {
            return counts;
        };
        pass.set_pipeline(&self.composite.terrain_alpha_batched_pipeline);
        pass.set_bind_group(0, &self.composite.translucent_frame_bg, &[]);
        // The batch shares one draw uniform: identity `model`, the frame's
        // `view_proj`, and the neutral fade/alpha lanes every per-section value
        // now arrives from the metadata table instead.
        let shared = push_lit_draw(
            draws,
            view_proj,
            COMPOSITE_IDENTITY,
            1.0,
            1.0,
            0,
            0.0,
            false,
            PORTAL_CLIP_DISABLED,
        );
        pass.set_bind_group(1, &self.composite.draw_bg, &[shared]);
        // Bound explicitly rather than inherited: the batch must not depend on
        // which phase ran before it (the no-camera fallback never runs the
        // opaque bundle), and it is one bind for every section.
        pass.set_bind_group(2, &self.composite.env_bg, &[]);
        pass.set_bind_group(3, meta, &[]);
        pass.set_vertex_buffer(0, vertices.slice(..));
        pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
        match self
            .translucent_arena
            .indirect_buffer()
            .filter(|_| self.baked_mdi_supported)
        {
            Some(indirect) => {
                pass.multi_draw_indexed_indirect(indirect, 0, draw_count);
                counts.mdi_draws += 1;
                counts.batched_sections += u64::from(draw_count);
            }
            None => {
                for args in &args[..draw_count as usize] {
                    pass.draw_indexed(
                        args.first_index..args.first_index + args.index_count,
                        args.base_vertex,
                        args.first_instance..args.first_instance + 1,
                    );
                }
                counts.direct_draws += u64::from(draw_count);
            }
        }
        // Group 3 belongs to the shadow receiver for every pipeline that shares
        // `pack_lit_layout`, so hand it back rather than leaving the translucent
        // metadata table bound for a later pack draw.
        if let Some(shadow) = self.active_shadow_gpu() {
            pass.set_bind_group(3, &shadow.receiver_bg, &[]);
        }
        counts
    }

    fn record_alpha_subworlds(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        target: &ComposedWorldTarget<'_>,
        draws: &mut Vec<CompositeDrawUniforms>,
    ) {
        // Cloud decks always draw in the alpha stage, even at full opacity.
        let mut entries = self
            .subworld_gpu
            .entries()
            .filter(|entry| {
                entry.dim == target.subworld_dim
                    && entry.index_count > 0
                    && !(entry.alpha >= 0.999 && !is_cloud_subworld_id(entry.id))
            })
            .peekable();
        if entries.peek().is_none() {
            return;
        }
        let lit_alpha_pipeline = self.subworld_lit_pipeline(true).clone();
        pass.set_pipeline(&lit_alpha_pipeline);
        pass.set_bind_group(0, &self.composite.lit_frame_bg, &[]);
        for entry in entries {
            self.record_lit_entry(pass, &target.view_proj, draws, entry, 1.0, false);
        }
    }

    fn record_particles_and_debug_lines(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view_proj: &Mat4,
        size: (u32, u32),
        draws: &mut Vec<CompositeDrawUniforms>,
    ) {
        let gpu = &self.composite;
        let shadow = self.active_shadow_gpu();
        // GPU-instanced billboards: one indexed draw expands the
        // static unit quad per staged `ParticleInstance` — the VS
        // rebuilds each quad's corners from its center + billboard
        // axes and `lit_fs` blends `color.a` exactly like the old
        // per-draw uniform alpha did.
        if let Some(ring) = &self.particle_instances {
            if ring.count > 0 {
                if let Some(billboards) = gpu.billboard.as_ref() {
                    let shadow_billboard = shadow.and_then(|s| s.billboard_color.as_ref());
                    pass.set_pipeline(shadow_billboard.unwrap_or(&billboards.pipeline));
                    pass.set_bind_group(0, &gpu.lit_frame_bg, &[]);
                    let off = push_lit_draw(
                        draws,
                        view_proj,
                        COMPOSITE_IDENTITY,
                        1.0,
                        1.0,
                        0,
                        2.0,
                        false,
                        PORTAL_CLIP_DISABLED,
                    );
                    pass.set_bind_group(1, &gpu.draw_bg, &[off]);
                    pass.set_vertex_buffer(0, billboards.quad_vertices.slice(..));
                    pass.set_vertex_buffer(1, ring.buffer.slice(..));
                    pass.set_index_buffer(
                        billboards.quad_indices.slice(..),
                        wgpu::IndexFormat::Uint32,
                    );
                    // The shadow billboard shader builds coverage, not an
                    // albedo sample, so it keeps the particle sheet for the
                    // whole range; the lit path splits the block-debris run
                    // onto the blocks atlas.
                    let terrain = if shadow_billboard.is_some() {
                        0
                    } else {
                        self.particle_terrain_instances.min(ring.count)
                    };
                    if terrain > 0 {
                        pass.set_bind_group(2, &self.particle_terrain_env_bg, &[]);
                        pass.draw_indexed(0..6, 0, 0..terrain);
                    }
                    if ring.count > terrain {
                        pass.set_bind_group(2, &self.particle_env_bg, &[]);
                        pass.draw_indexed(0..6, 0, terrain..ring.count);
                    }
                    pass.set_bind_group(2, &gpu.env_bg, &[]);
                }
            }
        }
        let particles = &self.particles;
        if let Some(mesh) = particles {
            pass.set_pipeline(self.subworld_lit_pipeline(true));
            pass.set_bind_group(0, &gpu.lit_frame_bg, &[]);
            pass.set_vertex_buffer(0, mesh.vertices.slice(..));
            pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
            for (i, &alpha) in self.particle_alphas.iter().enumerate() {
                // `set_particle_billboards` stages the terrain-sheet quads as
                // the leading run, so the atlas switches exactly once.
                let atlas = if i < self.particle_terrain_quads {
                    &self.particle_terrain_env_bg
                } else {
                    &self.particle_env_bg
                };
                pass.set_bind_group(2, atlas, &[]);
                let off = push_lit_draw(
                    draws,
                    view_proj,
                    COMPOSITE_IDENTITY,
                    1.0,
                    alpha,
                    0,
                    2.0,
                    false,
                    PORTAL_CLIP_DISABLED,
                );
                pass.set_bind_group(1, &gpu.draw_bg, &[off]);
                pass.draw_indexed((i as u32 * 6)..((i as u32 + 1) * 6), 0, 0..1);
            }
            pass.set_bind_group(2, &gpu.env_bg, &[]);
        }

        self.record_debug_line_draws(pass, gpu, size);
    }

    fn encode_composed_post_world(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: &ComposedWorldTarget<'_>,
    ) {
        uniforms::set_live_clock_seconds(self.world_env_time_secs);
        let ComposedWorldTarget {
            view,
            size: (width, height),
            ..
        } = *target;
        let depth_view = self.depth_view.as_ref().expect("depth ensured");
        if !self.title_panorama_active {
            let aspect = width.max(1) as f32 / height.max(1) as f32;
            let mut env_frame =
                self.celestial_weather_frame(&target.camera, aspect, target.world_time_ticks);
            if self.clouds_mode == CloudMode::Off { env_frame.cloud_alpha = 0.0; }
            // The dark void plane already painted during the sky phase of
            // `encode_composed_world_pass` (`LevelRenderer.renderSky`), before
            // entities, translucent terrain, and particles.
            env_frame.horizon_height = None;
            // Precipitation draws on vanilla's per-column sheet whenever the
            // live column window is populated: one quad per column, clipped at
            // that column's `MOTION_BLOCKING` surface, gated by the biome's
            // `getPrecipitationAt` and lit by the column's own light sample.
            // The open-sky fallback remains only for a renderer that has no
            // world data yet (title/panorama frames, first frame after device
            // loss), and every such frame is counted.
            if self.precipitation_columns.is_ready() {
                let fancy = self.uses_fancy_graphics();
                self.precipitation_columns.set_fast_graphics(!fancy);
                let columns = &self.precipitation_columns;
                let params = self.light_texture.params();
                let radius = crate::world_env_pass::precipitation_column_radius(fancy);
                let fancy_clouds = self.clouds_mode == CloudMode::Fancy;
                self.celestial_weather_pass.encode_with_columns_mode(
                    encoder,
                    view,
                    depth_view,
                    &env_frame,
                    radius,
                    fancy_clouds,
                    |x, z| columns.column(x, z, &params),
                );
            } else {
                self.precipitation_open_sky_frames += 1;
                self.celestial_weather_pass
                    .encode(encoder, view, depth_view, &env_frame);
            }
            // When the HDR/volumetric post chain is active, defer the
            // first-person viewmodel until after volumetric shafts + HDR
            // tonemap in `encode_window_post_chain` so world-depth godrays
            // cannot bleed over the hand/held item.
            if !self.post_frame.hdr {
                self.encode_viewmodels(
                    encoder,
                    view,
                    target.format,
                    width,
                    height,
                    aspect,
                    target.record_live_maps,
                );
            }
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn encode_viewmodels(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        target_format: wgpu::TextureFormat,
        width: u32,
        height: u32,
        aspect: f32,
        record_live_maps: bool,
    ) {
        // First-person live maps (held maps) drain in viewmodel space —
        // drained here, before any `self` field borrow below. Portal
        // destination passes pass `false` so the main view keeps them.
        let map_stages = if record_live_maps {
            self.take_map_stages(true)
        } else {
            Vec::new()
        };
        // Both hands are drawn from one selection, so the frame's depth load
        // and the per-hand predicate cannot disagree.
        let main_hand = draws_hand(&self.first_person_viewmodel, HandSide::Main);
        let off_hand = draws_hand(&self.offhand_viewmodel, HandSide::Off);
        if !main_hand && !off_hand && map_stages.is_empty() {
            return;
        }
        self.ensure_viewmodel_depth(width, height);
        let depth = self
            .viewmodel_depth_view
            .as_ref()
            .expect("viewmodel depth ensured");
        let main_drawn = main_hand
            && self.viewmodel_pass.encode_hand(
                &self.ctx.queue,
                encoder,
                view,
                depth,
                &self.first_person_viewmodel,
                aspect,
                self.viewmodel_light_rgb,
                self.viewmodel_uv_rect,
                self.viewmodel_enchanted,
                self.viewmodel_time_secs,
                false,
                wgpu::LoadOp::Clear(1.0),
            );
        if off_hand {
            // Each hand needs its own buffers: both queue writes take effect
            // before the same submission executes either draw.
            let pass = self
                .offhand_viewmodel_pass
                .get_or_insert_with(|| self.viewmodel_pass.new_offhand(&self.ctx.device));
            let depth_load = if main_drawn {
                wgpu::LoadOp::Load
            } else {
                wgpu::LoadOp::Clear(1.0)
            };
            pass.encode_hand(
                &self.ctx.queue,
                encoder,
                view,
                depth,
                &self.offhand_viewmodel,
                aspect,
                self.viewmodel_light_rgb,
                self.offhand_viewmodel_uv_rect,
                self.offhand_viewmodel_enchanted,
                self.viewmodel_time_secs,
                true,
                depth_load,
            );
        }
        if !map_stages.is_empty() {
            // Held-map paper draws in the same viewmodel depth space but
            // under the viewmodel projection — batch models are
            // hand-space, so `proj` is `viewmodel_map_projection`, never
            // the world `view_proj`. Pipeline/vertex prep runs before the
            // pass opens, like the composed world pass.
            if self.map_stage_gpu.is_none() {
                self.map_stage_gpu = Some(MapStageGpu::new(
                    &self.ctx.device,
                    self.ctx.pipeline_cache(),
                ));
            }
            if let Some(gpu) = self.map_stage_gpu.as_mut() {
                gpu.prepare_stages(&self.ctx.device, target_format, &map_stages);
            }
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("viewmodel-map-stage"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if let Some(gpu) = self.map_stage_gpu.as_ref() {
                gpu.record_stages(
                    &self.ctx.device,
                    &self.ctx.queue,
                    &mut pass,
                    &map_stages,
                    &viewmodel_map_projection(aspect),
                    target_format,
                );
            }
        }
    }
    /// Render a full composed frame offscreen and read the pixels back:
    /// terrain with smooth chunk fade + atmosphere clear/fog, 6-DOF
    /// sub-worlds, instanced mechanical parts, VFX1 colored lights, and the
    /// UI overlay at native resolution. `render_scale < 100%` renders the
    /// world into a smaller target and upscales before the UI pass.
    pub fn render_offscreen_composed_frame(
        &mut self,
        width: u32,
        height: u32,
        camera: &Camera,
        frame: &mut ComposedFrame<'_>,
    ) -> Result<Vec<u8>, RendererError> {
        let width = width.max(1);
        let height = height.max(1);
        // Offscreen frames never run the window post chain — clear any
        // plan the last window frame left so the depth graph registers
        // only consumers this path actually has.
        self.post_frame = PostFramePlan::default();
        let caster_digest = subworld_caster_digest(frame.subworlds);
        if subworld_casters_dirty(frame.subworlds) || caster_digest != self.last_shadow_casters {
            self.shadow_cache.invalidate();
            self.subworld_gpu_epoch += 1;
        }
        self.subworld_gpu
            .sync(&self.ctx.device, &self.ctx.queue, frame.subworlds);
        self.shaped_terrain_gpu.sync(
            &self.ctx.device,
            &self.ctx.queue,
            &self.composite.baked_quad_layout,
            &mut self.shaped_terrain_bank,
        );
        self.last_shadow_casters = caster_digest;
        if let Some(rgba) = frame.ui_rgba {
            self.update_ui_framebuffer(width, height, rgba)?;
        }
        let (world_w, world_h) = self.render_scale.scaled_dimensions(width, height);
        let scaled = (world_w, world_h) != (width, height);
        // The offscreen capture path repeats the window sequence, so the
        // paper doll's own depth follows the captured surface exactly like the
        // live one.
        self.ensure_inventory_paper_doll_targets(width, height);
        if scaled {
            self.ensure_scaled_target(world_w, world_h);
        }
        let aspect = world_w as f32 / world_h as f32;
        uniforms::set_live_clock_seconds(self.world_env_time_secs);
        // Stage the look vector for `resolve_frame_sky`'s `&self` read —
        // this path bypasses `set_camera`, so it sets it directly.
        self.frame_camera_forward = camera.forward_vector();
        // Resolve the frame sky first: the fog end caps the shadow-cascade
        // split range (`prepare_shadow`), and both consumers read the same
        // `SkyFogOutput` so they can never disagree.
        let atmosphere = self.resolve_frame_sky(
            frame.world_time_ticks as i64,
            camera.live_render_distance_blocks(),
            camera.position[1],
        );
        self.frame_sky = Some(atmosphere);
        let sky = frame_sky_output(&atmosphere, frame.world_time_ticks as i64);
        self.prepare_shadow(camera, aspect, frame.world_time_ticks, sky.fog_end);
        let decision = self.shadow_decision(camera, frame.world_revision, frame.world_time_ticks);
        self.write_frame_uniforms(
            camera,
            aspect,
            sky.fog_rgb,
            sky.fog_start,
            sky.fog_end,
            frame.world_time_ticks,
        );
        self.write_env_uniforms(frame);
        // Worst case on the path this frame will take: `DIRECTION_BUCKETS`
        // opaque buckets per non-arena-resident section, one translucent draw
        // per live section, pending uploads admitted by this frame's drain,
        // plus the scene/sub-world/batch records.
        let draw_count = self.composited_draw_reservation(
            self.gpu_indirect_enabled && self.indirect_execution_supported,
        );
        self.ensure_draw_capacity(draw_count.max(8));
        // The world pass renders into the scaled target (or straight into
        // the readback texture at native scale).
        let native_view = self.prepare_offscreen_target(width, height, self.target_format);
        let view_proj = camera.view_projection(world_w as f32 / world_h as f32);
        // Same clear as the window path — the fog colour, decoded once.
        let clear_rgb = srgb_rgb_to_linear(sky.fog_rgb);
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("composed-frame"),
            });
        let title_panorama =
            self.encode_title_panorama_if_active(&mut encoder, &native_view, width, height);
        if !title_panorama {
            self.dispatch_shadow_work(&mut encoder, camera, aspect, decision);
            if scaled {
                let target_view = self
                    .scaled_target
                    .as_ref()
                    .map(|t| t.view.clone())
                    .expect("ensured above");
                self.encode_composed_world(
                    &mut encoder,
                    &ComposedWorldTarget {
                        view: &target_view,
                        format: self.target_format,
                        size: (world_w, world_h),
                        view_proj,
                        camera: *camera,
                        clear_rgb,
                        chunk_fades: frame.chunk_fades,
                        camera_position: camera.position,
                        focal_y_px: camera_focal_y_px(camera, world_h),
                        world_time_ticks: frame.world_time_ticks,
                        record_live_maps: true,
                        subworld_dim: self.subworld_gpu.view_dim(),
                    },
                );
                // Upscale the reduced-res world to native before the UI pass.
                self.encode_sharpen_upscale(&mut encoder, &native_view, (world_w, world_h));
            } else {
                self.encode_composed_world(
                    &mut encoder,
                    &ComposedWorldTarget {
                        view: &native_view,
                        format: self.target_format,
                        size: (width, height),
                        view_proj,
                        camera: *camera,
                        clear_rgb,
                        chunk_fades: frame.chunk_fades,
                        camera_position: camera.position,
                        focal_y_px: camera_focal_y_px(camera, height),
                        world_time_ticks: frame.world_time_ticks,
                        record_live_maps: true,
                        subworld_dim: self.subworld_gpu.view_dim(),
                    },
                );
            }
        }
        self.encode_gameplay_screen_overlay(&mut encoder, &native_view, width, height);
        self.record_ui_overlay(&mut encoder, &native_view, width, height);
        self.encode_inventory_paper_doll(&mut encoder, &native_view, width, height);
        self.read_offscreen_target(encoder)
    }
}
fn uniform_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}
/// Generic `bytemuck::Pod` vertex upload — used by the decoded
/// `WaterVertex`/`LitTerrainVertex`/`StainedCasterVertex` streams
/// (`PackedVertex` uploads go through the compact staging path — it has
/// no `Pod` impl and serializes to three u32 words explicitly).
fn typed_vertex_buffer<T: bytemuck::Pod>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    verts: &[T],
) -> wgpu::Buffer {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: std::mem::size_of_val(verts).max(16) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if !verts.is_empty() {
        queue.write_buffer(&buffer, 0, bytemuck::cast_slice(verts));
    }
    buffer
}
fn index_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    indices: &[u32],
) -> wgpu::Buffer {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: std::mem::size_of_val(indices).max(4) as u64,
        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if !indices.is_empty() {
        queue.write_buffer(&buffer, 0, bytemuck::cast_slice(indices));
    }
    buffer
}
