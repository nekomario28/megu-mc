// SPDX-License-Identifier: LGPL-3.0-or-later
//! Real `wgpu` renderer: packed-vertex terrain pipelines, the `client-ui`
//! RGBA overlay blit, a depth-buffered camera, and a device-validated Megu
//! native WGSL shaderpack hook that never crashes — any rejection falls back
//! to the built-in pipeline with a human-readable notice.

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
use megu_client::world::WorldState;
use megu_client_mesh::color::SrgbRgb8;
use megu_client_mesh::wgsl_common::{SRGB_DECODE_WGSL, SRGB_ENCODE_WGSL};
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
use megu_client_mesh::compact_vertex::{
    CompactVoxelVertex, COMPACT_VERTEX_MAX_EDGE, COMPACT_VERTEX_MAX_STATE_ID,
    COMPACT_VERTEX_MAX_TINT, COMPACT_VERTEX_MAX_Y_FIXED, COMPACT_VERTEX_WGSL_UNPACK,
};
use megu_client_mesh::ffi::PackedVertex;
use megu_client_mesh::vanilla_plus_3d::{ExtrudedMesh, ExtrudedQuad};
use megu_client_mesh::vfx_engine::DynamicColoredLight;
use megu_client_mesh::{
    ao_brightness, box_in_frustum, face_dir_direction, BakedTerrainFace, ChunkUploadBudget,
    Direction, DirectionBuckets, HiZPyramid, Layer, Quad, RenderRegions, SectionCoord,
    SectionGraph, DIRECTION_BUCKETS, DIRECTION_BUCKET_UNASSIGNED, EDGE, REGION_X, REGION_Y,
    REGION_Z,
};
use megu_client_mesh::{
    is_megu_wgsl_pack, BackendResolution, GpuCapabilities, GpuShaderCaps, MeguWgslPack, PassKind,
    PipelineStage, RenderBackendPreference, ShaderPackSource,
};
use megu_core::coords::{DimIndex, SectionKey};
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
use megu_kernel::entity_interp::SkyFogOutput;
use megu_kernel::Aabb;
use megu_proto::seamless_portal::{
    oblique_clip_projection, portal_virtual_camera, PortalVirtualCamera, SeamlessGateSpec,
};
use megu_ui::draw::{font_atlas, UiMesh, UiRect};
use megu_ui::state::{HudMap, HudMapIcon};

use crate::vanilla_atlas_extras::VanillaAtlasExtras;
use winit::event_loop::OwnedDisplayHandle;

use crate::atmosphere::{AtmosphereParams, BiomeAtmosphereBlender, ChunkFadeTracker};
use crate::crack_overlay_pass::{BlockBreakCrackPass, CrackTarget};
use crate::gpu_hiz::{CullStats, CullUniforms, GpuHizCuller, IndirectArgs, SectionGpuRecord};
use crate::live_session::hw_adaptive_engine::{
    detect_universal_hardware_profile, select_compute_strategy, ComputeStrategy,
    GpuComputeParadigm, MemoryFootprintClass, MemoryTransferStrategy,
};
use crate::live_session::{is_cloud_subworld_id, ExternalSectionsDelta, LiveSession};
use crate::mat4_mul;
use crate::mesh_pool::{
    build_hiz_stream, compute_opaque_bucket_ranges, HiZSplatSection, MeshJob, MeshJobPool,
    MeshResult,
};
use crate::panorama_pass::TitlePanoramaPass;
use crate::subworld_render::{
    lit_wgsl, pack_particle_billboard, CompositeDrawUniforms, CompositeEnvUniforms,
    DebugLineVertex, ParticleBillboardPack, ParticleInstance, SubWorldGpuCache, SubWorldRenderBank,
    SubWorldRenderEntry, SubWorldTransform, TerrainVertex, VfxLightsGpu, COMPOSITE_TERRAIN_WGSL,
    DEBUG_LINE_VERTEX_LAYOUT, DEBUG_LINE_WGSL, DRAW_UNIFORM_STRIDE, LIT_VERTEX_LAYOUT,
    PARTICLE_BILLBOARD_CORNERS, PARTICLE_BILLBOARD_INDICES, PARTICLE_INSTANCE_LAYOUT,
    PARTICLE_QUAD_LAYOUT, PART_INSTANCE_LAYOUT,
};
use crate::vanilla_world_assets::{
    DecodedRgbaTexture, VanillaEnvTexture, VanillaMiscOverlay, VanillaWorldAssets,
};
use crate::gpu_texture::{
    block_atlas_sampler, create_linear_data_texture, create_srgb_color_texture,
    linear_color_sampler, pixel_art_sampler, shadow_compare_sampler, vanilla_lightmap_sampler,
    write_rgba8_subresource,
};
use crate::vanilla_jar::VanillaParticleTextureAtlas;
use crate::viewmodel_pass::{draws_hand, FirstPersonViewmodelPass, HandSide};
use crate::world_env_pass::{
    CelestialWeatherFrame, TexturedCelestialWeatherPass, TexturedGameplayOverlayPass,
};
use crate::{
    build_index_buffer, gpu_capabilities_for, gpu_shader_caps_for, mat4_mul_vec4,
    negotiate_pipeline, pack_quads_to_vertices, wgpu_backends_for, Camera, DemoScene, Mat4,
};

// ---------------------------------------------------------------------------
// Error surface (everything is a String inside; the type exists for callers)
// ---------------------------------------------------------------------------

/// Every way renderer/device setup can fail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RendererError {
    /// `wgpu` found no adapter matching the backend preference.
    NoAdapter(String),
    /// The adapter refused a logical device.
    Device(String),
    /// Packed-quad upload failed the client-port ABI contract.
    PackFailed(String),
    /// The surface could not be created or configured.
    Surface(String),
    /// GPU readback failed.
    Readback(String),
}

impl std::fmt::Display for RendererError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoAdapter(msg) => write!(f, "no usable GPU adapter: {msg}"),
            Self::Device(msg) => write!(f, "device request failed: {msg}"),
            Self::PackFailed(msg) => write!(f, "quad packing failed: {msg}"),
            Self::Surface(msg) => write!(f, "surface error: {msg}"),
            Self::Readback(msg) => write!(f, "GPU readback failed: {msg}"),
        }
    }
}

impl std::error::Error for RendererError {}

/// Map a `COPY_DST` readback buffer and un-pad rows into a tight RGBA vec.
pub(crate) fn map_rgba_readback(
    device: &wgpu::Device,
    buffer: &wgpu::Buffer,
    width: u32,
    padded_bpr: u32,
    height: u32,
) -> Result<Vec<u8>, RendererError> {
    let slice = buffer.slice(..u64::from(padded_bpr) * u64::from(height));
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| RendererError::Readback(e.to_string()))?;
    rx.recv()
        .map_err(|_| RendererError::Readback("map_async channel closed".to_string()))?
        .map_err(|e| RendererError::Readback(format!("map_async: {e}")))?;
    let mapped = slice
        .get_mapped_range()
        .map_err(|e| RendererError::Readback(format!("get_mapped_range: {e}")))?;
    let row_bytes = (width * 4) as usize;
    let mut rgba = Vec::with_capacity(row_bytes * height as usize);
    for y in 0..height as usize {
        let start = y * padded_bpr as usize;
        rgba.extend_from_slice(&mapped[start..start + row_bytes]);
    }
    drop(mapped);
    buffer.unmap();
    Ok(rgba)
}

// ---------------------------------------------------------------------------
// Headless probe (also the `--headless-probe` printer's data source)
// ---------------------------------------------------------------------------

/// Everything the probe reports about one enumerated adapter.
#[derive(Clone, Debug)]
pub struct AdapterReport {
    pub name: String,
    pub backend: wgpu::Backend,
    pub device_type: wgpu::DeviceType,
    pub vendor_id: u32,
    pub device_id: u32,
    pub driver: String,
    pub driver_info: String,
    pub caps: GpuCapabilities,
    pub resolution: BackendResolution,
    pub shader_caps: GpuShaderCaps,
    pub limits: wgpu::Limits,
    /// The adapter advertises `wgpu::Features::SHADER_F16` — WGSL
    /// `enable f16;` half-precision shaders are grantable on this device.
    pub shader_f16: bool,
    /// The adapter advertises `wgpu::Features::SUBGROUP` — fragment/
    /// compute subgroup ops are grantable on this device.
    pub subgroup_ops: bool,
}

/// Enumerate real adapters for `pref` (no display required). Returns an empty
/// vec on truly headless machines rather than failing — `--headless-probe`
/// treats that as a clean "no GPU" report.
pub fn probe_adapters(pref: RenderBackendPreference) -> Vec<AdapterReport> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu_backends_for(pref),
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapters = pollster::block_on(instance.enumerate_adapters(wgpu_backends_for(pref)));
    adapters
        .iter()
        .map(|adapter| adapter_report(adapter, pref))
        .collect()
}

/// Build the full capability/pipeline report for one adapter.
pub fn adapter_report(adapter: &wgpu::Adapter, pref: RenderBackendPreference) -> AdapterReport {
    let info = adapter.get_info();
    let features = adapter.features();
    let limits = adapter.limits();
    let caps = gpu_capabilities_for(features, &limits, info.vendor);
    AdapterReport {
        shader_caps: gpu_shader_caps_for(info.backend, features, &limits),
        resolution: negotiate_pipeline(pref, &caps),
        caps,
        limits,
        name: info.name.clone(),
        backend: info.backend,
        device_type: info.device_type,
        vendor_id: info.vendor,
        device_id: info.device,
        driver: info.driver.clone(),
        driver_info: info.driver_info.clone(),
        shader_f16: features.contains(wgpu::Features::SHADER_F16),
        subgroup_ops: features.contains(wgpu::Features::SUBGROUP),
    }
}

/// The multi-line `--headless-probe` rendering of one report.
pub fn format_adapter_report(report: &AdapterReport, index: usize) -> String {
    let mut out = format!(
        "adapter {index}: {:?} {:?} \"{}\" (vendor {:#06x} device {:#06x})\n\
         \x20   driver: {} {}\n\
         \x20   mesh shader: {} (max out vtx {}, prim {})\n\
         \x20   compute: {} | indirect-count: {} | f16: {} | subgroup: {}\n\
         \x20   limits: max_tex {}px, bind_groups {}, storage_buf {}B, \
         color_attachments {}, compute_wg/dim {}\n\
         \x20   -> pipeline: {}",
        report.backend,
        report.device_type,
        report.name,
        report.vendor_id,
        report.device_id,
        report.driver,
        report.driver_info,
        report.caps.supports_ext_mesh_shader,
        report.caps.max_mesh_output_vertices,
        report.caps.max_mesh_output_primitives,
        report.caps.supports_compute_shaders,
        report.caps.supports_multi_draw_indirect_count,
        report.shader_f16,
        report.subgroup_ops,
        report.limits.max_texture_dimension_2d,
        report.limits.max_bind_groups,
        report.limits.max_storage_buffer_binding_size,
        report.limits.max_color_attachments,
        report.limits.max_compute_workgroups_per_dimension,
        report.resolution.backend.as_str(),
    );
    if let Some(reason) = &report.resolution.fallback_reason {
        out.push_str(&format!("\n\x20   fallback: {reason}"));
    }
    out
}

// ---------------------------------------------------------------------------
// Device context (adapter + device + negotiated pipeline)
// ---------------------------------------------------------------------------

/// A live `wgpu` adapter+device pair plus the negotiated client-port
/// pipeline verdicts. Shared by the offscreen and surface render paths.
pub struct GpuDevice {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub report: AdapterReport,
}

/// Request a real adapter + logical device for `pref`. `display` is the
/// winit `OwnedDisplayHandle` in windowed mode (`None` headless), and
/// `compatible_surface` lets the adapter pick a device that can present to
/// an already-created surface.
pub fn request_gpu_device(
    pref: RenderBackendPreference,
    display: Option<OwnedDisplayHandle>,
    compatible_surface: Option<&wgpu::Surface<'_>>,
) -> Result<GpuDevice, RendererError> {
    let instance_desc = match display {
        Some(display) => wgpu::InstanceDescriptor::new_with_display_handle(Box::new(display)),
        None => wgpu::InstanceDescriptor::new_without_display_handle(),
    };
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu_backends_for(pref),
        ..instance_desc
    });
    let options = wgpu::RequestAdapterOptions {
        power_preference: match pref {
            RenderBackendPreference::ClassicLowSpec => wgpu::PowerPreference::LowPower,
            _ => wgpu::PowerPreference::HighPerformance,
        },
        force_fallback_adapter: false,
        compatible_surface,
        apply_limit_buckets: true,
    };
    // Legacy hosts (Core 2 Duo-era iGPUs, Windows boxes with no DX12 or
    // Vulkan driver) can fail hardware enumeration outright: retry once
    // with the fallback adapter enabled — Microsoft WARP on Windows, the
    // platform's software rasterizer elsewhere — so the client still
    // boots and renders, just slowly.
    let adapter = match pollster::block_on(instance.request_adapter(&options)) {
        Ok(adapter) => adapter,
        Err(hardware_err) => {
            let fallback_options = wgpu::RequestAdapterOptions {
                force_fallback_adapter: true,
                ..options
            };
            match pollster::block_on(instance.request_adapter(&fallback_options)) {
                Ok(adapter) => adapter,
                Err(fallback_err) => {
                    return Err(RendererError::NoAdapter(no_adapter_message(
                        wgpu_backends_for(pref),
                        &hardware_err,
                        &fallback_err,
                    )));
                }
            }
        }
    };
    let report = adapter_report(&adapter, pref);
    if adapter_is_software_fallback(report.device_type) {
        eprintln!(
            "{}: running on a software fallback adapter ({}); \
             expect reduced frame rates",
            crate::CLIENT_GPU_NAME,
            report.name
        );
    }
    // Opportunistic feature request: `SHADER_F16` unlocks the
    // `enable f16;` half-precision fragment variants, `SUBGROUP` the
    // subgroup-op shaders — requested only when the adapter advertises
    // them, so adapters without either see an unchanged feature set and
    // device creation can never fail on these bits.
    let required_features = optional_device_features(adapter.features());
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("megu-client-gpu"),
        required_features,
        // The adapter's own limits, clamped to sane engine ceilings:
        // guaranteed grantable, and low-spec adapters keep their clamped
        // ceilings instead of the inflated `Limits::default()` a
        // discrete-GPU bucket would request.
        required_limits: negotiated_device_limits(&adapter),
        ..wgpu::DeviceDescriptor::default()
    }))
    .map_err(|e| RendererError::Device(e.to_string()))?;
    Ok(GpuDevice {
        instance,
        adapter,
        device,
        queue,
        report,
    })
}

/// Error text when neither the hardware pass nor the software-fallback
/// retry produced an adapter — kept as a named function so the fallback
/// policy's failure surface is unit-testable without a GPU.
fn no_adapter_message(
    backends: wgpu::Backends,
    hardware_err: &dyn std::fmt::Display,
    fallback_err: &dyn std::fmt::Display,
) -> String {
    format!(
        "request_adapter for backends {backends:?} found no hardware adapter \
         ({hardware_err}) and the software fallback retry also failed \
         ({fallback_err}); install a Vulkan/DX12/Metal-capable GPU driver \
         or update the OS to enable its software rasterizer"
    )
}

// ---------------------------------------------------------------------------
// GPU-dependent test contract (`MEGU_REQUIRE_GPU`)
// ---------------------------------------------------------------------------

/// Parse the strict-mode switch. `None` (unset) and `""`/`"0"` mean "a host
/// without an adapter may skip"; `"1"` means "a GPU-dependent test that did
/// not run is a failure here". Any other spelling is a configuration error, not
/// a truthy string: `MEGU_REQUIRE_GPU=yes` silently reading as "off" is the
/// same false green as a skip.
fn parse_require_gpu(value: Option<&str>) -> bool {
    match value {
        None | Some("") | Some("0") => false,
        Some("1") => true,
        Some(other) => panic!("MEGU_REQUIRE_GPU must be 0 or 1, got {other:?}"),
    }
}

/// `true` when `MEGU_REQUIRE_GPU=1` asked this run for real GPU evidence.
///
/// A GPU-dependent visual test that returns early after printing SKIP reports
/// `test result: ok` while rendering nothing, so a lane that wanted pixels
/// cannot tell a rendered frame from an absent adapter. With this switch set
/// the skip becomes a panic and the lane goes red instead.
pub fn gpu_required() -> bool {
    match std::env::var("MEGU_REQUIRE_GPU") {
        Ok(value) => parse_require_gpu(Some(value.as_str())),
        Err(std::env::VarError::NotPresent) => parse_require_gpu(None),
        Err(std::env::VarError::NotUnicode(_)) => {
            panic!("MEGU_REQUIRE_GPU is not valid UTF-8")
        }
    }
}

/// The one owner of "this GPU-dependent test cannot run here".
///
/// Prints the skip a normal host is allowed to print, and panics under
/// `MEGU_REQUIRE_GPU=1`. `client-gpu`'s test code must reach this instead of
/// printing its own message: `tools/gpu_skip_audit.py` fails the build on a raw
/// skip message anywhere in the crate's test tree (or on a test file that gates
/// on a device without ever calling the owner), because a message-only skip can
/// pass without an adapter and then cannot be turned into the failure strict
/// mode promises.
pub fn skip_without_gpu(detail: impl std::fmt::Display) {
    if gpu_required() {
        panic!(
            "MEGU_REQUIRE_GPU=1: this GPU-dependent test did not run ({detail}); \
             the visual path it guards is unproven on this host"
        );
    }
    eprintln!("SKIP {detail}");
}

/// Request the device a GPU-dependent visual test needs, deciding once whether
/// an unavailable adapter is a skip (ordinary host) or a failure (strict mode).
///
/// A device request that fails for any reason other than "no adapter" panics:
/// that is a defect in the request path, not a host without a GPU, and turning
/// it into a skip would be the silent fallback this seam exists to remove.
pub fn gpu_device_for_test(pref: RenderBackendPreference) -> Option<GpuDevice> {
    match request_gpu_device(pref, None, None) {
        Ok(ctx) => Some(ctx),
        Err(RendererError::NoAdapter(detail)) => {
            skip_without_gpu(detail);
            None
        }
        Err(error) => panic!("unexpected device error in a GPU test: {error}"),
    }
}

#[cfg(test)]
mod gpu_require_tests {
    use super::parse_require_gpu;

    /// Only the two documented spellings are a switch: `"yes"` is a
    /// configuration error rather than a truthy read that could silently
    /// disable the strictness the operator asked for.
    #[test]
    fn strict_mode_reads_only_zero_and_one() {
        assert!(!parse_require_gpu(None));
        assert!(!parse_require_gpu(Some("")));
        assert!(!parse_require_gpu(Some("0")));
        assert!(parse_require_gpu(Some("1")));
    }

    #[test]
    #[should_panic(expected = "MEGU_REQUIRE_GPU must be 0 or 1")]
    fn an_undocumented_spelling_is_a_configuration_error() {
        parse_require_gpu(Some("yes"));
    }
}

/// `true` when `device_type` is a CPU rasterizer (Microsoft WARP via
/// `force_fallback_adapter`, or a lavapipe/llvmpipe device the platform
/// offered anyway) — the session warns once at adapter negotiation.
fn adapter_is_software_fallback(device_type: wgpu::DeviceType) -> bool {
    device_type == wgpu::DeviceType::Cpu

}

/// Clamp a `wgpu::Limits` request to the ceilings the renderer actually
/// uses. Every clamp only *lowers* the request below what the adapter
/// advertised — `request_device` can never over-ask — while pathological
/// driver reports (u32::MAX binding sizes on old Vulkan 1.1 / DX12 /
/// Metal iGPUs) come down to values the engine can actually exploit.
/// High-end GPUs keep their full ceilings wherever they matter.
pub fn clamp_requested_limits(limits: wgpu::Limits) -> wgpu::Limits {
    let mut l = limits;
    l.max_texture_dimension_1d = l.max_texture_dimension_1d.min(16384);
    l.max_texture_dimension_2d = l.max_texture_dimension_2d.min(16384);
    l.max_texture_dimension_3d = l.max_texture_dimension_3d.min(4096);
    l.max_texture_array_layers = l.max_texture_array_layers.min(2048);
    l.max_bind_groups = l.max_bind_groups.min(8);
    l.max_bind_groups_plus_vertex_buffers = l.max_bind_groups_plus_vertex_buffers.min(32);
    l.max_bindings_per_bind_group = l.max_bindings_per_bind_group.min(1000);
    l.max_dynamic_uniform_buffers_per_pipeline_layout =
        l.max_dynamic_uniform_buffers_per_pipeline_layout.min(16);
    l.max_dynamic_storage_buffers_per_pipeline_layout =
        l.max_dynamic_storage_buffers_per_pipeline_layout.min(8);
    l.max_sampled_textures_per_shader_stage = l.max_sampled_textures_per_shader_stage.min(64);
    l.max_samplers_per_shader_stage = l.max_samplers_per_shader_stage.min(32);
    l.max_storage_buffers_per_shader_stage = l.max_storage_buffers_per_shader_stage.min(32);
    l.max_storage_textures_per_shader_stage = l.max_storage_textures_per_shader_stage.min(16);
    l.max_uniform_buffers_per_shader_stage = l.max_uniform_buffers_per_shader_stage.min(24);
    l.max_binding_array_elements_per_shader_stage =
        l.max_binding_array_elements_per_shader_stage.min(1_000_000);
    l.max_binding_array_acceleration_structure_elements_per_shader_stage = l
        .max_binding_array_acceleration_structure_elements_per_shader_stage
        .min(1_000_000);
    l.max_binding_array_sampler_elements_per_shader_stage = l
        .max_binding_array_sampler_elements_per_shader_stage
        .min(1_000_000);
    l.max_uniform_buffer_binding_size = l.max_uniform_buffer_binding_size.min(1 << 30);
    l.max_storage_buffer_binding_size = l.max_storage_buffer_binding_size.min(1 << 31);
    l.max_vertex_buffers = l.max_vertex_buffers.min(16);
    l.max_buffer_size = l.max_buffer_size.min(4 << 30);
    l.max_vertex_attributes = l.max_vertex_attributes.min(32);
    l.max_vertex_buffer_array_stride = l.max_vertex_buffer_array_stride.min(4096);
    l.max_inter_stage_shader_variables = l.max_inter_stage_shader_variables.min(32);
    l.max_color_attachments = l.max_color_attachments.min(8);
    l.max_color_attachment_bytes_per_sample = l.max_color_attachment_bytes_per_sample.min(64);
    l.max_compute_workgroup_storage_size = l.max_compute_workgroup_storage_size.min(32768);
    l.max_compute_invocations_per_workgroup = l.max_compute_invocations_per_workgroup.min(1024);
    l.max_compute_workgroup_size_x = l.max_compute_workgroup_size_x.min(1024);
    l.max_compute_workgroup_size_y = l.max_compute_workgroup_size_y.min(1024);
    l.max_compute_workgroup_size_z = l.max_compute_workgroup_size_z.min(64);
    l.max_compute_workgroups_per_dimension = l.max_compute_workgroups_per_dimension.min(65535);
    l
}

/// The device limits to request for `adapter`: the adapter's own report
/// (always grantable, so no Vulkan 1.1 / DX12 / Metal iGPU can fail
/// device creation), clamped to sane engine ceilings.
pub fn negotiated_device_limits(adapter: &wgpu::Adapter) -> wgpu::Limits {
    clamp_requested_limits(adapter.limits())
}

/// Optional device features the renderer opportunistically requests:
/// `SHADER_F16` (the `enable f16;` fragment variants selected by
/// [`terrain_wgsl`]/[`sky_wgsl`]) and `SUBGROUP` (subgroup-op shaders).
/// The result is `supported` intersected with that set — a bit the
/// adapter does not advertise is never requested, so `request_device`
/// stays infallible on adapters lacking either feature.
pub fn optional_device_features(supported: wgpu::Features) -> wgpu::Features {
    supported & (wgpu::Features::SHADER_F16 | wgpu::Features::SUBGROUP)
}

/// Depth-store policy for the final world pass. Tile-based deferred
/// renderers keep the depth attachment in on-chip tile memory: when no
/// later pass or readback consumes it, `Discard` skips the depth
/// writeback entirely. Everywhere else (and whenever a consumer exists)
/// the attachment is stored as before.
pub fn select_depth_store_op(
    paradigm: GpuComputeParadigm,
    needs_depth_readback: bool,
) -> wgpu::StoreOp {
    if needs_depth_readback {
        return wgpu::StoreOp::Store;
    }
    match paradigm {
        GpuComputeParadigm::TileBasedTbdr => wgpu::StoreOp::Discard,
        _ => wgpu::StoreOp::Store,
    }
}

/// Composed-world depth-store policy with explicit first-frame consumers.
/// `graph_depth_consumed` is the compiled render-graph answer once a frame
/// has run; before that, an active Hi-Z build or world-environment pass is
/// itself proof that depth must be stored. This keeps TBDR from discarding
/// the depth tile on the first frame before `world_env_pass` samples it.
pub fn select_composed_depth_store_op(
    paradigm: GpuComputeParadigm,
    graph_depth_consumed: Option<bool>,
    gpu_hiz_active: bool,
    world_env_active: bool,
) -> wgpu::StoreOp {
    let consumed = graph_depth_consumed.unwrap_or(gpu_hiz_active || world_env_active);
    select_depth_store_op(paradigm, consumed)
}

// ---------------------------------------------------------------------------
// Uniform + vertex layouts (mirror shaders.rs / packed.rs field-for-field)
// ---------------------------------------------------------------------------

/// `frame` uniform for both terrain WGSL modules. Mirrors `FrameUniforms`
/// in shaders.rs: WGSL rounds the struct to 16 B alignment, so the
/// camera-relative tail lands on the same 16 B boundaries here.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct FrameUniforms {
    pub view_proj: [[f32; 4]; 4],
    pub camera_pos: [f32; 3],
    pub fog_start: f32,
    pub fog_color: [f32; 3],
    pub fog_end: f32,
    pub _pad: [f32; 4],
    /// Camera-relative lane (WGSL `camera_anchor`/`camera_frac`): the eye
    /// split into an exact integer block anchor plus its sub-block
    /// fraction, so `section.origin_i - camera_anchor` is a small exact
    /// i32 difference at any world coordinate.
    pub camera_anchor: [i32; 3],
    pub _pad_anchor: i32,
    pub camera_frac: [f32; 3],
    pub _pad_frac: f32,
    /// `view_proj * T(camera_pos)` — maps camera-relative positions to
    /// clip space, keeping far-world terrain at f32 sub-millimeter
    /// precision instead of jittering on the absolute-position quantum.
    pub view_proj_rel: [[f32; 4]; 4],
}

/// `sky_frame` uniform (binding 1 of the sky dome's group 0): the vanilla
/// `ClientLevel.getSkyColor` the dome tints with, the `FogRenderer` output the
/// `position` shader fades that disc toward, and the `LevelRenderer.renderSky`
/// dimension branch.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct SkyFrameUniforms {
    /// `rgb` = `getSkyColor` in sRGB `0.0..=1.0` (the dome converts to
    /// linear), `a` = sky kind: `0` Overworld dome, `1` draw nothing (Nether
    /// or a sky-blocking medium), `2` End cube only.
    color: [f32; 4],
    /// `rgb` = `FogRenderer.setupColor` in sRGB `0.0..=1.0` (its `FogColor`),
    /// `a` = `FogColor.a`, the weight `fog.glsl::linear_fog` scales the blend
    /// by.
    fog: [f32; 4],
    /// `xy` = the `FogMode.FOG_SKY` `(start, end)` in blocks — the fog range
    /// `renderSky` runs before it draws the disc. `zw` unused.
    fog_range: [f32; 4],
}

/// `sky_frame.color.a` lanes: the dome draws only for `0.0`; `1.0` is the
/// `SkyType.NONE` / sky-blocking-medium branch and `2.0` leaves the End cube
/// to `world_env_pass`.
const SKY_KIND_NONE: f32 = 1.0;
const SKY_KIND_END: f32 = 2.0;

/// Lowest block Y of the 1.21.1 Overworld/Nether height limits — the
/// `setupColor` void factor measures the eye against it.
const VANILLA_MIN_BUILD_Y: i32 = -64;

/// The `SkyFogOutput` the frame UBO, the clear colour and the sky dome are all
/// built from, resolved once per frame.
fn frame_sky_output(state: &crate::atmosphere::VanillaSkyState, day_time: i64) -> SkyFogOutput {
    SkyFogOutput {
        celestial_angle: day_time.rem_euclid(24_000) as f32 / 24_000.0,
        star_brightness: crate::world_env_pass::vanilla_star_brightness(
            day_time.rem_euclid(24_000) as u64,
        ),
        sky_rgb: state.sky_rgb,
        fog_rgb: state.fog_rgb,
        fog_start: state.fog_range.0,
        fog_end: state.fog_range.1,
    }
}

/// `level.effects().constantAmbientLight()` as the `env.atmo.w` bit the
/// terrain vertex stage folds into `ClientLevel.getShade`: `1.0` in the
/// Nether's `NetherEffects`, `0.0` for every other dimension.
fn constant_ambient_light_bit(dimension_kind: u8) -> f32 {
    if crate::lightmap::dimension_constant_ambient_light(dimension_kind) {
        1.0
    } else {
        0.0
    }
}

/// The Sky Quality tier, exactly as the sky/terrain-lit UBO publishes it in
/// `render_params.x` (`0` = `Shadows: Off`, the vanilla-parity rung).
///
/// The composite world has no shadow UBO of its own, so
/// `CompositeEnvUniforms::tone` carries the same number into
/// `COMPOSITE_TERRAIN_WGSL`/`COMPOSITE_LIT_WGSL`. One producer, one value: the
/// dome and the terrain can never grade on different rungs.
fn sky_tier(quality: BuiltinShadowQuality) -> f32 {
    quality.config().shader_tier as f32
}

/// Decode an sRGB-encoded `0.0..=1.0` RGB triple into linear light.
///
/// Vanilla's fog and clear colours are authored as `byte / 255`
/// (`Vec3.fromRGB24`, `FastColor.channelFromFloat`) and every consumer here is
/// linear: the frame uniform is mixed inside the world fragments and the
/// `_SRGB` attachment encodes the result once. So each producer decodes here,
/// at the boundary, and never in the shader.
fn srgb_rgb_to_linear(rgb: [f32; 3]) -> [f32; 3] {
    rgb.map(megu_client_mesh::color::srgb_to_linear)
}

/// `section` uniform for both terrain WGSL modules (32 B).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct SectionUniforms {
    pub origin: [f32; 3],
    pub _pad0: f32,
    pub biome_tint: [f32; 3],
    pub biome_tint_strength: f32,
    /// Exact integer section min (`coord * EDGE`) — the camera-relative
    /// vertex decode subtracts `frame.camera_anchor` in i32 before
    /// widening to f32, so the origin never passes through an absolute
    /// f32 position.
    pub origin_i: [i32; 3],
    pub _pad_origin_i: i32,
}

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

/// Byte offset of the `shadow_rel` tail appended after `ShadowUniforms`
/// in the shadow receiver/caster uniform buffers (the Rust struct is
/// 432 B; the WGSL decls grow by the 3-matrix array at the same offset).
const SHADOW_UNIFORM_REL_OFFSET: u64 = std::mem::size_of::<ShadowUniforms>() as u64;
/// Bytes the `shadow_rel` tail occupies in both uniform buffers.
const SHADOW_REL_TAIL_BYTES: u64 = 3 * 64;

const TERRAIN_ATTRS: [wgpu::VertexAttribute; 3] = [
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Uint32,
        offset: 0,
        shader_location: 0,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Uint32,
        offset: 4,
        shader_location: 1,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Uint32,
        offset: 8,
        shader_location: 2,
    },
];

/// 12-byte `CompactVoxelVertex` stride -> `@location(0..2)` `u32` inputs —
/// the terrain pipelines' shared fetch format (`-25%` VRAM and vertex
/// fetch bandwidth vs the 16-byte `PackedVertex`). External shaderpack
/// modules authored against the old four-word input are rewritten to it
/// by [`compact_pack_terrain_wgsl`]; only packs without a matching
/// vertex input fall back to the built-in pipeline.
pub const TERRAIN_VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<CompactVoxelVertex>() as wgpu::BufferAddress,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &TERRAIN_ATTRS,
};

/// Section-in-region offset packed into `PackedVertex::attributes` bits
/// 24-31 for the shared 8x4x8-section region arena: `sx | (sy << 3) |
/// (sz << 5)` where `sx, sz in 0..8` and `sy in 0..4`. Every WGSL decode
/// and post-pack consumer reads only attribute bits 0-17, so the top
/// byte (quad extents/corner, dead on the GPU) is cleared and reused —
/// and the section-local `position` word keeps all 25 coordinate bits
/// (including the 1/1024 `ly` precision) 100% untouched.
#[doc(hidden)]
pub fn region_section_word(origin: [i32; 3], coord: SectionCoord) -> u32 {
    let sx = (coord.0 - origin[0]) as u32;
    let sy = (coord.1 - origin[1]) as u32;
    let sz = (coord.2 - origin[2]) as u32;
    (sx | (sy << 3) | (sz << 5)) << 24
}

// ---------------------------------------------------------------------------
// 12-byte `CompactVoxelVertex` terrain stream (16B -> 12B upload format)
// ---------------------------------------------------------------------------

/// Region-arena variant of [`COMPACT_VERTEX_WGSL_UNPACK`]. The arena's
/// opaque streams draw through the canonical shared index buffer, so the
/// quad extents + corner index in compact-attribute bits 20-29 are dead
/// on the GPU; [`RegionArena::insert`] writes the section-in-region word
/// `sx | sy<<3 | sz<<5` into bits 20-27 instead, and this decode lifts it
/// back into `attributes` bits 24-31 — the exact slot the 16-byte stream
/// carried (`let sec = attributes >> 24u`).
const COMPACT_VERTEX_WGSL_UNPACK_REGION: &str = r#"
fn unpack_compact_voxel_vertex_region(input: CompactVoxelVertexInput) -> PackedVoxelVertexWords {
    let pos_index = input.word0 & 0x7fffffu;
    let attr_lo = input.word0 >> 23u;
    let attr_hi = input.word1 & 0x1fffffu;
    let attr = attr_lo | (attr_hi << 9u);

    let y_fixed = pos_index / 289u;
    let rem = pos_index - y_fixed * 289u;
    let z = rem / 17u;
    let x = rem - z * 17u;

    var out: PackedVoxelVertexWords;
    out.position = x | (z << 5u) | (y_fixed << 10u);
    out.state_id = ((input.word1 >> 21u) & 0x7ffu) | ((input.word2 & 0xffu) << 11u);
    out.attributes = (attr & 0xfffffu) | (((attr >> 20u) & 0xffu) << 24u);
    out.tint = input.word2 >> 8u;
    return out;
}
"#;

/// One 16-byte `PackedVertex` WGSL input struct to rewrite for the
/// 12-byte compact stream: the struct name, the parameter name its
/// vertex entries bind, and the original `@location` field names in
/// order. Field 3 is `tint` for terrain, `sway_kind` for the cutout
/// caster — both alias the packed tint word's slot in the upload stream.
struct PackedVertexInputSpec {
    input_struct: &'static str,
    param: &'static str,
    fields: [&'static str; 4],
}

const PACKED_VERTEX_INPUT_SPECS: &[PackedVertexInputSpec] = &[
    PackedVertexInputSpec {
        input_struct: "TerrainVertex",
        param: "in",
        fields: ["packed_pos", "state_id", "attributes", "tint"],
    },
    PackedVertexInputSpec {
        input_struct: "TranslucentVertex",
        param: "in",
        fields: ["packed_pos", "state_id", "attributes", "tint"],
    },
    PackedVertexInputSpec {
        input_struct: "CutoutInput",
        param: "input",
        fields: ["packed_pos", "state_id", "attributes", "sway_kind"],
    },
];

/// Rewrite a built-in packed-terrain WGSL module for the 12-byte
/// `CompactVoxelVertex` stream: every four-word vertex-input struct
/// becomes `word0..2`, each consuming vertex entry unpacks through the
/// exact `client-port` bit layout and rebinds a `<Struct>Packed` record
/// with the original field names so every decode body stays
/// byte-identical, and the unpack code is appended. `region_opaque_fn`
/// names the one entry that consumes region-arena vertices — it unpacks
/// through the section-word variant instead. Panics on anchor drift,
/// matching `region_opaque_wgsl`: a silently wrong layout is worse than
/// a loud build failure.
pub fn compact_terrain_wgsl(source: &str, region_opaque_fn: Option<&str>) -> String {
    let mut out = source.to_string();
    for spec in PACKED_VERTEX_INPUT_SPECS {
        // Struct bodies may interleave field comments (`CutoutInput`
        // documents `sway_kind`), so match the record by brace range and
        // verify each `@location` line individually.
        let open = format!("struct {} {{", spec.input_struct);
        let Some(struct_at) = out.find(&open) else {
            continue;
        };
        let Some(close_rel) = out[struct_at..].find("};") else {
            panic!("compact WGSL: {} body unterminated", spec.input_struct);
        };
        for (loc, field) in spec.fields.iter().enumerate() {
            let attr = format!("@location({loc}) {field}: u32");
            assert!(
                out[struct_at..struct_at + close_rel].contains(&attr),
                "compact WGSL: {} lost {attr}",
                spec.input_struct
            );
        }
        out.replace_range(
            struct_at..struct_at + close_rel + 2,
            &format!(
                "struct {} {{\n    @location(0) word0: u32,\n    @location(1) word1: u32,\n    @location(2) word2: u32,\n}};\n\nstruct {}Packed {{\n    {}: u32,\n    {}: u32,\n    {}: u32,\n    {}: u32,\n}};",
                spec.input_struct,
                spec.input_struct,
                spec.fields[0],
                spec.fields[1],
                spec.fields[2],
                spec.fields[3]
            ),
        );
        // Inject the unpack + rebind at the top of every vertex entry
        // taking `(param: Struct)`. Entries' `cv_packed` rebinds share the
        // name — each fn body is a fresh scope.
        let signature = format!("({}: {})", spec.param, spec.input_struct);
        let mut injected = 0u32;
        let mut search = 0usize;
        while let Some(rel) = out[search..].find(&signature) {
            let sig_open = search + rel;
            search = sig_open + signature.len();
            let name_start = out[..sig_open]
                .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
                .map_or(0, |index| index + 1);
            if !out[..name_start].trim_end().ends_with("fn") {
                continue;
            }
            let fn_name = &out[name_start..sig_open];
            let unpack = if region_opaque_fn == Some(fn_name) {
                "unpack_compact_voxel_vertex_region"
            } else {
                "unpack_compact_voxel_vertex"
            };
            let Some(brace_rel) = out[sig_open..].find('{') else {
                break;
            };
            let insert_at = sig_open + brace_rel + 1;
            let injection = format!(
                "\n    let pv_words = {unpack}(CompactVoxelVertexInput({p}.word0, {p}.word1, {p}.word2));\n    let cv_packed = {s}Packed(pv_words.position, pv_words.state_id, pv_words.attributes, pv_words.tint);",
                p = spec.param,
                s = spec.input_struct,
            );
            out.insert_str(insert_at, &injection);
            search = insert_at + injection.len();
            injected += 1;
        }
        assert!(
            injected > 0,
            "compact WGSL: no vertex entry consumes {}",
            spec.input_struct
        );
    }
    // Rebind every original field access to the unpacked words — fragment
    // inputs declare none of these names, so each pattern only occurs in
    // a rewritten vertex body.
    for spec in PACKED_VERTEX_INPUT_SPECS {
        for field in spec.fields {
            out = out.replace(
                &format!("{}.{field}", spec.param),
                &format!("cv_packed.{field}"),
            );
        }
    }
    out.push('\n');
    out.push_str(COMPACT_VERTEX_WGSL_UNPACK);
    if region_opaque_fn.is_some() {
        out.push_str(COMPACT_VERTEX_WGSL_UNPACK_REGION);
    }
    // Anchor verification: the compact stream is only correct when an
    // unpack bound every rewritten entry and no 16-byte field access
    // survived.
    assert!(
        out.contains("unpack_compact_voxel_vertex(CompactVoxelVertexInput(")
            || out.contains("unpack_compact_voxel_vertex_region(CompactVoxelVertexInput("),
        "compact WGSL lost its vertex unpack"
    );
    for spec in PACKED_VERTEX_INPUT_SPECS {
        for field in spec.fields {
            assert!(
                !out.contains(&format!("{}.{field}", spec.param)),
                "compact WGSL kept a 16-byte field access: {}.{field}",
                spec.param
            );
        }
    }
    // Camera-relative terrain lane. `COMPOSITE_TERRAIN_WGSL` already carries
    // the new decls and decode natively, so every replace below is a no-op
    // on it; the simple-path modules (`TERRAIN_OPAQUE_WGSL` /
    // `TERRAIN_TRANSLUCENT_WGSL`, owned by `client-app`) and the shadow
    // cutout caster's `ShadowSection` get the same contract spliced in
    // here — one transform covers every terrain module this helper sees.
    out = out.replace(
        "    fog_end: f32,\n    _pad: vec2<f32>,\n};",
        "    fog_end: f32,\n    _pad: vec4<f32>,\n    camera_anchor: vec3<i32>,\n    _pad_anchor: i32,\n    camera_frac: vec3<f32>,\n    _pad_frac: f32,\n    view_proj_rel: mat4x4<f32>,\n};",
    );
    out = out.replace(
        "    biome_tint_strength: f32,\n};",
        "    biome_tint_strength: f32,\n    origin_i: vec3<i32>,\n    _pad_origin_i: i32,\n};",
    );
    out = out.replace(
        "let world = section.origin + vec3<f32>(lx, ly, lz);",
        "let world_rel = vec3<f32>(section.origin_i - frame.camera_anchor) + vec3<f32>(lx, ly, lz) - frame.camera_frac;",
    );
    out = out.replace(
        "out.clip = frame.view_proj * vec4<f32>(world, 1.0);",
        "out.clip = frame.view_proj_rel * vec4<f32>(world_rel, 1.0);",
    );
    out = out.replace(
        "let dist = distance(world, frame.camera_pos);",
        "let dist = length(world_rel);",
    );
    // A module that still clips through the absolute `view_proj` would
    // compile (the field remains in the uniform) yet keep far-world f32
    // jitter — fail the build instead of shipping the silent fallback.
    assert!(
        !out.contains("out.clip = frame.view_proj * vec4<f32>(world, 1.0);"),
        "compact WGSL kept an absolute view_proj terrain clip"
    );
    out
}

/// A pack-authored vertex-input struct that matches the 16-byte
/// `PackedVertex` upload contract: exactly four `u32` fields at
/// `@location(0..3)` under arbitrary names. `fields` lists
/// `(location, field_name)` in declaration order.
struct PackInputStruct {
    name: String,
    fields: Vec<(u32, String)>,
}

/// A pack `@vertex` entry whose parameters carry the four packed words
/// as free `@location(0..3) name: u32` arguments instead of a struct.
struct PackFreeEntry {
    name: String,
    params: Vec<(u32, String)>,
}

/// `PackedVoxelVertexWords` field each `@location` index feeds — the
/// semantic contract every packed-terrain input shares regardless of
/// the names a pack (or the built-in modules) chose.
const PACK_WORD_BY_LOCATION: [&str; 4] = ["position", "state_id", "attributes", "tint"];

/// Offset of the `)` matching the `(` at `open`, tracking nested parens
/// (attributes like `@location(0)` inside a parameter list).
fn paren_close(source: &str, open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (index, ch) in source[open..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + index);
                }
            }
            _ => {}
        }
    }
    None
}

/// Parse the body of `struct <name> { body }` at `open..close` in
/// `source`: qualifies when every member is a `@location(k) <ident>:
/// u32` field and the locations are exactly `{0, 1, 2, 3}` — the
/// four-word packed-terrain contract under any naming. Bodies carrying
/// other member kinds or extra locations cannot be fed by the compact
/// stream and are left for the device to reject.
fn pack_input_struct(source: &str, name: &str) -> Option<PackInputStruct> {
    let open = source.find(&format!("struct {name} {{"))?;
    let close_rel = source[open..].find("};")?;
    let body = &source[open..open + close_rel];
    let brace = body.find('{')?;
    let body = &body[brace + 1..];
    let mut fields: Vec<(u32, String, usize, usize)> = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel) = body[cursor..].find("@location(") {
        let at = cursor + rel;
        let after = at + "@location(".len();
        let digits_end = body[after..]
            .find(|c: char| !c.is_ascii_digit())
            .map_or(after, |d| after + d);
        let loc: u32 = body[after..digits_end].parse().ok()?;
        let mut rest = digits_end;
        rest += body[rest..].find(')')? + 1;
        rest += body[rest..].find(|c: char| !c.is_whitespace())?;
        let name_end = body[rest..]
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .map_or(body.len(), |e| rest + e);
        let field = body[rest..name_end].to_string();
        rest = name_end + body[name_end..].find(':')? + 1;
        rest += body[rest..].find(|c: char| !c.is_whitespace())?;
        let type_end = body[rest..]
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .map_or(body.len(), |e| rest + e);
        if &body[rest..type_end] != "u32" {
            return None;
        }
        fields.push((loc, field, at, type_end));
        cursor = type_end;
    }
    // Nothing but the four matched fields, `//` comments, and
    // `,`/`;`/whitespace may remain — any other member breaks the match.
    let mut residue = String::with_capacity(body.len());
    let mut last = 0usize;
    for (_, _, at, end) in &fields {
        residue.push_str(&body[last..*at]);
        last = *end;
    }
    residue.push_str(&body[last..]);
    for line in residue.lines() {
        let line = line.split("//").next().unwrap_or("");
        if line
            .trim_matches(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .is_empty()
        {
            continue;
        }
        return None;
    }
    let mut by_loc: Vec<u32> = fields.iter().map(|f| f.0).collect();
    by_loc.sort_unstable();
    if by_loc != [0, 1, 2, 3] {
        return None;
    }
    Some(PackInputStruct {
        name: name.to_string(),
        fields: fields
            .into_iter()
            .map(|(loc, field, _, _)| (loc, field))
            .collect(),
    })
}

/// Discover every `@vertex` entry in `source` and classify its terrain
/// input: a struct param whose record matches the four-word contract,
/// or free `@location(0..3) u32` params. Returns the qualifying struct
/// specs (deduped by name) and the free-param entries.
fn pack_vertex_inputs(source: &str) -> (Vec<PackInputStruct>, Vec<PackFreeEntry>) {
    let mut structs: Vec<PackInputStruct> = Vec::new();
    let mut frees: Vec<PackFreeEntry> = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel) = source[cursor..].find("@vertex") {
        let mut at = cursor + rel + "@vertex".len();
        let Some(fn_rel) = source[at..].find("fn ") else {
            break;
        };
        at += fn_rel + 3;
        // A different attribute sitting between `@vertex` and `fn` means
        // this function is not the vertex entry — skip it.
        if source[cursor + rel + "@vertex".len()..at - 3].contains('@') {
            cursor = at;
            continue;
        }
        at += source[at..].find(|c: char| !c.is_whitespace()).unwrap_or(0);
        let name_end = source[at..]
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .map_or(at, |e| at + e);
        let fn_name = &source[at..name_end];
        let Some(paren_rel) = source[name_end..].find('(') else {
            cursor = name_end;
            continue;
        };
        let paren = name_end + paren_rel;
        let Some(close_abs) = paren_close(source, paren) else {
            cursor = paren;
            continue;
        };
        let params_src = &source[paren + 1..close_abs];
        let mut free: Vec<(u32, String)> = Vec::new();
        for param in params_src.split(',') {
            let param = param.trim();
            if let Some((decl, type_name)) = param.split_once(':') {
                let decl = decl.trim();
                let type_name = type_name.trim();
                if let Some(loc_open) = decl.find("@location(") {
                    let digits = &decl[loc_open + "@location(".len()..];
                    let loc: u32 = digits
                        .split(|c: char| !c.is_ascii_digit())
                        .next()
                        .and_then(|d| d.parse().ok())
                        .unwrap_or(u32::MAX);
                    let name = decl[loc_open..]
                        .split(')')
                        .nth(1)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if type_name == "u32" && loc < 4 && !name.is_empty() {
                        free.push((loc, name));
                    }
                } else if type_name.chars().all(|c| c.is_alphanumeric() || c == '_')
                    && !type_name.is_empty()
                    && structs
                        .iter()
                        .all(|s: &PackInputStruct| s.name != type_name)
                {
                    if let Some(spec) = pack_input_struct(source, type_name) {
                        structs.push(spec);
                    }
                }
            }
        }
        let mut locs: Vec<u32> = free.iter().map(|f| f.0).collect();
        locs.sort_unstable();
        if locs == [0, 1, 2, 3] {
            frees.push(PackFreeEntry {
                name: fn_name.to_string(),
                params: free,
            });
        }
        cursor = close_abs;
    }
    (structs, frees)
}

/// Rewrite a shaderpack-authored WGSL module for the 12-byte
/// `CompactVoxelVertex` stream — the pack-facing twin of
/// [`compact_terrain_wgsl`], generic over the pack's own struct/field
/// naming. Every vertex input matching the four-word packed contract is
/// rebuilt from `word0..2` through the canonical unpack, so pack shader
/// bodies keep reading the same four logical words they were authored
/// against. Modules without a matching vertex input pass through
/// unchanged and the device rejects them exactly as before — the
/// fallback path stays the safety net.
pub fn compact_pack_terrain_wgsl(source: &str) -> String {
    let (structs, frees) = pack_vertex_inputs(source);
    if structs.is_empty() && frees.is_empty() {
        return source.to_string();
    }
    let mut out = source.to_string();
    for spec in &structs {
        let open = format!("struct {} {{", spec.name);
        let Some(struct_at) = out.find(&open) else {
            continue;
        };
        let Some(close_rel) = out[struct_at..].find("};") else {
            continue;
        };
        // `<Struct>Packed` keeps the original field names in declaration
        // order; the constructor binds each field to the unpack word its
        // `@location` index carries.
        let mut packed_fields = String::new();
        let mut ctor_args = String::new();
        for (loc, field) in &spec.fields {
            packed_fields.push_str(&format!("    {field}: u32,\n"));
            ctor_args.push_str(&format!(
                "pv_words.{}, ",
                PACK_WORD_BY_LOCATION[*loc as usize]
            ));
        }
        let ctor_args = ctor_args.trim_end_matches(", ");
        out.replace_range(
            struct_at..struct_at + close_rel + 2,
            &format!(
                "struct {} {{\n    @location(0) word0: u32,\n    @location(1) word1: u32,\n    @location(2) word2: u32,\n}};\n\nstruct {}Packed {{\n{packed_fields}}};",
                spec.name, spec.name
            ),
        );
        // Inject the unpack + rebind at the top of every entry taking a
        // `<param>: <Struct>` argument, then rebind `param.field` within
        // that entry's body only — a fragment entry reusing the same
        // parameter name must not see `cv_packed`.
        let signature_suffix = format!(": {})", spec.name);
        let mut search = 0usize;
        while let Some(rel) = out[search..].find(&signature_suffix) {
            let sig_close = search + rel;
            search = sig_close + signature_suffix.len();
            // Walk back over balanced parens (attributes like
            // `@location(`/`@builtin(` may precede the typed param) to
            // the enclosing parameter list.
            let mut depth = 0i32;
            let mut param_open_rel = 0usize;
            let mut found_open = false;
            for (index, ch) in out[..sig_close].char_indices().rev() {
                match ch {
                    ')' => depth += 1,
                    '(' => {
                        if depth == 0 {
                            param_open_rel = index;
                            found_open = true;
                            break;
                        }
                        depth -= 1;
                    }
                    _ => {}
                }
            }
            if !found_open {
                continue;
            }
            let params_src = &out[param_open_rel + 1..sig_close];
            let decl = params_src.split(',').next_back().unwrap_or("").trim();
            let param = decl.rsplit(')').next().unwrap_or(decl).trim().to_string();
            if param.is_empty() || !param.chars().all(|c| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let name_start = out[..param_open_rel]
                .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
                .map_or(0, |index| index + 1);
            if !out[..name_start].trim_end().ends_with("fn") {
                continue;
            }
            let Some(brace_rel) = out[sig_close..].find('{') else {
                break;
            };
            let insert_at = sig_close + brace_rel + 1;
            let injection = format!(
                "\n    let pv_words = unpack_compact_voxel_vertex(CompactVoxelVertexInput({p}.word0, {p}.word1, {p}.word2));\n    let cv_packed = {s}Packed({ctor_args});",
                p = param,
                s = spec.name,
            );
            out.insert_str(insert_at, &injection);
            // Rebind original field accesses inside this entry's body.
            let body_start = insert_at + injection.len();
            let mut depth = 1i32;
            let mut body_end = body_start;
            for (index, ch) in out[body_start..].char_indices() {
                match ch {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            body_end = body_start + index;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let mut body = out[body_start..body_end].to_string();
            for (_, field) in &spec.fields {
                let needle = format!("{param}.{field}");
                let mut rebuilt = String::with_capacity(body.len());
                let mut cursor = 0usize;
                while let Some(at) = body[cursor..].find(&needle) {
                    let abs = cursor + at;
                    let left_ok = abs == 0
                        || !body[..abs]
                            .chars()
                            .last()
                            .is_some_and(|c| c.is_alphanumeric() || c == '_');
                    rebuilt.push_str(&body[cursor..abs]);
                    if left_ok {
                        rebuilt.push_str(&format!("cv_packed.{field}"));
                    } else {
                        rebuilt.push_str(&needle);
                    }
                    cursor = abs + needle.len();
                }
                rebuilt.push_str(&body[cursor..]);
                body = rebuilt;
            }
            out.replace_range(body_start..body_end, &body);
            search = body_start + body.len();
        }
    }
    for entry in &frees {
        let needle = format!("fn {}(", entry.name);
        let Some(fn_at) = out.find(&needle) else {
            continue;
        };
        let paren = fn_at + needle.len() - 1;
        let Some(close_abs) = paren_close(out.as_str(), paren) else {
            continue;
        };
        let params_src = &out[paren + 1..close_abs];
        let matched: Vec<&str> = entry
            .params
            .iter()
            .map(|(loc, name)| {
                params_src
                    .split(',')
                    .map(str::trim)
                    .find(|p| {
                        p.starts_with(&format!("@location({loc})"))
                            && p.ends_with(&format!("{name}: u32"))
                    })
                    .unwrap_or("")
            })
            .collect();
        if matched.iter().any(|m| m.is_empty()) {
            continue;
        }
        let kept: Vec<&str> = params_src
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty() && !matched.contains(p))
            .collect();
        let mut new_params = String::from(
            "@location(0) word0: u32, @location(1) word1: u32, @location(2) word2: u32",
        );
        for p in kept {
            new_params.push_str(", ");
            new_params.push_str(p);
        }
        out.replace_range(paren + 1..close_abs, &new_params);
        let Some(brace_rel) = out[paren..].find('{') else {
            continue;
        };
        let insert_at = paren + brace_rel + 1;
        let mut injection = String::from(
            "\n    let pv_words = unpack_compact_voxel_vertex(CompactVoxelVertexInput(word0, word1, word2));",
        );
        for (loc, name) in &entry.params {
            injection.push_str(&format!(
                "\n    let {name} = pv_words.{};",
                PACK_WORD_BY_LOCATION[*loc as usize]
            ));
        }
        out.insert_str(insert_at, &injection);
    }
    out.push('\n');
    out.push_str(COMPACT_VERTEX_WGSL_UNPACK);
    out
}

/// Minimal view of the shared frame UBO the shadow casters need: the
/// camera anchor/fraction pair (and `camera_pos` for absolute-space
/// consumers) at the same offsets `FrameUniforms` declares. The struct
/// deliberately stops before `view_proj_rel`/`shadow_rel` — casters read
/// their cascade matrices from the `shadow_rel` tail on their own group-0
/// uniform instead.
const CASTER_FRAME_REL_WGSL: &str = r#"
struct FrameRelUniforms {
    view_proj: mat4x4<f32>,
    camera_pos: vec3<f32>,
    fog_start: f32,
    fog_color: vec3<f32>,
    fog_end: f32,
    _pad: vec4<f32>,
    camera_anchor: vec3<i32>,
    _pad_anchor: i32,
    camera_frac: vec3<f32>,
    _pad_frac: f32,
};
@group(1) @binding(0) var<uniform> frame_rel: FrameRelUniforms;
"#;

/// The shadow-caster module (`MEGU_SHADOW_DEPTH_WGSL` +
/// `MEGU_SHADOW_CASTERS_WGSL`) for the compact stream: `vs_terrain`'s
/// free `@location` parameter becomes `word0..2`, the body rebinds
/// `packed_pos` from the unpack, and — for the region pipeline — the
/// section-in-region word folds into the integer decode exactly as
/// `region_caster_wgsl` did for the 16-byte stream. `vs_lit`/`vs_inst`
/// keep their typed layouts untouched.
pub fn compact_caster_wgsl(region: bool) -> String {
    let source = format!("{MEGU_SHADOW_DEPTH_WGSL}\n{MEGU_SHADOW_CASTERS_WGSL}");
    let unpack = if region {
        "unpack_compact_voxel_vertex_region"
    } else {
        "unpack_compact_voxel_vertex"
    };
    let mut out = source.replacen(
        "fn vs_terrain(@location(0) packed_pos: u32) -> @builtin(position) vec4<f32> {",
        &format!(
            "fn vs_terrain(@location(0) word0: u32, @location(1) word1: u32, @location(2) word2: u32) -> @builtin(position) vec4<f32> {{\n    let pv_words = {unpack}(CompactVoxelVertexInput(word0, word1, word2));\n    let packed_pos = pv_words.position;"
        ),
        1,
    );
    assert!(
        out.contains("fn vs_terrain(@location(0) word0: u32"),
        "compact caster anchor missing"
    );
    if region {
        out = out.replacen(
            "let local = vec3<f32>(f32(packed_pos & 31u),\n        f32(packed_pos >> 10u) / 1024.0, f32((packed_pos >> 5u) & 31u));",
            "let sec = pv_words.attributes >> 24u;\n    let local = vec3<f32>(f32(packed_pos & 31u) + f32((sec & 7u) * 16u),\n        f32((packed_pos >> 10u) + ((sec >> 3u) & 3u) * 16384u) / 1024.0, f32((packed_pos >> 5u) & 31u) + f32(sec >> 5u) * 16.0);",
            1,
        );
        assert!(
            out.contains("let sec = pv_words.attributes >> 24u;"),
            "region caster anchor missing"
        );
    }
    // Camera-relative caster lane: `ShadowSection` gains the exact integer
    // origin, `ShadowUniforms` gains the `shadow_rel` tail (written after
    // `ShadowUniforms` in every caster uniform buffer), and the shared
    // frame UBO's camera anchor/fraction arrives through `frame_rel`.
    out = out.replacen(
        "    celestial_params: vec4<f32>,\n};",
        "    celestial_params: vec4<f32>,\n    shadow_rel: array<mat4x4<f32>, 3>,\n};",
        1,
    );
    assert!(
        out.contains("shadow_rel: array<mat4x4<f32>, 3>"),
        "caster shadow uniform anchor missing"
    );
    out = out.replacen(
        "    biome_tint_strength: f32,\n};",
        "    biome_tint_strength: f32,\n    origin_i: vec3<i32>,\n    _pad_origin_i: i32,\n};",
        1,
    );
    assert!(
        out.contains("origin_i: vec3<i32>"),
        "caster section uniform anchor missing"
    );
    out = out.replacen(
        "let world = section.origin + local;\n    return shadow.light_view_proj[u32(shadow.shadow_params.w)] * vec4<f32>(world, 1.0);",
        "let world_rel = vec3<f32>(section.origin_i - frame_rel.camera_anchor) + local - frame_rel.camera_frac;\n    return shadow.shadow_rel[u32(shadow.shadow_params.w)] * vec4<f32>(world_rel, 1.0);",
        1,
    );
    assert!(
        out.contains("shadow.shadow_rel[u32(shadow.shadow_params.w)]"),
        "caster camera-relative anchor missing"
    );
    out.push_str(CASTER_FRAME_REL_WGSL);
    out.push_str(COMPACT_VERTEX_WGSL_UNPACK);
    if region {
        out.push_str(COMPACT_VERTEX_WGSL_UNPACK_REGION);
    }
    out
}

/// `MEGU_SHADOW_CUTOUT_DEPTH_WGSL` camera-relative pass, applied after
/// [`compact_terrain_wgsl`] (which already grew `ShadowSection.origin_i`).
/// The cutout vertex keeps an absolute `world` for the wind-sway block
/// phase, but the depth position comes from `world_rel` through the
/// `shadow_rel` cascade matrices — same contract as `vs_terrain`.
pub fn cutout_camrel_wgsl(source: &str) -> String {
    let mut out = source.to_string();
    out = out.replacen(
        "    celestial_params: vec4<f32>,\n};",
        "    celestial_params: vec4<f32>,\n    shadow_rel: array<mat4x4<f32>, 3>,\n};",
        1,
    );
    assert!(
        out.contains("shadow_rel: array<mat4x4<f32>, 3>"),
        "cutout shadow uniform anchor missing"
    );
    out = out.replacen(
        "    var world = section.origin + local;",
        "    var world_rel = vec3<f32>(section.origin_i - frame_rel.camera_anchor) + local - frame_rel.camera_frac;\n    var world = frame_rel.camera_pos + world_rel;",
        1,
    );
    // `compact_terrain_wgsl` already rebound `input.*` to `cv_packed.*`,
    // so the sway anchors name the packed record's field.
    out = out.replacen(
        "        world = world + megu_wind_sway(local, cutout_block_phase(world),\n                                       wind_time, 0.35, cv_packed.sway_kind);",
        "        let sway = megu_wind_sway(local, cutout_block_phase(world),\n                                       wind_time, 0.35, cv_packed.sway_kind);\n        world = world + sway;\n        world_rel = world_rel + sway;",
        1,
    );
    out = out.replacen(
        "    out.position = shadow.light_view_proj[\n        min(u32(shadow.shadow_params.w), 2u)] * vec4<f32>(world, 1.0);",
        "    out.position = shadow.shadow_rel[\n        min(u32(shadow.shadow_params.w), 2u)] * vec4<f32>(world_rel, 1.0);",
        1,
    );
    for anchor in [
        "world_rel = world_rel + sway;",
        "vec4<f32>(world_rel, 1.0)",
        "section.origin_i - frame_rel.camera_anchor",
    ] {
        assert!(
            out.contains(anchor),
            "cutout camera-relative anchor missing: {anchor}"
        );
    }
    out.push_str(CASTER_FRAME_REL_WGSL);
    out
}

/// `true` when `vertex` fits the compact section-local domain for the
/// region arena — identical to [`CompactVoxelVertex::is_representable`]
/// minus the quad-extent fields (the arena's canonical index stream
/// makes width/height/corner dead on the GPU, and their compact bits
/// carry the section-in-region word instead).
#[doc(hidden)]
pub fn compact_arena_representable(vertex: &PackedVertex) -> bool {
    let position = vertex.position;
    position & 0xc000_0000 == 0
        && position & 0x1f <= COMPACT_VERTEX_MAX_EDGE
        && (position >> 5) & 0x1f <= COMPACT_VERTEX_MAX_EDGE
        && (position >> 10) & 0x000f_ffff <= COMPACT_VERTEX_MAX_Y_FIXED
        && vertex.state_id <= COMPACT_VERTEX_MAX_STATE_ID
        && vertex.tint <= COMPACT_VERTEX_MAX_TINT
}

/// Serialize `vertex` into the region-arena's compact record: the
/// standard 12-byte layout except compact-attribute bits 20-27 carry
/// `section_word >> 4` (the section-in-region byte moved out of the
/// packed attributes' top byte). `COMPACT_VERTEX_WGSL_UNPACK_REGION`
/// lifts them back into `attributes` bits 24-31.
#[doc(hidden)]
pub fn compact_arena_words(vertex: &PackedVertex, section_word: u32) -> [u32; 3] {
    let x = vertex.position & 0x1f;
    let z = (vertex.position >> 5) & 0x1f;
    let y_fixed = (vertex.position >> 10) & 0x000f_ffff;
    let position_index = x + 17 * (z + 17 * y_fixed);
    let attr = (vertex.attributes & 0xf_ffff) | (section_word >> 4);
    [
        position_index | ((attr & 0x1ff) << 23),
        ((attr >> 9) & 0x1f_ffff) | ((vertex.state_id & 0x7ff) << 21),
        ((vertex.state_id >> 11) & 0xff) | (vertex.tint << 8),
    ]
}

/// Serialize a quad-aligned `PackedVertex` stream into the 12-byte
/// compact byte layout inside the retained `scratch` — zero allocation
/// once the buffer reaches steady-state capacity. A quad containing an
/// unrepresentable vertex writes four zeroed vertices (a degenerate,
/// invisible quad) instead of silently truncating bits the format
/// cannot express; the caller accumulates the count in
/// `compact_unrepresentable_quads` so the domain check stays observable.
#[doc(hidden)]
pub fn stage_compact_verts(scratch: &mut Vec<u8>, verts: &[PackedVertex]) -> u64 {
    stage_compact_verts_with_smooth_lighting(scratch, verts, true)
}

/// As [`stage_compact_verts`], with AO attributes flattened when smooth
/// lighting is disabled. AO occupies bits 3..4 of the packed attributes.
#[doc(hidden)]
pub fn stage_compact_verts_with_smooth_lighting(
    scratch: &mut Vec<u8>,
    verts: &[PackedVertex],
    smooth_lighting: bool,
) -> u64 {
    scratch.clear();
    scratch.reserve(verts.len() * REGION_VERTEX_BYTES);
    let mut bad_quads = 0u64;
    for quad in verts.chunks(4) {
        if quad.iter().all(CompactVoxelVertex::is_representable) {
            for vertex in quad {
                let mut adjusted = *vertex;
                if !smooth_lighting {
                    adjusted.attributes = (adjusted.attributes & !(0x3 << 3)) | (0x3 << 3);
                }
                let compact = CompactVoxelVertex::from_packed(&adjusted);
                scratch.extend_from_slice(&compact.word0.to_ne_bytes());
                scratch.extend_from_slice(&compact.word1.to_ne_bytes());
                scratch.extend_from_slice(&compact.word2.to_ne_bytes());
            }
        } else {
            bad_quads += 1;
            scratch.extend_from_slice(&[0u8; REGION_VERTEX_BYTES * 4]);
        }
    }
    bad_quads
}

/// Byte stride of one arena vertex record (12-byte `CompactVoxelVertex`).
const REGION_VERTEX_BYTES: usize = std::mem::size_of::<CompactVoxelVertex>();

pub(crate) const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Offscreen/UI-framebuffer pixel format.
pub const OFFSCREEN_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// Fixed demo time for the legacy camera-free entry points
/// (`render_to_view`, scene-only tests): vanilla noon. Live paths pass the
/// authoritative `world_time_ticks` through
/// [`GpuRenderer::render_to_view_with_env`] instead.
const DEMO_WORLD_TIME_TICKS: u64 = 6000;

pub(crate) fn depth_state(write: bool) -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        format: DEPTH_FORMAT,
        depth_write_enabled: Some(write),
        depth_compare: Some(wgpu::CompareFunction::LessEqual),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    }
}

/// `RenderType.lines()` depth state: vanilla layers line geometry with
/// `RenderStateShard.VIEW_OFFSET_Z_LAYERING` (`gfg$aF`), whose
/// `LayeringStateShard` scales the model-view matrix by `0.99975586`
/// (`1 - 1/4096`) so the outline wins the coplanar depth test against the
/// block face it traces. wgpu has no model-view stack, so the same pull
/// rides the depth bias: `-2` constant plus `-1.0` slope scale, clamped
/// at zero — a consistent near bias on every fragment of the quad.
fn debug_line_depth_stencil() -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        bias: wgpu::DepthBiasState {
            constant: -2,
            slope_scale: -1.0,
            clamp: 0.0,
        },
        ..depth_state(false)
    }
}

/// Squared distance from `camera` to the centre of section `coord`
/// (`coord * 16 + 8` per axis) — the translucent pass's far-to-near key.
fn translucent_section_distance2(coord: SectionCoord, camera: [f32; 3]) -> f32 {
    let dx = coord.0 as f32 * 16.0 + 8.0 - camera[0];
    let dy = coord.1 as f32 * 16.0 + 8.0 - camera[1];
    let dz = coord.2 as f32 * 16.0 + 8.0 - camera[2];
    dx * dx + dy * dy + dz * dz
}

/// Far-to-near translucent order: descending squared centre distance,
/// ascending `coord` on ties so `HashMap` iteration order cannot leak
/// into the draw order.
fn translucent_section_order(
    a: &(f32, SectionCoord),
    b: &(f32, SectionCoord),
) -> std::cmp::Ordering {
    b.0.partial_cmp(&a.0)
        .unwrap_or(std::cmp::Ordering::Equal)
        .then_with(|| a.1.cmp(&b.1))
}

const ALPHA_BLEND: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::SrcAlpha,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
};

// ---------------------------------------------------------------------------
// Shaderpack device hook
// ---------------------------------------------------------------------------

/// Outcome of offering a Megu native WGSL pack to the real `wgpu::Device`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShaderpackAttempt {
    /// At least one pack pass became a usable terrain pipeline.
    Active {
        /// Pass that replaced the built-in terrain pipeline.
        terrain_pass: String,
        /// Total WGSL modules the device accepted.
        modules_compiled: usize,
    },
    /// Built-in pipeline kept; `notice` explains why (compatibility,
    /// structural validation, or a device rejection).
    Fallback { notice: String },
}

/// Pipelines an external `MeguWgslPack` `gbuffers_subworld`/
/// `gbuffers_entities`-style pass supplies for Create sub-worlds,
/// kinetic parts and entities — built against
/// [`CompositeGpu::pack_lit_layout`] so the module reads the exact
/// frame/draw/environment(+atlas)/shadow-receiver uniforms the built-in
/// `COMPOSITE_LIT_WGSL` draws see. Every slot is independently
/// optional: whichever pipeline the device rejected keeps its built-in
/// counterpart (`gpu.lit_pipeline`/`gpu.instanced_pipeline`/
/// `gpu.lit_alpha_pipeline`, or `shadow.lit_color`/
/// `shadow.instanced_color`/`shadow.lit_alpha_color` while cascades are
/// active). `needs_shadow` records that the module declared group-3
/// bindings — such pipelines only draw on shadow-active frames, since a
/// shadow-free frame never binds the receiver group.
struct PackSubworldGpu {
    /// Pass that produced the module (`gbuffers_subworld`, ...).
    pass_name: String,
    /// `TerrainVertex` draws (opaque sub-worlds, entities/BER).
    lit: Option<wgpu::RenderPipeline>,
    /// Alpha-blended `TerrainVertex` draws (translucent sub-worlds,
    /// particles).
    lit_alpha: Option<wgpu::RenderPipeline>,
    /// Shared-template instanced draws (cogwheels, water wheels,
    /// shafts).
    instanced: Option<wgpu::RenderPipeline>,
    /// Module binds `@group(3)` — draw only while the shadow receiver
    /// bind group is live.
    needs_shadow: bool,
}

/// `gbuffers_*` program names a [`MeguWgslPack`] may dedicate to
/// sub-worlds, kinetic parts and entities. The first Naga-clean pass the
/// device accepts replaces the matching built-in lit pipelines; these
/// names are excluded from terrain candidacy since they shade a
/// different geometry class.
const PACK_SUBWORLD_PASS_NAMES: &[&str] = &[
    "gbuffers_subworld",
    "gbuffers_contraption",
    "gbuffers_entities",
    "gbuffers_block",
];

// ---------------------------------------------------------------------------
// The renderer
// ---------------------------------------------------------------------------

/// Per-uploaded-scene GPU buffers.
struct TerrainBuffers {
    opaque_vertices: wgpu::Buffer,
    opaque_indices: wgpu::Buffer,
    opaque_index_count: u32,
    translucent_vertices: wgpu::Buffer,
    translucent_indices: wgpu::Buffer,
    translucent_index_count: u32,
    /// Cutout-quad indices into `opaque_vertices` (shadow-pass only).
    cutout_indices: wgpu::Buffer,
    cutout_index_count: u32,
    /// Decoded `MEGU_WATER_SURFACE_WGSL` stream (world pos + depth hint).
    water_vertices: wgpu::Buffer,
    water_indices: wgpu::Buffer,
    water_index_count: u32,
}

/// Decoded water-surface vertex for `MEGU_WATER_SURFACE_WGSL`
/// (world blocks, a depth hint in `0..=1`, and packed biome RGB).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WaterVertex {
    /// World-space position in blocks.
    pub position: [f32; 3],
    /// Inverted packed skylight `0.0..=1.0`, used as a shallow/deep color
    /// proxy. This is not physical water depth or scene depth.
    pub depth_hint: f32,
    /// Biome water color in sRGB (0xRRGGBB).
    pub tint: u32,
}

// bytemuck Pod/Zeroable for direct buffer upload.
unsafe impl bytemuck::Pod for WaterVertex {}
unsafe impl bytemuck::Zeroable for WaterVertex {}

fn decode_water_vertex(vertex: &PackedVertex, origin_blocks: [f32; 3]) -> WaterVertex {
    let local = decode_packed_local(vertex.position);
    // Open water reads 15, shaded water dims. This is a depth proxy
    // because the water pass does not bind the scene depth texture.
    let sky_light = ((vertex.attributes >> 9) & 0xf) as f32 / 15.0;
    WaterVertex {
        position: std::array::from_fn(|axis| origin_blocks[axis] + local[axis]),
        depth_hint: 1.0 - sky_light,
        tint: vertex.tint,
    }
}


/// World-space vertex for `MEGU_TERRAIN_LIT_WGSL`: position, normal,
/// albedo and the packed light word (`block_light` bits 5..8,
/// `sky_light` bits 9..12 — the shader decodes both).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LitTerrainVertex {
    /// World-space position in blocks.
    pub position: [f32; 3],
    /// Unit outward normal.
    pub normal: [f32; 3],
    /// Linear-ish albedo `0.0..=1.0` per channel.
    pub albedo: [f32; 3],
    /// `PackedVertex::attributes`-compatible light word.
    pub light_attr: u32,
}

// bytemuck Pod/Zeroable for direct buffer upload.
unsafe impl bytemuck::Pod for LitTerrainVertex {}
unsafe impl bytemuck::Zeroable for LitTerrainVertex {}

/// World-space stained-glass caster for
/// `MEGU_STAINED_GLASS_SHADOW_COLOR_WGSL` (`@location(1)` carries the
/// vanilla `DyeColor` index `0..=15`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StainedCasterVertex {
    /// World-space position in blocks.
    pub position: [f32; 3],
    /// Vanilla dye index `0..=15` (white .. black).
    pub color_idx: u32,
}

// bytemuck Pod/Zeroable for direct buffer upload.
unsafe impl bytemuck::Pod for StainedCasterVertex {}
unsafe impl bytemuck::Zeroable for StainedCasterVertex {}

/// Local mesh vertices and draw indices, keeping translucent quads ordered.
#[derive(Clone, Debug, Default)]
pub struct LiveSectionGeometry {
    pub opaque: Vec<PackedVertex>,
    pub opaque_indices: Vec<u32>,
    /// Indices into `opaque` covering every `Layer::Cutout` quad — the
    /// alpha-test shadow caster pass draws these without any extra
    /// vertex copy.
    pub cutout_indices: Vec<u32>,
    pub translucent: Vec<PackedVertex>,
    pub translucent_indices: Vec<u32>,
    /// Water quads decoded to world space for the dedicated
    /// `MEGU_WATER_SURFACE_WGSL` pass.
    pub water: Vec<WaterVertex>,
    pub water_indices: Vec<u32>,
}

fn append_live_quad(
    vertices: &mut Vec<PackedVertex>,
    indices: &mut Vec<u32>,
    quad: &[PackedVertex],
) {
    let base = vertices.len() as u32;
    vertices.extend_from_slice(quad);
    // PackedVertex.attributes bit 17 is the original greedy-mesh diagonal.
    let corners = if quad[0].attributes & (1 << 17) == 0 {
        [0, 1, 2, 0, 2, 3]
    } else {
        [0, 1, 3, 1, 2, 3]
    };
    indices.extend(corners.map(|corner| base + corner));
}

/// Canonical `[0,1,2,0,2,3]` winding one shared static quad index buffer
/// repeats for every quad. Opaque draws index it positionally: quad `q`
/// of a vertex buffer is always drawn by indices `6*q .. 6*q + 6`, so no
/// per-section or per-region index stream is ever built or uploaded.
pub const QUAD_INDEX_PATTERN: [u32; 6] = [0, 1, 2, 0, 2, 3];

/// `PackedVertex.attributes` bit 17: the greedy mesher's diagonal-flip
/// mark. Quads carrying it were historically drawn with the alternate
/// `[0,1,3,1,2,3]` corner set.
pub const QUAD_DIAGONAL_FLIP_BIT: u32 = 1 << 17;

/// Rotate every flip-marked opaque quad `[v0,v1,v2,v3] -> [v1,v2,v3,v0]`
/// once at upload time. Applied before GPU upload, the canonical
/// `[0,1,2,0,2,3]` index pattern then reproduces the alternate pattern's
/// exact two triangles (same `(v1,v3)` diagonal, same winding), so 100%
/// of opaque quads share one static index buffer with identical output.
pub fn rotate_opaque_quads_for_shared_index(vertices: &mut [PackedVertex]) {
    for quad in vertices.as_chunks_mut::<4>().0 {
        if quad[0].attributes & QUAD_DIAGONAL_FLIP_BIT != 0 {
            quad.rotate_left(1);
        }
    }
}

/// The shared index buffer's contents: [`QUAD_INDEX_PATTERN`] repeated
/// with a +4 stride per quad so index `i` always selects vertex
/// `i / 6 * 4 + pat[i % 6]` of the bound vertex buffer. `count` is
/// rounded up to a whole quad group.
pub fn quad_index_pattern(count: u32) -> Vec<u32> {
    let quads = count.div_ceil(6);
    let mut out = Vec::with_capacity(quads as usize * 6);
    for quad in 0..quads {
        let base = quad * 4;
        out.extend(QUAD_INDEX_PATTERN.map(|corner| base + corner));
    }
    out
}

/// Packed-attribute decode shared by `section_geometry` and callers:
/// `(layer, fluid_kind)` from `PackedVertex::attributes` bits 13..16.
#[inline(always)]
fn packed_layer_fluid(attributes: u32) -> (u32, u32) {
    ((attributes >> 13) & 3, (attributes >> 15) & 3)
}

/// `PackedVertex.position` bit decode — identical to every WGSL caster:
/// `x | (z << 5) | (y * 1024 << 10)` in section-local 1/1024-block steps.
#[inline(always)]
fn decode_packed_local(position: u32) -> [f32; 3] {
    [
        (position & 31) as f32,
        (position >> 10) as f32 / 1024.0,
        ((position >> 5) & 31) as f32,
    ]
}

/// Which water appearance the terrain path draws.
///
/// [`FluidSurface::Vanilla`] — the default — keeps fluid quads on the same
/// packed-translucent path as solid terrain: the real `water_still` /
/// `water_flow` atlas sprites (animated by their own `.mcmeta`), the light map,
/// the vanilla rotated flow UVs and the sprite's own texel alpha (`180/255`).
/// [`FluidSurface::Stylised`] keeps the bespoke
/// `MEGU_WATER_SURFACE_WGSL` waves/Fresnel/caustics pass as an opt-in tier
/// (vulkan-audit D1/D3); it decodes water quads into a separate world-space
/// stream and never samples the atlas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FluidSurface {
    #[default]
    Vanilla,
    Stylised,
}

impl FluidSurface {
    /// `MEGU_FLUID_SURFACE=stylised` opts into the bespoke water shader;
    /// everything else — including an unset variable — is vanilla.
    pub fn from_env() -> Self {
        match std::env::var("MEGU_FLUID_SURFACE").as_deref() {
            Ok("stylised" | "stylized" | "water_shader") => Self::Stylised,
            _ => Self::Vanilla,
        }
    }

    /// `true` when fluid quads feed the dedicated `MEGU_WATER_SURFACE_WGSL`
    /// pass instead of the translucent terrain stream.
    pub fn uses_water_pass(self) -> bool {
        matches!(self, Self::Stylised)
    }
}

/// Split one packed section mesh into the streams the live passes draw:
/// opaque (+ a shared-buffer cutout index stream for the shadow pass),
/// ordered translucent, and water quads decoded to world-space
/// [`WaterVertex`]s for `MEGU_WATER_SURFACE_WGSL`. `origin_blocks` is the
/// section's world origin (`coord * 16`).
///
/// `translucent_order` indexes the original packed quad array and covers
/// the union of `Layer::Translucent` + water quads (the sort the world
/// produced); a non-matching entry falls both streams back to mesh
/// order, preserving the pre-change semantics.
///
/// [`FluidSurface::Vanilla`] sends water quads down the translucent stream
/// instead, so they render through `terrain_translucent_fs`; the decoded water
/// stream then stays empty and the stylised pass draws nothing.
pub fn section_geometry(
    packed: &[PackedVertex],
    translucent_order: &[u32],
    origin_blocks: [f32; 3],
    fluid_surface: FluidSurface,
) -> LiveSectionGeometry {
    let water_pass = fluid_surface.uses_water_pass();
    let mut out = LiveSectionGeometry::default();
    let mut translucent = Vec::new();
    let mut water_quads = Vec::new();
    for quad in packed.as_chunks::<4>().0 {
        let (layer, fluid) = packed_layer_fluid(quad[0].attributes);
        if layer == 3 && fluid == 1 {
            if water_pass {
                water_quads.push(quad.as_slice());
            } else {
                translucent.push(quad.as_slice());
            }
        } else if layer == 2 {
            translucent.push(quad.as_slice());
        } else {
            let base = out.opaque.len() as u32;
            append_live_quad(&mut out.opaque, &mut out.opaque_indices, quad);
            if layer == 1 {
                // Cutout stays in the opaque stream for the color pass;
                // a parallel index list feeds the alpha-test shadow
                // caster without duplicating vertex data.
                out.cutout_indices
                    .extend([0u32, 1, 2, 0, 2, 3].map(|c| base + c));
            }
        }
    }
    // The world sort refers to the original packed quad indices and
    // interleaves translucent and water quads — re-apply it to both
    // streams so back-to-front ordering survives the split.
    let mut ordered_translucent = Vec::new();
    let mut ordered_water = Vec::new();
    let mut seen = HashSet::new();
    for &idx in translucent_order {
        let index = idx as usize;
        let quad = packed.get(index.saturating_mul(4)..index.saturating_mul(4).saturating_add(4));
        let Some(quad) = quad else {
            ordered_translucent.clear();
            ordered_water.clear();
            break;
        };
        let (layer, fluid) = packed_layer_fluid(quad[0].attributes);
        if !seen.insert(index) {
            ordered_translucent.clear();
            ordered_water.clear();
            break;
        }
        if layer == 3 && fluid == 1 {
            if water_pass {
                ordered_water.push(quad);
            } else {
                ordered_translucent.push(quad);
            }
        } else if layer == 2 {
            ordered_translucent.push(quad);
        } else {
            ordered_translucent.clear();
            ordered_water.clear();
            break;
        }
    }
    if ordered_translucent.len() != translucent.len() || ordered_water.len() != water_quads.len() {
        ordered_translucent = translucent;
        ordered_water = water_quads;
    }
    for quad in ordered_translucent {
        append_live_quad(&mut out.translucent, &mut out.translucent_indices, quad);
    }
    for quad in ordered_water {
        let base = out.water.len() as u32;
        out.water.extend(
            quad.iter()
                .map(|vertex| decode_water_vertex(vertex, origin_blocks)),
        );
        let corners = if quad[0].attributes & (1 << 17) == 0 {
            [0, 1, 2, 0, 2, 3]
        } else {
            [0, 1, 3, 1, 2, 3]
        };
        out.water_indices.extend(corners.map(|c| base + c));
    }
    out
}

struct LiveTerrainSection {
    /// Content digest + quad count of the uploaded packed mesh. The
    /// mesh's CPU copy is released right after install, so dedup and the
    /// order sweep compare digests instead of bytes.
    packed_digest: u64,
    packed_quads: u32,
    /// Digest + length of the uploaded translucent order — the camera
    /// re-sort sweep detects a changed order without retaining it.
    order_digest: u64,
    order_len: u32,
    /// Hi-Z occluder stream: the packed `position` word of every opaque
    /// quad vertex, extracted at install. It is all the splat worker
    /// ever read, so the mesh copy no longer stays resident for Hi-Z.
    hiz_positions: Arc<[u32]>,
    /// `(first_quad, quad_count)` per direction bucket inside
    /// `hiz_positions` (quad units); `None` splats the whole stream.
    hiz_ranges: Option<[(u32, u32); DIRECTION_BUCKETS]>,
    /// Translucent+water quads in packed order, and each quad's index in
    /// the original packed stream — the only CPU data an order-only
    /// re-sort rebuild needs once the full mesh copy is released.
    tail: Arc<[PackedVertex]>,
    tail_indices: Arc<[u32]>,
    /// Per-section geometry streams. Opaque buffers are the shared dummy
    /// pair when `arena` routes the section into a region arena.
    terrain: TerrainBuffers,
    /// Logical opaque index count regardless of where the indices live —
    /// the visibility/cull gate needs this even for arena-resident
    /// sections whose per-section opaque buffers are empty.
    opaque_index_total: u32,
    /// Per-bucket `(first, count)` spans of the section-local opaque index
    /// stream; `Some` whenever the world published [`DirectionBuckets`],
    /// so the per-section fallback path can bucket-cull too.
    opaque_bucket_ranges: Option<[(u32, u32); DIRECTION_BUCKETS]>,
    /// Containing region origin when the opaque stream lives in
    /// [`GpuRenderer::region_arenas`].
    arena: Option<[i32; 3]>,
    _uniform: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

impl LiveTerrainSection {
    /// Whether the resident upload already holds exactly this content —
    /// digest compare because the payload itself was released post-upload.
    fn matches_upload(
        &self,
        packed_digest: u64,
        packed_len: usize,
        order_digest: u64,
        order_len: usize,
    ) -> bool {
        self.packed_digest == packed_digest
            && self.packed_quads as usize == packed_len / 4
            && self.order_digest == order_digest
            && self.order_len as usize == order_len
    }
}

/// CPU-side record of a section mesh queued for GPU upload. The render
/// loop's [`ChunkUploadBudget`] admits a bounded number per frame; the
/// packed payload is cloned once at queue time so the `WorldState` borrow
/// ends before the deferred GPU work runs.
struct PendingSectionUpload {
    packed: Arc<[PackedVertex]>,
    packed_digest: u64,
    order: Arc<[u32]>,
    /// Direction buckets mirrored at queue time — they decide whether the
    /// admitted section routes into a region arena or per-section buffers.
    buckets: Option<DirectionBuckets>,
    /// Estimated GPU payload bytes charged against the budget.
    upload_bytes: usize,
    /// Estimated upload-side CPU cost in microseconds.
    cost_us: u64,
}

impl PendingSectionUpload {
    fn new(
        packed: Arc<[PackedVertex]>,
        packed_digest: u64,
        order: Arc<[u32]>,
        buckets: Option<DirectionBuckets>,
    ) -> Self {
        // `section_geometry` emits at most one output vertex per packed
        // vertex (12 B compact each) and six u32 indices per quad (~6 B
        // per packed vertex); the slack covers the section
        // uniform/bind-group work.
        let upload_bytes = packed.len() * (REGION_VERTEX_BYTES + 6) + 256;
        let cost_us = 32 + upload_bytes as u64 / 256;
        Self {
            packed,
            packed_digest,
            order,
            buckets,
            upload_bytes,
            cost_us,
        }
    }

    fn matches(&self, packed: &[PackedVertex], packed_digest: u64, order: &[u32]) -> bool {
        self.packed_digest == packed_digest
            && self.packed.as_ref() == packed
            && self.order.as_ref() == order
    }
}

const SHAPED_TERRAIN_ID_BASE: u64 = 1u64 << 63;

fn zigzag21(value: i32) -> u64 {
    (((value << 1) ^ (value >> 31)) as u32 as u64) & 0x1f_ffff
}

fn shaped_terrain_entry_id(coord: SectionCoord, translucent: bool) -> u64 {
    let x = zigzag21(coord.0);
    let z = zigzag21(coord.2);
    let y = (((coord.1 << 1) ^ (coord.1 >> 31)) as u32 as u64) & 0xffff;
    SHAPED_TERRAIN_ID_BASE | (x << 37) | (z << 16) | (y << 1) | u64::from(translucent)
}

fn shaped_section_transform(coord: SectionCoord) -> SubWorldTransform {
    SubWorldTransform {
        position: [
            coord.0 as f32 * 16.0,
            coord.1 as f32 * 16.0,
            coord.2 as f32 * 16.0,
        ],
        ..SubWorldTransform::IDENTITY
    }
}

fn shaped_entry_coord(entry: &crate::subworld_render::GpuSubWorldEntry) -> SectionCoord {
    SectionCoord(
        (entry.transform.position[0] / 16.0).floor() as i32,
        (entry.transform.position[1] / 16.0).floor() as i32,
        (entry.transform.position[2] / 16.0).floor() as i32,
    )
}

/// The dominant axis of `normal` as a `Direction` index in the atlas
/// face-slot order (Down, Up, North, South, West, East).
///
/// Audit LGHT-5 (still open): vanilla takes the face shade from the quad's
/// declared `Direction` (`BakedQuad.getDirection`) rather than from
/// geometry, but the baked-face stream carries no direction, so the axis
/// pick stays until that finding is taken.
fn dominant_face_direction(normal: [f32; 3]) -> u32 {
    let abs = [normal[0].abs(), normal[1].abs(), normal[2].abs()];
    if abs[1] >= abs[0] && abs[1] >= abs[2] {
        if normal[1] >= 0.0 {
            1 // Up
        } else {
            0 // Down
        }
    } else if abs[2] >= abs[0] {
        2 // North (South shares the `0.8` entry)
    } else {
        4 // West (East shares the `0.6` entry)
    }
}

fn face_shade_for_normal(normal: [f32; 3], shaded: bool, constant_ambient_light: bool) -> f32 {
    crate::subworld_render::vanilla_face_shade(
        dominant_face_direction(normal),
        shaded,
        constant_ambient_light,
    )
}

fn registry_tint_linear(tint: u32) -> [f32; 3] {
    SrgbRgb8::from_packed_rgb(tint).to_linear().0
}

fn quad_normal(positions: &[[f32; 3]; 4]) -> [f32; 3] {
    let a = [
        positions[1][0] - positions[0][0],
        positions[1][1] - positions[0][1],
        positions[1][2] - positions[0][2],
    ];
    let b = [
        positions[3][0] - positions[0][0],
        positions[3][1] - positions[0][1],
        positions[3][2] - positions[0][2],
    ];
    let n = [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if len.is_finite() && len > 1.0e-12 {
        [n[0] / len, n[1] / len, n[2] / len]
    } else {
        [0.0, 1.0, 0.0]
    }
}

#[derive(Default)]
struct ShapedTerrainGeometry {
    opaque_vertices: Vec<TerrainVertex>,
    opaque_indices: Vec<u32>,
    translucent_vertices: Vec<TerrainVertex>,
    translucent_indices: Vec<u32>,
}

impl ShapedTerrainGeometry {
    fn is_empty(&self) -> bool {
        self.opaque_indices.is_empty() && self.translucent_indices.is_empty()
    }

    fn push_vertex(
        &mut self,
        translucent: bool,
        position: [f32; 3],
        normal: [f32; 3],
        albedo: [f32; 3],
        uv: [f32; 2],
        atlas_index: u32,
        light: (u8, u8),
    ) -> u32 {
        let (vertices, _) = if translucent {
            (
                &mut self.translucent_vertices,
                &mut self.translucent_indices,
            )
        } else {
            (&mut self.opaque_vertices, &mut self.opaque_indices)
        };
        let index = vertices.len() as u32;
        let mut vertex = TerrainVertex::new(position, normal, albedo, uv, atlas_index);
        // Raw `(block, sky)` nibbles: the lit fragment samples the 16x16
        // light map with them, so sky darkness, gamma and the dimension
        // ambient floor reach terrain without re-meshing the section.
        vertex.set_world_light(light.0, light.1);
        vertices.push(vertex);
        index
    }

    fn push_indices(&mut self, translucent: bool, base: u32, corners: [u8; 6]) {
        let indices = if translucent {
            &mut self.translucent_indices
        } else {
            &mut self.opaque_indices
        };
        indices.extend(corners.map(|corner| base + u32::from(corner)));
    }
}

fn append_baked_face(
    geometry: &mut ShapedTerrainGeometry,
    face: &BakedTerrainFace,
    atlas_index: impl Fn(&str) -> Option<u32>,
    uv_shrink: f32,
    constant_ambient_light: bool,
) {
    let translucent = face.layer == Layer::Translucent;
    let normal = face.quad.normal;
    // Directional shade only: the light-level response belongs to the
    // vertex stage's light map sample from this vertex's raw
    // `(block, sky)` pair.
    let shade = face_shade_for_normal(normal, face.quad.shade, constant_ambient_light);
    let tile = face
        .biome_tint
        .map(registry_tint_linear)
        .unwrap_or([1.0, 1.0, 1.0]);
    let sprite = atlas_index(face.quad.texture.as_str()).unwrap_or(u32::MAX);
    let base = (if translucent {
        geometry.translucent_vertices.len()
    } else {
        geometry.opaque_vertices.len()
    }) as u32;
    let mut uvs = [[0.0f32; 2]; 4];
    for (corner, uv) in uvs.iter_mut().enumerate() {
        *uv = [
            face.quad.uv[corner][0] / 16.0,
            face.quad.uv[corner][1] / 16.0,
        ];
    }
    if uv_shrink > 0.0 {
        // Vanilla `FaceBakery.bakeQuad` lerps every corner toward the face's
        // UV-rectangle centre by `TextureAtlasSprite.uvShrinkRatio()`
        // (`4 / atlasSide`) at bake time. The four corners are a permutation
        // of the rectangle's corners, so their mean *is* that centre.
        let centre = [
            uvs.iter().map(|uv| uv[0]).sum::<f32>() / 4.0,
            uvs.iter().map(|uv| uv[1]).sum::<f32>() / 4.0,
        ];
        for uv in &mut uvs {
            uv[0] = centre[0] + (uv[0] - centre[0]) * (1.0 - uv_shrink);
            uv[1] = centre[1] + (uv[1] - centre[1]) * (1.0 - uv_shrink);
        }
    }
    for corner in 0..4 {
        // Vanilla `AmbientOcclusionFace.calculate` folds the directional shade
        // into the corner colour and `putBulkData` multiplies it in
        // per-vertex, so the AO step belongs in this corner's albedo next to
        // the face shade — the 32-byte vertex record has no spare lane.
        let brightness = ao_brightness(face.ao[corner]);
        let factor = shade * brightness;
        let albedo = [
            (tile[0] * factor).min(1.0),
            (tile[1] * factor).min(1.0),
            (tile[2] * factor).min(1.0),
        ];
        let light = face.light[corner];
        geometry.push_vertex(
            translucent,
            face.quad.positions[corner],
            normal,
            albedo,
            uvs[corner],
            sprite,
            (light.block(), light.sky()),
        );
    }
    geometry.push_indices(translucent, base, [0, 1, 2, 0, 2, 3]);
}

// The GPU face table spends the top two bits on per-block material state and
// the low 30 on the sprite index: bit 31 suppresses biome tint, bit 30 selects
// vanilla `RenderType.cutoutMipped()` alpha testing (leaves only — see
// [`megu_client::world::is_cutout_mipped_block`]).
const UNTINTED_FACE: u32 = 1 << 31;
const CUTOUT_MIPPED_FACE: u32 = 1 << 30;
const SPRITE_INDEX_MASK: u32 = CUTOUT_MIPPED_FACE - 1;
const NO_FACE_SPRITE: u32 = SPRITE_INDEX_MASK;

/// Vanilla `FaceBakery.bakeQuad`'s UV inset for a full-sprite face of `atlas_side`
/// texels: every corner is lerped toward the face centre by
/// `TextureAtlasSprite.uvShrinkRatio()` = `4 / atlasSide`. Audit TM-3.
#[cfg(test)]
#[test]
fn baked_face_uvs_shrink_toward_the_face_centre_like_vanilla() {
    let face = BakedTerrainFace {
        quad: megu_client_mesh::BakedModelQuad {
            positions: [
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 1.0],
                [0.0, 0.0, 1.0],
            ],
            normal: [0.0, 1.0, 0.0],
            texture: "minecraft:block/stone".to_string(),
            uv: [[0.0, 0.0], [16.0, 0.0], [16.0, 16.0], [0.0, 16.0]],
            cullface: None,
            tintindex: -1,
            shade: true,
        },
        state_id: 1,
        layer: Layer::Opaque,
        light: [megu_client_mesh::Light::new(15, 15); 4],
        ao: [megu_client_mesh::AO_LEVEL_OPEN; 4],
        biome_tint: None,
        ambient_occlusion: true,
    };
    let uvs_for = |uv_shrink: f32| {
        let mut geometry = ShapedTerrainGeometry::default();
        append_baked_face(&mut geometry, &face, |_| Some(0), uv_shrink, false);
        geometry
            .opaque_vertices
            .iter()
            .map(|v| v.uv)
            .collect::<Vec<_>>()
    };

    // No atlas → no inset (the untextured fallback path).
    for uv in uvs_for(0.0) {
        assert!(uv == [0.0, 0.0] || uv == [1.0, 0.0] || uv == [1.0, 1.0] || uv == [0.0, 1.0]);
    }

    // A 2048-texel atlas shrinks 4/2048 toward the centre, i.e. half of that
    // per side: far below one 16-texel sprite texel, exactly as in vanilla.
    let shrink = 4.0 / 2048.0;
    let edge = shrink / 2.0;
    let uvs = uvs_for(shrink);
    let expected = [
        [edge, edge],
        [1.0 - edge, edge],
        [1.0 - edge, 1.0 - edge],
        [edge, 1.0 - edge],
    ];
    for (uv, want) in uvs.iter().zip(expected.iter()) {
        assert!((uv[0] - want[0]).abs() < 1e-6, "{uv:?} vs {want:?}");
        assert!((uv[1] - want[1]).abs() < 1e-6, "{uv:?} vs {want:?}");
    }
    assert!(edge > 0.0 && edge < 1.0 / 16.0);
}

/// Audits TM-2/LGHT-1: a baked face whose four corners differ keeps four
/// different lights and four different AO brightnesses all the way into the
/// vertex record the shader consumes — the light in the flags byte, the
/// brightness in the albedo (Vanilla `putBulkData` multiplies the shade into
/// the per-vertex colour).
#[cfg(test)]
#[test]
fn baked_face_packs_per_corner_light_and_ao_into_each_vertex() {
    let face = BakedTerrainFace {
        quad: megu_client_mesh::BakedModelQuad {
            positions: [
                [0.0, 1.0, 1.0],
                [1.0, 1.0, 1.0],
                [1.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
            ],
            normal: [0.0, 1.0, 0.0],
            texture: "minecraft:block/oak_planks".to_string(),
            uv: [[0.0, 0.0], [16.0, 0.0], [16.0, 16.0], [0.0, 16.0]],
            cullface: None,
            tintindex: -1,
            shade: true,
        },
        state_id: 2,
        layer: Layer::Opaque,
        light: [
            megu_client_mesh::Light::new(0, 15),
            megu_client_mesh::Light::new(0, 7),
            megu_client_mesh::Light::new(6, 0),
            megu_client_mesh::Light::new(15, 0),
        ],
        ao: [0, 1, 3, 4],
        biome_tint: None,
        ambient_occlusion: true,
    };
    let mut geometry = ShapedTerrainGeometry::default();
    append_baked_face(&mut geometry, &face, |_| Some(3), 0.0, false);
    let vertices = &geometry.opaque_vertices;
    assert_eq!(vertices.len(), 4);
    assert_eq!(
        vertices.iter().map(|v| v.world_light()).collect::<Vec<_>>(),
        [(0, 15), (0, 7), (6, 0), (15, 0)],
        "every corner samples its own light map texel"
    );
    // The `up` face shade is 1.0, so each corner's albedo is its AO step:
    // 1.0, 0.8, 0.4 and Vanilla's darkest 0.2.
    for (vertex, want) in vertices.iter().zip([1.0f32, 0.8, 0.4, 0.2]) {
        let albedo = vertex.albedo()[0];
        assert!((albedo - want).abs() <= 1.0 / 255.0, "{albedo} vs {want}");
    }
    // The 8-bit packing keeps all four apart: neither the flags byte nor the
    // colour collapses two corners onto one record.
    let packed: std::collections::BTreeSet<u32> =
        vertices.iter().map(|v| v.packed_albedo).collect();
    assert_eq!(packed.len(), 4);
}

/// Vanilla tints only the `UP` face of a grass block; the sides and bottom
/// carry the untinted `grass_block_side` texture and drop the biome tint.
pub(crate) const FACE_TINT_GRASS_TOP: u8 = 1 << 0;

/// Vanilla `RenderType.cutoutMipped()`: the block's fragments alpha-test at
/// `0.5` instead of `0.1` (`rendertype_cutout_mipped.fsh` vs
/// `rendertype_cutout.fsh`). `ItemBlockRenderTypes.getChunkRenderType` resolves
/// it from `LeavesBlock` alone — see
/// [`megu_client::world::is_cutout_mipped_block`].
pub(crate) const FACE_CUTOUT_MIPPED: u8 = 1 << 1;

fn face_tint_mask(flags: u8, direction: Direction) -> u32 {
    if flags & FACE_TINT_GRASS_TOP != 0 && direction != Direction::Up {
        UNTINTED_FACE
    } else {
        0
    }
}

fn face_cutout_mipped_mask(flags: u8) -> u32 {
    if flags & FACE_CUTOUT_MIPPED != 0 {
        CUTOUT_MIPPED_FACE
    } else {
        0
    }
}

fn append_unpacked_quad(
    geometry: &mut ShapedTerrainGeometry,
    quad: &Quad,
    face_material: impl Fn(u32, Direction) -> u32,
    constant_ambient_light: bool,
) {
    let translucent = quad.layer == Layer::Translucent;
    let normal = quad_normal(&quad.positions);
    let (u_axis, v_axis) = match quad.direction as u8 {
        0 | 1 => (0, 2),
        2 | 3 => (0, 1),
        _ => (2, 1),
    };
    let shade = face_shade_for_normal(normal, true, constant_ambient_light);
    let material = face_material(quad.state_id, quad.direction);
    let tint = if quad.tint != 0 && material & UNTINTED_FACE == 0 {
        registry_tint_linear(quad.tint)
    } else {
        [1.0, 1.0, 1.0]
    };
    let sprite = material & SPRITE_INDEX_MASK;
    let sprite = if sprite == NO_FACE_SPRITE {
        u32::MAX
    } else {
        sprite
    };
    let base = (if translucent {
        geometry.translucent_vertices.len()
    } else {
        geometry.opaque_vertices.len()
    }) as u32;
    const AO_SHADE: [f32; 4] = [0.4, 0.6, 0.8, 1.0];
    for corner in 0..4 {
        let ao = AO_SHADE[usize::from(quad.ao[corner].min(3))];
        let factor = shade * ao;
        let albedo = [
            (tint[0] * factor).min(1.0),
            (tint[1] * factor).min(1.0),
            (tint[2] * factor).min(1.0),
        ];
        let position = quad.positions[corner];
        geometry.push_vertex(
            translucent,
            position,
            normal,
            albedo,
            [position[u_axis], position[v_axis]],
            sprite,
            (quad.block_light[corner], quad.sky_light[corner]),
        );
    }
    geometry.push_indices(translucent, base, quad.indices());
}

/// Apply a drained [`ExternalSectionsDelta`] to a renderer-side
/// `external_sections` mirror: `cleared` first, then removals, then
/// upserts cloned out of the live map. Only touched coords clone —
/// steady frames reach this path never (the revision gate skips them).
pub fn apply_external_sections_delta(
    target: &mut BTreeMap<SectionCoord, ExternalSectionMesh>,
    delta: &ExternalSectionsDelta,
    source: &BTreeMap<SectionCoord, ExternalSectionMesh>,
) {
    if delta.cleared {
        target.clear();
    }
    for coord in &delta.removals {
        target.remove(coord);
    }
    for coord in &delta.upserts {
        if let Some(mesh) = source.get(coord) {
            target.insert(*coord, mesh.clone());
        }
    }
}

/// A section upload payload produced outside `WorldState::packed_meshes`
/// — the off-thread `MeshJob::SectionMesh` lane (opaque-bucketed packed
/// stream + translucent tail) and the priority-0 same-frame lane share
/// this shape. The renderer treats entries as authoritative for their
/// coord until `WorldState` publishes the section itself; the packed
/// layout is what [`section_geometry`] consumes regardless of provenance.
#[derive(Clone)]
pub struct ExternalSectionMesh {
    /// Packed 16-byte vertices: opaque quads first (already
    /// diagonal-normalized for the shared index buffer), then the
    /// translucent/water tail [`Self::order`] indexes into.
    pub packed: Arc<[PackedVertex]>,
    /// Back-to-front translucent order into `packed` quad indices.
    pub order: Arc<[u32]>,
    /// Opaque-quad direction buckets over `packed`'s opaque head, when
    /// the producer grouped them (`Some` for both live producers).
    pub buckets: Option<DirectionBuckets>,
    /// Content digest used for pending-upload dedup; produced by the
    /// lane's own hasher (the world digest map has no entry for
    /// externally-meshed sections).
    pub digest: u64,
    /// `SectionMeshLane` content epoch at build time — the session drops
    /// the entry as soon as another dirty mark lands on the section, so
    /// the renderer can trust the snapshot it receives.
    pub content_epoch: u64,
    /// `WorldState::section_mesh_revision` at build time — the session
    /// drops the entry once the world publishes its own (newer)
    /// artifacts, handing residency back to the world payload.
    pub world_revision: u64,
    /// Quad count of `packed`, kept after the CPU payload is released so
    /// resident dedup and telemetry still know the stream size.
    pub packed_quads: u32,
    /// Digest + length of `order`, kept after release for the same
    /// reason.
    pub order_digest: u64,
    pub order_len: u32,
    /// `packed`/`order` were dropped after their GPU upload completed —
    /// the payload can always be re-meshed from chunk data, and requeue
    /// paths must check this flag before reading either field.
    pub cpu_released: bool,
}

impl ExternalSectionMesh {
    /// Drop the CPU vertex/order copies once their GPU upload finished;
    /// returns the freed byte count for telemetry.
    pub fn release_cpu_payload(&mut self) -> usize {
        if self.cpu_released {
            return 0;
        }
        let freed = self.packed.len() * std::mem::size_of::<PackedVertex>()
            + self.order.len() * std::mem::size_of::<u32>();
        self.packed = Arc::from([]);
        self.order = Arc::from([]);
        self.cpu_released = true;
        freed
    }
}

/// Floor check for an [`ExternalSectionMesh`] entry inside the renderer:
/// the section's voxels are still loaded. Freshness against world
/// publishes and re-dirtied content is the producer lane's job —
/// `LiveSession` prunes `external_sections` by `content_epoch` +
/// `world_revision` every poll before the window copies the map in.
pub fn external_section_valid(world: &WorldState, coord: SectionCoord) -> bool {
    world.mesh_cache.section(coord).is_some()
}

/// Content digest of an externally-produced packed stream — the same
/// `DefaultHasher` field order `WorldState`'s `packed_vertices_digest`
/// uses, so identical payloads hash identically regardless of producer.
pub fn external_packed_digest(vertices: &[PackedVertex]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for vertex in vertices {
        vertex.position.hash(&mut hasher);
        vertex.state_id.hash(&mut hasher);
        vertex.attributes.hash(&mut hasher);
        vertex.tint.hash(&mut hasher);
    }
    hasher.finish()
}

/// Digest of a translucent order stream — the same `DefaultHasher`
/// discipline [`external_packed_digest`] uses, so resident order state
/// lives as `digest + len` once the CPU copy is released post-upload.
pub fn translucent_order_digest(order: &[u32]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for index in order {
        index.hash(&mut hasher);
    }
    hasher.finish()
}

/// Retained translucent+water quads in packed order plus each quad's
/// index in the original packed stream — the only CPU data an order-only
/// re-sort rebuild needs once the full mesh copy is released.
fn build_translucent_tail(packed: &[PackedVertex]) -> (Vec<PackedVertex>, Vec<u32>) {
    let mut tail = Vec::new();
    let mut indices = Vec::new();
    for (quad_index, quad) in packed.as_chunks::<4>().0.iter().enumerate() {
        let (layer, fluid) = packed_layer_fluid(quad[0].attributes);
        if layer == 2 || (layer == 3 && fluid == 1) {
            indices.push(quad_index as u32);
            tail.extend_from_slice(quad);
        }
    }
    (tail, indices)
}

/// Translucent + water streams rebuilt for a new camera sort order from
/// the retained tail — `section_geometry`'s second half with the full
/// packed mesh no longer needed. `order` indexes the original packed
/// quad stream; `tail_indices` maps each index to its retained quad.
/// Any index miss, duplicate, or coverage mismatch falls back to the
/// stored tail order — the same mesh-order fallback `section_geometry`
/// applies. `None` when the section never had a translucent tail.
struct TailStreams {
    translucent: Vec<PackedVertex>,
    translucent_indices: Vec<u32>,
    water: Vec<WaterVertex>,
    water_indices: Vec<u32>,
}

fn reorder_tail_streams(
    tail: &[PackedVertex],
    tail_indices: &[u32],
    order: &[u32],
    origin_blocks: [f32; 3],
    fluid_surface: FluidSurface,
) -> Option<TailStreams> {
    let water_pass = fluid_surface.uses_water_pass();
    if tail.is_empty() {
        return None;
    }
    let position_of: HashMap<u32, usize> = tail_indices
        .iter()
        .copied()
        .enumerate()
        .map(|(slot, index)| (index, slot))
        .collect();
    let mut ordered: Vec<&[PackedVertex]> = Vec::with_capacity(order.len());
    let mut seen = HashSet::new();
    let mut valid = true;
    for &index in order {
        match position_of.get(&index) {
            Some(&slot) if seen.insert(index) => {
                ordered.push(&tail[slot * 4..slot * 4 + 4]);
            }
            _ => {
                valid = false;
                break;
            }
        }
    }
    if !valid || ordered.len() != tail_indices.len() {
        ordered = tail
            .as_chunks::<4>()
            .0
            .iter()
            .map(|quad| quad.as_slice())
            .collect();
    }
    let mut out = TailStreams {
        translucent: Vec::new(),
        translucent_indices: Vec::new(),
        water: Vec::new(),
        water_indices: Vec::new(),
    };
    for quad in ordered {
        let (layer, fluid) = packed_layer_fluid(quad[0].attributes);
        if layer == 3 && fluid == 1 {
            if !water_pass {
                append_live_quad(&mut out.translucent, &mut out.translucent_indices, quad);
                continue;
            }
            let base = out.water.len() as u32;
            out.water.extend(
                quad.iter()
                    .map(|vertex| decode_water_vertex(vertex, origin_blocks)),
            );
            let corners = if quad[0].attributes & (1 << 17) == 0 {
                [0, 1, 2, 0, 2, 3]
            } else {
                [0, 1, 3, 1, 2, 3]
            };
            out.water_indices.extend(corners.map(|c| base + c));
        } else if layer == 2 {
            append_live_quad(&mut out.translucent, &mut out.translucent_indices, quad);
        }
    }
    Some(out)
}

/// Speculative `section_geometry` output produced by the mesh worker pool
/// for a still-pending upload. Matched back to the queue entry by
/// `Arc` pointer identity so a superseded mesh never installs stale
/// geometry.
struct CompletedSectionGeometry {
    packed: Arc<[PackedVertex]>,
    geometry: LiveSectionGeometry,
    opaque_bucket_ranges: Option<[(u32, u32); DIRECTION_BUCKETS]>,
    /// Water tier the worker built this geometry for.
    fluid_surface: FluidSurface,
}

/// One section's contribution to a [`RegionArena`]: where its repacked
/// vertices sit in the shared vertex arena plus the section-local opaque
/// index spans per direction bucket. No index data is retained — the
/// canonical [`QUAD_INDEX_PATTERN`] stream maps every quad positionally.
/// `Copy` lets the GPU-indirect repack stage `(coord, slot)` tuples in a
/// retained scratch `Vec` instead of re-collecting map borrows per miss
/// (AUDIT-2 H6).
#[derive(Clone, Copy)]
struct ArenaSlot {
    /// First vertex of the section inside the arena's vertex buffer.
    vertex_offset: u32,
    /// Vertices this slot occupies in the vertex buffer.
    vertex_count: u32,
    /// `(first, count)` of each bucket inside the section's local opaque
    /// index stream; the shared index buffer keeps these exact ranges —
    /// a slot's global span is `vertex_offset / 4 * 6 + (first, count)`.
    bucket_ranges: [(u32, u32); DIRECTION_BUCKETS],
}

/// A contiguous `(coord, index range)` record in one direction bucket of
/// a [`RegionArena`], expressed in *shared* quad-index space
/// ([`GpuRenderer::shared_quad_index_buffer`]); kept records sharing a
/// fade value merge into a single `draw_indexed` call at encode time.
struct ArenaDrawRecord {
    coord: SectionCoord,
    /// First index inside the shared quad index buffer.
    start: u32,
    /// End index inside the shared quad index buffer (exclusive).
    end: u32,
}

/// Shared vertex arena over one 8x4x8-section region (the
/// [`RenderRegions`] grid): 12-byte `CompactVoxelVertex` streams upload
/// into one vertex buffer through the persistent [`UploadStagingRing`] as
/// slot-range DMA copies (no CPU-side vertex copy is retained), and the
/// single global shared quad index buffer serves every direction-bucket
/// draw positionally — no per-region index buffer, index rebuild, or
/// index upload exists at all.
struct RegionArena {
    /// Vertices appended past the free list (the arena's high-water
    /// vertex count; holes live in `vertex_free`).
    vertex_high_water: u32,
    /// First-fit free list of `(offset, len)` vertex holes, coalesced —
    /// the same discipline `client-port`'s arena uses.
    vertex_free: Vec<(u32, u32)>,
    /// Resident sections in deterministic order.
    slots: BTreeMap<SectionCoord, ArenaSlot>,
    /// Serialized `(byte_offset, bytes)` vertex payloads staged by
    /// [`Self::insert`], keyed by coord so a superseded or removed slot
    /// drops its staged write. Entries present here are *not yet on the
    /// GPU*: their slots emit no draw records until the per-frame DMA cap
    /// admits the payload.
    pending_vertex_writes: BTreeMap<SectionCoord, (u64, Vec<u8>)>,
    /// Highest vertex offset whose bytes have reached `vertex_buffer`
    /// (the growth copy preserves exactly this committed prefix).
    flushed_vertex_len: u32,
    /// Per-bucket `(coord, start, end)` draw records in shared-index
    /// space, covering only slots whose vertex bytes are GPU-resident.
    bucket_records: [Vec<ArenaDrawRecord>; DIRECTION_BUCKETS],
    /// Vertex buffer contents changed since the last GPU write.
    vertex_dirty: bool,
    /// Slots or staged writes changed since the last record rebuild.
    index_dirty: bool,
    vertex_buffer: wgpu::Buffer,
    vertex_capacity: usize,
    /// Frames the arena stayed empty; the idle-slab reclaim grace in the
    /// active [`TransferTopologyBudget`] retires it.
    empty_frames: u32,
    /// `section` uniform holding the region-minimum world origin.
    _uniform: wgpu::Buffer,
    /// `{frame_ubo, region uniform}` on the shared frame layout — serves
    /// the simple, composite, and shadow-caster pipelines alike.
    bind_group: wgpu::BindGroup,
}

impl RegionArena {
    fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame_layout: &wgpu::BindGroupLayout,
        frame_ubo: &wgpu::Buffer,
        origin: [i32; 3],
    ) -> Self {
        let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("region-arena-vertices"),
            size: 64,
            usage: wgpu::BufferUsages::VERTEX
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("region-arena-uniform"),
            size: std::mem::size_of::<SectionUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(
            &uniform,
            0,
            bytemuck::bytes_of(&SectionUniforms {
                origin: [
                    origin[0] as f32 * EDGE as f32,
                    origin[1] as f32 * EDGE as f32,
                    origin[2] as f32 * EDGE as f32,
                ],
                _pad0: 0.0,
                biome_tint: [1.0; 3],
                biome_tint_strength: 0.0,
                origin_i: [
                    origin[0] * EDGE as i32,
                    origin[1] * EDGE as i32,
                    origin[2] * EDGE as i32,
                ],
                _pad_origin_i: 0,
            }),
        );
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("region-arena-bind-group"),
            layout: frame_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: frame_ubo.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: uniform.as_entire_binding(),
                },
            ],
        });
        Self {
            vertex_high_water: 0,
            vertex_free: Vec::new(),
            slots: BTreeMap::new(),
            pending_vertex_writes: BTreeMap::new(),
            flushed_vertex_len: 0,
            bucket_records: Default::default(),
            vertex_dirty: false,
            index_dirty: false,
            vertex_buffer,
            vertex_capacity: 0,
            empty_frames: 0,
            _uniform: uniform,
            bind_group,
        }
    }

    /// Shared-index offset where the arena's quad `0` lives: the shared
    /// buffer's index `i` references vertex `i / 6 * 4 + pat[i % 6]`, so
    /// the arena occupies `0 .. index_extent()` of the shared stream.
    fn index_extent(&self) -> u32 {
        self.vertex_high_water / 4 * 6
    }

    /// Whether the committed record set is empty — every slot either
    /// absent or still waiting on the DMA cap.
    fn draw_empty(&self) -> bool {
        self.bucket_records.iter().all(|records| records.is_empty())
    }

    /// Free `offset..offset+len` back into the first-fit list.
    fn release_vertices(&mut self, offset: u32, len: u32) {
        if len == 0 {
            return;
        }
        self.vertex_free.push((offset, len));
        self.vertex_free.sort_unstable();
        // Coalesce adjacent holes so large slabs stay findable.
        let mut merged: Vec<(u32, u32)> = Vec::with_capacity(self.vertex_free.len());
        for &(off, l) in &self.vertex_free {
            match merged.last_mut() {
                Some((mo, ml)) if *mo + *ml == off => *ml += l,
                _ => merged.push((off, l)),
            }
        }
        self.vertex_free = merged;
    }

    /// First-fit allocation of `len` vertices, appending at the end when no
    /// hole is big enough. Returns the slot's vertex offset.
    fn alloc_vertices(&mut self, len: u32) -> u32 {
        if let Some(index) = self
            .vertex_free
            .iter()
            .position(|&(_, hole_len)| hole_len >= len)
        {
            let (offset, hole_len) = self.vertex_free.remove(index);
            if hole_len > len {
                self.vertex_free.push((offset + len, hole_len - len));
            }
            return offset;
        }
        let offset = self.vertex_high_water;
        self.vertex_high_water += len;
        offset
    }

    /// Insert or replace `coord`'s opaque stream: the 12-byte
    /// `CompactVoxelVertex` payload serializes straight into a staged
    /// partial write at the slot's byte offset. The section-in-region
    /// word rides in compact-attribute bits 20-27 — quad extents and
    /// the corner index are dead on the GPU since the slot draws through
    /// the shared quad index buffer (`COMPACT_VERTEX_WGSL_UNPACK_REGION`
    /// lifts them back into `attributes` bits 24-31). A quad outside the
    /// compact section-local domain stages as four zeroed vertices — a
    /// degenerate, invisible quad — rather than truncating bits the
    /// format cannot express; returns how many quads fell outside.
    fn insert(
        &mut self,
        coord: SectionCoord,
        vertices: &[PackedVertex],
        section_word: u32,
        bucket_ranges: [(u32, u32); DIRECTION_BUCKETS],
    ) -> u64 {
        if let Some(old) = self.slots.remove(&coord) {
            self.release_vertices(old.vertex_offset, old.vertex_count);
        }
        let vertex_count = vertices.len() as u32;
        let vertex_offset = self.alloc_vertices(vertex_count);
        let mut bytes = Vec::with_capacity(vertices.len() * REGION_VERTEX_BYTES);
        let mut bad_quads = 0u64;
        for quad in vertices.chunks(4) {
            if quad.iter().all(compact_arena_representable) {
                for vertex in quad {
                    for word in compact_arena_words(vertex, section_word) {
                        bytes.extend_from_slice(&word.to_ne_bytes());
                    }
                }
            } else {
                bad_quads += 1;
                bytes.extend_from_slice(&[0u8; REGION_VERTEX_BYTES * 4]);
            }
        }
        self.pending_vertex_writes.insert(
            coord,
            (u64::from(vertex_offset) * REGION_VERTEX_BYTES as u64, bytes),
        );
        self.slots.insert(
            coord,
            ArenaSlot {
                vertex_offset,
                vertex_count,
                bucket_ranges,
            },
        );
        self.vertex_dirty = true;
        self.index_dirty = true;
        self.empty_frames = 0;
        bad_quads
    }

    /// Drop `coord`'s slab if present; empties retire their region after
    /// the idle-slab reclaim grace.
    fn remove(&mut self, coord: SectionCoord) {
        if let Some(old) = self.slots.remove(&coord) {
            self.release_vertices(old.vertex_offset, old.vertex_count);
            self.index_dirty = true;
        }
        self.pending_vertex_writes.remove(&coord);
    }

    /// Recompute the per-bucket draw records from slot state only: a
    /// slot's bucket span in shared-index space is its local index range
    /// shifted by `vertex_offset / 4 * 6`. Slots whose vertex payload is
    /// still queued behind the DMA cap emit no records yet — drawing them
    /// would sample unwritten vertex data.
    fn rebuild_records(&mut self) {
        for records in &mut self.bucket_records {
            records.clear();
        }
        for (&coord, slot) in &self.slots {
            if self.pending_vertex_writes.contains_key(&coord) {
                continue;
            }
            let global = slot.vertex_offset / 4 * 6;
            for (bucket, &(first, count)) in slot.bucket_ranges.iter().enumerate() {
                if count == 0 {
                    continue;
                }
                self.bucket_records[bucket].push(ArenaDrawRecord {
                    coord,
                    start: global + first,
                    end: global + first + count,
                });
            }
        }
    }

    /// Visit the merged shared-index ranges covering every committed slot
    /// across all buckets — used by passes that draw the whole arena at
    /// once (shadow casters, the no-camera plain path). Consecutive
    /// records inside a bucket collapse into one range.
    fn for_each_live_range(&self, mut emit: impl FnMut(u32, u32)) {
        for records in &self.bucket_records {
            let mut run: Option<(u32, u32)> = None;
            for record in records {
                match run {
                    Some((start, end)) if end == record.start => {
                        run = Some((start, record.end));
                    }
                    _ => {
                        if let Some((start, end)) = run.take() {
                            emit(start, end);
                        }
                        run = Some((record.start, record.end));
                    }
                }
            }
            if let Some((start, end)) = run {
                emit(start, end);
            }
        }
    }

    /// Flush staged vertex inserts to the GPU through the persistent
    /// staging ring, honoring this frame's remaining DMA byte budget
    /// (`dma_remaining` is shared across all arenas so the per-frame cap
    /// is global). When the arena outgrows its buffer the committed slab
    /// is preserved by a `copy_buffer_to_buffer` in the caller's encoder —
    /// the CPU copies are long gone — and the buffer grows in
    /// `slab_vertex_bytes` granularity so reallocations amortize.
    /// Returns `(staged partial writes, buffers replaced)` — a replaced
    /// vertex buffer invalidates recorded `RenderBundle`s referencing it.
    fn flush_gpu(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        ring: &mut UploadStagingRing,
        dma_remaining: &mut u64,
        slab_vertex_bytes: usize,
    ) -> (u32, bool) {
        let mut buffers_replaced = false;
        let mut staged = 0u32;
        if self.vertex_dirty {
            let stride = REGION_VERTEX_BYTES as u64;
            let needed = self.vertex_high_water as usize;
            if needed > self.vertex_capacity {
                let live_bytes = u64::from(self.flushed_vertex_len) * stride;
                let slab = slab_vertex_bytes.max(64);
                let cap_bytes = (needed * REGION_VERTEX_BYTES)
                    .max(slab)
                    .next_multiple_of(slab);
                self.vertex_capacity = cap_bytes / REGION_VERTEX_BYTES;
                let new_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("region-arena-vertices"),
                    size: cap_bytes as u64,
                    usage: wgpu::BufferUsages::VERTEX
                        | wgpu::BufferUsages::COPY_DST
                        | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                });
                if live_bytes > 0 {
                    // Preserve committed slot payloads before the staged
                    // writes land (the CPU copies are long gone).
                    encoder.copy_buffer_to_buffer(
                        &self.vertex_buffer,
                        0,
                        &new_buffer,
                        0,
                        live_bytes,
                    );
                }
                self.vertex_buffer = new_buffer;
                buffers_replaced = true;
            }
            let mut committed = Vec::new();
            for (&coord, (byte_offset, bytes)) in &self.pending_vertex_writes {
                let len = bytes.len() as u64;
                if len > *dma_remaining {
                    // Over this frame's DMA cap: the write (and every
                    // later one) defers to the next frame. The slot's
                    // draw records stay withheld — no partial garbage.
                    ring.staging_ring_dma_defers += 1;
                    break;
                }
                *dma_remaining -= len;
                ring.stage_copy(
                    device,
                    queue,
                    encoder,
                    &self.vertex_buffer,
                    *byte_offset,
                    bytes,
                );
                self.flushed_vertex_len = self
                    .flushed_vertex_len
                    .max((byte_offset + len) as u32 / stride as u32);
                committed.push(coord);
                staged += 1;
            }
            for coord in committed {
                self.pending_vertex_writes.remove(&coord);
            }
            if self.pending_vertex_writes.is_empty() {
                self.flushed_vertex_len = self.flushed_vertex_len.max(self.vertex_high_water);
                self.vertex_dirty = false;
            }
        }
        if self.index_dirty || staged > 0 {
            self.rebuild_records();
            // Uncommitted inserts still owe records — keep the flag set.
            self.index_dirty = !self.pending_vertex_writes.is_empty();
        }
        (staged, buffers_replaced)
    }
}

/// Rendered-frame intervals kept for the upload budget's P95 adaptation.
const UPLOAD_P95_WINDOW: usize = 120;
/// Per-element view-projection delta below which the Hi-Z splat worker
/// is not re-queued — sub-texel camera jitter reuses the installed
/// pyramid instead of re-splatting every section's occluder quads.
const HIZ_RESPLAT_EPSILON: f32 = 1e-3;
/// Frames of sub-epsilon drift tolerated before a cadence resplat —
/// bounds how long the pyramid can lag a slowly-panning camera.
const HIZ_RESPLAT_CADENCE: u32 = 8;

/// Protrusion scan reach for [`bfs_visible_sections`], in blocks: every
/// newly-visible section probes neighbours within this reach and reveals
/// any whose declared `max_protrusion_blocks` can geometrically bridge
/// the gap — a modded overhang can never pop out behind sealed portals.
/// 16 blocks = the ring-1 neighbourhood, which covers vanilla models and
/// any protrusion the packed quad stream can represent.
const BFS_PROTRUSION_SCAN_BLOCKS: u8 = 16;

/// The non-visual halves of a [`ComputeStrategy`]: which
/// [`ChunkUploadBudget`] preset the memory topology warrants and how many
/// mesh-worker threads the worker split reserves for the foreground path.
fn strategy_upload_defaults(strategy: &ComputeStrategy) -> (ChunkUploadBudget, u32) {
    let budget = match strategy.memory {
        // UMA/shared-RAM hosts stream world data through the low-spec
        // budget: less PCIe headroom, smoother frames.
        MemoryTransferStrategy::UnifiedZeroCopy => ChunkUploadBudget::low_spec(),
        // Discrete VRAM behind a staged arena keeps the full default budget.
        MemoryTransferStrategy::DiscreteStagedArena => ChunkUploadBudget::new(),
    };
    (budget, strategy.workers.foreground_threads)
}

/// Transfer-layer sizing the memory topology warrants — staging-ring
/// slot geometry, arena slab growth granularity, empty-arena reclaim
/// grace and the per-frame DMA byte cap. Quality settings (render scale,
/// shadow quality) NEVER derive from this: the memory topology tunes how
/// bytes cross the bus, not how the frame looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransferTopologyBudget {
    /// Persistent staging-ring slots in flight.
    pub staging_ring_slots: u32,
    /// Bytes per staging slot.
    pub staging_slot_bytes: u64,
    /// Minimum growth unit for arena vertex buffers, in bytes.
    pub arena_slab_bytes: u64,
    /// Frames an emptied region arena is kept resident before reclaim.
    pub idle_slab_reclaim_frames: u32,
    /// Max staged bytes copied to device-local buffers per frame.
    pub frame_dma_cap_bytes: u64,
}

impl TransferTopologyBudget {
    /// Budget for `memory` on a host of `class`, following the design's
    /// sizing table: discrete VRAM streams 3x8 MiB staging slots with
    /// 32 MiB arena slabs, a 256-frame empty-arena grace and an 8 MiB
    /// per-frame DMA cap; unified memory drops to 3x2 MiB / 8 MiB /
    /// 60 / 3 MiB; a `Constrained` unified host drops further to
    /// 2x1 MiB / 4 MiB / 15 / 1 MiB.
    pub fn for_topology(memory: MemoryTransferStrategy, class: MemoryFootprintClass) -> Self {
        const MIB: u64 = 1024 * 1024;
        match (memory, class) {
            (MemoryTransferStrategy::UnifiedZeroCopy, MemoryFootprintClass::Constrained) => Self {
                staging_ring_slots: 2,
                staging_slot_bytes: MIB,
                arena_slab_bytes: 4 * MIB,
                idle_slab_reclaim_frames: 15,
                frame_dma_cap_bytes: MIB,
            },
            (MemoryTransferStrategy::UnifiedZeroCopy, _) => Self {
                staging_ring_slots: 3,
                staging_slot_bytes: 2 * MIB,
                arena_slab_bytes: 8 * MIB,
                idle_slab_reclaim_frames: 60,
                frame_dma_cap_bytes: 3 * MIB,
            },
            (MemoryTransferStrategy::DiscreteStagedArena, _) => Self {
                staging_ring_slots: 3,
                staging_slot_bytes: 8 * MIB,
                arena_slab_bytes: 32 * MIB,
                idle_slab_reclaim_frames: 256,
                frame_dma_cap_bytes: 8 * MIB,
            },
        }
    }
}

/// Persistent `MAP_WRITE | COPY_SRC` staging ring backing chunk uploads:
/// `slot_count` fixed-size staging buffers rotate through staged copies
/// so steady-state uploads issue zero `create_buffer` calls. Each
/// [`Self::stage_copy`] maps the next slot, memcpy's the payload, unmaps
/// and records a `copy_buffer_to_buffer` in the caller's encoder, so
/// device-local destinations only ever see DMA traffic.
pub struct UploadStagingRing {
    slots: Vec<wgpu::Buffer>,
    /// Slots already carrying a recorded copy in the caller's current
    /// submission batch — re-mapping one before its copy executes would
    /// overwrite the payload the pending copy still has to transfer.
    slot_used: Vec<bool>,
    next: usize,
    slot_bytes: u64,
    /// Slot buffers the ring has allocated (construction +
    /// reconfiguration only — constant in steady state).
    pub staging_ring_allocs: u64,
    /// Payloads staged through the ring, cumulative.
    pub staging_ring_uploads: u64,
    /// Staged writes deferred by the per-frame DMA cap, cumulative.
    pub staging_ring_dma_defers: u64,
    /// Map failures and same-batch slot wraps served by the direct
    /// `write_buffer` fallback, cumulative.
    pub staging_ring_fallbacks: u64,
}

impl UploadStagingRing {
    /// Build the ring with `budget` slot geometry.
    pub fn new(device: &wgpu::Device, budget: &TransferTopologyBudget) -> Self {
        let mut ring = Self {
            slots: Vec::new(),
            slot_used: Vec::new(),
            next: 0,
            slot_bytes: 0,
            staging_ring_allocs: 0,
            staging_ring_uploads: 0,
            staging_ring_dma_defers: 0,
            staging_ring_fallbacks: 0,
        };
        ring.rebuild_slots(
            device,
            budget.staging_ring_slots.max(1),
            budget.staging_slot_bytes.max(256),
        );
        ring
    }

    /// (Re)allocate every slot at `slot_count` x `slot_bytes`; resets the
    /// rotation. Called at construction, on topology-budget changes and
    /// on the rare oversize-payload growth.
    fn rebuild_slots(&mut self, device: &wgpu::Device, slot_count: u32, slot_bytes: u64) {
        self.slots = (0..slot_count)
            .map(|_| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("upload-staging-ring"),
                    size: slot_bytes,
                    usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                })
            })
            .collect();
        self.slot_used = vec![false; slot_count as usize];
        self.next = 0;
        self.slot_bytes = slot_bytes;
        self.staging_ring_allocs += u64::from(slot_count);
    }

    /// Open a fresh submission batch: every slot's recorded copy from the
    /// previous batch has executed (its encoder was submitted), so all
    /// slots are reusable. Called once before the staged writes of a
    /// shared `CommandEncoder` — NOT between writes, since every copy
    /// recorded into that encoder still reads its slot at submit time.
    pub fn begin_batch(&mut self) {
        self.slot_used.fill(false);
        self.next = 0;
    }

    /// Re-size the ring when the topology budget changes; identical
    /// geometry keeps the existing slots (no reallocations).
    pub fn reconfigure(&mut self, device: &wgpu::Device, budget: &TransferTopologyBudget) {
        let slots = budget.staging_ring_slots.max(1);
        let bytes = budget.staging_slot_bytes.max(256);
        if slots as usize == self.slots.len() && bytes == self.slot_bytes {
            return;
        }
        self.rebuild_slots(device, slots, bytes);
    }

    /// Stage `bytes` for `dst` at `dst_offset` through the next free ring
    /// slot and record the DMA copy in `encoder`. Payloads larger than a
    /// slot grow the ring's slot size once; a failed map or a batch that
    /// out-numbers the ring falls back to `queue.write_buffer` (counted,
    /// never panics). A slot with a recorded-but-unsubmitted copy is
    /// never re-mapped: the pending copy still has to transfer the old
    /// payload, so bursts past `slot_count` writes take the queue path.
    pub fn stage_copy(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        dst: &wgpu::Buffer,
        dst_offset: u64,
        bytes: &[u8],
    ) {
        if bytes.is_empty() {
            return;
        }
        let len = bytes.len() as u64;
        if len > self.slot_bytes {
            let slots = self.slots.len().max(1) as u32;
            self.rebuild_slots(device, slots, len.next_power_of_two());
        }
        let index = (self.next..self.next + self.slots.len()).find_map(|i| {
            let index = i % self.slots.len();
            (!self.slot_used[index]).then_some(index)
        });
        let Some(index) = index else {
            // Every slot already carries an unsubmitted copy this batch:
            // the queue's own staging preserves each payload exactly.
            self.staging_ring_fallbacks += 1;
            queue.write_buffer(dst, dst_offset, bytes);
            return;
        };
        self.slot_used[index] = true;
        self.next = (index + 1) % self.slots.len();
        let slot = &self.slots[index];
        let slice = slot.slice(..len);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Write, move |result| {
            let _ = tx.send(result);
        });
        let mapped = device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| e.to_string())
            .and_then(|_| {
                rx.recv()
                    .map_err(|_| "map_async channel closed".to_string())
                    .and_then(|r| r.map_err(|e| format!("map_async: {e}")))
            });
        if mapped.is_err() {
            // A staging slot that will not map must never stall uploads:
            // fall back to the queue's own staging path and count it.
            self.staging_ring_fallbacks += 1;
            queue.write_buffer(dst, dst_offset, bytes);
            return;
        }
        if let Ok(mut view) = slice.get_mapped_range_mut() {
            view.copy_from_slice(bytes);
            drop(view);
            slot.unmap();
            encoder.copy_buffer_to_buffer(slot, 0, dst, dst_offset, len);
            self.staging_ring_uploads += 1;
        } else {
            self.staging_ring_fallbacks += 1;
            slot.unmap();
            queue.write_buffer(dst, dst_offset, bytes);
        }
    }
}

/// The `HardFloor1000Fps` upload-drain preset: at a 1000 fps pace a
/// frame's upload work must stay under ~150 µs and 128 KiB, with at
/// most two section installs — the rest of the queue spreads across
/// following frames so a rebuild burst never spikes a 1 ms frame.
pub fn hard_floor_upload_budget() -> ChunkUploadBudget {
    ChunkUploadBudget::with_limits(2, 128 * 1024, 150)
        .with_target_frame_us(1_000)
        .with_min_uploads_per_frame(1)
}

/// Six view-frustum planes in [`box_in_frustum`] form extracted from the
/// column-major `view_proj`: each entry is `[nx, ny, nz, d]` with the
/// inside half-space `dot(n, p) + d >= 0`. Covers NDC x/y in `[-1, 1]`
/// and z in `[0, 1]` — the wgpu clip convention `Camera::view_projection`
/// produces.
///
/// Deliberately *not* [`megu_core::geom::Frustum::from_view_proj`]: that
/// canonical extractor assumes Gribb-Hartmann clip-Z in `[-1, 1]` (its
/// "near" plane is `row3 + row2`, i.e. `ndc_z >= -1`) and normalizes every
/// plane, while this pipeline needs the wgpu `[0, 1]` near plane
/// (`clip_z >= 0` alone) unnormalized — the raw coefficients feed
/// `SECTION_CULL_WGSL` and `box_in_frustum`, whose p-vertex contract is
/// sign-based and must stay bit-identical.
pub fn frustum_planes_from_view_proj(view_proj: &Mat4) -> [[f32; 4]; 6] {
    // clip = view_proj * [x, y, z, 1]; with `m[col][row]` storage the
    // coefficients of clip component `i` over world (x, y, z, 1) are
    // `[m[0][i], m[1][i], m[2][i], m[3][i]]`.
    let clip = |component: usize| -> [f32; 4] {
        [
            view_proj[0][component],
            view_proj[1][component],
            view_proj[2][component],
            view_proj[3][component],
        ]
    };
    let combine = |a: [f32; 4], b: [f32; 4], sa: f32, sb: f32| -> [f32; 4] {
        [
            sa * a[0] + sb * b[0],
            sa * a[1] + sb * b[1],
            sa * a[2] + sb * b[2],
            sa * a[3] + sb * b[3],
        ]
    };
    let (cx, cy, cz, cw) = (clip(0), clip(1), clip(2), clip(3));
    [
        combine(cx, cw, 1.0, 1.0),  // left:   clip_x + clip_w >= 0
        combine(cx, cw, -1.0, 1.0), // right:  clip_w - clip_x >= 0
        combine(cy, cw, 1.0, 1.0),  // bottom: clip_y + clip_w >= 0
        combine(cy, cw, -1.0, 1.0), // top:    clip_w - clip_y >= 0
        cz,                         // near:   clip_z >= 0
        combine(cz, cw, -1.0, 1.0), // far:    clip_w - clip_z >= 0
    ]
}

/// Transpose the column-major `Mat4` into the row-major `[[f32; 4]; 4]`
/// layout [`HiZPyramid::cull_world_aabb`] expects (`clip = vp * corner`).
pub(crate) fn view_proj_row_major(view_proj: &Mat4) -> [[f32; 4]; 4] {
    std::array::from_fn(|row| std::array::from_fn(|col| view_proj[col][row]))
}

/// The buckets a section may draw this frame.
/// [`visible_face_mask_protrusion`] computes the strict `FaceDir` half-space
/// mask in section coords (i64 block math, expanded by the section's
/// declared protrusion span) and `face_dir_direction` permutes it into
/// `Direction`-ordered bucket bits; the always-drawn
/// [`DIRECTION_BUCKET_UNASSIGNED`] bit carries geometry no facing test can
/// classify. Emits the same "strict far-side opposite drops, inside-axis
/// keeps both sides" set the old `box_facing_mask` + inside-axis re-add
/// produced — an overhanging model simply widens its own box.
fn section_draw_mask(coord: SectionCoord, camera: [f32; 3], protrusion_blocks: u8) -> u8 {
    let cam_sec = (
        (camera[0] / EDGE as f32).floor() as i32,
        (camera[1] / EDGE as f32).floor() as i32,
        (camera[2] / EDGE as f32).floor() as i32,
    );
    let face_mask =
        visible_face_mask_protrusion(cam_sec, (coord.0, coord.1, coord.2), protrusion_blocks);
    let mut draw = 1u8 << DIRECTION_BUCKET_UNASSIGNED;
    for dir in FaceDir::ALL {
        if face_mask & dir.bit() != 0 {
            draw |= face_dir_direction(dir).bit();
        }
    }
    draw
}

/// The `protrusion_blocks` a section declared at mesh build, or `0` when no
/// [`SectionRenderMetadata`] is mirrored for `coord`.
fn section_protrusion(
    meta: &HashMap<SectionCoord, SectionRenderMetadata>,
    coord: SectionCoord,
) -> u8 {
    meta.get(&coord).map_or(0, |m| m.effective_protrusion())
}

/// Rewrite the section-local opaque vertex decode of `source` (one of
/// the compact-transformed built-in terrain WGSL modules) so the same
/// 12-byte `CompactVoxelVertex` stream draws region-arena geometry: the
/// section-in-region offset
/// lives in `attributes` bits 24-31 (`sx | sy<<3 | sz<<5`, written by
/// [`RegionArena::insert`] via [`region_section_word`]) and is folded
/// into the integer part of the coordinate decode — `lx`/`lz` gain
/// `sec*16` block offsets and `ly` gains `sec*16384` fixed-point units,
/// keeping every `position` bit (including the 1/1024 `y` precision)
/// bit-exact. Only the first `terrain_*_vs` decode changes; the
/// translucent entry keeps its own section-local decode, so fragment
/// stages and every other entry stay byte-identical. Panics on anchor
/// drift: a silently wrong layout is worse than a loud build failure.
pub fn region_opaque_wgsl(source: &str) -> String {
    let out = source.replacen(
        "let lx = f32(cv_packed.packed_pos & 0x1fu);\n    let lz = f32((cv_packed.packed_pos >> 5u) & 0x1fu);\n    let ly = f32(cv_packed.packed_pos >> 10u) / 1024.0;",
        "let sec = cv_packed.attributes >> 24u;\n    let lx = f32(cv_packed.packed_pos & 0x1fu) + f32((sec & 0x7u) * 16u);\n    let lz = f32((cv_packed.packed_pos >> 5u) & 0x1fu) + f32((sec >> 5u) * 16u);\n    let ly = f32((cv_packed.packed_pos >> 10u) + ((sec >> 3u) & 0x3u) * 16384u) / 1024.0;",
        1,
    );
    for anchor in [
        "let sec = cv_packed.attributes >> 24u;",
        "vec3<f32>(lx, ly, lz) - frame.camera_frac",
    ] {
        assert!(out.contains(anchor), "region WGSL anchor missing: {anchor}");
    }
    out
}

/// Retained structure-of-arrays section bounds for the SIMD batch
/// frustum cull — [`GpuRenderer::cull_live_sections`] resyncs them only
/// when `cull_world_revision` moves (zero repacking on camera-only
/// frames) and feeds them to
/// `megu_core::simd_voxel::batch_aabb_frustum_cull_soa`, which culls 16
/// sections/op on AVX-512, 8 on AVX2, 4 on NEON, 1 on scalar.
#[derive(Default)]
struct CullSectionSoa {
    /// `cull_world_revision` the arrays mirror — `None` until the first
    /// sync (an initial `0` would alias the pristine world revision).
    revision: Option<u64>,
    /// Drawable-section coords, index-parallel with the bound arrays.
    coords: Vec<SectionCoord>,
    min_x: Vec<f32>,
    min_y: Vec<f32>,
    min_z: Vec<f32>,
    max_x: Vec<f32>,
    max_y: Vec<f32>,
    max_z: Vec<f32>,
    /// Bit `i`: `coords[i]` was already rejected before the frustum
    /// verdict (the sub-pixel fast path) — parallel word mask.
    pre_culled: Vec<u64>,
    /// Packed per-section visibility words the kernel writes per frame.
    visible_bits: Vec<u64>,
    /// Bit `i`: `coords[i]` has a mirrored `section_graphs` entry —
    /// packed during the same revision-gated resync, so the verdict
    /// walk never hashes for graph coverage.
    graph_cover_bits: Vec<u64>,
    /// Bit `i`: the per-frame [`GraphCuller`] BFS reached `coords[i]` —
    /// rebuilt each cull miss from the search's `visible` set.
    graph_visible_bits: Vec<u64>,
}

/// Bitset cull verdicts over the [`CullSectionSoa`] slot order — the
/// cull path writes one bit per verdict instead of paying a SipHash
/// `HashSet` insert per culled coord, and `len` is a running popcount.
/// `contains` resolves the coord's slot through `index_of`, which the
/// revision-gated SoA resync rebuilds alongside the packed bounds.
#[derive(Debug, Default)]
pub struct CullVerdicts {
    /// `index_of[coord] = i` → culled iff `bits[i/64] >> (i % 64) & 1`.
    bits: Vec<u64>,
    /// SoA slot per packed coord — only `cull_live_sections` writes it,
    /// always in step with `cull_soa.coords`.
    index_of: HashMap<SectionCoord, u32>,
    /// Popcount of `bits` — the old `HashSet::len` answer, bit-exact.
    len: usize,
}

impl CullVerdicts {
    /// Whether `coord` carries a culled verdict — sections outside the
    /// packed SoA are not culled (same as an absent `HashSet` entry).
    pub fn contains(&self, coord: &SectionCoord) -> bool {
        self.index_of
            .get(coord)
            .is_some_and(|&i| self.bits[i as usize / 64] >> (i % 64) & 1 != 0)
    }

    /// Number of culled sections — `culled_sections.len()` parity.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the verdict table is empty — `HashSet::is_empty` parity.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Set-equality against the reference `HashSet<SectionCoord>` shape —
/// kept so parity tests compare verdicts to a scalar replay directly.
impl PartialEq<HashSet<SectionCoord>> for CullVerdicts {
    fn eq(&self, other: &HashSet<SectionCoord>) -> bool {
        self.len == other.len()
            && self.index_of.iter().all(|(coord, &i)| {
                (self.bits[i as usize / 64] >> (i % 64) & 1 != 0) == other.contains(coord)
            })
    }
}

/// Inputs that decide [`GpuRenderer::cull_live_sections`]: the camera's
/// containing section (the [`GraphCuller`] BFS root), the view-projection
/// bit pattern (frustum planes + Hi-Z view-match), the live-section
/// residency/graph revision, and the installed Hi-Z pyramid revision.
/// Identical inputs reuse the retained culled set verbatim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CullCacheKey {
    camera_section: (i32, i32, i32),
    view_proj_bits: [u32; 16],
    /// Sub-pixel rejection depends on the vertical focal length in
    /// pixels — an identical `view_proj` at a different render height
    /// culls differently, so the key carries the bit pattern.
    focal_y_bits: u32,
    world_revision: u64,
    hiz_revision: u64,
}

/// Inputs that decide whether the pre-recorded opaque-terrain
/// `RenderBundle` still applies: the camera section (facing-cull masks +
/// BFS root), the view-projection bits (frustum + Hi-Z view-match), the
/// residency/graph and Hi-Z revisions, the demo-scene revision, whether
/// any chunk fade is still animating (fade values bake into the recorded
/// draw uniforms), and the active shadow pipeline selection.
#[derive(Clone, Copy, Debug, PartialEq)]
struct TerrainBundleKey {
    camera_section: (i32, i32, i32),
    view_proj_bits: [u32; 16],
    world_revision: u64,
    hiz_revision: u64,
    scene_revision: u64,
    atlas_epoch: u64,
    fades_active: bool,
    shadow_active: bool,
    /// `lights_epoch` at record time — the per-draw `params2` light
    /// masks baked into the recorded `draw_scratch` stay valid only
    /// while the packed light set is unchanged.
    lights_epoch: u64,
}

/// Inputs that decide whether the pre-recorded UI-quad `RenderBundle`
/// still applies: the draw's index count plus the vertex/index buffer
/// identities (capacities only change on reallocation).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UiBundleKey {
    index_count: u32,
    vertex_capacity: u64,
    index_capacity: u64,
}

/// Unique emitted-section count over one region's bucket records using
/// the retained `scratch` set (AUDIT-2 H5): cleared in place and reused
/// across regions and frames so the fallback terrain path allocates no
/// per-region `HashSet`. Applies the same `(culled, facing-bucket)`
/// predicate the emit loop uses per record.
fn emitted_section_count(
    bucket_records: &[Vec<ArenaDrawRecord>; DIRECTION_BUCKETS],
    culled_sections: &CullVerdicts,
    camera_position: [f32; 3],
    render_meta: &HashMap<SectionCoord, SectionRenderMetadata>,
    scratch: &mut HashSet<SectionCoord>,
) -> usize {
    scratch.clear();
    for (bucket, records) in bucket_records.iter().enumerate() {
        for record in records {
            let coord = &record.coord;
            if culled_sections.contains(coord) {
                continue;
            }
            let protrusion = section_protrusion(render_meta, *coord);
            if section_draw_mask(*coord, camera_position, protrusion) >> bucket & 1 != 0 {
                scratch.insert(*coord);
            }
        }
    }
    scratch.len()
}

const COMPOSITE_IDENTITY: Mat4 = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

// Append the per-draw uniform at the dynamic offset the pass records.
// `vertex_light` selects the light-map lane: shaped terrain stores its raw
// `(block, sky)` nibbles per vertex, every other lit draw keeps the
// environment/sun model (`params.z` = 0 in the lit WGSL).
#[allow(clippy::too_many_arguments)]
fn push_lit_draw(
    draws: &mut Vec<CompositeDrawUniforms>,
    view_proj: &Mat4,
    model: Mat4,
    fade: f32,
    alpha: f32,
    world_light: u32,
    visual: f32,
    vertex_light: bool,
) -> u32 {
    let offset = draws.len() as u32 * DRAW_UNIFORM_STRIDE;
    draws.push(CompositeDrawUniforms {
        mvp: mat4_mul(view_proj, &model),
        model,
        params: [fade, alpha, if vertex_light { 1.0 } else { 0.0 }, 0.0],
        params2: [0.0, 0.0, f32::from_bits(world_light), visual],
        _stride_pad: [0.0; 24],
    });
    offset
}

/// Append the per-draw uniform for vanilla's entity auxiliary lane
/// (`params.z = 2` in the lit WGSL): the vertices carry raw `(block, sky)`
/// light *and* keep the cutout atlas sample, which is how
/// `EntityRenderDispatcher.renderFlame` draws flames with `setLight(240)`.
fn push_aux_lit_draw(draws: &mut Vec<CompositeDrawUniforms>, view_proj: &Mat4) -> u32 {
    let offset = push_lit_draw(draws, view_proj, COMPOSITE_IDENTITY, 1.0, 1.0, 0, 0.0, true);
    if let Some(draw) = draws.last_mut() {
        draw.params[2] = 2.0;
    }
    offset
}

fn ui_quad_wgsl(target_format: wgpu::TextureFormat) -> String {
    // Vertex colors and color textures are authored in sRGB. Blend in
    // linear space on sRGB attachments, which encode the result on write.
    let source = megu_ui::draw::UI_QUAD_WGSL;
    let shader = if target_format.is_srgb() {
        source.replace(
            "out.color = in.color;",
            "out.color = vec4<f32>(srgb_to_linear_rgb(in.color.rgb), in.color.a);",
        )
    } else {
        // Preserve the legacy sRGB bytes on explicit non-sRGB targets.
        source.replacen(
            "return in.color * texel;",
            "return in.color * vec4<f32>(linear_to_srgb_rgb(texel.rgb), texel.a);",
            2,
        )
    };
    format!("{SRGB_DECODE_WGSL}{SRGB_ENCODE_WGSL}{shader}")
}

/// GPU state for the tessellated-quad UI overlay ([`UI_QUAD_WGSL`]):
/// screen-size uniform + static font atlas bound at group 0, grow-only
/// vertex/index buffers carrying `tessellate_draw_list` output.
struct UiQuadGpu {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    uniform: wgpu::Buffer,
    _font_texture: wgpu::Texture,
    /// The packed item-icon atlas texture (`binding 3` in
    /// `UI_QUAD_WGSL`); starts as a 1×1 transparent placeholder and is
    /// replaced once by [`GpuRenderer::upload_item_icon_atlas`].
    _icon_texture: wgpu::Texture,
    /// Kept so `upload_item_icon_atlas` can rebuild `bind_group` around
    /// the new texture; branding bind groups bind this view too (they
    /// never emit icon quads, so sampling it is harmless).
    icon_view: wgpu::TextureView,
    /// The packed vanilla GUI-sprite atlas (`binding 5` in
    /// `UI_QUAD_WGSL`); starts as a 1×1 transparent placeholder and is
    /// replaced once by [`GpuRenderer::upload_gui_sprite_atlas`].
    _sprite_texture: wgpu::Texture,
    /// View of the sprite atlas — like `icon_view`, shared by every
    /// bind group on this layout.
    sprite_view: wgpu::TextureView,
    font_view: wgpu::TextureView,
    font_sampler: wgpu::Sampler,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    vertex_capacity: u64,
    index_capacity: u64,
    index_count: u32,
}

/// One uploaded title-branding texture (wordmark or patched
/// `MEGU EDITION` strip) plus its `UI_QUAD_WGSL`-compatible bind group:
/// the shared screen-size uniform, the texture view and the shared
/// nearest-neighbor UI sampler.
struct BrandingQuadGpu {
    /// Kept alive for its view; the bind group borrows no CPU pixels.
    _texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

/// GPU side of the runtime `MEGU EDITION` title branding: up to two
/// textured quads (wordmark + patched edition strip) drawn through the
/// `ui_quad` pipeline with their own bind groups, plus the yellow splash
/// tessellated against the shared font atlas. Everything is uploaded
/// once at boot — steady frames only rewrite the tiny vertex buffers
/// when the window size actually changes.
struct TitleBrandingGpu {
    /// Clone of the `ui_quad` layout (`0` uniform, `1` texture,
    /// `2` sampler) so each banner texture can own a bind group.
    layout: wgpu::BindGroupLayout,
    logo: Option<BrandingQuadGpu>,
    edition: Option<BrandingQuadGpu>,
    /// Fixed 8-vertex buffer: logo quad at vertices 0..4, edition at
    /// 4..8, both uv 0..1 with white vertex color.
    vertices: wgpu::Buffer,
    /// Fixed `[0,1,2,0,2,3, 4,5,6,4,6,7]` — logo draws `0..6`, edition
    /// `6..12`.
    indices: wgpu::Buffer,
    /// Draw gates set by [`GpuRenderer::update_title_branding`].
    logo_draw: bool,
    edition_draw: bool,
    /// Grow-only splash glyph buffers (tessellated `UiMesh` vertices —
    /// sampled against the font atlas through `ui_quad`'s bind group).
    splash_vertices: wgpu::Buffer,
    splash_indices: wgpu::Buffer,
    splash_vertex_capacity: u64,
    splash_index_capacity: u64,
    splash_index_count: u32,
    /// Last uploaded `(logo_rect, edition_rect, splash hash)` — skips
    /// buffer rewrites when the title layout did not move.
    mesh_key: Option<TitleBrandMeshKey>,
    /// Scratch converting `UiVertex` into the Pod vertex layout.
    vertex_scratch: Vec<UiQuadVertex>,
}

/// Layout key for [`TitleBrandingGpu::mesh_key`]: the two banner
/// destination rects plus a content hash of the splash glyph mesh.
type TitleBrandMeshKey = (Option<[f32; 4]>, Option<[f32; 4]>, u64);

/// Pod mirror of `megu_ui::draw::UiVertex` (pixel-space position,
/// atlas uv, straight-alpha color): 32 bytes, bound at locations 0-2.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
struct UiQuadVertex {
    position: [f32; 2],
    uv: [f32; 2],
    color: [f32; 4],
}

const UI_QUAD_VERTEX_ATTRS: [wgpu::VertexAttribute; 3] = [
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x2,
        offset: 0,
        shader_location: 0,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x2,
        offset: 8,
        shader_location: 1,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 16,
        shader_location: 2,
    },
];

const UI_QUAD_VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<UiQuadVertex>() as wgpu::BufferAddress,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &UI_QUAD_VERTEX_ATTRS,
};

/// The real `wgpu` renderer: terrain (opaque + translucent), UI blit, depth.
///
/// Owns device-independent state for one color format (`target_format`):
/// the swapchain path passes the surface format, the offscreen path passes
/// [`OFFSCREEN_FORMAT`].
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
    ui_pipeline: wgpu::RenderPipeline,
    ui_layout: wgpu::BindGroupLayout,
    ui_bind_group: Option<wgpu::BindGroup>,
    held_map_texture: Option<HeldMapTexture>,
    held_map_viewport: Option<UiRect>,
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
    /// Scratch converting `UiVertex` into the Pod vertex layout — retained
    /// so identical-size frames never reallocate.
    ui_quad_vertex_scratch: Vec<UiQuadVertex>,
    /// Composed frames that drew the UI via the GPU quad pipeline.
    pub ui_gpu_quad_frames: u64,
    /// Composed frames that also drew the `MEGU EDITION` title branding
    /// quads or splash — zero off the title screen.
    pub title_branding_frames: u64,
    /// Frames that wrote a CPU-rasterized RGBA framebuffer texture
    /// ([`Self::update_ui_framebuffer`]); the live window path keeps this
    /// at zero once the quad pipeline carries the UI.
    pub ui_cpu_raster_uploads: u64,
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
    /// Vanilla sky/fog state [`Self::set_camera`] resolved for this frame —
    /// the single producer both the frame UBO and the sky dome read.
    frame_sky: Option<crate::atmosphere::VanillaSkyState>,
    scene: Option<TerrainBuffers>,
    live_sections: HashMap<SectionCoord, LiveTerrainSection>,
    /// Resident sections carrying decoded water geometry — incremented
    /// on install, decremented on every remove/retain drop, so the
    /// composed pass's "any water?" question is O(1) instead of an
    /// O(N) `live_sections` values scan every frame.
    pub water_sections: usize,
    /// Retained sort buffer for the windowed frame-P95 read —
    /// `upload_frame_p95_us` refills it instead of collecting a fresh
    /// `Vec` every rendered frame.
    upload_p95_scratch: Vec<f64>,
    /// Retained coord list for `drain_pending_uploads`' P0-first
    /// ordering — refilled in two passes instead of `partition` +
    /// `chain` allocating a pair of vectors per drain.
    upload_drain_scratch: Vec<SectionCoord>,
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
    external_baked_sections: HashMap<SectionCoord, Arc<[BakedTerrainFace]>>,
    /// Worker-produced fallback quads the packed format cannot carry (a
    /// plant's crossing diagonal planes above all), mirrored on the same delta
    /// stream as the baked faces so the external lane draws exactly the shaped
    /// geometry the worker built.
    external_unpacked_sections: HashMap<SectionCoord, Arc<[Quad]>>,
    /// CPU-side shaped-terrain draw entries, one opaque/cutout and one
    /// translucent entry per section when replacement geometry exists.
    shaped_terrain_bank: SubWorldRenderBank,
    /// GPU mirror dedicated to static shaped terrain (kept separate from
    /// moving contraption sub-worlds so either domain can sync without
    /// evicting the other).
    shaped_terrain_gpu: SubWorldGpuCache,
    /// `(mesh/content revision, atlas epoch, constantAmbientLight)` per
    /// section currently mirrored in `shaped_terrain_bank`; equality skips
    /// all conversion work.
    shaped_terrain_revisions: HashMap<SectionCoord, (u64, u64, bool)>,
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
    section_graphs: HashMap<SectionCoord, SectionGraph>,
    /// Per-section render descriptors mirrored on the same events as
    /// `section_graphs`: `has_protruding_bounds`/`max_protrusion_blocks`
    /// (measured at mesh build) drive the BFS protrusion scan and the
    /// `section_draw_mask` box expansion, `has_non_axis_geometry` keeps
    /// their custom-bucket geometry unconditionally drawn. `vis_bits`
    /// here is unused — portal connectivity always comes from
    /// `section_graphs`.
    section_render_meta: HashMap<SectionCoord, SectionRenderMetadata>,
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
    /// Retained `drain_frame_budget` output — refilled every drain.
    upload_ring_scratch: Vec<(SectionKey, ())>,
    /// Last compiled composed-frame [`RenderGraph`]'s answer to "does a
    /// post-world pass consume the depth attachment": drives
    /// `depth_store_op`. `None` before the first compiled frame keeps the
    /// conservative `Store`.
    graph_depth_consumed: Option<bool>,
    /// Size and consumers of the last successfully compiled depth graph.
    depth_graph_key: Option<((u32, u32), bool, bool)>,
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
    /// Real frame-P95 observations fed to the upload budget through
    /// [`Self::observe_frame_p95_ms`], cumulative.
    pub upload_budget_p95_observations: u64,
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
    completed_geometry: HashMap<SectionCoord, CompletedSectionGeometry>,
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
    debug_lines: Option<(wgpu::Buffer, u32)>,
    debug_line_vertices: Vec<DebugLineVertex>,
    entity_ber: Option<DynamicGeometryRing>,
    entity_ber_scratch: EntityBerGeometry,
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
    /// Water appearance tier, read once from `MEGU_FLUID_SURFACE` at
    /// construction: [`FluidSurface::Vanilla`] (default) keeps fluids on the
    /// atlased translucent path, [`FluidSurface::Stylised`] opts into the
    /// bespoke water pass. Fixed for the renderer's lifetime because section
    /// geometry is built off-thread against it.
    pub fluid_surface: FluidSurface,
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
    /// `camera_forward.w` feature lane every `prepare_shadow` so the lit
    /// terrain shader's roll-off gates live (default on).
    comfort_exposure: bool,
    /// Settings -> Video `indirect_light_bounce` toggle — same packed
    /// lane, gating the dynamic-light multi-bounce lobe (default on).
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
    world_env_moon_phase: u8,
    world_env_sun_dir: [f32; 3],
    world_env_time_secs: f32,
    /// `ClientLevelData.isFlat` — `getClearColorScale` returns `1.0` for a
    /// flat world and `0.03125` otherwise, scaling the void darkening.
    world_is_flat: bool,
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
    /// Wall clock (seconds) the glint texture matrix scrolls on. Staged by
    /// [`Self::set_entity_overlay_clock`] every frame, never by the 20 Hz
    /// entity staging cadence.
    entity_overlay_clock: f32,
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
    destroy_stage_textures: Vec<wgpu::Texture>,
    world_env_textures: BTreeMap<VanillaEnvTexture, wgpu::Texture>,
    world_overlay_textures: BTreeMap<VanillaMiscOverlay, wgpu::Texture>,
    block_break_targets: Vec<CrackTarget>,
}

pub const MAX_DEBUG_LINES: usize = 65_536;

/// Vertices each debug-line segment occupies: one quad split into two
/// triangles. The vertex stage reads the corner as `vertex_index % 6`.
pub const DEBUG_LINE_QUAD_VERTICES: usize = 6;

/// Screen-space expansion needs triangles; `LineList` is one pixel wide on
/// every wgpu backend.
pub const DEBUG_LINE_TOPOLOGY: wgpu::PrimitiveTopology = wgpu::PrimitiveTopology::TriangleList;

/// `group(1)` uniform of the debug-line vertex stage: the line width
/// `RenderSystem.lineWidth` publishes plus the framebuffer the perpendicular
/// is measured against.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct DebugLineUniforms {
    /// `[line width in physical pixels, framebuffer width, framebuffer height, 0]`.
    pub params: [f32; 4],
}

/// The width `LineStateShard`'s setup lambda asks for when the render type
/// carries `OptionalDouble.empty()`:
/// `RenderSystem.lineWidth(Math.max(2.5F, 2.5F * window.getWidth() / 1920.0F))`.
/// The linear term keeps 2.5 px per 1920 columns, so the outline scales with the
/// framebuffer instead of staying a hairline on 4K.
pub fn debug_line_width_px(framebuffer_width: u32) -> f32 {
    let scaled = 2.5 * framebuffer_width as f32 / 1920.0;
    scaled.max(2.5)
}

const MAX_DYNAMIC_QUADS: usize = 16_384;

/// UV for each corner of a procedural quad in `set_particle_billboards`.
/// The shader uses a white texel for this sentinel.
pub const UNTEXTURED_PARTICLE_UV: [f32; 2] = [-1.0; 2];

/// One particle's atlas rect in `[u_min, v_min, u_max, v_max]` order, keyed by
/// protocol id, normalized age and the `.mcmeta` clock `anim_tick`. Kinds
/// without a sprite fall back to the untracked sentinel; a renderer with no
/// atlas uploaded keeps the whole sheet.
pub(crate) fn particle_uv_rect(
    atlas: Option<&VanillaParticleTextureAtlas>,
    particle_id: u16,
    normalized_age: f32,
    anim_tick: u64,
) -> [f32; 4] {
    match atlas {
        Some(atlas) => atlas
            .particle_uv(particle_id, normalized_age, anim_tick)
            .unwrap_or([UNTEXTURED_PARTICLE_UV[0]; 4]),
        None => [0.0, 0.0, 1.0, 1.0],
    }
}

/// First-person item use animation selected by the client HUD.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FirstPersonUseKind {
    #[default]
    None,
    Eat,
    Drink,
    BowDraw,
    CrossbowCharge,
    ShieldBlock,
    TridentThrow,
}

/// Snapshot of first-person hand and held-item animation inputs.
#[derive(Clone, Debug, PartialEq)]
pub struct FirstPersonViewmodel {
    /// `GameRenderer.renderLevel`'s frame gate: first person, not sleeping,
    /// game mode is not spectator. Vanilla also requires `!options.hideGui`;
    /// Megu has no F1 source yet, so the caller cannot supply that term.
    pub visible: bool,
    pub held_item_name: Option<String>,
    pub held_color_rgb: [f32; 3],
    pub is_block: bool,
    pub swing_progress: f32,
    /// The use clock in ticks — vanilla's
    /// `getUseDuration - (getUseItemRemainingTicks() - partial + 1)`.
    ///
    /// It is elapsed ticks, not a fraction of a fixed window, because each
    /// `ItemInHandRenderer` branch divides it by its own duration (20 for a
    /// bow, 10 for a spear, the crossbow's charge duration, or the elapsed
    /// stack's `getUseDuration` for food and drink).
    pub use_ticks: f32,
    /// `ItemStack.getUseDuration` of the stack being used, in ticks, or `0.0`
    /// when the client cannot resolve it.
    ///
    /// Only the `EAT`/`DRINK` branch reads it. The value is item data — the
    /// `minecraft:food` component's `eat_seconds * 20` for a plain consumable
    /// and a per-class override for every consumable and chargeable tool — which
    /// [`megu_client::visual_facts`] loads from the pinned graphics-facts
    /// artifact. A `0.0` here means the artifact is absent (or the item has no
    /// duration), so the branch draws "no eat pose" rather than a guessed value.
    pub use_duration_ticks: f32,
    pub using_kind: FirstPersonUseKind,
    /// `Player.isScoping()`: using a spyglass. Draws neither hand nor item.
    pub scoping: bool,
    pub walk_bob_x: f32,
    pub walk_bob_y: f32,
    pub equip_progress: f32,
}

impl Default for FirstPersonViewmodel {
    fn default() -> Self {
        Self {
            visible: false,
            held_item_name: None,
            held_color_rgb: [1.0; 3],
            is_block: false,
            swing_progress: 0.0,
            use_ticks: 0.0,
            use_duration_ticks: 0.0,
            using_kind: FirstPersonUseKind::None,
            scoping: false,
            walk_bob_x: 0.0,
            walk_bob_y: 0.0,
            equip_progress: 0.0,
        }
    }
}

/// Alpha values and clock for the vanilla gameplay screen overlays.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GameplayScreenOverlay {
    pub hurt_alpha: f32,
    pub fire_alpha: f32,
    pub underwater_alpha: f32,
    /// `Gui.renderPortalOverlay`'s post-curve alpha (`0` until a Nether
    /// portal transition state exists in the session).
    pub portal_alpha: f32,
    pub freezing_alpha: f32,
    pub pumpkin_alpha: f32,
    /// `Gui.vignetteBrightness`: the multiplicative darkening strength, not
    /// an alpha-over colour.
    pub vignette_alpha: f32,
    /// `GameRenderer.render`'s confusion blit intensity: additive
    /// `(0.2, 0.4, 0.2) * confusion_alpha` nausea texels, sampled through
    /// vanilla's `2.0 -> 1.0` pose scale.
    pub confusion_alpha: f32,
    pub time_secs: f32,
}

pub const GAMEPLAY_OVERLAY_WGSL: &str = r#"
struct OverlayUniform { effects: vec4<f32>, extra: vec4<f32>, screen: vec4<f32> };
@group(0) @binding(0) var<uniform> overlay: OverlayUniform;
struct Out { @builtin(position) position: vec4<f32> };
@vertex fn vs_main(@builtin(vertex_index) i: u32) -> Out {
    var p = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
    var o: Out; o.position = vec4<f32>(p[i], 0.0, 1.0); return o;
}
@fragment fn fs_main(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = frag.xy / max(overlay.screen.xy, vec2<f32>(1.0));
    let p = uv * 2.0 - 1.0;
    let edge = max(abs(p.x), abs(p.y));
    let t = overlay.extra.w;
    var color = vec3<f32>(0.0); var alpha = 0.0;
    let hurt = overlay.effects.x * smoothstep(0.42, 1.30, edge);
    color = mix(color, vec3<f32>(0.85, 0.015, 0.01), hurt); alpha = max(alpha, hurt * 0.62);
    let water = overlay.effects.z * (0.24 + 0.035 * sin(uv.x * 31.0 + sin(uv.y * 17.0 + t) * 2.0));
    color = mix(color, vec3<f32>(0.02, 0.33, 0.48), water); alpha = max(alpha, water * 0.58);
    let fire_edge = (1.0 - smoothstep(0.03, 0.50, 1.0 - uv.y)) * (0.72 + 0.28 * sin(uv.x * 43.0 + t * 4.0 + sin(uv.x * 15.0)));
    let fire = overlay.effects.y * fire_edge * 0.72;
    color = mix(color, vec3<f32>(1.0, 0.27 + 0.35 * fire_edge, 0.015), fire); alpha = max(alpha, fire);
    let radius = length(p); let angle = atan2(p.y, p.x);
    let portal = overlay.effects.w * (0.22 + 0.12 * sin(radius * 19.0 - angle * 4.0 + t * 1.7));
    color = mix(color, vec3<f32>(0.40, 0.055, 0.62), portal); alpha = max(alpha, portal * 0.55);
    let frost = overlay.extra.x * smoothstep(0.52, 1.16, edge) * 0.48;
    color = mix(color, vec3<f32>(0.53, 0.91, 1.0), frost); alpha = max(alpha, frost);
    let pumpkin = overlay.extra.y * smoothstep(0.50, 0.92, edge);
    color = mix(color, vec3<f32>(0.035, 0.018, 0.008), pumpkin); alpha = max(alpha, pumpkin * 0.88);
    let vignette = overlay.extra.z * smoothstep(0.28, 1.35, radius) * 0.50;
    color = mix(color, vec3<f32>(0.0), vignette); alpha = max(alpha, vignette);
    return vec4<f32>(color, clamp(alpha, 0.0, 0.92));
}
"#;

// ---------------------------------------------------------------------------
// Seamless portal (`megu:portal_seamless_v1` gate family, tags 0x05-0x07)
// ---------------------------------------------------------------------------

/// Maximum seamless gates one frame may stage into the portal pass —
/// mirrors the window's `PortalWorldView` registry cap; extra configs are
/// dropped at [`GpuRenderer::set_seamless_portal_pass_configs`], never
/// queued.
pub const MAX_SEAMLESS_PORTAL_GATES: usize = 8;

/// WGSL for the seamless-gate stencil pass: rasterizes each registered
/// gate's aperture quad — already projected into main-camera NDC by
/// [`build_portal_camera_uniforms`] — into the pass's depth/stencil
/// attachment. One instanced draw per gate writes that gate's slot
/// (`instance_index` selects the uniform entry; the draw's instance range
/// start is the slot) as the stencil reference via `Replace`, so a later
/// masked pass can test `stencil == slot` per gate. No color attachment
/// and no fragment stage: the pass exists purely to mark the aperture
/// silhouette.
pub const PORTAL_STENCIL_WGSL: &str = r#"
struct PortalGate {
    view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,
    aperture_01: vec4<f32>,
    aperture_23: vec4<f32>,
    params: vec4<f32>,
};
struct PortalPassUniforms {
    header: vec4<u32>,
    gates: array<PortalGate, 8>,
};
@group(0) @binding(0) var<uniform> portal: PortalPassUniforms;

struct PortalVertexOut {
    @builtin(position) position: vec4<f32>,
};

// Quad corner order: bottom-left, bottom-right, top-right, top-left —
// triangles (0,1,2) and (0,2,3) cover the aperture exactly once.
const PORTAL_QUAD_ORDER: array<u32, 6> = array<u32, 6>(
    0u, 1u, 2u,
    0u, 2u, 3u,
);

@vertex fn vs_main(
    @builtin(vertex_index) vertex: u32,
    @builtin(instance_index) gate: u32,
) -> PortalVertexOut {
    // Off-screen sentinel: a gate index past `header.x` (or a degenerate
    // aperture the builder collapsed to (2, 2)) lands outside the clip
    // volume, so it rasterizes zero fragments and writes no stencil.
    var corner = vec2<f32>(2.0, 2.0);
    if gate < portal.header.x {
        let index = PORTAL_QUAD_ORDER[min(vertex, 5u)];
        let g = portal.gates[gate];
        switch index {
            case 0u: { corner = g.aperture_01.xy; }
            case 1u: { corner = g.aperture_01.zw; }
            case 2u: { corner = g.aperture_23.xy; }
            default: { corner = g.aperture_23.zw; }
        }
    }
    var out: PortalVertexOut;
    out.position = vec4<f32>(corner, 0.0, 1.0);
    return out;
}
"#;

/// WGSL for the seamless-gate composite pass: one fullscreen triangle
/// per gate samples that gate's destination-view texture and writes it
/// only where the stencil pass marked the aperture (`stencil == slot`,
/// set via `set_stencil_reference`). Depth testing is deliberately off —
/// the frame depth attachment (`Depth32Float`) carries no stencil plane,
/// so near-field occlusion of the portal image is a known wave-slice
/// limitation tracked for the depth-format unification follow-up.
/// Blend is disabled: the portal image is opaque scene content.
pub const PORTAL_COMPOSITE_WGSL: &str = r#"
@group(0) @binding(0) var portal_tex: texture_2d<f32>;
@group(0) @binding(1) var portal_samp: sampler;

struct PortalCompositeOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex fn vs_main(@builtin(vertex_index) vertex: u32) -> PortalCompositeOut {
    // Single oversized triangle covering the whole target.
    var corner = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    var out: PortalCompositeOut;
    out.position = vec4<f32>(corner[vertex], 0.0, 1.0);
    out.uv = corner[vertex] * 0.5 + vec2<f32>(0.5);
    return out;
}

@fragment fn fs_main(in: PortalCompositeOut) -> @location(0) vec4<f32> {
    return textureSample(portal_tex, portal_samp, in.uv);
}
"#;

/// One seamless gate's destination-view configuration for the portal
/// render pass, built by [`build_portal_camera_uniforms`].
#[derive(Clone, Copy, Debug)]
pub struct SeamlessPortalPassConfig {
    /// `SeamlessGateSpec::gate_id` — selects the stencil slot (`index + 1`).
    pub gate_id: u64,
    /// Destination camera `projection * view`, column-major [`Mat4`]
    /// (WGSL `mat4x4<f32>` upload order) with the oblique near plane
    /// already folded into row 2 by [`oblique_clip_projection`].
    pub view_proj: Mat4,
    /// Virtual camera eye in destination-dimension coordinates.
    pub camera_pos: [f32; 3],
    /// Recursion depth actually granted: `spec.max_recursion.min(2)` —
    /// every level is a full destination render pass, so the client
    /// clamps harder than the wire cap (`MAX_GATE_RECURSION = 8`).
    pub recursion_depth: u8,
    /// Destination view camera in [`Camera`] form (position, yaw/pitch
    /// and roll reconstructed from the virtual basis) — feeds
    /// [`ComposedWorldTarget::camera`] for the portal scene pass; its
    /// `view_projection` is *not* used for draws (`view_proj` above
    /// carries the oblique clip instead).
    pub camera: Camera,
    /// Source-gate aperture as four NDC-space `(x, y)` corners under the
    /// main camera — the stencil silhouette. A gate whose rectangle is
    /// degenerate or fully behind the eye collapses to an off-screen
    /// point and rasterizes nothing.
    pub aperture_ndc: [[f32; 2]; 4],
}

/// Rebuild a [`Camera`] from a [`PortalVirtualCamera`]: yaw/pitch come
/// from the forward axis exactly like [`Camera::forward_vector`] inverts
/// them, and `roll_rad` is the signed angle between the virtual right
/// axis and the roll-free camera basis — the same quantity
/// [`Camera::view_matrix`]'s roll rotation reproduces. FOV and clip
/// planes inherit `template` (already vanilla-normalized by the caller).
fn camera_from_portal_virtual(vcam: &PortalVirtualCamera, template: &Camera) -> Camera {
    let f = vcam.forward;
    let pitch_deg = f[1].clamp(-1.0, 1.0).asin().to_degrees();
    let yaw_deg = f[0].atan2(-f[2]).to_degrees();
    let probe = Camera {
        position: template.position,
        yaw_deg,
        pitch_deg,
        fov_deg: template.fov_deg,
        roll_rad: 0.0,
        near: template.near,
        far: template.far,
    };
    let s0 = probe.right_vector();
    let u0 = probe.up_vector();
    let roll_rad = vcam
        .right
        .iter()
        .zip(u0.iter())
        .map(|(a, b)| a * b)
        .sum::<f32>()
        .atan2(
            vcam.right
                .iter()
                .zip(s0.iter())
                .map(|(a, b)| a * b)
                .sum::<f32>(),
        );
    Camera {
        position: vcam.pos.map(|v| v as f32),
        yaw_deg,
        pitch_deg,
        roll_rad,
        ..probe
    }
}

/// `gates[i]` entry of [`PortalPassUniformBlock`], field-for-field the
/// WGSL `PortalGate` struct: `mat4x4` (64 B) + `vec4` (16 B) +
/// `array<vec2<f32>, 4>` (32 B) + `vec4` (16 B) = 128 B, 16 B aligned.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct PortalGateUniformGpu {
    view_proj: [[f32; 4]; 4],
    camera_pos: [f32; 4],
    aperture: [f32; 8],
    params: [f32; 4],
}

/// `portal` uniform for [`PORTAL_STENCIL_WGSL`]: `header.x` is the active
/// gate count, `header.yzw` reserved; `gates` is fixed at
/// [`MAX_SEAMLESS_PORTAL_GATES`] entries so the WGSL array bound and the
/// host stride can never disagree. 16 + 8 * 128 = 1040 B, 16 B aligned.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct PortalPassUniformBlock {
    header: [u32; 4],
    gates: [PortalGateUniformGpu; MAX_SEAMLESS_PORTAL_GATES],
}

/// GPU resources for the seamless portal passes: the stencil-mask
/// pipeline + uniform block + bind group, the composite blit pipeline +
/// texture bind-group layout + sampler (created once), and the per-size
/// `Depth24PlusStencil8` aperture-mask attachment.
struct SeamlessPortalPassGpu {
    stencil_pipeline: wgpu::RenderPipeline,
    stencil_uniforms: wgpu::Buffer,
    stencil_bind_group: wgpu::BindGroup,
    composite_pipeline: wgpu::RenderPipeline,
    composite_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    stencil_texture: wgpu::Texture,
    stencil_view: wgpu::TextureView,
    size: (u32, u32),
}

/// One gate's destination-view render target: an RGBA texture at the
/// world-pass resolution plus the composite bind group sampling it.
/// Entries persist across frames and grow/shrink with the active gate
/// count — a gate that vanishes simply stops being drawn.
struct PortalTargetGpu {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
    size: (u32, u32),
}

/// Compute the destination camera + stencil aperture for one seamless
/// gate against `main_camera` — the frame's render camera *before*
/// [`Camera::with_vanilla_clip_planes`]; the clip-plane normalization is
/// applied here so the projection matches `set_camera`'s frame UBO
/// exactly.
///
/// The destination `view_proj` comes from
/// [`portal_virtual_camera`] (exact depth-mirroring portal transform)
/// followed by [`oblique_clip_projection`] with the gate plane expressed
/// in the virtual camera's own view space — the destination world is
/// clipped at the portal rectangle with no depth leak. `aspect` is the
/// render target's width/height.
///
/// Returns `None` only when the result would carry a non-finite matrix —
/// the proto helpers are total (they sanitize degenerate gate frames to a
/// canonical `+Z` rectangle), so a `None` means the inputs were beyond
/// repair rather than merely unusual.
pub fn build_portal_camera_uniforms(
    main_camera: &Camera,
    gate: &SeamlessGateSpec,
    aspect: f32,
) -> Option<SeamlessPortalPassConfig> {
    let clip_camera = main_camera.with_vanilla_clip_planes();
    let vcam = portal_virtual_camera(
        main_camera.position.map(f64::from),
        main_camera.forward_vector(),
        main_camera.up_vector(),
        gate,
    );
    // Destination view matrix, the same column-major layout
    // `Camera::view_matrix` emits: columns are (right, up, -forward) and
    // the translation row is -dot(axis, eye) / +dot(forward, eye).
    let (f, u, s) = (vcam.forward, vcam.up, vcam.right);
    let e = vcam.pos.map(|v| v as f32);
    let view: Mat4 = [
        [s[0], u[0], -f[0], 0.0],
        [s[1], u[1], -f[1], 0.0],
        [s[2], u[2], -f[2], 0.0],
        [
            -(s[0] * e[0] + s[1] * e[1] + s[2] * e[2]),
            -(u[0] * e[0] + u[1] * e[1] + u[2] * e[2]),
            f[0] * e[0] + f[1] * e[1] + f[2] * e[2],
            1.0,
        ],
    ];
    let proj = clip_camera.projection_matrix(aspect);
    let view_proj = mat4_mul(&proj, &view);
    let clipped = oblique_clip_projection(
        view_proj_row_major(&view_proj),
        vcam.near_clip_plane_view,
    );
    // Back to column-major for the WGSL `mat4x4<f32>` upload.
    let mut view_proj_out = [[0.0f32; 4]; 4];
    for col in 0..4 {
        for row in 0..4 {
            view_proj_out[col][row] = clipped[row][col];
        }
    }
    // Source-gate rectangle corners -> main camera clip -> NDC: the
    // stencil silhouette is exactly the aperture as the main camera sees
    // it. Corner order is gate-local (right, up): bottom-left,
    // bottom-right, top-right, top-left — matching PORTAL_QUAD_ORDER.
    let frame = gate.source_frame();
    let main_view_proj = mat4_mul(&proj, &clip_camera.view_matrix());
    let mut aperture_ndc = [[2.0f32; 2]; 4];
    let mut degenerate = !e.iter().all(|v| v.is_finite());
    for (i, (sx, sy)) in [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
        .iter()
        .enumerate()
    {
        let corner = [
            frame.center[0]
                + f64::from(frame.right[0])
                    * f64::from(frame.half_width)
                    * f64::from(*sx)
                + f64::from(frame.up[0]) * f64::from(frame.half_height) * f64::from(*sy),
            frame.center[1]
                + f64::from(frame.right[1])
                    * f64::from(frame.half_width)
                    * f64::from(*sx)
                + f64::from(frame.up[1]) * f64::from(frame.half_height) * f64::from(*sy),
            frame.center[2]
                + f64::from(frame.right[2])
                    * f64::from(frame.half_width)
                    * f64::from(*sx)
                + f64::from(frame.up[2]) * f64::from(frame.half_height) * f64::from(*sy),
        ];
        let clip = mat4_mul_vec4(
            &main_view_proj,
            [corner[0] as f32, corner[1] as f32, corner[2] as f32, 1.0],
        );
        // `w <= 0` puts the corner behind the eye: extrapolating NDC would
        // mirror the silhouette, so the whole quad collapses off-screen
        // instead — a partially-visible gate is a server-side contract
        // violation this pass refuses to guess at.
        if !(clip[3] > 0.0) || !clip.iter().all(|v| v.is_finite()) {
            degenerate = true;
            break;
        }
        aperture_ndc[i] = [clip[0] / clip[3], clip[1] / clip[3]];
    }
    if degenerate {
        aperture_ndc = [[2.0; 2]; 4];
    }
    if !view_proj_out.iter().flatten().all(|v| v.is_finite()) {
        return None;
    }
    Some(SeamlessPortalPassConfig {
        gate_id: gate.gate_id,
        view_proj: view_proj_out,
        camera_pos: e,
        recursion_depth: gate.max_recursion.min(2),
        camera: camera_from_portal_virtual(&vcam, &clip_camera),
        aperture_ndc,
    })
}

/// The full-voxel shape a block state without an extracted shape falls back
/// to — the outline Megu drew for every target before the shape data landed.
const FULL_VOXEL_SHAPE: Aabb = Aabb {
    min: [0.0; 3],
    max: [1.0; 3],
};

/// The block outline's `setColor(0, 0, 0, 0.4f)` byte alpha.
const SELECTION_OUTLINE_RGBA: [u8; 4] = [0, 0, 0, 115];

/// World-space outline of the targeted block's real selection shape:
/// `LevelRenderer.renderHitOutline` draws
/// `state.getShape(level, pos, CollisionContext.of(entity))` through
/// `renderShape`, whose `VoxelShape.forAllEdges` walk is
/// [`megu_kernel::debug_chords::voxel_shape_edges`]. `boxes` are that shape in
/// local voxel coordinates; an empty shape outlines the full voxel.
pub fn block_selection_outline_lines(pos: [i32; 3], boxes: &[Aabb]) -> Vec<DebugLine> {
    let origin = [pos[0] as f32, pos[1] as f32, pos[2] as f32];
    let shape: &[Aabb] = if boxes.is_empty() {
        std::slice::from_ref(&FULL_VOXEL_SHAPE)
    } else {
        boxes
    };
    voxel_shape_edges(shape)
        .into_iter()
        .map(|(start, end)| DebugLine {
            start: [start[0] + origin[0], start[1] + origin[1], start[2] + origin[2]],
            end: [end[0] + origin[0], end[1] + origin[1], end[2] + origin[2]],
            rgba: SELECTION_OUTLINE_RGBA,
        })
        .collect()
}

/// Encode tightly packed RGBA8 pixels as a PNG without adding a crate
/// dependency. The encoder uses valid uncompressed DEFLATE blocks.
pub fn write_rgba_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let row = (width as usize)
        .checked_mul(4)
        .ok_or("PNG dimensions overflow")?;
    let expected = row
        .checked_mul(height as usize)
        .ok_or("PNG dimensions overflow")?;
    if width == 0 || height == 0 || rgba.len() != expected {
        return Err("RGBA byte length does not match nonzero PNG dimensions".into());
    }
    let raw_len = (row + 1)
        .checked_mul(height as usize)
        .ok_or("PNG dimensions overflow")?;
    let mut raw = Vec::with_capacity(raw_len);
    for scanline in rgba.chunks_exact(row) {
        raw.push(0);
        raw.extend_from_slice(scanline);
    }
    let mut zlib = Vec::with_capacity(raw.len() + raw.len() / 65535 * 5 + 8);
    zlib.extend_from_slice(&[0x78, 0x01]);
    for (index, block) in raw.chunks(65535).enumerate() {
        zlib.push(u8::from((index + 1) * 65535 >= raw.len()));
        let len = block.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in &raw {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    append_png_chunk(&mut png, *b"IHDR", &ihdr);
    append_png_chunk(&mut png, *b"IDAT", &zlib);
    append_png_chunk(&mut png, *b"IEND", &[]);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
    }
    std::fs::write(path, png).map_err(|error| error.to_string())
}

/// Write a screenshot PNG off the render thread so F2 never blocks frame pacing.
pub fn spawn_rgba_png_write(
    path: PathBuf,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
) -> Result<(), String> {
    std::thread::Builder::new()
        .name("megu-screenshot".into())
        .spawn(move || match write_rgba_png(&path, width, height, &rgba) {
            Ok(()) => eprintln!("[screenshot] saved {}", path.display()),
            Err(error) => eprintln!("[screenshot] failed: {error}"),
        })
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Minecraft-style screenshot name under `<game_dir>/screenshots`.
pub fn screenshot_output_path(game_dir: &Path, unix_secs: u64) -> PathBuf {
    game_dir
        .join("screenshots")
        .join(format!("Megu_{unix_secs}.png"))
}

fn append_png_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let mut crc = !0u32;
    for byte in kind.iter().chain(data) {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    out.extend_from_slice(&(!crc).to_be_bytes());
}

fn upload_color_texture(
    ctx: &GpuDevice,
    label: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> wgpu::Texture {
    let texture = create_srgb_color_texture(&ctx.device, label, width, height, 1);
    write_rgba8_subresource(&ctx.queue, texture.as_image_copy(), texture.size(), rgba);
    texture
}

struct HeldMapTexture {
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    source: Arc<HudMap>,
    with_assets: bool,
}

const MAP_EDGE: usize = megu_client::world::MAP_SIDE;

fn compose_map_pixels(map: &HudMap, assets: Option<&VanillaAtlasExtras>) -> Vec<[u8; 4]> {
    let mut rgba = vec![[213, 187, 135, 255]; MAP_EDGE * MAP_EDGE];
    let background = assets.and_then(VanillaAtlasExtras::map_background);
    for (i, pixel) in rgba.iter_mut().enumerate() {
        if let Some(color) = map.pixels.get(i).filter(|color| color[3] != 0) {
            *pixel = *color;
        } else if let Some(bg) = background {
            let x = (i % MAP_EDGE) * bg.width as usize / MAP_EDGE;
            let y = (i / MAP_EDGE) * bg.height as usize / MAP_EDGE;
            blend_map_pixel(pixel, image_pixel(bg, x, y));
        }
    }
    for icon in &map.icons {
        paint_map_icon(&mut rgba, icon, assets);
    }
    rgba
}

fn image_pixel(image: &crate::title_branding::RgbaImage, x: usize, y: usize) -> [u8; 4] {
    let start = (y * image.width as usize + x) * 4;
    image.rgba[start..start + 4]
        .try_into()
        .expect("RGBA image pixel")
}

fn blend_map_pixel(dst: &mut [u8; 4], src: [u8; 4]) {
    let alpha = u16::from(src[3]);
    for i in 0..3 {
        dst[i] = ((u16::from(src[i]) * alpha + u16::from(dst[i]) * (255 - alpha)) / 255) as u8;
    }
}

fn paint_map_icon(rgba: &mut [[u8; 4]], icon: &HudMapIcon, assets: Option<&VanillaAtlasExtras>) {
    // `HudMapIcon.kind` is the `map_decorations` registry ordinal from the
    // pinned world-facts artifact — the sprite name is data, not a literal.
    let sprite = map_decoration_facts()
        .and_then(|facts| facts.sprite(icon.kind))
        .and_then(|name| assets?.map_decoration(name));
    let cx = f32::from(icon.x) / 2.0 + 64.0;
    let cy = f32::from(icon.z) / 2.0 + 64.0;
    let (sin, cos) = (f32::from(icon.direction & 15) * std::f32::consts::TAU / 16.0).sin_cos();
    // Inverse rotate and nearest-sample an 8×8 marker. Clip at the map
    // edge instead of wrapping (off-map markers sit right on that edge).
    for y in (cy as i32 - 6).max(0)..(cy as i32 + 7).min(MAP_EDGE as i32) {
        for x in (cx as i32 - 6).max(0)..(cx as i32 + 7).min(MAP_EDGE as i32) {
            let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
            let u = (cos * dx + sin * dy + 4.0) / 8.0;
            let v = (-sin * dx + cos * dy + 4.0) / 8.0;
            if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                continue;
            }
            let marker = sprite.map_or_else(
                || fallback_map_icon(icon.kind, (u * 8.0) as i32, (v * 8.0) as i32),
                |image| {
                    image_pixel(
                        image,
                        (u * image.width as f32) as usize,
                        (v * image.height as f32) as usize,
                    )
                },
            );
            blend_map_pixel(&mut rgba[y as usize * MAP_EDGE + x as usize], marker);
        }
    }
}

fn fallback_map_icon(kind: i32, x: i32, y: i32) -> [u8; 4] {
    let dx = (x - 3).abs();
    let dy = (y - 3).abs();
    let fill = match kind {
        0 => y <= 5 && dx <= (y / 2).min(2),
        4 | 26 => dx == dy,
        _ => dx + dy <= 3,
    };
    if !fill {
        return [0; 4];
    }
    match kind {
        0 | 6 | 7 => [252, 251, 233, 255],
        2 | 4 | 26 => [171, 33, 24, 255],
        3 | 9 => [22, 72, 159, 255],
        _ => [47, 75, 40, 255],
    }
}

// ---------------------------------------------------------------------------
// Vanilla 1.21.1 map decoration facts + quad geometry
//
// Bytecode owners (pinned 1.21.1 client jar, official mappings):
// - `MapRenderer.MapInstance.render` (`fic$a.a(fbi,gez,ZI)`): the 128×128
//   map surface at `z = -0.01` and per-decoration quads at
//   `z = rendered_index * -0.001`; the `show_on_frame` flag gates each
//   decoration on `MapDecoration.renderOnFrame()` (`eqn.b` → `eqo.c`,
//   `MapDecorationType.showOnItemFrame`).
// - `ItemInHandRenderer.renderMap` (`gev.a(fbi,gez,int,cuq)`): the held-map
//   parchment quad on `[-7, 135]` and the `map_background*` texture pick.
// - `ItemInHandRenderer.renderOneHandedMap`/`renderTwoHandedMap`
//   (`gev.a(fbi,gez,int,float,btg,float,cuq)` /
//   `a(fbi,gez,int,float,float,float)`): first-person held-map poses.
// - `ItemFrameRenderer.render` map branch (`glg.a(cja,...)`): the
//   item-frame map canvas and glow-frame light.
// ---------------------------------------------------------------------------

/// One `map_decorations` row of `assets/vanilla_world_facts_1211.json`
/// (`tools/vanilla_world_facts.py` disassembles `MapDecorationTypes.<clinit>`
/// of the pinned client jar). Registry order is the `kind` ordinal that
/// `HudMapIcon.kind` carries.
#[derive(Clone, Debug)]
pub struct MapDecorationFact {
    /// Registry id, e.g. `minecraft:player`.
    pub id: String,
    /// `map/decorations/<sprite>.png` member name, e.g. `player`.
    pub sprite: String,
    /// `MapDecorationType.showOnItemFrame` — the only per-type gate
    /// `MapInstance.render` applies when the caller passes `frame_only`.
    pub show_on_item_frame: bool,
    /// `MapDecorationType.mapColor` packed id (`-1` = none).
    pub map_color: i64,
    /// `MapDecorationType.explorationMapElement`.
    pub exploration_map_element: bool,
    /// `MapDecorationType.trackCount` (the artifact stores it as a bool:
    /// whether the type tracks banner counts at all).
    pub track_count: bool,
}

/// The validated `map_decorations` table, in registry order.
#[derive(Debug)]
pub struct MapDecorationFacts {
    rows: Vec<MapDecorationFact>,
}

impl MapDecorationFacts {
    /// Number of registry entries (35 for the 1.21.1 artifact).
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Registry entry at `kind` (`HudMapIcon.kind`), or `None` when the
    /// ordinal is outside the table.
    pub fn get(&self, kind: i32) -> Option<&MapDecorationFact> {
        usize::try_from(kind).ok().and_then(|i| self.rows.get(i))
    }

    /// `map/decorations` sprite name for `kind`, consumed by
    /// [`VanillaAtlasExtras::map_decoration`].
    pub fn sprite(&self, kind: i32) -> Option<&str> {
        self.get(kind).map(|row| row.sprite.as_str())
    }

    /// `MapDecorationType.showOnItemFrame` for `kind`.
    pub fn show_on_item_frame(&self, kind: i32) -> bool {
        self.get(kind).is_some_and(|row| row.show_on_item_frame)
    }

    /// Decoration ordinals `MapInstance.render` emits when the caller's
    /// `frame_only` flag is set (`glg` item frames, `fpc` cartography
    /// preview): every kind whose type has `show_on_item_frame`, in
    /// registry order. Held maps pass `frame_only = false` and draw all.
    pub fn frame_visible_kinds(&self) -> Vec<i32> {
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.show_on_item_frame)
            .map(|(i, _)| i as i32)
            .collect()
    }
}

const WORLD_FACTS_ARTIFACT: &str = "vanilla_world_facts_1211.json";
const WORLD_FACTS_GENERATOR: &str = "tools/vanilla_world_facts.py";
const WORLD_FACTS_FORMAT: u64 = 1;
const WORLD_FACTS_EXTRACTOR_VERSION: u64 = 1;
const WORLD_FACTS_JAR_SHA1: &str = "30c73b1c5da787909b2f73340419fdf13b9def88";
const WORLD_FACTS_MINECRAFT: &str = "1.21.1";
const WORLD_FACTS_DECORATIONS: usize = 35;

const WORLD_FACTS_JSON_LIMITS: megu_core::json::JsonLimits = megu_core::json::JsonLimits {
    max_depth: 8,
    max_nodes: 100_000,
    max_bytes: 1024 * 1024,
};

enum WorldFactsSlot {
    Loaded(&'static MapDecorationFacts),
    Missing(String),
}

static WORLD_FACTS_ACTIVE: OnceLock<WorldFactsSlot> = OnceLock::new();

/// Candidate locations for the pinned artifact, mirroring the
/// `kernel_asset_dirs`/`map_color_candidates` search order: the
/// `MEGU_VERSION_DIR` override first, then `assets/` beside the working
/// directory, `../assets`, and the executable's ancestors.
fn world_facts_candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(dir) = std::env::var_os(megu_client::cli::VERSION_DIR_ENV) {
        if !dir.is_empty() {
            paths.push(PathBuf::from(dir).join(WORLD_FACTS_ARTIFACT));
        }
    }
    let mut dirs = vec![PathBuf::from("assets"), PathBuf::from("../assets")];
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(6) {
            dirs.push(ancestor.join("assets"));
        }
    }
    for dir in dirs {
        paths.push(dir.join(WORLD_FACTS_ARTIFACT));
    }
    paths
}

fn install_world_facts() -> &'static WorldFactsSlot {
    WORLD_FACTS_ACTIVE.get_or_init(|| {
        let mut searched = Vec::new();
        for candidate in world_facts_candidates() {
            searched.push(candidate.display().to_string());
            if !candidate.is_file() {
                continue;
            }
            return match MapDecorationFacts::load(&candidate) {
                Ok(facts) => WorldFactsSlot::Loaded(Box::leak(Box::new(facts))),
                Err(error) => {
                    let reason = format!("{}: {error}", candidate.display());
                    eprintln!("megu-client-gpu: map decorations: {reason}");
                    WorldFactsSlot::Missing(reason)
                }
            };
        }
        let reason = format!(
            "{WORLD_FACTS_ARTIFACT} not found (searched {}); map decorations fall \
             back to procedural markers",
            searched.join(", ")
        );
        eprintln!("megu-client-gpu: map decorations: {reason}");
        WorldFactsSlot::Missing(reason)
    })
}

/// Process-wide `map_decorations` facts, or `None` (already logged) when the
/// artifact is absent or fails provenance — callers degrade to
/// [`fallback_map_icon`], never to a silent different table.
pub fn map_decoration_facts() -> Option<&'static MapDecorationFacts> {
    match install_world_facts() {
        WorldFactsSlot::Loaded(facts) => Some(facts),
        WorldFactsSlot::Missing(_) => None,
    }
}

/// Test hook: parse facts from in-memory JSON without touching the
/// process-wide slot.
#[cfg(test)]
fn map_decoration_facts_from_json(text: &str) -> Result<MapDecorationFacts, String> {
    MapDecorationFacts::parse(text)
}

impl MapDecorationFacts {
    fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        Self::parse(&text)
    }

    fn parse(text: &str) -> Result<Self, String> {
        use megu_core::json::JsonValue;
        let root = megu_core::json::parse_json_with_limits(text, WORLD_FACTS_JSON_LIMITS, true)
            .map_err(|error| format!("not valid JSON: {error}"))?;
        let number = |key: &str| -> Result<u64, String> {
            root.get(key)
                .and_then(JsonValue::as_u64)
                .ok_or_else(|| format!("{key} is missing or not an integer"))
        };
        if number("format")? != WORLD_FACTS_FORMAT {
            return Err("format is not supported".into());
        }
        if !(WORLD_FACTS_EXTRACTOR_VERSION..=2).contains(&number("extractor_version")?) {
            return Err("extractor_version is not supported".into());
        }
        let generated_by = root
            .get("generated_by")
            .and_then(JsonValue::as_str)
            .ok_or("generated_by is missing")?;
        if generated_by != WORLD_FACTS_GENERATOR {
            return Err(format!(
                "artifact was generated by {generated_by:?}, expected {WORLD_FACTS_GENERATOR:?}"
            ));
        }
        let jar_sha1 = root
            .get("jar_sha1")
            .and_then(JsonValue::as_str)
            .ok_or("jar_sha1 is missing")?;
        if jar_sha1 != WORLD_FACTS_JAR_SHA1 {
            return Err(format!(
                "artifact was derived from jar {jar_sha1}, this renderer reads \
                 {WORLD_FACTS_JAR_SHA1}"
            ));
        }
        let minecraft = root
            .get("minecraft")
            .and_then(JsonValue::as_str)
            .ok_or("minecraft is missing")?;
        if minecraft != WORLD_FACTS_MINECRAFT {
            return Err(format!("artifact is for {minecraft:?}, expected 1.21.1"));
        }
        let decorations = root
            .get("map_decorations")
            .and_then(JsonValue::as_array)
            .ok_or("map_decorations is not an array")?;
        if decorations.len() != WORLD_FACTS_DECORATIONS {
            return Err(format!(
                "map_decorations has {} entries, expected {WORLD_FACTS_DECORATIONS}",
                decorations.len()
            ));
        }
        let mut rows = Vec::with_capacity(decorations.len());
        let mut sprites = std::collections::HashSet::new();
        for (index, entry) in decorations.iter().enumerate() {
            let text = |key: &str| -> Result<String, String> {
                entry
                    .get(key)
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| format!("map_decorations[{index}].{key} is missing"))
            };
            let id = text("id")?;
            let sprite = text("sprite")?;
            if !sprites.insert(sprite.clone()) {
                return Err(format!(
                    "map_decorations[{index}] duplicates sprite {sprite:?}"
                ));
            }
            rows.push(MapDecorationFact {
                id,
                sprite,
                show_on_item_frame: entry
                    .get("show_on_item_frame")
                    .and_then(JsonValue::as_bool)
                    .ok_or_else(|| {
                        format!("map_decorations[{index}].show_on_item_frame is missing")
                    })?,
                map_color: entry
                    .get("map_color")
                    .and_then(JsonValue::as_i64)
                    .ok_or_else(|| format!("map_decorations[{index}].map_color is missing"))?,
                exploration_map_element: entry
                    .get("exploration_map_element")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false),
                track_count: entry
                    .get("track_count")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false),
            });
        }
        Ok(Self { rows })
    }
}

/// Map pixel grid edge shared by `MapItemSavedData` and the map texture.
pub const MAP_SURFACE_EDGE: f32 = 128.0;
/// `MapInstance.render` emits the map surface at `z = -0.01`.
pub const MAP_SURFACE_Z: f32 = -0.01;
/// `MapInstance.render` decoration quad depth step:
/// `rendered_index as f32 * -0.001`.
pub const MAP_DECORATION_Z_STEP: f32 = -0.001;
/// `ItemInHandRenderer.renderMap` scales the map item model by `0.38`,
/// recentres by `(-0.5, -0.5, 0)`, then maps one map pixel to
/// `1/128 = 0.0078125` world units.
pub const HELD_MAP_ITEM_SCALE: f32 = 0.38;
pub const HELD_MAP_PIXEL_SCALE: f32 = 0.0078125;
/// Parchment quad bounds in map-pixel units: vanilla draws the quad on the
/// inclusive `[-7, 135]` square so the 128×128 canvas sits inset inside it.
pub const HELD_MAP_PARCHMENT_MIN: f32 = -7.0;
pub const HELD_MAP_PARCHMENT_MAX: f32 = 135.0;
/// Parchment quad `(x, y, z, u, v)` emission order from
/// `ItemInHandRenderer.renderMap` (`gev` offsets 117–260).
pub const HELD_MAP_PARCHMENT_VERTS: [(f32, f32, f32, f32, f32); 4] = [
    (-7.0, 135.0, 0.0, 0.0, 1.0),
    (135.0, 135.0, 0.0, 1.0, 1.0),
    (135.0, -7.0, 0.0, 1.0, 0.0),
    (-7.0, -7.0, 0.0, 0.0, 0.0),
];
/// `MapInstance.render` map-surface quad `(x, y, u, v)` emission order at
/// `z = MAP_SURFACE_Z` (`fic$a` offsets 46–185).
pub const MAP_SURFACE_VERTS: [(f32, f32, f32, f32); 4] = [
    (0.0, 128.0, 0.0, 1.0),
    (128.0, 128.0, 1.0, 1.0),
    (128.0, 0.0, 1.0, 0.0),
    (0.0, 0.0, 0.0, 0.0),
];
/// `MapInstance.render` decoration sprite-quad template `(x, y)`:
/// `(-1,1)`, `(1,1)`, `(1,-1)`, `(-1,-1)` with the decoration texture's UV
/// rect, every vertex at [`map_decoration_depth`].
pub const MAP_DECORATION_QUAD_XY: [(f32, f32); 4] =
    [(-1.0, 1.0), (1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)];
/// Glow item frames force `LightTexture.FULL_BRIGHT`-class map light
/// (`glg` offset 388: `15728850`); every other frame passes packed light.
pub const ITEM_FRAME_GLOW_MAP_LIGHT: i32 = 15_728_850;
/// Cartography previews and GUI map blits use fullbright `15728880`
/// (`fpc` offset 371, `fic.a` call sites).
pub const MAP_GUI_FULLBRIGHT_LIGHT: i32 = 15_728_880;

/// One `PoseStack` operation in vanilla call order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MapPoseOp {
    /// `mulPose(Axis.XP.rotationDegrees(degrees))`.
    RotateX(f32),
    /// `mulPose(Axis.YP.rotationDegrees(degrees))`.
    RotateY(f32),
    /// `mulPose(Axis.ZP.rotationDegrees(degrees))`.
    RotateZ(f32),
    Translate(f32, f32, f32),
    Scale(f32, f32, f32),
    PushPose,
    PopPose,
}

/// Depth of decoration quad `rendered_index` below the decoration plane:
/// `rendered_index as f32 * MAP_DECORATION_Z_STEP`. Only decorations that
/// pass the `frame_only`/`renderOnFrame` gate consume an index — filtered
/// decorations do not advance the layering counter (`fic$a` offset 237
/// skips the `iinc`).
pub fn map_decoration_depth(rendered_index: u32) -> f32 {
    rendered_index as f32 * MAP_DECORATION_Z_STEP
}

/// `MapInstance.render` per-decoration pose (`fic$a.a` offsets 240–317):
/// push → translate `(x/2+64, y/2+64, -0.02)` → ZP `rot * 360 / 16`
/// (= `rot * 22.5°`; the `& 15` mirrors the `MapDecoration` record's
/// 4-bit rotation invariant) → scale `(4,4,3)` → translate
/// `(-0.125, 0.125, 0)` → emit the sprite quad (`MAP_DECORATION_QUAD_XY` +
/// sprite UVs) at [`map_decoration_depth`] → pop. `x`/`y` are the
/// `MapDecoration` bytes (`HudMapIcon.x`/`z`); `rot` is
/// `HudMapIcon.direction`. The depth is a vertex attribute, not a pose
/// op, so it is queried separately.
pub fn map_decoration_pose(x: i8, y: i8, rot: u8) -> [MapPoseOp; 6] {
    [
        MapPoseOp::PushPose,
        MapPoseOp::Translate(f32::from(x) / 2.0 + 64.0, f32::from(y) / 2.0 + 64.0, -0.02),
        MapPoseOp::RotateZ(f32::from(rot & 15) * 22.5),
        MapPoseOp::Scale(4.0, 4.0, 3.0),
        MapPoseOp::Translate(-0.125, 0.125, 0.0),
        MapPoseOp::PopPose,
    ]
}

/// `ItemInHandRenderer.renderMap` fixed pose (`gev.a(fbi,gez,int,cuq)`
/// offsets 0–56): YP 180°, ZP 180°, item scale `0.38`, centre
/// `(-0.5,-0.5,0)`, then map-pixel scale `1/128`.
pub fn held_map_item_pose() -> [MapPoseOp; 5] {
    [
        MapPoseOp::RotateY(180.0),
        MapPoseOp::RotateZ(180.0),
        MapPoseOp::Scale(
            HELD_MAP_ITEM_SCALE,
            HELD_MAP_ITEM_SCALE,
            HELD_MAP_ITEM_SCALE,
        ),
        MapPoseOp::Translate(-0.5, -0.5, 0.0),
        MapPoseOp::Scale(
            HELD_MAP_PIXEL_SCALE,
            HELD_MAP_PIXEL_SCALE,
            HELD_MAP_PIXEL_SCALE,
        ),
    ]
}

/// `ItemInHandRenderer.calculateMapTilt` (`gev.a(F)F` offsets 0–38):
/// `clamp(1.1 - progress / 45, 0, 1)` fed through `-cos(f * π) / 2 + 0.5`.
pub fn held_map_tilt(progress: f32) -> f32 {
    let f = (1.0 - progress / 45.0 + 0.1).clamp(0.0, 1.0);
    0.5 - 0.5 * (f * std::f32::consts::PI).cos()
}

/// `ItemInHandRenderer.renderOneHandedMap`
/// (`gev.a(fbi,gez,int,float,btg,float,cuq)` offsets 0–228): the
/// map-pose half of the sequence — `translate(sign*0.125, -0.125, 0)`, an
/// optional `renderPlayerArm` sub-draw (push → ZP `sign*10°` → arm model →
/// pop, omitted here because arm geometry belongs to the viewmodel pass and
/// never touches the map pose), then the map quad transform ending in
/// [`held_map_item_pose`]. `sign` is `+1` for the right hand, `-1` for the
/// left.
pub fn one_handed_map_pose(
    arm_right: bool,
    equipped_progress: f32,
    swing_progress: f32,
) -> Vec<MapPoseOp> {
    let sign = if arm_right { 1.0 } else { -1.0 };
    let mut ops = Vec::with_capacity(16);
    ops.push(MapPoseOp::Translate(sign * 0.125, -0.125, 0.0));
    ops.push(MapPoseOp::PushPose);
    ops.push(MapPoseOp::Translate(
        sign * 0.51,
        -0.08 + equipped_progress * -1.2,
        -0.75,
    ));
    let g = swing_progress.sqrt();
    let h = (g * std::f32::consts::PI).sin();
    let i = -0.5 * h;
    let j = 0.4 * (g * std::f32::consts::TAU).sin();
    let k = -0.3 * (swing_progress * std::f32::consts::PI).sin();
    ops.push(MapPoseOp::Translate(sign * i, j - 0.3 * h, k));
    ops.push(MapPoseOp::RotateX(h * -45.0));
    ops.push(MapPoseOp::RotateY(sign * h * -30.0));
    ops.extend(held_map_item_pose());
    ops.push(MapPoseOp::PopPose);
    ops
}

/// `ItemInHandRenderer.renderTwoHandedMap`
/// (`gev.a(fbi,gez,int,float,float,float)` offsets 0–191): both
/// `renderMapHand` arm sub-renders inside one push/pop + YP 90° (omitted —
/// arm geometry belongs to the viewmodel pass and never touches the map
/// pose) sit between the tilt rotation and the final `scale(2,2,2)` +
/// [`held_map_item_pose`].
///
/// Argument roles follow the bytecode locals: `tilt_progress` feeds
/// [`held_map_tilt`], `bob_progress` scales the `-1.2` dip term, and
/// `swing_progress` feeds the `sqrt`/`sin` envelope (`fload 4/5/6`).
pub fn two_handed_map_pose(
    tilt_progress: f32,
    bob_progress: f32,
    swing_progress: f32,
) -> Vec<MapPoseOp> {
    let g = swing_progress.sqrt();
    let f8 = -0.2 * (swing_progress * std::f32::consts::PI).sin();
    let f9 = -0.4 * (g * std::f32::consts::PI).sin();
    let tilt = held_map_tilt(tilt_progress);
    let mut ops = vec![
        MapPoseOp::Translate(0.0, -f8 / 2.0, f9),
        MapPoseOp::Translate(0.0, 0.04 + bob_progress * -1.2 + tilt * -0.5, -0.72),
        MapPoseOp::RotateX(tilt * -85.0),
    ];
    let f11 = (g * std::f32::consts::PI).sin();
    ops.push(MapPoseOp::RotateX(f11 * 20.0));
    ops.push(MapPoseOp::Scale(2.0, 2.0, 2.0));
    ops.extend(held_map_item_pose());
    ops
}

/// `ItemFrameRenderer.render` map-branch pose ops (`glg.a` offsets
/// 248–419), starting after the entity-level orientation (negated render
/// offset + XP `xRot` + YP `180 - yRot`, owned by the entity renderer):
/// `translate(0, 0, if entity_invisible {0.5} else {0.4375})`, then ZP
/// `yaw * 360 / 8` (= `yaw * 45°`) where `yaw = holds_map ?
/// (rotation % 4) * 2 : rotation` snaps map frames to the four
/// map-legal facings. When the frame holds a map (`holds_map`, the
/// `eqr` map-item check at offset 274), the map canvas continues with ZP
/// 180°, scale `1/128`, `translate(-64,-64,0)`, `translate(0,0,-1)` — the
/// map render itself is emitted by the caller with
/// [`ITEM_FRAME_GLOW_MAP_LIGHT`] or packed light.
pub fn item_frame_map_pose(
    entity_invisible: bool,
    rotation: i32,
    holds_map: bool,
) -> Vec<MapPoseOp> {
    let yaw = if holds_map {
        (rotation % 4) * 2
    } else {
        rotation
    };
    let mut ops = vec![
        MapPoseOp::Translate(0.0, 0.0, if entity_invisible { 0.5 } else { 0.4375 }),
        MapPoseOp::RotateZ(yaw as f32 * 45.0),
    ];
    if holds_map {
        ops.push(MapPoseOp::RotateZ(180.0));
        ops.push(MapPoseOp::Scale(
            HELD_MAP_PIXEL_SCALE,
            HELD_MAP_PIXEL_SCALE,
            HELD_MAP_PIXEL_SCALE,
        ));
        ops.push(MapPoseOp::Translate(-64.0, -64.0, 0.0));
        ops.push(MapPoseOp::Translate(0.0, 0.0, -1.0));
    }
    ops
}

/// `ItemFrameRenderer` map light (`glg.a` offsets 388–397 + helper at
/// 280–289): glow item frames force `15728850`, everything else keeps the
/// packed entity light.
pub fn item_frame_map_light(glow_item_frame: bool, packed_light: i32) -> i32 {
    if glow_item_frame {
        ITEM_FRAME_GLOW_MAP_LIGHT
    } else {
        packed_light
    }
}

/// Label-caption z offset under the decoration plane (`fic$a.a` offset
/// 665: `-0.025`).
pub const MAP_DECORATION_LABEL_Z: f32 = -0.025;
/// Extra lift applied to the caption text itself (`fic$a.a` offset 683:
/// `translate(0,0,-0.1)` after the uniform scale).
pub const MAP_DECORATION_LABEL_TEXT_LIFT: f32 = -0.1;
/// Caption scale ceiling: `ayo.a(FFF)` is `Mth.clamp`, so
/// `scale = clamp(25 / text_width, 0, 6/9)` (`fic$a.a` offsets 597–618).
pub const MAP_DECORATION_LABEL_SCALE_MAX: f32 = 6.0 / 9.0;

/// `MapInstance.render` caption scale (`fic$a.a` offsets 597–618):
/// `Mth.clamp(25.0 / text_width, 0.0, 6.0/9.0)` where `text_width` is
/// `Font.width(label)` (`fhx.a(Lxe;)I` at offset 593).
pub fn map_decoration_label_scale(text_width: f32) -> f32 {
    (25.0 / text_width).clamp(0.0, MAP_DECORATION_LABEL_SCALE_MAX)
}

/// `MapInstance.render` label-caption pose ops (`fic$a.a` offsets
/// 623–717), emitted only when `MapDecoration.label` (`eqn.g()`) is
/// present — after the sprite quad's pop, before the loop's `iinc`:
/// push → translate `(x/2+64 - text_width*scale/2, y/2+64 + 4,
/// -0.025)` → scale `(scale, scale, 1)` → translate `(0,0,-0.1)` → the
/// `Font.drawInBatch` call itself (component at `(0,0)`, color `-1`,
/// `DisplayMode.NORMAL`, packed light, background `0x80000000`) → pop.
/// The draw is not a pose op; apply [`map_decoration_label_scale`] for
/// `scale` and emit text between the last translate and the pop.
pub fn map_decoration_label_pose(x: i8, y: i8, text_width: f32) -> Vec<MapPoseOp> {
    let scale = map_decoration_label_scale(text_width);
    vec![
        MapPoseOp::PushPose,
        MapPoseOp::Translate(
            f32::from(x) / 2.0 + 64.0 - text_width * scale / 2.0,
            f32::from(y) / 2.0 + 64.0 + 4.0,
            MAP_DECORATION_LABEL_Z,
        ),
        MapPoseOp::Scale(scale, scale, 1.0),
        MapPoseOp::Translate(0.0, 0.0, MAP_DECORATION_LABEL_TEXT_LIFT),
        MapPoseOp::PopPose,
    ]
}

/// `MapInstance.render`'s decoration gate (`fic$a.a` offset 225): a
/// decoration emits when `!frame_only || decoration.renderOnFrame()`.
/// `frame_only` is the caller's boolean — `false` for held maps (`gev`
/// offset 642), `true` for item frames (`glg` offset 416) and the
/// cartography preview (`fpc` offset 62). `render_on_frame` is
/// `MapDecorationType.showOnItemFrame` from the world-facts artifact.
pub fn map_decoration_renders(frame_only: bool, render_on_frame: bool) -> bool {
    !frame_only || render_on_frame
}

fn decoded_texture_is_valid(ctx: &GpuDevice, width: u32, height: u32, rgba: &[u8]) -> bool {
    let max_dim = ctx.device.limits().max_texture_dimension_2d;
    width > 0
        && height > 0
        && width <= max_dim
        && height <= max_dim
        && u64::from(width)
            .checked_mul(u64::from(height))
            .and_then(|px| px.checked_mul(4))
            .and_then(|bytes| usize::try_from(bytes).ok())
            == Some(rgba.len())
}

fn upload_data_texture(
    ctx: &GpuDevice,
    label: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> wgpu::Texture {
    let texture = create_linear_data_texture(&ctx.device, label, width, height, 1);
    write_rgba8_subresource(&ctx.queue, texture.as_image_copy(), texture.size(), rgba);
    texture
}

fn upload_world_image(ctx: &GpuDevice, label: &str, image: &DecodedRgbaTexture) -> wgpu::Texture {
    // The retained raw assets include masks. The passes that display these
    // images build their own views with the format their shaders consume.
    upload_data_texture(ctx, label, image.width, image.height, &image.rgba)
}

/// Grow-only persistent vertex/index buffer pair for per-frame dynamic
/// geometry (entities, block-entity renders, particles). After the
/// warm-up allocation every steady update is a `queue.write_buffer` into
/// the same buffers — zero `create_buffer` calls in steady state.
/// Capacity only ever grows; an empty upload keeps the buffers and just
/// zeroes the draw count so the next non-empty frame still reuses them.
struct DynamicGeometryRing {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    vertex_capacity: usize,
    index_capacity: usize,
    /// Index count of the currently staged frame (`0` = nothing drawn).
    index_count: u32,
}

fn dynamic_geometry_buffers(
    ctx: &GpuDevice,
    vertex_capacity: usize,
    index_capacity: usize,
) -> (wgpu::Buffer, wgpu::Buffer) {
    let vertices = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("dynamic-geometry-vertices"),
        size: (vertex_capacity * std::mem::size_of::<TerrainVertex>()).max(64) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let indices = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("dynamic-geometry-indices"),
        size: (index_capacity * std::mem::size_of::<u32>()).max(64) as u64,
        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    (vertices, indices)
}

/// Upload `vertices`/`indices` into `ring`, allocating on first use and
/// re-allocating only when the payload outgrows capacity. Returns
/// `(buffer_allocs, ring_reuses)` for the renderer counters: warm-up and
/// growth are allocs; a same-buffer upload is a reuse.
fn stage_dynamic_geometry(
    ctx: &GpuDevice,
    ring: &mut Option<DynamicGeometryRing>,
    vertices: &[TerrainVertex],
    indices: &[u32],
) -> (u64, u64) {
    if indices.is_empty() {
        if let Some(r) = ring.as_mut() {
            r.index_count = 0;
        }
        return (0, 0);
    }
    let allocated = match ring.as_mut() {
        Some(r) if r.vertex_capacity >= vertices.len() && r.index_capacity >= indices.len() => {
            false
        }
        slot => {
            let vertex_capacity = vertices
                .len()
                .max(slot.as_ref().map_or(256, |r| r.vertex_capacity * 2));
            let index_capacity = indices
                .len()
                .max(slot.map_or(384, |r| r.index_capacity * 2));
            let (vertex_buffer, index_buffer) =
                dynamic_geometry_buffers(ctx, vertex_capacity, index_capacity);
            *ring = Some(DynamicGeometryRing {
                vertices: vertex_buffer,
                indices: index_buffer,
                vertex_capacity,
                index_capacity,
                index_count: 0,
            });
            true
        }
    };
    let r = ring.as_mut().expect("ring ensured above");
    ctx.queue
        .write_buffer(&r.vertices, 0, bytemuck::cast_slice(vertices));
    ctx.queue
        .write_buffer(&r.indices, 0, bytemuck::cast_slice(indices));
    r.index_count = indices.len() as u32;
    if allocated {
        (1, 0)
    } else {
        (0, 1)
    }
}

/// FNV-1a digest of the staged dynamic geometry draw state — part of the
/// per-cascade shadow bundle key. Capacities track buffer replacement:
/// a recorded bundle replays the live buffer handle, so a reallocated
/// ring must re-record.
fn dynamic_geometry_digest(ring: &Option<DynamicGeometryRing>) -> u64 {
    let mut hash = 0u64;
    if let Some(r) = ring {
        hash ^= u64::from(r.index_count) << 1;
        hash = hash
            .wrapping_mul(0x100_0000_01b3)
            .wrapping_add(r.vertex_capacity as u64);
        hash = hash
            .wrapping_mul(0x100_0000_01b3)
            .wrapping_add(r.index_capacity as u64);
    }
    hash
}

/// Grow-only per-instance buffer for GPU-expanded particle billboards —
/// the instanced counterpart of [`DynamicGeometryRing`]. One
/// `queue.write_buffer` of [`ParticleInstance`] records per frame; a
/// single indexed draw expands the static unit quad per instance.
struct ParticleInstanceRing {
    buffer: wgpu::Buffer,
    capacity: usize,
    /// Instance count staged for the current frame (`0` = nothing drawn).
    count: u32,
}

/// Stable-partition `instances` so the terrain-sheet records (`flags[i]`) come
/// first, and report how many there are. The caller draws `0..count` with the
/// blocks atlas and `count..len` with the particle atlas — vanilla's
/// `TERRAIN_SHEET` layer against the rest of `ParticleRenderType`.
fn partition_terrain_instances(instances: &mut Vec<ParticleInstance>, flags: &[bool]) -> u32 {
    let terrain = flags.iter().filter(|flag| **flag).count();
    if terrain == 0 || terrain == instances.len() {
        return terrain as u32;
    }
    let mut ordered = Vec::with_capacity(instances.len());
    for pass in [true, false] {
        for (instance, &flag) in instances.iter().zip(flags) {
            if flag == pass {
                ordered.push(*instance);
            }
        }
    }
    *instances = ordered;
    terrain as u32
}

/// Upload `instances` into the billboard ring under the same
/// allocate-once/write-in-place contract as [`stage_dynamic_geometry`].
/// Returns `(buffer_allocs, ring_reuses)` for the shared dynamic-geometry
/// counters.
fn stage_particle_instances(
    ctx: &GpuDevice,
    ring: &mut Option<ParticleInstanceRing>,
    instances: &[ParticleInstance],
) -> (u64, u64) {
    if instances.is_empty() {
        if let Some(r) = ring.as_mut() {
            r.count = 0;
        }
        return (0, 0);
    }
    let allocated = match ring.as_mut() {
        Some(r) if r.capacity >= instances.len() => false,
        slot => {
            let capacity = instances
                .len()
                .max(slot.as_ref().map_or(256, |r| r.capacity * 2));
            let buffer = ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("particle-billboard-instances"),
                size: (capacity * std::mem::size_of::<ParticleInstance>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            *ring = Some(ParticleInstanceRing {
                buffer,
                capacity,
                count: 0,
            });
            true
        }
    };
    let r = ring.as_mut().expect("ring ensured above");
    ctx.queue
        .write_buffer(&r.buffer, 0, bytemuck::cast_slice(instances));
    r.count = instances.len() as u32;
    if allocated {
        (1, 0)
    } else {
        (0, 1)
    }
}

/// Digest of the staged billboard instance ring — the instanced twin of
/// [`dynamic_geometry_digest`] for the per-cascade shadow bundle key.
fn particle_instance_digest(ring: &Option<ParticleInstanceRing>) -> u64 {
    let mut hash = 0u64;
    if let Some(r) = ring {
        hash ^= u64::from(r.count) << 1;
        hash = hash
            .wrapping_mul(0x100_0000_01b3)
            .wrapping_add(r.capacity as u64);
    }
    hash
}

fn append_dynamic_quad(
    vertices: &mut Vec<TerrainVertex>,
    indices: &mut Vec<u32>,
    positions: [[f32; 3]; 4],
    normal: [f32; 3],
    uv: [[f32; 2]; 4],
    tint: [f32; 3],
) -> bool {
    if vertices.len() / 4 >= MAX_DYNAMIC_QUADS
        || !positions
            .iter()
            .flatten()
            .chain(normal.iter())
            .chain(uv.iter().flatten())
            .chain(tint.iter())
            .all(|v| v.is_finite())
    {
        return false;
    }
    let base = vertices.len() as u32;
    for corner in 0..4 {
        vertices.push(TerrainVertex::new(
            positions[corner],
            normal,
            tint.map(|v| v.clamp(0.0, 1.0)),
            uv[corner],
            u32::MAX,
        ));
    }
    indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    true
}

/// Append vanilla's entity auxiliary quads — the burning-body flame sheets —
/// to a `TerrainVertex` stream.
///
/// Positions arrive in world space (the billboards bake the camera basis) and
/// UVs already in blocks-atlas space, so this only stamps albedo white and
/// `fireVertex`'s fixed `setLight(240)` word into the flags byte the auxiliary
/// draw mode reads as `(block 15, sky 0)`. Returns the number of quads appended;
/// the [`MAX_DYNAMIC_QUADS`] ceiling drops the rest, exactly like the other
/// dynamic lanes.
pub fn append_entity_flame_quads(
    vertices: &mut Vec<TerrainVertex>,
    indices: &mut Vec<u32>,
    meshes: &[&ExtrudedMesh],
) -> usize {
    let light = megu_client_mesh::entity_aux_visuals::ENTITY_FLAME_LIGHT_WORD;
    let mut appended = 0usize;
    'meshes: for mesh in meshes {
        for quad in &mesh.quads {
            if vertices.len() / 4 >= MAX_DYNAMIC_QUADS {
                break 'meshes;
            }
            if !append_dynamic_quad(
                vertices,
                indices,
                quad.positions,
                quad.normal,
                quad.uv,
                [1.0; 3],
            ) {
                continue;
            }
            for vertex in vertices.iter_mut().rev().take(4) {
                vertex.set_material_flags(light);
            }
            appended += 1;
        }
    }
    appended
}

/// Vanilla entity/BER light brightness: the lightmap's `l / (4 - 3l)`
/// brightness ramp applied to block light and daylight-scaled sky
/// light, keeping the brighter of the two and flooring at `0.06` so a
/// quad in absolute darkness stays barely visible instead of going
/// fully black. `block_light`/`sky_light` are `0..=15` nibbles;
/// `daylight_factor` is `0..=1` (`1` noon, `0` night — the renderer's
/// `entity_light_daylight` tracks the live world clock). Non-finite
/// daylight fails closed to `0`. Callers with the live table in hand
/// sample [`crate::lightmap::LightTexture`] instead; this is the
/// texture-free twin of that lookup.
pub fn vanilla_light_brightness(block_light: u8, sky_light: u8, daylight_factor: f32) -> f32 {
    let daylight = if daylight_factor.is_finite() {
        daylight_factor.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let block = crate::lightmap::light_curve(f32::from(block_light.min(15)) / 15.0);
    let sky = crate::lightmap::light_curve(f32::from(sky_light.min(15)) / 15.0) * daylight;
    block.max(sky).clamp(0.06, 1.0)
}

/// Both entity/BER vertex streams from one mesh pass: the
/// `LitTerrainVertex` shadow-receiver stream (world `(block_light,
/// sky_light)` per quad in `light_attr`) and the `TerrainVertex`
/// composite-lit fallback stream whose RGB tint is modulated by
/// [`vanilla_light_brightness`] — `Shadows: Off` frames then keep the
/// same dark-cave/torch-bright response the receiver path gives
/// `Shadows: On`. Each quad resolves one light — the mesh's pre-packed
/// entity `(block, sky)` when the staging loop supplies it, otherwise one
/// world-light sample at the quad centroid — so the two streams can never
/// disagree on the sample.
#[derive(Default)]
pub struct EntityBerGeometry {
    pub lit_vertices: Vec<LitTerrainVertex>,
    pub lit_indices: Vec<u32>,
    pub vertices: Vec<TerrainVertex>,
    pub indices: Vec<u32>,
}

/// One staged entity/BER mesh plus its optional normalized atlas UV window,
/// its optional pre-packed `(block_light, sky_light)` sample and its optional
/// per-quad material table: `(mesh, origin, tint, uv_rect, light, materials)`.
///
/// Vanilla samples light **once per entity** — `EntityRenderer.getPackedLightCoords`
/// packs one `(getBlockLightLevel, getSkyLightLevel)` pair at
/// `BlockPos.containing(getLightProbePosition(partial))`, which is the eye
/// position, and `LivingEntityRenderer.render` forwards that single int to
/// the model and every layer. `Some(light)` therefore stamps one packed light
/// on every vertex of the mesh, and `None` keeps the per-quad centroid
/// sampler for meshes that have no entity to sample for (contact shadows).
pub type TexturedEntityBerMesh<'a> = (
    &'a ExtrudedMesh,
    [f32; 3],
    [f32; 3],
    Option<[f32; 4]>,
    Option<(u8, u8)>,
    Option<&'a [BerMaterialSlot]>,
);

/// One resolved appearance for a per-quad BER material id.
///
/// A BER quad names its material in
/// [`megu_client_mesh::vanilla_plus_3d::ExtrudedQuad::tint_index`] because
/// Vanilla picks a material per *part*, not per mesh — one atlas window (and
/// sometimes one tint) per `RenderType`. A mesh therefore carries an optional
/// slot table resolving those ids at bake time; an id with no slot falls back
/// to the mesh-level window and the packed-RGB lane, so a table only has to
/// name the materials it actually retextures.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BerMaterialSlot {
    /// The `tint_index` this slot resolves. Values above `u16::MAX` are the
    /// packed-RGB lane and never get a slot.
    pub material: u16,
    /// Normalized atlas window for every quad naming `material`; `None` keeps
    /// the mesh-level window.
    pub uv_rect: Option<[f32; 4]>,
    /// Albedo multiplier for every quad naming `material`; `None` keeps the
    /// mesh-level tint.
    pub tint: Option<[f32; 3]>,
}

impl BerMaterialSlot {
    /// A slot that only retextures `material`, leaving the family tint alone.
    pub const fn sheet(material: u16, uv_rect: [f32; 4]) -> Self {
        Self {
            material,
            uv_rect: Some(uv_rect),
            tint: None,
        }
    }
}

/// Resolve the material a quad names against the mesh's slot table.
fn ber_material_slot<'a>(
    materials: Option<&'a [BerMaterialSlot]>,
    quad: &ExtrudedQuad,
) -> Option<&'a BerMaterialSlot> {
    let material = u16::try_from(quad.tint_index).ok()?;
    materials?.iter().find(|slot| slot.material == material)
}

/// Whether `rect` is a finite, normalized atlas window. Entity-sheet UVs are
/// already normalized by their own `BoxUv` texture size, so this rectangle is
/// composed linearly without another scale step; atlas padding/insets remain
/// the packer's responsibility because the renderer does not know the atlas
/// texel size here.
fn valid_entity_atlas_uv_rect(rect: [f32; 4]) -> bool {
    let [u0, v0, u1, v1] = rect;
    rect.iter().all(|v| v.is_finite()) && u0 <= u1 && v0 <= v1
}

/// Pack articulated-entity and block-entity meshes into the two renderer
/// vertex formats without creating a GPU device. Use
/// [`build_entity_ber_geometry_into`] when the caller needs retained scratch.
pub fn build_entity_ber_geometry(
    meshes: &[(&ExtrudedMesh, [f32; 3], [f32; 3])],
    sample_light: &mut impl FnMut(f32, f32, f32) -> (u8, u8),
    daylight_factor: f32,
) -> EntityBerGeometry {
    let mut out = EntityBerGeometry::default();
    build_entity_ber_geometry_into(&mut out, meshes, sample_light, daylight_factor);
    out
}

/// Refill caller-owned entity/BER scratch. This path allocates only when the
/// supplied vectors lack capacity; renderer-owned scratch is pre-sized to the
/// per-frame geometry cap.
pub fn build_entity_ber_geometry_into(
    out: &mut EntityBerGeometry,
    meshes: &[(&ExtrudedMesh, [f32; 3], [f32; 3])],
    sample_light: &mut impl FnMut(f32, f32, f32) -> (u8, u8),
    daylight_factor: f32,
) {
    build_entity_ber_geometry_mapped_into(
        out,
        meshes
            .iter()
            .map(|&(mesh, origin, tint)| (mesh, origin, tint, None, None, None)),
        sample_light,
        daylight_factor,
    );
}

fn build_entity_ber_geometry_mapped_into<'a>(
    out: &mut EntityBerGeometry,
    meshes: impl IntoIterator<
        Item = (
            &'a ExtrudedMesh,
            [f32; 3],
            [f32; 3],
            Option<[f32; 4]>,
            Option<(u8, u8)>,
            Option<&'a [BerMaterialSlot]>,
        ),
    >,
    sample_light: &mut impl FnMut(f32, f32, f32) -> (u8, u8),
    daylight_factor: f32,
) {
    out.lit_vertices.clear();
    out.lit_indices.clear();
    out.vertices.clear();
    out.indices.clear();
    'meshes: for (mesh, origin, tint, uv_rect, mesh_light, materials) in meshes {
        if !origin.iter().chain(tint.iter()).all(|v| v.is_finite())
            || uv_rect.is_some_and(|rect| !valid_entity_atlas_uv_rect(rect))
        {
            continue;
        }
        for quad in &mesh.quads {
            // Each stream keeps its own `MAX_DYNAMIC_QUADS` ceiling —
            // the loops this replaces capped them independently.
            let lit_full = out.lit_vertices.len() / 4 >= MAX_DYNAMIC_QUADS;
            if lit_full && out.vertices.len() / 4 >= MAX_DYNAMIC_QUADS {
                break 'meshes;
            }
            // Per-quad material resolution: a slot retextures and/or retints
            // only the quads that name it, so the mesh-level window stays the
            // fallback for every other part.
            let slot = ber_material_slot(materials, quad);
            let quad_rect = slot
                .and_then(|slot| slot.uv_rect)
                .filter(|rect| valid_entity_atlas_uv_rect(*rect))
                .or(uv_rect);
            let quad_tint = entity_quad_tint(
                quad.tint_index,
                slot.and_then(|slot| slot.tint).unwrap_or(tint),
            );
            let positions = quad.positions.map(|point| {
                [
                    point[0] + origin[0],
                    point[1] + origin[1],
                    point[2] + origin[2],
                ]
            });
            if !positions.iter().flatten().all(|v| v.is_finite())
                || !quad.normal.iter().all(|v| v.is_finite())
            {
                continue;
            }
            let centroid = [
                positions.iter().map(|p| p[0]).sum::<f32>() * 0.25,
                positions.iter().map(|p| p[1]).sum::<f32>() * 0.25,
                positions.iter().map(|p| p[2]).sum::<f32>() * 0.25,
            ];
            let (block_light, sky_light) = match mesh_light {
                Some(packed) => packed,
                None => sample_light(centroid[0], centroid[1], centroid[2]),
            };
            if !lit_full {
                let base = out.lit_vertices.len() as u32;
                for position in positions {
                    out.lit_vertices.push(LitTerrainVertex {
                        position,
                        normal: quad.normal,
                        albedo: quad_tint,
                        light_attr: (u32::from(block_light.min(15)) << 5)
                            | (u32::from(sky_light.min(15)) << 9),
                    });
                }
                out.lit_indices.extend_from_slice(&[
                    base,
                    base + 1,
                    base + 2,
                    base,
                    base + 2,
                    base + 3,
                ]);
            }
            let brightness = vanilla_light_brightness(block_light, sky_light, daylight_factor);
            let uv = quad_rect.map_or(quad.uv, |[u0, v0, u1, v1]| {
                quad.uv
                    .map(|[u, v]| [u0 + (u1 - u0) * u, v0 + (v1 - v0) * v])
            });
            let appended = append_dynamic_quad(
                &mut out.vertices,
                &mut out.indices,
                positions,
                quad.normal,
                uv,
                quad_tint.map(|v| v * brightness),
            );
            if appended && quad_rect.is_some() {
                for vertex in out.vertices.iter_mut().rev().take(4) {
                    vertex.set_material_flags(2);
                }
            }
        }
    }
}

/// Test-only view of the lit stream — production consumes the combined
/// [`build_entity_ber_geometry`] pass.
#[cfg(test)]
fn build_lit_entity_ber_geometry(
    meshes: &[(&ExtrudedMesh, [f32; 3], [f32; 3])],
    sample_light: &mut impl FnMut(f32, f32, f32) -> (u8, u8),
) -> (Vec<LitTerrainVertex>, Vec<u32>) {
    let geometry = build_entity_ber_geometry(meshes, sample_light, 1.0);
    (geometry.lit_vertices, geometry.lit_indices)
}

/// Bake one sub-world's model-space `TerrainVertex` mesh into a
/// world-space `LitTerrainVertex` stream stamped with `(block_light,
/// sky_light)` — the `LitSubWorldMesh` payload a caller can hand to
/// [`GpuRenderer::upload_lit_terrain`] when a moving contraption or
/// airship should ride the `MEGU_TERRAIN_LIT_WGSL` shadow-receiver path
/// instead of the composite `TerrainVertex` draw. Positions transform
/// by `transform.model_matrix()`; normals transform by its linear part
/// (uniform scale normalizes away). Indices pass through unchanged.
pub fn lit_subworld_mesh(
    mesh: &(Vec<TerrainVertex>, Vec<u32>),
    transform: &SubWorldTransform,
    block_light: u8,
    sky_light: u8,
) -> (Vec<LitTerrainVertex>, Vec<u32>) {
    let model = transform.model_matrix();
    let light_attr = (u32::from(block_light.min(15)) << 5) | (u32::from(sky_light.min(15)) << 9);
    let vertices = mesh
        .0
        .iter()
        .map(|vertex| {
            let p = mat4_mul_vec4(
                &model,
                [
                    vertex.position[0],
                    vertex.position[1],
                    vertex.position[2],
                    1.0,
                ],
            );
            let n = vertex.normal();
            let t = mat4_mul_vec4(&model, [n[0], n[1], n[2], 0.0]);
            let len = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt();
            let normal = if len.is_finite() && len > 1.0e-12 {
                [t[0] / len, t[1] / len, t[2] / len]
            } else {
                [0.0, 1.0, 0.0]
            };
            LitTerrainVertex {
                position: [p[0], p[1], p[2]],
                normal,
                albedo: vertex.albedo(),
                light_attr,
            }
        })
        .collect();
    (vertices, mesh.1.clone())
}

/// Vanilla `putBulkData`'s dye/team tint for one entity quad.
///
/// The packed `0xRRGGBB` word is a *gamma* byte triple
/// (`FastColor.ARGB32`, authored as `byte / 255`) and vanilla multiplies it
/// straight into a gamma atlas sample. Here the atlas is
/// `Rgba8UnormSrgb`, so `texel.rgb` arrives in linear light and the tint has
/// to cross the same boundary — otherwise a mid-grey dye darkens a wool quad by
/// `0.502` where the correct factor is `0.216`. The result stays in the
/// `unorm8x4` albedo lane, which is a quantisation of a linear value and
/// packs/unpacks symmetrically.
fn entity_quad_tint(tint_index: i32, base_tint: [f32; 3]) -> [f32; 3] {
    const PACKED_RGB_FLAGS: u32 = 0x0100_0000 | (1 << 30);
    let packed = tint_index as u32;
    if tint_index >= 0 && packed & PACKED_RGB_FLAGS != 0 {
        let rgb = SrgbRgb8::from_packed_rgb(packed & 0x00ff_ffff).to_linear().0;
        [
            rgb[0] * base_tint[0],
            rgb[1] * base_tint[1],
            rgb[2] * base_tint[2],
        ]
    } else {
        base_tint
    }
}

#[cfg(test)]
mod entity_lighting_tests {
    use super::{
        build_entity_ber_geometry, build_entity_ber_geometry_mapped_into,
        build_lit_entity_ber_geometry, entity_quad_tint, lit_subworld_mesh,
        vanilla_light_brightness, EntityBerGeometry,
    };
    use crate::subworld_render::{box_mesh, SubWorldTransform};
    use megu_client_mesh::vanilla_plus_3d::{BoxUv, ExtrudedMesh, ExtrudedQuad};

    fn quad(y: f32, normal: [f32; 3], tint_index: i32) -> ExtrudedQuad {
        ExtrudedQuad {
            positions: [
                [0.0, y, 0.0],
                [1.0, y, 0.0],
                [1.0, y + 0.25, 0.0],
                [0.0, y + 0.25, 0.0],
            ],
            normal,
            uv: [[0.0, 0.0]; 4],
            tint_index,
        }
    }

    #[test]
    fn parts_sample_separate_light_and_keep_face_normals() {
        let mesh = ExtrudedMesh {
            quads: vec![
                quad(0.0, [1.0, 0.0, 0.0], -1),
                quad(2.0, [0.0, 0.0, -1.0], -1),
            ],
        };
        let (vertices, indices) =
            build_lit_entity_ber_geometry(&[(&mesh, [4.0, 0.0, 8.0], [1.0; 3])], &mut |_, y, _| {
                if y < 1.0 {
                    (0, 0)
                } else {
                    (14, 15)
                }
            });
        assert_eq!(indices.len(), 12);
        assert!(vertices[..4].iter().all(|v| v.light_attr == 0));
        assert!(vertices[4..]
            .iter()
            .all(|v| v.light_attr == ((14 << 5) | (15 << 9))));
        assert!(vertices[..4].iter().all(|v| v.normal == [1.0, 0.0, 0.0]));
        assert!(vertices[4..].iter().all(|v| v.normal == [0.0, 0.0, -1.0]));
    }

    /// `EntityRenderer.getPackedLightCoords` packs **one** light per entity at
    /// the light-probe (eye) position and hands that single int to the whole
    /// model. A packed mesh light must therefore win over the per-quad
    /// centroid sampler for every quad, however far apart they are: a rig
    /// straddling a `block 15 / sky 0` floor edge keeps one identical
    /// `light_attr` from feet to head instead of a split-lit model.
    #[test]
    fn packed_entity_light_overrides_the_per_quad_centroid_sampler() {
        let mesh = ExtrudedMesh {
            quads: vec![
                quad(0.0, [0.0, 1.0, 0.0], -1), // feet
                quad(1.8, [0.0, 1.0, 0.0], -1), // head, 1.8 blocks up
            ],
        };
        let mut geometry = EntityBerGeometry::default();
        build_entity_ber_geometry_mapped_into(
            &mut geometry,
            [(&mesh, [4.0, 0.0, 8.0], [1.0; 3], None, Some((15, 0)), None)],
            // A sampler that would split the two quads if it were consulted.
            &mut |_, y, _| if y < 1.0 { (15, 0) } else { (0, 15) },
            1.0,
        );
        // `sky_light` is 0 here, so the packed word is the block nibble alone.
        let packed = 15_u32 << 5;
        assert_eq!(geometry.lit_vertices.len(), 8);
        assert!(geometry.lit_vertices.iter().all(|v| v.light_attr == packed));
        // The composite fallback stream consumes the same sample, so
        // `Shadows: Off` cannot disagree with the receiver path.
        assert_eq!(geometry.vertices.len(), 8);
    }

    /// The centroid sampler still owns meshes with no entity behind them —
    /// contact shadows keep per-quad light.
    #[test]
    fn unsupplied_mesh_light_falls_back_to_the_centroid_sampler() {
        let mesh = ExtrudedMesh {
            quads: vec![
                quad(0.0, [0.0, 1.0, 0.0], -1),
                quad(2.0, [0.0, 1.0, 0.0], -1),
            ],
        };
        let mut geometry = EntityBerGeometry::default();
        build_entity_ber_geometry_mapped_into(
            &mut geometry,
            [(&mesh, [0.0; 3], [1.0; 3], None, None, None)],
            &mut |_, y, _| if y < 1.0 { (0, 0) } else { (14, 15) },
            1.0,
        );
        assert!(geometry.lit_vertices[..4].iter().all(|v| v.light_attr == 0));
        assert!(geometry.lit_vertices[4..]
            .iter()
            .all(|v| v.light_attr == ((14 << 5) | (15 << 9))));
    }

    #[test]
    fn textured_entity_uvs_remap_into_atlas_rect_without_losing_material_flag() {
        let mut source = quad(0.0, [0.0, 1.0, 0.0], -1);
        source.uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let mesh = ExtrudedMesh {
            quads: vec![source],
        };
        let mut geometry = EntityBerGeometry::default();
        build_entity_ber_geometry_mapped_into(
            &mut geometry,
            [(&mesh, [0.0; 3], [1.0; 3], Some([0.2, 0.3, 0.6, 0.9]), None, None)],
            &mut |_, _, _| (0, 15),
            1.0,
        );
        assert_eq!(geometry.vertices[0].uv, [0.2, 0.3]);
        assert_eq!(geometry.vertices[1].uv, [0.6, 0.3]);
        assert_eq!(geometry.vertices[2].uv, [0.6, 0.9]);
        assert!(geometry
            .vertices
            .iter()
            .all(|vertex| vertex.material_flags() == 2));
    }

    #[test]
    fn vanilla_box_sheet_uvs_compose_into_atlas_rect_without_rescaling() {
        let mut mesh = ExtrudedMesh::new();
        mesh.push_vanilla_box(
            [0.0; 3],
            [0.5, 0.5, 0.5],
            0.0,
            BoxUv::new(0, 0, 64, 64),
            -1,
        );
        let atlas_rect = [0.2, 0.3, 0.6, 0.9];
        let mut geometry = EntityBerGeometry::default();
        build_entity_ber_geometry_mapped_into(
            &mut geometry,
            [(&mesh, [0.0; 3], [1.0; 3], Some(atlas_rect), None, None)],
            &mut |_, _, _| (0, 15),
            1.0,
        );
        assert_eq!(geometry.vertices.len(), 24);
        for (corner, vertex) in geometry.vertices.iter().take(4).enumerate() {
            let local = mesh.quads[0].uv[corner];
            let expected = [
                atlas_rect[0] + (atlas_rect[2] - atlas_rect[0]) * local[0],
                atlas_rect[1] + (atlas_rect[3] - atlas_rect[1]) * local[1],
            ];
            assert!((vertex.uv[0] - expected[0]).abs() < 1e-6);
            assert!((vertex.uv[1] - expected[1]).abs() < 1e-6);
        }
        assert!(geometry
            .vertices
            .iter()
            .all(|vertex| vertex.material_flags() == 2));
    }

    #[test]
    fn invalid_entity_atlas_rect_fails_closed_before_either_stream() {
        let mesh = ExtrudedMesh {
            quads: vec![quad(0.0, [0.0, 1.0, 0.0], -1)],
        };
        let mut geometry = EntityBerGeometry::default();
        build_entity_ber_geometry_mapped_into(
            &mut geometry,
            [(
                &mesh,
                [0.0; 3],
                [1.0; 3],
                Some([0.2, f32::NAN, 0.6, 0.9]),
                None,
                None,
            )],
            &mut |_, _, _| (0, 15),
            1.0,
        );
        assert!(geometry.vertices.is_empty());
        assert!(geometry.indices.is_empty());
        assert!(geometry.lit_vertices.is_empty());
        assert!(geometry.lit_indices.is_empty());
    }

    #[test]
    fn packed_rgb_tints_decode_while_regular_tint_indices_stay_compatible() {
        let tint = entity_quad_tint((1 << 30) | 0x0100_0000 | 0x804020, [1.0; 3]);
        // `0x80` is sRGB 0.502, which is linear 0.2159 — the constant
        // `client-port::color`'s own test pins.
        assert!((tint[0] - 0.2158605).abs() < 1e-6, "{tint:?}");
        assert!(tint[1] > 0.0 && tint[1] < tint[0], "{tint:?}");
        assert!(tint[2] > 0.0 && tint[2] < tint[1], "{tint:?}");
        assert_eq!(entity_quad_tint(1, [0.2, 0.4, 0.6]), [0.2, 0.4, 0.6]);
        assert_eq!(entity_quad_tint(-1, [0.2, 0.4, 0.6]), [0.2, 0.4, 0.6]);
    }

    /// The eleven vanilla dye colours: a dye tint is a gamma byte triple and
    /// must arrive in linear light, because the entity atlas is decoded.
    #[test]
    fn dye_tints_are_decoded_into_linear_light() {
        // IEC 61966-2-1, written out here so the assertion is independent of
        // the helper under test.
        fn eotf(channel: u8) -> f32 {
            let c = f32::from(channel) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        // White wool is `#FFFFFF`, so the tint *is* the dye colour.
        let dyes = [
            ("white", 0x00F9_FFFEu32),
            ("orange", 0x00F9_800Fu32),
            ("magenta", 0x00C7_4EBDu32),
            ("light_blue", 0x003A_B3DAu32),
            ("yellow", 0x00FE_D83Eu32),
            ("lime", 0x0080_C71Fu32),
            ("pink", 0x00F3_8DACu32),
            ("gray", 0x0047_4F52u32),
            ("light_gray", 0x008E_8E86u32),
            ("cyan", 0x0016_9C9Cu32),
            ("purple", 0x0089_32B5u32),
        ];
        for (name, dye) in dyes {
            let packed = (1 << 30) | 0x0100_0000 | dye;
            let tint = entity_quad_tint(packed as i32, [1.0; 3]);
            for channel in 0..3 {
                let byte = ((dye >> (16 - 8 * channel)) & 0xff) as u8;
                let expected = eotf(byte);
                assert!(
                    (tint[channel] - expected).abs() < 1e-6,
                    "{name} channel {channel}: {} vs {expected}",
                    tint[channel]
                );
            }
            // A mid dye is far darker in linear than its gamma byte suggests.
            if dye == 0x0047_4F52 {
                assert!(tint[1] < 0.10, "gray dye must not stay at 0.31: {tint:?}");
            }
        }
    }

    #[test]
    fn vanilla_light_brightness_tracks_the_lightmap_ramp() {
        // Deep dark cave: the 0.06 floor keeps it under the dark bound.
        assert!(vanilla_light_brightness(0, 0, 1.0) < 0.12);
        // Next to a torch in a cave, or sunlit surface: full brightness.
        assert!(vanilla_light_brightness(15, 0, 1.0) >= 0.95);
        assert!(vanilla_light_brightness(0, 15, 1.0) >= 0.95);
        // Monotonic in block light and bounded to [0.06, 1.0].
        let low = vanilla_light_brightness(4, 0, 1.0);
        let mid = vanilla_light_brightness(9, 0, 1.0);
        let high = vanilla_light_brightness(14, 0, 1.0);
        assert!(low < mid && mid < high);
        // Night kills the sky contribution; block light is unaffected.
        assert!(vanilla_light_brightness(0, 15, 0.0) < 0.12);
        assert!(vanilla_light_brightness(15, 0, 0.0) >= 0.95);
        // Out-of-contract inputs clamp instead of NaN-ing out.
        assert!(vanilla_light_brightness(255, 255, 1.0) <= 1.0);
        assert_eq!(vanilla_light_brightness(0, 0, f32::NAN), 0.06);
    }

    #[test]
    fn shadows_off_fallback_darkens_cave_tint_but_not_sunlit() {
        let mesh = ExtrudedMesh {
            quads: vec![quad(0.0, [0.0, 1.0, 0.0], -1)],
        };
        let dark = build_entity_ber_geometry(
            &[(&mesh, [0.0, 0.0, 0.0], [1.0; 3])],
            &mut |_, _, _| (0, 0),
            1.0,
        );
        let sunlit = build_entity_ber_geometry(
            &[(&mesh, [0.0, 0.0, 0.0], [1.0; 3])],
            &mut |_, _, _| (0, 15),
            1.0,
        );
        assert_eq!(dark.vertices.len(), 4);
        assert_eq!(sunlit.vertices.len(), 4);
        let dark_albedo = dark.vertices[0].albedo();
        let sun_albedo = sunlit.vertices[0].albedo();
        assert!(dark_albedo.iter().all(|c| *c < 0.15));
        assert!(sun_albedo.iter().all(|c| *c > 0.9));
        // The lit receiver stream is unaffected by the fallback tint.
        assert!(dark
            .lit_vertices
            .iter()
            .all(|v| (v.light_attr >> 5) & 0xf == 0 && (v.light_attr >> 9) & 0xf == 0));
        assert!(sunlit
            .lit_vertices
            .iter()
            .all(|v| (v.light_attr >> 5) & 0xf == 0 && (v.light_attr >> 9) & 0xf == 15));
        // Torch light brightens the fallback even with zero sky light.
        let torch = build_entity_ber_geometry(
            &[(&mesh, [0.0, 0.0, 0.0], [1.0; 3])],
            &mut |_, _, _| (15, 0),
            1.0,
        );
        assert!(torch.vertices[0].albedo().iter().all(|c| *c > 0.9));
    }

    #[test]
    fn lit_subworld_mesh_bakes_transform_and_packs_light() {
        let (vertices, indices) = box_mesh([0.0; 3], [1.0; 3], [0.5, 0.6, 0.7]);
        let transform = SubWorldTransform {
            position: [10.0, 20.0, 30.0],
            quaternion: crate::subworld_render::quat_from_axis_angle(
                [0.0, 1.0, 0.0],
                std::f32::consts::FRAC_PI_2,
            ),
            scale: 1.0,
        };
        let (lit, lit_indices) = lit_subworld_mesh(&(vertices, indices), &transform, 14, 9);
        assert_eq!(lit.len(), 24);
        assert_eq!(lit_indices.len(), 36);
        assert!(lit.iter().all(|v| v.light_attr == ((14 << 5) | (9 << 9))));
        // A +Y face normal rotated 90° about Y lands on ±X/±Z, and every
        // position stays inside the 1-block box around the pivot.
        assert!(lit.iter().all(|v| {
            (10.0 - 1.0..=10.0 + 1.0).contains(&v.position[0])
                && (20.0..=20.0 + 1.0).contains(&v.position[1])
                && (30.0 - 1.0..=30.0 + 1.0).contains(&v.position[2])
        }));
        assert!(lit.iter().all(|v| {
            let len = (v.normal[0].powi(2) + v.normal[1].powi(2) + v.normal[2].powi(2)).sqrt();
            (len - 1.0).abs() < 1e-3
        }));
        // Albedo survives the unorm8 round-trip through the packed vertex.
        assert!((lit[0].albedo[0] - 0.5).abs() < 0.01);
    }

    /// R-1: the composite stream is the shipped one, and it used to discard
    /// `ExtrudedQuad::tint_index` outright — every BER part drew with the one
    /// family tint. A mesh's material table must retint and retexture exactly
    /// the quads that name a slot, in both vertex streams, and leave the rest
    /// on the family window.
    #[test]
    fn per_quad_material_slots_survive_the_composite_stream() {
        use super::BerMaterialSlot;
        // Four parts: frame (20), legs (21), pillow (22) and one dyed sheet
        // (114 = red). Each names a different atlas window.
        let mesh = ExtrudedMesh {
            quads: vec![
                quad(0.0, [0.0, 1.0, 0.0], 20),
                quad(1.0, [0.0, 1.0, 0.0], 21),
                quad(2.0, [0.0, 1.0, 0.0], 22),
                quad(3.0, [0.0, 1.0, 0.0], 114),
                quad(4.0, [0.0, 1.0, 0.0], 99), // no slot: family window
            ],
        };
        let slots = [
            BerMaterialSlot::sheet(20, [0.0, 0.0, 0.25, 1.0]),
            BerMaterialSlot::sheet(21, [0.25, 0.0, 0.5, 1.0]),
            BerMaterialSlot::sheet(22, [0.5, 0.0, 0.75, 1.0]),
            BerMaterialSlot {
                material: 114,
                uv_rect: Some([0.75, 0.0, 1.0, 1.0]),
                tint: Some([1.0, 0.0, 0.0]),
            },
        ];
        let family_rect = [0.0, 0.0, 1.0, 1.0];
        let mut geometry = EntityBerGeometry::default();
        build_entity_ber_geometry_mapped_into(
            &mut geometry,
            [(
                &mesh,
                [0.0; 3],
                [1.0; 3],
                Some(family_rect),
                Some((15, 15)),
                Some(slots.as_slice()),
            )],
            &mut |_, _, _| (15, 15),
            1.0,
        );
        assert_eq!(geometry.vertices.len(), 20);
        let windows: Vec<[f32; 2]> = geometry
            .vertices
            .chunks(4)
            .map(|quad| quad[0].uv)
            .collect();
        // Quad UVs are all zero, so the composed corner is the window's origin.
        assert!((windows[0][0] - 0.0).abs() < 1e-6);
        assert!((windows[1][0] - 0.25).abs() < 1e-6);
        assert!((windows[2][0] - 0.5).abs() < 1e-6);
        assert!((windows[3][0] - 0.75).abs() < 1e-6);
        // The un-slotted quad keeps the family window rather than vanishing.
        assert!((windows[4][0] - 0.0).abs() < 1e-6);
        // Every windowed quad is flagged as an entity-atlas sample.
        assert!(geometry
            .vertices
            .iter()
            .all(|vertex| vertex.material_flags() == 2));
        // The slot tint reaches albedo; the un-slotted quads keep the family
        // tint. Both streams agree on the resolved colour.
        let albedo = |quad: usize| geometry.vertices[quad * 4].albedo();
        assert!((albedo(3)[0] - 1.0).abs() < 0.02);
        assert!(albedo(3)[1] < 0.02 && albedo(3)[2] < 0.02);
        assert!(albedo(0).iter().all(|channel| (channel - 1.0).abs() < 0.02));
        assert!((geometry.lit_vertices[12].albedo[0] - 1.0).abs() < 0.02);
        assert!(geometry.lit_vertices[12].albedo[1] < 0.02);
    }

    /// R-1: a `BeaconRenderer` beam packs its rgb into the material lane
    /// (`BER_PACKED_RGB_FLAG`). That colour used to die at the composite
    /// upload, which ignored `tint_index`; it must now reach the vertices the
    /// renderer actually draws.
    #[test]
    fn packed_rgb_material_beam_reaches_the_composite_vertices() {
        use megu_client_mesh::ber_instancing::{
            build_extended_ber_mesh, BerDyeColor, VanillaBerExtendedKind, VanillaBerExtendedState,
        };
        let state = VanillaBerExtendedState::Beacon {
            beam_height: 6.0,
            active: true,
            rgb: [1.0, 0.0, 0.0],
            beam_yaw: 0.0,
        };
        let mesh = build_extended_ber_mesh(VanillaBerExtendedKind::Beacon, state);
        let mut geometry = EntityBerGeometry::default();
        build_entity_ber_geometry_mapped_into(
            &mut geometry,
            [(&mesh, [0.0; 3], [1.0; 3], None, Some((15, 15)), None)],
            &mut |_, _, _| (15, 15),
            1.0,
        );
        assert!(!geometry.vertices.is_empty());
        // The beam is the beacon family's only BER geometry — its base, glass
        // and cap are `models/block/beacon.json` — so every quad here carries
        // the packed colour.
        let red: Vec<_> = geometry
            .vertices
            .chunks(4)
            .filter(|quad| quad[0].albedo()[0] > 0.98 && quad[0].albedo()[1] < 0.02)
            .collect();
        assert!(
            !red.is_empty(),
            "packed beacon rgb never reached a vertex: {:?}",
            geometry
                .vertices
                .chunks(4)
                .map(|quad| quad[0].albedo())
                .collect::<Vec<_>>()
        );
        // The dye lane is a material id, not a packed colour, so a plain dye
        // id must not be mistaken for one.
        assert_eq!(
            entity_quad_tint(
                BerDyeColor::Blue.tint_index(),
                [1.0; 3]
            ),
            [1.0; 3]
        );
    }
}

/// GPU state for instanced particle billboards: the alpha-blended lit
/// pipeline (same blend/depth contract as `lit_alpha_pipeline`), the
/// static unit-quad vertex/index pair the vertex shader expands with
/// each instance's billboard axes, and nothing else — per-particle data
/// lives in the renderer's grow-only [`ParticleInstanceRing`].
struct ParticleBillboardGpu {
    pipeline: wgpu::RenderPipeline,
    quad_vertices: wgpu::Buffer,
    quad_indices: wgpu::Buffer,
}

/// Minimum device limits the instanced billboard path needs beyond what
/// every wgpu backend already guarantees: two vertex streams (unit quad
/// + instance ring), eight attribute slots, and a 76-byte stride.
fn particle_instancing_supported(device: &wgpu::Device) -> bool {
    let limits = device.limits();
    limits.max_vertex_buffers >= 2
        && limits.max_vertex_attributes >= 8
        && limits.max_vertex_buffer_array_stride >= std::mem::size_of::<ParticleInstance>() as u32
}

/// Clone the composite lit module with alpha testing enabled for shaped
/// terrain's opaque/cutout entry point. The explicit atlas UV path already
/// reads texel alpha; transparent leaf/plant texels must not rasterize as
/// black opaque fragments.
fn shaped_cutout_lit_wgsl(source: &str) -> String {
    const FRAGMENT_ANCHOR: &str = "@fragment\nfn lit_fs";
    const TEXEL: &str = "var texel = vec4<f32>(atlas_sample(in.atlas_index, in.uv), 1.0);";
    const SURFACE: &str = "let surface = in.albedo * texel.rgb;";
    const ALPHA_SAMPLE: &str = r#"
fn shaped_atlas_sample(sprite_id: u32, uv: vec2<f32>) -> vec4<f32> {
    if sprite_id >= arrayLength(&atlas_rects.rects) {
        return vec4<f32>(1.0);
    }
    let frame = atlas_rects.rects[sprite_id];
    let rect = frame.rect;
    let duv_dx = dpdx(uv) * rect.zw;
    let duv_dy = dpdy(uv) * rect.zw;
    let cur = textureSampleGrad(
        atlas_tex, atlas_sampler,
        rect.xy + fract(uv) * rect.zw,
        duv_dx, duv_dy,
    );
    if frame.anim.y <= 0.0 {
        return cur;
    }
    let next = textureSampleGrad(
        atlas_tex, atlas_sampler,
        vec2<f32>(rect.x + fract(uv.x) * rect.z,
                  frame.anim.x + fract(uv.y) * rect.w),
        duv_dx, duv_dy,
    );
    return mix(cur, next, frame.anim.y);
}

"#;
    let Some(split) = source.find(FRAGMENT_ANCHOR) else {
        return source.to_owned();
    };
    if !source.contains(TEXEL) || !source.contains(SURFACE) {
        return source.to_owned();
    }
    // The shared sub-world helper deliberately drops texture alpha for
    // opaque entity/voxel materials. Shaped terrain needs the alpha lane
    // for vanilla cutout holes, so clone the sampler as vec4 locally and
    // leave every other lighting/fog/f16 instruction untouched.
    let mut shaped = format!("{}{}{}", &source[..split], ALPHA_SAMPLE, &source[split..]);
    shaped = shaped.replace(
        TEXEL,
        "var texel = shaped_atlas_sample(in.atlas_index, in.uv);",
    );
    shaped.replacen(
        SURFACE,
        "if texel.a < 0.1 {\n            discard;\n        }\n    let surface = in.albedo * texel.rgb;",
        1,
    )
}

#[cfg(test)]
mod shaped_cutout_wgsl_tests {
    use super::{lit_wgsl, shaped_cutout_lit_wgsl};

    #[test]
    fn shaped_cutout_shader_reads_texture_alpha_before_discard() {
        for shader_f16 in [false, true] {
            let shaped = shaped_cutout_lit_wgsl(&lit_wgsl(shader_f16));
            assert!(
                shaped.contains("fn shaped_atlas_sample"),
                "alpha-aware sampler missing (f16={shader_f16})"
            );
            assert!(
                shaped.contains("var texel = shaped_atlas_sample(in.atlas_index, in.uv);"),
                "fragment does not use alpha-aware sampler (f16={shader_f16})"
            );
            assert!(
                !shaped
                    .contains("var texel = vec4<f32>(atlas_sample(in.atlas_index, in.uv), 1.0);"),
                "alpha-dropping texel assignment survived (f16={shader_f16})"
            );
            assert!(
                shaped.contains("if texel.a < 0.1"),
                "cutout discard missing (f16={shader_f16})"
            );
            assert!(
                !shaped.contains("if texel.a < 0.5"),
                "cutout threshold drifted from vanilla rendertype_cutout (f16={shader_f16})"
            );
        }
    }
}
/// GPU state for the composed pass: the fade/light-aware terrain pipeline,
/// the lit `TerrainVertex` pipelines (opaque + alpha), the instanced-part
/// pipeline, the dynamic-offset draw-uniform pool, and the shared
/// environment/lights uniforms. All pipelines share group layouts so one
/// pass binds every draw.
struct CompositeGpu {
    terrain_opaque_pipeline: wgpu::RenderPipeline,
    /// `terrain_opaque_pipeline`'s region-vertex variant for arena draws.
    terrain_region_pipeline: wgpu::RenderPipeline,
    terrain_alpha_pipeline: wgpu::RenderPipeline,
    lit_pipeline: wgpu::RenderPipeline,
    /// Explicit-UV shaped-terrain variant of `lit_pipeline` with alpha
    /// testing (stairs/fences share the same opaque depth-writing lane as
    /// cutout plants, whose transparent texels must discard).
    shaped_lit_pipeline: wgpu::RenderPipeline,
    /// Alpha-blended counterpart sharing the shaped module's texture-alpha
    /// sampler so translucent shaped blocks keep partial cutout coverage.
    shaped_lit_alpha_pipeline: wgpu::RenderPipeline,
    lit_alpha_pipeline: wgpu::RenderPipeline,
    instanced_pipeline: wgpu::RenderPipeline,
    /// Instanced particle billboard state — `None` when the device's
    /// limits cannot run the two-stream draw (`set_particle_billboards`
    /// then keeps the CPU-staged quad path).
    billboard: Option<ParticleBillboardGpu>,
    lit_frame_bg: wgpu::BindGroup,
    lit_frame_layout: wgpu::BindGroupLayout,
    /// Shadow-receiver bind group layout (`{receiver uniform, depth
    /// array, compare sampler}`), shared by [`ShadowGpu`] and pack
    /// `gbuffers_*` sub-world pipelines so a pack shader binding group 3
    /// accepts the live `shadow.receiver_bg`.
    shadow_receiver_layout: wgpu::BindGroupLayout,
    /// Four-group lit pipeline layout (`lit_frame`/`draw`/`env`/
    /// `shadow_receiver`) pack `gbuffers_entities`/`gbuffers_subworld`
    /// pipelines build against: group 3 stays unbound on shadow-free
    /// frames and carries the live cascade receiver when active.
    pack_lit_layout: wgpu::PipelineLayout,
    env_layout: wgpu::BindGroupLayout,
    draw_layout: wgpu::BindGroupLayout,
    draw_bg: wgpu::BindGroup,
    draw_ubo: wgpu::Buffer,
    draw_capacity: u64,
    frame_scratch: ComposedDrawScratch,
    /// Draw uniforms baked into the recorded opaque-terrain bundle; they
    /// persist at `draw_ubo` offsets `0..len` while the bundle is live so
    /// replays need no re-upload.
    terrain_draw_scratch: Vec<CompositeDrawUniforms>,
    env_ubo: wgpu::Buffer,
    lights_ubo: wgpu::Buffer,
    env_bg: wgpu::BindGroup,
    atlas: AtlasGpu,
    /// Vanilla `LightTexture` on the GPU: the 16x16 `(block, sky)` table
    /// rebuilt from [`crate::lightmap::LightTextureParams`] and re-uploaded
    /// when `sky_darken`, gamma or the dimension ambient moves.
    lightmap_texture: wgpu::Texture,
    lightmap_view: wgpu::TextureView,
    /// Linear + clamped like Vanilla's `GL_LINEAR` light map sampler, so a
    /// quad's interpolated `UV2` blends between texels.
    lightmap_sampler: wgpu::Sampler,
}

struct AtlasGpu {
    /// The atlas texture. Animated sprites re-upload their active frame into
    /// this texture every tick, so it stays reachable after the upload.
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    /// `SpriteFrame` table: 32 bytes per sprite — `rect` is the sampling
    /// window currently bound for the sprite, `anim` the `(next v0,
    /// blend)` pair. Animated sprites keep a constant frame-cell `rect`
    /// (their pixels move instead), so the `anim` aux stays zeroed.
    rects: wgpu::Buffer,
    state_sprites: wgpu::Buffer,
    /// CPU copy of the state→sprite table for explicit shaped-terrain
    /// fallback quads (the GPU storage buffer remains the packed path's copy).
    state_sprite_indices: Vec<u32>,
    sprite_indices: HashMap<String, u32>,
    /// Whole-strip tile rect per sprite index — the base each animated
    /// frame window is cut from.
    tiles: Vec<AtlasTileRect>,
    /// Sprites carrying a playback table, with the frame pixels they
    /// re-upload.
    animated: Vec<AnimatedSprite>,
    /// The `.mcmeta` clock value last written into `rects`, so steady
    /// frames cost one compare and no buffer writes.
    anim_tick: Option<u64>,
    /// Vanilla `TextureAtlasSprite.uvShrinkRatio()`: `4 / max(atlasW, atlasH)`.
    /// Zero when no atlas is uploaded, which disables the bake-time UV inset.
    uv_shrink: f32,
}

/// One atlas sprite with a playback table — the unit
/// [`GpuRenderer::tick_atlas_animations`] re-uploads per tick.
///
/// This is vanilla `TextureAtlasSprite` + `SpriteContents.byMipLevel`: the
/// sprite occupies one frame cell in the atlas, its pixels are replaced when
/// the active frame changes, and `uploaded` is the
/// [`SpriteAnimation::upload_key_at`] key of what the texture currently
/// holds, so a `time = n` frame costs one write and `n - 1` compares.
struct AnimatedSprite {
    /// Sprite index: the window lives at `rects[index]` in `SpriteFrame`
    /// units (byte offset `index * 32`).
    index: u32,
    animation: SpriteAnimation,
    /// The sprite's own pixels across the atlas mip chain, with the atlas
    /// origin each frame cell is cut from.
    source: SpritePixelLevels,
    /// Upload key of the frame the texture currently holds.
    uploaded: Option<(u32, u32, u32)>,
}

/// Byte stride of one sprite's `SpriteFrame` slot in the `atlas_rects`
/// table (a `rect` vec4 plus the `anim` aux vec4).
const ATLAS_SPRITE_FRAME_BYTES: u64 = 32;

#[cfg(test)]
#[test]
fn packed_grass_tint_is_top_only_and_atlas_magnification_is_nearest() {
    let sampler = block_atlas_sampler();
    assert_eq!(sampler.mag_filter, wgpu::FilterMode::Nearest);
    assert_eq!(sampler.min_filter, wgpu::FilterMode::Nearest);
    assert_eq!(sampler.mipmap_filter, wgpu::MipmapFilterMode::Linear);
    // Audit TF-2: no sampled LOD past vanilla's `Options.mipmapLevels` default.
    assert_eq!(sampler.lod_max_clamp, 4.0);
    for face in Direction::ALL {
        let mask = face_tint_mask(FACE_TINT_GRASS_TOP, face);
        assert_eq!(mask == 0, face == Direction::Up, "{face:?}");
        assert_eq!(face_tint_mask(0, face), 0);
    }
}

/// Audit TF-1: the face table spends bit 30 on vanilla `RenderType.cutoutMipped`
/// (`LeavesBlock` only) next to bit 31's tint suppression, so the sprite index
/// keeps the low 30 bits and the "no sprite" sentinel cannot collide with the
/// flag.
#[test]
fn cutout_mipped_material_bit_stays_outside_the_sprite_index() {
    assert_eq!(FACE_CUTOUT_MIPPED, 0x02);
    assert_eq!(CUTOUT_MIPPED_FACE, 0x4000_0000);
    assert_eq!(SPRITE_INDEX_MASK, 0x3fff_ffff);
    assert_eq!(NO_FACE_SPRITE, SPRITE_INDEX_MASK);
    assert_eq!(
        face_cutout_mipped_mask(FACE_CUTOUT_MIPPED),
        CUTOUT_MIPPED_FACE
    );
    assert_eq!(face_cutout_mipped_mask(0), 0);
    // Grass-tinted and mipped flags compose without dropping either bit, and a
    // real sprite id survives the mask.
    let word = 42
        | face_tint_mask(FACE_TINT_GRASS_TOP, Direction::North)
        | face_cutout_mipped_mask(FACE_CUTOUT_MIPPED);
    assert_eq!(word & SPRITE_INDEX_MASK, 42);
    assert_ne!(word & UNTINTED_FACE, 0);
    assert_ne!(word & CUTOUT_MIPPED_FACE, 0);
    assert_ne!(word & SPRITE_INDEX_MASK, NO_FACE_SPRITE);
}

/// Sprite-index resolution shared by `atlas_sprite_index`,
/// `set_block_state_sprites` and `set_atlas_animations`, mirroring
/// `PackedAtlas::tile_rect`'s lookup: exact name, then the path part of a
/// `namespace:path` id, then a `minecraft:`-prefixed guess.
fn sprite_index_of(indices: &HashMap<String, u32>, name: &str) -> Option<u32> {
    if let Some(&index) = indices.get(name) {
        return Some(index);
    }
    if let Some((_, path)) = name.split_once(':') {
        if let Some(&index) = indices.get(path) {
            return Some(index);
        }
    }
    if !name.contains(':') {
        return indices.get(&format!("minecraft:{name}")).copied();
    }
    None
}

impl AtlasGpu {
    fn bind_group(&self, device: &wgpu::Device, composite: &CompositeGpu) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("composite-env-atlas-bind-group"),
            layout: &composite.env_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: composite.env_ubo.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: composite.lights_ubo.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&self.view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.rects.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: self.state_sprites.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(&composite.lightmap_view),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::Sampler(&composite.lightmap_sampler),
                },
            ],
        })
    }
}

fn visual_env_bind_group(
    device: &wgpu::Device,
    composite: &CompositeGpu,
    texture: &wgpu::Texture,
) -> wgpu::BindGroup {
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let sampler = device.create_sampler(&pixel_art_sampler(wgpu::AddressMode::ClampToEdge));
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("composite-visual-texture-bind-group"),
        layout: &composite.env_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: composite.env_ubo.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: composite.lights_ubo.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: composite.atlas.rects.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: composite.atlas.state_sprites.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: wgpu::BindingResource::TextureView(&composite.lightmap_view),
            },
            wgpu::BindGroupEntry {
                binding: 7,
                resource: wgpu::BindingResource::Sampler(&composite.lightmap_sampler),
            },
        ],
    })
}

/// Shadow resources exist only while a nonzero-cascade preset is active.
/// Depth layers and the comparison sampler have matching lifetimes, while
/// each cascade owns an independent uniform buffer to avoid queue write
/// aliasing between passes in the same command submission.
/// Vertex layout for [`StainedCasterVertex`] (`MEGU_STAINED_GLASS_SHADOW_COLOR_WGSL`).
const STAINED_CASTER_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<StainedCasterVertex>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &[
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x3,
            offset: 0,
            shader_location: 0,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Uint32,
            offset: 12,
            shader_location: 1,
        },
    ],
};

/// Vertex layout for [`WaterVertex`] (`MEGU_WATER_SURFACE_WGSL`).
const WATER_VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<WaterVertex>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &[
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x3,
            offset: 0,
            shader_location: 0,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32,
            offset: 12,
            shader_location: 1,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Uint32,
            offset: 16,
            shader_location: 2,
        },
    ],
};

/// Vertex layout for [`LitTerrainVertex`] (`MEGU_TERRAIN_LIT_WGSL`).
const LIT_TERRAIN_VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<LitTerrainVertex>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &[
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x3,
            offset: 0,
            shader_location: 0,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x3,
            offset: 12,
            shader_location: 1,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x3,
            offset: 24,
            shader_location: 2,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Uint32,
            offset: 36,
            shader_location: 3,
        },
    ],
};

/// `MEGU_SHADOW_CUTOUT_DEPTH_WGSL` caster resources — lazily created the
/// first time a section carries `Layer::Cutout` quads, so worlds without
/// leaves/panes/glass pay zero.
struct CutoutGpu {
    pipeline: wgpu::RenderPipeline,
    /// `{atlas_tex, atlas_sampler, atlas_rects, atlas_states}` —
    /// group 3 of the cutout shader.
    bind_group: wgpu::BindGroup,
    /// `GpuRenderer::atlas_epoch` at creation — rebuilt on atlas reload.
    atlas_epoch: u64,
}

/// `MEGU_STAINED_GLASS_SHADOW_COLOR_WGSL` caster resources: pipeline,
/// per-cascade RGBA color targets (cleared white = full transmission)
/// and the staged caster vertex buffer.
struct StainedGpu {
    pipeline: wgpu::RenderPipeline,
    color_view: Vec<wgpu::TextureView>,
    vertices: wgpu::Buffer,
    vertex_count: u32,
}

/// `MEGU_WATER_SURFACE_WGSL` pass: own uniform (`view_proj`, `time`,
/// `camera_pos`) and single-bindgroup pipeline layout.
struct WaterGpu {
    pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

/// `MEGU_TERRAIN_LIT_WGSL` receiver path for explicitly uploaded
/// decoded-vertex terrain (`LitTerrainVertex` stream with
/// sky/block light in `light_attr`).
struct LitTerrainGpu {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
    /// `GpuRenderer::shadow_gpu_epoch` the group-0 bind group was built
    /// against — rebuilt when the shadow depth texture is recreated.
    shadow_epoch: u64,
}

/// `MEGU_SPATIAL_SHARPEN_WGSL` upscale pass for `render_scale < 100%`:
/// 5-tap edge-adaptive sharpening of the world color target.
struct SharpenGpu {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    uniform: wgpu::Buffer,
}

struct ShadowGpu {
    config: CascadeConfig,
    /// `{shadow_uniform}` caster layout — shared by the opaque, cutout
    /// and stained-glass caster pipelines.
    caster_layout: wgpu::BindGroupLayout,
    /// Whole-array depth view + comparison sampler (also used by the
    /// `MEGU_TERRAIN_LIT_WGSL` receiver bind group).
    array_view: wgpu::TextureView,
    compare_sampler: wgpu::Sampler,
    cutout: Option<CutoutGpu>,
    stained: Option<StainedGpu>,
    _texture: wgpu::Texture,
    layer_views: Vec<wgpu::TextureView>,
    receiver_uniform: wgpu::Buffer,
    receiver_bg: wgpu::BindGroup,
    caster_uniforms: Vec<wgpu::Buffer>,
    caster_bgs: Vec<wgpu::BindGroup>,
    draw_ubo: wgpu::Buffer,
    draw_bg: wgpu::BindGroup,
    draw_capacity: usize,
    terrain_depth: wgpu::RenderPipeline,
    /// `vs_terrain` variant reading the region-vertex layout for
    /// arena-resident shadow casters.
    terrain_region_depth: wgpu::RenderPipeline,
    lit_depth: wgpu::RenderPipeline,
    instanced_depth: wgpu::RenderPipeline,
    terrain_color: wgpu::RenderPipeline,
    /// Shadow-sampling `terrain_vs` variant for region-arena draws.
    terrain_region_color: wgpu::RenderPipeline,
    lit_color: wgpu::RenderPipeline,
    lit_alpha_color: wgpu::RenderPipeline,
    instanced_color: wgpu::RenderPipeline,
    /// Shadow-sampling `billboard_vs` variant — `Some` exactly when the
    /// composite billboard pipeline exists.
    billboard_color: Option<wgpu::RenderPipeline>,
    /// Epoch bumped every time `draw_ubo`/`draw_bg` are rebuilt —
    /// recorded cascade bundles bake dynamic offsets into the pool and
    /// must re-record after a resize.
    draw_pool_epoch: u64,
    /// Recorded per-cascade caster passes, one per depth-array layer:
    /// replayed while the [`CascadeBundleKey`] inputs hold.
    cascade_bundles: [Option<CascadeBundle>; 3],
    /// Retained caster scratch refilled by each `encode_shadow_map`
    /// instead of allocating fresh `Vec`s: slot 0 of `draws` is the
    /// shared 256-byte identity record every terrain caster binds at
    /// dynamic offset 0 (sub-world casters append their real model
    /// matrices after it), and the offset lists ride along for the
    /// bundle digest and `record_shadow_cascade`.
    caster_scratch: CasterScratch,
}

/// Per-frame caster-plan scratch for [`ShadowGpu::caster_scratch`] —
/// capacity survives across encodes so a steady re-record allocates
/// nothing.
#[derive(Default)]
struct CasterScratch {
    /// Draw-uniform records: `[0]` is the identity record every terrain
    /// caster shares; sub-world entries/batches push their `model`
    /// matrices starting at slot 1.
    draws: Vec<CompositeDrawUniforms>,
    /// `(coord, draw offset)` for non-arena opaque casters — always
    /// offset 0 since slot 0 holds the shared identity record.
    section_offsets: Vec<(SectionCoord, u32)>,
    /// Sorted coords with cutout index draws (stable pool slots).
    cutout_coords: Vec<SectionCoord>,
    /// `(region origin, draw offset)` for arena-resident casters.
    region_offsets: Vec<([i32; 3], u32)>,
    /// Draw offsets for opaque sub-world entries (real model matrices).
    entry_offsets: Vec<u32>,
    /// Draw offsets for instanced sub-world batches.
    batch_offsets: Vec<u32>,
}

fn pack_shadow_uniforms(value: &ShadowUniforms) -> [[f32; 4]; 27] {
    // The four matrices come first, followed by the WGSL vec4 fields.
    // Keep the packed representation on the stack for every UBO write.
    const { assert!(std::mem::size_of::<ShadowUniforms>() == 27 * 16) };
    let mut packed = [[0.0; 4]; 27];
    packed[..12].copy_from_slice(value.light_view_proj.as_flattened());
    packed[12..16].copy_from_slice(&value.camera_view_proj);
    packed[16..].copy_from_slice(&[
        value.cascade_splits,
        value.sun_direction,
        value.sun_color,
        value.moon_color,
        value.camera_position,
        value.camera_forward,
        value.camera_right,
        value.camera_up,
        value.shadow_params,
        value.render_params,
        value.celestial_params,
    ]);
    packed
}

/// Write the packed lighting-feature bits into the `camera_forward.w`
/// lane. Every built-in WGSL pass reads only `.xyz` of `camera_forward`
/// (verified across `builtin_shadow_wgsl.rs`), so the lane carries the
/// Settings -> Video toggles to `MEGU_TERRAIN_LIT_WGSL` with zero
/// uniform-layout or binding changes; `0.0` is the vanilla receiver.
fn apply_lighting_feature_flags(
    uniforms: &mut ShadowUniforms,
    comfort_exposure: bool,
    indirect_light_bounce: bool,
) {
    uniforms.camera_forward[3] =
        pack_lighting_feature_flags(comfort_exposure, indirect_light_bounce);
}

/// Minimal `ShadowUniforms` for the water pass when no shadow preset is
/// active: camera transform plus the celestial fields
/// `MEGU_WATER_SURFACE_WGSL` actually reads (`sun_direction`,
/// `render_params` quality/day-phase, `sun_color`, `moon_color`,
/// `celestial_params`). Derived from the live server clock so water
/// still tracks day/night with shadows off.
fn water_fallback_uniforms(
    view_proj: Mat4,
    camera_position: [f32; 3],
    world_time_ticks: u64,
) -> ShadowUniforms {
    let sun = compute_sun_direction(world_time_ticks);
    let day_phase = (world_time_ticks % 24_000) as f32 / 24_000.0;
    let identity = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    ShadowUniforms {
        light_view_proj: [identity, identity, identity],
        camera_view_proj: view_proj,
        cascade_splits: [0.0; 4],
        sun_direction: [sun[0], sun[1], sun[2], 0.0],
        sun_color: [1.0, 0.98, 0.92, 1.0],
        moon_color: [0.55, 0.62, 0.78, 0.35],
        camera_position: [
            camera_position[0],
            camera_position[1],
            camera_position[2],
            1.0,
        ],
        camera_forward: [0.0, 0.0, 1.0, 0.0],
        camera_right: [1.0, 0.0, 0.0, 0.0],
        camera_up: [0.0, 1.0, 0.0, 0.0],
        shadow_params: [0.0; 4],
        // quality tier + day phase (+fog/exposure unused by water).
        render_params: [1.0, day_phase, 0.0, 1.0],
        celestial_params: [0.0; 4],
    }
}

/// Composite opaque geometry receives a distinct shader entry when shadows
/// are active. The original shaders and layouts remain usable for Off and
/// Feather without any shadow texture, binding, or sampling instructions.
pub fn composed_shadow_wgsl(source: &str, terrain: bool) -> String {
    // Grow the appended `ShadowUniforms` decl by the `shadow_rel` tail —
    // the receiver uniform buffer carries it at the same offset.
    let grown_sampling = MEGU_SHADOW_SAMPLING_WGSL.replacen(
        "    celestial_params: vec4<f32>,\n};",
        "    celestial_params: vec4<f32>,\n    shadow_rel: array<mat4x4<f32>, 3>,\n};",
        1,
    );
    assert!(
        grown_sampling.contains("shadow_rel: array<mat4x4<f32>, 3>"),
        "shadow uniform decl anchor missing"
    );
    if terrain {
        // Terrain `in.world` is camera-relative now, so the appended
        // sampling module is rewritten in place: every cascade fetch reads
        // the `shadow_rel` (`light_view_proj * T(camera_pos)`) tail and the
        // view-distance dot skips the absolute camera position — `world`
        // already IS `world - camera_position`. Entry names stay
        // `shadow_visibility*`, so call sites and WGSL pin tests are
        // unchanged; only the matrix source moves.
        let sampling = grown_sampling
            .replace("shadow.light_view_proj[", "shadow.shadow_rel[")
            .replace(
                "dot(world - shadow.camera_position.xyz,\n                                    shadow.camera_forward.xyz)",
                "dot(world, shadow.camera_forward.xyz)",
            );
        for anchor in [
            "shadow.shadow_rel[",
            "dot(world, shadow.camera_forward.xyz)",
        ] {
            assert!(
                sampling.contains(anchor),
                "terrain shadow sampling anchor missing: {anchor}"
            );
        }
        let shader = source.replacen(
            "var color = in.albedo;",
            "var color = in.albedo * (0.38 + 0.62 * shadow_visibility(in.world, n));",
            1,
        );
        format!("{shader}\n{sampling}")
    } else {
        let shader = source.replace(
            "light += vec3<f32>(env.sun.w) * max(dot(n, normalize(env.sun.xyz)), 0.0);",
            "light += vec3<f32>(env.sun.w) * max(dot(n, normalize(env.sun.xyz)), 0.0) * shadow_visibility(in.world, n);",
        );
        // Lit receivers keep absolute model-space `in.world`, so they keep
        // the absolute `light_view_proj` fetches — the `shadow_rel` tail
        // simply goes unread.
        format!("{shader}\n{grown_sampling}")
    }
}

// ---------------------------------------------------------------------------
// SHADER_F16 half-precision fragment variants (capability-gated)
// ---------------------------------------------------------------------------

/// `COMPOSITE_TERRAIN_WGSL` with `enable f16;` and half-precision dynamic-light
/// accumulation — derived from the single `COMPOSITE_TERRAIN_WGSL` source by
/// swapping `DynLightVec`/`DynLightScalar` to `vec3<f16>`/`f16` (the same
/// alias-swap pattern [`sky_wgsl_f16`] uses). Sharing one fragment source
/// prevents f16 builds from drifting on fluid sampling, mip gradients, or the
/// `cutout_mipped` alpha threshold.
pub fn terrain_wgsl_f16() -> String {
    let source = COMPOSITE_TERRAIN_WGSL.replace(
        "alias DynLightVec = vec3<f32>;\nalias DynLightScalar = f32;",
        "alias DynLightVec = vec3<f16>;\nalias DynLightScalar = f16;",
    );
    assert_ne!(
        source, COMPOSITE_TERRAIN_WGSL,
        "COMPOSITE_TERRAIN_WGSL dyn-light alias anchor missing"
    );
    format!("enable f16;\n{source}")
}

/// Use half precision for sky color accumulation. Ray directions, hashes,
/// and the small angular thresholds for celestial discs stay full precision.
pub fn sky_wgsl_f16() -> String {
    let source = MEGU_SKY_ATMOSPHERE_WGSL.replace(
        "alias SkyColor = vec3<f32>;\nalias SkyWeight = f32;",
        "alias SkyColor = vec3<f16>;\nalias SkyWeight = f16;",
    );
    format!("enable f16;\n{source}")
}

/// Capability-gated terrain WGSL: the `enable f16;` fragment variant when
/// the device granted `SHADER_F16` ([`AdapterReport::shader_f16`]), the
/// baseline `f32` module everywhere else. Both branches feed the same
/// pipeline signature — vertex buffers, varyings and outputs are
/// identical — so the fallback is a pure module swap.
pub fn terrain_wgsl(shader_f16: bool) -> Cow<'static, str> {
    if shader_f16 {
        Cow::Owned(terrain_wgsl_f16())
    } else {
        Cow::Borrowed(COMPOSITE_TERRAIN_WGSL)
    }
}

/// Capability-gated sky/atmosphere WGSL under the same gate as
/// [`terrain_wgsl`].
pub fn sky_wgsl(shader_f16: bool) -> Cow<'static, str> {
    if shader_f16 {
        Cow::Owned(sky_wgsl_f16())
    } else {
        Cow::Borrowed(MEGU_SKY_ATMOSPHERE_WGSL)
    }
}

/// The shared sky includes the Vanilla eight-phase lunar terminator.
pub fn sky_wgsl_with_moon_phase(shader_f16: bool) -> Cow<'static, str> {
    sky_wgsl(shader_f16)
}

fn water_surface_wgsl(target_format: wgpu::TextureFormat) -> String {
    const DEPTH_LANE: &str = "@location(1) depth_hint: f32,";
    let (input, rest) = MEGU_WATER_SURFACE_WGSL
        .split_once(DEPTH_LANE)
        .expect("water depth input anchor missing");
    let (output, body) = rest
        .split_once(DEPTH_LANE)
        .expect("water depth output anchor missing");
    let mut source = format!(
        "{input}{DEPTH_LANE}\n    @location(2) tint: u32,{output}{DEPTH_LANE}\n    @location(2) biome_tint: vec3<f32>,{body}",
    );
    source = source.replace(
        "out.depth_hint = input.depth_hint;",
        r#"out.depth_hint = input.depth_hint;
    let tint = select(input.tint, 0x3f76e4u, input.tint == 0u);
    out.biome_tint = packed_srgb_rgb8_to_linear(tint);"#,
    );
    let body_start = source
        .find("fn water_body_tint(")
        .expect("water body tint anchor missing");
    let filter_start = source[body_start..]
        .find("    // camera_right is unused by this water pass")
        .expect("water depth filter anchor missing")
        + body_start;
    source.replace_range(
        body_start..filter_start,
        "fn water_body_tint(day: f32, twilight: f32, biome_tint: vec3<f32>) -> vec3<f32> {\n    let time_tint = biome_tint * (0.24 + 0.51 * day) * (1.0 - 0.15 * twilight);\n",
    );
    source = source.replace(
        "water_body_tint(day, twilight)",
        "water_body_tint(day, twilight, input.biome_tint)",
    );
    source = source.replace(
        "let seabed = vec3<f32>(0.12, 0.36, 0.31)",
        "let seabed = input.biome_tint",
    );
    let source = if target_format.is_srgb() {
        source.replace(
            "pow(max(color, vec3<f32>(0.0)),\n                         vec3<f32>(1.0 / 2.2))",
            "max(color, vec3<f32>(0.0))",
        )
    } else {
        source
    };
    format!("{SRGB_DECODE_WGSL}{source}")
}

// Word-wise FNV-1a step (`hash ^= word; hash *= prime`) — deliberately
// *not* the byte-wise `megu_core::hash::fnv1a64`/`Fnv1a64` stream, so the
// digests below stay bit-identical to their historical values. Only the
// offset basis and prime are shared with `megu_core::hash`.
fn fnv1a_u64(hash: &mut u64, value: u64) {
    *hash ^= value;
    *hash = hash.wrapping_mul(FNV1A_PRIME);
}

fn fnv1a_u32(hash: &mut u64, value: u32) {
    fnv1a_u64(hash, u64::from(value));
}

/// Digest of the empty bank — the `last_shadow_casters` seed, so a bank
/// that never gains casters produces no spurious invalidation.
const EMPTY_CASTER_DIGEST: u64 = FNV1A_OFFSET;

/// Snapshot caster identities, transforms and visibility across composed
/// frames as a deterministic `u64` FNV-1a digest — zero allocation, same
/// field set the old `Vec<u32>` signature hashed. Geometry and instance
/// uploads also invalidate via their dirty flags before GPU
/// synchronization clears those flags.
pub fn subworld_caster_digest(bank: &SubWorldRenderBank) -> u64 {
    let mut hash = FNV1A_OFFSET;
    for entry in bank.entries() {
        // Translucent sheets (voxel clouds, water planes) never draw into
        // the depth map — excluding them keeps their transform-only drift
        // from churning the shadow-cache key. The cloud deck ids are
        // filtered explicitly too so a future opaque-alpha deck can
        // never cast a bogus shadow.
        if entry.alpha < 0.999 || is_cloud_subworld_id(entry.id) {
            continue;
        }
        fnv1a_u64(&mut hash, entry.id);
        for v in entry.transform.position {
            fnv1a_u32(&mut hash, v.to_bits());
        }
        for v in entry.transform.quaternion {
            fnv1a_u32(&mut hash, v.to_bits());
        }
        fnv1a_u32(&mut hash, entry.transform.scale.to_bits());
        fnv1a_u32(&mut hash, entry.alpha.to_bits());
        fnv1a_u64(&mut hash, entry.vertices.len() as u64);
        fnv1a_u64(&mut hash, entry.indices.len() as u64);
    }
    for batch in bank.batches() {
        fnv1a_u32(&mut hash, batch.mesh_kind);
        for v in batch.transform.position {
            fnv1a_u32(&mut hash, v.to_bits());
        }
        for v in batch.transform.quaternion {
            fnv1a_u32(&mut hash, v.to_bits());
        }
        fnv1a_u32(&mut hash, batch.transform.scale.to_bits());
        fnv1a_u64(&mut hash, batch.template_vertices.len() as u64);
        fnv1a_u64(&mut hash, batch.template_indices.len() as u64);
        fnv1a_u64(&mut hash, batch.instances.len() as u64);
        // Per-instance placement + spin is caster geometry: a water
        // wheel advancing `rot_uv_frame` without it would leave the
        // shadow map frozen mid-turn.
        for inst in &batch.instances {
            for v in inst.pos_scale {
                fnv1a_u32(&mut hash, v.to_bits());
            }
            for v in inst.rot_uv_frame {
                fnv1a_u32(&mut hash, v.to_bits());
            }
            fnv1a_u32(&mut hash, inst.mesh_kind);
            fnv1a_u32(&mut hash, inst.subworld_id);
        }
    }
    hash
}

fn subworld_casters_dirty(bank: &SubWorldRenderBank) -> bool {
    bank.entries()
        .any(|entry| entry.dirty && entry.alpha >= 0.999 && !is_cloud_subworld_id(entry.id))
        || bank
            .batches()
            .any(|batch| batch.geometry_dirty || batch.instances_dirty)
}

// ---------------------------------------------------------------------------
// Rotation-invariant CSM ortho + sky uniform machinery
// ---------------------------------------------------------------------------

fn v3_dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn v3_cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn v3_scale(a: [f32; 3], k: f32) -> [f32; 3] {
    [a[0] * k, a[1] * k, a[2] * k]
}

fn v3_add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn v3_norm(a: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let sq = v3_dot(a, a);
    if sq.is_finite() && sq > 1.0e-12 {
        v3_scale(a, sq.sqrt().recip())
    } else {
        fallback
    }
}

/// World-space volume one shadow cascade covers: a texel-snapped
/// light-space ortho box expressed back in world axes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CascadeOrtho {
    /// World-space center of the ortho box (texel-snapped light center).
    pub center: [f32; 3],
    /// Half extent along `light_right`/`light_up` (shared radius).
    pub radius: f32,
    /// Half extent along the sun axis.
    pub depth_radius: f32,
    /// Light basis `(light_right, light_up, sun)`.
    pub axes: [[f32; 3]; 3],
}

/// Conservative world-space AABB of one cascade's ortho volume — used to
/// cull caster regions/sections that cannot touch the cascade.
pub fn cascade_world_aabb(ortho: &CascadeOrtho) -> ([f32; 3], [f32; 3]) {
    let [right, up, sun] = ortho.axes;
    let mut min = ortho.center;
    let mut max = ortho.center;
    for i in 0..3 {
        let half =
            ortho.radius * (right[i].abs() + up[i].abs()) + ortho.depth_radius * sun[i].abs();
        min[i] -= half;
        max[i] += half;
    }
    (min, max)
}

/// `true` when the world AABB `[min, max]` intersects the cascade's
/// conservative world AABB — the per-cascade caster cull test.
pub fn aabb_in_cascade(min: [f32; 3], max: [f32; 3], ortho: &CascadeOrtho) -> bool {
    let (cmin, cmax) = cascade_world_aabb(ortho);
    min[0] <= cmax[0]
        && max[0] >= cmin[0]
        && min[1] <= cmax[1]
        && max[1] >= cmin[1]
        && min[2] <= cmax[2]
        && max[2] >= cmin[2]
}

/// [`ShadowUniforms`] plus the per-cascade light-space ortho volumes the
/// matrices were built from — the culler needs the volumes, the depth
/// passes need the matrices.
#[derive(Clone, Copy)]
struct StableShadow {
    uniforms: ShadowUniforms,
    orthos: [CascadeOrtho; 3],
}

/// Rotation-invariant shadow uniforms: identical to
/// `build_shadow_uniforms_celestial` except each cascade's light ortho
/// centers on a bounding sphere around the camera *position* covering
/// every point the frustum can see within the split distance — yaw and
/// pitch cannot move it, so a pure look rotation never changes the
/// rendered depth map (no shimmer, full cache reuse).
fn build_stable_shadow_uniforms(
    camera: &Camera,
    aspect: f32,
    config: CascadeConfig,
    world_time_ticks: u64,
    moon_phase: u8,
    shadow_far: f32,
) -> StableShadow {
    let shadow_camera = ShadowCamera {
        position: camera.position,
        forward: camera.forward_vector(),
        up: [0.0, 1.0, 0.0],
        fov_y_radians: camera.fov_deg.to_radians(),
        aspect_ratio: aspect,
        near: camera.near,
        far: camera.far,
    };
    let mut uniforms = build_shadow_uniforms_celestial(
        shadow_camera,
        config,
        world_time_ticks,
        moon_phase,
        EclipseMode::None,
    );
    // `sun_color.w` is unused by the built-in lighting shaders; carry the
    // Vanilla moon texture phase there for the sky dome's terminator.
    uniforms.sun_color[3] = f32::from(moon_phase % 8);
    let position = if camera.position.iter().all(|v| v.is_finite()) {
        camera.position
    } else {
        [0.0; 3]
    };
    let near = if camera.near.is_finite() {
        camera.near.max(0.01)
    } else {
        0.1
    };
    let camera_far = if camera.far.is_finite() {
        camera.far.max(near + 1.0)
    } else {
        192.0
    };
    // Shadow splits only need to cover the fogged view: the ×4 depth far
    // plane exists to keep the depth buffer from clipping the fog skirt,
    // not to light it. Deriving cascades from `camera.far` inflates the
    // near cascade until per-cascade AABB culling can never fire — cap the
    // split range at the live fog end instead.
    let far = if shadow_far.is_finite() && shadow_far > near {
        shadow_far.min(camera_far)
    } else {
        camera_far
    };
    let fov = if camera.fov_deg.is_finite() {
        camera
            .fov_deg
            .to_radians()
            .clamp(0.1, std::f32::consts::PI - 0.1)
    } else {
        std::f32::consts::PI / 3.0
    };
    let aspect = if aspect.is_finite() {
        aspect.clamp(0.25, 8.0)
    } else {
        16.0 / 9.0
    };
    let tan_half_fov = (fov * 0.5).tan();
    let sun = compute_sun_direction(world_time_ticks);
    // Sun by day, real moon at `-sun` by night — identical caster rule to
    // `build_shadow_uniforms_celestial` and `MEGU_SHADOW_SAMPLING_WGSL`'s
    // `shadow_caster_direction`, so light space stays overhead through the
    // whole day cycle instead of pointing into the earth after sunset.
    let caster = if sun[1] >= 0.0 {
        sun
    } else {
        v3_scale(sun, -1.0)
    };
    let light_right = v3_norm(v3_cross([0.0, 0.0, 1.0], caster), [1.0, 0.0, 0.0]);
    let light_up = v3_cross(caster, light_right);
    let count = config.cascade_count.min(3);
    let splits = compute_cascade_splits(near, far, count, 0.65);
    let mut orthos = [CascadeOrtho {
        center: [0.0; 3],
        radius: 0.0,
        depth_radius: 0.0,
        axes: [light_right, light_up, caster],
    }; 3];
    for (index, &end) in splits.iter().enumerate() {
        // Bounding sphere centered on the camera covering the whole
        // frustum slice out to `end` — the far-face corner is the
        // farthest reachable point and carries no forward-axis term,
        // so the volume is identical under any camera rotation.
        let h = tan_half_fov * end;
        let w = h * aspect;
        let reach = (end * end + w * w + h * h).sqrt();
        // Stable extent quantized to a sixteenth of a world block.
        let radius = (reach * 16.0).ceil().max(16.0) / 16.0;
        let texel = 2.0 * radius / config.map_resolution.max(1) as f32;
        let snap = |coordinate: f32| (coordinate / texel).round() * texel;
        let cx = snap(v3_dot(position, light_right));
        let cy = snap(v3_dot(position, light_up));
        let cz = snap(v3_dot(position, caster));
        let depth_radius = radius * 4.0;
        let inverse_depth = 1.0 / (2.0 * depth_radius);
        uniforms.light_view_proj[index] = [
            [
                light_right[0] / radius,
                light_up[0] / radius,
                -caster[0] * inverse_depth,
                0.0,
            ],
            [
                light_right[1] / radius,
                light_up[1] / radius,
                -caster[1] * inverse_depth,
                0.0,
            ],
            [
                light_right[2] / radius,
                light_up[2] / radius,
                -caster[2] * inverse_depth,
                0.0,
            ],
            [
                -cx / radius,
                -cy / radius,
                (depth_radius + cz) * inverse_depth,
                1.0,
            ],
        ];
        orthos[index] = CascadeOrtho {
            center: v3_add(
                v3_add(v3_scale(light_right, cx), v3_scale(light_up, cy)),
                v3_scale(caster, cz),
            ),
            radius,
            depth_radius,
            axes: [light_right, light_up, caster],
        };
    }
    // The receiver picks its cascade by view depth against
    // `cascade_splits`, so the uniform must carry the same split distances
    // the ortho volumes were built from — `build_shadow_uniforms_celestial`
    // derived its copy from the ×4 depth far plane, which no longer bounds
    // the cascade range.
    for (index, &end) in splits.iter().enumerate() {
        uniforms.cascade_splits[index] = end;
    }
    for lane in splits.len()..4 {
        uniforms.cascade_splits[lane] = far;
    }
    StableShadow { uniforms, orthos }
}

/// Squared distance from `camera` to the center of the 8x4x8-section
/// region rooted at `origin` (region-local section coords × 16 blocks).
pub fn region_center_dist2(origin: [i32; 3], camera: [f32; 3]) -> f32 {
    let center = [
        origin[0] as f32 * EDGE as f32 + (EDGE * 4) as f32,
        origin[1] as f32 * EDGE as f32 + (EDGE * 2) as f32,
        origin[2] as f32 * EDGE as f32 + (EDGE * 4) as f32,
    ];
    (0..3)
        .map(|i| (center[i] - camera[i]) * (center[i] - camera[i]))
        .sum()
}

/// Sort region origins ascending by squared camera distance —
/// front-to-back, so hardware Early-Z/Hi-Z rejects occluded far terrain
/// instead of shading it first.
pub fn sort_regions_front_to_back(origins: &mut [[i32; 3]], camera: [f32; 3]) {
    origins.sort_by_key(|origin| region_center_dist2(*origin, camera).to_bits());
}

/// Arena keys already arrive in origin order. Including the origin in
/// the key preserves stable distance-sort ties without allocating sort
/// storage or recomputing distances during comparisons.
fn order_regions(
    order: &mut Vec<(u32, [i32; 3])>,
    origins: impl Iterator<Item = [i32; 3]>,
    camera: [f32; 3],
) {
    order.clear();
    order.extend(origins.map(|origin| (region_center_dist2(origin, camera).to_bits(), origin)));
    order.sort_unstable();
}

/// Positive-vertex (p-vertex) six-plane AABB frustum test, branchless:
/// each plane is tested against the box corner farthest along its
/// normal, so a box is rejected only when it lies *entirely* outside at
/// least one plane — six dot products, zero false negatives. This is the
/// exact contract `SECTION_CULL_WGSL`'s `aabb_in_frustum` implements on
/// the GPU. The per-plane math matches
/// [`megu_core::geom::Frustum::contains_aabb_pvertex`], but `planes` is an
/// arbitrary-length slice (callers and tests pass single planes too), so
/// it cannot be routed through `Frustum`'s fixed `[Plane; 6]`.
pub fn aabb_in_frustum_pvertex(min: [f32; 3], max: [f32; 3], planes: &[[f32; 4]]) -> bool {
    let mut inside = true;
    for &[nx, ny, nz, d] in planes {
        let pos = [
            if nx >= 0.0 { max[0] } else { min[0] },
            if ny >= 0.0 { max[1] } else { min[1] },
            if nz >= 0.0 { max[2] } else { min[2] },
        ];
        inside &= nx * pos[0] + ny * pos[1] + nz * pos[2] + d >= 0.0;
    }
    inside
}

/// 21-bits-per-lane 3D Morton (Z-order) code — a thin re-export of the
/// canonical `megu_core::math_opt_engine::morton3d_encode` SWAR spread,
/// kept under the historical name for embedders. Interleaving keeps
/// spatial neighbours adjacent — the locality-preserving tie-breaker
/// inside one camera-distance ring.
pub fn morton3d(x: u32, y: u32, z: u32) -> u64 {
    morton3d_encode(x, y, z)
}

/// Morton key for a signed section coordinate via the canonical
/// `megu_core::math_opt_engine::morton3d_signed`: each axis clamps to
/// `[-2^20, 2^20 - 1]` and biases by `+2^20`, so every section coord in
/// ±2^20 (±16.7M blocks) maps distinctly and out-of-range coords
/// saturate at the edge instead of wrapping (Z-order is a locality
/// hash, not a comparator).
pub fn section_morton_key(coord: SectionCoord) -> u64 {
    morton3d_signed(coord.0, coord.1, coord.2)
}

/// Vertical focal length in pixels for `camera` over a `height_px`-tall
/// viewport: `f_y = h / (2·tan(fov_y/2))` — the exact `focal_y_px`
/// argument [`projected_sphere_diameter_px`] expects, matching
/// `Camera::projection_matrix`'s `cot(fov_y/2)` scaled to pixels.
/// Non-finite inputs yield a non-finite focal, which the projection
/// helper fails closed to `INFINITY` (never culls).
fn camera_focal_y_px(camera: &crate::Camera, height_px: u32) -> f32 {
    let f = 1.0 / (camera.fov_deg.to_radians() * 0.5).tan();
    height_px as f32 * 0.5 * f
}

/// O(1) fast reject for a `EDGE`-sized section whose perspective
/// silhouette falls under half a pixel — it cannot cover any sample
/// point, so skipping it loses no visible fragment. Uses the
/// Mara–McGuire 2013 closed-form [`projected_sphere_diameter_px`]:
/// the silhouette diameter depends only on `‖c_view‖`, so the
/// world-space distance is passed head-on (the helper's
/// camera-inside → `INFINITY` contract still prevents a false reject).
pub fn is_subpixel_section(camera_position: [f32; 3], aabb_min: [f32; 3], focal_y_px: f32) -> bool {
    const SUBPIXEL_THRESHOLD_PX: f32 = 0.5;
    let half = EDGE as f32 * 0.5;
    let center = [aabb_min[0] + half, aabb_min[1] + half, aabb_min[2] + half];
    let distance = (0..3)
        .map(|i| (center[i] - camera_position[i]) * (center[i] - camera_position[i]))
        .sum::<f32>()
        .sqrt();
    // Bounding sphere of the EDGE³ box: half the space diagonal.
    let radius = half * 3.0_f32.sqrt();
    projected_sphere_diameter_px([0.0, 0.0, distance], radius, focal_y_px) < SUBPIXEL_THRESHOLD_PX
}

/// Conservative whole-tile frustum decision driven by
/// [`LipschitzTileClassifier`]: each plane's signed distance
/// `n·p + d` is a linear field with Lipschitz constant `‖n‖`, so one
/// centre sample proves a box "strictly outside" (cull) or "strictly
/// inside" (that plane can never reject it). The Euclidean Lipschitz
/// radius is looser than the exact per-axis support, so a uniform
/// verdict is always safe — only a mixed plane falls through to the
/// exact p-vertex sweep over the un-decided subset.
pub fn section_frustum_visible(min: [f32; 3], planes: &[[f32; 4]]) -> bool {
    let half = EDGE as f64 * 0.5;
    let center = [
        f64::from(min[0]) + half,
        f64::from(min[1]) + half,
        f64::from(min[2]) + half,
    ];
    let half_extents = [half; 3];
    let mut mixed = [[0.0f32; 4]; 8];
    let mut mixed_count = 0usize;
    for &[nx, ny, nz, d] in planes {
        if mixed_count >= mixed.len() {
            break;
        }
        let center_value = f64::from(nx) * center[0]
            + f64::from(ny) * center[1]
            + f64::from(nz) * center[2]
            + f64::from(d);
        let bound = f64::from(nx.mul_add(nx, ny.mul_add(ny, nz * nz)).sqrt());
        match LipschitzTileClassifier::classify_subtile_lipschitz(center_value, bound, half_extents)
        {
            // Strictly outside this plane — provably invisible.
            TileSignDecision::UniformNegative => return false,
            // Strictly inside — this plane can never cull the box.
            TileSignDecision::UniformPositive => {}
            TileSignDecision::MixedRequiresEvaluation => {
                mixed[mixed_count] = [nx, ny, nz, d];
                mixed_count += 1;
            }
        }
    }
    mixed_count == 0 || box_in_frustum(min, &mixed[..mixed_count])
}

/// Opaque submission order for one section: the quantized radial
/// distance ring (16-block bands, nearest first) then the Morton Z-order
/// tie-breaker — front-to-back maximizes hardware Early-Z/Hi-Z rejection
/// while Z-order keeps GPU L2 spatial locality inside each ring.
pub fn opaque_section_sort_key(coord: SectionCoord, camera: [f32; 3]) -> (u32, u64) {
    let half = EDGE as f32 * 0.5;
    let center = [
        coord.0 as f32 * EDGE as f32 + half,
        coord.1 as f32 * EDGE as f32 + half,
        coord.2 as f32 * EDGE as f32 + half,
    ];
    let dist = (0..3)
        .map(|i| (center[i] - camera[i]) * (center[i] - camera[i]))
        .sum::<f32>()
        .sqrt();
    ((dist / EDGE as f32) as u32, section_morton_key(coord))
}

/// Grow-only GPU-driven indirect opaque buffers (audit
/// `GPU-INDIRECT-AND-OPT-WIRE`): `SectionGpuRecord` inputs plus the
/// GPU-written `IndirectArgs` the render pass consumes — reallocated
/// only when residency outgrows capacity, so steady-state frames cost
/// zero `create_buffer` calls.
struct GpuIndirectBuffers {
    /// `SectionGpuRecord` array the cull pass reads.
    sections: wgpu::Buffer,
    /// `IndirectArgs` array the cull pass writes and the opaque pass
    /// draws from (`STORAGE` for the shader, `INDIRECT` for the draw).
    args: wgpu::Buffer,
    /// `CullStats` atomics, zeroed before each dispatch.
    stats: wgpu::Buffer,
    /// Per-section kept bucket masks (reserved for masked draws).
    masks: wgpu::Buffer,
    /// `CullUniforms` for the frame's cull dispatch.
    uniforms: wgpu::Buffer,
    /// Section-record capacity every buffer was sized for.
    capacity: usize,
    /// Record coords in args order — the test/debug readback mapping.
    record_coords: Vec<SectionCoord>,
    /// CPU shadow of `sections` — the baseline the next frame's record
    /// pack diffs against, so steady frames upload zero bytes and a
    /// changed residency uploads only the coalesced dirty spans.
    record_shadow: Vec<SectionGpuRecord>,
    /// Cached pack key & runs so steady frames skip region sorting, per-region
    /// slot Vec allocs, repacking, and shadow diffing completely.
    packed_world_revision: u64,
    packed_camera_section: [i32; 3],
    packed_morton: bool,
    cached_runs: Vec<GpuIndirectRun>,
    cached_count: u32,
}

/// One region's contiguous run inside the frame's indirect args buffer.
#[derive(Clone, Copy)]
struct GpuIndirectRun {
    /// `region_arenas` key — picks the vertex buffer and bind group.
    origin: [i32; 3],
    /// First arg slot of the run.
    first: u32,
    /// Consecutive args in the run.
    count: u32,
}

/// One region's indirect-pack step (AUDIT-2 H6): collect the
/// draw-resident slots — staged `pending_writes` excluded — into
/// `slot_scratch` (cleared in place, capacity retained across regions
/// and frames), sort them deterministically, and append their
/// `SectionGpuRecord`s + coords to `records`/`record_coords`. Returns
/// the region's contiguous [`GpuIndirectRun`], or `None` when no slot is
/// draw-ready. The `(key, coord)` total-order keys make the unstable
/// sort bit-identical to the previous stable sort: `slot_scratch`
/// arrives BTreeMap-ordered by `SectionCoord`, so equal sort keys were
/// already coord-ordered.
#[allow(clippy::too_many_arguments)]
fn pack_region_indirect_records(
    origin: [i32; 3],
    arena_slots: &BTreeMap<SectionCoord, ArenaSlot>,
    pending_writes: &BTreeMap<SectionCoord, (u64, Vec<u8>)>,
    camera_position: [f32; 3],
    morton_order_enabled: bool,
    slot_scratch: &mut Vec<(SectionCoord, ArenaSlot)>,
    record_coords: &mut Vec<SectionCoord>,
    records: &mut Vec<SectionGpuRecord>,
) -> Option<GpuIndirectRun> {
    slot_scratch.clear();
    slot_scratch.extend(
        arena_slots
            .iter()
            .filter(|(coord, _)| !pending_writes.contains_key(*coord))
            .map(|(&coord, &slot)| (coord, slot)),
    );
    if slot_scratch.is_empty() {
        return None;
    }
    if morton_order_enabled {
        slot_scratch.sort_unstable_by_key(|&(coord, _)| {
            (opaque_section_sort_key(coord, camera_position), coord)
        });
    } else {
        // Deterministic Morton order avoids spurious HashMap-order
        // diffs when `morton_order_enabled` is off.
        slot_scratch.sort_unstable_by_key(|&(coord, _)| (section_morton_key(coord), coord));
    }
    let edge = EDGE as f32;
    let first = records.len() as u32;
    for &(coord, slot) in slot_scratch.iter() {
        let min = [
            coord.0 as f32 * edge,
            coord.1 as f32 * edge,
            coord.2 as f32 * edge,
        ];
        record_coords.push(coord);
        records.push(SectionGpuRecord {
            aabb_min: [min[0], min[1], min[2], 0.0],
            aabb_max: [min[0] + edge, min[1] + edge, min[2] + edge, 0.0],
            index_count: slot.vertex_count / 4 * 6,
            first_index: slot.vertex_offset / 4 * 6,
            base_vertex: 0,
            first_instance: 0,
            _pad: [0; 4],
        });
    }
    Some(GpuIndirectRun {
        origin,
        first,
        count: records.len() as u32 - first,
    })
}

/// Differential `SectionGpuRecord` upload: bitwise-diff `records`
/// against `shadow` (the bytes already in `buffer`) and `write_buffer`
/// only the dirty indices, coalescing adjacent ones into one minimal
/// contiguous span per call. A grown `records` dirties its tail (an
/// empty shadow — fresh or just-reallocated buffer — collapses to a
/// single full-slice write); a shrunk one needs no tail write because
/// the shader reads only `count` records. Returns `(write_buffer calls,
/// bytes uploaded)` — `(0, 0)` on a steady frame — and resyncs `shadow`
/// to `records` either way.
fn write_indirect_record_diff(
    queue: &wgpu::Queue,
    buffer: &wgpu::Buffer,
    shadow: &mut Vec<SectionGpuRecord>,
    records: &[SectionGpuRecord],
) -> (u64, u64) {
    let stride = std::mem::size_of::<SectionGpuRecord>() as u64;
    let mut calls = 0u64;
    let mut bytes = 0u64;
    let mut span_start: Option<usize> = None;
    for (i, record) in records.iter().enumerate() {
        let dirty = shadow
            .get(i)
            .is_none_or(|s| bytemuck::bytes_of(s) != bytemuck::bytes_of(record));
        if dirty {
            if span_start.is_none() {
                span_start = Some(i);
            }
        } else if let Some(start) = span_start.take() {
            let data = bytemuck::cast_slice(&records[start..i]);
            queue.write_buffer(buffer, start as u64 * stride, data);
            calls += 1;
            bytes += data.len() as u64;
        }
    }
    if let Some(start) = span_start {
        let data = bytemuck::cast_slice(&records[start..]);
        queue.write_buffer(buffer, start as u64 * stride, data);
        calls += 1;
        bytes += data.len() as u64;
    }
    shadow.clear();
    shadow.extend_from_slice(records);
    (calls, bytes)
}

/// Inputs that decide whether a recorded per-cascade shadow `RenderBundle`
/// still applies: the caster residency/scene/subworld revisions, the
/// shadow draw-pool epoch (buffer replacement invalidates recorded
/// offsets), and a digest of the snapped ortho parameters the recorded
/// cull set depends on.
#[derive(Clone, Copy, PartialEq)]
struct CascadeBundleKey {
    layer: u32,
    world_rev: u64,
    scene_rev: u64,
    draw_pool: u64,
    casters: u64,
    ortho_hash: u64,
}

/// One recorded cascade pass plus the key it was captured under.
struct CascadeBundle {
    key: CascadeBundleKey,
    bundle: wgpu::RenderBundle,
}

/// FNV-1a digest of every field of a [`CascadeOrtho`] — the recorded
/// caster cull set changes exactly when this changes.
fn cascade_ortho_hash(ortho: &CascadeOrtho) -> u64 {
    let mut hash = FNV1A_OFFSET;
    for v in ortho.center {
        fnv1a_u32(&mut hash, v.to_bits());
    }
    fnv1a_u32(&mut hash, ortho.radius.to_bits());
    fnv1a_u32(&mut hash, ortho.depth_radius.to_bits());
    for axis in ortho.axes {
        for v in axis {
            fnv1a_u32(&mut hash, v.to_bits());
        }
    }
    hash
}

/// World-space AABB of the 8x4x8-section region rooted at `origin`
/// (region-local section coords × 16 blocks).
pub fn region_world_aabb(origin: [i32; 3]) -> ([f32; 3], [f32; 3]) {
    let min = [
        origin[0] as f32 * EDGE as f32,
        origin[1] as f32 * EDGE as f32,
        origin[2] as f32 * EDGE as f32,
    ];
    let max = [
        min[0] + (REGION_X * EDGE) as f32,
        min[1] + (REGION_Y * EDGE) as f32,
        min[2] + (REGION_Z * EDGE) as f32,
    ];
    (min, max)
}

/// Per-draw light mask stamped into `CompositeDrawUniforms::params2.xy`:
/// bit `i` set ⇔ packed light `i`'s bounding sphere (`position_radius`)
/// intersects `[min, max]` — the GPU-mirror twin of client-port's
/// `compute_region_light_mask`. A zero mask is the shader's check-all
/// fallback, never "cull everything".
pub fn draw_light_mask(min: [f32; 3], max: [f32; 3], lights: &VfxLightsGpu) -> u64 {
    let count = lights.light_count[0].min(64) as usize;
    let mut mask = 0u64;
    for (index, light) in lights.lights.iter().take(count).enumerate() {
        let [px, py, pz, radius] = light.position_radius;
        if !radius.is_finite() || radius < 0.0 {
            continue;
        }
        let mut distance_sq = 0.0f32;
        for (pos, lo, hi) in [
            (px, min[0], max[0]),
            (py, min[1], max[1]),
            (pz, min[2], max[2]),
        ] {
            let delta = pos - pos.clamp(lo.min(hi), lo.max(hi));
            distance_sq += delta * delta;
        }
        if distance_sq.is_finite() && distance_sq <= radius * radius {
            mask |= 1u64 << index;
        }
    }
    mask
}

/// One coord's contribution to `cull_graphs_stamp` — the `+1` length
/// term plus the mixed-coordinate hash. Shared by the full
/// `compute_graphs_stamp` fold and the per-dirty-coord deltas in
/// `update_live_terrain_tracked`, so both accountings agree bit-exactly.
fn graph_key_stamp(coord: SectionCoord) -> u64 {
    1u64.wrapping_add(
        (coord.0 as u64)
            .wrapping_mul(0x9e37_79b9)
            .wrapping_add((coord.1 as u64).wrapping_mul(0x85eb_ca6b))
            .wrapping_add((coord.2 as u64).wrapping_mul(0xc2b2_ae35)),
    )
}

/// Record one cascade's caster draws into `pass` (a live `RenderPass` or
/// a `RenderBundleEncoder` — identical streams). Sections and region
/// arenas outside the cascade's texel-snapped light-space AABB are
/// skipped. Returns `(culled, draws_emitted)` — the skipped-caster count
/// for `shadow_regions_culled` plus the `draw_indexed` calls issued for
/// `shadow_caster_draws`. Offsets index the shared shadow draw pool —
/// culled casters keep their slot so the pool layout stays stable.
#[allow(clippy::too_many_arguments)]
fn record_shadow_cascade<'a>(
    pass: &mut impl wgpu::util::RenderEncoder<'a>,
    shadow: &'a ShadowGpu,
    frame_bind_group: &'a wgpu::BindGroup,
    ortho: &CascadeOrtho,
    scene: Option<(&'a TerrainBuffers, u32)>,
    section_offsets: &[(SectionCoord, u32)],
    cutout_sections: &[SectionCoord],
    live_sections: &'a HashMap<SectionCoord, LiveTerrainSection>,
    region_offsets: &[([i32; 3], u32)],
    region_arenas: &'a BTreeMap<[i32; 3], RegionArena>,
    shared_index: &'a wgpu::Buffer,
    entry_offsets: &[u32],
    batch_offsets: &[u32],
    entity_ber: Option<&'a DynamicGeometryRing>,
    entity_offset: Option<u32>,
    subworld_gpu: &'a SubWorldGpuCache,
    layer: u32,
) -> (u64, u64) {
    let mut culled = 0u64;
    let mut emitted = 0u64;
    pass.set_bind_group(0, Some(&shadow.caster_bgs[layer as usize]), &[]);
    pass.set_pipeline(&shadow.terrain_depth);
    if let Some((scene, offset)) = scene {
        pass.set_bind_group(1, Some(frame_bind_group), &[]);
        pass.set_bind_group(2, Some(&shadow.draw_bg), &[offset]);
        pass.set_vertex_buffer(0, Some(scene.opaque_vertices.slice(..)));
        pass.set_index_buffer(scene.opaque_indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..scene.opaque_index_count, 0, 0..1);
        emitted += 1;
    }
    for (coord, offset) in section_offsets {
        let min = [
            coord.0 as f32 * EDGE as f32,
            coord.1 as f32 * EDGE as f32,
            coord.2 as f32 * EDGE as f32,
        ];
        let max = [
            min[0] + EDGE as f32,
            min[1] + EDGE as f32,
            min[2] + EDGE as f32,
        ];
        if !aabb_in_cascade(min, max, ortho) {
            culled += 1;
            continue;
        }
        let section = &live_sections[coord];
        pass.set_bind_group(1, Some(&section.bind_group), &[]);
        pass.set_bind_group(2, Some(&shadow.draw_bg), &[*offset]);
        pass.set_vertex_buffer(0, Some(section.terrain.opaque_vertices.slice(..)));
        pass.set_index_buffer(shared_index.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..section.terrain.opaque_index_count, 0, 0..1);
        emitted += 1;
    }
    // Alpha-tested casters (leaves, panes, bars, flowers) draw a second
    // time through `MEGU_SHADOW_CUTOUT_DEPTH_WGSL` — same packed vertex
    // stream, dedicated index list, atlas-tested fragment discard.
    if !cutout_sections.is_empty() {
        let cutout = shadow.cutout.as_ref().expect("cutout ensured");
        pass.set_pipeline(&cutout.pipeline);
        pass.set_bind_group(3, Some(&cutout.bind_group), &[]);
        for coord in cutout_sections {
            let min = [
                coord.0 as f32 * EDGE as f32,
                coord.1 as f32 * EDGE as f32,
                coord.2 as f32 * EDGE as f32,
            ];
            let max = [
                min[0] + EDGE as f32,
                min[1] + EDGE as f32,
                min[2] + EDGE as f32,
            ];
            if !aabb_in_cascade(min, max, ortho) {
                culled += 1;
                continue;
            }
            let section = &live_sections[coord];
            pass.set_bind_group(0, Some(&shadow.caster_bgs[layer as usize]), &[]);
            pass.set_bind_group(1, Some(&section.bind_group), &[]);
            pass.set_bind_group(2, Some(&shadow.draw_bg), &[0]);
            pass.set_vertex_buffer(0, Some(section.terrain.opaque_vertices.slice(..)));
            pass.set_index_buffer(
                section.terrain.cutout_indices.slice(..),
                wgpu::IndexFormat::Uint32,
            );
            pass.draw_indexed(0..section.terrain.cutout_index_count, 0, 0..1);
            emitted += 1;
        }
    }
    // Arena-resident sections cast through the region depth pipeline:
    // the light needs every bucket, so the arena's committed live ranges
    // draw positionally through the shared index buffer.
    if !region_offsets.is_empty() {
        pass.set_pipeline(&shadow.terrain_region_depth);
        pass.set_index_buffer(shared_index.slice(..), wgpu::IndexFormat::Uint32);
        for (origin, offset) in region_offsets {
            let (min, max) = region_world_aabb(*origin);
            if !aabb_in_cascade(min, max, ortho) {
                culled += 1;
                continue;
            }
            let arena = &region_arenas[origin];
            pass.set_bind_group(1, Some(&arena.bind_group), &[]);
            pass.set_bind_group(2, Some(&shadow.draw_bg), &[*offset]);
            pass.set_vertex_buffer(0, Some(arena.vertex_buffer.slice(..)));
            arena.for_each_live_range(|start, end| {
                pass.draw_indexed(start..end, 0, 0..1);
                emitted += 1;
            });
        }
    }
    pass.set_pipeline(&shadow.lit_depth);
    pass.set_bind_group(1, Some(frame_bind_group), &[]);
    for (entry, offset) in subworld_gpu
        .entries()
        .filter(|entry| {
            entry.index_count > 0 && entry.alpha >= 0.999 && !is_cloud_subworld_id(entry.id)
        })
        .zip(entry_offsets)
    {
        pass.set_bind_group(2, Some(&shadow.draw_bg), &[*offset]);
        pass.set_vertex_buffer(0, Some(entry.vertex_buffer().slice(..)));
        pass.set_index_buffer(entry.index_buffer().slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..entry.index_count, 0, 0..1);
        emitted += 1;
    }
    if let (Some(mesh), Some(offset)) = (entity_ber, entity_offset) {
        pass.set_bind_group(2, Some(&shadow.draw_bg), &[offset]);
        pass.set_vertex_buffer(0, Some(mesh.vertices.slice(..)));
        pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..mesh.index_count, 0, 0..1);
    }
    pass.set_pipeline(&shadow.instanced_depth);
    for (batch, offset) in subworld_gpu
        .batches()
        .filter(|batch| batch.index_count > 0 && batch.instance_count > 0)
        .zip(batch_offsets)
    {
        pass.set_bind_group(2, Some(&shadow.draw_bg), &[*offset]);
        pass.set_vertex_buffer(0, Some(batch.template_vertex_buffer().slice(..)));
        pass.set_vertex_buffer(1, Some(batch.instance_buffer().slice(..)));
        pass.set_index_buffer(
            batch.template_index_buffer().slice(..),
            wgpu::IndexFormat::Uint32,
        );
        pass.draw_indexed(0..batch.index_count, 0, 0..batch.instance_count);
        emitted += 1;
    }
    (culled, emitted)
}

/// Append one sub-world caster's `model` matrix to the shadow draw pool
/// and return its dynamic offset. Terrain casters never call this: they
/// share the single identity record `encode_shadow_map` seeds at slot 0
/// (`model == mvp == I`, `params == [1.0, 1.0, 0.0, 0.0]` — byte-identical
/// to what the old per-section `push_model` produced).
fn push_shadow_model(draws: &mut Vec<CompositeDrawUniforms>, model: Mat4) -> u32 {
    let index = draws.len() as u32;
    draws.push(CompositeDrawUniforms {
        model,
        mvp: model,
        params: [1.0, 1.0, 0.0, 0.0],
        ..Default::default()
    });
    index * DRAW_UNIFORM_STRIDE
}

impl ShadowGpu {
    fn new(
        ctx: &GpuDevice,
        composite: &CompositeGpu,
        frame_layout: &wgpu::BindGroupLayout,
        target_format: wgpu::TextureFormat,
        config: CascadeConfig,
    ) -> Self {
        let device = &ctx.device;
        // Shared with `CompositeGpu`: pack `gbuffers_*` sub-world
        // pipelines build against the same layout object, so their
        // group-3 bindings accept `receiver_bg` directly.
        let shadow_layout = &composite.shadow_receiver_layout;
        let caster_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow-caster-layout"),
            entries: &[uniform_entry(0)],
        });
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("shadow-depth-array"),
            size: wgpu::Extent3d {
                width: config.map_resolution,
                height: config.map_resolution,
                depth_or_array_layers: config.cascade_count,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let array_view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let layer_views = (0..config.cascade_count)
            .map(|layer| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_array_layer: layer,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let sampler = device.create_sampler(&shadow_compare_sampler());
        let make_uniform = |label| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                // `ShadowUniforms` plus the camera-relative `shadow_rel`
                // tail the terrain receivers and casters sample through.
                size: std::mem::size_of::<ShadowUniforms>() as u64 + SHADOW_REL_TAIL_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let receiver_uniform = make_uniform("shadow-receiver-uniform");
        let receiver_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow-receiver"),
            layout: shadow_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: receiver_uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&array_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let mut caster_uniforms = Vec::new();
        let mut caster_bgs = Vec::new();
        for _ in 0..config.cascade_count {
            let buffer = make_uniform("shadow-caster-uniform");
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("shadow-caster"),
                layout: &caster_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
            caster_uniforms.push(buffer);
            caster_bgs.push(bg);
        }
        let draw_capacity = 64;
        let draw_ubo = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shadow-draw-pool"),
            size: draw_capacity as u64 * u64::from(DRAW_UNIFORM_STRIDE),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let draw_bg = Self::draw_bind_group(device, &composite.draw_layout, &draw_ubo);
        let caster_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("shadow-depth-pipeline-layout"),
                bind_group_layouts: &[
                    Some(&caster_layout),
                    Some(frame_layout),
                    Some(&composite.draw_layout),
                ],
                immediate_size: 0,
            });
        let caster_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shadow-caster-module"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(compact_caster_wgsl(false))),
        });
        let caster_region_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shadow-caster-region-module"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(compact_caster_wgsl(true))),
        });
        let depth_pipeline =
            |label,
             module: &wgpu::ShaderModule,
             entry,
             buffers: &[Option<wgpu::VertexBufferLayout<'_>>]| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&caster_pipeline_layout),
                    vertex: wgpu::VertexState {
                        module,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        buffers,
                    },
                    primitive: wgpu::PrimitiveState {
                        // Back-face rasterization for casters: front
                        // faces cull in hardware so the depth map holds
                        // rear-surface depth — cheaper and less acne.
                        cull_mode: Some(wgpu::Face::Front),
                        ..Default::default()
                    },
                    depth_stencil: Some(wgpu::DepthStencilState {
                        bias: wgpu::DepthBiasState {
                            constant: 1,
                            slope_scale: 1.5,
                            clamp: 0.0,
                        },
                        ..depth_state(true)
                    }),
                    multisample: Default::default(),
                    fragment: None,
                    multiview_mask: None,
                    cache: None,
                })
            };
        let terrain_depth = depth_pipeline(
            "shadow-packed-terrain",
            &caster_module,
            "vs_terrain",
            &[Some(TERRAIN_VERTEX_LAYOUT)],
        );
        let terrain_region_depth = depth_pipeline(
            "shadow-region-terrain",
            &caster_region_module,
            "vs_terrain",
            &[Some(TERRAIN_VERTEX_LAYOUT)],
        );
        let lit_depth = depth_pipeline(
            "shadow-lit",
            &caster_module,
            "vs_lit",
            &[Some(LIT_VERTEX_LAYOUT)],
        );
        let instanced_depth = depth_pipeline(
            "shadow-instanced",
            &caster_module,
            "vs_inst",
            &[Some(LIT_VERTEX_LAYOUT), Some(PART_INSTANCE_LAYOUT)],
        );

        let terrain_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shadowed-composite-terrain"),
            bind_group_layouts: &[
                Some(frame_layout),
                Some(&composite.draw_layout),
                Some(&composite.env_layout),
                Some(shadow_layout),
            ],
            immediate_size: 0,
        });
        // Same four bind-group set `CompositeGpu::pack_lit_layout`
        // declares — reuse the shared object so pack sub-world
        // pipelines and the built-in shadow receivers are layout-equal.
        let lit_layout = &composite.pack_lit_layout;
        let terrain_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shadowed-terrain"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(composed_shadow_wgsl(
                &compact_terrain_wgsl(&terrain_wgsl(ctx.report.shader_f16), None),
                true,
            ))),
        });
        let terrain_region_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shadowed-terrain-region"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(composed_shadow_wgsl(
                &region_opaque_wgsl(&compact_terrain_wgsl(
                    &terrain_wgsl(ctx.report.shader_f16),
                    Some("terrain_vs"),
                )),
                true,
            ))),
        });
        let lit_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shadowed-lit"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(composed_shadow_wgsl(
                lit_wgsl(ctx.report.shader_f16).as_ref(),
                false,
            ))),
        });
        let color_pipeline = |label, layout, module, vs, fs, buffers, blend, write, cull| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers,
                },
                primitive: wgpu::PrimitiveState {
                    cull_mode: cull,
                    ..Default::default()
                },
                depth_stencil: Some(depth_state(write)),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let terrain_color = color_pipeline(
            "shadowed-terrain-color",
            &terrain_layout,
            &terrain_module,
            "terrain_vs",
            "terrain_fs",
            &[Some(TERRAIN_VERTEX_LAYOUT)],
            None,
            true,
            Some(wgpu::Face::Back),
        );
        let terrain_region_color = color_pipeline(
            "shadowed-terrain-region-color",
            &terrain_layout,
            &terrain_region_module,
            "terrain_vs",
            "terrain_fs",
            &[Some(TERRAIN_VERTEX_LAYOUT)],
            None,
            true,
            Some(wgpu::Face::Back),
        );
        let lit_color = color_pipeline(
            "shadowed-lit-color",
            lit_layout,
            &lit_module,
            "lit_vs",
            "lit_fs",
            &[Some(LIT_VERTEX_LAYOUT)],
            None,
            true,
            None,
        );
        let lit_alpha_color = color_pipeline(
            "shadowed-lit-alpha",
            lit_layout,
            &lit_module,
            "lit_vs",
            "lit_fs",
            &[Some(LIT_VERTEX_LAYOUT)],
            Some(ALPHA_BLEND),
            false,
            None,
        );
        let instanced_color = color_pipeline(
            "shadowed-instanced-color",
            lit_layout,
            &lit_module,
            "inst_vs",
            "lit_fs",
            &[Some(LIT_VERTEX_LAYOUT), Some(PART_INSTANCE_LAYOUT)],
            None,
            true,
            None,
        );
        let billboard_color = composite.billboard.as_ref().map(|_| {
            color_pipeline(
                "shadowed-billboard",
                lit_layout,
                &lit_module,
                "billboard_vs",
                "lit_fs",
                &[Some(PARTICLE_QUAD_LAYOUT), Some(PARTICLE_INSTANCE_LAYOUT)],
                Some(ALPHA_BLEND),
                false,
                None,
            )
        });
        Self {
            config,
            caster_layout,
            array_view,
            compare_sampler: sampler,
            _texture: texture,
            layer_views,
            receiver_uniform,
            receiver_bg,
            caster_uniforms,
            caster_bgs,
            draw_ubo,
            draw_bg,
            draw_capacity,
            terrain_depth,
            terrain_region_depth,
            lit_depth,
            instanced_depth,
            terrain_color,
            terrain_region_color,
            lit_color,
            lit_alpha_color,
            instanced_color,
            billboard_color,
            draw_pool_epoch: 0,
            cascade_bundles: [None, None, None],
            caster_scratch: CasterScratch::default(),
            cutout: None,
            stained: None,
        }
    }

    /// `MEGU_SHADOW_CUTOUT_DEPTH_WGSL` caster state, built on first use —
    /// sections with no `Layer::Cutout` quads never pay for it. Rebuilt
    /// automatically when the block atlas (its bind-group resources) is
    /// replaced.
    fn ensure_cutout(
        &mut self,
        device: &wgpu::Device,
        frame_layout: &wgpu::BindGroupLayout,
        draw_layout: &wgpu::BindGroupLayout,
        atlas: &AtlasGpu,
        atlas_epoch: u64,
    ) -> &CutoutGpu {
        if self
            .cutout
            .as_ref()
            .is_some_and(|c| c.atlas_epoch != atlas_epoch)
        {
            self.cutout = None;
        }
        if self.cutout.is_none() {
            // `@group(3)`: `{atlas_tex, atlas_sampler, atlas_rects,
            // atlas_states}` — the fragment alpha-tests the sprite each
            // `state_id` maps to through the states table.
            let atlas_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("cutout-atlas-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("cutout-atlas"),
                layout: &atlas_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&atlas.view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&atlas.sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: atlas.rects.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: atlas.state_sprites.as_entire_binding(),
                    },
                ],
            });
            // Groups: 0 = caster shadow uniform, 1 = the section's
            // `frame_layout` bind group (`ShadowSection.origin`), 2 =
            // unused draw pool slot, 3 = atlas resources.
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("cutout-caster-layout"),
                bind_group_layouts: &[
                    Some(&self.caster_layout),
                    Some(frame_layout),
                    Some(draw_layout),
                    Some(&atlas_layout),
                ],
                immediate_size: 0,
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("shadow-cutout-depth"),
                source: wgpu::ShaderSource::Wgsl(Cow::Owned(cutout_camrel_wgsl(
                    &compact_terrain_wgsl(MEGU_SHADOW_CUTOUT_DEPTH_WGSL, None),
                ))),
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("shadow-cutout-depth"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_cutout"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[Some(TERRAIN_VERTEX_LAYOUT)],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: Some(wgpu::Face::Front),
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState {
                        constant: 1,
                        slope_scale: 1.5,
                        clamp: 0.0,
                    },
                }),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_cutout"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[],
                }),
                multiview_mask: None,
                cache: None,
            });
            self.cutout = Some(CutoutGpu {
                pipeline,
                bind_group,
                atlas_epoch,
            });
        }
        self.cutout.as_ref().expect("cutout ensured")
    }

    /// Lazy `MEGU_STAINED_GLASS_SHADOW_COLOR_WGSL` caster state — the
    /// RGBA shadow-color pass exists only while live stained casters
    /// exist, keeping the zero-glass case at zero cost.
    fn ensure_stained(&mut self, device: &wgpu::Device) -> &mut StainedGpu {
        if self.stained.is_none() {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("stained-caster-layout"),
                bind_group_layouts: &[Some(&self.caster_layout)],
                immediate_size: 0,
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("stained-shadow-color"),
                source: wgpu::ShaderSource::Wgsl(MEGU_STAINED_GLASS_SHADOW_COLOR_WGSL.into()),
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("stained-shadow-color"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_stained"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[Some(STAINED_CASTER_LAYOUT)],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState {
                        constant: 2,
                        slope_scale: 1.5,
                        clamp: 0.0,
                    },
                }),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_stained"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        // Multiplicative transmission: dst *= src.
                        blend: Some(wgpu::BlendState {
                            color: wgpu::BlendComponent {
                                src_factor: wgpu::BlendFactor::Zero,
                                dst_factor: wgpu::BlendFactor::Src,
                                operation: wgpu::BlendOperation::Add,
                            },
                            alpha: wgpu::BlendComponent {
                                src_factor: wgpu::BlendFactor::One,
                                dst_factor: wgpu::BlendFactor::Zero,
                                operation: wgpu::BlendOperation::Add,
                            },
                        }),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            });
            let color_view = (0..self.config.cascade_count)
                .map(|_| {
                    let tex = device.create_texture(&wgpu::TextureDescriptor {
                        label: Some("stained-shadow-color"),
                        size: wgpu::Extent3d {
                            width: self.config.map_resolution,
                            height: self.config.map_resolution,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                            | wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    });
                    tex.create_view(&wgpu::TextureViewDescriptor::default())
                })
                .collect();
            let vertices = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("stained-casters"),
                size: (16 * std::mem::size_of::<StainedCasterVertex>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.stained = Some(StainedGpu {
                pipeline,
                color_view,
                vertices,
                vertex_count: 0,
            });
        }
        self.stained.as_mut().expect("stained ensured")
    }

    /// Replace the staged stained-glass caster buffer (non-indexed
    /// world-space triangles — the caller triangulates quads).
    fn write_stained_casters(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        casters: &[StainedCasterVertex],
    ) {
        let stained = self.ensure_stained(device);
        if casters.is_empty() {
            stained.vertex_count = 0;
            return;
        }
        if (stained.vertex_count as usize) < casters.len() {
            stained.vertices = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("stained-casters"),
                size: ((casters.len().next_power_of_two().max(16))
                    * std::mem::size_of::<StainedCasterVertex>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        queue.write_buffer(&stained.vertices, 0, bytemuck::cast_slice(casters));
        stained.vertex_count = casters.len() as u32;
    }

    fn draw_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        buffer: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow-draw-bind-group"),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(u64::from(DRAW_UNIFORM_STRIDE)),
                }),
            }],
        })
    }

    fn ensure_draw_capacity(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        needed: usize,
    ) {
        if needed <= self.draw_capacity {
            return;
        }
        self.draw_capacity = needed.next_power_of_two();
        self.draw_ubo = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shadow-draw-pool"),
            size: self.draw_capacity as u64 * u64::from(DRAW_UNIFORM_STRIDE),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.draw_bg = Self::draw_bind_group(device, layout, &self.draw_ubo);
        self.draw_pool_epoch += 1;
        // The recorded dynamic offsets address the old pool — every
        // cached cascade bundle must re-record against `draw_bg`.
        self.cascade_bundles = [None, None, None];
    }
}

/// Fullscreen sky pass: `MEGU_SKY_ATMOSPHERE_WGSL` draws one depth-1.0
/// triangle after all opaque geometry. `DepthCompare::Equal` (depth ==
/// 1.0 only, no depth write) means terrain-occluded pixels skip the
/// fragment stage entirely while untouched sky pixels get the full
/// atmospheric dome — the final image is unchanged versus a clear color.
/// Kept as a constant so the pipeline descriptor and the diagnostics
/// accessor can never drift apart.
pub const SKY_DEPTH_COMPARE: wgpu::CompareFunction = wgpu::CompareFunction::Equal;

struct SkyGpu {
    pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    /// Vanilla sky colour + dimension branch (binding 1).
    frame: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

impl SkyGpu {
    fn new(ctx: &GpuDevice, format: wgpu::TextureFormat) -> Self {
        let module = ctx
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("sky-atmosphere"),
                source: wgpu::ShaderSource::Wgsl(sky_wgsl(ctx.report.shader_f16)),
            });
        let layout = ctx
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("sky-shadow-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: wgpu::BufferSize::new(
                                std::mem::size_of::<ShadowUniforms>() as u64,
                            ),
                        },
                        count: None,
                    },
                    // The vanilla sky colour + dimension branch the dome
                    // shades from. Dedicated to this pass so the shared
                    // shadow uniform keeps its layout.
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: wgpu::BufferSize::new(
                                std::mem::size_of::<SkyFrameUniforms>() as u64,
                            ),
                        },
                        count: None,
                    },
                ],
            });
        let pipeline_layout = ctx
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("sky-pipeline-layout"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
        let pipeline = ctx
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("sky-atmosphere-pipeline"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..wgpu::PrimitiveState::default()
                },
                // Sky pixels sit at depth 1.0 and only fill fragments the
                // opaque world left untouched — occluded pixels never
                // reach the fragment stage.
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(SKY_DEPTH_COMPARE),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });
        let uniform = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sky-shadow-uniform"),
            size: std::mem::size_of::<ShadowUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let frame = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sky-frame-uniform"),
            size: std::mem::size_of::<SkyFrameUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sky-shadow-bind-group"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: frame.as_entire_binding(),
                },
            ],
        });
        Self {
            pipeline,
            uniform,
            frame,
            bind_group,
        }
    }
}

struct OffscreenTarget {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

/// The reduced-resolution world target + its UI-blit-style bind group used
/// to upscale back to native resolution when `render_scale < 100%`.
struct ScaledTarget {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    /// `MEGU_SPATIAL_SHARPEN_WGSL` group-0 for this target (built once
    /// the sharpen pipeline exists).
    sharpen_bg: Option<wgpu::BindGroup>,
    size: (u32, u32),
}

/// One composed world-pass invocation: the color view to draw into, its
/// pixel size and matching `view_proj`, the atmosphere clear color, and the
/// chunk-fade ages consulted per live section.
#[derive(Default)]
struct ComposedDrawScratch {
    draws: Vec<CompositeDrawUniforms>,
    /// Distance bits and origin, with origin as the tie-breaker.
    region_order: Vec<(u32, [i32; 3])>,
    arena_emitted: HashSet<SectionCoord>,
}

struct ComposedWorldTarget<'a> {
    view: &'a wgpu::TextureView,
    size: (u32, u32),
    view_proj: Mat4,
    camera: Camera,
    clear_rgb: [f32; 3],
    chunk_fades: &'a ChunkFadeTracker,
    /// Camera position — seeds the [`GraphCuller`] search's camera section.
    camera_position: [f32; 3],
    /// Vertical focal length in pixels over `size` — the sub-pixel
    /// fast reject's `projected_sphere_diameter_px` argument.
    focal_y_px: f32,
    /// Authoritative server clock — the water pass derives its
    /// `ShadowUniforms` fallback (sun/moon direction, day phase) from it.
    world_time_ticks: u64,
}

/// Everything [`GpuRenderer::render_offscreen_composed_frame`] needs beyond
/// the camera: the authoritative sub-world bank (synced + drawn),
/// atmosphere state for clear/fog/env uniforms, VFX1 dynamic lights, the
/// chunk-fade tracker, the native-resolution UI framebuffer, and the
/// counters the shadow cache consults.
pub struct ComposedFrame<'a> {
    /// Authoritative sub-world scene (GPU mirror refreshes during render).
    pub subworlds: &'a mut SubWorldRenderBank,
    /// VFX1 dynamic colored lights for this frame.
    pub lights: &'a [DynamicColoredLight],
    /// Blended atmosphere for the frame (clear color, fog, env uniforms).
    pub atmosphere: &'a BiomeAtmosphereBlender,
    /// Per-chunk-column fade ages.
    pub chunk_fades: &'a ChunkFadeTracker,
    /// `client-ui` RGBA framebuffer at native `width`×`height`, or `None`.
    pub ui_rgba: Option<&'a [u8]>,
    /// World edit counter for the dirty-only shadow cache.
    pub world_revision: u64,
    /// World time in ticks (sun direction, shadow cache input).
    pub world_time_ticks: u64,
}

impl GpuRenderer {
    /// Read an RGBA8 render target into tightly packed CPU pixels. Used by
    /// the F2 screenshot path after the current frame has been rendered.
    pub fn read_texture_rgba(
        &self,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>, String> {
        self.read_texture_level_rgba(texture, 0, width, height)
    }

    /// Read one mip level of the uploaded block atlas into tightly packed
    /// RGBA8. Atlas inspection and the mip-content tests use it; rendering
    /// samples the texture directly and never reads it back.
    pub fn read_block_atlas_mip_rgba(&self, level: u32) -> Result<Vec<u8>, String> {
        let texture = &self.composite.atlas.texture;
        if level >= texture.mip_level_count() {
            return Err(format!(
                "mip level {level} is past the {} uploaded atlas levels",
                texture.mip_level_count()
            ));
        }
        self.read_texture_level_rgba(
            texture,
            level,
            (texture.width() >> level).max(1),
            (texture.height() >> level).max(1),
        )
    }

    /// [`Self::read_texture_rgba`] at an explicit mip level.
    fn read_texture_level_rgba(
        &self,
        texture: &wgpu::Texture,
        level: u32,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>, String> {
        if width == 0 || height == 0 {
            return Err("screenshot dimensions must be nonzero".into());
        }
        let row = width.checked_mul(4).ok_or("screenshot row overflow")?;
        let padded =
            row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let size = u64::from(padded)
            .checked_mul(u64::from(height))
            .ok_or("screenshot buffer overflow")?;
        let buffer = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("texture-readback"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("texture-readback"),
            });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: level,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.ctx.queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
        self.ctx
            .device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_secs(10)),
            })
            .map_err(|error| error.to_string())?;
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
        let data = slice
            .get_mapped_range()
            .map_err(|error| error.to_string())?;
        let mut rgba = Vec::with_capacity(row as usize * height as usize);
        for y in 0..height as usize {
            let start = y * padded as usize;
            rgba.extend_from_slice(&data[start..start + row as usize]);
        }
        drop(data);
        buffer.unmap();
        Ok(rgba)
    }

    /// Device accessor for embedders.
    pub fn gpu(&self) -> &GpuDevice {
        &self.ctx
    }

    /// Sprite index for lit geometry's `atlas_index` and the
    /// state→sprite table. Resolves like `PackedAtlas::tile_rect`: exact
    /// name first, then the path part of a `namespace:path` id, then a
    /// `minecraft:`-prefixed guess.
    pub fn atlas_sprite_index(&self, name: &str) -> Option<u32> {
        sprite_index_of(&self.composite.atlas.sprite_indices, name)
    }

    /// Normalized `[u0, v0, u_scale, v_scale]` rect of one block-atlas sprite —
    /// the same window `atlas_rects` hands the shaders, so a caller that has to
    /// bake sprite UVs into a vertex stream (vanilla's entity flame billboards
    /// sample the cutout block sheet by explicit UV) can do it against the
    /// atlas that is actually uploaded.
    pub fn block_atlas_sprite_rect(&self, name: &str) -> Option<[f32; 4]> {
        let index = self.atlas_sprite_index(name)?;
        self.composite
            .atlas
            .tiles
            .get(index as usize)
            .map(|tile| [tile.u0, tile.v0, tile.u_scale, tile.v_scale])
    }

    /// Animated frame count of one block-atlas sprite (`1` for a static sheet,
    /// `None` when the atlas has no such sprite).
    pub fn block_atlas_sprite_frames(&self, name: &str) -> Option<usize> {
        let index = self.atlas_sprite_index(name)?;
        self.composite
            .atlas
            .animated
            .iter()
            .find(|entry| entry.index == index)
            .map_or(Some(1), |entry| Some(entry.animation.frames().len()))
    }

    /// Replace the GPU atlas and its sprite rectangle table atomically.
    /// The caller supplies consecutive mip levels built from `PackedAtlas`.
    pub fn upload_block_atlas(
        &mut self,
        atlas: &PackedAtlas,
        mips: &[AtlasMip],
    ) -> Result<(), String> {
        let limit = self.ctx.device.limits().max_texture_dimension_2d;
        if atlas.width == 0 || atlas.height == 0 || atlas.width > limit || atlas.height > limit {
            return Err(format!("atlas dimensions must be within 1..={limit}"));
        }
        let checked_len = |w: u32, h: u32| {
            usize::try_from(u64::from(w) * u64::from(h) * 4)
                .map_err(|_| "atlas byte length exceeds usize".to_string())
        };
        if atlas.rgba.len() != checked_len(atlas.width, atlas.height)? {
            return Err("atlas base RGBA byte length mismatch".into());
        }
        let mut expected_w = atlas.width;
        let mut expected_h = atlas.height;
        for (i, mip) in mips.iter().enumerate() {
            expected_w = (expected_w / 2).max(1);
            expected_h = (expected_h / 2).max(1);
            if mip.level != (i + 1) as u32
                || mip.width != expected_w
                || mip.height != expected_h
                || mip.rgba.len() != checked_len(expected_w, expected_h)?
            {
                return Err(format!("invalid atlas mip level {}", i + 1));
            }
            if expected_w == 1 && expected_h == 1 && i + 1 < mips.len() {
                return Err("atlas mip chain exceeds 1x1".into());
            }
        }
        let mut rects = Vec::<[f32; 4]>::new();
        let mut tiles = Vec::new();
        let mut sprite_indices = HashMap::new();
        for name in atlas.placements.keys() {
            let tile = atlas
                .tile_rect(name)
                .ok_or_else(|| format!("missing tile: {name}"))?;
            sprite_indices.insert(name.clone(), tiles.len() as u32);
            tiles.push(tile);
            // `SpriteFrame` slot: whole-strip rect plus a zeroed `anim`
            // aux — `set_atlas_animations` later narrows animated sprites
            // to their current frame window.
            rects.push([tile.u0, tile.v0, tile.u_scale, tile.v_scale]);
            rects.push([0.0; 4]);
        }
        if rects.is_empty() {
            return Err("atlas must contain at least one sprite".into());
        }
        if (rects.len() as u64) * 16 > self.ctx.device.limits().max_storage_buffer_binding_size {
            return Err("atlas rectangle table exceeds GPU storage buffer limit".into());
        }
        let device = &self.ctx.device;
        let texture = create_srgb_color_texture(
            device,
            "block-atlas",
            atlas.width,
            atlas.height,
            1 + mips.len() as u32,
        );
        for (level, (width, height, rgba)) in
            std::iter::once((atlas.width, atlas.height, atlas.rgba.as_slice()))
                .chain(mips.iter().map(|m| (m.width, m.height, m.rgba.as_slice())))
                .enumerate()
        {
            write_rgba8_subresource(
                &self.ctx.queue,
                wgpu::TexelCopyTextureInfo {
                    mip_level: level as u32,
                    ..texture.as_image_copy()
                },
                wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                rgba,
            );
        }
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = device.create_sampler(&block_atlas_sampler());
        let rects_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("block-atlas-rects"),
            size: (rects.len() * 16) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.ctx
            .queue
            .write_buffer(&rects_buffer, 0, bytemuck::cast_slice(&rects));
        // A replacement atlas may assign different indices to the same states.
        // Reset mappings until the caller installs a matching state table.
        let state_sprites = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("block-state-atlas-lookup"),
            size: 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.ctx
            .queue
            .write_buffer(&state_sprites, 0, bytemuck::bytes_of(&u32::MAX));
        let gpu_atlas = AtlasGpu {
            texture,
            view,
            sampler,
            rects: rects_buffer,
            state_sprites,
            state_sprite_indices: Vec::new(),
            sprite_indices,
            tiles,
            animated: Vec::new(),
            anim_tick: None,
            uv_shrink: 4.0 / atlas.width.max(atlas.height) as f32,
        };
        let bind_group = gpu_atlas.bind_group(device, &self.composite);
        self.composite.atlas = gpu_atlas;
        self.composite.env_bg = bind_group;
        // Terrain-sheet particles read this atlas, so the block-debris bind
        // group follows every atlas upload.
        self.particle_terrain_env_bg = visual_env_bind_group(
            &self.ctx.device,
            &self.composite,
            &self.composite.atlas.texture,
        );
        self.atlas_epoch += 1;
        Ok(())
    }

    /// Bind one sprite to all six faces for callers without face materials.
    pub fn set_block_state_sprites(&mut self, assignments: &[(u32, &str)]) -> Result<(), String> {
        let faces: Vec<_> = assignments
            .iter()
            .map(|&(id, sprite)| (id, [Some(sprite); 6], 0))
            .collect();
        self.set_block_state_face_sprites(&faces)
    }

    /// Replace the packed terrain material table in Direction order.
    /// Missing sprites retain the palette fallback. `flags` carries the
    /// per-block state vanilla derives from the block class rather than the
    /// texture ([`FACE_TINT_GRASS_TOP`], [`FACE_CUTOUT_MIPPED`]).
    pub(crate) fn set_block_state_face_sprites(
        &mut self,
        assignments: &[(u32, [Option<&str>; 6], u8)],
    ) -> Result<(), String> {
        let sprite_indices = &self.composite.atlas.sprite_indices;
        let max_id = assignments.iter().map(|(id, _, _)| *id).max().unwrap_or(0);
        let words = (u64::from(max_id) + 1) * Direction::ALL.len() as u64;
        let bytes = words * size_of::<u32>() as u64;
        if bytes > self.ctx.device.limits().max_storage_buffer_binding_size {
            return Err("block state texture table exceeds GPU storage buffer limit".into());
        }
        let mut states = vec![NO_FACE_SPRITE; words as usize];
        for &(id, sprites, flags) in assignments {
            for (direction, sprite) in Direction::ALL.into_iter().zip(sprites) {
                let index = id as usize * Direction::ALL.len() + direction as usize;
                let sprite = match sprite {
                    Some(name) => sprite_index_of(sprite_indices, name)
                        .ok_or_else(|| format!("unknown atlas sprite: {name}"))?,
                    None => NO_FACE_SPRITE,
                };
                states[index] =
                    sprite | face_tint_mask(flags, direction) | face_cutout_mipped_mask(flags);
            }
        }
        let state_sprites = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("block-state-atlas-lookup"),
            size: bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.ctx
            .queue
            .write_buffer(&state_sprites, 0, bytemuck::cast_slice(&states));
        self.composite.atlas.state_sprite_indices = states;
        self.composite.atlas.state_sprites = state_sprites;
        self.composite.env_bg = self
            .composite
            .atlas
            .bind_group(&self.ctx.device, &self.composite);
        self.atlas_epoch += 1;
        Ok(())
    }

    /// Register playback tables for the uploaded atlas and upload each
    /// animated sprite's frame at `tick`. Sprites with no table keep the
    /// static whole-sprite rect written at upload.
    ///
    /// `atlas`/`mips` are the same images `upload_block_atlas` installed:
    /// each animated sprite's own pixels are copied out of them once
    /// (vanilla `SpriteContents.byMipLevel`), which is what lets every later
    /// tick re-upload a frame without the whole atlas staying
    /// RAM-resident. Call again after `upload_block_atlas` — a new atlas
    /// resets the table. Returns the number of sprites that animate.
    pub fn set_atlas_animations(
        &mut self,
        animations: &BTreeMap<String, SpriteAnimation>,
        atlas: &PackedAtlas,
        mips: &[AtlasMip],
        tick: u64,
    ) -> usize {
        let mut animated = Vec::new();
        for (name, animation) in animations {
            let Some(index) = sprite_index_of(&self.composite.atlas.sprite_indices, name) else {
                continue;
            };
            // The table was resolved against the layer's decoded image. If a
            // higher-priority layer packed a different PNG under the same
            // name the cell geometry no longer addresses this sprite, so
            // leave it static instead of sampling a wrong window.
            let Some(source) = extract_sprite_levels(atlas, mips, name) else {
                continue;
            };
            if source.width != animation.sprite_width() || source.height != animation.sprite_height()
            {
                continue;
            }
            let tile = self.composite.atlas.tiles[index as usize];
            // One frame cell, not the whole sheet: the pixels below it are
            // about to be replaced by the active frame.
            let window = animation.uploaded_window(&tile);
            self.ctx.queue.write_buffer(
                &self.composite.atlas.rects,
                u64::from(index) * ATLAS_SPRITE_FRAME_BYTES,
                bytemuck::cast_slice(&[window, [0.0; 4]]),
            );
            animated.push(AnimatedSprite {
                index,
                animation: animation.clone(),
                source,
                uploaded: None,
            });
        }
        animated.sort_by_key(|entry| entry.index);
        self.composite.atlas.animated = animated;
        self.composite.atlas.anim_tick = Some(tick);
        self.upload_animated_frames(tick);
        self.composite.atlas.animated.len()
    }

    /// Advance every registered animation to `tick`: for each sprite whose
    /// [`SpriteAnimation::upload_key_at`] key changed, re-upload the active
    /// frame's pixels into the atlas at every mip level, exactly like
    /// vanilla `SpriteContents.upload`. Costs one compare per sprite while
    /// `tick` repeats the value already uploaded, so calling at render rate
    /// is free when the animation clock has not advanced.
    pub fn tick_atlas_animations(&mut self, tick: u64) {
        // `LightTexture.tick`: one flicker step per client tick. It rides
        // this hook because it is the renderer's only 20 Hz clock advance,
        // and it must run whether or not the atlas has animated sprites.
        if self.block_flicker_tick != Some(tick) {
            self.block_flicker_tick = Some(tick);
            self.block_flicker = crate::lightmap::block_flicker_step(self.block_flicker, tick);
        }
        if self.composite.atlas.anim_tick == Some(tick) {
            return;
        }
        self.composite.atlas.anim_tick = Some(tick);
        self.upload_animated_frames(tick);
    }

    /// Writes each animated sprite's `tick` frame into the atlas texture,
    /// skipping sprites whose upload key has not moved.
    ///
    /// Each mip level gets its own sub-rect copy (`(x >> L, y >> L, w >> L,
    /// h >> L)`), so distant animated faces average the *current* frame
    /// instead of a stale sheet. `interpolate: true` tables blend the current
    /// and next cells here, in pixels — vanilla
    /// `InterpolationData.uploadInterpolatedFrame` — which is why the
    /// `atlas_rects` aux can stay zeroed for animated sprites.
    fn upload_animated_frames(&mut self, tick: u64) {
        let atlas = &mut self.composite.atlas;
        if atlas.animated.is_empty() {
            return;
        }
        let mip_levels = atlas.texture.mip_level_count().saturating_sub(1);
        let mut blended = Vec::new();
        for entry in &mut atlas.animated {
            let key = entry.animation.upload_key_at(tick);
            if entry.uploaded == Some(key) {
                continue;
            }
            let origin = (entry.source.x, entry.source.y);
            let current = entry.animation.frame_upload_rects(origin, key.0, mip_levels);
            // A quantised zero weight is vanilla's "no interpolation this
            // tick" case (frame boundary), so the second fetch is skipped.
            let next = (key.2 > 0)
                .then(|| entry.animation.frame_upload_rects(origin, key.1, mip_levels));
            for (level_index, rect) in current.iter().enumerate() {
                let Some(pixels) = entry.source.frame_pixels(rect) else {
                    continue;
                };
                let data = match next
                    .as_ref()
                    .and_then(|rects| rects.get(level_index))
                    .and_then(|rect| entry.source.frame_pixels(rect))
                {
                    Some(next_pixels) => {
                        blend_frame_pixels(&pixels, &next_pixels, key.2 as f32 / 256.0, &mut blended);
                        blended.as_slice()
                    }
                    None => pixels.as_slice(),
                };
                write_rgba8_subresource(
                    &self.ctx.queue,
                    wgpu::TexelCopyTextureInfo {
                        texture: &atlas.texture,
                        mip_level: rect.level,
                        origin: wgpu::Origin3d {
                            x: rect.dst_x,
                            y: rect.dst_y,
                            z: 0,
                        },
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::Extent3d {
                        width: rect.width,
                        height: rect.height,
                        depth_or_array_layers: 1,
                    },
                    data,
                );
            }
            entry.uploaded = Some(key);
        }
    }

    /// Build all pipelines against `target_format` on `ctx`.
    pub fn new(ctx: GpuDevice, target_format: wgpu::TextureFormat) -> Self {
        let frame_ubo = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame-uniforms"),
            size: std::mem::size_of::<FrameUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let section_ubo = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("section-uniforms"),
            size: std::mem::size_of::<SectionUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let frame_layout = ctx
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("terrain-frame-layout"),
                entries: &[uniform_entry(0), uniform_entry(1)],
            });
        let frame_bind_group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("terrain-frame-bind-group"),
            layout: &frame_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: frame_ubo.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: section_ubo.as_entire_binding(),
                },
            ],
        });
        let pipeline_layout = ctx
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("terrain-pipeline-layout"),
                bind_group_layouts: &[Some(&frame_layout)],
                immediate_size: 0,
            });

        let terrain_pipeline =
            Self::build_terrain_pipeline(&ctx.device, &pipeline_layout, target_format, false);
        let translucent_pipeline =
            Self::build_terrain_pipeline(&ctx.device, &pipeline_layout, target_format, true);
        let terrain_region_pipeline =
            Self::build_terrain_region_pipeline(&ctx.device, &pipeline_layout, target_format);
        let empty_vertex_buffer = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("empty-vertex"),
            size: 16,
            usage: wgpu::BufferUsages::VERTEX,
            mapped_at_creation: false,
        });
        let empty_index_buffer = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("empty-index"),
            size: 16,
            usage: wgpu::BufferUsages::INDEX,
            mapped_at_creation: false,
        });

        let ui_layout = ctx
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("ui-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
        let ui_pipeline_layout =
            ctx.device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("ui-pipeline-layout"),
                    bind_group_layouts: &[Some(&ui_layout)],
                    immediate_size: 0,
                });
        let ui_module = ctx
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("ui-blit"),
                source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(crate::UI_BLIT_WGSL)),
            });
        let ui_pipeline = ctx
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("ui-blit-pipeline"),
                layout: Some(&ui_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &ui_module,
                    entry_point: Some("ui_blit_vs"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..wgpu::PrimitiveState::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &ui_module,
                    entry_point: Some("ui_blit_fs"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_format,
                        blend: Some(ALPHA_BLEND),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            });
        let ui_sampler = ctx
            .device
            .create_sampler(&pixel_art_sampler(wgpu::AddressMode::ClampToEdge));
        // GPU UI quad path: `UI_QUAD_WGSL` + the static built-in font atlas
        // uploaded once — `update_ui_mesh` only rewrites the small dynamic
        // vertex/index buffers and the screen-size uniform.
        let ui_quad_layout =
            ctx.device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("ui-quad-layout"),
                    entries: &[
                        uniform_entry(0),
                        wgpu::BindGroupLayoutEntry {
                            binding: 1,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Texture {
                                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                                view_dimension: wgpu::TextureViewDimension::D2,
                                multisampled: false,
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 2,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 3,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Texture {
                                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                                view_dimension: wgpu::TextureViewDimension::D2,
                                multisampled: false,
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 4,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 5,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Texture {
                                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                                view_dimension: wgpu::TextureViewDimension::D2,
                                multisampled: false,
                            },
                            count: None,
                        },
                    ],
                });
        let ui_quad_pipeline_layout =
            ctx.device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("ui-quad-pipeline-layout"),
                    bind_group_layouts: &[Some(&ui_quad_layout)],
                    immediate_size: 0,
                });
        let ui_quad_module = ctx
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("ui-quad"),
                source: wgpu::ShaderSource::Wgsl(Cow::Owned(ui_quad_wgsl(target_format))),
            });
        let ui_quad_pipeline = ctx
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("ui-quad-pipeline"),
                layout: Some(&ui_quad_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &ui_quad_module,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[Some(UI_QUAD_VERTEX_LAYOUT)],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..wgpu::PrimitiveState::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &ui_quad_module,
                    entry_point: Some("fs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_format,
                        blend: Some(ALPHA_BLEND),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            });
        let ui_quad_uniform = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ui-quad-uniform"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let font_sheet = font_atlas();
        let ui_font_texture = create_linear_data_texture(
            &ctx.device,
            "ui-font-atlas",
            font_sheet.width,
            font_sheet.height,
            1,
        );
        write_rgba8_subresource(
            &ctx.queue,
            ui_font_texture.as_image_copy(),
            ui_font_texture.size(),
            &font_sheet.rgba,
        );
        let ui_font_view = ui_font_texture.create_view(&wgpu::TextureViewDescriptor::default());
        // Vanilla's glyph atlas is *not* linearly filtered. `FontTexture` never
        // sets a filter, but every text render type is built as
        // `TextureStateShard(location, blur = false, mipmap = false)`
        // (`geu`/`gfh.E(ResourceLocation)` in the reference jar), and
        // `AbstractTexture.setFilter(false, false)` writes `GL_NEAREST` to both
        // `TEXTURE_MIN_FILTER` and `TEXTURE_MAG_FILTER`. The atlas also has a
        // single level (`prepareImage(.., 0, 256, 256)` = `MAX_LEVEL = 0`), so
        // vanilla text magnifies and minifies with nearest-texel sampling
        // exactly like this sampler — the icon and GUI-sprite atlases share it
        // and are nearest in vanilla too.
        let ui_font_sampler = ctx
            .device
            .create_sampler(&pixel_art_sampler(wgpu::AddressMode::ClampToEdge));
        // 1×1 transparent placeholder bound until `upload_item_icon_atlas`
        // lands the real packed atlas — icon quads sample transparent and
        // the tessellator's fallback swatch stays on top.
        let ui_icon_texture =
            create_srgb_color_texture(&ctx.device, "ui-icon-atlas-placeholder", 1, 1, 1);
        write_rgba8_subresource(
            &ctx.queue,
            ui_icon_texture.as_image_copy(),
            ui_icon_texture.size(),
            &[0; 4],
        );
        let ui_icon_view = ui_icon_texture.create_view(&wgpu::TextureViewDescriptor::default());
        // 1×1 transparent placeholder bound until `upload_gui_sprite_atlas`
        // lands the decoded vanilla `widget/*` atlas — `Sprite` quads then
        // sample real chrome; the vector bevels never touch this texture.
        let ui_sprite_texture =
            create_srgb_color_texture(&ctx.device, "ui-sprite-atlas-placeholder", 1, 1, 1);
        write_rgba8_subresource(
            &ctx.queue,
            ui_sprite_texture.as_image_copy(),
            ui_sprite_texture.size(),
            &[0; 4],
        );
        let ui_sprite_view = ui_sprite_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let ui_quad_bind_group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ui-quad-bind-group"),
            layout: &ui_quad_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: ui_quad_uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&ui_font_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&ui_font_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&ui_icon_view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&ui_font_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(&ui_sprite_view),
                },
            ],
        });
        let ui_quad_vertices = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ui-quad-vertices"),
            size: 4096,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let ui_quad_indices = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ui-quad-indices"),
            size: 4096,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let ui_quad = UiQuadGpu {
            pipeline: ui_quad_pipeline,
            bind_group: ui_quad_bind_group,
            uniform: ui_quad_uniform,
            _font_texture: ui_font_texture,
            _icon_texture: ui_icon_texture,
            icon_view: ui_icon_view,
            _sprite_texture: ui_sprite_texture,
            sprite_view: ui_sprite_view,
            font_view: ui_font_view,
            font_sampler: ui_font_sampler,
            vertices: ui_quad_vertices,
            indices: ui_quad_indices,
            vertex_capacity: 4096,
            index_capacity: 4096,
            index_count: 0,
        };
        // Runtime `MEGU EDITION` title branding: two quads (wordmark +
        // edition strip) reusing the `ui_quad` pipeline with their own
        // texture bind groups, plus grow-only splash glyph buffers drawn
        // against the shared font atlas.
        let title_branding_vertices = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("title-branding-vertices"),
            size: 8 * 32,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let title_branding_indices = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("title-branding-indices"),
            size: 48,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        ctx.queue.write_buffer(
            &title_branding_indices,
            0,
            bytemuck::cast_slice(&[0u32, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7]),
        );
        let title_branding = TitleBrandingGpu {
            layout: ui_quad_layout.clone(),
            logo: None,
            edition: None,
            vertices: title_branding_vertices,
            indices: title_branding_indices,
            logo_draw: false,
            edition_draw: false,
            splash_vertices: ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("title-splash-vertices"),
                size: 4096,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            splash_indices: ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("title-splash-indices"),
                size: 4096,
                usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            splash_vertex_capacity: 4096,
            splash_index_capacity: 4096,
            splash_index_count: 0,
            mesh_key: None,
            vertex_scratch: Vec::new(),
        };
        let composite = Self::build_composite(&ctx, target_format, &frame_layout, &frame_ubo);
        let particle_instancing = composite.billboard.is_some();
        // Shared stand-in uniform + bind group for sections the composed
        // pass never draws directly (arena-resident opaque with no
        // translucent stream) — one allocation total, not one per section.
        let empty_section_uniform = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("empty-section-uniform"),
            size: std::mem::size_of::<SectionUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        ctx.queue.write_buffer(
            &empty_section_uniform,
            0,
            bytemuck::bytes_of(&SectionUniforms {
                origin: [0.0; 3],
                _pad0: 0.0,
                biome_tint: [1.0; 3],
                biome_tint_strength: 0.0,
                origin_i: [0; 3],
                _pad_origin_i: 0,
            }),
        );
        let empty_bind_group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("empty-section-bind-group"),
            layout: &frame_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: frame_ubo.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: empty_section_uniform.as_entire_binding(),
                },
            ],
        });
        let debug_line_module = ctx
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("debug-line-shader"),
                source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(DEBUG_LINE_WGSL)),
            });
        let debug_line_layout =
            ctx.device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("debug-line-uniform-layout"),
                    entries: &[wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: wgpu::BufferSize::new(
                                std::mem::size_of::<DebugLineUniforms>() as u64
                            ),
                        },
                        count: None,
                    }],
                });
        let debug_line_uniform = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("debug-line-uniform"),
            size: std::mem::size_of::<DebugLineUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let debug_line_uniform_bg =
            ctx.device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("debug-line-uniform-bg"),
                    layout: &debug_line_layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: debug_line_uniform.as_entire_binding(),
                    }],
                });
        let debug_line_pipeline_layout =
            ctx.device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("debug-line-pipeline-layout"),
                    bind_group_layouts: &[
                        Some(&composite.lit_frame_layout),
                        Some(&debug_line_layout),
                    ],
                    immediate_size: 0,
                });
        let debug_line_pipeline =
            ctx.device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("debug-3d-lines"),
                    layout: Some(&debug_line_pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &debug_line_module,
                        entry_point: Some("debug_line_vs"),
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                        buffers: &[Some(DEBUG_LINE_VERTEX_LAYOUT)],
                    },
                    primitive: wgpu::PrimitiveState {
                        // Each segment is expanded into a screen-space quad by
                        // the vertex stage; no wgpu backend offers wide lines.
                        topology: DEBUG_LINE_TOPOLOGY,
                        cull_mode: None,
                        ..wgpu::PrimitiveState::default()
                    },
                    depth_stencil: Some(debug_line_depth_stencil()),
                    multisample: wgpu::MultisampleState::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &debug_line_module,
                        entry_point: Some("debug_line_fs"),
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: target_format,
                            blend: Some(ALPHA_BLEND),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview_mask: None,
                    cache: None,
                });
        // Seed the non-visual strategy outputs at construction: the same
        // pure `select_compute_strategy` the live session runs, so the
        // upload-budget preset and mesh-worker hint match the session's
        // `compute_strategy` without a window-loop call site. The
        // universal profile additionally carries the GPU paradigm the
        // depth-store policy consults (`TileBasedTbdr` → depth discard).
        let profile = detect_universal_hardware_profile();
        let caps = profile.base;
        let seeded_strategy = select_compute_strategy(&caps);
        let (upload_budget, mesh_worker_threads) = strategy_upload_defaults(&seeded_strategy);
        // Transfer-layer sizing keyed by the detected memory topology x
        // RAM class — strictly bus parameters, never visual quality.
        let memory_footprint_class = profile.memory_class;
        let transfer_budget =
            TransferTopologyBudget::for_topology(seeded_strategy.memory, memory_footprint_class);
        let indirect_execution_supported = ctx
            .adapter
            .get_downlevel_capabilities()
            .flags
            .contains(wgpu::DownlevelFlags::INDIRECT_EXECUTION);
        let staging_ring = UploadStagingRing::new(&ctx.device, &transfer_budget);
        // The shared static quad index buffer starts at one slab of the
        // canonical `[0,1,2,0,2,3]` pattern; `flush_region_arenas` grows
        // it geometrically past the largest referenced extent.
        let shared_quad_index_capacity = 384u32;
        let shared_quad_index_buffer = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shared-quad-indices"),
            size: u64::from(shared_quad_index_capacity) * 4,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        ctx.queue.write_buffer(
            &shared_quad_index_buffer,
            0,
            bytemuck::cast_slice(&quad_index_pattern(shared_quad_index_capacity)),
        );
        // Low-core / cache-poor hosts: one background worker keeps
        // far-mesh generation off the render thread without letting the
        // pool compete for the few cores the render thread needs.
        let mesh_worker_threads = if caps.logical_cores <= 4
            || (caps.l3_cache_kib > 0 && caps.l3_cache_kib <= 4 * 1024)
        {
            mesh_worker_threads.min(1)
        } else {
            mesh_worker_threads
        };
        let gpu_paradigm = profile.gpu_paradigm;
        let sky = SkyGpu::new(&ctx, target_format);
        let visual_assets = VanillaWorldAssets::fallback();
        let viewmodel_pass =
            FirstPersonViewmodelPass::new(&ctx.device, target_format, DEPTH_FORMAT);
        let crack_overlay_pass = BlockBreakCrackPass::new(&ctx.device, target_format, DEPTH_FORMAT);
        let panorama_pass = TitlePanoramaPass::new(&ctx.device, &ctx.queue, target_format);
        let celestial_weather_pass = TexturedCelestialWeatherPass::new(
            &ctx.device,
            &ctx.queue,
            target_format,
            &visual_assets,
        );
        let textured_overlay_pass = TexturedGameplayOverlayPass::new(
            &ctx.device,
            &ctx.queue,
            target_format,
            &visual_assets,
        );
        let entity_fallback =
            upload_color_texture(&ctx, "entity-texture-fallback-white", 1, 1, &[255; 4]);
        let particle_fallback =
            upload_color_texture(&ctx, "particle-texture-fallback-white", 1, 1, &[255; 4]);
        let entity_env_bg = visual_env_bind_group(&ctx.device, &composite, &entity_fallback);
        let particle_env_bg = visual_env_bind_group(&ctx.device, &composite, &particle_fallback);
        // Terrain-sheet particles sample the blocks atlas; before it is
        // uploaded the white fallback matches every other missing texture.
        let particle_terrain_env_bg =
            visual_env_bind_group(&ctx.device, &composite, &particle_fallback);
        let entity_overlay_pass = crate::entity_overlay_pass::EntityOverlayPass::new(
            &ctx.device,
            &ctx.queue,
            target_format,
        );
        Self {
            ctx,
            target_format,
            frame_layout,
            frame_bind_group,
            frame_ubo,
            section_ubo,
            terrain_pipeline,
            translucent_pipeline,
            terrain_region_pipeline,
            ui_pipeline,
            ui_layout,
            ui_bind_group: None,
            held_map_texture: None,
            held_map_viewport: None,
            ui_texture: None,
            ui_view: None,
            ui_sampler,
            ui_size: (0, 0),
            ui_quad,
            title_branding,
            ui_quad_vertex_scratch: Vec::new(),
            ui_gpu_quad_frames: 0,
            title_branding_frames: 0,
            ui_cpu_raster_uploads: 0,
            depth_texture: None,
            depth_view: None,
            depth_size: (0, 0),
            window_camera: Cell::new(None),
            seamless_portal_configs: Vec::new(),
            seamless_portal_pass: None,
            portal_targets: Vec::new(),
            frame_sky: None,
            scene: None,
            live_sections: HashMap::new(),
            water_sections: 0,
            upload_p95_scratch: Vec::new(),
            upload_drain_scratch: Vec::new(),
            upload_budget,
            pending_uploads: BTreeMap::new(),
            external_sections: BTreeMap::new(),
            external_baked_sections: HashMap::new(),
            external_unpacked_sections: HashMap::new(),
            shaped_terrain_bank: SubWorldRenderBank::new(),
            shaped_terrain_gpu: SubWorldGpuCache::new(),
            shaped_terrain_revisions: HashMap::new(),
            shaped_terrain_uploads: 0,
            external_sections_rev: None,
            external_section_full_syncs: 0,
            external_section_delta_syncs: 0,
            external_section_sync_skips: 0,
            hiz_splat_scratch: Vec::new(),
            mesh_result_scratch: Vec::new(),
            hiz_splat_recycled: 0,
            section_graphs: HashMap::new(),
            section_render_meta: HashMap::new(),
            bfs_scratch: BfsScratch::default(),
            bfs_out: Vec::new(),
            cull_flood_key: None,
            cull_flood_reuses: 0,
            section_graph_partial_syncs: 0,
            upload_ring: FramePacingUploadRing::new(),
            upload_ring_scratch: Vec::new(),
            graph_depth_consumed: None,
            depth_graph_key: None,
            render_graph_culled_passes: 0,
            render_graph_aliased_bytes: 0,
            render_graph_compiles: 0,
            hiz_pyramid: None,
            hiz_source_vp: None,
            hiz_manual: false,
            hiz_dirty: true,
            hiz_submit_vp: None,
            hiz_submit_age: 0,
            hiz_resplat_skips: 0,
            hiz_revision: 0,
            cull_world_revision: 0,
            cull_graphs_stamp: 0,
            cull_result: CullVerdicts::default(),
            cull_soa: CullSectionSoa::default(),
            cull_soa_resyncs: 0,
            cull_cache_key: None,
            cull_hiz_count: 0,
            cull_subpixel_count: 0,
            cull_cache_hits: 0,
            instanced_kinetic_draws: 0,
            region_arenas: BTreeMap::new(),
            arena_enabled: true,
            shared_quad_index_buffer,
            shared_quad_index_capacity,
            staging_ring,
            gpu_hiz: None,
            gpu_hiz_cull_calls: 0,
            gpu_hiz_culled: 0,
            gpu_indirect_enabled: false,
            indirect_execution_supported,
            gpu_indirect: None,
            morton_order_enabled: true,
            gpu_hiz_frame_vp: None,
            gpu_indirect_draw_passes: 0,
            gpu_indirect_sections_submitted: 0,
            gpu_indirect_record_scratch: Vec::new(),
            gpu_indirect_coord_scratch: Vec::new(),
            gpu_indirect_run_scratch: Vec::new(),
            gpu_indirect_slot_scratch: Vec::new(),
            gpu_indirect_record_uploads: 0,
            gpu_indirect_record_bytes_uploaded: 0,
            gpu_indirect_record_uploads_skipped: 0,
            gpu_hiz_pyramid_builds: 0,
            upload_budget_p95_observations: 0,
            transfer_budget,
            memory_footprint_class,
            staging_ring_uploads: 0,
            staging_ring_allocs: 0,
            staging_ring_dma_defers: 0,
            empty_vertex_buffer,
            empty_index_buffer,
            mesh_pool: MeshJobPool::new(mesh_worker_threads),
            completed_geometry: HashMap::new(),
            upload_frame_ms: VecDeque::new(),
            last_render_instant: None,
            mesh_worker_threads,
            compute_strategy_apply_count: 0,
            admitted_uploads: 0,
            deferred_uploads: 0,
            last_frame_culled_sections: 0,
            culled_sections: 0,
            bg_mesh_jobs_submitted: 0,
            bg_mesh_jobs_completed: 0,
            hiz_frames_updated: 0,
            hiz_culled_sections: 0,
            subpixel_culled_sections: 0,
            direction_buckets_skipped: 0,
            region_arena_draws: 0,
            bind_group_switches_saved: 0,
            terrain_bundle: None,
            terrain_bundle_key: None,
            terrain_bundle_stats: (0, 0, 0, 0),
            terrain_bundle_hits: 0,
            terrain_bundle_records: 0,
            ui_bundle: None,
            ui_bundle_key: None,
            ui_bundle_hits: 0,
            ubo_writes_skipped: 0,
            region_partial_uploads: 0,
            cpu_opaque_bytes_freed: 0,
            compact_vertex_bytes: Vec::new(),
            compact_unrepresentable_quads: 0,
            cpu_mesh_bytes_freed: 0,
            translucent_order_rewrites: 0,
            last_frame_ubo_bytes: Vec::new(),
            last_env_ubo_bytes: Vec::new(),
            last_lights_ubo_bytes: Vec::new(),
            frame_packed_lights: VfxLightsGpu::zeroed(),
            lights_epoch: 0,
            empty_section_uniform,
            empty_bind_group,
            scene_revision: 0,
            player_position: [0.0; 3],
            composite,
            debug_line_pipeline,
            debug_line_uniform,
            debug_line_uniform_bg,
            debug_lines: None,
            debug_line_vertices: Vec::new(),
            entity_ber: None,
            entity_ber_scratch: EntityBerGeometry {
                lit_vertices: Vec::with_capacity(MAX_DYNAMIC_QUADS * 4),
                lit_indices: Vec::with_capacity(MAX_DYNAMIC_QUADS * 6),
                vertices: Vec::with_capacity(MAX_DYNAMIC_QUADS * 4),
                indices: Vec::with_capacity(MAX_DYNAMIC_QUADS * 6),
            },
            entity_flame: None,
            entity_flame_scratch: EntityBerGeometry {
                lit_vertices: Vec::new(),
                lit_indices: Vec::new(),
                vertices: Vec::with_capacity(MAX_DYNAMIC_QUADS * 4),
                indices: Vec::with_capacity(MAX_DYNAMIC_QUADS * 6),
            },
            particles: None,
            particle_alphas: Vec::with_capacity(MAX_DYNAMIC_QUADS),
            particle_vertex_scratch: Vec::with_capacity(MAX_DYNAMIC_QUADS * 4),
            particle_index_scratch: Vec::with_capacity(MAX_DYNAMIC_QUADS * 6),
            particle_instances: None,
            particle_instance_scratch: Vec::with_capacity(MAX_DYNAMIC_QUADS),
            particle_instancing,
            particle_instance_uploads: 0,
            particle_instances_capped: 0,
            particle_cpu_fallbacks: 0,
            dynamic_ring_reuses: 0,
            dynamic_buffer_allocs: 0,
            subworld_gpu: SubWorldGpuCache::new(),
            offscreen_target: None,
            offscreen_readback: None,
            scaled_target: None,
            sharpen: None,
            water: None,
            water_depth_tint: [1.0, 1.0, 1.0, 0.0],
            lit_terrain: None,
            shadow_gpu_epoch: 0,
            pending_stained_casters: Vec::new(),
            uploaded_section_coords: Vec::new(),
            atlas_epoch: 0,
            shadow_quality: BuiltinShadowQuality::Off,
            fluid_surface: FluidSurface::from_env(),
            render_scale: RenderScalePreset::default(),
            shadow_cache: DirtyOnlyShadowCache::new(),
            shadow: None,
            shadow_active: false,
            last_shadow_camera: None,
            last_shadow_casters: EMPTY_CASTER_DIGEST,
            subworld_gpu_epoch: 0,
            shadow_rerender_count: 0,
            shadow_reuse_count: 0,
            frame_stable_shadow: None,
            rendered_orthos: [CascadeOrtho {
                center: [0.0; 3],
                radius: 0.0,
                depth_radius: 0.0,
                axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            }; 3],
            rendered_lvp: [[[0.0; 4]; 4]; 3],
            pending_cascade_layers: 0,
            shadow_frame_camera_pos: [0.0; 3],
            shadow_rotation_reuses: 0,
            shadow_regions_culled: 0,
            shadow_caster_draws: 0,
            shadow_caster_ubo_bytes: 0,
            sky,
            gpu_paradigm,
            tbdr_depth_discards: 0,
            last_shadow_decision: ShadowCacheDecision::Rerender(
                megu_client_mesh::builtin_shadow_wgsl::ShadowDirtyReason::FirstFrame,
            ),
            shaderpack: ShaderpackAttempt::Fallback {
                notice: "built-in terrain pipeline".to_string(),
            },
            gamma_pct: 100,
            smooth_lighting: true,
            entity_light_daylight: 1.0,
            light_texture: crate::lightmap::LightTexture::default(),
            comfort_exposure: true,
            indirect_light_bounce: true,
            night_sky_enabled: true,
            pack_subworld: None,
            notice: None,
            first_person_viewmodel: FirstPersonViewmodel::default(),
            offhand_viewmodel: FirstPersonViewmodel::default(),
            gameplay_screen_overlay: GameplayScreenOverlay::default(),
            viewmodel_pass,
            offhand_viewmodel_pass: None,
            crack_overlay_pass,
            panorama_pass,
            celestial_weather_pass,
            textured_overlay_pass,
            viewmodel_depth_texture: None,
            viewmodel_depth_view: None,
            viewmodel_depth_size: (0, 0),
            title_panorama_active: false,
            title_panorama_yaw_rad: 0.0,
            title_panorama_pitch_rad: 0.0,
            title_panorama_fade_alpha: 1.0,
            viewmodel_uv_rect: None,
            viewmodel_enchanted: false,
            offhand_viewmodel_uv_rect: None,
            offhand_viewmodel_enchanted: false,
            viewmodel_light_rgb: [1.0; 3],
            viewmodel_time_secs: 0.0,
            world_env_dimension_kind: 0,
            draw_textured_cloud_deck: true,
            world_env_rain_level: 0.0,
            world_env_thunder_level: 0.0,
            world_env_sky_flash_ticks: 0,
            world_env_camera_fluid: crate::atmosphere::CameraFluid::None,
            world_env_snowy: false,
            world_env_moon_phase: 0,
            world_env_sun_dir: [0.0; 3],
            world_env_time_secs: 0.0,
            world_is_flat: false,
            fog_blindness_ticks: None,
            fog_darkness_ticks: None,
            fog_darkness_blend: 1.0,
            biome_sky_rgb: megu_kernel::VANILLA_PLAINS_SKY_RGB,
            biome_fog_rgb: megu_kernel::VANILLA_PLAINS_FOG_RGB,
            biome_water_fog_rgb: megu_kernel::VANILLA_PLAINS_WATER_FOG_RGB,
            translucent_sort_scratch: Vec::new(),
            light_night_vision: 0.0,
            light_darkness: 0.0,
            light_darken_world: 0.0,
            block_flicker: 0.0,
            block_flicker_tick: None,
            spyglass_alpha: 0.0,
            biome_tint: [1.0; 3],
            biome_tint_strength: 0.0,
            entity_atlas_texture: entity_fallback,
            entity_overlay_pass,
            entity_overlay_clock: 0.0,
            particle_atlas_texture: particle_fallback,
            particle_atlas_frames: None,
            entity_env_bg,
            particle_env_bg,
            particle_terrain_env_bg,
            particle_terrain_instances: 0,
            particle_instance_terrain: Vec::with_capacity(MAX_DYNAMIC_QUADS),
            particle_terrain_quads: 0,
            destroy_stage_textures: Vec::new(),
            world_env_textures: BTreeMap::new(),
            world_overlay_textures: BTreeMap::new(),
            block_break_targets: Vec::new(),
        }
    }

    /// Upload world-space F3+G/F3+B segments. Invalid segments are omitted,
    /// and uploads are capped to keep remote diagnostics bounded.
    ///
    /// Each segment becomes one six-vertex quad and the vertex stage recovers
    /// the corner from `vertex_index % DEBUG_LINE_QUAD_VERTICES`. `LineList`
    /// cannot carry a width on any wgpu backend, so the screen-space expansion
    /// vanilla applies on top of `glLineWidth` happens here instead.
    pub fn set_debug_lines(&mut self, lines: &[DebugLine]) {
        let vertices = &mut self.debug_line_vertices;
        vertices.clear();
        vertices.reserve(lines.len().min(MAX_DEBUG_LINES) * DEBUG_LINE_QUAD_VERTICES);
        for line in lines {
            if vertices.len() >= MAX_DEBUG_LINES * DEBUG_LINE_QUAD_VERTICES {
                break;
            }
            if !line
                .start
                .iter()
                .chain(line.end.iter())
                .all(|v| v.is_finite())
            {
                continue;
            }
            let color = line.rgba.map(|v| f32::from(v) / 255.0);
            for _ in 0..DEBUG_LINE_QUAD_VERTICES {
                vertices.push(DebugLineVertex {
                    start: line.start,
                    end: line.end,
                    color,
                });
            }
        }
        self.debug_lines = if vertices.is_empty() {
            None
        } else {
            let buffer = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("debug-line-vertices"),
                size: std::mem::size_of_val(vertices.as_slice()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.ctx
                .queue
                .write_buffer(&buffer, 0, bytemuck::cast_slice(vertices));
            Some((buffer, vertices.len() as u32))
        };
    }

    /// Retain first-person animation inputs for the camera-space renderer.
    pub fn set_first_person_viewmodel(&mut self, vm: FirstPersonViewmodel) {
        self.first_person_viewmodel = vm;
    }

    /// Set the equipped left-hand viewmodel. Pass a hidden snapshot when
    /// unequipped, and use `ShieldBlock` while an offhand shield is raised.
    pub fn set_offhand_viewmodel(&mut self, vm: FirstPersonViewmodel) {
        self.offhand_viewmodel = vm;
    }

    /// Current first-person viewmodel inputs, exposed for UI/render adapters.
    pub fn first_person_viewmodel(&self) -> &FirstPersonViewmodel {
        &self.first_person_viewmodel
    }

    /// Set the screen-space gameplay overlay values for the UI compositor.
    pub fn set_gameplay_screen_overlay(&mut self, overlay: GameplayScreenOverlay) {
        self.gameplay_screen_overlay = overlay;
    }

    /// Read the current screen overlay state without allocating.
    pub fn gameplay_screen_overlay(&self) -> GameplayScreenOverlay {
        self.gameplay_screen_overlay
    }

    pub fn upload_title_panorama(
        &mut self,
        assets: &crate::vanilla_gui_sprites::VanillaGuiAssets,
        overlay: Option<(&[u8], u32, u32)>,
    ) -> bool {
        self.panorama_pass.upload_from_gui_assets(
            &self.ctx.device,
            &self.ctx.queue,
            assets,
            overlay,
        )
    }

    pub fn set_title_panorama_state(
        &mut self,
        active: bool,
        yaw_rad: f32,
        pitch_rad: f32,
        fade_alpha: f32,
    ) {
        self.title_panorama_active = active;
        self.title_panorama_yaw_rad = if yaw_rad.is_finite() { yaw_rad } else { 0.0 };
        self.title_panorama_pitch_rad = if pitch_rad.is_finite() {
            pitch_rad
        } else {
            0.0
        };
        self.title_panorama_fade_alpha = if fade_alpha.is_finite() {
            fade_alpha.clamp(0.0, 1.0)
        } else {
            1.0
        };
    }

    pub fn has_title_panorama(&self) -> bool {
        self.panorama_pass.has_panorama()
    }

    pub fn set_viewmodel_extras(
        &mut self,
        uv_rect: Option<[f32; 4]>,
        enchanted: bool,
        light_rgb: [f32; 3],
        time_secs: f32,
    ) {
        self.viewmodel_uv_rect = uv_rect.filter(|rect| rect.iter().all(|v| v.is_finite()));
        self.viewmodel_enchanted = enchanted;
        self.viewmodel_light_rgb = light_rgb.map(|v| if v.is_finite() { v } else { 1.0 });
        self.viewmodel_time_secs = if time_secs.is_finite() {
            time_secs
        } else {
            0.0
        };
    }

    pub fn upload_viewmodel_surface_texture(&mut self, width: u32, height: u32, rgba: &[u8]) {
        self.viewmodel_pass.upload_surface_texture(
            &self.ctx.device,
            &self.ctx.queue,
            width,
            height,
            rgba,
        );
    }

    /// Upload an authored 64×64 player skin to the bare-arm texture.
    pub fn upload_viewmodel_arm_skin(&mut self, width: u32, height: u32, rgba: &[u8]) {
        self.viewmodel_pass.upload_arm_skin_texture(
            &self.ctx.device,
            &self.ctx.queue,
            width,
            height,
            rgba,
        );
    }

    /// Select the offhand item's texture region and enchantment effect.
    /// Both hands use the same world lighting and animation clock.
    pub fn set_offhand_viewmodel_extras(&mut self, uv_rect: Option<[f32; 4]>, enchanted: bool) {
        self.offhand_viewmodel_uv_rect = uv_rect.filter(|rect| rect.iter().all(|v| v.is_finite()));
        self.offhand_viewmodel_enchanted = enchanted;
    }

    pub fn upload_offhand_viewmodel_surface_texture(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) {
        let pass = self
            .offhand_viewmodel_pass
            .get_or_insert_with(|| self.viewmodel_pass.new_offhand(&self.ctx.device));
        pass.upload_surface_texture(&self.ctx.device, &self.ctx.queue, width, height, rgba);
    }

    /// Push the live world environment for one frame.
    ///
    /// `thunder_level` is vanilla's already rain-scaled
    /// `Level.getThunderLevel(partial)`; `sky_flash_ticks` is
    /// `ClientLevel.getSkyFlashTime()`; `camera_fluid` is
    /// `Camera.getFluidInCamera()` at the render camera. All three reach the
    /// vanilla sky/fog colour and range producer, which is why they ride this
    /// setter instead of the light map.
    #[allow(clippy::too_many_arguments)]
    pub fn set_world_env_frame(
        &mut self,
        dimension_kind: u8,
        rain_level: f32,
        thunder_level: f32,
        sky_flash_ticks: u32,
        camera_fluid: crate::atmosphere::CameraFluid,
        snowy: bool,
        moon_phase: u8,
        sun_dir: [f32; 3],
        time_secs: f32,
    ) {
        self.world_env_dimension_kind = dimension_kind;
        self.world_env_rain_level = if rain_level.is_finite() {
            rain_level.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.world_env_thunder_level = if thunder_level.is_finite() {
            thunder_level.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.world_env_sky_flash_ticks = sky_flash_ticks;
        self.world_env_camera_fluid = camera_fluid;
        self.world_env_snowy = snowy;
        self.world_env_moon_phase = moon_phase;
        self.world_env_sun_dir = if sun_dir.iter().all(|v| v.is_finite()) {
            sun_dir
        } else {
            [0.0; 3]
        };
        self.world_env_time_secs = if time_secs.is_finite() {
            time_secs
        } else {
            0.0
        };
    }

    pub fn set_spyglass_alpha(&mut self, alpha: f32) {
        self.spyglass_alpha = if alpha.is_finite() {
            alpha.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    fn encode_gameplay_screen_overlay(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) {
        self.textured_overlay_pass.encode(
            encoder,
            target,
            width,
            height,
            &self.gameplay_screen_overlay,
            self.spyglass_alpha,
        );
    }

    /// Configure section tint consumed by the terrain section uniforms.
    pub fn set_biome_tint(&mut self, rgb: [f32; 3], strength: f32) {
        self.biome_tint = rgb.map(|v| {
            if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                1.0
            }
        });
        self.biome_tint_strength = if strength.is_finite() {
            strength.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    /// Replace world-space debug lines with the targeted block outline. The
    /// selection shape travels with the position so a slab, stair or fence
    /// outlines its real geometry instead of a unit cube.
    pub fn set_block_selection(&mut self, selection: Option<([i32; 3], &[Aabb])>) {
        if let Some((pos, boxes)) = selection {
            self.set_debug_lines(&block_selection_outline_lines(pos, boxes));
        } else {
            self.debug_lines = None;
        }
    }

    /// Upload the player's entity and block-entity texture atlas.
    pub fn upload_entity_texture_atlas(
        &mut self,
        atlas: &crate::vanilla_jar::VanillaEntityTextureAtlas,
    ) {
        if decoded_texture_is_valid(&self.ctx, atlas.width, atlas.height, &atlas.rgba) {
            self.entity_atlas_texture = upload_color_texture(
                &self.ctx,
                "entity-texture-atlas",
                atlas.width,
                atlas.height,
                &atlas.rgba,
            );
            self.entity_env_bg = visual_env_bind_group(
                &self.ctx.device,
                &self.composite,
                &self.entity_atlas_texture,
            );
            // The additive emissive lane samples the same atlas the lit
            // overlay stream used to, so a re-upload must rebind it too.
            self.entity_overlay_pass
                .set_entity_atlas(&self.ctx.device, &self.entity_atlas_texture);
        }
    }

    /// The uploaded particle atlas, for callers that expand their own
    /// textured billboards.
    pub fn particle_atlas(&self) -> Option<&VanillaParticleTextureAtlas> {
        self.particle_atlas_frames.as_ref()
    }

    /// The `.mcmeta` clock the block atlas pixels currently correspond to.
    /// Whole-sheet consumers (particles, GUI) resolve their frame window at
    /// this tick so they agree with the pixels
    /// [`Self::tick_atlas_animations`] uploaded.
    pub fn atlas_animation_tick(&self) -> u64 {
        self.composite.atlas.anim_tick.unwrap_or(0)
    }

    /// Upload the player's animated particle texture atlas.
    pub fn upload_particle_texture_atlas(&mut self, atlas: &VanillaParticleTextureAtlas) {
        if decoded_texture_is_valid(&self.ctx, atlas.width, atlas.height, &atlas.rgba) {
            self.particle_atlas_texture = upload_color_texture(
                &self.ctx,
                "particle-texture-atlas",
                atlas.width,
                atlas.height,
                &atlas.rgba,
            );
            self.particle_env_bg = visual_env_bind_group(
                &self.ctx.device,
                &self.composite,
                &self.particle_atlas_texture,
            );
            // The upload API borrows the asset bundle. Keep its frame lookup
            // independently of that bundle and let the GPU own the pixels.
            let mut frames = atlas.clone();
            frames.rgba = Vec::new();
            self.particle_atlas_frames = Some(frames);
        }
    }

    /// Upload all ten destroy-stage crack images and retain them for the
    /// translucent block-break overlay path.
    pub fn upload_destroy_stage_textures(&mut self, assets: &VanillaWorldAssets) {
        self.crack_overlay_pass
            .upload_destroy_stages(&self.ctx.device, &self.ctx.queue, assets);
        self.destroy_stage_textures.clear();
        self.destroy_stage_textures
            .reserve(assets.destroy_stages.len());
        for image in &assets.destroy_stages {
            if decoded_texture_is_valid(&self.ctx, image.width, image.height, &image.rgba) {
                self.destroy_stage_textures.push(upload_data_texture(
                    &self.ctx,
                    "destroy-stage-texture",
                    image.width,
                    image.height,
                    &image.rgba,
                ));
            } else {
                self.destroy_stage_textures.push(upload_data_texture(
                    &self.ctx,
                    "destroy-stage-transparent-fallback",
                    1,
                    1,
                    &[0; 4],
                ));
            }
        }
    }

    /// Stage every live block-break crack decal for the world overlay pass.
    /// The pass rebuilds its vertex stream only when the target set changes.
    pub fn set_block_break_targets(&mut self, targets: Vec<CrackTarget>) {
        self.crack_overlay_pass
            .prepare(&self.ctx.device, &self.ctx.queue, targets.as_slice());
        self.block_break_targets = targets;
    }

    /// Upload the environment and full-screen overlay images. Missing
    /// categories keep their existing neutral/fallback GPU resources.
    pub fn upload_world_env_assets(&mut self, assets: &VanillaWorldAssets) {
        self.world_env_textures.clear();
        for key in VanillaEnvTexture::ALL {
            if let Some(image) = assets.env_textures.get(&key) {
                if decoded_texture_is_valid(&self.ctx, image.width, image.height, &image.rgba) {
                    self.world_env_textures.insert(
                        key,
                        upload_world_image(&self.ctx, "world-environment-texture", image),
                    );
                }
            }
        }
        self.world_overlay_textures.clear();
        for key in VanillaMiscOverlay::ALL {
            if let Some(image) = assets.misc_overlays.get(&key) {
                if decoded_texture_is_valid(&self.ctx, image.width, image.height, &image.rgba) {
                    self.world_overlay_textures.insert(
                        key,
                        upload_world_image(&self.ctx, "world-screen-overlay-texture", image),
                    );
                }
            }
        }
        self.celestial_weather_pass = TexturedCelestialWeatherPass::new(
            &self.ctx.device,
            &self.ctx.queue,
            self.target_format,
            assets,
        );
        self.textured_overlay_pass = TexturedGameplayOverlayPass::new(
            &self.ctx.device,
            &self.ctx.queue,
            self.target_format,
            assets,
        );
        if let Some(glint) = assets
            .misc_overlays
            .get(&VanillaMiscOverlay::EnchantedGlintItem)
        {
            self.viewmodel_pass.upload_glint_texture(
                &self.ctx.device,
                &self.ctx.queue,
                glint.width,
                glint.height,
                &glint.rgba,
            );
            if let Some(pass) = &mut self.offhand_viewmodel_pass {
                pass.use_glint_from(&self.ctx.device, &self.viewmodel_pass);
            }
        }
        // `ARMOR_ENTITY_GLINT` samples the entity glint sheet standalone (it
        // is opaque, so it never joins the entity atlas). The lane keeps its
        // fallback binding and paints nothing until this upload lands.
        if let Some(glint) = assets
            .misc_overlays
            .get(&VanillaMiscOverlay::EnchantedGlintEntity)
        {
            self.entity_overlay_pass.upload_glint_texture(
                &self.ctx.device,
                &self.ctx.queue,
                glint.width,
                glint.height,
                &glint.rgba,
            );
        }
        self.upload_destroy_stage_textures(assets);
    }

    /// Number of resident visual asset textures, useful for F3 diagnostics.
    pub fn visual_texture_count(&self) -> usize {
        let _fallback_atlases = (
            self.entity_atlas_texture.size(),
            self.particle_atlas_texture.size(),
        );
        2 + self.destroy_stage_textures.len()
            + self.world_env_textures.len()
            + self.world_overlay_textures.len()
    }

    /// Current block-break crack targets, in `LevelRenderer` draw order.
    pub fn block_break_targets(&self) -> &[CrackTarget] {
        &self.block_break_targets
    }

    /// Backwards-compatible entity/BER staging entry point. Callers with
    /// world light data should use `set_entity_and_ber_meshes_lit`.
    pub fn set_entity_and_ber_meshes(&mut self, meshes: Vec<(&ExtrudedMesh, [f32; 3], [f32; 3])>) {
        self.set_entity_and_ber_meshes_lit(meshes, |_, _, _| (0, 15));
    }

    /// Stage every entity and BER quad with its own world-light sample.
    /// Shadow-capable frames use the decoded `MEGU_TERRAIN_LIT_WGSL`
    /// receiver; shadow-disabled frames retain the composite lit
    /// fallback, now with the RGB tint modulated by
    /// [`vanilla_light_brightness`] so `Shadows: Off` still darkens in
    /// caves and brightens beside torches.
    pub fn set_entity_and_ber_meshes_lit(
        &mut self,
        meshes: Vec<(&ExtrudedMesh, [f32; 3], [f32; 3])>,
        mut sample_light: impl FnMut(f32, f32, f32) -> (u8, u8),
    ) {
        let mut geometry = std::mem::take(&mut self.entity_ber_scratch);
        build_entity_ber_geometry_into(
            &mut geometry,
            &meshes,
            &mut sample_light,
            self.entity_light_daylight,
        );
        if self.shadow_active && self.shadow.is_some() {
            let _ = self.upload_lit_terrain(&geometry.lit_vertices, &geometry.lit_indices);
        } else {
            self.lit_terrain = None;
        }

        let (allocs, reuses) = stage_dynamic_geometry(
            &self.ctx,
            &mut self.entity_ber,
            &geometry.vertices,
            &geometry.indices,
        );
        self.dynamic_buffer_allocs += allocs;
        self.dynamic_ring_reuses += reuses;
        self.entity_ber_scratch = geometry;
    }

    /// Stage entity and block-entity meshes with per-mesh atlas UV windows.
    /// Each quad's local UVs are remapped into its optional normalized atlas
    /// rectangle; `None` leaves the local UVs untouched for the white
    /// fallback path. The owned input vector is consumed directly, and the
    /// renderer reuses its preallocated geometry scratch.
    pub fn set_entity_and_ber_meshes_textured(
        &mut self,
        meshes: Vec<TexturedEntityBerMesh<'_>>,
        light_at: impl Fn(f32, f32, f32) -> (u8, u8),
    ) {
        let mut geometry = std::mem::take(&mut self.entity_ber_scratch);
        build_entity_ber_geometry_mapped_into(
            &mut geometry,
            meshes,
            &mut |x, y, z| light_at(x, y, z),
            self.entity_light_daylight,
        );
        self.lit_terrain = None;
        let (allocs, reuses) = stage_dynamic_geometry(
            &self.ctx,
            &mut self.entity_ber,
            &geometry.vertices,
            &geometry.indices,
        );
        self.dynamic_buffer_allocs += allocs;
        self.dynamic_ring_reuses += reuses;
        self.entity_ber_scratch = geometry;
    }

    /// Stage vanilla's entity auxiliary quads: the burning-body flame
    /// billboards `EntityRenderDispatcher.renderFlame` emits before the model.
    ///
    /// The meshes are **world space** (the billboards bake the frame's camera
    /// basis, exactly like vanilla's dispatcher pose, so nothing here can be
    /// cached against an entity pose) and their UVs are already in block-atlas
    /// space. Every vertex is stamped with vanilla's fixed
    /// `setLight(240)` word and drawn on the cutout block sheet with the
    /// light-map lane, which is what `renderFlame` asks the frame for.
    pub fn set_entity_flame_quads(&mut self, meshes: &[&ExtrudedMesh]) {
        let mut geometry = std::mem::take(&mut self.entity_flame_scratch);
        // The scratch outlives the frame, so an empty list has to clear it —
        // otherwise the last burning entity's sheets stay on the ring after it
        // stops burning.
        geometry.vertices.clear();
        geometry.indices.clear();
        append_entity_flame_quads(&mut geometry.vertices, &mut geometry.indices, meshes);
        let (allocs, reuses) = stage_dynamic_geometry(
            &self.ctx,
            &mut self.entity_flame,
            &geometry.vertices,
            &geometry.indices,
        );
        self.dynamic_buffer_allocs += allocs;
        self.dynamic_ring_reuses += reuses;
        self.entity_flame_scratch = geometry;
    }

    /// Number of flame quads the last [`Self::set_entity_flame_quads`] staged
    /// (`0` when nothing is burning, or when the pass failed closed).
    pub fn staged_entity_flame_quads(&self) -> usize {
        self.entity_flame
            .as_ref()
            .map_or(0, |ring| ring.index_count as usize / 6)
    }

    /// Stage the additive, lightmap-free entity overlay lane: worn-armor foil
    /// (`RenderType.armorEntityGlint`) and the emissive layers the appearance
    /// facts flagged (`RenderType.eyes`). Both are painted after the lit
    /// entity/BER draw and before translucent terrain, which is where vanilla
    /// layers them.
    ///
    /// An empty slice clears both lanes, so an entity whose facts carry no
    /// overlay contributes no geometry at all.
    pub fn set_entity_additive_overlays(
        &mut self,
        overlays: &[crate::entity_overlay_pass::EntityAdditiveOverlay<'_>],
    ) {
        self.entity_overlay_pass
            .stage(&self.ctx.device, &self.ctx.queue, overlays);
    }

    /// Advance the wall clock the glint texture matrix scrolls on. The window
    /// calls this every frame — `setupGlintTexturing` reads
    /// `Util.getMillis()`, not a tick counter, so the 20 Hz entity staging
    /// cadence must not freeze it.
    pub fn set_entity_overlay_clock(&mut self, clock_secs: f32) {
        self.entity_overlay_clock = if clock_secs.is_finite() {
            clock_secs.max(0.0)
        } else {
            0.0
        };
    }

    /// Forward the item glint settings (`Options.glintSpeed` /
    /// `Options.glintStrength`) to every pass that scrolls the enchantment
    /// glint texture matrix: the entity/armor overlay lane and both
    /// first-person viewmodel lanes.
    pub fn set_glint_options(&mut self, speed: f32, strength: f32) {
        self.entity_overlay_pass.set_glint_options(speed, strength);
        self.viewmodel_pass.set_glint_options(speed, strength);
        if let Some(offhand) = self.offhand_viewmodel_pass.as_mut() {
            offhand.set_glint_options(speed, strength);
        }
    }

    /// Quad counts the overlay lane currently holds, `(armor glint, emissive)`.
    pub fn entity_overlay_quad_counts(&self) -> (usize, usize) {
        self.entity_overlay_pass.quad_counts()
    }

    /// Index counts the overlay lane currently holds, `(armor glint, emissive)`.
    pub fn entity_overlay_index_counts(&self) -> (u32, u32) {
        self.entity_overlay_pass.index_counts()
    }

    /// The overlay frame uniform the last composed frame uploaded.
    pub fn entity_overlay_uniforms(&self) -> crate::entity_overlay_pass::EntityOverlayUniforms {
        self.entity_overlay_pass.uniforms()
    }

    /// Upload a fixed-capacity rain/snow sheet through the existing
    /// depth-tested alpha particle geometry ring.
    pub fn set_precipitation_sheet(&mut self, sheet: &PrecipitationSheet) {
        self.particle_vertex_scratch.clear();
        self.particle_index_scratch.clear();
        self.particle_alphas.clear();
        self.particle_instance_scratch.clear();
        if let Some(ring) = self.particle_instances.as_mut() {
            ring.count = 0;
        }
        for quad in sheet.quads.iter().take(sheet.len.min(MAX_DYNAMIC_QUADS)) {
            if !quad.color.iter().all(|value| value.is_finite())
                || !quad
                    .positions
                    .iter()
                    .flatten()
                    .all(|value| value.is_finite())
            {
                continue;
            }
            let edge_u = [
                quad.positions[1][0] - quad.positions[0][0],
                quad.positions[1][1] - quad.positions[0][1],
                quad.positions[1][2] - quad.positions[0][2],
            ];
            let edge_v = [
                quad.positions[3][0] - quad.positions[0][0],
                quad.positions[3][1] - quad.positions[0][1],
                quad.positions[3][2] - quad.positions[0][2],
            ];
            let cross = [
                edge_u[1] * edge_v[2] - edge_u[2] * edge_v[1],
                edge_u[2] * edge_v[0] - edge_u[0] * edge_v[2],
                edge_u[0] * edge_v[1] - edge_u[1] * edge_v[0],
            ];
            let length = (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt();
            if !length.is_finite() || length <= f32::EPSILON {
                continue;
            }
            if append_dynamic_quad(
                &mut self.particle_vertex_scratch,
                &mut self.particle_index_scratch,
                quad.positions,
                cross.map(|value| value / length),
                [UNTEXTURED_PARTICLE_UV; 4],
                [quad.color[0], quad.color[1], quad.color[2]],
            ) {
                self.particle_alphas.push(quad.color[3].clamp(0.0, 1.0));
            }
        }
        let (allocs, reuses) = stage_dynamic_geometry(
            &self.ctx,
            &mut self.particles,
            &self.particle_vertex_scratch,
            &self.particle_index_scratch,
        );
        self.dynamic_buffer_allocs += allocs;
        self.dynamic_ring_reuses += reuses;
    }

    /// Upload precomputed camera-facing particle quads with individual alpha.
    ///
    /// When [`Self::particle_instancing`] is on, each quad packs into one
    /// 76-byte [`ParticleInstance`] — center, half-edge axes (the
    /// billboard right/up scaled by half extent), affine UV basis and
    /// tint+alpha — staged into the grow-only instance ring, so the
    /// vertex shader expands the static unit quad instead of the CPU
    /// uploading four corners + six indices per particle. Quads outside
    /// the bilinear model (`ParticleBillboardPack::CpuOnly`), or every
    /// quad when instancing is off, take the original CPU staging path
    /// with identical output, ordering and blending.
    pub fn set_particle_billboards(&mut self, quads: &[VanillaParticleQuad]) {
        self.particle_alphas.clear();
        self.particle_instance_scratch.clear();
        self.particle_instance_terrain.clear();
        self.particle_instances_capped += quads.len().saturating_sub(MAX_DYNAMIC_QUADS) as u64;
        if self.particle_instancing {
            let mut cpu_only = false;
            for quad in quads.iter().take(MAX_DYNAMIC_QUADS) {
                match pack_particle_billboard(quad) {
                    ParticleBillboardPack::Skip => {}
                    ParticleBillboardPack::Instanced(instance) => {
                        self.particle_instance_scratch.push(instance);
                        self.particle_instance_terrain.push(quad.is_terrain_sheet());
                    }
                    ParticleBillboardPack::CpuOnly => cpu_only = true,
                }
            }
            if !cpu_only {
                self.stage_billboard_scratch();
                return;
            }
            self.particle_cpu_fallbacks += 1;
            self.particle_instance_scratch.clear();
            self.particle_instance_terrain.clear();
        } else {
            self.particle_cpu_fallbacks += 1;
        }
        if let Some(r) = self.particle_instances.as_mut() {
            r.count = 0;
        }
        self.particle_vertex_scratch.clear();
        self.particle_index_scratch.clear();
        // Terrain-sheet quads lead the stream so one bind group covers each
        // contiguous run: vanilla draws that layer from the blocks atlas.
        self.particle_terrain_quads = 0;
        for pass in [true, false] {
            for quad in quads.iter().take(MAX_DYNAMIC_QUADS) {
                if quad.is_terrain_sheet() != pass || !quad.color.iter().all(|v| v.is_finite()) {
                    continue;
                }
                let u = [
                    quad.positions[1][0] - quad.positions[0][0],
                    quad.positions[1][1] - quad.positions[0][1],
                    quad.positions[1][2] - quad.positions[0][2],
                ];
                let v = [
                    quad.positions[3][0] - quad.positions[0][0],
                    quad.positions[3][1] - quad.positions[0][1],
                    quad.positions[3][2] - quad.positions[0][2],
                ];
                let n = [
                    u[1] * v[2] - u[2] * v[1],
                    u[2] * v[0] - u[0] * v[2],
                    u[0] * v[1] - u[1] * v[0],
                ];
                let length = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
                if !length.is_finite() || length <= f32::EPSILON {
                    continue;
                }
                let normal = n.map(|component| component / length);
                if append_dynamic_quad(
                    &mut self.particle_vertex_scratch,
                    &mut self.particle_index_scratch,
                    quad.positions,
                    normal,
                    quad.uv,
                    [quad.color[0], quad.color[1], quad.color[2]],
                ) {
                    self.particle_alphas.push(quad.color[3].clamp(0.0, 1.0));
                    if pass {
                        self.particle_terrain_quads += 1;
                    }
                }
            }
        }
        let (allocs, reuses) = stage_dynamic_geometry(
            &self.ctx,
            &mut self.particles,
            &self.particle_vertex_scratch,
            &self.particle_index_scratch,
        );
        self.dynamic_buffer_allocs += allocs;
        self.dynamic_ring_reuses += reuses;
    }

    /// Append Vanilla billboards alongside procedural effects in a retained
    /// staging buffer for `set_particle_billboards`.
    pub fn append_particle_world_billboards(
        &self,
        world: &VanillaParticleWorld,
        camera_right: [f32; 3],
        camera_up: [f32; 3],
        quads: &mut Vec<VanillaParticleQuad>,
    ) {
        let atlas = self.particle_atlas_frames.as_ref();
        let tick = self.atlas_animation_tick();
        world.append_billboard_quads_with_uvs(
            camera_right,
            camera_up,
            |id, age| particle_uv_rect(atlas, id, age, tick),
            quads,
        );
    }

    /// Convert the Vanilla particle simulation to camera-facing quads.
    ///
    /// The instanced branch packs each live particle's center +
    /// [`VanillaParticle::billboard_half_size`] ×
    /// [`VanillaParticleWorld::billboard_axes`] straight into
    /// [`ParticleInstance`] records — no intermediate
    /// `VanillaParticleQuad` expansion at all.
    pub fn set_particle_world(
        &mut self,
        world: &VanillaParticleWorld,
        camera_right: [f32; 3],
        camera_up: [f32; 3],
    ) {
        let atlas = self.particle_atlas_frames.as_ref();
        let tick = self.atlas_animation_tick();
        let uv_rect = |id, age| particle_uv_rect(atlas, id, age, tick);
        if self.particle_instancing {
            self.particle_alphas.clear();
            self.particle_instance_scratch.clear();
            self.particle_instance_terrain.clear();
            let (right, up) = VanillaParticleWorld::billboard_axes(camera_right, camera_up);
            let particles = world.particles();
            self.particle_instances_capped +=
                particles.len().saturating_sub(MAX_DYNAMIC_QUADS) as u64;
            for particle in particles.iter().take(MAX_DYNAMIC_QUADS) {
                let size = particle.billboard_half_size();
                let color = particle.color_at_age();
                if size <= 0.0
                    || !size.is_finite()
                    || !particle.pos.iter().all(|v| v.is_finite())
                    || !color.iter().all(|v| v.is_finite())
                {
                    continue;
                }
                let (sin, cos) = particle.billboard_roll_rad().sin_cos();
                let axis_u = std::array::from_fn(|i| size * (cos * right[i] + sin * up[i]));
                let axis_v = std::array::from_fn(|i| size * (-sin * right[i] + cos * up[i]));
                let [u0, v0, u1, v1] = uv_rect(
                    particle.kind.protocol_id().into(),
                    particle.normalized_age(),
                );
                self.particle_instance_scratch.push(ParticleInstance {
                    center: particle.pos,
                    axis_u,
                    axis_v,
                    uv_origin: [u0, v1],
                    uv_du: [u1 - u0, 0.0],
                    uv_dv: [0.0, v0 - v1],
                    color: color.map(|c| c.clamp(0.0, 1.0)),
                });
                self.particle_instance_terrain.push(particle.terrain.is_some());
            }
            self.stage_billboard_scratch();
        } else {
            let mut quads = Vec::with_capacity(world.len());
            self.append_particle_world_billboards(world, camera_right, camera_up, &mut quads);
            self.set_particle_billboards(&quads);
        }
    }

    /// Enable/disable the instanced billboard path (default: on when the
    /// device limits allow it — see `particle_instancing_supported`).
    /// `false` forces the CPU-staged quad path; output, ordering and
    /// blending are identical either way. Enabling on a device whose
    /// limits could not build the billboard pipeline is a no-op.
    pub fn set_particle_instancing_enabled(&mut self, enabled: bool) {
        self.particle_instancing = enabled && self.composite.billboard.is_some();
    }

    /// Finish an instanced `set_particle_*` call: park the CPU ring's
    /// draw count, upload the scratch into the billboard instance ring,
    /// and fold the ring stats into the shared dynamic-geometry counters.
    fn stage_billboard_scratch(&mut self) {
        if let Some(r) = self.particles.as_mut() {
            r.index_count = 0;
        }
        // Terrain-sheet instances lead the ring so `0..terrain` draws with the
        // blocks atlas and the rest with the particle sheet, which is the
        // layer split vanilla's `ParticleRenderType` makes.
        self.particle_terrain_instances = partition_terrain_instances(
            &mut self.particle_instance_scratch,
            &self.particle_instance_terrain,
        );
        self.particle_instance_uploads += self.particle_instance_scratch.len() as u64;
        let (allocs, reuses) = stage_particle_instances(
            &self.ctx,
            &mut self.particle_instances,
            &self.particle_instance_scratch,
        );
        self.dynamic_buffer_allocs += allocs;
        self.dynamic_ring_reuses += reuses;
    }

    /// The [`ParticleInstance`] records staged for the current frame —
    /// non-empty only on the instanced path (the CPU quad path leaves it
    /// cleared). Exposed for tests and diagnostics.
    pub fn staged_particle_instances(&self) -> &[ParticleInstance] {
        &self.particle_instance_scratch
    }

    /// Whether the instanced billboard path is currently active —
    /// `false` means `set_particle_*` calls stage CPU quads instead.
    pub fn particle_instancing_enabled(&self) -> bool {
        self.particle_instancing
    }

    /// Draw-uniform slots the particle stream takes this frame — one
    /// slot for a live instanced billboard draw, or one per staged quad
    /// on the CPU path.
    fn particle_draw_slots(&self) -> usize {
        if let Some(r) = self.particle_instances.as_ref() {
            if r.count > 0 {
                return 1;
            }
        }
        self.particle_alphas.len()
    }

    /// Build the composed-pass pipelines and shared uniforms. Group layout:
    /// `0` = terrain `frame_layout` (composite terrain) or frame-only
    /// (lit/instanced), `1` = dynamic-offset draw uniforms,
    /// `2` = environment + VFX light uniforms.
    fn build_composite(
        ctx: &GpuDevice,
        target_format: wgpu::TextureFormat,
        frame_layout: &wgpu::BindGroupLayout,
        frame_ubo: &wgpu::Buffer,
    ) -> CompositeGpu {
        let device = &ctx.device;
        let draw_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("composite-draw-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(
                        std::mem::size_of::<CompositeDrawUniforms>() as u64,
                    ),
                },
                count: None,
            }],
        });
        let env_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("composite-env-layout"),
            entries: &[
                uniform_entry(0),
                uniform_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                // Bindings 4-5 are visible to the vertex stage too: the
                // composed terrain shaders hoist the per-quad atlas
                // state/rect lookup into `terrain_vs`/`terrain_translucent_vs`.
                // Binding 4 elements are `SpriteFrame` pairs (32 B), not
                // bare rects — the layout min size must match the WGSL.
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(ATLAS_SPRITE_FRAME_BYTES),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(4),
                    },
                    count: None,
                },
                // Bindings 6-7 are the Vanilla 16x16 light map. Terrain
                // samples it in the vertex stage and interpolates the colour,
                // while shaped/lit paths may still use it in fragments.
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let lit_frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("lit-frame-layout"),
            entries: &[uniform_entry(0)],
        });
        // The receiver layout lives on `CompositeGpu` (not `ShadowGpu`)
        // so pack `gbuffers_*` sub-world pipelines can share the exact
        // layout object — a pack shader declaring group 3 then binds the
        // live `shadow.receiver_bg` with zero re-creation.
        let shadow_receiver_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("shadow-receiver-layout"),
                entries: &[
                    uniform_entry(0),
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Depth,
                            view_dimension: wgpu::TextureViewDimension::D2Array,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                        count: None,
                    },
                ],
            });
        let pack_lit_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pack-lit-layout"),
            bind_group_layouts: &[
                Some(&lit_frame_layout),
                Some(&draw_layout),
                Some(&env_layout),
                Some(&shadow_receiver_layout),
            ],
            immediate_size: 0,
        });

        let terrain_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("composite-terrain-layout"),
            bind_group_layouts: &[Some(frame_layout), Some(&draw_layout), Some(&env_layout)],
            immediate_size: 0,
        });
        let lit_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("composite-lit-layout"),
            bind_group_layouts: &[
                Some(&lit_frame_layout),
                Some(&draw_layout),
                Some(&env_layout),
            ],
            immediate_size: 0,
        });

        let terrain_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("composite-terrain"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(compact_terrain_wgsl(
                &terrain_wgsl(ctx.report.shader_f16),
                None,
            ))),
        });
        let terrain_region_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("composite-terrain-region"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(region_opaque_wgsl(
                &compact_terrain_wgsl(&terrain_wgsl(ctx.report.shader_f16), Some("terrain_vs")),
            ))),
        });
        let lit_source = lit_wgsl(ctx.report.shader_f16);
        let shaped_lit_source = shaped_cutout_lit_wgsl(&lit_source);
        let lit_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("composite-lit"),
            source: wgpu::ShaderSource::Wgsl(lit_source),
        });
        let shaped_lit_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("composite-lit-shaped-terrain"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(shaped_lit_source)),
        });

        let composite_pipeline =
            |label, layout, module, vs, fs, buffers, blend, depth_write, cull| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(layout),
                    vertex: wgpu::VertexState {
                        module,
                        entry_point: Some(vs),
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                        buffers,
                    },
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        cull_mode: cull,
                        ..wgpu::PrimitiveState::default()
                    },
                    depth_stencil: Some(depth_state(depth_write)),
                    multisample: wgpu::MultisampleState::default(),
                    fragment: Some(wgpu::FragmentState {
                        module,
                        entry_point: Some(fs),
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: target_format,
                            blend,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            };
        let terrain_buffers = [Some(TERRAIN_VERTEX_LAYOUT)];
        let lit_buffers = [Some(LIT_VERTEX_LAYOUT)];
        let instanced_buffers = [Some(LIT_VERTEX_LAYOUT), Some(PART_INSTANCE_LAYOUT)];
        let terrain_opaque_pipeline = composite_pipeline(
            "composite-terrain-opaque",
            &terrain_layout,
            &terrain_module,
            "terrain_vs",
            "terrain_fs",
            &terrain_buffers,
            None,
            true,
            Some(wgpu::Face::Back),
        );
        let terrain_region_pipeline = composite_pipeline(
            "composite-terrain-region",
            &terrain_layout,
            &terrain_region_module,
            "terrain_vs",
            "terrain_fs",
            &[Some(TERRAIN_VERTEX_LAYOUT)],
            None,
            true,
            Some(wgpu::Face::Back),
        );
        let terrain_alpha_pipeline = composite_pipeline(
            "composite-terrain-alpha",
            &terrain_layout,
            &terrain_module,
            "terrain_translucent_vs",
            "terrain_translucent_fs",
            &terrain_buffers,
            Some(ALPHA_BLEND),
            false,
            None,
        );
        let lit_pipeline = composite_pipeline(
            "composite-lit-opaque",
            &lit_layout,
            &lit_module,
            "lit_vs",
            "lit_fs",
            &lit_buffers,
            None,
            true,
            None,
        );
        let shaped_lit_pipeline = composite_pipeline(
            "composite-lit-shaped-terrain-opaque",
            &lit_layout,
            &shaped_lit_module,
            "lit_vs",
            "lit_fs",
            &lit_buffers,
            None,
            true,
            None,
        );
        let shaped_lit_alpha_pipeline = composite_pipeline(
            "composite-lit-shaped-terrain-alpha",
            &lit_layout,
            &shaped_lit_module,
            "lit_vs",
            "lit_fs",
            &lit_buffers,
            Some(ALPHA_BLEND),
            false,
            None,
        );
        let lit_alpha_pipeline = composite_pipeline(
            "composite-lit-alpha",
            &lit_layout,
            &lit_module,
            "lit_vs",
            "lit_fs",
            &lit_buffers,
            Some(ALPHA_BLEND),
            false,
            None,
        );
        let instanced_pipeline = composite_pipeline(
            "composite-instanced",
            &lit_layout,
            &lit_module,
            "inst_vs",
            "lit_fs",
            &instanced_buffers,
            None,
            true,
            None,
        );
        let billboard = if particle_instancing_supported(device) {
            let pipeline = composite_pipeline(
                "composite-billboard",
                &lit_layout,
                &lit_module,
                "billboard_vs",
                "lit_fs",
                &[Some(PARTICLE_QUAD_LAYOUT), Some(PARTICLE_INSTANCE_LAYOUT)],
                Some(ALPHA_BLEND),
                false,
                None,
            );
            let quad_vertices = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("particle-billboard-quad"),
                size: std::mem::size_of_val(&PARTICLE_BILLBOARD_CORNERS) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            ctx.queue.write_buffer(
                &quad_vertices,
                0,
                bytemuck::cast_slice(&PARTICLE_BILLBOARD_CORNERS),
            );
            let quad_indices = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("particle-billboard-quad-indices"),
                size: std::mem::size_of_val(&PARTICLE_BILLBOARD_INDICES) as u64,
                usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            ctx.queue.write_buffer(
                &quad_indices,
                0,
                bytemuck::cast_slice(&PARTICLE_BILLBOARD_INDICES),
            );
            Some(ParticleBillboardGpu {
                pipeline,
                quad_vertices,
                quad_indices,
            })
        } else {
            None
        };

        let lit_frame_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lit-frame-bind-group"),
            layout: &lit_frame_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: frame_ubo.as_entire_binding(),
            }],
        });
        let env_ubo = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("composite-env"),
            size: std::mem::size_of::<CompositeEnvUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let lights_ubo = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("composite-lights"),
            size: std::mem::size_of::<VfxLightsGpu>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let atlas_texture =
            create_srgb_color_texture(device, "block-atlas-white-fallback", 1, 1, 1);
        write_rgba8_subresource(
            &ctx.queue,
            atlas_texture.as_image_copy(),
            atlas_texture.size(),
            &[255; 4],
        );
        let atlas_rects = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("block-atlas-fallback-rect"),
            size: ATLAS_SPRITE_FRAME_BYTES,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        ctx.queue.write_buffer(
            &atlas_rects,
            0,
            bytemuck::cast_slice(&[[0.0f32, 0.0, 1.0, 1.0], [0.0; 4]]),
        );
        let state_sprites = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("block-atlas-empty-state-lookup"),
            size: 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        ctx.queue
            .write_buffer(&state_sprites, 0, bytemuck::bytes_of(&u32::MAX));
        let atlas = AtlasGpu {
            view: atlas_texture.create_view(&wgpu::TextureViewDescriptor::default()),
            sampler: device.create_sampler(&block_atlas_sampler()),
            texture: atlas_texture,
            rects: atlas_rects,
            state_sprites,
            state_sprite_indices: Vec::new(),
            sprite_indices: HashMap::new(),
            tiles: Vec::new(),
            animated: Vec::new(),
            anim_tick: None,
            uv_shrink: 0.0,
        };
        let lightmap_texture = create_linear_data_texture(
            device,
            "vanilla-lightmap",
            crate::lightmap::LIGHT_TEXTURE_LEN as u32,
            crate::lightmap::LIGHT_TEXTURE_LEN as u32,
            1,
        );
        write_rgba8_subresource(
            &ctx.queue,
            lightmap_texture.as_image_copy(),
            lightmap_texture.size(),
            &crate::lightmap::LightTexture::default().upload_bytes(),
        );
        let lightmap_view = lightmap_texture.create_view(&wgpu::TextureViewDescriptor::default());
        // `GL_NEAREST` + clamp like Vanilla's light map sampler: the terrain
        // vertex stages look up one texel per corner and interpolate the
        // colour, so the sampler must never blend two light levels.
        let lightmap_sampler = device.create_sampler(&vanilla_lightmap_sampler());
        let env_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("composite-env-bind-group"),
            layout: &env_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: env_ubo.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: lights_ubo.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&atlas.view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&atlas.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: atlas.rects.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: atlas.state_sprites.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(&lightmap_view),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::Sampler(&lightmap_sampler),
                },
            ],
        });
        let draw_capacity = u64::from(DRAW_UNIFORM_STRIDE) * 64;
        let draw_ubo = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("composite-draw-uniforms"),
            size: draw_capacity,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let draw_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("composite-draw-bind-group"),
            layout: &draw_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &draw_ubo,
                    offset: 0,
                    size: wgpu::BufferSize::new(u64::from(DRAW_UNIFORM_STRIDE)),
                }),
            }],
        });
        CompositeGpu {
            terrain_opaque_pipeline,
            terrain_region_pipeline,
            terrain_alpha_pipeline,
            lit_pipeline,
            shaped_lit_pipeline,
            shaped_lit_alpha_pipeline,
            lit_alpha_pipeline,
            instanced_pipeline,
            billboard,
            lit_frame_bg,
            lit_frame_layout,
            shadow_receiver_layout,
            pack_lit_layout,
            env_layout,
            draw_layout,
            draw_bg,
            draw_ubo,
            draw_capacity,
            frame_scratch: ComposedDrawScratch {
                draws: Vec::with_capacity(64),
                ..Default::default()
            },
            terrain_draw_scratch: Vec::with_capacity(64),
            env_ubo,
            lights_ubo,
            env_bg,
            atlas,
            lightmap_texture,
            lightmap_view,
            lightmap_sampler,
        }
    }

    fn build_terrain_pipeline(
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        target_format: wgpu::TextureFormat,
        translucent: bool,
    ) -> wgpu::RenderPipeline {
        let (source, label) = if translucent {
            (TERRAIN_TRANSLUCENT_WGSL, "terrain-translucent")
        } else {
            (TERRAIN_OPAQUE_WGSL, "terrain-opaque")
        };
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(label),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(compact_terrain_wgsl(source, None))),
        });
        let (vs_entry, fs_entry) = if translucent {
            ("terrain_translucent_vs", "terrain_translucent_fs")
        } else {
            ("terrain_opaque_vs", "terrain_opaque_fs")
        };
        Self::terrain_pipeline_from_module(
            device,
            layout,
            target_format,
            &module,
            (vs_entry, fs_entry),
            &[Some(TERRAIN_VERTEX_LAYOUT)],
            translucent,
            label,
        )
    }

    /// The simple-path region variant: `TERRAIN_OPAQUE_WGSL` with the
    /// section-in-region offset decode substituted in (same 12-byte
    /// compact [`TERRAIN_VERTEX_LAYOUT`] stream as the per-section path).
    fn build_terrain_region_pipeline(
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        target_format: wgpu::TextureFormat,
    ) -> wgpu::RenderPipeline {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("terrain-region-opaque"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(region_opaque_wgsl(
                &compact_terrain_wgsl(TERRAIN_OPAQUE_WGSL, Some("terrain_opaque_vs")),
            ))),
        });
        Self::terrain_pipeline_from_module(
            device,
            layout,
            target_format,
            &module,
            ("terrain_opaque_vs", "terrain_opaque_fs"),
            &[Some(TERRAIN_VERTEX_LAYOUT)],
            false,
            "terrain-region-opaque",
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn terrain_pipeline_from_module(
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        target_format: wgpu::TextureFormat,
        module: &wgpu::ShaderModule,
        (vs_entry, fs_entry): (&str, &str),
        buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
        translucent: bool,
        label: &str,
    ) -> wgpu::RenderPipeline {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some(vs_entry),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers,
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                // Solid opaque sections carry outward-facing winding, so
                // the rasterizer can drop back faces; cutout/translucent
                // geometry stays double-sided.
                cull_mode: (!translucent).then_some(wgpu::Face::Back),
                ..wgpu::PrimitiveState::default()
            },
            depth_stencil: Some(depth_state(!translucent)),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some(fs_entry),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: translucent.then_some(ALPHA_BLEND),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        })
    }

    /// One `wgpu::ErrorScope`-guarded pack pipeline build for the lit
    /// sub-world path, mirroring [`Self::terrain_pipeline_from_module`]
    /// but on the four-group [`CompositeGpu::pack_lit_layout`]: `None`
    /// on any device rejection (bad entry points, vertex-layout
    /// mismatch, unboundable resources) so the caller can fall back to
    /// the built-in `COMPOSITE_LIT_WGSL` pipelines.
    fn try_pack_lit_pipeline(
        &self,
        module: &wgpu::ShaderModule,
        (vs_entry, fs_entry): (&str, &str),
        buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
        blend: Option<wgpu::BlendState>,
        depth_write: bool,
        label: &str,
    ) -> Option<wgpu::RenderPipeline> {
        let scope = self
            .ctx
            .device
            .push_error_scope(wgpu::ErrorFilter::Validation);
        let pipeline = self
            .ctx
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&self.composite.pack_lit_layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some(vs_entry),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers,
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    // Lit sub-world geometry is double-sided — Create
                    // blades and contraption shells have no guaranteed
                    // outward winding.
                    cull_mode: None,
                    ..wgpu::PrimitiveState::default()
                },
                depth_stencil: Some(depth_state(depth_write)),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(fs_entry),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: self.target_format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            });
        match pollster::block_on(scope.pop()) {
            None => Some(pipeline),
            Some(_) => None,
        }
    }

    /// Offer `pack`'s `gbuffers_subworld`/`gbuffers_entities`-style
    /// passes to the device for the lit sub-world path: structural
    /// validation, module creation and the opaque/alpha/instanced
    /// pipeline builds each run inside a `wgpu::ErrorScope`. Accepted
    /// pipelines carry the composed frame's real environment —
    /// `CompositeEnvUniforms` sun/ambient/exposure/fog/depth-tint plus
    /// the atlas table — and, when the module binds group 3, the live
    /// shadow receiver (map resolution, cascade count, PCF taps, sun
    /// color) so Create cogwheels, water wheels and contraptions shade
    /// under the active shaderpack's sun/fog/exposure/shadow
    /// environment instead of the flat built-in. Every rejection falls
    /// back cleanly to `COMPOSITE_LIT_WGSL` (+ `shadow.lit_color`/
    /// `shadow.instanced_color` while cascades are active). Returns a
    /// `"; ..."` notice fragment for the caller's verdict line.
    fn install_pack_subworld_passes(&mut self, pack: &MeguWgslPack) -> String {
        self.pack_subworld = None;
        let mut last_rejection = String::new();
        for pass in &pack.passes {
            if pass.stage != PipelineStage::Gbuffers
                || pass.kind != PassKind::Graphics
                || !PACK_SUBWORLD_PASS_NAMES.contains(&pass.name.as_str())
            {
                continue;
            }
            let info = match validate_wgsl_module(
                &pass.wgsl_source,
                &[WgslStage::Vertex, WgslStage::Fragment],
            ) {
                Ok(info) => info,
                Err(err) => {
                    last_rejection = format!("{}: structural validation failed: {err}", pass.name);
                    continue;
                }
            };
            let vertex_eps: Vec<&str> = info
                .entry_points
                .iter()
                .filter(|(s, _)| *s == WgslStage::Vertex)
                .map(|(_, n)| n.as_str())
                .collect();
            let Some(fs_entry) = info
                .entry_points
                .iter()
                .find(|(s, _)| *s == WgslStage::Fragment)
                .map(|(_, n)| n.clone())
            else {
                last_rejection = format!("{}: no fragment entry point", pass.name);
                continue;
            };
            // `@group(3)` bindings require the live shadow receiver —
            // gate these pipelines to shadow-active frames.
            let needs_shadow = info.bindings.iter().any(|b| b.group >= 3);
            let scope = self
                .ctx
                .device
                .push_error_scope(wgpu::ErrorFilter::Validation);
            let module = self
                .ctx
                .device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("megu-pack-subworld"),
                    source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(pass.wgsl_source.as_str())),
                });
            if pollster::block_on(scope.pop()).is_some() {
                last_rejection = format!("{}: device rejected module", pass.name);
                continue;
            }
            let lit_buffers = [Some(LIT_VERTEX_LAYOUT)];
            let inst_buffers = [Some(LIT_VERTEX_LAYOUT), Some(PART_INSTANCE_LAYOUT)];
            // Convention: the first vertex entry shades whole
            // sub-worlds; a second vertex entry (when the module has
            // one) is the instanced variant. A single-entry module
            // serves both — the instance stream is just vertex data the
            // shader ignores.
            let mut lit = None;
            for vs in &vertex_eps {
                lit = self.try_pack_lit_pipeline(
                    &module,
                    (vs, &fs_entry),
                    &lit_buffers,
                    None,
                    true,
                    "megu-pack-lit",
                );
                if lit.is_some() {
                    break;
                }
            }
            let inst_eps: Vec<&str> = if vertex_eps.len() > 1 {
                vertex_eps[1..]
                    .iter()
                    .chain(vertex_eps[..1].iter())
                    .copied()
                    .collect()
            } else {
                vertex_eps.clone()
            };
            let mut instanced = None;
            for vs in &inst_eps {
                instanced = self.try_pack_lit_pipeline(
                    &module,
                    (vs, &fs_entry),
                    &inst_buffers,
                    None,
                    true,
                    "megu-pack-instanced",
                );
                if instanced.is_some() {
                    break;
                }
            }
            let mut lit_alpha = None;
            for vs in &vertex_eps {
                lit_alpha = self.try_pack_lit_pipeline(
                    &module,
                    (vs, &fs_entry),
                    &lit_buffers,
                    Some(ALPHA_BLEND),
                    false,
                    "megu-pack-lit-alpha",
                );
                if lit_alpha.is_some() {
                    break;
                }
            }
            if lit.is_some() || lit_alpha.is_some() || instanced.is_some() {
                let name = pass.name.clone();
                self.pack_subworld = Some(PackSubworldGpu {
                    pass_name: name.clone(),
                    lit,
                    lit_alpha,
                    instanced,
                    needs_shadow,
                });
                return format!("; pass {name:?} drives Create sub-worlds + kinetic parts");
            }
            last_rejection = format!("{}: device rejected every lit pipeline", pass.name);
        }
        if last_rejection.is_empty() {
            String::new()
        } else {
            format!("; sub-world passes kept built-in lit ({last_rejection})")
        }
    }

    /// The pack `gbuffers_*` pass currently driving Create sub-worlds,
    /// kinetic parts and entities (`gbuffers_subworld`,
    /// `gbuffers_entities`, ...), or `None` while the built-in
    /// `COMPOSITE_LIT_WGSL` pipelines draw them.
    pub fn pack_subworld_pass(&self) -> Option<&str> {
        self.pack_subworld.as_ref().map(|p| p.pass_name.as_str())
    }

    /// Offer a loaded [`MeguWgslPack`] to the real device: structural
    /// validation, then module compilation + a candidate terrain pipeline
    /// inside a `wgpu::ErrorScope`. Any rejection keeps the built-in
    /// pipeline and records a notice — this never crashes.
    pub fn apply_shaderpack(&mut self, pack: &MeguWgslPack) -> ShaderpackAttempt {
        if !pack.is_compatible() {
            let notice = format!(
                "shaderpack {:?} needs capabilities this GPU lacks: {}",
                pack.name,
                pack.compatibility.missing().join("; ")
            );
            self.shaderpack = ShaderpackAttempt::Fallback {
                notice: notice.clone(),
            };
            self.notice = Some(notice);
            return self.shaderpack.clone();
        }
        // Sub-world/entity passes install first: they share the lit
        // contract, and their names stay out of terrain candidacy below.
        let subworld_note = self.install_pack_subworld_passes(pack);
        // Try every gbuffers-stage graphics pass until one yields a pipeline
        // the device accepts with the packed-vertex layout. Pack sources are
        // authored against the 16-byte four-word vertex contract;
        // `compact_pack_terrain_wgsl` rewrites that input to the 12-byte
        // compact stream the terrain buffers now carry (unmatched modules
        // pass through and the device rejects them into fallback as before).
        let pack_layout = self
            .ctx
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("megu-pack-layout"),
                bind_group_layouts: &[Some(&self.frame_layout)],
                immediate_size: 0,
            });
        let mut compiled = 0usize;
        let mut last_rejection = String::new();
        for pass in &pack.passes {
            if pass.stage != PipelineStage::Gbuffers
                || pass.kind != PassKind::Graphics
                || PACK_SUBWORLD_PASS_NAMES.contains(&pass.name.as_str())
            {
                continue;
            }
            let wgsl = compact_pack_terrain_wgsl(&pass.wgsl_source);
            let info = match validate_wgsl_module(&wgsl, &[WgslStage::Vertex, WgslStage::Fragment])
            {
                Ok(info) => info,
                Err(err) => {
                    last_rejection = format!("{}: structural validation failed: {err}", pass.name);
                    continue;
                }
            };
            let scope = self
                .ctx
                .device
                .push_error_scope(wgpu::ErrorFilter::Validation);
            let module = self
                .ctx
                .device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("megu-wgsl-pack"),
                    source: wgpu::ShaderSource::Wgsl(Cow::Owned(wgsl)),
                });
            // The pack's own entry-point names drive the pipeline.
            let name_of = |stage| {
                info.entry_points
                    .iter()
                    .find(|(s, _)| *s == stage)
                    .map(|(_, n)| n.clone())
            };
            let candidate = name_of(WgslStage::Vertex)
                .zip(name_of(WgslStage::Fragment))
                .map(|(vs, fs)| {
                    Self::terrain_pipeline_from_module(
                        &self.ctx.device,
                        &pack_layout,
                        self.target_format,
                        &module,
                        (&vs, &fs),
                        &[Some(TERRAIN_VERTEX_LAYOUT)],
                        false,
                        "megu-pack-terrain",
                    )
                });
            let error = pollster::block_on(scope.pop());
            match (error, candidate) {
                (None, Some(pipeline)) => {
                    compiled += 1;
                    self.terrain_pipeline = pipeline;
                    let attempt = ShaderpackAttempt::Active {
                        terrain_pass: pass.name.clone(),
                        modules_compiled: compiled,
                    };
                    self.shaderpack = attempt.clone();
                    self.notice = Some(format!(
                        "shaderpack {:?} active: pass {:?} drives the terrain \
                         pipeline{subworld_note}",
                        pack.name, pass.name
                    ));
                    return attempt;
                }
                (Some(err), _) => {
                    last_rejection = format!("{}: device rejected module: {err}", pass.name);
                }
                (None, None) => {
                    last_rejection = format!(
                        "{}: has vertex+fragment stages but no usable entry points",
                        pass.name
                    );
                }
            }
        }
        let notice = if last_rejection.is_empty() {
            format!(
                "shaderpack {:?} has no gbuffers graphics pass; built-in terrain \
                 kept{subworld_note}",
                pack.name
            )
        } else {
            format!(
                "shaderpack {:?} fell back to built-in terrain \
                 ({last_rejection}){subworld_note}",
                pack.name
            )
        };
        self.shaderpack = ShaderpackAttempt::Fallback {
            notice: notice.clone(),
        };
        self.notice = Some(notice);
        self.shaderpack.clone()
    }

    /// Load + offer `--shader-pack <path>`: opens the source, detects the
    /// Megu WGSL manifest, validates against the real shader caps, then runs
    /// the device hook. Non-Megu packs and unreadable paths degrade to a
    /// notice, never a crash.
    pub fn load_shaderpack(&mut self, path: &Path) -> ShaderpackAttempt {
        let attempt = (|| -> Result<ShaderpackAttempt, String> {
            let source = ShaderPackSource::open(path)
                .map_err(|e| format!("cannot open shaderpack {}: {e}", path.display()))?;
            if !is_megu_wgsl_pack(&source) {
                return Err(format!(
                    "{} is not a Megu native WGSL pack (no megu-shader.toml); built-in \
                     terrain kept",
                    path.display()
                ));
            }
            let pack = megu_client_mesh::load_megu_wgsl_pack(&source, &self.ctx.report.shader_caps)
                .map_err(|e| format!("cannot load {}: {e}", path.display()))?;
            Ok(self.apply_shaderpack(&pack))
        })();
        match attempt {
            Ok(attempt) => attempt,
            Err(notice) => {
                self.shaderpack = ShaderpackAttempt::Fallback {
                    notice: notice.clone(),
                };
                self.notice = Some(notice);
                self.shaderpack.clone()
            }
        }
    }

    /// Set the live brightness/exposure multiplier.
    pub fn set_gamma_pct(&mut self, gamma_pct: u16) {
        self.gamma_pct = gamma_pct.clamp(50, 200);
    }

    /// Toggle per-vertex ambient occlusion for subsequent section uploads.
    /// Existing section meshes are re-dirtied by the owning live session.
    pub fn set_smooth_lighting(&mut self, enabled: bool) {
        self.smooth_lighting = enabled;
    }

    /// Store the Settings -> Video lighting toggles. `prepare_shadow`
    /// packs them into the shared shadow uniform's `camera_forward.w`
    /// lane every frame, so flipping either switch gates the
    /// `MEGU_TERRAIN_LIT_WGSL` comfort roll-off and indirect bounce on
    /// the next encoded frame. A mid-frame call patches the already
    /// built frame state so the toggle never waits a frame.
    pub fn set_lighting_comfort_flags(
        &mut self,
        comfort_exposure: bool,
        indirect_light_bounce: bool,
    ) {
        self.comfort_exposure = comfort_exposure;
        self.indirect_light_bounce = indirect_light_bounce;
        if let Some(stable) = self.frame_stable_shadow.as_mut() {
            apply_lighting_feature_flags(
                &mut stable.uniforms,
                comfort_exposure,
                indirect_light_bounce,
            );
        }
    }

    /// Store the Settings -> Shaders `night_sky` toggle: `prepare_shadow`
    /// zeroes `celestial_params.x` on the frame's stable uniform block
    /// every encode, so the dome's star field turns off on the next
    /// frame while sun/moon keep their celestial lanes. A mid-frame call
    /// patches the already built frame state so the toggle never waits.
    pub fn set_night_sky(&mut self, enabled: bool) {
        self.night_sky_enabled = enabled;
        if let Some(stable) = self.frame_stable_shadow.as_mut() {
            if !enabled {
                stable.uniforms.celestial_params[0] = 0.0;
            }
        }
    }

    /// Return to the built-in shader path after a shaderpack toggle-off.
    pub fn disable_shaderpack(&mut self) {
        self.pack_subworld = None;
        self.shaderpack = ShaderpackAttempt::Fallback {
            notice: "built-in terrain pipeline".to_owned(),
        };
        self.notice = None;
    }

    /// Upload a meshed scene: quads -> real `megu_client_mesh` packed
    /// vertices -> GPU vertex/index buffers.
    pub fn upload_scene(&mut self, scene: &DemoScene) -> Result<(), RendererError> {
        let opaque_verts = pack_quads_to_vertices(&scene.opaque_quads)
            .map_err(|e| RendererError::PackFailed(e.to_string()))?;
        let translucent_verts = pack_quads_to_vertices(&scene.translucent_quads)
            .map_err(|e| RendererError::PackFailed(e.to_string()))?;
        let opaque_idx = build_index_buffer(&scene.opaque_quads);
        let translucent_idx = build_index_buffer(&scene.translucent_quads);

        let buffers = TerrainBuffers {
            opaque_index_count: opaque_idx.len() as u32,
            translucent_index_count: translucent_idx.len() as u32,
            opaque_vertices: self.compact_vertex_buffer("opaque-verts", &opaque_verts),
            opaque_indices: index_buffer(
                &self.ctx.device,
                &self.ctx.queue,
                "opaque-idx",
                &opaque_idx,
            ),
            translucent_vertices: self
                .compact_vertex_buffer("translucent-verts", &translucent_verts),
            translucent_indices: index_buffer(
                &self.ctx.device,
                &self.ctx.queue,
                "translucent-idx",
                &translucent_idx,
            ),
            cutout_indices: self.empty_index_buffer.clone(),
            cutout_index_count: 0,
            water_vertices: self.empty_vertex_buffer.clone(),
            water_indices: self.empty_index_buffer.clone(),
            water_index_count: 0,
        };
        self.scene = Some(buffers);
        self.scene_revision += 1;
        self.set_section_origin(scene.section_origin);
        self.shadow_cache.invalidate();
        Ok(())
    }

    /// Remove both shaped-terrain draw entries for one section.
    fn remove_shaped_terrain_section(&mut self, coord: SectionCoord) {
        self.shaped_terrain_bank
            .remove(shaped_terrain_entry_id(coord, false));
        self.shaped_terrain_bank
            .remove(shaped_terrain_entry_id(coord, true));
        self.shaped_terrain_revisions.remove(&coord);
    }

    /// Mirror one section's official baked faces plus unrepresentable legacy
    /// quads into the shaped-terrain bank. Conversion and upload are strictly
    /// revision gated: unchanged sections cost one hash lookup, while a mesh
    /// or atlas replacement rebuilds only this section's two small entries.
    fn sync_shaped_terrain_section(&mut self, world: &WorldState, coord: SectionCoord) {
        let use_external = self
            .external_sections
            .get(&coord)
            .is_some_and(|_| external_section_valid(world, coord));
        let revision = if use_external {
            self.external_sections
                .get(&coord)
                .map(|external| external.content_epoch)
        } else {
            world.section_mesh_revision(coord).filter(|_| {
                world.packed_mesh(coord).is_some() || world.released_mesh_meta(coord).is_some()
            })
        };
        let Some(revision) = revision else {
            self.remove_shaped_terrain_section(coord);
            return;
        };
        let key = (
            revision,
            self.atlas_epoch,
            // The baked face shade carries the dimension's
            // `constantAmbientLight` row, so a dimension switch must
            // rebuild the section even when the mesh revision is unchanged.
            crate::lightmap::dimension_constant_ambient_light(self.world_env_dimension_kind),
        );
        if self.shaped_terrain_revisions.get(&coord) == Some(&key) {
            return;
        }

        let constant_ambient_light = key.2;
        let mut geometry = ShapedTerrainGeometry::default();
        let sprite_indices = &self.composite.atlas.sprite_indices;
        let state_sprites = &self.composite.atlas.state_sprite_indices;
        let uv_shrink = self.composite.atlas.uv_shrink;
        if use_external {
            if let Some(faces) = self.external_baked_sections.get(&coord).cloned() {
                for face in faces.iter() {
                    append_baked_face(
                        &mut geometry,
                        face,
                        |texture| sprite_index_of(sprite_indices, texture),
                        uv_shrink,
                        constant_ambient_light,
                    );
                }
            }
            if let Some(quads) = self.external_unpacked_sections.get(&coord).cloned() {
                for quad in quads.iter() {
                    append_unpacked_quad(
                        &mut geometry,
                        quad,
                        |state, direction| {
                            state_sprites
                                .get(state as usize * Direction::ALL.len() + direction as usize)
                                .copied()
                                .unwrap_or(NO_FACE_SPRITE)
                        },
                        constant_ambient_light,
                    );
                }
            }
        } else {
            if let Some(faces) = world.baked_terrain_faces(coord) {
                for face in faces {
                    append_baked_face(
                        &mut geometry,
                        face,
                        |texture| sprite_index_of(sprite_indices, texture),
                        uv_shrink,
                        constant_ambient_light,
                    );
                }
            }
            if let Some(quads) = world.unpacked_terrain_quads(coord) {
                for quad in quads {
                    append_unpacked_quad(
                        &mut geometry,
                        quad,
                        |state, direction| {
                            state_sprites
                                .get(state as usize * Direction::ALL.len() + direction as usize)
                                .copied()
                                .unwrap_or(NO_FACE_SPRITE)
                        },
                        constant_ambient_light,
                    );
                }
            }
        }

        let opaque_id = shaped_terrain_entry_id(coord, false);
        let translucent_id = shaped_terrain_entry_id(coord, true);
        let transform = shaped_section_transform(coord);
        if geometry.opaque_indices.is_empty() {
            self.shaped_terrain_bank.remove(opaque_id);
        } else {
            let mut entry = SubWorldRenderEntry::new(
                opaque_id,
                transform,
                std::mem::take(&mut geometry.opaque_vertices),
                std::mem::take(&mut geometry.opaque_indices),
            );
            entry.alpha = 1.0;
            entry.protrusion_margin = 1.0;
            self.shaped_terrain_bank.upsert(entry);
            self.shaped_terrain_uploads += 1;
        }
        if geometry.translucent_indices.is_empty() {
            self.shaped_terrain_bank.remove(translucent_id);
        } else {
            let mut entry = SubWorldRenderEntry::new(
                translucent_id,
                transform,
                std::mem::take(&mut geometry.translucent_vertices),
                std::mem::take(&mut geometry.translucent_indices),
            );
            entry.alpha = 0.72;
            entry.protrusion_margin = 1.0;
            self.shaped_terrain_bank.upsert(entry);
            self.shaped_terrain_uploads += 1;
        }
        if geometry.is_empty() {
            // Empty shaped geometry still records the revision: the next
            // section mesh with the same content must not pay conversion
            // again just because it produced no replacement faces.
        }
        self.shaped_terrain_revisions.insert(coord, key);
    }

    /// Shaped-terrain GPU entry count (test/diagnostic surface).
    pub fn shaped_terrain_gpu_entry_count(&self) -> usize {
        self.shaped_terrain_gpu.entry_count()
    }

    /// CPU-side shaped entry count before the GPU sync drops dirty flags.
    pub fn shaped_terrain_entry_count(&self) -> usize {
        self.shaped_terrain_bank.len()
    }

    /// Total explicit shaped-terrain vertices currently staged in the CPU
    /// bank (baked-model faces plus unrepresentable legacy quads).
    pub fn shaped_terrain_vertex_count(&self) -> usize {
        self.shaped_terrain_bank
            .entries()
            .map(|entry| entry.vertices.len())
            .sum()
    }

    /// Sync [`Self::external_sections`] from a live session's
    /// `external_sections_rev` + delta stream — the zero-clone path that
    /// replaces the old per-frame `BTreeMap::clone_from`. Steady frames
    /// (no external-mesh completion/removal since the last call) return
    /// after a single revision compare; dirty frames clone only the
    /// touched coords via [`apply_external_sections_delta`]. A fresh
    /// renderer mirrors the full map exactly once, then tracks deltas.
    pub fn sync_external_sections_from(&mut self, live: &mut LiveSession) {
        self.draw_textured_cloud_deck = live.uses_textured_cloud_deck();
        if self.external_sections_rev == Some(live.external_sections_rev) {
            self.external_section_sync_skips += 1;
            return;
        }
        if self.external_sections_rev.is_none() {
            // First attach — also every device loss / surface re-create:
            // sections whose CPU payloads were released post-upload can't
            // mirror, so the session re-dirties them for the mesh lanes.
            live.requeue_cpu_released_sections();
            // First attach: the delta stream predates this renderer —
            // mirror the map wholesale and discard pending events.
            self.external_sections.clone_from(&live.external_sections);
            self.external_baked_sections
                .clone_from(&live.baked_sections);
            self.external_unpacked_sections
                .clone_from(&live.unpacked_sections);
            live.discard_external_sections_delta();
            self.external_section_full_syncs += 1;
        } else if let Some(delta) = live.take_external_sections_delta() {
            apply_external_sections_delta(
                &mut self.external_sections,
                &delta,
                &live.external_sections,
            );
            if delta.cleared {
                self.external_baked_sections.clear();
                self.external_unpacked_sections.clear();
            }
            for coord in &delta.removals {
                self.external_baked_sections.remove(coord);
                self.external_unpacked_sections.remove(coord);
            }
            for coord in &delta.upserts {
                if let Some(faces) = live.baked_sections.get(coord) {
                    self.external_baked_sections
                        .insert(*coord, Arc::clone(faces));
                } else {
                    self.external_baked_sections.remove(coord);
                }
                if let Some(quads) = live.unpacked_sections.get(coord) {
                    self.external_unpacked_sections
                        .insert(*coord, Arc::clone(quads));
                } else {
                    self.external_unpacked_sections.remove(coord);
                }
            }
            self.external_section_delta_syncs += 1;
        }
        self.external_sections_rev = Some(live.external_sections_rev);
    }

    /// Reconcile the resident section set with `world` and queue changed
    /// sections for upload. GPU buffer creation is deferred to the render
    /// loop's [`ChunkUploadBudget`]-gated drain so a chunk burst spreads
    /// across frames instead of spiking one submit. Also refreshes the
    /// visibility-graph snapshot the composed pass culls with — this
    /// method only runs on terrain-dirty frames, so the collect stays off
    /// the steady-state render path. Returns the number of sections whose
    /// queued mesh data changed.
    pub fn update_live_terrain(&mut self, world: &WorldState) -> usize {
        let mut scheduled = 0;
        let mut removed: Vec<(SectionCoord, Option<[i32; 3]>)> = Vec::new();
        // Externally-meshed sections (off-thread/priority-0 lanes) stay
        // resident and pending-uploaded while the world holds their voxels
        // but has not published its own packed mesh yet; unload or world
        // publish retires them like any other missing coord.
        self.external_sections
            .retain(|coord, _| external_section_valid(world, *coord));
        let mut water_dropped = 0usize;
        self.live_sections.retain(|coord, section| {
            let keep = world.packed_mesh(*coord).is_some()
                || world.released_mesh_meta(*coord).is_some()
                || self.external_sections.contains_key(coord);
            if !keep {
                water_dropped += usize::from(section.terrain.water_index_count > 0);
                removed.push((*coord, section.arena));
            }
            keep
        });
        self.water_sections = self.water_sections.saturating_sub(water_dropped);
        self.pending_uploads.retain(|coord, _| {
            world.packed_mesh(*coord).is_some()
                || world.released_mesh_meta(*coord).is_some()
                || self.external_sections.contains_key(coord)
        });
        self.section_graphs.clear();
        self.section_graphs.extend(world.section_graphs());
        // The render-metadata mirror shares the graphs' domain — every
        // loaded section gets its build-measured protrusion/non-axis
        // facts (or nothing while its first mesh is unbuilt).
        self.section_render_meta.clear();
        self.section_render_meta.extend(
            self.section_graphs
                .keys()
                .filter_map(|&coord| world.section_render_meta(coord).map(|meta| (coord, meta))),
        );
        // Order-independent stamp of the mirrored graph set — a graph-only
        // world change must still invalidate the composed-frame cull cache.
        let graphs_stamp = self.compute_graphs_stamp();
        let removed_any = !removed.is_empty();
        for (coord, origin) in removed {
            if let Some(origin) = origin {
                if let Some(arena) = self.region_arenas.get_mut(&origin) {
                    arena.remove(coord);
                }
            }
            self.section_render_meta.remove(&coord);
            self.invalidate_hiz();
        }
        let grace = self.transfer_budget.idle_slab_reclaim_frames;
        self.region_arenas
            .retain(|_, arena| !arena.slots.is_empty() || arena.empty_frames < grace);
        for (coord, packed) in world.packed_meshes() {
            self.sync_shaped_terrain_section(world, coord);
            let order = world.translucent_order(coord).unwrap_or(&[]);
            scheduled += usize::from(self.queue_live_section_upload(world, coord, packed, order));
        }
        let externals: Vec<(SectionCoord, ExternalSectionMesh)> = self
            .external_sections
            .iter()
            .map(|(coord, ext)| (*coord, ext.clone()))
            .collect();
        for (coord, external) in &externals {
            self.sync_shaped_terrain_section(world, *coord);
            scheduled += usize::from(self.queue_external_section_upload(*coord, external));
        }
        if scheduled > 0 {
            self.shadow_cache.invalidate();
        }
        if scheduled > 0 || removed_any || graphs_stamp != self.cull_graphs_stamp {
            self.cull_world_revision += 1;
            self.cull_graphs_stamp = graphs_stamp;
        }
        scheduled
    }

    /// Order-independent stamp of the mirrored `section_graphs` set —
    /// a graph-only world change still invalidates the cull cache.
    fn compute_graphs_stamp(&self) -> u64 {
        self.section_graphs.keys().fold(0u64, |stamp, &coord| {
            stamp.wrapping_add(graph_key_stamp(coord))
        })
    }

    /// Remove one coord from the `section_graphs` mirror, folding its
    /// key contribution out of `cull_graphs_stamp` — the incremental
    /// counterpart of [`Self::compute_graphs_stamp`], so dirty-frame
    /// refreshes never re-scan the whole map.
    fn section_graph_remove(&mut self, coord: SectionCoord) {
        if self.section_graphs.remove(&coord).is_some() {
            self.cull_graphs_stamp = self.cull_graphs_stamp.wrapping_sub(graph_key_stamp(coord));
        }
    }

    /// Queue `coord` for upload when its world data differs from both the
    /// pending queue entry and the resident copy. Shared by the full
    /// reconcile and the O(1) dirty-coordinate path; returns whether a new
    /// payload was queued (and speculatively submitted to the worker pool).
    fn queue_live_section_upload(
        &mut self,
        world: &WorldState,
        coord: SectionCoord,
        packed: &[PackedVertex],
        order: &[u32],
    ) -> bool {
        let packed_digest = world
            .packed_mesh_digest(coord)
            .expect("packed mesh digest accompanies every packed section");
        let order_digest = translucent_order_digest(order);
        let up_to_date = match self.pending_uploads.get(&coord) {
            Some(pending) => pending.matches(packed, packed_digest, order),
            None => self.live_sections.get(&coord).is_some_and(|existing| {
                existing.matches_upload(packed_digest, packed.len(), order_digest, order.len())
            }),
        };
        if up_to_date {
            return false;
        }
        let packed: Arc<[PackedVertex]> = packed.into();
        let order: Arc<[u32]> = order.into();
        let buckets = world.direction_buckets(coord);
        self.pending_uploads.insert(
            coord,
            PendingSectionUpload::new(packed.clone(), packed_digest, order.clone(), buckets),
        );
        self.push_upload_ring(coord);
        // Speculative geometry build off the render thread: the drain
        // prefers this result when the worker finishes before the
        // budget admits the section; a full queue falls back inline.
        if self.mesh_pool.try_submit(MeshJob::SectionGeometry {
            coord,
            packed,
            order,
            buckets,
            fluid_surface: self.fluid_surface,
        }) {
            self.bg_mesh_jobs_submitted += 1;
        }
        true
    }

    /// Queue an [`ExternalSectionMesh`] payload for upload — the
    /// externally-meshed analogue of [`Self::queue_live_section_upload`].
    /// Same dedup semantics: skipped when the pending queue or the
    /// resident section already holds this exact payload. An entry whose
    /// CPU payload was released after its upload (`cpu_released`) is
    /// already GPU-resident by definition and is never requeued.
    fn queue_external_section_upload(
        &mut self,
        coord: SectionCoord,
        external: &ExternalSectionMesh,
    ) -> bool {
        if external.cpu_released {
            return false;
        }
        let up_to_date = match self.pending_uploads.get(&coord) {
            Some(pending) => pending.matches(&external.packed, external.digest, &external.order),
            None => self.live_sections.get(&coord).is_some_and(|existing| {
                existing.matches_upload(
                    external.digest,
                    external.packed_quads as usize * 4,
                    external.order_digest,
                    external.order_len as usize,
                )
            }),
        };
        if up_to_date {
            return false;
        }
        self.pending_uploads.insert(
            coord,
            PendingSectionUpload::new(
                external.packed.clone(),
                external.digest,
                external.order.clone(),
                external.buckets,
            ),
        );
        self.push_upload_ring(coord);
        // Same speculative geometry prefetch the world path submits —
        // the external stream feeds `section_geometry` identically.
        if self.mesh_pool.try_submit(MeshJob::SectionGeometry {
            coord,
            packed: external.packed.clone(),
            order: external.order.clone(),
            buckets: external.buckets,
            fluid_surface: self.fluid_surface,
        }) {
            self.bg_mesh_jobs_submitted += 1;
        }
        true
    }

    /// O(1) dirty-coordinate reconcile: the live session marks candidate
    /// sections per play event (column events mark the column and its
    /// four lateral neighbors, block edits mark the section and its six
    /// face neighbors — supersets of every coord `MeshCache` can
    /// invalidate), and this pass touches exactly that set. `order_sweep`
    /// additionally compares resident translucent orders — the
    /// camera-driven re-sort can reorder sections outside the marked set.
    /// Same queueing and revision semantics as the full reconcile; steady
    /// frames with an empty set and no sweep cost one branch.
    pub fn update_live_terrain_tracked(
        &mut self,
        world: &WorldState,
        dirty: &BTreeSet<SectionCoord>,
        order_sweep: bool,
    ) -> usize {
        if dirty.is_empty() && !order_sweep {
            return 0;
        }
        let mut scheduled = 0;
        let mut removed_any = false;
        for &coord in dirty {
            self.sync_shaped_terrain_section(world, coord);
            match world.packed_mesh(coord) {
                None if self.external_sections.contains_key(&coord)
                    && external_section_valid(world, coord) =>
                {
                    // Externally-meshed section still authoritative —
                    // the event that marked it dirty may already be
                    // reflected in the lane's payload.
                    let external = self.external_sections[&coord].clone();
                    scheduled += usize::from(self.queue_external_section_upload(coord, &external));
                }
                None if world.released_mesh_meta(coord).is_some() => {
                    // The world released this section's CPU copy after
                    // its upload — the resident GPU copy stays
                    // authoritative; only the camera re-sort may have
                    // moved the translucent order since.
                    let order = world.translucent_order(coord).unwrap_or(&[]);
                    self.refresh_resident_translucent_order(coord, order);
                }
                None => {
                    self.external_sections.remove(&coord);
                    self.pending_uploads.remove(&coord);
                    self.completed_geometry.remove(&coord);
                    self.section_render_meta.remove(&coord);
                    if let Some(section) = self.live_sections.remove(&coord) {
                        removed_any = true;
                        self.water_sections = self
                            .water_sections
                            .saturating_sub(usize::from(section.terrain.water_index_count > 0));
                        if let Some(origin) = section.arena {
                            if let Some(arena) = self.region_arenas.get_mut(&origin) {
                                arena.remove(coord);
                            }
                        }
                        self.invalidate_hiz();
                    }
                    self.section_graph_remove(coord);
                }
                Some(packed) => {
                    if let Some(external) = self.external_sections.get(&coord).cloned() {
                        // The session's external entry is only present
                        // while it is fresher than the world payload —
                        // queue it over the stale world mesh.
                        scheduled +=
                            usize::from(self.queue_external_section_upload(coord, &external));
                    } else {
                        let order = world.translucent_order(coord).unwrap_or(&[]);
                        scheduled += usize::from(
                            self.queue_live_section_upload(world, coord, packed, order),
                        );
                    }
                }
            }
        }
        // The camera-driven translucent re-sort can rewrite orders for
        // sections no event marked; sweep residents cheaply (opaque-only
        // sections have empty orders and skip on length alone). Resident
        // sections retain a tail stream, so a changed order rewrites the
        // translucent/water buffers in place instead of re-uploading the
        // whole section.
        if order_sweep {
            let mut stale: Vec<SectionCoord> = Vec::new();
            for (coord, section) in self.live_sections.iter() {
                if dirty.contains(coord) || self.external_sections.contains_key(coord) {
                    continue;
                }
                let order = world.translucent_order(*coord).unwrap_or(&[]);
                if section.order_digest != translucent_order_digest(order)
                    || section.order_len as usize != order.len()
                {
                    stale.push(*coord);
                }
            }
            for coord in stale {
                let order = world.translucent_order(coord).unwrap_or(&[]);
                if self.refresh_resident_translucent_order(coord, order) {
                    continue;
                }
                // The retained tail could not rebuild the streams — fall
                // back to a full re-upload while the world publishes one.
                let Some(packed) = world.packed_mesh(coord) else {
                    if self.external_sections.contains_key(&coord)
                        && external_section_valid(world, coord)
                    {
                        // No world-side order exists for external payloads;
                        // the lane's order is already the freshest.
                        continue;
                    }
                    self.external_sections.remove(&coord);
                    self.section_render_meta.remove(&coord);
                    if let Some(section) = self.live_sections.remove(&coord) {
                        removed_any = true;
                        self.water_sections = self
                            .water_sections
                            .saturating_sub(usize::from(section.terrain.water_index_count > 0));
                        if let Some(origin) = section.arena {
                            if let Some(arena) = self.region_arenas.get_mut(&origin) {
                                arena.remove(coord);
                            }
                        }
                        self.invalidate_hiz();
                    }
                    self.section_graph_remove(coord);
                    continue;
                };
                scheduled +=
                    usize::from(self.queue_live_section_upload(world, coord, packed, order));
            }
        }
        if !dirty.is_empty() || removed_any {
            let grace = self.transfer_budget.idle_slab_reclaim_frames;
            self.region_arenas
                .retain(|_, arena| !arena.slots.is_empty() || arena.empty_frames < grace);
            // Incremental mirror refresh: the dirty set already covers
            // every coord whose visibility node could have changed (the
            // world only writes `visibility` under the same events that
            // mark the coord dirty), so only those entries are
            // re-synced — the old code dropped and re-hashed the whole
            // 26k–101k-entry map on every dirty frame. `cull_graphs_stamp`
            // is maintained by delta (`section_graph_remove` /
            // `graph_key_stamp`) so this stays O(dirty), not O(map).
            if !dirty.is_empty() {
                for &coord in dirty {
                    self.section_graph_remove(coord);
                }
                for (coord, graph) in world.section_graphs() {
                    if !dirty.contains(&coord) {
                        continue;
                    }
                    if self.section_graphs.insert(coord, graph).is_none() {
                        self.cull_graphs_stamp =
                            self.cull_graphs_stamp.wrapping_add(graph_key_stamp(coord));
                    }
                    // Same O(dirty) refresh for the render-metadata mirror.
                    match world.section_render_meta(coord) {
                        Some(meta) => self.section_render_meta.insert(coord, meta),
                        None => self.section_render_meta.remove(&coord),
                    };
                }
                self.section_graph_partial_syncs += 1;
            }
        }
        if scheduled > 0 {
            self.shadow_cache.invalidate();
        }
        if scheduled > 0 || removed_any || !dirty.is_empty() || order_sweep {
            self.cull_world_revision += 1;
        }
        scheduled
    }

    /// Build the GPU buffers, section uniform and bind group for one
    /// section and make it resident, replacing any previous upload for
    /// `coord`. When the world published [`DirectionBuckets`] and the
    /// region-arena path is enabled, the opaque stream is repacked into
    /// the containing 8x4x8 [`RegionArena`] instead of per-section
    /// buffers; translucent geometry and the section uniform stay
    /// per-section either way.
    fn install_live_section(
        &mut self,
        coord: SectionCoord,
        packed: &[PackedVertex],
        packed_digest: u64,
        order: &[u32],
        buckets: Option<DirectionBuckets>,
    ) {
        let origin = [
            coord.0 as f32 * 16.0,
            coord.1 as f32 * 16.0,
            coord.2 as f32 * 16.0,
        ];
        let geometry = section_geometry(packed, order, origin, self.fluid_surface);
        let opaque_bucket_ranges = buckets.map(|b| compute_opaque_bucket_ranges(packed, b));
        self.install_live_section_geometry(
            coord,
            packed,
            packed_digest,
            translucent_order_digest(order),
            order.len() as u32,
            buckets,
            opaque_bucket_ranges,
            geometry,
        );
    }

    /// The install body shared by the inline path and worker-built
    /// geometry results. `packed`/`order` are only borrowed — after the
    /// buffers land, residency keeps digests, the Hi-Z occluder stream
    /// and the translucent tail instead of the full CPU copy.
    #[allow(clippy::too_many_arguments)]
    fn install_live_section_geometry(
        &mut self,
        coord: SectionCoord,
        packed: &[PackedVertex],
        packed_digest: u64,
        order_digest: u64,
        order_len: u32,
        buckets: Option<DirectionBuckets>,
        opaque_bucket_ranges: Option<[(u32, u32); DIRECTION_BUCKETS]>,
        mut geometry: LiveSectionGeometry,
    ) {
        // Retire the previous residency first: a re-upload may switch a
        // section between the arena and per-section storage.
        if let Some(origin) = self
            .live_sections
            .get(&coord)
            .and_then(|section| section.arena)
        {
            if let Some(arena) = self.region_arenas.get_mut(&origin) {
                arena.remove(coord);
            }
        }
        let opaque_index_total = geometry.opaque_indices.len() as u32;
        // Pre-upload diagonal rotation: flip-marked quads become
        // canonical `[0,1,2,0,2,3]` draws, so every opaque quad —
        // arena-resident or per-section — indexes the one shared static
        // index buffer positionally.
        rotate_opaque_quads_for_shared_index(&mut geometry.opaque);
        let arena_origin = (self.arena_enabled && opaque_index_total > 0 && buckets.is_some())
            .then(|| {
                let origin = RenderRegions::origin_of(coord);
                let ranges = opaque_bucket_ranges.unwrap_or([(0, 0); DIRECTION_BUCKETS]);
                let section_word = region_section_word(origin, coord);
                if !self.region_arenas.contains_key(&origin) {
                    let arena = RegionArena::new(
                        &self.ctx.device,
                        &self.ctx.queue,
                        &self.frame_layout,
                        &self.frame_ubo,
                        origin,
                    );
                    self.region_arenas.insert(origin, arena);
                }
                if let Some(arena) = self.region_arenas.get_mut(&origin) {
                    // The 12-byte compact stream serializes straight into
                    // the staged partial write — no CPU vertex copy is
                    // retained per section.
                    self.compact_unrepresentable_quads +=
                        arena.insert(coord, &geometry.opaque, section_word, ranges);
                    self.cpu_opaque_bytes_freed +=
                        (geometry.opaque.len() * std::mem::size_of::<PackedVertex>()) as u64;
                }
                origin
            });
        let (opaque_vertices, opaque_indices, opaque_index_count) = if arena_origin.is_some() {
            (
                self.empty_vertex_buffer.clone(),
                self.empty_index_buffer.clone(),
                0,
            )
        } else {
            // Per-section opaque draws share the global canonical index
            // buffer too — the local index stream was byte-identical to
            // the shared pattern, so only the vertex buffer stays
            // per-section and the index slot keeps the dummy handle
            // (draw sites bind `self.shared_quad_index_buffer` live so a
            // growth realloc never leaves a stale slice bound).
            (
                self.compact_vertex_buffer("live-opaque-verts", &geometry.opaque),
                self.empty_index_buffer.clone(),
                opaque_index_total,
            )
        };
        // Opaque-only sections share the empty translucent buffers and —
        // when the arena already owns their opaque stream — the shared
        // dummy bind group too, so an opaque-only section costs zero
        // `create_buffer`/`create_bind_group` calls.
        let translucent_index_count = geometry.translucent_indices.len() as u32;
        let (translucent_vertices, translucent_indices) = if translucent_index_count == 0 {
            (
                self.empty_vertex_buffer.clone(),
                self.empty_index_buffer.clone(),
            )
        } else {
            (
                self.compact_vertex_buffer("live-translucent-verts", &geometry.translucent),
                index_buffer(
                    &self.ctx.device,
                    &self.ctx.queue,
                    "live-translucent-indices",
                    &geometry.translucent_indices,
                ),
            )
        };
        let cutout_index_count = geometry.cutout_indices.len() as u32;
        let cutout_indices = if cutout_index_count == 0 || arena_origin.is_some() {
            // Arena-resident opaque streams keep section-local indices
            // meaningless — cutout shadow draws stay per-section only.
            self.empty_index_buffer.clone()
        } else {
            index_buffer(
                &self.ctx.device,
                &self.ctx.queue,
                "live-cutout-indices",
                &geometry.cutout_indices,
            )
        };
        let water_index_count = geometry.water_indices.len() as u32;
        let (water_vertices, water_indices) = if water_index_count == 0 {
            (
                self.empty_vertex_buffer.clone(),
                self.empty_index_buffer.clone(),
            )
        } else {
            (
                typed_vertex_buffer(
                    &self.ctx.device,
                    &self.ctx.queue,
                    "live-water-verts",
                    &geometry.water,
                ),
                index_buffer(
                    &self.ctx.device,
                    &self.ctx.queue,
                    "live-water-indices",
                    &geometry.water_indices,
                ),
            )
        };
        let terrain = TerrainBuffers {
            opaque_index_count,
            translucent_index_count,
            opaque_vertices,
            opaque_indices,
            translucent_vertices,
            translucent_indices,
            cutout_indices,
            cutout_index_count: if arena_origin.is_some() {
                0
            } else {
                cutout_index_count
            },
            water_vertices,
            water_indices,
            water_index_count,
        };
        let shared_group =
            translucent_index_count == 0 && (arena_origin.is_some() || opaque_index_total == 0);
        let (uniform, bind_group) = if shared_group {
            (
                self.empty_section_uniform.clone(),
                self.empty_bind_group.clone(),
            )
        } else {
            let uniform = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("live-section-uniform"),
                size: std::mem::size_of::<SectionUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let section_uniform = SectionUniforms {
                origin: [
                    coord.0 as f32 * 16.0,
                    coord.1 as f32 * 16.0,
                    coord.2 as f32 * 16.0,
                ],
                _pad0: 0.0,
                biome_tint: self.biome_tint,
                biome_tint_strength: self.biome_tint_strength,
                origin_i: [coord.0 * 16, coord.1 * 16, coord.2 * 16],
                _pad_origin_i: 0,
            };
            self.ctx
                .queue
                .write_buffer(&uniform, 0, bytemuck::bytes_of(&section_uniform));
            let bind_group = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("live-section-bind-group"),
                    layout: &self.frame_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.frame_ubo.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: uniform.as_entire_binding(),
                        },
                    ],
                });
            (uniform, bind_group)
        };
        // Post-upload retention: the full packed mesh + order leave the
        // CPU; what stays is exactly what later passes need — digests for
        // dedup/sweep, the positions-only occluder stream for Hi-Z, and
        // the translucent tail for order-only rebuilds.
        let (hiz_positions, hiz_ranges) = build_hiz_stream(packed, buckets);
        let (tail, tail_indices) = build_translucent_tail(packed);
        if let Some(old) = self.live_sections.insert(
            coord,
            LiveTerrainSection {
                packed_digest,
                packed_quads: (packed.len() / 4) as u32,
                order_digest,
                order_len,
                hiz_positions: hiz_positions.into(),
                hiz_ranges,
                tail: tail.into(),
                tail_indices: tail_indices.into(),
                terrain,
                opaque_index_total,
                opaque_bucket_ranges,
                arena: arena_origin,
                _uniform: uniform,
                bind_group,
            },
        ) {
            // Re-upload of a resident coord: fold the displaced
            // section's water contribution back out before crediting
            // the new one below.
            self.water_sections = self
                .water_sections
                .saturating_sub(usize::from(old.terrain.water_index_count > 0));
        }
        self.water_sections += usize::from(water_index_count > 0);
        // Telemetry: bytes the resident set would have pinned before the
        // CPU-lifetime drop — full packed mesh + order per section.
        self.cpu_mesh_bytes_freed += (std::mem::size_of_val(packed)
            + order_len as usize * std::mem::size_of::<u32>())
            as u64;
        // The renderer-side external mirror no longer needs its CPU copy
        // either once this upload is resident; the session's own copy is
        // released via `take_uploaded_section_coords` downstream.
        if let Some(external) = self.external_sections.get_mut(&coord) {
            self.cpu_mesh_bytes_freed += external.release_cpu_payload() as u64;
        }
        // Occluders changed: the installed pyramid (if any) is stale.
        self.invalidate_hiz();
        self.cull_world_revision += 1;
        self.uploaded_section_coords.push(coord);
    }

    /// Rewrite a resident section's translucent + water streams for a
    /// new camera sort order, using only the retained tail. The streams
    /// are order-invariant in size, so `write_buffer` replaces their
    /// bytes under the same buffer objects; a tail that cannot rebuild
    /// (missing section, no tail) returns `false` and the caller falls
    /// back to a full re-upload.
    fn refresh_resident_translucent_order(&mut self, coord: SectionCoord, order: &[u32]) -> bool {
        let Some(section) = self.live_sections.get(&coord) else {
            return false;
        };
        let origin = [
            coord.0 as f32 * 16.0,
            coord.1 as f32 * 16.0,
            coord.2 as f32 * 16.0,
        ];
        let Some(streams) = reorder_tail_streams(
            &section.tail,
            &section.tail_indices,
            order,
            origin,
            self.fluid_surface,
        ) else {
            return false;
        };
        let translucent_count = streams.translucent_indices.len() as u32;
        let water_count = streams.water_indices.len() as u32;
        if translucent_count != section.terrain.translucent_index_count
            || water_count != section.terrain.water_index_count
        {
            return false;
        }
        self.translucent_order_rewrites += 1;
        let mut bytes = std::mem::take(&mut self.compact_vertex_bytes);
        self.compact_unrepresentable_quads += stage_compact_verts_with_smooth_lighting(
            &mut bytes,
            &streams.translucent,
            self.smooth_lighting,
        );
        let section = self
            .live_sections
            .get_mut(&coord)
            .expect("section checked above");
        let queue = &self.ctx.queue;
        if translucent_count != 0 {
            queue.write_buffer(&section.terrain.translucent_vertices, 0, &bytes);
            queue.write_buffer(
                &section.terrain.translucent_indices,
                0,
                bytemuck::cast_slice(&streams.translucent_indices),
            );
        }
        if water_count != 0 {
            queue.write_buffer(
                &section.terrain.water_vertices,
                0,
                bytemuck::cast_slice(&streams.water),
            );
            queue.write_buffer(
                &section.terrain.water_indices,
                0,
                bytemuck::cast_slice(&streams.water_indices),
            );
        }
        section.order_digest = translucent_order_digest(order);
        section.order_len = order.len() as u32;
        self.compact_vertex_bytes = bytes;
        self.cull_world_revision += 1;
        self.shadow_cache.invalidate();
        true
    }

    /// Coords whose latest mesh finished the VRAM upload this session —
    /// drained by the window loop so `WorldState` can release the matching
    /// CPU copies (`release_uploaded_section_cpu_copies`).
    pub fn take_uploaded_section_coords(&mut self) -> Vec<SectionCoord> {
        std::mem::take(&mut self.uploaded_section_coords)
    }

    /// Serialize `verts` into the 12-byte `CompactVoxelVertex` stream and
    /// upload it as a vertex buffer, reusing `compact_vertex_bytes`
    /// scratch — steady-state uploads allocate nothing for staging.
    /// Unrepresentable quads land as degenerate zeros and accumulate in
    /// [`Self::compact_unrepresentable_quads`].
    fn compact_vertex_buffer(&mut self, label: &str, verts: &[PackedVertex]) -> wgpu::Buffer {
        let mut bytes = std::mem::take(&mut self.compact_vertex_bytes);
        self.compact_unrepresentable_quads +=
            stage_compact_verts_with_smooth_lighting(&mut bytes, verts, self.smooth_lighting);
        let buffer = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: (bytes.len() as u64).max(16),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        if !bytes.is_empty() {
            self.ctx.queue.write_buffer(&buffer, 0, &bytes);
        }
        self.compact_vertex_bytes = bytes;
        buffer
    }

    /// CPU mesh bytes the renderer still retains: per-section Hi-Z
    /// occluder words + translucent tails (what later passes actually
    /// read), pending-upload payloads, and unreleased external copies.
    /// The post-upload drop's verification surface — after installs
    /// finish this holds only the minimal retained streams.
    pub fn retained_cpu_mesh_bytes(&self) -> u64 {
        let vertex = std::mem::size_of::<PackedVertex>();
        let mut bytes = 0u64;
        for section in self.live_sections.values() {
            bytes += (section.hiz_positions.len() * 4
                + section.tail.len() * vertex
                + section.tail_indices.len() * 4) as u64;
        }
        for pending in self.pending_uploads.values() {
            bytes += (pending.packed.len() * vertex + pending.order.len() * 4) as u64;
        }
        for done in self.completed_geometry.values() {
            bytes += (done.packed.len() * vertex) as u64;
        }
        for external in self.external_sections.values() {
            bytes += (external.packed.len() * vertex + external.order.len() * 4) as u64;
        }
        for section in &self.hiz_splat_scratch {
            bytes += (section.positions.len() * 4) as u64;
        }
        bytes
    }

    /// Drop the worker-built pyramid when terrain residency shifts; an
    /// embedder-installed pyramid (no `hiz_source_vp`) is the caller's
    /// responsibility and stays.
    fn invalidate_hiz(&mut self) {
        if self.hiz_source_vp.is_some() {
            self.hiz_pyramid = None;
            self.hiz_source_vp = None;
            self.hiz_revision += 1;
        }
        self.hiz_dirty = true;
    }

    /// Pull finished worker results: geometry completions are parked for
    /// the pending-upload drain, Hi-Z pyramids install directly.
    fn drain_mesh_results(&mut self) {
        let results = &mut self.mesh_result_scratch;
        self.mesh_pool.drain(|result| results.push(result));
        for result in results.drain(..) {
            match result {
                MeshResult::SectionMesh { built } => {
                    // The session's own pool drains `SectionMesh` through
                    // its revision-checked lane; this pool only receives
                    // SectionGeometry/HiZDepth work, so a stray result can
                    // only mean it bypassed the lane's stale check — drop.
                    let _ = built;
                }
                MeshResult::SectionGeometry {
                    coord,
                    packed,
                    geometry,
                    opaque_bucket_ranges,
                    fluid_surface,
                } => {
                    self.bg_mesh_jobs_completed += 1;
                    self.completed_geometry.insert(
                        coord,
                        CompletedSectionGeometry {
                            packed,
                            geometry,
                            opaque_bucket_ranges,
                            fluid_surface,
                        },
                    );
                }
                MeshResult::HiZDepth {
                    view_proj,
                    pyramid,
                    sections,
                } => {
                    // The worker drained the list during quad extraction —
                    // recycle the emptied buffer as the next job's scratch
                    // when it carries more capacity than what's parked.
                    if sections.capacity() > self.hiz_splat_scratch.capacity() {
                        self.hiz_splat_scratch = sections;
                        self.hiz_splat_recycled += 1;
                    }
                    // `hiz_dirty` means residency moved after the job was
                    // submitted — its pyramid may still hold occluders that
                    // no longer exist, so drop it and let the next frame
                    // rebuild from current sections.
                    if let (Some(pyramid), false, false) =
                        (pyramid, self.hiz_manual, self.hiz_dirty)
                    {
                        self.hiz_pyramid = Some(pyramid);
                        self.hiz_source_vp = Some(view_proj);
                        self.hiz_frames_updated += 1;
                        self.hiz_revision += 1;
                    }
                }
            }
        }
        // Drop completions whose pending upload was superseded (a newer
        // packed payload re-queued the section).
        let pending = &self.pending_uploads;
        self.completed_geometry.retain(|coord, done| {
            pending
                .get(coord)
                .is_some_and(|p| Arc::ptr_eq(&p.packed, &done.packed))
        });
    }

    /// Queue the next Hi-Z splat job over this frame's drawn opaque
    /// quads (`self.cull_result` supplies the skip set). Skipped while an
    /// embedder-installed pyramid is active or the installed pyramid
    /// already matches this view and residency.
    ///
    /// Motion gate: when the pyramid is stale for this view, a resplat
    /// only queues if the camera moved by more than
    /// [`HIZ_RESPLAT_EPSILON`] (per-element L∞ on `view_proj`) since the
    /// last submitted job, or [`HIZ_RESPLAT_CADENCE`] frames have passed
    /// — sub-texel jitter keeps the existing pyramid instead of paying a
    /// full-section splat every frame.
    fn submit_hiz_job(&mut self, view_proj: &Mat4, camera_position: [f32; 3]) {
        if self.hiz_manual {
            return;
        }
        if !self.hiz_dirty
            && self
                .hiz_source_vp
                .is_some_and(|source| source == *view_proj)
        {
            return;
        }
        let view_moved = self.hiz_submit_vp.is_none_or(|submitted| {
            view_proj
                .iter()
                .flatten()
                .zip(submitted.iter().flatten())
                .any(|(a, b)| (a - b).abs() > HIZ_RESPLAT_EPSILON)
        });
        if !self.hiz_dirty && !view_moved && self.hiz_submit_age < HIZ_RESPLAT_CADENCE {
            self.hiz_submit_age += 1;
            self.hiz_resplat_skips += 1;
            return;
        }
        // Retained scratch: `mem::take` moves the capacity into the job;
        // the worker drains the list and returns it in the result, so
        // steady frames never reallocate the splat section vector.
        let mut sections = std::mem::take(&mut self.hiz_splat_scratch);
        sections.clear();
        for (coord, section) in &self.live_sections {
            if self.cull_result.contains(coord) || section.opaque_index_total == 0 {
                continue;
            }
            let min = [
                coord.0 as f32 * EDGE as f32,
                coord.1 as f32 * EDGE as f32,
                coord.2 as f32 * EDGE as f32,
            ];
            sections.push(HiZSplatSection {
                origin: min,
                positions: section.hiz_positions.clone(),
                bucket_ranges: section.hiz_ranges,
                draw_mask: section_draw_mask(
                    *coord,
                    camera_position,
                    section_protrusion(&self.section_render_meta, *coord),
                ),
            });
        }
        if self.mesh_pool.try_submit(MeshJob::HiZDepth {
            view_proj: *view_proj,
            sections,
        }) {
            self.hiz_dirty = false;
            self.hiz_submit_vp = Some(*view_proj);
            self.hiz_submit_age = 0;
        }
        // A saturated queue drops the job and its buffer with it — the
        // scratch simply reallocates on the next frame's submission.
    }

    /// Grow the shared quad index buffer past the largest referenced
    /// extent (arena high-water marks and non-arena sections' index
    /// counts). The contents are the pure [`QUAD_INDEX_PATTERN`] stream,
    /// so growth is one geometric re-create + pattern upload. Returns
    /// whether the buffer was replaced (recorded bundles referencing it
    /// must re-record).
    fn ensure_shared_quad_index_capacity(&mut self) -> bool {
        let mut needed = self
            .live_sections
            .values()
            .map(|section| section.opaque_index_total)
            .max()
            .unwrap_or(0);
        for arena in self.region_arenas.values() {
            needed = needed.max(arena.index_extent());
        }
        if needed <= self.shared_quad_index_capacity {
            return false;
        }
        let quads = needed.div_ceil(6).next_power_of_two().max(64);
        let capacity = quads * 6;
        let buffer = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shared-quad-indices"),
            size: u64::from(capacity) * 4,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.ctx.queue.write_buffer(
            &buffer,
            0,
            bytemuck::cast_slice(&quad_index_pattern(capacity)),
        );
        self.shared_quad_index_buffer = buffer;
        self.shared_quad_index_capacity = capacity;
        true
    }

    /// Write dirty region-arena vertex streams to their GPU buffers
    /// through the persistent staging ring, under this frame's DMA byte
    /// cap. Runs at the upload boundary so the render pass reads
    /// immutable arena state. Staged inserts land as slot-range DMA
    /// copies — counted in `region_partial_uploads` and
    /// `staging_ring_uploads`. Also ticks the idle-slab reclaim clock:
    /// an arena empty for `idle_slab_reclaim_frames` retires its
    /// buffers, and the shared index buffer grows to cover whatever
    /// committed.
    fn flush_region_arenas(&mut self) {
        let mut replaced = false;
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("region-arena-flush"),
            });
        let mut dma_remaining = self.transfer_budget.frame_dma_cap_bytes;
        let slab = self.transfer_budget.arena_slab_bytes as usize;
        // One encoder spans every staged copy below: slots used by an
        // unsubmitted copy stay out of rotation until the submit.
        let mut any_partial = false;
        self.staging_ring.begin_batch();
        for arena in self.region_arenas.values_mut() {
            let (partial, buffers_replaced) = arena.flush_gpu(
                &self.ctx.device,
                &self.ctx.queue,
                &mut encoder,
                &mut self.staging_ring,
                &mut dma_remaining,
                slab,
            );
            self.region_partial_uploads += u64::from(partial);
            any_partial |= partial > 0;
            replaced |= buffers_replaced;
        }
        self.ctx.queue.submit([encoder.finish()]);
        self.staging_ring_uploads = self.staging_ring.staging_ring_uploads;
        self.staging_ring_allocs = self.staging_ring.staging_ring_allocs;
        self.staging_ring_dma_defers = self.staging_ring.staging_ring_dma_defers;
        // Idle-slab reclaim: an arena whose slots all left keeps its
        // buffers for the grace period (a chunk re-entering the region
        // then reuses them), then retires.
        let grace = self.transfer_budget.idle_slab_reclaim_frames;
        for arena in self.region_arenas.values_mut() {
            if arena.slots.is_empty() {
                arena.empty_frames += 1;
            } else {
                arena.empty_frames = 0;
            }
        }
        self.region_arenas
            .retain(|_, arena| !arena.slots.is_empty() || arena.empty_frames < grace);
        if self.ensure_shared_quad_index_capacity() {
            replaced = true;
        }
        if replaced || any_partial {
            // Either a retired arena buffer was replaced or a pending slot
            // finished staging onto the GPU — bump the residency revision so
            // render bundles and the GPU-indirect pack cache observe it.
            self.cull_world_revision += 1;
        }
    }

    /// Enable/disable the shared region-arena opaque path; `false` keeps
    /// per-section opaque buffers (still bucket-culled when ranges
    /// exist). Sections already installed keep their storage — the flag
    /// applies to new installs.
    pub fn set_region_arena_enabled(&mut self, enabled: bool) {
        self.arena_enabled = enabled;
    }

    /// Per-rendered-frame upload boundary: measure the frame interval for
    /// the budget's adaptive controller, open a fresh
    /// [`ChunkUploadBudget`] frame, adapt the per-frame cap to the windowed
    /// P95, then drain queued section uploads through it. Runs once per
    /// composed or plain world pass.
    fn begin_render_upload_frame(&mut self) {
        self.drain_mesh_results();
        let now = Instant::now();
        if let Some(last) = self.last_render_instant.replace(now) {
            let ms = now.duration_since(last).as_secs_f64() * 1_000.0;
            if ms.is_finite() && ms > 0.0 {
                self.upload_frame_ms.push_back(ms);
                while self.upload_frame_ms.len() > UPLOAD_P95_WINDOW {
                    self.upload_frame_ms.pop_front();
                }
            }
        }
        self.upload_budget.begin_frame();
        if self.upload_frame_ms.is_empty() {
            // No measured interval yet — `adapt(0)` reads as "no
            // evidence of stress" and lets the adaptive cap regrow.
            self.upload_budget.adapt(0.0);
        } else {
            // The counted live feedback edge: real measured frame P95.
            let p95_ms = self.upload_frame_p95_us() / 1_000.0;
            self.observe_frame_p95_ms(p95_ms);
        }
        self.drain_pending_uploads();
        self.flush_region_arenas();
    }

    /// Windowed P95 of recent rendered-frame intervals, in microseconds —
    /// the input [`ChunkUploadBudget::adapt`] expects. `0.0` on an empty
    /// window reads as "no evidence of stress" and lets the cap regrow.
    /// The selection buffer is retained (`upload_p95_scratch`) — this runs on
    /// every rendered frame.
    fn upload_frame_p95_us(&mut self) -> f64 {
        if self.upload_frame_ms.is_empty() {
            return 0.0;
        }
        let samples = &mut self.upload_p95_scratch;
        samples.clear();
        samples.extend(self.upload_frame_ms.iter().copied());
        let rank = (samples.len() * 95).div_ceil(100) - 1;
        let (_, p95, _) = samples.select_nth_unstable_by(rank, f64::total_cmp);
        *p95 * 1_000.0
    }

    /// The last player world position reported through
    /// [`Self::set_player_position`]; the upload drain's Priority-0 path
    /// admits sections within one section (16 m) of it ahead of the
    /// budget.
    pub fn set_player_position(&mut self, position: [f32; 3]) {
        self.player_position = position;
    }

    /// The ring priority for one queued coord: a proximity score — the
    /// nearer a section sits to the player the earlier its bytes stage.
    /// Saturates at `u32::MAX` for the player's own cell and decays by
    /// squared section distance, so equal-distance ties keep FIFO order.
    fn upload_priority(&self, coord: SectionCoord) -> u32 {
        let player_section = SectionCoord(
            (self.player_position[0] / 16.0).floor() as i32,
            (self.player_position[1] / 16.0).floor() as i32,
            (self.player_position[2] / 16.0).floor() as i32,
        );
        let d2 = (i64::from(coord.0 - player_section.0)).pow(2)
            + (i64::from(coord.1 - player_section.1)).pow(2)
            + (i64::from(coord.2 - player_section.2)).pow(2);
        u32::MAX.saturating_sub(u32::try_from(d2.min(i64::from(u32::MAX))).unwrap_or(u32::MAX))
    }

    /// Mirror one freshly-queued `pending_uploads` entry into the
    /// byte-pacing ring — requeues generation-bump the stale entry so a
    /// rebuilt payload never drains twice.
    fn push_upload_ring(&mut self, coord: SectionCoord) {
        let bytes = self.pending_uploads[&coord].upload_bytes;
        let key = SectionKey {
            dim: DimIndex::OVERWORLD,
            cx: coord.0,
            sy: coord.1,
            cz: coord.2,
        };
        let priority = self.upload_priority(coord);
        self.upload_ring.push(priority, bytes, key, ());
    }

    /// Admit queued section uploads through the open [`ChunkUploadBudget`]
    /// frame and install the ones that fit; the rest stay queued for later
    /// frames. Priority-0 first: sections within one section (16 m) of the
    /// player bypass the budget and install immediately — a near edit
    /// must swap its slot atomically this frame, never X-ray-flicker
    /// behind a far upload. The remainder drains through
    /// [`FramePacingUploadRing`]'s proximity-ordered, per-frame
    /// byte-paced walk. Returns the number installed this frame.
    fn drain_pending_uploads(&mut self) -> usize {
        if self.pending_uploads.is_empty() {
            return 0;
        }
        let mut admitted = 0;
        let player_section = SectionCoord(
            (self.player_position[0] / 16.0).floor() as i32,
            (self.player_position[1] / 16.0).floor() as i32,
            (self.player_position[2] / 16.0).floor() as i32,
        );
        let near = |coord: &SectionCoord| {
            (coord.0 - player_section.0).abs() <= 1
                && (coord.1 - player_section.1).abs() <= 1
                && (coord.2 - player_section.2).abs() <= 1
        };
        // Priority-0 is the *edit* guarantee: a section that is already
        // resident and within 16 m of the player bypasses the budget so
        // its slot swaps atomically this frame (no X-ray flicker). New
        // installs — even near ones — still flow through the per-frame
        // budget so a chunk burst cannot stall the render thread.
        let mut coords = std::mem::take(&mut self.upload_drain_scratch);
        coords.clear();
        for coord in self.pending_uploads.keys() {
            if near(coord) && self.live_sections.contains_key(coord) {
                coords.push(*coord);
            }
        }
        for coord in coords.drain(..) {
            if let Some(pending) = self.pending_uploads.remove(&coord) {
                self.admitted_uploads += 1;
                self.install_pending_upload(coord, pending);
                admitted += 1;
            }
        }
        self.upload_drain_scratch = coords;
        // Non-P0: the ring orders candidates by proximity score and caps
        // the bytes this frame may stage; `ChunkUploadBudget` still gates
        // each admission on the live dual (bytes + µs) allowance. Entries
        // the budget rejects go back onto the ring for a later frame;
        // ring entries whose pending payload was dropped elsewhere
        // (reconcile retain, P0 install) drain once and self-heal.
        let mut ring_out = std::mem::take(&mut self.upload_ring_scratch);
        ring_out.clear();
        let budget_bytes = self.upload_budget.remaining_bytes();
        self.upload_ring
            .drain_frame_budget(budget_bytes, &mut ring_out);
        for (key, ()) in ring_out.drain(..) {
            let coord = SectionCoord(key.cx, key.sy, key.cz);
            let Some(pending) = self.pending_uploads.get(&coord) else {
                continue;
            };
            let (bytes, cost_us) = (pending.upload_bytes, pending.cost_us);
            if !self.upload_budget.try_schedule(bytes, cost_us) {
                self.deferred_uploads += 1;
                self.upload_ring
                    .push(self.upload_priority(coord), bytes, key, ());
                continue;
            }
            let pending = self
                .pending_uploads
                .remove(&coord)
                .expect("pending checked");
            self.admitted_uploads += 1;
            self.install_pending_upload(coord, pending);
            admitted += 1;
        }
        self.upload_ring_scratch = ring_out;
        if admitted > 0 {
            self.shadow_cache.invalidate();
        }
        admitted
    }

    /// Install one admitted pending upload — the shared tail of both
    /// drain passes. Prefers the worker-built geometry when it is still
    /// for this exact packed payload; otherwise converts inline.
    fn install_pending_upload(&mut self, coord: SectionCoord, pending: PendingSectionUpload) {
        let fluid_surface = self.fluid_surface;
        let completed = self.completed_geometry.remove(&coord).filter(|done| {
            Arc::ptr_eq(&done.packed, &pending.packed) && done.fluid_surface == fluid_surface
        });
        match completed {
            Some(done) => self.install_live_section_geometry(
                coord,
                &pending.packed,
                pending.packed_digest,
                translucent_order_digest(&pending.order),
                pending.order.len() as u32,
                pending.buckets,
                done.opaque_bucket_ranges,
                done.geometry,
            ),
            None => self.install_live_section(
                coord,
                &pending.packed,
                pending.packed_digest,
                &pending.order,
                pending.buckets,
            ),
        }
    }

    /// Refresh `self.cull_result`: sections the composed pass will skip
    /// this frame — the [`GraphCuller`]'s frustum+occlusion result for
    /// graph-covered coords, the plain six-plane frustum test for coords
    /// the world never published a visibility graph for, and — when a Hi-Z
    /// pyramid is installed — the conservative depth test on top of both.
    /// Only sections with drawable indices are considered.
    ///
    /// §4 F3: identical `(camera_section, view_proj bits, world revision,
    /// hiz revision)` inputs replay the cached result in ~0 µs
    /// (`cull_cache_hits += 1`); a miss refills the retained
    /// `cull_result` verdict bits instead of allocating
    /// fresh `HashSet`s every frame.
    fn cull_live_sections(&mut self, view_proj: &Mat4, camera_position: [f32; 3], focal_y_px: f32) {
        let camera_section = SectionCoord(
            (camera_position[0] / EDGE as f32).floor() as i32,
            (camera_position[1] / EDGE as f32).floor() as i32,
            (camera_position[2] / EDGE as f32).floor() as i32,
        );
        let mut view_proj_bits = [0u32; 16];
        for (dst, src) in view_proj_bits.iter_mut().zip(view_proj.iter().flatten()) {
            *dst = src.to_bits();
        }
        let key = CullCacheKey {
            camera_section: (camera_section.0, camera_section.1, camera_section.2),
            view_proj_bits,
            focal_y_bits: focal_y_px.to_bits(),
            world_revision: self.cull_world_revision,
            hiz_revision: self.hiz_revision,
        };
        if self.cull_cache_key == Some(key) {
            self.cull_cache_hits += 1;
            self.hiz_culled_sections += self.cull_hiz_count;
            self.subpixel_culled_sections += self.cull_subpixel_count;
            return;
        }
        // Miss: refill the retained verdict table (steady frames keep its
        // capacity, so the recompute allocates nothing).
        let mut culled = std::mem::take(&mut self.cull_result);
        culled.bits.clear();
        culled.len = 0;
        let mut hiz_culled = 0u64;
        let mut subpixel_culled = 0u64;
        if self.live_sections.is_empty() {
            culled.index_of.clear();
        }
        if !self.live_sections.is_empty() {
            let planes = frustum_planes_from_view_proj(view_proj);
            // One zero-alloc portal BFS per flood over the mirrored
            // visibility set (`bfs_scratch`/`bfs_out` keep their
            // allocations). Coords absent from the snapshot (mesh-only
            // worlds) are treated as unreachable. The BFS's fail-closed
            // protrusion scan additionally reveals any section whose
            // declared `max_protrusion_blocks` can bridge into visible
            // space — an overhanging model can never pop out behind
            // sealed portals.
            let has_graphs = !self.section_graphs.is_empty();
            if has_graphs {
                let camera_key = SectionKey {
                    dim: DimIndex::OVERWORLD,
                    cx: camera_section.0,
                    sy: camera_section.1,
                    cz: camera_section.2,
                };
                // The flood is view-independent by construction (see
                // `meta`), so only the camera section and the world
                // revision can change its answer — a camera rotation
                // reuses `bfs_out` verbatim instead of re-flooding.
                let flood_key = (
                    camera_section.0,
                    camera_section.1,
                    camera_section.2,
                    self.cull_world_revision,
                );
                if self.cull_flood_key == Some(flood_key) {
                    self.cull_flood_reuses += 1;
                } else {
                    let graphs = &self.section_graphs;
                    let render_meta = &self.section_render_meta;
                    // `meta` is the flood's node lookup: an absent graph
                    // means unloaded, and unloaded nodes never propagate.
                    // The frustum is deliberately *not* consulted here.
                    // Vanilla keeps `SectionOcclusionGraph` complete for a
                    // 360° neighbourhood and applies the frustum only while
                    // listing (`addSectionsInFrustum`), so a section whose
                    // only portal path leaves and re-enters the view stays
                    // reachable. Gating expansion on the frustum instead
                    // makes reachability view-dependent, which silently
                    // drops that geometry from the verdict. The listing
                    // scatter below still applies the frustum exactly once.
                    let meta = |key: SectionKey| -> Option<SectionRenderMetadata> {
                        let coord = SectionCoord(key.cx, key.sy, key.cz);
                        if key == camera_key {
                            // The camera seed expands unconditionally —
                            // open air when no graph covers it.
                            let mut m = render_meta.get(&coord).copied().unwrap_or_default();
                            m.vis_bits = graphs
                                .get(&coord)
                                .map_or(SectionVisBits::ALL, |g| g.vis_bits());
                            return Some(m);
                        }
                        let graph = graphs.get(&coord)?;
                        let mut m = render_meta.get(&coord).copied().unwrap_or_default();
                        m.vis_bits = graph.vis_bits();
                        Some(m)
                    };
                    bfs_visible_sections(
                        camera_key,
                        meta,
                        BFS_PROTRUSION_SCAN_BLOCKS,
                        &mut self.bfs_scratch,
                        &mut self.bfs_out,
                    );
                    self.cull_flood_key = Some(flood_key);
                }
            } else {
                self.bfs_out.clear();
                self.cull_flood_key = None;
            }
            // A worker-built pyramid only applies to the exact view it was
            // splatted with — a stale camera can't false-cull. Embedder
            // pyramids (`hiz_source_vp == None`) always apply.
            let hiz_rows = match self.hiz_source_vp {
                Some(source) if source == *view_proj => Some(view_proj_row_major(view_proj)),
                Some(_) => None,
                None => self
                    .hiz_pyramid
                    .as_ref()
                    .map(|_| view_proj_row_major(view_proj)),
            };
            // Revision-gated SoA resync: only a residency change repacks
            // the retained bounds — a camera-only frame reuses them
            // verbatim (zero allocation, zero map walk). The same pass
            // rebuilds the coord→slot index the verdicts hash through and
            // the graph-coverage mask, so the per-frame verdict walk is
            // pure word ops with zero lookups.
            if self.cull_soa.revision != Some(self.cull_world_revision) {
                let edge = EDGE as f32;
                let soa = &mut self.cull_soa;
                soa.coords.clear();
                soa.min_x.clear();
                soa.min_y.clear();
                soa.min_z.clear();
                soa.max_x.clear();
                soa.max_y.clear();
                soa.max_z.clear();
                soa.graph_cover_bits.clear();
                culled.index_of.clear();
                for (coord, section) in self.live_sections.iter() {
                    if section.opaque_index_total == 0
                        && section.terrain.translucent_index_count == 0
                    {
                        continue;
                    }
                    let index = soa.coords.len() as u32;
                    culled.index_of.insert(*coord, index);
                    let min = [
                        coord.0 as f32 * edge,
                        coord.1 as f32 * edge,
                        coord.2 as f32 * edge,
                    ];
                    soa.coords.push(*coord);
                    soa.min_x.push(min[0]);
                    soa.min_y.push(min[1]);
                    soa.min_z.push(min[2]);
                    soa.max_x.push(min[0] + edge);
                    soa.max_y.push(min[1] + edge);
                    soa.max_z.push(min[2] + edge);
                }
                let cover_words = soa.coords.len().div_ceil(64);
                soa.graph_cover_bits.resize(cover_words, 0);
                for &coord in self.section_graphs.keys() {
                    if let Some(&i) = culled.index_of.get(&coord) {
                        soa.graph_cover_bits[i as usize / 64] |= 1_u64 << (i % 64);
                    }
                }
                soa.revision = Some(self.cull_world_revision);
                self.cull_soa_resyncs += 1;
            }
            let hiz_pyramid = self.hiz_pyramid.as_ref();
            let soa = &mut self.cull_soa;
            let n = soa.coords.len();
            let words = n.div_ceil(64);
            // Scatter the BFS-reachable set into the per-slot mask —
            // `bfs_out` is a `Vec`, so this is one `index_of` probe per
            // reached coord and no `HashSet` materialization at all.
            // `visible`-list parity with the old search: only renderable
            // sections in the frustum count as graph-visible.
            soa.graph_visible_bits.clear();
            soa.graph_visible_bits.resize(words, 0);
            for &key in &self.bfs_out {
                let coord = SectionCoord(key.cx, key.sy, key.cz);
                let Some(graph) = self.section_graphs.get(&coord) else {
                    continue;
                };
                if !graph.renderable {
                    continue;
                }
                let min = [
                    coord.0 as f32 * EDGE as f32,
                    coord.1 as f32 * EDGE as f32,
                    coord.2 as f32 * EDGE as f32,
                ];
                if !box_in_frustum(min, &planes) {
                    continue;
                }
                if let Some(&i) = culled.index_of.get(&coord) {
                    soa.graph_visible_bits[i as usize / 64] |= 1_u64 << (i % 64);
                }
            }
            soa.pre_culled.clear();
            soa.pre_culled.resize(words, 0);
            // O(1) sub-pixel reject ahead of every other test — same
            // precedence as the old loop: a section whose bounding sphere
            // projects under half a pixel covers no sample point, and a
            // distance-only check can never false-cull a near or
            // camera-enclosing section.
            for i in 0..n {
                let min = [soa.min_x[i], soa.min_y[i], soa.min_z[i]];
                if is_subpixel_section(camera_position, min, focal_y_px) {
                    soa.pre_culled[i / 64] |= 1_u64 << (i % 64);
                    subpixel_culled += 1;
                }
            }
            // The SIMD batch frustum cull — 16 sections/op on AVX-512,
            // 8 on AVX2, 4 on NEON, 1 on scalar — replacing the old
            // per-section `section_frustum_visible` calls. The kernel's
            // positive-vertex verdict is bit-identical (same planes,
            // same min/max bounds).
            soa.visible_bits.clear();
            soa.visible_bits.resize(words, 0);
            megu_core::simd_voxel::batch_aabb_frustum_cull_soa(
                &soa.min_x,
                &soa.min_y,
                &soa.min_z,
                &soa.max_x,
                &soa.max_y,
                &soa.max_z,
                &planes,
                &mut soa.visible_bits,
            );
            // Hi-Z runs before the frustum verdict — same precedence as
            // the old per-section loop, so a view-matched pyramid's
            // occlusion report and the `hiz_culled` accounting stay
            // bit-identical (a rejected lane never reaches the
            // graph/frustum check at all). `pre_culled` doubles as the
            // hiz-rejected mask after this pass.
            if let (Some(hiz), Some(rows)) = (hiz_pyramid, &hiz_rows) {
                for w in 0..words {
                    let rem = n - w * 64;
                    let valid = if rem >= 64 {
                        u64::MAX
                    } else {
                        (1_u64 << rem) - 1
                    };
                    let mut pending = !soa.pre_culled[w] & valid;
                    while pending != 0 {
                        let i = w * 64 + pending.trailing_zeros() as usize;
                        pending &= pending - 1;
                        if hiz.cull_world_aabb(
                            rows,
                            [soa.min_x[i], soa.min_y[i], soa.min_z[i]],
                            [soa.max_x[i], soa.max_y[i], soa.max_z[i]],
                        ) {
                            soa.pre_culled[w] |= 1_u64 << (i % 64);
                            hiz_culled += 1;
                        }
                    }
                }
            }
            // The verdict is pure word logic — no per-coord hashing:
            //   culled = pre_culled
            //          | (graph-covered AND not BFS-visible)
            //          | (not graph-covered AND not frustum-visible)
            // Graph-covered coords take the BFS verdict (a BFS-reached
            // section survives even a frustum miss — the rescue case);
            // coords without a graph take the kernel's frustum bit.
            culled.bits.resize(words, 0);
            for w in 0..words {
                let rem = n - w * 64;
                let valid = if rem >= 64 {
                    u64::MAX
                } else {
                    (1_u64 << rem) - 1
                };
                let cover = soa.graph_cover_bits[w];
                let verdict = (soa.pre_culled[w]
                    | (cover & !soa.graph_visible_bits[w])
                    | (!cover & !soa.visible_bits[w]))
                    & valid;
                culled.bits[w] = verdict;
                culled.len += verdict.count_ones() as usize;
            }
        }
        self.hiz_culled_sections += hiz_culled;
        self.subpixel_culled_sections += subpixel_culled;
        self.cull_hiz_count = hiz_culled;
        self.cull_subpixel_count = subpixel_culled;
        self.cull_cache_key = Some(key);
        self.cull_result = culled;
    }

    /// The lazily-created GPU Hi-Z pyramid + section culler (audit V4),
    /// (re)built when `width`x`height` changes. Callers record a pyramid
    /// build (`build_from_depth` against [`Self::frame_depth_view`] or
    /// `build_from_r32`) through the returned handle before
    /// [`Self::gpu_cull_live_sections`] dispatches the cull pass.
    pub fn gpu_hiz_culler(&mut self, width: u32, height: u32) -> &mut GpuHizCuller {
        let stale = self
            .gpu_hiz
            .as_ref()
            .is_some_and(|hiz| hiz.resolution() != (width, height));
        if stale || self.gpu_hiz.is_none() {
            self.gpu_hiz = Some(GpuHizCuller::new(&self.ctx.device, width, height));
        }
        self.gpu_hiz.as_mut().expect("gpu hiz created")
    }

    /// The frame depth view, when a depth attachment exists — the
    /// production source for [`GpuHizCuller::build_from_depth`].
    pub fn frame_depth_view(&self) -> Option<&wgpu::TextureView> {
        self.depth_view.as_ref()
    }

    /// Rebuild the GPU Hi-Z pyramid from the frame depth buffer at its
    /// current resolution — the per-frame step between the opaque pass
    /// and [`Self::gpu_cull_live_sections`]. Returns `false` until a
    /// depth attachment exists.
    pub fn gpu_hiz_build_from_frame_depth(&mut self) -> bool {
        if self.depth_view.is_none() {
            return false;
        }
        let device = &self.ctx.device;
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("gpu-hiz-frame-build"),
        });
        let built = self.encode_gpu_hiz_build(&mut encoder);
        self.ctx.queue.submit([encoder.finish()]);
        built
    }

    /// GPU compute section cull over every drawable live section: packs
    /// `SectionGpuRecord`s from `live_sections`, dispatches
    /// `SECTION_CULL_WGSL` against the already-built pyramid and returns
    /// the coords the GPU proves invisible — the same contract
    /// [`Self::cull_result`] carries. With no built pyramid this returns
    /// empty (a zero-initialised pyramid can never produce a false cull).
    pub fn gpu_cull_live_sections(
        &mut self,
        view_proj: &Mat4,
        camera_position: [f32; 3],
    ) -> Vec<SectionCoord> {
        let (mip_count, (hiz_w, hiz_h)) = match &self.gpu_hiz {
            Some(hiz) if hiz.pyramid_ready() => (hiz.mip_count(), hiz.resolution()),
            _ => return Vec::new(),
        };
        let edge = EDGE as f32;
        let mut coords = Vec::new();
        let mut records = Vec::new();
        for (coord, section) in self.live_sections.iter() {
            if section.opaque_index_total == 0 && section.terrain.translucent_index_count == 0 {
                continue;
            }
            let min = [
                coord.0 as f32 * edge,
                coord.1 as f32 * edge,
                coord.2 as f32 * edge,
            ];
            coords.push(*coord);
            records.push(SectionGpuRecord {
                aabb_min: [min[0], min[1], min[2], 0.0],
                aabb_max: [min[0] + edge, min[1] + edge, min[2] + edge, 0.0],
                index_count: section.opaque_index_total,
                first_index: 0,
                base_vertex: 0,
                first_instance: 0,
                _pad: [0; 4],
            });
        }
        if records.is_empty() {
            return Vec::new();
        }
        let count = records.len() as u32;
        let uniforms = CullUniforms {
            view_proj: *view_proj,
            planes: frustum_planes_from_view_proj(view_proj),
            camera_pos: [
                camera_position[0],
                camera_position[1],
                camera_position[2],
                0.0,
            ],
            params: [hiz_w as f32, hiz_h as f32, mip_count as f32, count as f32],
        };
        let device = &self.ctx.device;
        let uniforms_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gpu-cull-uniforms"),
            size: std::mem::size_of::<CullUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.ctx
            .queue
            .write_buffer(&uniforms_buf, 0, bytemuck::bytes_of(&uniforms));
        let sections_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gpu-cull-sections"),
            size: (records.len() * std::mem::size_of::<SectionGpuRecord>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.ctx
            .queue
            .write_buffer(&sections_buf, 0, bytemuck::cast_slice(&records));
        let args_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gpu-cull-args"),
            size: (records.len() * std::mem::size_of::<IndirectArgs>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let stats_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gpu-cull-stats"),
            size: std::mem::size_of::<CullStats>() as u64,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.ctx
            .queue
            .write_buffer(&stats_buf, 0, bytemuck::bytes_of(&CullStats::default()));
        let masks_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gpu-cull-masks"),
            size: (records.len() * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("gpu-section-cull"),
        });
        let culler = self.gpu_hiz.as_mut().expect("gpu hiz ready");
        culler.encode_cull(
            device,
            &mut encoder,
            &uniforms_buf,
            &sections_buf,
            &args_buf,
            &stats_buf,
            &masks_buf,
            count,
        );
        self.ctx.queue.submit([encoder.finish()]);
        // Blocking readback: the render path consumes culled coords
        // one frame after the dispatch (same latency the CPU Hi-Z path
        // tolerates), so a synchronous map is acceptable here.
        let size = (records.len() * std::mem::size_of::<IndirectArgs>()) as u64;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gpu-cull-readback"),
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("gpu-cull-readback"),
        });
        encoder.copy_buffer_to_buffer(&args_buf, 0, &readback, 0, size);
        self.ctx.queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let mapped = rx
            .recv()
            .ok()
            .and_then(|r| r.ok())
            .and_then(|_| slice.get_mapped_range().ok())
            .map(|view| view.to_vec());
        readback.unmap();
        let Some(bytes) = mapped else {
            return Vec::new();
        };
        let args: &[IndirectArgs] = bytemuck::cast_slice(&bytes);
        let culled: Vec<SectionCoord> = coords
            .iter()
            .zip(args.iter())
            .filter_map(|(coord, arg)| (arg.instance_count == 0).then_some(*coord))
            .collect();
        self.gpu_hiz_cull_calls += 1;
        self.gpu_hiz_culled += culled.len() as u64;
        culled
    }

    /// Whether the adapter proves `DownlevelFlags::INDIRECT_EXECUTION` —
    /// required for `draw_indexed_indirect`/`multi_draw_indexed_indirect`.
    pub fn indirect_execution_supported(&self) -> bool {
        self.indirect_execution_supported
    }

    /// Enable/disable the GPU-driven opaque arena path. When enabled and
    /// the adapter proves `INDIRECT_EXECUTION`, the composed pass lazily
    /// builds `gpu_hiz`, culls every committed arena section into an
    /// indirect args buffer, and submits the draws straight from GPU
    /// memory — the CPU never reads the args back. Chunk fades keep the
    /// CPU path (they need per-section uniforms).
    pub fn set_gpu_indirect_enabled(&mut self, enabled: bool) {
        self.gpu_indirect_enabled = enabled;
    }

    /// Feed one real frame-time P95 observation (milliseconds) into the
    /// upload budget's adaptive controller — the render/governor loop's
    /// live feedback edge. [`Self::begin_render_upload_frame`] calls this
    /// with the renderer's own measured window; `GpuApp` additionally
    /// feeds the session's `FrameTimingStats` P95 on windowed frames.
    pub fn observe_frame_p95_ms(&mut self, p95_ms: f64) {
        self.upload_budget.adapt(p95_ms * 1_000.0);
        self.upload_budget_p95_observations += 1;
    }

    /// Real P95 observations fed through [`Self::observe_frame_p95_ms`].
    pub fn upload_budget_p95_observations(&self) -> u64 {
        self.upload_budget_p95_observations
    }

    /// Record coords in args-buffer order for the last GPU indirect
    /// frame — the readback mapping for verification tests.
    pub fn gpu_indirect_record_coords(&self) -> &[SectionCoord] {
        self.gpu_indirect
            .as_ref()
            .map_or(&[][..], |b| b.record_coords.as_slice())
    }

    /// The persistent GPU-written indirect args buffer (`None` until the
    /// first indirect frame) — exposed for test/verification readback.
    pub fn gpu_indirect_args_buffer(&self) -> Option<&wgpu::Buffer> {
        self.gpu_indirect.as_ref().map(|b| &b.args)
    }

    /// Test/verification readback of one region arena's vertex buffer
    /// plus `(vertex_high_water, flushed_vertex_len, vertex_capacity)`.
    #[doc(hidden)]
    pub fn debug_region_arena_vertex_buffer(
        &self,
        origin: [i32; 3],
    ) -> Option<(&wgpu::Buffer, u32, u32, usize)> {
        self.region_arenas.get(&origin).map(|a| {
            (
                &a.vertex_buffer,
                a.vertex_high_water,
                a.flushed_vertex_len,
                a.vertex_capacity,
            )
        })
    }

    /// Grow the persistent indirect buffers to `capacity` section
    /// records (powers of two; steady-state frames never reallocate).
    fn ensure_gpu_indirect_capacity(&mut self, capacity: usize) {
        let needs = self
            .gpu_indirect
            .as_ref()
            .is_none_or(|b| b.capacity < capacity);
        if !needs {
            return;
        }
        let capacity = capacity.next_power_of_two().max(16);
        let device = &self.ctx.device;
        self.gpu_indirect = Some(GpuIndirectBuffers {
            sections: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("gpu-indirect-sections"),
                size: (capacity * std::mem::size_of::<SectionGpuRecord>()) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            args: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("gpu-indirect-args"),
                size: (capacity * std::mem::size_of::<IndirectArgs>()) as u64,
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::INDIRECT
                    | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
            stats: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("gpu-indirect-stats"),
                size: std::mem::size_of::<CullStats>() as u64,
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_SRC
                    | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            masks: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("gpu-indirect-masks"),
                size: (capacity * 4) as u64,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            }),
            uniforms: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("gpu-indirect-uniforms"),
                size: std::mem::size_of::<CullUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            capacity,
            record_coords: Vec::new(),
            // A fresh (empty) shadow diffs fully dirty, so a
            // grow-realloc uploads the whole record pack in one span.
            record_shadow: Vec::new(),
            packed_world_revision: u64::MAX,
            packed_camera_section: [i32::MIN; 3],
            packed_morton: false,
            cached_runs: Vec::new(),
            cached_count: 0,
        });
    }

    /// Prepare this frame's GPU-driven opaque submission into `encoder`:
    /// pack every committed arena slot into `SectionGpuRecord`s —
    /// regions front-to-back, each region's sections ordered by
    /// camera-distance ring + Morton Z-order — upload them, then
    /// dispatch `SECTION_CULL_WGSL` so the GPU writes `instance_count`
    /// 0/1 straight into the args buffer the opaque pass consumes (zero
    /// CPU readback). Returns `false` when the path is unavailable: flag
    /// off, no `INDIRECT_EXECUTION`, or no committed arena geometry.
    /// Hi-Z occlusion arms only while the pyramid was built under this
    /// exact view-projection — a camera cut or frame 0 dispatches with
    /// `params.z == 0` and never false-culls through stale depth.
    fn encode_gpu_indirect_cull(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view_proj: &Mat4,
        camera_position: [f32; 3],
    ) -> bool {
        if !self.gpu_indirect_enabled || !self.indirect_execution_supported {
            return false;
        }
        let edge = EDGE as f32;
        let cam_section = [
            (camera_position[0] / edge).floor() as i32,
            (camera_position[1] / edge).floor() as i32,
            (camera_position[2] / edge).floor() as i32,
        ];
        // Steady-residency fast path: when neither arena residency nor camera
        // section nor sort policy changed, reuse the already-uploaded GPU
        // `SectionGpuRecord` buffer & runs directly — 0 Vec allocs, 0 sorts,
        // 0 record-shadow memcmp, and 0 `sections` write_buffer bytes!
        let fast_hit = self.gpu_indirect.as_ref().is_some_and(|b| {
            b.cached_count > 0
                && b.packed_world_revision == self.cull_world_revision
                && b.packed_camera_section == cam_section
                && b.packed_morton == self.morton_order_enabled
        });
        if fast_hit {
            self.gpu_indirect_record_uploads_skipped += 1;
        } else {
            self.pack_gpu_indirect_regions(camera_position);
            let count = self.gpu_indirect_record_scratch.len();
            if count == 0 {
                return false;
            }
            self.ensure_gpu_indirect_capacity(count);
            let buffers = self.gpu_indirect.as_mut().expect("capacity ensured");
            buffers
                .record_coords
                .clone_from(&self.gpu_indirect_coord_scratch);
            // Differential record upload: diff the pack against the shadow
            // of the last uploaded copy — an identical frame costs zero
            // `write_buffer` calls, a residency change costs only the
            // coalesced dirty spans, a grow-realloc (fresh shadow) costs one
            // full-slice write.
            let (span_writes, span_bytes) = write_indirect_record_diff(
                &self.ctx.queue,
                &buffers.sections,
                &mut buffers.record_shadow,
                &self.gpu_indirect_record_scratch,
            );
            if span_writes == 0 {
                self.gpu_indirect_record_uploads_skipped += 1;
            }
            self.gpu_indirect_record_uploads += span_writes;
            self.gpu_indirect_record_bytes_uploaded += span_bytes;
            buffers.packed_world_revision = self.cull_world_revision;
            buffers.packed_camera_section = cam_section;
            buffers.packed_morton = self.morton_order_enabled;
            std::mem::swap(&mut buffers.cached_runs, &mut self.gpu_indirect_run_scratch);
            buffers.cached_count = count as u32;
        }
        self.dispatch_gpu_indirect_cull(encoder, view_proj, camera_position);
        true
    }

    fn pack_gpu_indirect_regions(&mut self, camera_position: [f32; 3]) {
        let records = &mut self.gpu_indirect_record_scratch;
        let record_coords = &mut self.gpu_indirect_coord_scratch;
        records.clear();
        record_coords.clear();
        let runs = &mut self.gpu_indirect_run_scratch;
        runs.clear();
        let slots = &mut self.gpu_indirect_slot_scratch;
        let order = &mut self.composite.frame_scratch.region_order;
        order_regions(order, self.region_arenas.keys().copied(), camera_position);
        for &(_, origin) in order.iter() {
            let arena = &self.region_arenas[&origin];
            if arena.draw_empty() {
                continue;
            }
            // `pending_vertex_writes` keys are staged but not yet on the
            // GPU — their args would index unwritten vertex memory.
            if let Some(run) = pack_region_indirect_records(
                origin,
                &arena.slots,
                &arena.pending_vertex_writes,
                camera_position,
                self.morton_order_enabled,
                slots,
                record_coords,
                records,
            ) {
                runs.push(run);
            }
        }
    }

    fn dispatch_gpu_indirect_cull(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view_proj: &Mat4,
        camera_position: [f32; 3],
    ) {
        let count = self
            .gpu_indirect
            .as_ref()
            .expect("packed indirect records")
            .cached_count;
        // Arm occlusion only when the pyramid is fresh for this exact
        // view; the WGSL early-outs `hiz_occluded` on `params.z == 0`.
        let occlusion_armed = self.gpu_hiz.as_ref().is_some_and(|hiz| hiz.pyramid_ready())
            && self.gpu_hiz_frame_vp == Some(*view_proj);
        let (depth_w, depth_h) = self.depth_size;
        let (hiz_w, hiz_h, mip_count) = {
            let culler = self.gpu_hiz_culler(depth_w, depth_h);
            (
                culler.resolution().0,
                culler.resolution().1,
                culler.mip_count(),
            )
        };
        let uniforms = CullUniforms {
            view_proj: *view_proj,
            planes: frustum_planes_from_view_proj(view_proj),
            camera_pos: [
                camera_position[0],
                camera_position[1],
                camera_position[2],
                0.0,
            ],
            params: [
                hiz_w as f32,
                hiz_h as f32,
                if occlusion_armed {
                    mip_count as f32
                } else {
                    0.0
                },
                count as f32,
            ],
        };
        let buffers = self.gpu_indirect.as_ref().expect("packed indirect records");
        self.ctx
            .queue
            .write_buffer(&buffers.uniforms, 0, bytemuck::bytes_of(&uniforms));
        self.ctx
            .queue
            .write_buffer(&buffers.stats, 0, bytemuck::bytes_of(&CullStats::default()));
        let culler = self.gpu_hiz.as_mut().expect("created above");
        culler.cull_sections_into_indirect_buffer(
            &self.ctx.device,
            encoder,
            &buffers.uniforms,
            &buffers.sections,
            &buffers.args,
            &buffers.stats,
            &buffers.masks,
            count,
        );
        self.gpu_indirect_sections_submitted += u64::from(count);
    }

    /// Record the Hi-Z pyramid build into `encoder` — the caller orders
    /// it after the pass that wrote `depth_view`. Returns `false` until
    /// a depth attachment exists.
    fn encode_gpu_hiz_build(&mut self, encoder: &mut wgpu::CommandEncoder) -> bool {
        if self.depth_view.is_none() {
            return false;
        }
        let (width, height) = self.depth_size;
        {
            let _ = self.gpu_hiz_culler(width, height);
        }
        let culler = self.gpu_hiz.as_mut().expect("created above");
        let view = self.depth_view.as_ref().expect("checked above");
        culler.build_from_depth(&self.ctx.device, encoder, view);
        self.gpu_hiz_pyramid_builds += 1;
        true
    }

    /// The active per-frame chunk-upload budget.
    pub fn upload_budget(&self) -> &ChunkUploadBudget {
        &self.upload_budget
    }

    /// Replace the upload budget outright (tests/embedders tuning caps).
    pub fn set_upload_budget(&mut self, budget: ChunkUploadBudget) {
        self.upload_budget = budget;
    }

    /// The allocated shadow-map resolution, or `None` while shadow
    /// quality is `Off` — the whole `ShadowGpu` (depth array, cascade
    /// views, pipelines, bind groups) stays lazily unallocated until
    /// shadows are first enabled, saving 16–64 MiB on UMA hosts.
    pub fn shadow_map_resolution(&self) -> Option<u32> {
        self.shadow.as_ref().map(|gpu| gpu.config.map_resolution)
    }

    /// Section uploads currently queued awaiting budget admission.
    pub fn pending_upload_count(&self) -> usize {
        self.pending_uploads.len()
    }

    /// Install or clear the Hi-Z occlusion pyramid consulted by the
    /// composed world pass (`None` keeps the conservative graph/frustum
    /// path). An embedder-installed pyramid pauses the automatic worker
    /// rebuild until `set_hiz_pyramid(None)` hands control back.
    pub fn set_hiz_pyramid(&mut self, pyramid: Option<HiZPyramid>) {
        self.hiz_manual = pyramid.is_some();
        self.hiz_source_vp = None;
        self.hiz_pyramid = pyramid;
        self.hiz_revision += 1;
    }

    /// The installed Hi-Z pyramid, if any.
    pub fn hiz_pyramid(&self) -> Option<&HiZPyramid> {
        self.hiz_pyramid.as_ref()
    }

    /// Push an adaptive [`ComputeStrategy`] into the renderer: the memory
    /// topology selects the chunk-upload budget preset, mesh-worker
    /// concurrency hint and [`TransferTopologyBudget`] (staging-ring
    /// slots/bytes, arena slab size, idle-slab reclaim grace, per-frame
    /// DMA cap). Render scale and shadow quality are deliberately NOT
    /// touched — memory topology is a transfer-layer decision, so UMA
    /// keeps the user's `Native100` and chosen shadow preset exactly like
    /// a discrete GPU does. Returns the current negotiated shadow
    /// quality for callers that still consume it.
    pub fn apply_compute_strategy(&mut self, strategy: &ComputeStrategy) -> BuiltinShadowQuality {
        let (budget, workers) = strategy_upload_defaults(strategy);
        self.upload_budget = budget;
        self.mesh_worker_threads = workers;
        self.mesh_pool.set_threads(workers);
        self.transfer_budget =
            TransferTopologyBudget::for_topology(strategy.memory, self.memory_footprint_class);
        self.staging_ring
            .reconfigure(&self.ctx.device, &self.transfer_budget);
        self.compute_strategy_apply_count += 1;
        self.staging_ring_uploads = self.staging_ring.staging_ring_uploads;
        self.staging_ring_allocs = self.staging_ring.staging_ring_allocs;
        self.staging_ring_dma_defers = self.staging_ring.staging_ring_dma_defers;
        self.shadow_quality
    }

    /// The active [`TransferTopologyBudget`] — staging-ring geometry,
    /// arena slab size, idle-slab grace and per-frame DMA cap derived
    /// from the last applied memory topology (never visual settings).
    pub fn transfer_topology_budget(&self) -> TransferTopologyBudget {
        self.transfer_budget
    }

    /// Override the host RAM class used when a strategy's memory topology
    /// re-derives [`Self::transfer_budget`] (embedders that know the
    /// profile better than the detector — e.g. tests — set this before
    /// [`Self::apply_compute_strategy`]).
    pub fn set_memory_footprint_class(&mut self, class: MemoryFootprintClass) {
        self.memory_footprint_class = class;
    }

    /// Times [`Self::apply_compute_strategy`] has configured the renderer.
    pub fn compute_strategy_apply_count(&self) -> u64 {
        self.compute_strategy_apply_count
    }

    /// Whether a full compute strategy has been applied at least once.
    /// Construction seeds only the non-visual halves (upload budget,
    /// mesh-worker hint); this reports explicit full applications.
    pub fn compute_strategy_applied(&self) -> bool {
        self.compute_strategy_apply_count > 0
    }

    pub fn live_section_count(&self) -> usize {
        self.live_sections.len()
    }

    /// The coords the most recent CPU cull recompute (or cache hit)
    /// marked invisible — the same verdicts the composed pass skips.
    pub fn culled_sections(&self) -> &CullVerdicts {
        &self.cull_result
    }

    /// Update the `section` uniform (world origin + biome tint).
    pub fn set_section_origin(&mut self, origin: [f32; 3]) {
        let uniforms = SectionUniforms {
            origin,
            _pad0: 0.0,
            biome_tint: self.biome_tint,
            biome_tint_strength: self.biome_tint_strength,
            // `origin` arrives as an exact `coord * 16` f32 — recover the
            // integer block coordinate for the camera-relative decode.
            origin_i: [
                origin[0].round() as i32,
                origin[1].round() as i32,
                origin[2].round() as i32,
            ],
            _pad_origin_i: 0,
        };
        self.ctx
            .queue
            .write_buffer(&self.section_ubo, 0, bytemuck::bytes_of(&uniforms));
    }

    /// Write the `frame` uniform (camera view-proj + the live fog range) and
    /// store `camera` — with a byte-compare dedup so an identical camera
    /// costs zero `write_buffer` calls. This is the single frame-UBO write
    /// per render call; `render_frame` no longer uploads a duplicate.
    ///
    /// The engine renders with the Vanilla clip planes: `near` pins to
    /// `0.05` and the far plane becomes the render distance × 4, so the
    /// terrain skirt is never clipped at the fog wall. The fog range and the
    /// fog colour both come from the live world clock, dimension, weather and
    /// medium through `FogRenderer.setupColor`/`setupFog` — never a hardcoded
    /// clear noon, and never a second producer: [`Self::frame_sky`] carries
    /// the resolved values into the composed pass, which no longer re-derives
    /// them from the biome-atmosphere blender.
    pub fn set_camera(&mut self, camera: &Camera, aspect: f32) -> SkyFogOutput {
        // The window supplies the render distance in blocks; the fog and the
        // vanilla depth far both derive from it before normalization.
        let render_distance_blocks = camera.live_render_distance_blocks();
        let eye_y = camera.position[1];
        let camera = camera.with_vanilla_clip_planes();
        self.window_camera.set(Some(camera));
        let day_time = self.live_day_time_ticks();
        let atmosphere = self.resolve_frame_sky(day_time, render_distance_blocks, eye_y);
        self.frame_sky = Some(atmosphere);
        let sky = frame_sky_output(&atmosphere, day_time);
        let view_proj = camera.view_projection(aspect);
        let (camera_anchor, camera_frac) = camera_anchor_frac(camera.position);
        let uniforms = FrameUniforms {
            view_proj,
            camera_pos: camera.position,
            fog_start: sky.fog_start,
            // `Vec3.fromRGB24` provenance: the resolved triple is sRGB-encoded
            // and every fragment mixes it against linear light.
            fog_color: srgb_rgb_to_linear(sky.fog_rgb),
            fog_end: sky.fog_end,
            _pad: [0.0; 4],
            camera_anchor,
            _pad_anchor: 0,
            camera_frac,
            _pad_frac: 0.0,
            view_proj_rel: mat4_translate(&view_proj, camera.position),
        };
        self.write_frame_ubo_dedup(&uniforms);
        sky
    }

    /// `ClientLevel.getSkyColor`, `FogRenderer.setupColor` and `setupFog` for
    /// one frame — the single producer of the sky colour, fog colour and fog
    /// range every downstream consumer reads. Both the window entry point and
    /// the offscreen composed path call it, so the clear colour, the frame
    /// UBO and the dome can never disagree.
    fn resolve_frame_sky(
        &self,
        day_time: i64,
        render_distance_blocks: f32,
        eye_y: f32,
    ) -> crate::atmosphere::VanillaSkyState {
        crate::atmosphere::resolve_vanilla_sky(crate::atmosphere::VanillaAtmosphereInput {
            dimension: self.live_vanilla_dimension(),
            // `VanillaSkyState.moon_phase` is `day mod 8`, so the live
            // moon phase is the day index.
            day: i64::from(self.world_env_moon_phase),
            time_of_day_ticks: day_time.rem_euclid(24_000) as u64,
            rain_strength: self.world_env_rain_level,
            snow_strength: 0.0,
            lightning_flash: 0.0,
            fog_override: self.live_vanilla_fog_override(),
            render_distance_blocks,
            thunder_strength: self.world_env_thunder_level,
            sky_flash_ticks: self.world_env_sky_flash_ticks,
            darken_world: self.light_darken_world,
            eye_y: if eye_y.is_finite() { eye_y } else { 64.0 },
            min_build_y: VANILLA_MIN_BUILD_Y,
            // `ClientLevelData.getClearColorScale`: `1.0` for flat worlds,
            // `0.03125` for the procedural ones — the void factor's gain.
            clear_color_scale: if self.world_is_flat { 1.0 } else { 0.03125 },
            darkness_blend_factor: self.fog_darkness_blend,
            biome_sky_rgb: self.biome_sky_rgb,
            biome_fog_rgb: self.biome_fog_rgb,
            biome_water_fog_rgb: self.biome_water_fog_rgb,
            ..crate::atmosphere::VanillaAtmosphereInput::default()
        })
    }

    /// `ClientLevelData.isFlat` — flat worlds lift the void darkening's
    /// `clear_color_scale` from `0.03125` to `1.0`.
    pub fn set_world_is_flat(&mut self, is_flat: bool) {
        self.world_is_flat = is_flat;
    }

    /// Stage this frame's seamless-gate portal pass configs, built by the
    /// window from its `PortalWorldView` via
    /// [`build_portal_camera_uniforms`]. Gates whose recursion budget
    /// clamped to `0` (`spec.max_recursion == 0`) are dropped here — they
    /// register on the wire but render no destination view. Anything past
    /// [`MAX_SEAMLESS_PORTAL_GATES`] is dropped, never queued. An empty
    /// result is the zero-cost path: no pass resources are created and
    /// nothing encodes.
    pub fn set_seamless_portal_pass_configs(&mut self, configs: &[SeamlessPortalPassConfig]) {
        self.seamless_portal_configs.clear();
        self.seamless_portal_configs.extend(
            configs
                .iter()
                .copied()
                .filter(|config| config.recursion_depth > 0)
                .take(MAX_SEAMLESS_PORTAL_GATES),
        );
    }

    /// Lazily create (or resize) the portal pass GPU state: the stencil
    /// pipeline + uniform block, the composite blit pipeline + texture
    /// layout + sampler, and the `Depth24PlusStencil8` aperture-mask
    /// attachment at the world-pass size.
    fn ensure_seamless_portal_pass(&mut self, width: u32, height: u32) {
        let size = (width.max(1), height.max(1));
        if self
            .seamless_portal_pass
            .as_ref()
            .is_some_and(|pass| pass.size == size)
        {
            return;
        }
        let device = &self.ctx.device;
        let stencil_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("portal-stencil-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let stencil_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("portal-stencil-pipeline-layout"),
                bind_group_layouts: &[Some(&stencil_layout)],
                immediate_size: 0,
            });
        let stencil_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("portal-stencil-module"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(PORTAL_STENCIL_WGSL)),
        });
        let replace_face = wgpu::StencilFaceState {
            compare: wgpu::CompareFunction::Always,
            fail_op: wgpu::StencilOperation::Keep,
            depth_fail_op: wgpu::StencilOperation::Keep,
            pass_op: wgpu::StencilOperation::Replace,
        };
        let stencil_pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("portal-stencil"),
                layout: Some(&stencil_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &stencil_module,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: None,
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth24PlusStencil8,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::Always),
                    stencil: wgpu::StencilState {
                        front: replace_face,
                        back: replace_face,
                        read_mask: 0xff,
                        write_mask: 0xff,
                    },
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            });
        let stencil_uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("portal-stencil-uniforms"),
            size: std::mem::size_of::<PortalPassUniformBlock>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let stencil_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("portal-stencil-bind-group"),
            layout: &stencil_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: stencil_uniforms.as_entire_binding(),
            }],
        });
        let composite_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("portal-composite-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let composite_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("portal-composite-pipeline-layout"),
                bind_group_layouts: &[Some(&composite_layout)],
                immediate_size: 0,
            });
        let composite_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("portal-composite-module"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(PORTAL_COMPOSITE_WGSL)),
        });
        let equal_face = wgpu::StencilFaceState {
            compare: wgpu::CompareFunction::Equal,
            fail_op: wgpu::StencilOperation::Keep,
            depth_fail_op: wgpu::StencilOperation::Keep,
            pass_op: wgpu::StencilOperation::Keep,
        };
        let composite_pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("portal-composite"),
                layout: Some(&composite_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &composite_module,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &composite_module,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: self.target_format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth24PlusStencil8,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::Always),
                    stencil: wgpu::StencilState {
                        front: equal_face,
                        back: equal_face,
                        read_mask: 0xff,
                        write_mask: 0x00,
                    },
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("portal-composite-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let stencil_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("portal-stencil-mask"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth24PlusStencil8,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let stencil_view = stencil_texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.seamless_portal_pass = Some(SeamlessPortalPassGpu {
            stencil_pipeline,
            stencil_uniforms,
            stencil_bind_group,
            composite_pipeline,
            composite_layout,
            sampler,
            stencil_texture,
            stencil_view,
            size,
        });
    }

    /// Grow/shrink the per-gate destination-view targets to match the
    /// staged config count at `width`x`height`. Targets persist across
    /// frames; only a size change or a new gate slot reallocates.
    fn ensure_portal_targets(&mut self, width: u32, height: u32) {
        let count = self.seamless_portal_configs.len();
        let size = (width.max(1), height.max(1));
        self.portal_targets.truncate(count);
        let (layout, sampler) = {
            let pass = self
                .seamless_portal_pass
                .as_ref()
                .expect("portal pass ensured by caller");
            (pass.composite_layout.clone(), pass.sampler.clone())
        };
        for index in 0..count {
            if self
                .portal_targets
                .get(index)
                .is_some_and(|target| target.size == size)
            {
                continue;
            }
            let texture = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("portal-destination-view"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.target_format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let bind_group = self.ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("portal-target-bind-group"),
                layout: &layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&sampler),
                    },
                ],
            });
            let target = PortalTargetGpu {
                texture,
                view,
                bind_group,
                size,
            };
            if index < self.portal_targets.len() {
                self.portal_targets[index] = target;
            } else {
                self.portal_targets.push(target);
            }
        }
    }

    /// Render every staged gate's destination view into its portal
    /// target. Runs BEFORE the main composed pass: the portal renders
    /// reuse the shared frame depth (each clears it) and leave the Hi-Z
    /// pyramid describing the last gate — the main pass that follows
    /// re-culls, clears and rebuilds everything for the main camera, so
    /// next frame's cull state is never poisoned. The frame UBO is
    /// rewritten for each portal camera and restored to `main_camera`
    /// before returning.
    ///
    /// Wave-slice scope: the destination view renders the *current*
    /// resident world from the virtual camera — the `PortalChunkSlice`
    /// destination-dim chunk cache is staged window-side but its decode
    /// pipeline is a later wave, so cross-dimension content fidelity is
    /// not yet claimed here.
    #[allow(clippy::too_many_arguments)]
    fn encode_seamless_portal_destination_passes(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        size: (u32, u32),
        sky: &SkyFogOutput,
        chunk_fades: &ChunkFadeTracker,
        world_time_ticks: u64,
        main_camera: &Camera,
    ) {
        if self.seamless_portal_configs.is_empty() {
            return;
        }
        self.ensure_seamless_portal_pass(size.0, size.1);
        self.ensure_portal_targets(size.0, size.1);
        let clear_rgb = srgb_rgb_to_linear(sky.fog_rgb);
        for index in 0..self.seamless_portal_configs.len() {
            let config = self.seamless_portal_configs[index];
            let view = self.portal_targets[index].view.clone();
            self.write_frame_uniforms_with_view_proj(
                &config.camera,
                config.view_proj,
                sky.fog_rgb,
                sky.fog_start,
                sky.fog_end,
                world_time_ticks,
            );
            self.encode_composed_world(
                encoder,
                &ComposedWorldTarget {
                    view: &view,
                    size,
                    view_proj: config.view_proj,
                    camera: config.camera,
                    clear_rgb,
                    chunk_fades,
                    camera_position: config.camera.position,
                    focal_y_px: camera_focal_y_px(&config.camera, size.1),
                    world_time_ticks,
                },
            );
        }
        self.write_frame_uniforms(
            main_camera,
            size.0.max(1) as f32 / size.1.max(1) as f32,
            sky.fog_rgb,
            sky.fog_start,
            sky.fog_end,
            world_time_ticks,
        );
    }

    /// Stencil-mask each gate's aperture, then composite each gate's
    /// destination-view texture through its mask onto `view`. Runs AFTER
    /// the main composed pass; the stencil attachment is the dedicated
    /// `Depth24PlusStencil8` mask (the frame depth stays `Depth32Float`,
    /// so the composite cannot depth-test against the main scene — the
    /// aperture silhouette is the only mask this wave applies).
    fn encode_seamless_portal_masked_passes(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        size: (u32, u32),
    ) {
        if self.seamless_portal_configs.is_empty() {
            return;
        }
        self.ensure_seamless_portal_pass(size.0, size.1);
        let count = self.seamless_portal_configs.len() as u32;
        let mut block = PortalPassUniformBlock {
            header: [count, 0, 0, 0],
            gates: std::array::from_fn(|_| PortalGateUniformGpu {
                view_proj: [[0.0; 4]; 4],
                camera_pos: [0.0; 4],
                aperture: [0.0; 8],
                params: [0.0; 4],
            }),
        };
        for (index, config) in self.seamless_portal_configs.iter().enumerate() {
            let gate = &mut block.gates[index];
            gate.view_proj = config.view_proj;
            gate.camera_pos = [
                config.camera_pos[0],
                config.camera_pos[1],
                config.camera_pos[2],
                0.0,
            ];
            for (corner, xy) in gate.aperture.chunks_exact_mut(2).zip(config.aperture_ndc) {
                corner.copy_from_slice(&xy);
            }
            gate.params = [f32::from(config.recursion_depth), 0.0, 0.0, 0.0];
        }
        {
            let pass = self
                .seamless_portal_pass
                .as_ref()
                .expect("portal pass ensured");
            self.ctx
                .queue
                .write_buffer(&pass.stencil_uniforms, 0, bytemuck::bytes_of(&block));
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("portal-stencil-mask"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &pass.stencil_view,
                    depth_ops: None,
                    stencil_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0),
                        store: wgpu::StoreOp::Store,
                    }),
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rp.set_pipeline(&pass.stencil_pipeline);
            rp.set_bind_group(0, &pass.stencil_bind_group, &[]);
            for index in 0..self.seamless_portal_configs.len() {
                rp.set_stencil_reference(index as u32 + 1);
                rp.draw(0..6, index as u32..index as u32 + 1);
            }
        }
        {
            let pass = self
                .seamless_portal_pass
                .as_ref()
                .expect("portal pass ensured");
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("portal-composite"),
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
                    view: &pass.stencil_view,
                    depth_ops: None,
                    stencil_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rp.set_pipeline(&pass.composite_pipeline);
            for index in 0..self.portal_targets.len() {
                rp.set_stencil_reference(index as u32 + 1);
                rp.set_bind_group(0, &self.portal_targets[index].bind_group, &[]);
                rp.draw(0..3, 0..1);
            }
        }
    }

    /// The `MobEffectInstance` state `FogRenderer`'s two
    /// `MobEffectFogFunction`s resolve: Blindness remaining duration in
    /// ticks (`u32::MAX` = `INFINITE_DURATION`), Darkness remaining ticks,
    /// and its `MobEffectInstance.getBlendFactor(entity, partialTick)`
    /// ramp. `None` marks the effect absent. Blindness resolves before
    /// Darkness, matching the `ger.c` driver list order.
    pub fn set_fog_mob_effects(
        &mut self,
        blindness_ticks_remaining: Option<u32>,
        darkness_ticks_remaining: Option<u32>,
        darkness_blend_factor: f32,
    ) {
        self.fog_blindness_ticks = blindness_ticks_remaining;
        self.fog_darkness_ticks = darkness_ticks_remaining;
        self.fog_darkness_blend = if darkness_blend_factor.is_finite() {
            darkness_blend_factor.clamp(0.0, 1.0)
        } else {
            1.0
        };
    }

    /// Biome `SpecialEffects` sky/fog/water-fog colours (sRGB
    /// `0.0..=1.0`) `FogRenderer.setupColor`/`ClientLevel.getSkyColor`
    /// sample at the camera.
    pub fn set_biome_sky_fog_colors(
        &mut self,
        sky_rgb: [f32; 3],
        fog_rgb: [f32; 3],
        water_fog_rgb: [f32; 3],
    ) {
        let clean = |rgb: [f32; 3]| {
            rgb.map(|v| {
                if v.is_finite() {
                    v.clamp(0.0, 1.0)
                } else {
                    1.0
                }
            })
        };
        self.biome_sky_rgb = clean(sky_rgb);
        self.biome_fog_rgb = clean(fog_rgb);
        self.biome_water_fog_rgb = clean(water_fog_rgb);
    }

    /// The medium vanilla `FogRenderer.setupColor` resolves fog colour for.
    ///
    /// Water, lava and powder snow all come from `Camera.getFluidInCamera()`
    /// evaluated at the render camera, so a third-person camera that is
    /// submerged while the player's eye is dry fogs like vanilla does. The
    /// `MobEffectFogFunction` pair resolves before water in `setupFog`'s
    /// driver list but after the lava/powder-snow mediums — blindness and
    /// darkness only ever replace the air/water range.
    fn live_vanilla_fog_override(&self) -> crate::atmosphere::VanillaFogOverride {
        use crate::atmosphere::{CameraFluid, VanillaFogOverride};
        // `FogRenderer.setupFog` resolves the camera's `FogType` first:
        // lava and powder snow win over every status effect.
        match self.world_env_camera_fluid {
            CameraFluid::Lava => return VanillaFogOverride::Lava,
            CameraFluid::PowderSnow => return VanillaFogOverride::PowderSnow,
            _ => {}
        }
        // Then the `ger.c` driver list in order: `ger$a` (blindness)
        // before `ger$b` (darkness), each gated on the effect being present.
        if let Some(ticks) = self.fog_blindness_ticks {
            return VanillaFogOverride::Blindness {
                ticks_remaining: ticks,
            };
        }
        if let Some(ticks) = self.fog_darkness_ticks {
            return VanillaFogOverride::Darkness {
                ticks_remaining: ticks,
            };
        }
        match self.world_env_camera_fluid {
            CameraFluid::Water => VanillaFogOverride::Underwater {
                biome_tint: self.biome_water_fog_rgb,
                depth_blocks: 0.0,
            },
            _ => VanillaFogOverride::None,
        }
    }

    /// Byte-compared upload of `frame_ubo`: unchanged payload ⇒ no
    /// `write_buffer` at all (`ubo_writes_skipped += 1`).
    fn write_frame_ubo_dedup(&mut self, uniforms: &FrameUniforms) {
        let bytes = bytemuck::bytes_of(uniforms);
        if self.last_frame_ubo_bytes.as_slice() == bytes {
            self.ubo_writes_skipped += 1;
            return;
        }
        self.ctx.queue.write_buffer(&self.frame_ubo, 0, bytes);
        self.last_frame_ubo_bytes.clear();
        self.last_frame_ubo_bytes.extend_from_slice(bytes);
    }

    /// (Re)create the depth attachment for `width`×`height` when needed.
    fn ensure_depth(&mut self, width: u32, height: u32) {
        if self.depth_size == (width, height) && self.depth_view.is_some() {
            return;
        }
        let texture = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("depth"),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        self.depth_view = Some(texture.create_view(&wgpu::TextureViewDescriptor::default()));
        self.depth_texture = Some(texture);
        self.depth_size = (width, height);
    }

    fn ensure_viewmodel_depth(&mut self, width: u32, height: u32) {
        let size = (width.max(1), height.max(1));
        if self.viewmodel_depth_size == size && self.viewmodel_depth_view.is_some() {
            return;
        }
        let texture = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("first-person-viewmodel-depth"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        self.viewmodel_depth_view =
            Some(texture.create_view(&wgpu::TextureViewDescriptor::default()));
        self.viewmodel_depth_texture = Some(texture);
        self.viewmodel_depth_size = size;
    }

    fn encode_title_panorama_if_active(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) -> bool {
        if !self.title_panorama_active || !self.panorama_pass.has_panorama() {
            return false;
        }
        self.panorama_pass.encode(
            encoder,
            &self.ctx.queue,
            target,
            width,
            height,
            self.title_panorama_yaw_rad,
            self.title_panorama_pitch_rad,
            self.title_panorama_fade_alpha,
        );
        true
    }

    fn celestial_weather_frame(
        &self,
        camera: &Camera,
        aspect: f32,
        fallback_world_time_ticks: u64,
    ) -> CelestialWeatherFrame {
        let sun_len2 = self.world_env_sun_dir.iter().map(|v| v * v).sum::<f32>();
        let world_time_ticks = if sun_len2 > 1.0e-6 {
            let phase = self.world_env_sun_dir[1]
                .atan2(self.world_env_sun_dir[0])
                .rem_euclid(std::f32::consts::TAU);
            ((phase / std::f32::consts::TAU) * 24_000.0).round() as u64 % 24_000
        } else {
            fallback_world_time_ticks
        };
        CelestialWeatherFrame {
            camera: *camera,
            aspect,
            world_time_ticks,
            moon_phase: self.world_env_moon_phase,
            dimension_kind: u32::from(self.world_env_dimension_kind),
            rain_level: self.world_env_rain_level,
            snowy: self.world_env_snowy,
            cloud_alpha: if self.draw_textured_cloud_deck {
                1.0
            } else {
                0.0
            },
            cloud_height: crate::world_env_pass::VANILLA_CLOUD_HEIGHT,
            time_secs: self.world_env_time_secs,
        }
    }

    /// Retain one GUI map texture. Updates upload only when its snapshot
    /// changes, never when the camera, HUD scale or viewport moves.
    pub(crate) fn set_held_map_overlay(
        &mut self,
        overlay: Option<(&Arc<HudMap>, UiRect)>,
        assets: Option<&VanillaAtlasExtras>,
    ) {
        self.held_map_viewport = overlay.map(|(_, rect)| rect);
        let Some((map, _)) = overlay else { return };
        if self.held_map_texture.as_ref().is_some_and(|cached| {
            Arc::ptr_eq(&cached.source, map) && cached.with_assets == assets.is_some()
        }) {
            return;
        }
        let size = wgpu::Extent3d {
            width: MAP_EDGE as u32,
            height: MAP_EDGE as u32,
            depth_or_array_layers: 1,
        };
        let cached = self.held_map_texture.get_or_insert_with(|| {
            let texture = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("held-map"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: OFFSCREEN_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let bind_group = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("held-map"),
                    layout: &self.ui_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&self.ui_sampler),
                        },
                    ],
                });
            HeldMapTexture {
                texture,
                bind_group,
                source: map.clone(),
                with_assets: assets.is_some(),
            }
        });
        let pixels = compose_map_pixels(map, assets);
        self.ctx.queue.write_texture(
            cached.texture.as_image_copy(),
            bytemuck::cast_slice(&pixels),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.width * 4),
                rows_per_image: Some(size.height),
            },
            size,
        );
        cached.source = map.clone();
        cached.with_assets = assets.is_some();
    }

    /// Upload/replace the `client-ui` RGBA framebuffer texture. `rgba` must
    /// be `width * height * 4` bytes.
    pub fn update_ui_framebuffer(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(), RendererError> {
        if width == 0 || height == 0 {
            self.ui_texture = None;
            self.ui_view = None;
            self.ui_bind_group = None;
            self.ui_size = (0, 0);
            return Ok(());
        }
        if rgba.len() != crate::ui_rgba_len(width, height) {
            return Err(RendererError::Surface(format!(
                "UI framebuffer is {} bytes, expected {}",
                rgba.len(),
                crate::ui_rgba_len(width, height)
            )));
        }
        if self.ui_size != (width, height) || self.ui_texture.is_none() {
            let texture = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("ui-framebuffer"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: OFFSCREEN_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            self.ui_bind_group = Some(self.ctx.device.create_bind_group(
                &wgpu::BindGroupDescriptor {
                    label: Some("ui-bind-group"),
                    layout: &self.ui_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&self.ui_sampler),
                        },
                    ],
                },
            ));
            self.ui_texture = Some(texture);
            self.ui_view = Some(view);
            self.ui_size = (width, height);
        }
        self.ctx.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: self.ui_texture.as_ref().expect("created above"),
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.ui_cpu_raster_uploads += 1;
        Ok(())
    }

    /// Replace the item-icon atlas texture (`binding 3` of the ui_quad
    /// bind group) with a freshly packed [`megu_ui::draw::ItemIconAtlas`]
    /// and rebuild the overlay bind group around it. Called once after
    /// the asset bundle lands — steady frames never touch this.
    /// `is_empty()` atlases keep the transparent placeholder bound.
    pub fn upload_item_icon_atlas(&mut self, atlas: &megu_ui::draw::ItemIconAtlas) {
        if atlas.is_empty() {
            return;
        }
        let texture = create_srgb_color_texture(
            &self.ctx.device,
            "ui-icon-atlas",
            atlas.width,
            atlas.height,
            1,
        );
        write_rgba8_subresource(
            &self.ctx.queue,
            texture.as_image_copy(),
            texture.size(),
            &atlas.rgba,
        );
        self.ui_quad.icon_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.ui_quad._icon_texture = texture;
        self.rebuild_ui_quad_bind_group();
    }

    /// Replace the UI font sheet (`binding 1` of the ui_quad bind group) with
    /// a freshly baked [`megu_ui::draw::FontAtlas`] — the built-in tiles plus
    /// every `bitmap` provider cell the installed font chain resolved — and
    /// rebuild the overlay bind group around it.
    ///
    /// The sheet is rebuilt once per font install, right after
    /// `megu_ui::font_cjk::install_external_font`; it grows downwards, so the
    /// built-in tiles keep their coordinates and only the texture size and the
    /// provider UVs change.
    pub fn upload_font_atlas(&mut self, atlas: &megu_ui::draw::FontAtlas) {
        if atlas.width == 0 || atlas.height == 0 {
            return;
        }
        if atlas.rgba.len() < (atlas.width as usize * atlas.height as usize * 4) {
            return;
        }
        let texture = create_linear_data_texture(
            &self.ctx.device,
            "ui-font-atlas",
            atlas.width,
            atlas.height,
            1,
        );
        write_rgba8_subresource(
            &self.ctx.queue,
            texture.as_image_copy(),
            texture.size(),
            &atlas.rgba,
        );
        self.ui_quad.font_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.ui_quad._font_texture = texture;
        self.rebuild_ui_quad_bind_group();
    }

    /// Replace the GUI-sprite atlas texture (`binding 5` of the ui_quad
    /// bind group) with a freshly packed [`megu_ui::draw::GuiSpriteAtlas`]
    /// — the decoded vanilla `widget/*` chrome — and rebuild the overlay
    /// bind group around it. Called once after the client JAR lands;
    /// `is_empty()` atlases keep the transparent placeholder bound.
    pub fn upload_gui_sprite_atlas(&mut self, atlas: &megu_ui::draw::GuiSpriteAtlas) {
        if atlas.is_empty() || atlas.width == 0 || atlas.height == 0 {
            return;
        }
        let texture = create_srgb_color_texture(
            &self.ctx.device,
            "ui-sprite-atlas",
            atlas.width,
            atlas.height,
            1,
        );
        write_rgba8_subresource(
            &self.ctx.queue,
            texture.as_image_copy(),
            texture.size(),
            &atlas.rgba,
        );
        self.ui_quad.sprite_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.ui_quad._sprite_texture = texture;
        self.rebuild_ui_quad_bind_group();
    }

    /// Recreate `ui_quad.bind_group` around the current texture views —
    /// shared by [`upload_item_icon_atlas`] / [`upload_gui_sprite_atlas`].
    fn rebuild_ui_quad_bind_group(&mut self) {
        self.ui_quad.bind_group = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("ui-quad-bind-group"),
                layout: &self.title_branding.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.ui_quad.uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&self.ui_quad.font_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.ui_quad.font_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&self.ui_quad.icon_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::Sampler(&self.ui_quad.font_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::TextureView(&self.ui_quad.sprite_view),
                    },
                ],
            });
        self.ui_bundle_key = None;
        self.ui_bundle = None;
    }

    /// Upload a [`tessellate_draw_list`](megu_ui::draw::tessellate_draw_list)
    /// mesh for the GPU-quad UI overlay: rewrites only the 16-byte
    /// screen-size uniform plus the dynamic vertex/index buffers (grown,
    /// never shrunk). The static font atlas uploaded at construction is
    /// bound every draw. Empty meshes disable the overlay draw.
    pub fn update_ui_mesh(&mut self, width: u32, height: u32, mesh: &UiMesh) {
        self.update_ui_mesh_parts(width, height, &mesh.vertices, &mesh.indices);
    }

    /// [`update_ui_mesh`] over borrowed vertex/index slices — the shape
    /// [`megu_ui::retained_cache::UiRetainedCache::composite`] returns,
    /// so the retained UI batch uploads without materializing a
    /// `UiMesh`.
    pub fn update_ui_mesh_parts(
        &mut self,
        width: u32,
        height: u32,
        vertices: &[megu_ui::draw::UiVertex],
        indices: &[u32],
    ) {
        let uniforms = [width.max(1) as f32, height.max(1) as f32, 0.0, 0.0];
        self.ctx
            .queue
            .write_buffer(&self.ui_quad.uniform, 0, bytemuck::cast_slice(&uniforms));
        self.ui_quad.index_count = indices.len() as u32;
        if self.ui_quad.index_count == 0 {
            return;
        }
        self.ui_quad_vertex_scratch.clear();
        self.ui_quad_vertex_scratch
            .extend(vertices.iter().map(|v| UiQuadVertex {
                position: v.position,
                uv: v.uv,
                color: v.color,
            }));
        let vbytes = (self.ui_quad_vertex_scratch.len() * 32) as u64;
        if vbytes > self.ui_quad.vertex_capacity {
            self.ui_quad.vertex_capacity = vbytes * 2;
            self.ui_quad.vertices = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ui-quad-vertices"),
                size: self.ui_quad.vertex_capacity,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        let ibytes = (indices.len() * 4) as u64;
        if ibytes > self.ui_quad.index_capacity {
            self.ui_quad.index_capacity = ibytes * 2;
            self.ui_quad.indices = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ui-quad-indices"),
                size: self.ui_quad.index_capacity,
                usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        let quad = &self.ui_quad;
        self.ctx.queue.write_buffer(
            &quad.vertices,
            0,
            bytemuck::cast_slice(&self.ui_quad_vertex_scratch),
        );
        self.ctx
            .queue
            .write_buffer(&quad.indices, 0, bytemuck::cast_slice(indices));
    }

    /// Draw the UI-quad overlay into `pass`, replaying the pre-recorded
    /// `RenderBundle` while the quad buffer identities and index count
    /// match. Vertex content flows through `write_buffer` on the same
    /// buffers, so identical counts replay fresh content without
    /// re-encoding — only a grow-realloc or count change re-records.
    fn draw_ui_quads(&mut self, pass: &mut wgpu::RenderPass<'_>) {
        let key = UiBundleKey {
            index_count: self.ui_quad.index_count,
            vertex_capacity: self.ui_quad.vertex_capacity,
            index_capacity: self.ui_quad.index_capacity,
        };
        if self.ui_bundle_key == Some(key) {
            if let Some(bundle) = &self.ui_bundle {
                pass.execute_bundles(std::iter::once(bundle));
                self.ui_bundle_hits += 1;
                return;
            }
        }
        let mut bundle_encoder =
            self.ctx
                .device
                .create_render_bundle_encoder(&wgpu::RenderBundleEncoderDescriptor {
                    label: Some("ui-quad-bundle"),
                    color_formats: &[Some(self.target_format)],
                    depth_stencil: None,
                    sample_count: 1,
                    multiview: None,
                });
        bundle_encoder.set_pipeline(&self.ui_quad.pipeline);
        bundle_encoder.set_bind_group(0, Some(&self.ui_quad.bind_group), &[]);
        bundle_encoder.set_vertex_buffer(0, Some(self.ui_quad.vertices.slice(..)));
        bundle_encoder.set_index_buffer(self.ui_quad.indices.slice(..), wgpu::IndexFormat::Uint32);
        bundle_encoder.draw_indexed(0..self.ui_quad.index_count, 0, 0..1);
        let bundle = bundle_encoder.finish(&wgpu::RenderBundleDescriptor {
            label: Some("ui-quad-bundle"),
        });
        pass.execute_bundles(std::iter::once(&bundle));
        self.ui_bundle = Some(bundle);
        self.ui_bundle_key = Some(key);
    }

    // -------------------------------------------------------------------
    // Runtime `MEGU EDITION` title branding
    // -------------------------------------------------------------------

    /// Upload one banner RGBA image as a `UI_QUAD_WGSL`-bound texture:
    /// the shared screen-size uniform, the new texture view and the
    /// shared nearest UI sampler. Malformed CPU payloads (dimension or
    /// byte-count mismatch) fail closed to `None` — no GPU state.
    fn upload_brand_texture(
        &self,
        image: &crate::title_branding::RgbaImage,
        label: &str,
    ) -> Option<BrandingQuadGpu> {
        let expected = image.width as usize * image.height as usize * 4;
        if image.width == 0 || image.height == 0 || image.rgba.len() != expected {
            return None;
        }
        let texture =
            create_srgb_color_texture(&self.ctx.device, label, image.width, image.height, 1);
        write_rgba8_subresource(
            &self.ctx.queue,
            texture.as_image_copy(),
            texture.size(),
            &image.rgba,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &self.title_branding.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.ui_quad.uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.ui_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&self.ui_quad.icon_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::Sampler(&self.ui_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::TextureView(&self.ui_quad.sprite_view),
                    },
                ],
            });
        Some(BrandingQuadGpu {
            _texture: texture,
            bind_group,
        })
    }

    /// Install (or replace) the title-screen banner textures: the JAR's
    /// `minecraft.png` wordmark and the `edition.png` strip already
    /// patched in memory to `MEGU EDITION`. `None` disables that quad.
    /// One-time PCIe upload at boot — steady frames touch nothing here.
    pub fn set_title_branding(
        &mut self,
        logo: Option<&crate::title_branding::RgbaImage>,
        edition: Option<&crate::title_branding::RgbaImage>,
    ) {
        self.title_branding.logo =
            logo.and_then(|img| self.upload_brand_texture(img, "title-branding-logo"));
        self.title_branding.edition =
            edition.and_then(|img| self.upload_brand_texture(img, "title-branding-edition"));
        // Texture identity changed: re-check the draw gates on the next
        // `update_title_branding` even if the rects did not move.
        self.title_branding.mesh_key = None;
    }

    /// Per-frame title layout: destination rects in UI pixel space for
    /// the logo and edition quads, plus the tessellated splash glyph
    /// mesh (sampled against the font atlas). `None` hides a quad; all
    /// `None` keeps the branding pass fully silent off the title screen.
    /// Rewrites the small vertex/index buffers only when the layout key
    /// moved — steady title frames rewrite nothing.
    pub fn update_title_branding(
        &mut self,
        logo_rect: Option<[f32; 4]>,
        edition_rect: Option<[f32; 4]>,
        splash: Option<&UiMesh>,
    ) {
        // Splash identity = index count + a cheap FNV-1a over its vertex
        // positions/uvs, so a changed line or moved anchor re-uploads.
        let splash_key = splash.map_or(0u64, |mesh| {
            let mut hash = Fnv1a64::new();
            for v in &mesh.vertices {
                for f in [v.position[0], v.position[1], v.uv[0], v.uv[1]] {
                    hash.update(&f.to_bits().to_le_bytes());
                }
            }
            hash.finish().wrapping_add(mesh.indices.len() as u64)
        });
        let key = (logo_rect, edition_rect, splash_key);
        if self.title_branding.mesh_key == Some(key) {
            return;
        }
        self.title_branding.mesh_key = Some(key);
        self.title_branding.logo_draw = logo_rect.is_some() && self.title_branding.logo.is_some();
        self.title_branding.edition_draw =
            edition_rect.is_some() && self.title_branding.edition.is_some();

        // Fixed 8-vertex buffer: logo quad at 0..4, edition at 4..8.
        // Absent quads write degenerate (never-drawn) zero verts.
        let mut verts = [UiQuadVertex::default(); 8];
        for (slot, rect) in [logo_rect, edition_rect].into_iter().enumerate() {
            let Some([x, y, w, h]) = rect else {
                continue;
            };
            let (l, t, r, b) = (x, y, x + w, y + h);
            verts[slot * 4] = UiQuadVertex {
                position: [l, t],
                uv: [0.0, 0.0],
                color: [1.0; 4],
            };
            verts[slot * 4 + 1] = UiQuadVertex {
                position: [l, b],
                uv: [0.0, 1.0],
                color: [1.0; 4],
            };
            verts[slot * 4 + 2] = UiQuadVertex {
                position: [r, b],
                uv: [1.0, 1.0],
                color: [1.0; 4],
            };
            verts[slot * 4 + 3] = UiQuadVertex {
                position: [r, t],
                uv: [1.0, 0.0],
                color: [1.0; 4],
            };
        }
        self.ctx.queue.write_buffer(
            &self.title_branding.vertices,
            0,
            bytemuck::cast_slice(&verts),
        );

        // Splash glyph mesh into the grow-only buffers (same pattern as
        // `update_ui_mesh`).
        let branding = &mut self.title_branding;
        branding.splash_index_count = splash.map_or(0, |m| m.indices.len() as u32);
        branding.vertex_scratch.clear();
        if let Some(mesh) = splash {
            branding
                .vertex_scratch
                .extend(mesh.vertices.iter().map(|v| UiQuadVertex {
                    position: v.position,
                    uv: v.uv,
                    color: v.color,
                }));
            let vbytes = (branding.vertex_scratch.len() * 32) as u64;
            if vbytes > branding.splash_vertex_capacity {
                branding.splash_vertex_capacity = vbytes * 2;
                branding.splash_vertices = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("title-splash-vertices"),
                    size: branding.splash_vertex_capacity,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
            }
            let ibytes = (mesh.indices.len() * 4) as u64;
            if ibytes > branding.splash_index_capacity {
                branding.splash_index_capacity = ibytes * 2;
                branding.splash_indices = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("title-splash-indices"),
                    size: branding.splash_index_capacity,
                    usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
            }
            self.ctx.queue.write_buffer(
                &branding.splash_vertices,
                0,
                bytemuck::cast_slice(&branding.vertex_scratch),
            );
            self.ctx.queue.write_buffer(
                &branding.splash_indices,
                0,
                bytemuck::cast_slice(&mesh.indices),
            );
        }
    }

    /// `true` when a title-branding draw is armed (banner quads or the
    /// splash mesh) — the UI overlay pass opens for either UI quads or
    /// this.
    fn title_branding_pending(&self) -> bool {
        let b = &self.title_branding;
        b.logo_draw || b.edition_draw || b.splash_index_count > 0
    }

    /// Draw the title branding into `pass` after the UI quads: the
    /// wordmark and `MEGU EDITION` strips with their own texture bind
    /// groups, then the splash glyphs through `ui_quad`'s font-atlas
    /// bind group — all through the same `UI_QUAD_WGSL` pipeline.
    fn draw_title_branding(&self, pass: &mut wgpu::RenderPass<'_>) {
        let b = &self.title_branding;
        if !self.title_branding_pending() {
            return;
        }
        pass.set_pipeline(&self.ui_quad.pipeline);
        pass.set_vertex_buffer(0, b.vertices.slice(..));
        pass.set_index_buffer(b.indices.slice(..), wgpu::IndexFormat::Uint32);
        if b.logo_draw {
            if let Some(quad) = &b.logo {
                pass.set_bind_group(0, Some(&quad.bind_group), &[]);
                pass.draw_indexed(0..6, 0, 0..1);
            }
        }
        if b.edition_draw {
            if let Some(quad) = &b.edition {
                pass.set_bind_group(0, Some(&quad.bind_group), &[]);
                pass.draw_indexed(6..12, 0, 0..1);
            }
        }
        if b.splash_index_count > 0 {
            pass.set_bind_group(0, Some(&self.ui_quad.bind_group), &[]);
            pass.set_vertex_buffer(0, b.splash_vertices.slice(..));
            pass.set_index_buffer(b.splash_indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..b.splash_index_count, 0, 0..1);
        }
    }

    /// Encode one frame into `view`: sky clear + opaque + translucent +
    /// (optional) UI blit. `sky` supplies the clear color.
    pub fn render_to_view(
        &mut self,
        view: &wgpu::TextureView,
        width: u32,
        height: u32,
        sky: &SkyFogOutput,
    ) {
        let params = AtmosphereParams {
            fog_rgb: sky.fog_rgb,
            sky_horizon_rgb: sky.fog_rgb,
            ..AtmosphereParams::default()
        };
        self.render_to_view_with_env(
            view,
            width,
            height,
            sky,
            &BiomeAtmosphereBlender::new(params),
            &ChunkFadeTracker::new(),
            DEMO_WORLD_TIME_TICKS,
            &[],
        );
    }

    /// Render the live window with the current biome, depth tint, chunk
    /// fade progress, live world time and dynamic colored lights.
    /// Requires a camera set by `set_camera` for world draws.
    ///
    /// `world_time_ticks` is the authoritative server clock
    /// (`set_time` day-time); `lights` carries this frame's VFX1 dynamic
    /// point lights (empty slice renders the ambient-only path).
    #[allow(clippy::too_many_arguments)]
    pub fn render_to_view_with_env(
        &mut self,
        view: &wgpu::TextureView,
        width: u32,
        height: u32,
        sky: &SkyFogOutput,
        atmosphere: &BiomeAtmosphereBlender,
        chunk_fades: &ChunkFadeTracker,
        world_time_ticks: u64,
        lights: &[DynamicColoredLight],
    ) {
        self.render_to_view_with_env_and_rain(
            view,
            width,
            height,
            sky,
            atmosphere,
            chunk_fades,
            world_time_ticks,
            lights,
            0.0,
        );
    }

    /// Live-window variant that supplies the already-smoothed precipitation
    /// amount to the existing spare shadow-uniform lane. Kept separate so
    /// the established public renderer API remains source-compatible.
    #[allow(clippy::too_many_arguments)]
    pub fn render_to_view_with_env_and_rain(
        &mut self,
        view: &wgpu::TextureView,
        width: u32,
        height: u32,
        sky: &SkyFogOutput,
        atmosphere: &BiomeAtmosphereBlender,
        chunk_fades: &ChunkFadeTracker,
        world_time_ticks: u64,
        lights: &[DynamicColoredLight],
        rain_wetness: f32,
    ) {
        self.ensure_depth(width, height);
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame"),
            });
        let title_panorama =
            self.encode_title_panorama_if_active(&mut encoder, view, width, height);
        if !title_panorama && self.window_camera.get().is_some() {
            self.encode_window_composed_world(
                &mut encoder,
                view,
                (width, height),
                sky,
                atmosphere,
                chunk_fades,
                world_time_ticks,
                lights,
                rain_wetness,
            );
        } else if !title_panorama {
            // No camera => no composed pass; still run the per-frame upload
            // boundary so queued section uploads keep draining.
            self.begin_render_upload_frame();
            self.record_world_without_camera(&mut encoder, view, sky);
        }
        self.encode_gameplay_screen_overlay(&mut encoder, view, width, height);
        self.record_ui_overlay(&mut encoder, view, width, height);
        self.ctx.queue.submit([encoder.finish()]);
    }

    fn record_world_without_camera(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        sky: &SkyFogOutput,
    ) {
        // `sky` still carries `setupColor`'s sRGB triple; the attachment wants
        // the linear value the world fragments would have written.
        let clear = srgb_rgb_to_linear(sky.fog_rgb);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("terrain"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: f64::from(clear[0]),
                        g: f64::from(clear[1]),
                        b: f64::from(clear[2]),
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: self.depth_view.as_ref().expect("depth ensured"),
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    // Same transient-depth policy as the composed pass:
                    // TBDR keeps the tile on-chip when no Hi-Z or
                    // post pass consumes it afterwards.
                    store: self.depth_store_op(),
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &self.frame_bind_group, &[]);
        if let Some(scene) = &self.scene {
            if scene.opaque_index_count > 0 {
                pass.set_pipeline(&self.terrain_pipeline);
                pass.set_vertex_buffer(0, scene.opaque_vertices.slice(..));
                pass.set_index_buffer(scene.opaque_indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..scene.opaque_index_count, 0, 0..1);
            }
            if scene.translucent_index_count > 0 {
                pass.set_pipeline(&self.translucent_pipeline);
                pass.set_vertex_buffer(0, scene.translucent_vertices.slice(..));
                pass.set_index_buffer(
                    scene.translucent_indices.slice(..),
                    wgpu::IndexFormat::Uint32,
                );
                pass.draw_indexed(0..scene.translucent_index_count, 0, 0..1);
            }
        }
        if !self.live_sections.is_empty() {
            pass.set_pipeline(&self.terrain_pipeline);
            for section in self.live_sections.values() {
                if section.arena.is_some() || section.terrain.opaque_index_count == 0 {
                    continue;
                }
                pass.set_bind_group(0, &section.bind_group, &[]);
                pass.set_vertex_buffer(0, section.terrain.opaque_vertices.slice(..));
                pass.set_index_buffer(
                    self.shared_quad_index_buffer.slice(..),
                    wgpu::IndexFormat::Uint32,
                );
                pass.draw_indexed(0..section.terrain.opaque_index_count, 0, 0..1);
            }
            // No camera in this path => no facing cull; every
            // committed live range of each region draws positionally
            // through the shared index buffer.
            if !self.region_arenas.is_empty() {
                pass.set_pipeline(&self.terrain_region_pipeline);
                pass.set_index_buffer(
                    self.shared_quad_index_buffer.slice(..),
                    wgpu::IndexFormat::Uint32,
                );
                for arena in self.region_arenas.values() {
                    if arena.draw_empty() {
                        continue;
                    }
                    pass.set_bind_group(0, &arena.bind_group, &[]);
                    pass.set_vertex_buffer(0, arena.vertex_buffer.slice(..));
                    arena.for_each_live_range(|start, end| {
                        pass.draw_indexed(start..end, 0, 0..1);
                    });
                }
            }
            pass.set_pipeline(&self.translucent_pipeline);
            for section in self.live_sections.values() {
                if section.terrain.translucent_index_count == 0 {
                    continue;
                }
                pass.set_bind_group(0, &section.bind_group, &[]);
                pass.set_vertex_buffer(0, section.terrain.translucent_vertices.slice(..));
                pass.set_index_buffer(
                    section.terrain.translucent_indices.slice(..),
                    wgpu::IndexFormat::Uint32,
                );
                pass.draw_indexed(0..section.terrain.translucent_index_count, 0, 0..1);
            }
        }
    }

    /// UI draws at native resolution above the world and screen overlays.
    fn record_ui_overlay(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) {
        let draw_quads = self.ui_quad.index_count > 0;
        let draw_branding = self.title_branding_pending();
        let map = self
            .held_map_texture
            .as_ref()
            .zip(self.held_map_viewport)
            .filter(|(_, rect)| {
                rect.x >= 0
                    && rect.y >= 0
                    && rect.w > 0
                    && rect.h > 0
                    && rect.right() <= width as i32
                    && rect.bottom() <= height as i32
            });
        if !draw_quads && !draw_branding && self.ui_bind_group.is_none() && map.is_none() {
            return;
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ui-overlay"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });

        if let Some((map, rect)) = map {
            pass.set_pipeline(&self.ui_pipeline);
            pass.set_bind_group(0, &map.bind_group, &[]);
            pass.set_viewport(
                rect.x as f32,
                rect.y as f32,
                rect.w as f32,
                rect.h as f32,
                0.0,
                1.0,
            );
            pass.draw(0..3, 0..1);
            pass.set_viewport(0.0, 0.0, width as f32, height as f32, 0.0, 1.0);
        }
        if draw_quads || draw_branding {
            if draw_quads {
                self.draw_ui_quads(&mut pass);
                self.ui_gpu_quad_frames += 1;
            }
            if draw_branding {
                self.draw_title_branding(&mut pass);
                self.title_branding_frames += 1;
            }
        } else if let Some(ui_bind_group) = &self.ui_bind_group {
            pass.set_pipeline(&self.ui_pipeline);
            pass.set_bind_group(0, ui_bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
    }

    /// Window camera renders the live world at its true server time —
    /// day/night cycle, moon-phase cascades and VFX1 dynamic lights all
    /// follow `world_time_ticks`/`lights` exactly like the offscreen
    /// composed-frame path.
    #[allow(clippy::too_many_arguments)]
    fn encode_window_composed_world(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        size: (u32, u32),
        sky: &SkyFogOutput,
        atmosphere: &BiomeAtmosphereBlender,
        chunk_fades: &ChunkFadeTracker,
        world_time_ticks: u64,
        lights: &[DynamicColoredLight],
        rain_wetness: f32,
    ) {
        let (width, height) = size;
        let camera = self.window_camera.get().expect("checked by caller");
        let aspect = width.max(1) as f32 / height.max(1) as f32;
        self.prepare_shadow(&camera, aspect, world_time_ticks, sky.fog_end);
        if let Some(stable) = self.frame_stable_shadow.as_mut() {
            stable.uniforms.sun_direction[3] = if rain_wetness.is_finite() {
                rain_wetness.clamp(0.0, 1.0)
            } else {
                0.0
            };
        }
        let decision = self.shadow_decision(&camera, 0, world_time_ticks);
        self.dispatch_shadow_work(encoder, &camera, aspect, decision);

        let atmo = atmosphere.current();
        self.water_depth_tint = [
            atmo.depth_tint_rgb[0],
            atmo.depth_tint_rgb[1],
            atmo.depth_tint_rgb[2],
            atmo.depth_tint_strength,
        ];
        let sun = compute_sun_direction(world_time_ticks);
        let env = CompositeEnvUniforms {
            sun: [sun[0], sun[1], sun[2], atmo.sun_intensity],
            ambient: [
                atmo.ambient_rgb[0],
                atmo.ambient_rgb[1],
                atmo.ambient_rgb[2],
                f32::from(self.gamma_pct) / 100.0,
            ],
            // `w` is the frame's `constantAmbientLight` bit — the Nether's
            // flat `0.9` face shade, which is frame state rather than
            // per-section or per-vertex state.
            atmo: [
                atmo.fog_density,
                0.0,
                1.0,
                constant_ambient_light_bit(self.world_env_dimension_kind),
            ],
            depth_tint: [
                atmo.depth_tint_rgb[0],
                atmo.depth_tint_rgb[1],
                atmo.depth_tint_rgb[2],
                atmo.depth_tint_strength,
            ],
            // Same rung as the dome's `render_params.x`: tier 0 emits the
            // computed linear value untouched, exactly like vanilla 1.21.1.
            tone: [sky_tier(self.shadow_quality), 0.0, 0.0, 0.0],
        };
        self.write_env_ubo_dedup(&env);
        let uniforms = pack_vfx1_lights(lights, self.shadow_quality);
        let union_mask = self.lit_union_light_mask(&uniforms);
        let lights = VfxLightsGpu::from(&uniforms.with_region_light_mask(union_mask));
        self.write_lights_ubo_dedup(&lights);
        self.write_frame_uniforms(
            &camera,
            aspect,
            sky.fog_rgb,
            sky.fog_start,
            sky.fog_end,
            world_time_ticks,
        );
        // Pending uploads may all be admitted by this frame's drain inside
        // `encode_composed_world`, so reserve draw slots for them too.
        // A bucketed section submits up to `DIRECTION_BUCKETS` opaque
        // draws on the fallback path (arena records merge into fewer).
        // Portal destination passes re-run this same estimate per gate —
        // `scratch.draws` is cleared and the draw UBO rewritten per
        // composed call, so one frame's worth covers every pass.
        let draws = (self.live_sections.len() + self.pending_uploads.len())
            * (DIRECTION_BUCKETS + 1)
            // scene + translucent + one GPU-indirect arena slot
            + 3
            + self.subworld_gpu.entry_count()
            + self.shaped_terrain_gpu.entry_count()
            + self.subworld_gpu.batch_count()
            + usize::from(self.entity_ber.is_some())
            + self.particle_draw_slots();
        self.ensure_draw_capacity(draws.max(8));
        // Vanilla clears the world pass with `setupColor`'s fog colour at
        // alpha 0 (`RenderSystem.clear(16640)` runs right after the fog
        // setup), so the clear colour IS the fog colour — never a blend of an
        // unrelated sky palette. It is also the *same* linear value the frame
        // uniform carries: wgpu converts a clear value for an `_SRGB`
        // attachment from linear on store, and on a non-sRGB target the world
        // fragments write linear values too, so the decode is unconditional.
        let clear_rgb = srgb_rgb_to_linear(sky.fog_rgb);
        // `render_scale < 100%`: the world pass draws into the reduced-res
        // target and the spatial-sharpen pass upscales it onto `view`
        // before the caller's UI overlay (matching the offscreen path).
        let (world_w, world_h) = self.render_scale.scaled_dimensions(width, height);
        // Seamless portal destination views render FIRST: they reuse the
        // shared frame depth and Hi-Z state, and the main composed pass
        // below clears/rebuilds both for the main camera — next frame's
        // cull never observes a portal camera's pyramid. No staged gates
        // ⇒ both helpers return before touching any resource.
        self.encode_seamless_portal_destination_passes(
            encoder,
            (world_w, world_h),
            sky,
            chunk_fades,
            world_time_ticks,
            &camera,
        );
        if (world_w, world_h) != (width, height) {
            self.ensure_scaled_target(world_w, world_h);
            let target_view = self
                .scaled_target
                .as_ref()
                .map(|t| t.view.clone())
                .expect("ensured above");
            self.encode_composed_world(
                encoder,
                &ComposedWorldTarget {
                    view: &target_view,
                    size: (world_w, world_h),
                    view_proj: camera.view_projection(world_w as f32 / world_h as f32),
                    camera,
                    clear_rgb,
                    chunk_fades,
                    camera_position: camera.position,
                    focal_y_px: camera_focal_y_px(&camera, world_h),
                    world_time_ticks,
                },
            );
            self.encode_seamless_portal_masked_passes(
                encoder,
                &target_view,
                (world_w, world_h),
            );
            self.encode_sharpen_upscale(encoder, view, (world_w, world_h));
        } else {
            self.encode_composed_world(
                encoder,
                &ComposedWorldTarget {
                    view,
                    size: (width, height),
                    view_proj: camera.view_projection(aspect),
                    camera,
                    clear_rgb,
                    chunk_fades,
                    camera_position: camera.position,
                    focal_y_px: camera_focal_y_px(&camera, height),
                    world_time_ticks,
                },
            );
            self.encode_seamless_portal_masked_passes(encoder, view, (world_w, world_h));
        }
    }

    /// Keep the color attachment at the exact extent used by the depth and
    /// fullscreen passes. Both offscreen entry points share it.
    fn prepare_offscreen_target(
        &mut self,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
    ) -> wgpu::TextureView {
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        if let Some(target) = &self.offscreen_target {
            if target.texture.size() == size && target.texture.format() == format {
                return target.view.clone();
            }
        }
        let texture = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen-target"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.offscreen_target = Some(OffscreenTarget {
            texture,
            view: view.clone(),
        });
        view
    }

    fn read_offscreen_target(
        &mut self,
        mut encoder: wgpu::CommandEncoder,
    ) -> Result<Vec<u8>, RendererError> {
        let texture = &self
            .offscreen_target
            .as_ref()
            .expect("offscreen target prepared")
            .texture;
        let size = texture.size();
        let (width, height) = (size.width, size.height);
        let padded_bpr = crate::aligned_copy_bytes_per_row(width);
        let buf_size = u64::from(padded_bpr) * u64::from(height);
        if self
            .offscreen_readback
            .as_ref()
            .is_none_or(|buffer| buffer.size() < buf_size)
        {
            self.offscreen_readback =
                Some(self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("offscreen-readback"),
                    size: buf_size,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                }));
        }
        let buffer = self
            .offscreen_readback
            .as_ref()
            .expect("readback allocated");
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bpr),
                    rows_per_image: Some(height),
                },
            },
            size,
        );
        self.ctx.queue.submit([encoder.finish()]);
        // Readback completes and unmaps before the next frame can reuse it.
        let result = map_rgba_readback(&self.ctx.device, buffer, width, padded_bpr, height);
        if result.is_err() {
            // An unsuccessful map may leave the buffer unavailable for copies.
            self.offscreen_readback = None;
        }
        result
    }

    /// Render a frame to an offscreen RGBA target and read the pixels back.
    /// Works headless wherever `wgpu` finds any adapter (llvmpipe/lavapipe
    /// included). `ui_rgba` is the `client-ui` framebuffer, or `None`.
    pub fn render_offscreen_rgba(
        &mut self,
        width: u32,
        height: u32,
        camera: &Camera,
        ui_rgba: Option<&[u8]>,
    ) -> Result<Vec<u8>, RendererError> {
        if let Some(rgba) = ui_rgba {
            self.update_ui_framebuffer(width, height, rgba)?;
        }
        let sky = self.set_camera(camera, width.max(1) as f32 / height.max(1) as f32);
        let view = self.prepare_offscreen_target(width, height, OFFSCREEN_FORMAT);
        self.render_to_view(&view, width, height, &sky);

        let encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("readback"),
            });
        self.read_offscreen_target(encoder)
    }

    // ---------------------------------------------------------------------
    // Composed frame: terrain + 6-DOF sub-worlds + instanced parts +
    // clouds/planets + VFX lights + atmosphere + UI at native scale
    // ---------------------------------------------------------------------

    /// Negotiate and activate a built-in shadow quality preset. Returns the
    /// quality the GPU actually supports; a change invalidates the
    /// dirty-only shadow cache so the next composed frame re-renders.
    pub fn set_shadow_quality(&mut self, requested: BuiltinShadowQuality) -> BuiltinShadowQuality {
        let mut negotiated = negotiate_builtin_shadow_quality(requested, &self.ctx.report.caps);
        // The adapter report is not a device allocation guarantee. Check the
        // actual logical-device limits before offering a map-backed preset.
        let limits = self.ctx.device.limits();
        while negotiated.config().cascade_count > 0
            && (negotiated.config().map_resolution > limits.max_texture_dimension_2d
                || negotiated.config().cascade_count > limits.max_texture_array_layers
                || limits.max_bind_groups < 4)
        {
            negotiated = match negotiated {
                BuiltinShadowQuality::High => BuiltinShadowQuality::Medium,
                BuiltinShadowQuality::Medium | BuiltinShadowQuality::Natural => {
                    BuiltinShadowQuality::Low
                }
                _ => BuiltinShadowQuality::Off,
            };
        }
        if negotiated != self.shadow_quality {
            self.shadow_cache.invalidate();
            self.shadow = None;
            self.shadow_gpu_epoch += 1;
            self.shadow_active = false;
            self.last_shadow_camera = None;
            self.pending_cascade_layers = 0;
            self.rendered_orthos = [CascadeOrtho {
                center: [0.0; 3],
                radius: 0.0,
                depth_radius: 0.0,
                axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            }; 3];
            self.rendered_lvp = [[[0.0; 4]; 4]; 3];
        }
        self.shadow_quality = negotiated;
        negotiated
    }

    /// Allocated depth-map bytes, including each depth-array layer. This
    /// matches `CascadeConfig::depth_array_bytes()` for the active preset.
    pub fn shadow_allocated_bytes(&self) -> u64 {
        self.shadow
            .as_ref()
            .map_or(0, |s| s.config.depth_array_bytes())
    }

    /// Light map parameters for `world_time_ticks` from the live world
    /// state: dimension ambient floor, world clock, rain, gamma, the
    /// status-effect lanes from [`Self::set_light_effect_state`] and the
    /// torch-flicker accumulator. `sky_flash` stays `false` because nothing
    /// publishes `getSkyFlashTime` yet.
    fn live_light_texture_params(
        &self,
        world_time_ticks: u64,
    ) -> crate::lightmap::LightTextureParams {
        let tick = self.block_flicker_tick.unwrap_or(0);
        crate::lightmap::LightTextureParams {
            sky_darken: crate::lightmap::vanilla_sky_darken(
                world_time_ticks,
                self.world_env_rain_level,
                0.0,
            ),
            sky_flash: false,
            block_flicker: self.block_flicker,
            gamma: crate::lightmap::LightTextureParams::gamma_from_percent(self.gamma_pct),
            night_vision_factor: self.light_night_vision,
            darkness_factor: self.light_darkness,
            // The renderer's clock is a whole-tick counter, so the gate is
            // sampled without a partial-tick offset.
            darkness_pulse: crate::lightmap::darkness_pulse(tick, 0.0),
            darken_world: self.light_darken_world,
            ambient_light: crate::lightmap::dimension_ambient_light(self.world_env_dimension_kind),
            // The End's `forceBrightLightmap` gates the bright light map;
            // the Nether's `constantAmbientLight` is unrelated and reaches
            // the terrain stage through `env.atmo.w` instead.
            force_bright_lightmap: crate::lightmap::dimension_force_bright_lightmap(
                self.world_env_dimension_kind,
            ),
        }
    }

    /// Feed the light map's status-effect lanes from the live player:
    /// Night Vision, the Darkness effect and the boss-fight world darkening.
    /// [`crate::live_session::LiveSession::light_effect_lanes`] derives all
    /// three.
    pub fn set_light_effect_state(
        &mut self,
        night_vision: f32,
        darkness: f32,
        darken_world: f32,
    ) {
        self.light_night_vision = if night_vision.is_finite() {
            night_vision.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.light_darkness = if darkness.is_finite() {
            darkness.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.light_darken_world = if darken_world.is_finite() {
            darken_world.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    /// Rebuild the light map when the live parameters moved. A steady frame
    /// compares the parameter key and does nothing; a moved key rewrites all
    /// 256 texels and re-uploads the 16x16 table the terrain lanes sample.
    fn refresh_light_texture(&mut self, world_time_ticks: u64) {
        let params = self.live_light_texture_params(world_time_ticks);
        if !self.light_texture.update(params) {
            return;
        }
        write_rgba8_subresource(
            &self.ctx.queue,
            self.composite.lightmap_texture.as_image_copy(),
            self.composite.lightmap_texture.size(),
            &self.light_texture.upload_bytes(),
        );
    }

    /// The live world clock in ticks, recovered from the sun direction the
    /// window pushes through [`Self::set_world_env_frame`] (that vector is
    /// `(cos, sin, 0)` of the day phase, so `atan2` inverts it exactly).
    /// Falls back to clear noon before the first live frame.
    fn live_day_time_ticks(&self) -> i64 {
        let [x, y, _] = self.world_env_sun_dir;
        if !x.is_finite() || !y.is_finite() || (x == 0.0 && y == 0.0) {
            return 6_000;
        }
        let ticks = y.atan2(x) / std::f32::consts::TAU * 24_000.0;
        ticks.rem_euclid(24_000.0) as i64
    }

    /// The active dimension as the atmosphere/fog resolver's vocabulary.
    fn live_vanilla_dimension(&self) -> crate::atmosphere::VanillaDimension {
        match self.world_env_dimension_kind {
            1 => crate::atmosphere::VanillaDimension::Nether,
            2 => crate::atmosphere::VanillaDimension::End,
            _ => crate::atmosphere::VanillaDimension::Overworld,
        }
    }

    fn prepare_shadow(
        &mut self,
        camera: &Camera,
        aspect: f32,
        world_time_ticks: u64,
        shadow_far: f32,
    ) {
        let sun = compute_sun_direction(world_time_ticks);
        self.refresh_light_texture(world_time_ticks);
        self.shadow_frame_camera_pos = camera.position;
        // The `Shadows: Off` entity tint scales sky light by the light map's
        // full-block-light sample, so it tracks the live clock and weather
        // through the same table terrain reads (`1.0` noon, `~0.24` night).
        self.entity_light_daylight = self.light_texture.brightness(15, 0);
        // The rotation-invariant state is rebuilt every frame: its camera
        // vectors feed the sky dome even while cascades are off, and the
        // texel-snapped orthos drive the pending-cascade drain.
        self.frame_stable_shadow = Some(build_stable_shadow_uniforms(
            camera,
            aspect,
            self.shadow_quality.config(),
            world_time_ticks,
            ((world_time_ticks / 24_000) % 8) as u8,
            shadow_far,
        ));
        // The lighting toggles ride the shared uniform's unused
        // `camera_forward.w` lane — rewritten every frame so a Settings ->
        // Video flip gates the lit shader on this frame's encode.
        if let Some(stable) = self.frame_stable_shadow.as_mut() {
            apply_lighting_feature_flags(
                &mut stable.uniforms,
                self.comfort_exposure,
                self.indirect_light_bounce,
            );
            // Settings -> Shaders `night_sky` gates the dome's star field
            // through celestial_params.x (sun/moon/ring stay lit).
            if !self.night_sky_enabled {
                stable.uniforms.celestial_params[0] = 0.0;
            }
        }
        let valid_camera = camera.position.iter().all(|v| v.is_finite())
            && [
                camera.yaw_deg,
                camera.pitch_deg,
                camera.fov_deg,
                camera.near,
                camera.far,
                aspect,
            ]
            .iter()
            .all(|v| v.is_finite())
            && camera.near > 0.0
            && camera.far > camera.near
            && camera.fov_deg > 1.0
            && camera.fov_deg < 179.0;
        // Cascades stay live across the whole day cycle: below the horizon
        // the caster is the moon at `-sun`, and the sampling shader fades
        // the handover over `|sun.y|` in `0.02..0.08`, so the map only
        // idles inside the fade floor where it reports fully lit anyway.
        let enabled = self.shadow_quality.config().cascade_count > 0
            && sun.iter().all(|v| v.is_finite())
            && sun[1].abs() > 0.02
            && valid_camera;
        if !enabled {
            if self.shadow_active {
                self.shadow_cache.invalidate();
            }
            self.shadow_active = false;
            return;
        }
        if self.shadow.is_none() {
            self.shadow = Some(ShadowGpu::new(
                &self.ctx,
                &self.composite,
                &self.frame_layout,
                self.target_format,
                self.shadow_quality.config(),
            ));
            self.shadow_gpu_epoch += 1;
            self.shadow_cache.invalidate();
        }
        // Yaw and pitch deliberately absent: the bounding-sphere orthos
        // cannot see them, so a pure look rotation marks nothing dirty.
        if let Some(stable) = &self.frame_stable_shadow {
            for (layer, ortho) in stable.orthos.iter().enumerate() {
                if layer < 3 && self.rendered_orthos[layer] != *ortho {
                    self.pending_cascade_layers |= 1 << layer;
                }
            }
        }
        self.shadow_active = true;
    }

    /// Run this frame's shadow depth work. Emergency invalidations
    /// (first frame, preset, world edit, sun move) render every stale
    /// cascade at once; position-only movement (`CameraCrossedSnapRegion`
    /// and pending texel drift) drains ONE cascade per frame so walking
    /// never pays the whole array in a single frame. Pure rotation falls
    /// through to reuse and bumps `shadow_rotation_reuses`.
    fn dispatch_shadow_work(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        camera: &Camera,
        aspect: f32,
        decision: ShadowCacheDecision,
    ) {
        if !self.shadow_active {
            return;
        }
        let count = self.shadow_quality.config().cascade_count.min(3);
        let all = (1u8 << count).wrapping_sub(1);
        let mask = match decision {
            ShadowCacheDecision::Rerender(ShadowDirtyReason::CameraCrossedSnapRegion) => {
                self.pending_cascade_layers |= all;
                self.pending_cascade_layers & self.pending_cascade_layers.wrapping_neg()
            }
            ShadowCacheDecision::Rerender(_) => {
                self.pending_cascade_layers |= all;
                all
            }
            ShadowCacheDecision::ReuseCached => {
                self.pending_cascade_layers & self.pending_cascade_layers.wrapping_neg()
            }
        };
        if mask != 0 {
            self.encode_shadow_map(encoder, mask);
        } else {
            self.shadow_reuse_count += 1;
            if let Some(last) = self.last_shadow_camera {
                if (camera.yaw_deg - last[3]).abs() > f32::EPSILON
                    || (camera.pitch_deg - last[4]).abs() > f32::EPSILON
                {
                    self.shadow_rotation_reuses += 1;
                }
            }
        }
        self.write_shadow_receiver_uniform();
        self.last_shadow_camera = Some([
            camera.position[0],
            camera.position[1],
            camera.position[2],
            camera.yaw_deg,
            camera.pitch_deg,
            camera.fov_deg,
            camera.near,
            camera.far,
            aspect,
        ]);
    }

    /// Refresh the receiver uniform the composed pass samples with:
    /// camera fields come from this frame's build (rotation-current
    /// cascade selection) while each cascade's light matrix stays pinned
    /// to the depth map it actually rendered — spread updates and pure
    /// rotation reuse can never desync the pair.
    fn write_shadow_receiver_uniform(&mut self) {
        let (Some(shadow), Some(stable)) =
            (self.shadow.as_ref(), self.frame_stable_shadow.as_ref())
        else {
            return;
        };
        let mut uniforms = stable.uniforms;
        for (index, lvp) in self.rendered_lvp.iter().enumerate() {
            uniforms.light_view_proj[index] = *lvp;
        }
        self.ctx.queue.write_buffer(
            &shadow.receiver_uniform,
            0,
            bytemuck::bytes_of(&pack_shadow_uniforms(&uniforms)),
        );
        // Camera-relative shadow lane: `light_view_proj * T(camera_pos)`
        // per cascade, appended after `ShadowUniforms` in the receiver
        // uniform so terrain receivers can transform `world_rel` positions
        // without re-forming an absolute f32 world coordinate.
        let cam = self.shadow_frame_camera_pos;
        let mut rel = [[[0.0f32; 4]; 4]; 3];
        for (index, lvp) in uniforms.light_view_proj.iter().enumerate() {
            rel[index] = mat4_translate(lvp, cam);
        }
        self.ctx.queue.write_buffer(
            &shadow.receiver_uniform,
            SHADOW_UNIFORM_REL_OFFSET,
            bytemuck::cast_slice(&rel),
        );
    }

    /// Record + execute shadow caster depth for every cascade in `mask`
    /// (a bitmask over array layers). Each rendered layer refreshes its
    /// entry in `rendered_orthos`/`rendered_lvp` and clears its pending
    /// bit; unrendered layers keep sampling the maps they were rendered
    /// with. Per-cascade AABB culling skips casters outside the snapped
    /// light volume and counted draws go through cached `RenderBundle`s
    /// keyed on the true recorded inputs.
    fn encode_shadow_map(&mut self, encoder: &mut wgpu::CommandEncoder, mask: u8) {
        let stable = *self
            .frame_stable_shadow
            .as_ref()
            .expect("prepare_shadow builds the frame state");
        let count = self
            .shadow
            .as_ref()
            .map_or(0, |s| s.config.cascade_count.min(3) as usize);
        let shadow = self.shadow.as_mut().expect("shadow resources prepared");
        for (layer, buffer) in shadow.caster_uniforms.iter().enumerate() {
            if mask & (1 << layer) == 0 {
                continue;
            }
            self.ctx.queue.write_buffer(
                buffer,
                0,
                bytemuck::bytes_of(&pack_shadow_uniforms(
                    &stable.uniforms.with_active_cascade(layer as u32),
                )),
            );
            // The caster module's `shadow_rel` tail mirrors the same
            // per-cascade `light_view_proj * T(camera_pos)` the receiver
            // uniform carries, so depth rendering and shadow sampling
            // agree on camera-relative coordinates.
            let cam = self.shadow_frame_camera_pos;
            let rel: [[[f32; 4]; 4]; 3] = std::array::from_fn(|index| {
                mat4_translate(&stable.uniforms.light_view_proj[index], cam)
            });
            self.ctx.queue.write_buffer(
                buffer,
                SHADOW_UNIFORM_REL_OFFSET,
                bytemuck::cast_slice(&rel),
            );
        }
        let identity: Mat4 = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let mut draws = std::mem::take(&mut shadow.caster_scratch.draws);
        let mut section_offsets = std::mem::take(&mut shadow.caster_scratch.section_offsets);
        let mut cutout_coords = std::mem::take(&mut shadow.caster_scratch.cutout_coords);
        let mut region_offsets = std::mem::take(&mut shadow.caster_scratch.region_offsets);
        let mut entry_offsets = std::mem::take(&mut shadow.caster_scratch.entry_offsets);
        let mut batch_offsets = std::mem::take(&mut shadow.caster_scratch.batch_offsets);
        // Slot 0 is the single shared identity record: every terrain
        // caster (scene, non-arena section, region arena, cutout pass)
        // binds it at dynamic offset 0 instead of pushing a byte-identical
        // 256-byte record per section — that was ~845 KB of `write_buffer`
        // per frame at RD16. Only sub-world casters append records (their
        // real `model` matrices) starting at slot 1.
        draws.clear();
        draws.push(CompositeDrawUniforms {
            model: identity,
            mvp: identity,
            params: [1.0, 1.0, 0.0, 0.0],
            ..Default::default()
        });
        let scene_offset = self
            .scene
            .as_ref()
            .filter(|scene| scene.opaque_index_count > 0)
            .map(|_| 0u32);
        section_offsets.clear();
        section_offsets.extend(
            self.live_sections
                .iter()
                .filter(|(_, section)| section.arena.is_none() && section.opaque_index_total > 0)
                .map(|(coord, _)| (*coord, 0u32)),
        );
        // Cutout casters: sorted for stable pool slots across recorded
        // bundle replays (a reorder would silently swap section offsets).
        cutout_coords.clear();
        cutout_coords.extend(
            self.live_sections
                .iter()
                .filter(|(_, section)| {
                    section.arena.is_none() && section.terrain.cutout_index_count > 0
                })
                .map(|(coord, _)| *coord),
        );
        cutout_coords.sort_unstable();
        if !cutout_coords.is_empty() {
            let atlas_epoch = self.atlas_epoch;
            shadow.ensure_cutout(
                &self.ctx.device,
                &self.frame_layout,
                &self.composite.draw_layout,
                &self.composite.atlas,
                atlas_epoch,
            );
        }
        let cutout_sections: &[SectionCoord] = &cutout_coords;
        region_offsets.clear();
        region_offsets.extend(
            self.region_arenas
                .iter()
                .filter(|(_, arena)| !arena.draw_empty())
                .map(|(origin, _)| (*origin, 0u32)),
        );
        entry_offsets.clear();
        entry_offsets.extend(
            self.subworld_gpu
                .entries()
                .filter(|entry| {
                    entry.index_count > 0 && entry.alpha >= 0.999 && !is_cloud_subworld_id(entry.id)
                })
                .map(|entry| push_shadow_model(&mut draws, entry.transform.model_matrix())),
        );
        batch_offsets.clear();
        batch_offsets.extend(
            self.subworld_gpu
                .batches()
                .filter(|batch| batch.index_count > 0 && batch.instance_count > 0)
                .map(|batch| push_shadow_model(&mut draws, batch.transform.model_matrix())),
        );
        let entity_ber_offset = self
            .entity_ber
            .as_ref()
            .filter(|mesh| mesh.index_count > 0)
            .map(|_| push_shadow_model(&mut draws, identity));
        shadow.ensure_draw_capacity(
            &self.ctx.device,
            &self.composite.draw_layout,
            draws.len().max(1),
        );
        self.ctx
            .queue
            .write_buffer(&shadow.draw_ubo, 0, bytemuck::cast_slice(&draws));
        self.shadow_caster_ubo_bytes = draws.len() as u64 * u64::from(DRAW_UNIFORM_STRIDE);
        // Digest the full candidate caster set: the recorded bundle's
        // draws are a pure function of this set plus the ortho (which
        // selects the AABB-culled subset), both pinned in the key.
        let mut casters = FNV1A_OFFSET;
        if scene_offset.is_some() {
            if let Some(scene) = &self.scene {
                fnv1a_u64(&mut casters, u64::from(scene.opaque_index_count));
            }
        }
        for (coord, _) in &section_offsets {
            fnv1a_u32(&mut casters, coord.0 as u32);
            fnv1a_u32(&mut casters, coord.1 as u32);
            fnv1a_u32(&mut casters, coord.2 as u32);
            fnv1a_u64(
                &mut casters,
                u64::from(self.live_sections[coord].opaque_index_total),
            );
        }
        for coord in &cutout_coords {
            fnv1a_u32(&mut casters, coord.0 as u32);
            fnv1a_u32(&mut casters, coord.1 as u32);
            fnv1a_u32(&mut casters, coord.2 as u32);
            fnv1a_u64(
                &mut casters,
                u64::from(self.live_sections[coord].terrain.cutout_index_count),
            );
        }
        // Atlas replacement rebuilds the cutout bind group — re-record
        // the bundle so it samples the new texture.
        fnv1a_u64(&mut casters, self.atlas_epoch);
        // The shared index buffer's identity is part of the caster set —
        // a growth realloc invalidates recorded draws referencing it.
        fnv1a_u64(&mut casters, u64::from(self.shared_quad_index_capacity));
        for (origin, _) in &region_offsets {
            let arena = &self.region_arenas[origin];
            for v in origin {
                fnv1a_u32(&mut casters, *v as u32);
            }
            fnv1a_u64(&mut casters, u64::from(arena.index_extent()));
            fnv1a_u64(&mut casters, arena.vertex_capacity as u64);
        }
        for entry in self.subworld_gpu.entries().filter(|entry| {
            entry.index_count > 0 && entry.alpha >= 0.999 && !is_cloud_subworld_id(entry.id)
        }) {
            fnv1a_u64(&mut casters, u64::from(entry.index_count));
            fnv1a_u32(&mut casters, entry.alpha.to_bits());
            for v in entry.transform.position {
                fnv1a_u32(&mut casters, v.to_bits());
            }
            for v in entry.transform.quaternion {
                fnv1a_u32(&mut casters, v.to_bits());
            }
            fnv1a_u32(&mut casters, entry.transform.scale.to_bits());
        }
        for batch in self
            .subworld_gpu
            .batches()
            .filter(|batch| batch.index_count > 0 && batch.instance_count > 0)
        {
            fnv1a_u64(&mut casters, u64::from(batch.mesh_kind));
            fnv1a_u64(&mut casters, u64::from(batch.index_count));
            fnv1a_u64(&mut casters, u64::from(batch.instance_count));
            for v in batch.transform.position {
                fnv1a_u32(&mut casters, v.to_bits());
            }
        }
        fnv1a_u64(&mut casters, dynamic_geometry_digest(&self.entity_ber));
        fnv1a_u64(&mut casters, dynamic_geometry_digest(&self.particles));
        fnv1a_u64(
            &mut casters,
            particle_instance_digest(&self.particle_instances),
        );
        // Buffer replacement under identical content — the epoch covers
        // every sync that touched real GPU objects.
        fnv1a_u64(&mut casters, self.subworld_gpu_epoch);
        let frame_bind_group = &self.frame_bind_group;
        let mut culled_total = 0u64;
        for (layer, view) in shadow.layer_views.iter().enumerate() {
            if layer >= count || mask & (1 << layer) == 0 {
                continue;
            }
            let ortho = &stable.orthos[layer];
            let key = CascadeBundleKey {
                layer: layer as u32,
                world_rev: self.cull_world_revision,
                scene_rev: self.scene_revision,
                draw_pool: shadow.draw_pool_epoch,
                casters,
                ortho_hash: cascade_ortho_hash(ortho),
            };
            let bundle = match &shadow.cascade_bundles[layer] {
                Some(cached) if cached.key == key => None,
                _ => {
                    let mut bundle_encoder = self.ctx.device.create_render_bundle_encoder(
                        &wgpu::RenderBundleEncoderDescriptor {
                            label: Some("shadow-cascade-bundle"),
                            color_formats: &[],
                            depth_stencil: Some(wgpu::RenderBundleDepthStencil {
                                format: DEPTH_FORMAT,
                                depth_read_only: false,
                                stencil_read_only: true,
                            }),
                            sample_count: 1,
                            multiview: None,
                        },
                    );
                    let (bundle_entry_offsets, bundle_batch_offsets) =
                        (entry_offsets.as_slice(), batch_offsets.as_slice());
                    let (culled, emitted) = record_shadow_cascade(
                        &mut bundle_encoder,
                        shadow,
                        frame_bind_group,
                        ortho,
                        self.scene.as_ref().zip(scene_offset),
                        &section_offsets,
                        cutout_sections,
                        &self.live_sections,
                        &region_offsets,
                        &self.region_arenas,
                        &self.shared_quad_index_buffer,
                        bundle_entry_offsets,
                        bundle_batch_offsets,
                        self.entity_ber.as_ref(),
                        entity_ber_offset,
                        &self.subworld_gpu,
                        layer as u32,
                    );
                    culled_total += culled;
                    self.shadow_caster_draws += emitted;
                    Some(CascadeBundle {
                        key,
                        bundle: bundle_encoder.finish(&wgpu::RenderBundleDescriptor {
                            label: Some("shadow-cascade-bundle"),
                        }),
                    })
                }
            };
            if let Some(recorded) = bundle {
                shadow.cascade_bundles[layer] = Some(recorded);
            }
            let bundle_ref = shadow.cascade_bundles[layer]
                .as_ref()
                .expect("bundle recorded or hit");
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("cascaded-shadow-depth"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.execute_bundles(std::iter::once(&bundle_ref.bundle));
            drop(pass);
            self.rendered_orthos[layer] = stable.orthos[layer];
            self.rendered_lvp[layer] = stable.uniforms.light_view_proj[layer];
            self.pending_cascade_layers &= !(1 << layer);
        }
        // Lazy stained-glass transmission: the RGBA shadow-color pass
        // only runs while casters were staged — zero cost otherwise.
        if !self.pending_stained_casters.is_empty() {
            shadow.write_stained_casters(
                &self.ctx.device,
                &self.ctx.queue,
                &self.pending_stained_casters,
            );
            self.pending_stained_casters.clear();
        }
        if shadow.stained.as_ref().is_some_and(|s| s.vertex_count > 0) {
            for layer in 0..count {
                if mask & (1 << layer) == 0 {
                    continue;
                }
                let (depth_view, color_view) = {
                    let stained = shadow.stained.as_ref().expect("checked");
                    (&shadow.layer_views[layer], &stained.color_view[layer])
                };
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("stained-glass-shadow-color"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: color_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            // White = full transmission; casters multiply.
                            load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: depth_view,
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
                let stained = shadow.stained.as_ref().expect("checked");
                pass.set_pipeline(&stained.pipeline);
                pass.set_bind_group(0, &shadow.caster_bgs[layer], &[]);
                pass.set_vertex_buffer(0, stained.vertices.slice(..));
                pass.draw(0..stained.vertex_count, 0..1);
            }
        }
        // Return the caster-plan capacity for the next encode.
        let scratch = &mut shadow.caster_scratch;
        scratch.draws = draws;
        scratch.section_offsets = section_offsets;
        scratch.cutout_coords = cutout_coords;
        scratch.region_offsets = region_offsets;
        scratch.entry_offsets = entry_offsets;
        scratch.batch_offsets = batch_offsets;
        self.shadow_regions_culled += culled_total;
        self.shadow_rerender_count += 1;
    }

    /// The active depth-store policy for the composed world pass —
    /// `TileBasedTbdr` adapters drop the on-chip depth tile after the
    /// pass instead of writing it back.
    fn depth_store_op(&self) -> wgpu::StoreOp {
        // The compiled frame render graph reports whether any post-world
        // pass still consumes the depth attachment — today that is the
        // GPU Hi-Z pyramid build. `None` (no composed frame compiled
        // yet) falls back to the presence signal, so the answer is never
        // less conservative than the pre-graph check.
        select_composed_depth_store_op(
            self.gpu_paradigm,
            self.graph_depth_consumed,
            self.gpu_hiz.is_some(),
            !self.title_panorama_active,
        )
    }

    /// Report the negotiated [`GpuComputeParadigm`] (host detection at
    /// construction; `LiveSession` re-pushes its caps).
    pub fn gpu_paradigm(&self) -> GpuComputeParadigm {
        self.gpu_paradigm
    }

    /// The depth comparison the post-opaque sky pipeline runs with —
    /// always [`SKY_DEPTH_COMPARE`]; exposed so tests pin the policy to
    /// the live pipeline descriptor rather than a re-declared literal.
    pub fn sky_depth_compare(&self) -> wgpu::CompareFunction {
        SKY_DEPTH_COMPARE
    }

    /// Override the depth-store driver's paradigm — `LiveSession` pushes
    /// its authoritative detection result here.
    pub fn set_gpu_paradigm(&mut self, paradigm: GpuComputeParadigm) {
        self.gpu_paradigm = paradigm;
    }

    /// Set the render-scale preset for the composed world pass. The scaled
    /// intermediate target is (re)created lazily on the next frame.
    pub fn set_render_scale(&mut self, preset: RenderScalePreset) {
        if preset != self.render_scale {
            self.render_scale = preset;
            self.scaled_target = None;
        }
    }

    /// Consult the dirty-only shadow cache for this frame's inputs. The
    /// decision is recorded in [`Self::last_shadow_decision`]; zero-cascade
    /// presets (`Off`, `Feather`) always resolve `ReuseCached` once primed.
    pub fn shadow_decision(
        &mut self,
        camera: &Camera,
        world_revision: u64,
        world_time_ticks: u64,
    ) -> ShadowCacheDecision {
        let sun = compute_sun_direction(world_time_ticks);
        // The dirty tracker watches the active caster (sun by day, moon at
        // `-sun` by night) so the dusk/dawn handover is a real direction
        // change and re-renders the map exactly once.
        let caster = if sun[1] >= 0.0 {
            sun
        } else {
            v3_scale(sun, -1.0)
        };
        let chunk = [
            (camera.position[0] / 16.0).floor() as i32,
            (camera.position[1] / 16.0).floor() as i32,
            (camera.position[2] / 16.0).floor() as i32,
        ];
        self.last_shadow_decision = self.shadow_cache.should_rerender_shadow_map(
            caster,
            chunk,
            world_revision,
            self.shadow_quality,
        );
        self.last_shadow_decision
    }

    /// Mirror a [`SubWorldRenderBank`] onto the device: uploads only dirty
    /// geometry/instance payloads and clears the bank's dirty flags.
    pub fn sync_subworlds(&mut self, bank: &mut SubWorldRenderBank) {
        let digest = subworld_caster_digest(bank);
        if subworld_casters_dirty(bank) || digest != self.last_shadow_casters {
            self.shadow_cache.invalidate();
            self.subworld_gpu_epoch += 1;
        }
        self.subworld_gpu
            .sync(&self.ctx.device, &self.ctx.queue, bank);
        // `window.rs` already calls this hook every frame; syncing the
        // renderer-owned shaped-terrain bank here is what uplifts live
        // gameplay without any concurrent `window.rs` edit.
        self.shaped_terrain_gpu.sync(
            &self.ctx.device,
            &self.ctx.queue,
            &mut self.shaped_terrain_bank,
        );
        self.last_shadow_casters = digest;
    }

    /// The `u64` caster digest recorded by the last sub-world sync
    /// ([`subworld_caster_digest`]) — changes only when caster geometry,
    /// transforms, or instance streams actually change.
    pub fn shadow_caster_digest(&self) -> u64 {
        self.last_shadow_casters
    }

    /// Number of GPU-resident sub-world entries (for diagnostics/tests).
    pub fn subworld_gpu_entry_count(&self) -> usize {
        self.subworld_gpu.entry_count()
    }

    /// Number of GPU-resident instanced batches (for diagnostics/tests).
    pub fn subworld_gpu_batch_count(&self) -> usize {
        self.subworld_gpu.batch_count()
    }

    /// Write the frame uniform from an explicit fog state instead of the
    /// vanilla `evaluate_sky_and_fog` — the composed pass takes its fog
    /// color and distances from the atmosphere blender.
    fn write_frame_uniforms(
        &mut self,
        camera: &Camera,
        aspect: f32,
        fog_rgb: [f32; 3],
        fog_start: f32,
        fog_end: f32,
        world_time_ticks: u64,
    ) {
        let view_proj = camera.view_projection(aspect);
        self.write_frame_uniforms_with_view_proj(
            camera,
            view_proj,
            fog_rgb,
            fog_start,
            fog_end,
            world_time_ticks,
        );
    }

    /// [`Self::write_frame_uniforms`] with the `view_proj` supplied
    /// explicitly — the seamless portal destination pass substitutes its
    /// oblique-clipped matrix here so the near-plane cut reaches the
    /// shaders, not just the CPU/GPU cull.
    fn write_frame_uniforms_with_view_proj(
        &mut self,
        camera: &Camera,
        view_proj: Mat4,
        fog_rgb: [f32; 3],
        fog_start: f32,
        fog_end: f32,
        world_time_ticks: u64,
    ) {
        let (camera_anchor, camera_frac) = camera_anchor_frac(camera.position);
        let uniforms = FrameUniforms {
            view_proj,
            camera_pos: camera.position,
            fog_start,
            // Same boundary as `set_camera`: `fog_rgb` arrives sRGB-encoded
            // from `FogRenderer.setupColor`.
            fog_color: srgb_rgb_to_linear(fog_rgb),
            fog_end,
            // `_pad[0]` is `frame._pad.x` in the lit WGSL — world seconds
            // driving the hybrid-cloud wisp shimmer.
            _pad: [world_time_ticks as f32 / 20.0, 0.0, 0.0, 0.0],
            camera_anchor,
            _pad_anchor: 0,
            camera_frac,
            _pad_frac: 0.0,
            view_proj_rel: mat4_translate(&view_proj, camera.position),
        };
        self.write_frame_ubo_dedup(&uniforms);
        // The additive overlay lane fades with the same span the lit world
        // does (`linear_fog_fade`, a multiplier rather than a colour mix) and
        // scrolls its glint on the wall clock rather than on the 20 Hz entity
        // staging cadence, so its matrix is rewritten every frame.
        self.entity_overlay_pass.write_frame_uniforms(
            &self.ctx.queue,
            view_proj,
            camera.position,
            self.entity_overlay_clock,
            (fog_start, fog_end),
        );
    }

    /// Byte-compared upload of `env_ubo` — steady frames upload zero bytes.
    fn write_env_ubo_dedup(&mut self, env: &CompositeEnvUniforms) {
        let bytes = bytemuck::bytes_of(env);
        if self.last_env_ubo_bytes.as_slice() == bytes {
            self.ubo_writes_skipped += 1;
            return;
        }
        self.ctx
            .queue
            .write_buffer(&self.composite.env_ubo, 0, bytes);
        self.last_env_ubo_bytes.clear();
        self.last_env_ubo_bytes.extend_from_slice(bytes);
    }

    /// Byte-compared upload of `lights_ubo` — steady frames upload zero
    /// bytes. Always mirrors the CPU copy into `frame_packed_lights`
    /// (the per-draw `params2` mask source); a real upload also bumps
    /// `lights_epoch` so recorded bundles re-record against stale masks.
    fn write_lights_ubo_dedup(&mut self, lights: &VfxLightsGpu) {
        self.frame_packed_lights = *lights;
        let bytes = bytemuck::bytes_of(lights);
        if self.last_lights_ubo_bytes.as_slice() == bytes {
            self.ubo_writes_skipped += 1;
            return;
        }
        self.lights_epoch += 1;
        self.ctx
            .queue
            .write_buffer(&self.composite.lights_ubo, 0, bytes);
        self.last_lights_ubo_bytes.clear();
        self.last_lights_ubo_bytes.extend_from_slice(bytes);
    }

    /// Union-AABB light mask for the shared `light_count.yz`: a light
    /// whose sphere misses every lit draw volume this frame clears its
    /// bit so the WGSL walk skips it globally. Returns 0 — the shader's
    /// check-all fallback — when any lit draw carries unknown bounds
    /// (demo scene, sub-world entries/batches), so the mask can never
    /// hide a light a real fragment could reach.
    fn lit_union_light_mask(&self, uniforms: &VfxLightUniforms) -> u64 {
        if self.scene.is_some()
            || self.subworld_gpu.entry_count() != 0
            || self.subworld_gpu.batch_count() != 0
        {
            return 0;
        }
        let mut lo = [f32::MAX; 3];
        let mut hi = [f32::MIN; 3];
        for coord in self.live_sections.keys() {
            for axis in 0..3 {
                let coord_axis = [coord.0, coord.1, coord.2][axis];
                let cell_min = coord_axis as f32 * EDGE as f32;
                lo[axis] = lo[axis].min(cell_min);
                hi[axis] = hi[axis].max(cell_min + EDGE as f32);
            }
        }
        for origin in self.region_arenas.keys() {
            let (arena_min, arena_max) = region_world_aabb(*origin);
            for axis in 0..3 {
                lo[axis] = lo[axis].min(arena_min[axis]);
                hi[axis] = hi[axis].max(arena_max[axis]);
            }
        }
        if lo[0] > hi[0] {
            return 0;
        }
        compute_region_light_mask(lo, hi, &uniforms.lights)
    }

    /// Write the shared environment + VFX-light uniforms for one composed
    /// frame from the blender's current atmosphere.
    fn write_env_uniforms(&mut self, frame: &ComposedFrame<'_>) {
        let atmo = frame.atmosphere.current();
        let sun_dir = compute_sun_direction(frame.world_time_ticks);
        let env = CompositeEnvUniforms {
            sun: [sun_dir[0], sun_dir[1], sun_dir[2], atmo.sun_intensity],
            ambient: [
                atmo.ambient_rgb[0],
                atmo.ambient_rgb[1],
                atmo.ambient_rgb[2],
                f32::from(self.gamma_pct) / 100.0,
            ],
            // Same `constantAmbientLight` lane as the window path.
            atmo: [
                atmo.fog_density,
                0.0,
                1.0,
                constant_ambient_light_bit(self.world_env_dimension_kind),
            ],
            depth_tint: [
                atmo.depth_tint_rgb[0],
                atmo.depth_tint_rgb[1],
                atmo.depth_tint_rgb[2],
                atmo.depth_tint_strength,
            ],
            // Same rung as the window path and the dome's `render_params.x`.
            tone: [sky_tier(self.shadow_quality), 0.0, 0.0, 0.0],
        };
        self.write_env_ubo_dedup(&env);
        let uniforms = pack_vfx1_lights(frame.lights, self.shadow_quality);
        let union_mask = self.lit_union_light_mask(&uniforms);
        let packed = VfxLightsGpu::from(&uniforms.with_region_light_mask(union_mask));
        self.write_lights_ubo_dedup(&packed);
    }

    /// Grow the dynamic-offset draw-uniform pool past `needed` records
    /// (rebuilds the buffer + bind group; steady frames never hit this).
    fn ensure_draw_capacity(&mut self, needed: usize) {
        let bytes = needed as u64 * u64::from(DRAW_UNIFORM_STRIDE);
        if bytes <= self.composite.draw_capacity {
            return;
        }
        let records = (needed as u64).max(64) + needed as u64 / 2;
        let capacity = records * u64::from(DRAW_UNIFORM_STRIDE);
        let draw_ubo = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("composite-draw-uniforms"),
            size: capacity,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let draw_bg = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("composite-draw-bind-group"),
                layout: &self.composite.draw_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &draw_ubo,
                        offset: 0,
                        size: wgpu::BufferSize::new(u64::from(DRAW_UNIFORM_STRIDE)),
                    }),
                }],
            });
        self.composite.draw_ubo = draw_ubo;
        self.composite.draw_bg = draw_bg;
        self.composite.draw_capacity = capacity;
    }

    /// Ensure the reduced-resolution world target exists at `size`
    /// (only used when `render_scale < Native100`).
    fn ensure_scaled_target(&mut self, width: u32, height: u32) {
        if self
            .scaled_target
            .as_ref()
            .is_some_and(|t| t.size == (width, height))
        {
            return;
        }
        let texture = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("scaled-world-target"),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.target_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = self
            .ctx
            .device
            .create_sampler(&linear_color_sampler(wgpu::AddressMode::ClampToEdge));
        self.scaled_target = Some(ScaledTarget {
            _texture: texture,
            view,
            sampler,
            sharpen_bg: None,
            size: (width, height),
        });
    }

    /// `MEGU_SPATIAL_SHARPEN_WGSL` resources, created on first sub-native
    /// upscale (`render_scale < Native100`).
    fn ensure_sharpen(&mut self) -> &SharpenGpu {
        if self.sharpen.is_none() {
            let device = &self.ctx.device;
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("sharpen-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("sharpen-pipeline-layout"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("spatial-sharpen"),
                source: wgpu::ShaderSource::Wgsl(MEGU_SPATIAL_SHARPEN_WGSL.into()),
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("spatial-sharpen"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: self.target_format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            });
            let uniform = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("sharpen-uniform"),
                // SharpenUniforms.texel_strength: vec4<f32>.
                size: 16,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.sharpen = Some(SharpenGpu {
                pipeline,
                bind_group_layout: layout,
                uniform,
            });
        }
        self.sharpen.as_ref().expect("sharpen ensured")
    }

    /// Fullscreen `MEGU_SPATIAL_SHARPEN_WGSL` upscale: 5-tap edge-adaptive
    /// sharpen of `scaled_target` onto `view` at native size.
    fn encode_sharpen_upscale(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        scaled_size: (u32, u32),
    ) {
        self.ensure_sharpen();
        let sharpen = self.sharpen.as_ref().expect("ensured");
        let target = self.scaled_target.as_mut().expect("scaled target ensured");
        if target.sharpen_bg.is_none() {
            target.sharpen_bg = Some(self.ctx.device.create_bind_group(
                &wgpu::BindGroupDescriptor {
                    label: Some("sharpen-bind-group"),
                    layout: &sharpen.bind_group_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: sharpen.uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&target.view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&target.sampler),
                        },
                    ],
                },
            ));
        }
        let texel = [
            1.0 / scaled_size.0.max(1) as f32,
            1.0 / scaled_size.1.max(1) as f32,
            0.6,
            0.25,
        ];
        self.ctx
            .queue
            .write_buffer(&sharpen.uniform, 0, bytemuck::cast_slice(&texel));
        let sharpen = self.sharpen.as_ref().expect("ensured");
        let bg = target.sharpen_bg.as_ref().expect("created");
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("spatial-sharpen-upscale"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&sharpen.pipeline);
        pass.set_bind_group(0, bg, &[]);
        pass.draw(0..3, 0..1);
    }

    /// `MEGU_WATER_SURFACE_WGSL` resources — the pass binds the frame's
    /// shadow-receiver uniform (camera + celestial state) so water picks
    /// up day/night shading for free. Created on first decoded water.
    fn ensure_water(&mut self) -> &WaterGpu {
        if self.water.is_none() {
            let device = &self.ctx.device;
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("water-layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("water-pipeline-layout"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("water-surface"),
                source: wgpu::ShaderSource::Wgsl(Cow::Owned(water_surface_wgsl(self.target_format))),
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("water-surface"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[Some(WATER_VERTEX_LAYOUT)],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: self.target_format,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            });
            let uniform = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("water-uniform"),
                size: std::mem::size_of::<ShadowUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("water-bind-group"),
                layout: &layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                }],
            });
            self.water = Some(WaterGpu {
                pipeline,
                uniform,
                bind_group,
            });
        }
        self.water.as_ref().expect("water ensured")
    }

    /// Stage stained-glass casters for the next shadow encode. The lazy
    /// `MEGU_STAINED_GLASS_SHADOW_COLOR_WGSL` pass runs only while this is
    /// non-empty — clear it to drop the glass cost back to zero.
    pub fn upload_stained_glass_casters(&mut self, casters: &[StainedCasterVertex]) {
        self.pending_stained_casters.clear();
        self.pending_stained_casters.extend_from_slice(casters);
    }

    /// Upload an explicitly decoded `LitTerrainVertex` mesh for the
    /// `MEGU_TERRAIN_LIT_WGSL` receiver path (sky/block light decoded
    /// from `light_attr`). Requires active shadow resources.
    pub fn upload_lit_terrain(
        &mut self,
        vertices: &[LitTerrainVertex],
        indices: &[u32],
    ) -> Result<(), RendererError> {
        if vertices.is_empty() || indices.is_empty() {
            self.lit_terrain = None;
            return Ok(());
        }
        let Some(shadow) = self.shadow.as_ref() else {
            return Err(RendererError::Device(
                "upload_lit_terrain requires an active shadow preset".into(),
            ));
        };
        let device = &self.ctx.device;
        if self
            .lit_terrain
            .as_ref()
            .is_some_and(|l| l.shadow_epoch != self.shadow_gpu_epoch)
        {
            self.lit_terrain = None;
        }
        if self.lit_terrain.is_none() {
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("lit-terrain-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Depth,
                            view_dimension: wgpu::TextureViewDimension::D2Array,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("lit-terrain-bind-group"),
                layout: &layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: shadow.receiver_uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&shadow.array_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&shadow.compare_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: self.composite.lights_ubo.as_entire_binding(),
                    },
                ],
            });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("lit-terrain-pipeline-layout"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("terrain-lit"),
                source: wgpu::ShaderSource::Wgsl(MEGU_TERRAIN_LIT_WGSL.into()),
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("terrain-lit"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[Some(LIT_TERRAIN_VERTEX_LAYOUT)],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: self.target_format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            });
            self.lit_terrain = Some(LitTerrainGpu {
                pipeline,
                bind_group,
                vertices: self.empty_vertex_buffer.clone(),
                indices: self.empty_index_buffer.clone(),
                index_count: 0,
                shadow_epoch: self.shadow_gpu_epoch,
            });
        }
        let lit = self.lit_terrain.as_mut().expect("created");
        lit.vertices = typed_vertex_buffer(device, &self.ctx.queue, "lit-terrain-verts", vertices);
        lit.indices = index_buffer(device, &self.ctx.queue, "lit-terrain-indices", indices);
        lit.index_count = indices.len() as u32;
        Ok(())
    }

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
        let key = (size, gpu_hiz, world_env);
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
        // The vanilla fluid tier never decodes that stream, so the pass
        // and its shader are never created.
        if self.water_sections > 0 && self.fluid_surface.uses_water_pass() {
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
                _stride_pad: [0.0; 24],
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
        let mut per_section_index_bound = false;
        for (coord, section) in live_sections.iter() {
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
        // (before `pass` holds `&self.depth_view`).
        self.sort_visible_translucent_sections(target.camera_position);
        let depth_view = self.depth_view.as_ref().expect("depth ensured");
        let depth_store = self.depth_store_op();
        if depth_store == wgpu::StoreOp::Discard {
            self.tbdr_depth_discards += 1;
        }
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
            if lit.index_count > 0 {
                pass.set_pipeline(&lit.pipeline);
                pass.set_bind_group(0, &lit.bind_group, &[]);
                pass.set_vertex_buffer(0, lit.vertices.slice(..));
                pass.set_index_buffer(lit.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..lit.index_count, 0, 0..1);
            }
        }
        // Sky dome behind all opaque geometry: the depth-1.0
        // fullscreen triangle passes `CompareFunction::Equal` only on
        // untouched pixels, so terrain-occluded sky never runs a
        // fragment — identical final image, minimal sky shading.
        pass.set_pipeline(&self.sky.pipeline);
        pass.set_bind_group(0, &self.sky.bind_group, &[]);
        pass.draw(0..3, 0..1);

        // All depth-writing world objects precede glass and water. Alpha
        // sub-worlds, particles and debug lines draw over those surfaces.
        let draws = &mut scratch.draws;
        let instanced_draws = self.record_opaque_objects(&mut pass, target, draws);
        self.record_translucent_terrain(&mut pass, target, draws);
        self.record_alpha_subworlds(&mut pass, target, draws);
        self.record_shaped_entries(&mut pass, target, draws, true);
        self.record_particles_and_debug_lines(&mut pass, &target.view_proj, target.size, draws);
        drop(pass);

        self.direction_buckets_skipped += skipped_buckets;
        self.region_arena_draws += arena_draws;
        self.bind_group_switches_saved += arena_sections.saturating_sub(arena_regions) as u64;
        self.instanced_kinetic_draws = instanced_draws;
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
            _stride_pad: [0.0; 24],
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
    ) -> u64 {
        let gpu = &self.composite;
        let subworld_gpu = &self.subworld_gpu;
        let entries = subworld_gpu.entries().filter(|entry| {
            !(entry.index_count == 0 || entry.alpha < 0.999 || is_cloud_subworld_id(entry.id))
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
        self.record_shaped_entries(pass, target, draws, false);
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
            if batch.index_count == 0 || batch.instance_count == 0 {
                continue;
            }
            if !drew_instanced {
                pass.set_pipeline(instanced_pipeline);
                pass.set_bind_group(0, &gpu.lit_frame_bg, &[]);
                drew_instanced = true;
            }
            let model = batch.transform.model_matrix();
            let off = push_lit_draw(draws, &target.view_proj, model, 1.0, 1.0, 0, 0.0, false);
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
                );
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

        if !self.title_panorama_active && !self.block_break_targets.is_empty() {
            self.crack_overlay_pass
                .encode(pass, &self.ctx.queue, target.view_proj);
        }
        instanced_draws
    }

    fn record_shaped_entries(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        target: &ComposedWorldTarget<'_>,
        draws: &mut Vec<CompositeDrawUniforms>,
        alpha: bool,
    ) {
        let pipeline = if alpha {
            &self.composite.shaped_lit_alpha_pipeline
        } else {
            // The cutout pipeline discards transparent plant and model texels.
            &self.composite.shaped_lit_pipeline
        };
        let entries = self.shaped_terrain_gpu.entries().filter_map(|entry| {
            if entry.index_count == 0
                || if alpha {
                    entry.alpha >= 0.999
                } else {
                    entry.alpha < 0.999
                }
            {
                return None;
            }
            let coord = shaped_entry_coord(entry);
            if self.cull_result.contains(&coord) {
                return None;
            }
            Some((entry, target.chunk_fades.fade_alpha(coord.0, coord.2)))
        });
        let mut entries = entries.peekable();
        if entries.peek().is_none() {
            return;
        }
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &self.composite.lit_frame_bg, &[]);
        for (entry, fade) in entries {
            self.record_lit_entry(pass, &target.view_proj, draws, entry, fade, true);
        }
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
    ) {
        let gpu = &self.composite;
        let scene = self
            .scene
            .iter()
            .map(|scene| (scene, &self.frame_bind_group, 1.0));
        let live = self.translucent_sort_scratch.iter().filter_map(|(_, coord)| {
            let section = self.live_sections.get(coord)?;
            let fade = target.chunk_fades.fade_alpha(coord.0, coord.2);
            Some((&section.terrain, &section.bind_group, fade))
        });
        let mut glass = scene
            .chain(live)
            .filter(|(terrain, _, _)| terrain.translucent_index_count > 0)
            .peekable();
        if glass.peek().is_some() {
            pass.set_pipeline(&gpu.terrain_alpha_pipeline);
            for (terrain, section_bg, fade) in glass {
                let off = push_lit_draw(
                    draws,
                    &target.view_proj,
                    COMPOSITE_IDENTITY,
                    fade,
                    1.0,
                    0,
                    0.0,
                    false,
                );
                pass.set_bind_group(0, section_bg, &[]);
                pass.set_bind_group(1, &gpu.draw_bg, &[off]);
                pass.set_vertex_buffer(0, terrain.translucent_vertices.slice(..));
                pass.set_index_buffer(
                    terrain.translucent_indices.slice(..),
                    wgpu::IndexFormat::Uint32,
                );
                pass.draw_indexed(0..terrain.translucent_index_count, 0, 0..1);
            }
        }

        // Dedicated water pass: decoded world-space stream through
        // `MEGU_WATER_SURFACE_WGSL` (waves, depth tint, sun/moon
        // specular via the shadow uniform written above). Encoded
        // after every opaque stream so the surface depth-tests
        // against and alpha-blends over submerged water wheels,
        // shafts, contraptions and entities.
        //
        // Only the opt-in [`FluidSurface::Stylised`] tier reaches this
        // block: the vanilla tier routes fluid quads through the terrain
        // translucent draw above, so the decoded stream is empty and the
        // pipeline is never even created.
        let water_pass = self.fluid_surface.uses_water_pass();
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
                entry.index_count > 0 && !(entry.alpha >= 0.999 && !is_cloud_subworld_id(entry.id))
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
                );
                pass.set_bind_group(1, &gpu.draw_bg, &[off]);
                pass.draw_indexed((i as u32 * 6)..((i as u32 + 1) * 6), 0, 0..1);
            }
            pass.set_bind_group(2, &gpu.env_bg, &[]);
        }

        let debug_lines = &self.debug_lines;
        if let Some((buffer, count)) = debug_lines {
            let line = DebugLineUniforms {
                params: [
                    debug_line_width_px(size.0),
                    size.0.max(1) as f32,
                    size.1.max(1) as f32,
                    0.0,
                ],
            };
            self.ctx
                .queue
                .write_buffer(&self.debug_line_uniform, 0, bytemuck::bytes_of(&line));
            pass.set_pipeline(&self.debug_line_pipeline);
            pass.set_bind_group(0, &gpu.lit_frame_bg, &[]);
            pass.set_bind_group(1, &self.debug_line_uniform_bg, &[]);
            pass.set_vertex_buffer(0, buffer.slice(..));
            pass.draw(0..*count, 0..1);
        }
    }

    fn encode_composed_post_world(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: &ComposedWorldTarget<'_>,
    ) {
        let ComposedWorldTarget {
            view,
            size: (width, height),
            ..
        } = *target;
        let depth_view = self.depth_view.as_ref().expect("depth ensured");
        if !self.title_panorama_active {
            let aspect = width.max(1) as f32 / height.max(1) as f32;
            let env_frame =
                self.celestial_weather_frame(&target.camera, aspect, target.world_time_ticks);
            self.celestial_weather_pass
                .encode(encoder, view, depth_view, &env_frame);
            self.encode_viewmodels(encoder, view, width, height, aspect);
        }
    }

    fn encode_viewmodels(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        width: u32,
        height: u32,
        aspect: f32,
    ) {
        // Both hands are drawn from one selection, so the frame's depth load
        // and the per-hand predicate cannot disagree.
        let main_hand = draws_hand(&self.first_person_viewmodel, HandSide::Main);
        let off_hand = draws_hand(&self.offhand_viewmodel, HandSide::Off);
        if !main_hand && !off_hand {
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
            &mut self.shaped_terrain_bank,
        );
        self.last_shadow_casters = caster_digest;
        if let Some(rgba) = frame.ui_rgba {
            self.update_ui_framebuffer(width, height, rgba)?;
        }
        let (world_w, world_h) = self.render_scale.scaled_dimensions(width, height);
        let scaled = (world_w, world_h) != (width, height);
        if scaled {
            self.ensure_scaled_target(world_w, world_h);
        }
        let aspect = world_w as f32 / world_h as f32;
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
        // Worst case: `DIRECTION_BUCKETS` opaque buckets + one translucent
        // draw per live section + pending uploads admitted by this frame's
        // drain + scene + subworlds + batches.
        let draw_count = (self.live_sections.len() + self.pending_uploads.len())
            * (DIRECTION_BUCKETS + 1)
            // scene + translucent + one GPU-indirect arena slot
            + 3
            + self.subworld_gpu.entry_count()
            + self.subworld_gpu.batch_count()
            + usize::from(self.entity_ber.is_some())
            + self.particle_draw_slots();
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
                        size: (world_w, world_h),
                        view_proj,
                        camera: *camera,
                        clear_rgb,
                        chunk_fades: frame.chunk_fades,
                        camera_position: camera.position,
                        focal_y_px: camera_focal_y_px(camera, world_h),
                        world_time_ticks: frame.world_time_ticks,
                    },
                );
                // Upscale the reduced-res world to native before the UI pass.
                self.encode_sharpen_upscale(&mut encoder, &native_view, (world_w, world_h));
            } else {
                self.encode_composed_world(
                    &mut encoder,
                    &ComposedWorldTarget {
                        view: &native_view,
                        size: (width, height),
                        view_proj,
                        camera: *camera,
                        clear_rgb,
                        chunk_fades: frame.chunk_fades,
                        camera_position: camera.position,
                        focal_y_px: camera_focal_y_px(camera, height),
                        world_time_ticks: frame.world_time_ticks,
                    },
                );
            }
        }
        self.encode_gameplay_screen_overlay(&mut encoder, &native_view, width, height);
        self.record_ui_overlay(&mut encoder, &native_view, width, height);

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

#[cfg(test)]
mod tests {
    use super::*;

    /// The camera-relative terrain decode must keep sub-millimeter world
    /// precision at vanilla's far coordinates: `world_rel` is rebuilt from
    /// an exact i32 section origin minus the camera's integer anchor, and
    /// `view_proj_rel = view_proj * T(camera_pos)` must satisfy the same
    /// clip transform the absolute path produced — without ever forming
    /// `world` in f32 (where X/Z = 1e6 quantizes to 0.0625 blocks and
    /// jittered every vertex differently).
    #[test]
    fn camera_relative_terrain_decode_is_sub_millimeter_at_far_coords() {
        // Eye ~1 000 000 blocks out on every axis with a sub-block
        // fraction — the case the absolute f32 path could not represent.
        let camera_pos = [1_000_000.37, 64.5, -999_999.75];
        let (anchor, frac) = camera_anchor_frac(camera_pos);
        assert_eq!(anchor, [1_000_000, 64, -1_000_000]);
        for axis in 0..3 {
            // `anchor + frac` rebuilds the eye; both halves stay exact.
            assert!((0.0..1.0).contains(&frac[axis]));
            assert!(
                (anchor[axis] as f32 + frac[axis] - camera_pos[axis]).abs() < 0.001,
                "axis {axis} anchor+frac drifted from the eye"
            );
        }

        // A section origin 16 blocks east of the anchor and a vertex near
        // its far corner: `origin_i - anchor` is an exact small i32
        // difference, so the f32 widen never sees an absolute coordinate.
        let origin_i = [1_000_016, 80, -1_000_000];
        let local = [8.0f32, 4.0, 12.0];
        let world_rel = [
            (origin_i[0] - anchor[0]) as f32 + local[0] - frac[0],
            (origin_i[1] - anchor[1]) as f32 + local[1] - frac[1],
            (origin_i[2] - anchor[2]) as f32 + local[2] - frac[2],
        ];
        // f64 ground truth for `world - camera_pos` — the decode must land
        // within a millimeter of it.
        let truth = [
            f64::from(origin_i[0]) + f64::from(local[0]) - f64::from(camera_pos[0]),
            f64::from(origin_i[1]) + f64::from(local[1]) - f64::from(camera_pos[1]),
            f64::from(origin_i[2]) + f64::from(local[2]) - f64::from(camera_pos[2]),
        ];
        for axis in 0..3 {
            assert!(
                (f64::from(world_rel[axis]) - truth[axis]).abs() < 0.001,
                "axis {axis}: world_rel={} truth={}",
                world_rel[axis],
                truth[axis]
            );
        }

        // The algebraic identity the WGSL relies on:
        // `(view_proj * T(cam)) * world_rel == view_proj * (world_rel + cam)`.
        // A wrong axis order or sign would show up as an O(1e6) clip error.
        let view_proj = Camera::default().view_projection(16.0 / 9.0);
        let rel_clip = crate::mat4_mul_vec4(
            &mat4_translate(&view_proj, camera_pos),
            [world_rel[0], world_rel[1], world_rel[2], 1.0],
        );
        let shifted = [
            world_rel[0] + camera_pos[0],
            world_rel[1] + camera_pos[1],
            world_rel[2] + camera_pos[2],
            1.0,
        ];
        let abs_clip = crate::mat4_mul_vec4(&view_proj, shifted);
        for component in 0..4 {
            assert!(
                (rel_clip[component] - abs_clip[component]).abs() < 0.5,
                "clip[{component}] rel={} abs={}",
                rel_clip[component],
                abs_clip[component]
            );
        }
    }

    /// `TERRAIN_SHEET` particles draw from the blocks atlas, so the instanced
    /// ring hands the terrain records to the leading (block-atlas) draw range
    /// and leaves the order inside each run alone.
    #[test]
    fn terrain_sheet_instances_lead_the_billboard_ring() {
        let instance = |x: f32| ParticleInstance {
            center: [x, 0.0, 0.0],
            ..ParticleInstance::default()
        };
        let mut instances = vec![instance(0.0), instance(1.0), instance(2.0), instance(3.0)];
        let flags = [false, true, false, true];
        assert_eq!(partition_terrain_instances(&mut instances, &flags), 2);
        let centers: Vec<f32> = instances.iter().map(|i| i.center[0]).collect();
        assert_eq!(centers, vec![1.0, 3.0, 0.0, 2.0]);
        // An all-particle frame and an all-terrain frame are left untouched.
        let mut plain = vec![instance(0.0), instance(1.0)];
        assert_eq!(
            partition_terrain_instances(&mut plain, &[false, false]),
            0
        );
        assert_eq!(plain[0].center[0], 0.0);
        let mut debris = vec![instance(0.0), instance(1.0)];
        assert_eq!(partition_terrain_instances(&mut debris, &[true, true]), 2);
        assert_eq!(debris[0].center[0], 0.0);
    }

    /// A `block` quad is the vanilla `TerrainParticle` render type; every
    /// other staged quad samples the particle sheet.
    #[test]
    fn block_quads_are_the_terrain_sheet() {
        use megu_client_mesh::ber_instancing::{VanillaParticleKind, VanillaParticleQuad};
        let quad = |kind| VanillaParticleQuad {
            kind,
            positions: [[0.0; 3]; 4],
            uv: [[0.0; 2]; 4],
            color: [1.0; 4],
        };
        assert!(quad(VanillaParticleKind::Block).is_terrain_sheet());
        for kind in [
            VanillaParticleKind::BlockMarker,
            VanillaParticleKind::Dust,
            VanillaParticleKind::Flame,
            VanillaParticleKind::PotionSwirl,
        ] {
            assert!(!quad(kind).is_terrain_sheet(), "{kind:?}");
        }
    }

    #[test]
    fn resident_visual_atlases_use_srgb_with_nearest_sampling() {
        let sampler = pixel_art_sampler(wgpu::AddressMode::ClampToEdge);
        assert_eq!(sampler.mag_filter, wgpu::FilterMode::Nearest);
        assert_eq!(sampler.min_filter, wgpu::FilterMode::Nearest);
        assert_eq!(sampler.mipmap_filter, wgpu::MipmapFilterMode::Nearest);

        let Ok(ctx) = request_gpu_device(RenderBackendPreference::Auto, None, None) else {
            crate::renderer::skip_without_gpu("atlas format test: no wgpu adapter");
            return;
        };
        let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
        let (entities, particles) = crate::vanilla_jar::load_visual_atlases_from_paths(None, &[]);
        renderer.upload_entity_texture_atlas(&entities);
        renderer.upload_particle_texture_atlas(&particles);
        for (texture, size) in [
            (&renderer.entity_atlas_texture, (entities.width, entities.height)),
            (&renderer.particle_atlas_texture, (particles.width, particles.height)),
        ] {
            assert_eq!((texture.width(), texture.height()), size);
            assert_eq!(texture.format(), wgpu::TextureFormat::Rgba8UnormSrgb);
        }
    }

    #[test]
    fn water_streams_keep_biome_colors_on_upload_and_resort() {
        let attributes = 1 | (15 << 9) | (3 << 13) | (1 << 15);
        let quad = |tint| [PackedVertex {
            attributes,
            tint,
            ..PackedVertex::default()
        }; 4];
        let mut packed = Vec::from(quad(0x3f76e4));
        packed.extend(quad(0x617b64));
        let loaded = section_geometry(&packed, &[0, 1], [0.0; 3], FluidSurface::Stylised);
        assert_eq!(loaded.water[0].tint, 0x3f76e4);
        assert_eq!(loaded.water[4].tint, 0x617b64);

        let reordered =
            reorder_tail_streams(&packed, &[0, 1], &[1, 0], [0.0; 3], FluidSurface::Stylised)
                .unwrap();
        assert_eq!(reordered.water[0].tint, 0x617b64);
        assert_eq!(reordered.water[4].tint, 0x3f76e4);
    }

    #[test]
    fn map_composition_rotates_player_arrow_and_clips_edge_markers() {
        let mut map = HudMap {
            id: 1,
            scale: 0,
            locked: false,
            pixels: vec![[37, 111, 173, 255]; MAP_EDGE * MAP_EDGE].into(),
            icons: vec![HudMapIcon {
                kind: 0,
                x: 0,
                z: 0,
                direction: 0,
                label: None,
            }],
        };
        let north = compose_map_pixels(&map, None);
        let at = |x, y| y * MAP_EDGE + x;
        assert_eq!(north[at(63, 60)], [252, 251, 233, 255]);
        assert_eq!(north[at(67, 63)], [37, 111, 173, 255]);
        map.icons[0].direction = 4;
        map.icons.push(HudMapIcon {
            kind: 2,
            x: -128,
            z: -128,
            direction: 0,
            label: None,
        });
        let east = compose_map_pixels(&map, None);
        assert_eq!(east[at(67, 63)], [252, 251, 233, 255]);
        assert_eq!(east[at(63, 60)], [37, 111, 173, 255]);
        assert_eq!(east[at(0, 0)], [171, 33, 24, 255]);
        assert_eq!(east[at(127, 0)], [37, 111, 173, 255]);
    }

    /// Minimal provenance-valid `vanilla_world_facts_1211.json` with 35
    /// synthetic rows — proves the table is index-driven data, not a
    /// hand-typed literal.
    fn world_facts_fixture() -> String {
        let rows: Vec<String> = (0..35)
            .map(|i| {
                format!(
                    "{{\"constant\":\"C{i}\",\"id\":\"minecraft:d{i}\",\"sprite\":\"spr{i}\",\
                     \"exploration_map_element\":false,\"map_color\":-1,\
                     \"show_on_item_frame\":{},\"track_count\":true}}",
                    i % 3 == 0
                )
            })
            .collect();
        format!(
            "{{\"format\":1,\"minecraft\":\"1.21.1\",\
             \"generated_by\":\"tools/vanilla_world_facts.py\",\"extractor_version\":1,\
             \"jar_sha1\":\"30c73b1c5da787909b2f73340419fdf13b9def88\",\
             \"map_decorations\":[{}]}}",
            rows.join(",")
        )
    }

    #[test]
    fn map_decoration_facts_parse_registry_order_and_flags() {
        let facts = map_decoration_facts_from_json(&world_facts_fixture()).unwrap();
        assert_eq!(facts.len(), 35);
        // Index-driven lookup: kind N resolves to the Nth row's sprite,
        // whatever the names are — no literal table can produce this.
        assert_eq!(facts.sprite(0), Some("spr0"));
        assert_eq!(facts.sprite(17), Some("spr17"));
        assert_eq!(facts.sprite(34), Some("spr34"));
        assert_eq!(facts.sprite(35), None);
        assert_eq!(facts.sprite(-1), None);
        assert_eq!(facts.get(3).unwrap().id, "minecraft:d3");
        // Fixture marks every third kind as frame-visible.
        assert!(facts.show_on_item_frame(0));
        assert!(!facts.show_on_item_frame(1));
        assert_eq!(facts.frame_visible_kinds().len(), 12);
        assert!(facts.frame_visible_kinds().contains(&33));
    }

    /// The production table must come from the generated artifact, not a
    /// hardcoded list: sprite ids and `show_on_item_frame` flags are pinned
    /// against `assets/vanilla_world_facts_1211.json` (a local generator
    /// output — absent checkouts skip, like the graphics-facts test).
    #[test]
    fn map_decoration_facts_come_from_world_facts_artifact() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../assets/vanilla_world_facts_1211.json");
        let Ok(text) = std::fs::read_to_string(&path) else {
            eprintln!(
                "skipped: {} is a local generator output (run \
                 tools/vanilla_world_facts.py --write)",
                path.display()
            );
            return;
        };
        let facts = map_decoration_facts_from_json(&text).unwrap();
        assert_eq!(facts.len(), 35);
        // Registry order pins the wire `kind` ordinal.
        assert_eq!(facts.sprite(0), Some("player"));
        assert_eq!(facts.sprite(1), Some("frame"));
        assert_eq!(facts.sprite(6), Some("player_off_map"));
        assert_eq!(facts.sprite(34), Some("trial_chambers"));
        assert_eq!(facts.get(6).unwrap().id, "minecraft:player_off_map");
        // `MapDecorationTypes` flags: markers/players stay off frames,
        // `frame` and the structure/banner markers render on them.
        assert!(!facts.show_on_item_frame(6));
        assert!(facts.show_on_item_frame(1));
        assert!(facts.show_on_item_frame(8));
    }

    #[test]
    fn item_frame_map_filters_show_on_item_frame_false_markers() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../assets/vanilla_world_facts_1211.json");
        let facts = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| map_decoration_facts_from_json(&text).ok())
            .unwrap_or_else(|| {
                map_decoration_facts_from_json(&world_facts_fixture()).expect("fixture parses")
            });
        // `fic$a.a` offset 225: `!frame_only || renderOnFrame()`.
        assert!(!map_decoration_renders(true, false));
        assert!(map_decoration_renders(true, true));
        assert!(map_decoration_renders(false, false));
        // With the real artifact `player_off_map` (kind 6) is filtered out
        // of the item-frame/cartography set while `frame` (kind 1) stays.
        if facts.sprite(6) == Some("player_off_map") {
            let visible = facts.frame_visible_kinds();
            assert!(!visible.contains(&6));
            assert!(visible.contains(&1));
            assert!(visible.contains(&8));
        }
    }

    #[test]
    fn held_map_parchment_bounds_and_decoration_depth_match_bytecode() {
        // `gev.a(fbi,gez,int,cuq)` parchment quad: [-7, 135] on both axes.
        assert_eq!(HELD_MAP_PARCHMENT_MIN, -7.0);
        assert_eq!(HELD_MAP_PARCHMENT_MAX, 135.0);
        let xs: Vec<f32> = HELD_MAP_PARCHMENT_VERTS.iter().map(|v| v.0).collect();
        let ys: Vec<f32> = HELD_MAP_PARCHMENT_VERTS.iter().map(|v| v.1).collect();
        assert_eq!(xs.iter().fold(f32::INFINITY, |a, &b| a.min(b)), -7.0);
        assert_eq!(xs.iter().fold(f32::NEG_INFINITY, |a, &b| a.max(b)), 135.0);
        assert_eq!(ys.iter().fold(f32::INFINITY, |a, &b| a.min(b)), -7.0);
        assert_eq!(ys.iter().fold(f32::NEG_INFINITY, |a, &b| a.max(b)), 135.0);
        // UVs cover the full texture exactly once, in emission order.
        let uvs: Vec<(f32, f32)> = HELD_MAP_PARCHMENT_VERTS
            .iter()
            .map(|v| (v.3, v.4))
            .collect();
        assert_eq!(uvs, vec![(0.0, 1.0), (1.0, 1.0), (1.0, 0.0), (0.0, 0.0)]);
        // `fic$a.a`: map surface at z=-0.01; decorations step -0.001 per
        // *rendered* index starting at 0.
        assert_eq!(MAP_SURFACE_Z, -0.01);
        assert_eq!(MAP_DECORATION_Z_STEP, -0.001);
        assert_eq!(map_decoration_depth(0), 0.0);
        assert_eq!(map_decoration_depth(1), -0.001);
        assert_eq!(map_decoration_depth(7), -0.007);
        // Decoration pose: rot * 22.5° about Z, translate to map-pixel
        // centre, scale (4,4,3), nudge (-0.125, 0.125, 0).
        let pose = map_decoration_pose(-128, 0, 4);
        assert_eq!(pose[0], MapPoseOp::PushPose);
        assert_eq!(
            pose[1],
            MapPoseOp::Translate(0.0, 64.0, -0.02),
            "x=-128 -> -128/2+64 = 0"
        );
        assert_eq!(pose[2], MapPoseOp::RotateZ(90.0));
        assert_eq!(pose[3], MapPoseOp::Scale(4.0, 4.0, 3.0));
        assert_eq!(pose[4], MapPoseOp::Translate(-0.125, 0.125, 0.0));
        assert_eq!(pose[5], MapPoseOp::PopPose);
    }

    #[test]
    fn held_map_and_item_frame_pose_ports_match_bytecode() {
        // `gev.a(fbi,gez,int,cuq)` fixed tail: YP180 → ZP180 → 0.38³ →
        // (-0.5,-0.5,0) → (1/128)³.
        assert_eq!(
            held_map_item_pose(),
            [
                MapPoseOp::RotateY(180.0),
                MapPoseOp::RotateZ(180.0),
                MapPoseOp::Scale(0.38, 0.38, 0.38),
                MapPoseOp::Translate(-0.5, -0.5, 0.0),
                MapPoseOp::Scale(0.0078125, 0.0078125, 0.0078125),
            ]
        );
        // `calculateMapTilt`: clamp(1.1 - p/45) → -cos(f·π)/2 + 0.5.
        assert!((held_map_tilt(0.0) - 1.0).abs() < 1e-6);
        assert!((held_map_tilt(27.0) - 0.5).abs() < 1e-6);
        assert!((held_map_tilt(90.0)).abs() < 1e-6);
        // One-handed: sign flips with the arm; map tail ends with the
        // shared item pose inside one push/pop pair.
        let right = one_handed_map_pose(true, 0.0, 0.0);
        let left = one_handed_map_pose(false, 0.0, 0.0);
        assert_eq!(right[0], MapPoseOp::Translate(0.125, -0.125, 0.0));
        assert_eq!(left[0], MapPoseOp::Translate(-0.125, -0.125, 0.0));
        assert_eq!(*right.last().unwrap(), MapPoseOp::PopPose);
        assert!(right
            .windows(5)
            .any(|w| w == held_map_item_pose().as_slice()));
        // Two-handed: ends scale(2,2,2) → item pose.
        let two = two_handed_map_pose(0.0, 0.0, 0.0);
        assert!(two.windows(5).any(|w| w == held_map_item_pose().as_slice()));
        // Item frame: invisible lifts the canvas to z=0.5, map-carrying
        // frames quantize yaw to (rot % 4) * 2 then add the canvas chain.
        let frame = item_frame_map_pose(false, 0, true);
        assert_eq!(frame[0], MapPoseOp::Translate(0.0, 0.0, 0.4375));
        assert_eq!(frame[1], MapPoseOp::RotateZ(0.0));
        assert!(frame.contains(&MapPoseOp::RotateZ(180.0)));
        assert!(frame.contains(&MapPoseOp::Translate(-64.0, -64.0, 0.0)));
        assert!(frame.contains(&MapPoseOp::Translate(0.0, 0.0, -1.0)));
        let odd = item_frame_map_pose(true, 5, true);
        assert_eq!(odd[0], MapPoseOp::Translate(0.0, 0.0, 0.5));
        assert_eq!(odd[1], MapPoseOp::RotateZ(90.0), "(5 % 4) * 2 * 45");
        let plain = item_frame_map_pose(false, 5, false);
        assert_eq!(plain[1], MapPoseOp::RotateZ(225.0));
        assert!(!plain.contains(&MapPoseOp::RotateZ(180.0)));
        // Glow frames force 15728850; normal frames keep packed light.
        assert_eq!(item_frame_map_light(true, 0x123456), 15_728_850);
        assert_eq!(item_frame_map_light(false, 0x123456), 0x123456);
        // Label caption (`fic$a.a` offsets 597–717):
        // scale = clamp(25 / width, 0, 6/9); translate centres the text
        // under the decoration at z=-0.025, then lifts it -0.1.
        assert_eq!(
            map_decoration_label_scale(25.0),
            MAP_DECORATION_LABEL_SCALE_MAX
        );
        assert_eq!(map_decoration_label_scale(50.0), 0.5);
        assert_eq!(map_decoration_label_scale(1000.0), 0.025);
        let label = map_decoration_label_pose(0, 0, 50.0);
        assert_eq!(label[0], MapPoseOp::PushPose);
        assert_eq!(label[1], MapPoseOp::Translate(51.5, 68.0, -0.025));
        assert_eq!(label[2], MapPoseOp::Scale(0.5, 0.5, 1.0));
        assert_eq!(label[3], MapPoseOp::Translate(0.0, 0.0, -0.1));
        assert_eq!(label[4], MapPoseOp::PopPose);
    }

    #[test]
    fn held_map_overlay_blits_rgba_only_inside_viewport() {
        let pref = RenderBackendPreference::Auto;
        if probe_adapters(pref).is_empty() {
            crate::renderer::skip_without_gpu("held map GPU readback: no Vulkan/DX12 adapter");
            return;
        }
        let ctx = request_gpu_device(pref, None, None).unwrap();
        eprintln!(
            "held map GPU readback adapter: {:?} {}",
            ctx.report.backend, ctx.report.name
        );
        let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
        let camera = Camera::default();
        let map = Arc::new(HudMap {
            id: 1,
            scale: 0,
            locked: false,
            pixels: vec![[37, 111, 173, 255]; MAP_EDGE * MAP_EDGE].into(),
            icons: Vec::new(),
        });
        let base = renderer
            .render_offscreen_rgba(96, 96, &camera, None)
            .unwrap();
        renderer.set_held_map_overlay(Some((&map, UiRect::new(48, 48, 32, 32))), None);
        let result = renderer
            .render_offscreen_rgba(96, 96, &camera, None)
            .unwrap();
        let inside = (60 * 96 + 60) * 4;
        let outside = (60 * 96 + 84) * 4;
        assert_ne!(&base[inside..inside + 4], &result[inside..inside + 4]);
        assert_eq!(&result[inside..inside + 4], &[37, 111, 173, 255]);
        assert_eq!(&result[outside..outside + 4], &base[outside..outside + 4]);
        renderer.set_held_map_overlay(None, None);
        let hidden = renderer
            .render_offscreen_rgba(96, 96, &camera, None)
            .unwrap();
        assert_eq!(&hidden[inside..inside + 4], &base[inside..inside + 4]);
    }

    #[test]
    fn offscreen_frames_reuse_color_target_and_readback_capacity() {
        let ctx = match request_gpu_device(RenderBackendPreference::Auto, None, None) {
            Ok(ctx) => ctx,
            Err(RendererError::NoAdapter(msg)) => {
                crate::renderer::skip_without_gpu(format!(
                    "offscreen resource reuse: no wgpu adapter ({msg})"
                ));
                return;
            }
            Err(error) => panic!("unexpected device error: {error}"),
        };
        eprintln!(
            "offscreen resource reuse adapter: {:?} {}",
            ctx.report.backend, ctx.report.name
        );
        let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
        let camera = Camera::default();
        let first = renderer
            .render_offscreen_rgba(63, 17, &camera, None)
            .unwrap();
        let target = renderer.offscreen_target.as_ref().unwrap();
        let texture = target.texture.clone();
        let view = target.view.clone();
        let readback = renderer.offscreen_readback.as_ref().unwrap().clone();

        let mut frame = ComposedFrame {
            subworlds: &mut SubWorldRenderBank::new(),
            lights: &[],
            atmosphere: &BiomeAtmosphereBlender::new(AtmosphereParams::default()),
            chunk_fades: &ChunkFadeTracker::new(),
            ui_rgba: None,
            world_revision: 0,
            world_time_ticks: DEMO_WORLD_TIME_TICKS,
        };
        let composed = renderer
            .render_offscreen_composed_frame(63, 17, &camera, &mut frame)
            .unwrap();
        assert_eq!(composed.len(), 63 * 17 * 4);
        let target = renderer.offscreen_target.as_ref().unwrap();
        assert_eq!(target.texture, texture);
        assert_eq!(target.view, view);
        assert_eq!(renderer.offscreen_readback.as_ref(), Some(&readback));

        // Crossing the row alignment boundary grows the readback buffer.
        let wide = renderer
            .render_offscreen_rgba(65, 17, &camera, None)
            .unwrap();
        assert_eq!(wide.len(), 65 * 17 * 4);
        let wide_texture = renderer.offscreen_target.as_ref().unwrap().texture.clone();
        let wide_readback = renderer.offscreen_readback.as_ref().unwrap().clone();
        assert_ne!(wide_texture, texture);
        assert!(wide_readback.size() > readback.size());

        let shrunk = renderer
            .render_offscreen_rgba(63, 17, &camera, None)
            .unwrap();
        let target = renderer.offscreen_target.as_ref().unwrap();
        assert_ne!(target.texture, wide_texture);
        assert_eq!((target.texture.width(), target.texture.height()), (63, 17));
        assert_eq!(renderer.offscreen_readback.as_ref(), Some(&wide_readback));
        assert_eq!(shrunk, first);
    }

    #[test]
    fn smooth_lighting_changes_staged_vertex_ao_bits() {
        let vertices = [PackedVertex {
            attributes: (1 << 20) | (1 << 25),
            ..PackedVertex::default()
        }; 4];
        let mut smooth = Vec::new();
        let mut flat = Vec::new();
        stage_compact_verts_with_smooth_lighting(&mut smooth, &vertices, true);
        stage_compact_verts_with_smooth_lighting(&mut flat, &vertices, false);
        assert_ne!(
            smooth, flat,
            "flat lighting must clear per-vertex AO shading"
        );
    }

    /// The fallback policy's failure surface: when hardware enumeration
    /// AND the software-fallback retry both fail, `NoAdapter` names both
    /// errors and tells the user what would fix it.
    #[test]
    fn no_adapter_message_reports_both_attempts_and_a_fix() {
        let msg = no_adapter_message(
            wgpu::Backends::VULKAN | wgpu::Backends::DX12,
            &"no hardware adapter".to_string(),
            &"no software rasterizer".to_string(),
        );
        assert!(msg.contains("no hardware adapter"), "{msg}");
        assert!(msg.contains("no software rasterizer"), "{msg}");
        assert!(msg.contains("Vulkan/DX12/Metal"), "{msg}");
        assert!(msg.contains("software rasterizer"), "{msg}");
    }

    /// `set_lighting_comfort_flags`/`prepare_shadow` write their toggles
    /// through `apply_lighting_feature_flags`: the exact packed bit
    /// pattern lands in `ShadowUniforms::camera_forward.w` while `.xyz`
    /// (the real view vector every WGSL pass reads) stays untouched, and
    /// the default `0.0` means neither invented term runs.
    #[test]
    fn lighting_comfort_flags_write_packed_bits_into_camera_forward_w() {
        let mut uniforms = build_shadow_uniforms_celestial(
            ShadowCamera::default(),
            BuiltinShadowQuality::High.config(),
            6000,
            0,
            EclipseMode::None,
        );
        assert_eq!(uniforms.camera_forward[3], 0.0);
        let forward_xyz = uniforms.camera_forward[..3].to_vec();
        for (comfort, bounce, expected) in [
            (false, false, 0.0),
            (true, false, 1.0),
            (false, true, 2.0),
            (true, true, 3.0),
        ] {
            apply_lighting_feature_flags(&mut uniforms, comfort, bounce);
            assert_eq!(
                uniforms.camera_forward[3], expected,
                "comfort {comfort} bounce {bounce}"
            );
            assert_eq!(uniforms.camera_forward[..3], forward_xyz);
            assert_eq!(
                uniforms.camera_forward[3],
                pack_lighting_feature_flags(comfort, bounce)
            );
        }
    }

    /// Only CPU-class adapters trigger the software-fallback warning;
    /// real hardware classes stay silent.
    #[test]
    fn software_fallback_detection_is_cpu_only() {
        assert!(adapter_is_software_fallback(wgpu::DeviceType::Cpu));
        for device_type in [
            wgpu::DeviceType::DiscreteGpu,
            wgpu::DeviceType::IntegratedGpu,
            wgpu::DeviceType::VirtualGpu,
            wgpu::DeviceType::Other,
        ] {
            assert!(
                !adapter_is_software_fallback(device_type),
                "{device_type:?}"
            );
        }
    }

    /// The hybrid-cloud WGSL branch (MAT_FLAG_CLOUD) must parse and
    /// validate under naga in both the f32 baseline and the f16 splice,
    /// and the CPU flag byte must match the shader constant without
    /// colliding with the vertex ABI.
    #[test]
    fn hybrid_cloud_wgsl_parses_and_validates_with_mat_flag_cloud() {
        use crate::subworld_render::{lit_wgsl_f16, COMPOSITE_LIT_WGSL, MAT_FLAG_CLOUD};
        use wgpu::naga::{
            front::wgsl,
            valid::{Capabilities, ValidationFlags, Validator},
        };
        for (name, source) in [
            ("COMPOSITE_LIT_WGSL", COMPOSITE_LIT_WGSL.to_string()),
            ("lit_wgsl_f16", lit_wgsl_f16()),
        ] {
            let module = wgsl::parse_str(&source)
                .unwrap_or_else(|err| panic!("{name}: {}", err.emit_to_string(&source)));
            Validator::new(ValidationFlags::all(), Capabilities::all())
                .validate(&module)
                .unwrap_or_else(|err| panic!("{name}: {}", err.emit_to_string(&source)));
        }
        // The CPU-side flag byte is the shader's MAT_FLAG_CLOUD_BIT and
        // the only claimed bit of the material-flags byte.
        assert_eq!(MAT_FLAG_CLOUD, 0x01);
        assert!(COMPOSITE_LIT_WGSL.contains("const MAT_FLAG_CLOUD_BIT: u32 = 1u;"));
        assert_eq!(std::mem::size_of::<TerrainVertex>(), 32);
        // Every cloud deck id is reserved and recognised by the family
        // predicate; ordinary entity sub-worlds are not.
        for (i, id) in [
            crate::live_session::CLOUD_SUBWORLD_ID,
            crate::live_session::CLOUD_SUBWORLD_ID_ALTO,
            crate::live_session::CLOUD_SUBWORLD_ID_CIRRUS,
        ]
        .iter()
        .enumerate()
        {
            assert!(is_cloud_subworld_id(*id), "deck {i} id must be a cloud id");
        }
        assert!(!is_cloud_subworld_id(1));
        assert!(!is_cloud_subworld_id(u64::MAX - 3));
    }

    /// H5: [`emitted_section_count`] yields the same unique-section count
    /// as the original per-record `HashSet` insert loop — including the
    /// culled-verdict skip — while the retained set is `.clear()`ed and
    /// reused, so a second identical region performs zero allocations.
    /// The only heap target inside the function is that retained set, so
    /// an unchanged bucket capacity across an identical-output re-run is
    /// a bit-exact zero-allocation proof (a `HashSet` never relinquishes
    /// buckets without growing).
    #[test]
    fn region_order_retains_capacity_and_stable_distance_ties() {
        let origins: Vec<_> = (-8..8)
            .flat_map(|x| (-8..8).map(move |z| [x * 8, 0, z * 8]))
            .collect();
        let mut order = Vec::new();
        let mut expected = origins.clone();
        let camera = [0.0, 32.0, 0.0];
        sort_regions_front_to_back(&mut expected, camera);
        order_regions(&mut order, origins.iter().copied(), camera);
        assert!(order.iter().map(|&(_, origin)| origin).eq(expected));
        let initial_buffer = order.as_ptr();
        let initial_capacity = order.capacity();

        let moved_camera = [128.0, 32.0, 128.0];
        let mut expected = origins.clone();
        sort_regions_front_to_back(&mut expected, moved_camera);
        order_regions(&mut order, origins.into_iter(), moved_camera);
        assert_eq!(order.as_ptr(), initial_buffer);
        assert_eq!(order.capacity(), initial_capacity);
        assert!(order.iter().map(|&(_, origin)| origin).eq(expected));
    }

    #[test]
    fn emitted_section_count_reuses_scratch_set_across_frames() {
        let camera = [8.0, 40.0, 8.0];
        // One section reaching two buckets, one reaching only bucket 0,
        // one fully culled — mirrors a region's merged-record shape.
        let shared = SectionCoord(1, 2, -1);
        let single = SectionCoord(0, 2, 0);
        let culled = SectionCoord(-3, 2, 4);
        let mut bucket_records: [Vec<ArenaDrawRecord>; DIRECTION_BUCKETS] =
            std::array::from_fn(|_| Vec::new());
        bucket_records[0].push(ArenaDrawRecord {
            coord: shared,
            start: 0,
            end: 6,
        });
        bucket_records[0].push(ArenaDrawRecord {
            coord: single,
            start: 6,
            end: 12,
        });
        bucket_records[0].push(ArenaDrawRecord {
            coord: culled,
            start: 12,
            end: 18,
        });
        bucket_records[1].push(ArenaDrawRecord {
            coord: shared,
            start: 6,
            end: 12,
        });
        bucket_records[3].push(ArenaDrawRecord {
            coord: culled,
            start: 18,
            end: 24,
        });

        let mut verdicts = CullVerdicts::default();
        verdicts.index_of.insert(culled, 0);
        verdicts.bits = vec![1];
        verdicts.len = 1;

        // Scalar replay of the pre-fix per-record dedup.
        let empty_meta = HashMap::new();
        let mut reference = HashSet::new();
        for (bucket, records) in bucket_records.iter().enumerate() {
            for record in records {
                let coord = &record.coord;
                if verdicts.contains(coord) {
                    continue;
                }
                if section_draw_mask(*coord, camera, 0) >> bucket & 1 != 0 {
                    reference.insert(*coord);
                }
            }
        }

        let mut scratch = HashSet::new();
        // Frame 1 warms the scratch's capacity (may allocate once).
        let first = emitted_section_count(
            &bucket_records,
            &verdicts,
            camera,
            &empty_meta,
            &mut scratch,
        );
        assert_eq!(first, reference.len(), "count must match the old loop");
        let capacity = scratch.capacity();
        // Frame 2 reuses it — the capacity must not move at all.
        let second = emitted_section_count(
            &bucket_records,
            &verdicts,
            camera,
            &empty_meta,
            &mut scratch,
        );
        assert_eq!(second, first);
        assert_eq!(scratch.capacity(), capacity, "capacity must persist");
    }

    /// H6: [`pack_region_indirect_records`] packs identical records/runs
    /// through the retained scratch `Vec`s — staged `pending_writes`
    /// stay excluded — and a camera-moving second frame allocates zero
    /// fresh collections.
    #[test]
    fn gpu_indirect_region_pack_reuses_scratch_with_zero_allocs() {
        let slot = |offset: u32| ArenaSlot {
            vertex_offset: offset,
            vertex_count: 8,
            bucket_ranges: [(0, 12); DIRECTION_BUCKETS],
        };
        let mut slots = BTreeMap::new();
        slots.insert(SectionCoord(0, 0, 0), slot(0));
        slots.insert(SectionCoord(2, 0, 0), slot(64));
        slots.insert(SectionCoord(0, 1, 0), slot(128));
        let mut pending: BTreeMap<SectionCoord, (u64, Vec<u8>)> = BTreeMap::new();
        pending.insert(SectionCoord(0, 1, 0), (7, vec![0; 8]));

        let mut slot_scratch: Vec<(SectionCoord, ArenaSlot)> = Vec::new();
        let mut record_coords: Vec<SectionCoord> = Vec::new();
        let mut records: Vec<SectionGpuRecord> = Vec::new();
        let origin = [0, 0, 0];

        // Frame 1 (cold scratch — may allocate) packs two resident
        // slots; the staged section is excluded.
        let first = pack_region_indirect_records(
            origin,
            &slots,
            &pending,
            [8.0, 40.0, 8.0],
            true,
            &mut slot_scratch,
            &mut record_coords,
            &mut records,
        )
        .expect("two resident slots must emit a run");
        assert_eq!(first.origin, origin);
        assert_eq!(first.first, 0);
        assert_eq!(first.count, 2, "staged slot must be excluded");
        assert_eq!(records.len(), 2);
        // Order-insensitive snapshot: the camera sort may reorder
        // records between frames, so compare sorted 64-byte blobs.
        let rec_blob = |records: &[SectionGpuRecord]| -> Vec<Vec<u8>> {
            let mut blob: Vec<Vec<u8>> = records
                .iter()
                .map(|r| bytemuck::bytes_of(r).to_vec())
                .collect();
            blob.sort();
            blob
        };
        let baseline_records = rec_blob(&records);
        let baseline_coords: std::collections::BTreeSet<SectionCoord> =
            record_coords.iter().copied().collect();

        // Frame 2 with a moved camera (camera-section crossing): the
        // same pack must reuse every scratch. The only heap targets
        // inside the function are these three retained `Vec`s, so
        // unchanged buffers (a `Vec` never reallocates without moving)
        // plus unchanged capacities prove zero heap traffic.
        records.clear();
        record_coords.clear();
        let buffers = (
            slot_scratch.as_ptr(),
            record_coords.as_ptr(),
            records.as_ptr(),
        );
        let capacities = (
            slot_scratch.capacity(),
            record_coords.capacity(),
            records.capacity(),
        );
        let second = pack_region_indirect_records(
            origin,
            &slots,
            &pending,
            [40.0, 40.0, 8.0],
            true,
            &mut slot_scratch,
            &mut record_coords,
            &mut records,
        )
        .expect("run must still emit");
        assert_eq!(
            (
                slot_scratch.as_ptr(),
                record_coords.as_ptr(),
                records.as_ptr(),
            ),
            buffers,
            "reused scratch buffers must not move",
        );
        assert_eq!(
            (
                slot_scratch.capacity(),
                record_coords.capacity(),
                records.capacity(),
            ),
            capacities,
            "reused scratch capacities must persist",
        );
        assert_eq!(second.origin, origin);
        assert_eq!(second.first, 0);
        assert_eq!(second.count, 2);
        assert_eq!(
            rec_blob(&records),
            baseline_records,
            "repacked records must be identical"
        );
        assert_eq!(
            record_coords
                .iter()
                .copied()
                .collect::<std::collections::BTreeSet<_>>(),
            baseline_coords,
            "repacked coords must be identical",
        );

        // The Morton-disabled branch is deterministic too: appended
        // coords stay in strict Morton order.
        pack_region_indirect_records(
            origin,
            &slots,
            &pending,
            [8.0, 40.0, 8.0],
            false,
            &mut slot_scratch,
            &mut record_coords,
            &mut records,
        )
        .expect("run must still emit");
        let tail = &record_coords[record_coords.len() - 2..];
        let keys: Vec<u64> = tail.iter().map(|&c| section_morton_key(c)).collect();
        let mut sorted_keys = keys.clone();
        sorted_keys.sort_unstable();
        assert_eq!(keys, sorted_keys, "morton order must hold");
    }

    /// H6 edge: a region whose slots are all still staging emits no run
    /// and appends no records — the same `None` the old loop's
    /// `slots.is_empty() -> continue` produced.
    #[test]
    fn gpu_indirect_region_pack_skips_fully_staged_region() {
        let mut slots = BTreeMap::new();
        slots.insert(
            SectionCoord(0, 0, 0),
            ArenaSlot {
                vertex_offset: 0,
                vertex_count: 4,
                bucket_ranges: [(0, 6); DIRECTION_BUCKETS],
            },
        );
        let mut pending: BTreeMap<SectionCoord, (u64, Vec<u8>)> = BTreeMap::new();
        pending.insert(SectionCoord(0, 0, 0), (3, vec![0; 4]));
        let mut slot_scratch = Vec::new();
        let mut record_coords = Vec::new();
        let mut records = Vec::new();
        assert!(
            pack_region_indirect_records(
                [0, 0, 0],
                &slots,
                &pending,
                [0.0, 0.0, 0.0],
                true,
                &mut slot_scratch,
                &mut record_coords,
                &mut records,
            )
            .is_none(),
            "a fully staged region must emit no run",
        );
        assert!(records.is_empty() && record_coords.is_empty());
    }

    /// The crosshair outline follows the target's selection shape: a bottom
    /// slab outlines its half-height box, a stair its step profile, and an
    /// unshaped state keeps the full-voxel fallback.
    #[test]
    fn selection_outline_follows_the_shape_boxes() {
        let slab = block_selection_outline_lines(
            [3, 64, -2],
            &[Aabb {
                min: [0.0, 0.0, 0.0],
                max: [1.0, 0.5, 1.0],
            }],
        );
        assert_eq!(slab.len(), 12, "a slab keeps its own 12 edges");
        assert!(slab.iter().all(|line| line.rgba == [0, 0, 0, 115]));
        assert!(
            slab.iter().all(|line| line.start[1] <= 64.5 && line.end[1] <= 64.5),
            "the slab outline must not reach the full block height: {slab:?}"
        );
        assert!(
            slab.iter()
                .all(|line| (3.0..=4.0).contains(&line.start[0])),
            "edges are placed in the targeted cell: {slab:?}"
        );

        let stair = block_selection_outline_lines(
            [0, 0, 0],
            &[
                Aabb {
                    min: [0.0, 0.0, 0.0],
                    max: [1.0, 0.5, 1.0],
                },
                Aabb {
                    min: [0.0, 0.5, 0.5],
                    max: [1.0, 1.0, 1.0],
                },
            ],
        );
        assert_eq!(stair.len(), 18, "the stepped union: {stair:?}");
        assert!(
            stair
                .iter()
                .any(|line| line.start[1] == 1.0 && line.end[1] == 1.0),
            "the upper step's top face is part of the outline"
        );

        let full = block_selection_outline_lines([0, 0, 0], &[]);
        assert_eq!(full.len(), 12, "an unshaped state keeps the full voxel");
        assert!(
            full.iter().all(|line| [line.start, line.end]
                .iter()
                .all(|point| point.iter().all(|v| (0.0..=1.0).contains(v)))),
            "the fallback is the unit cube: {full:?}"
        );
    }

    /// `LineStateShard` asks for `max(2.5, 2.5 * width / 1920)` physical
    /// pixels: 2.5 below the reference width and 5 at 3840.
    #[test]
    fn debug_line_width_matches_the_vanilla_line_state() {
        assert_eq!(debug_line_width_px(1280), 2.5);
        assert_eq!(debug_line_width_px(1920), 2.5);
        assert_eq!(debug_line_width_px(0), 2.5);
        assert!((debug_line_width_px(3840) - 5.0).abs() < 1.0e-6);
        assert!((debug_line_width_px(2560) - 3.333_333_3).abs() < 1.0e-4);
        assert!(debug_line_width_px(7680) > debug_line_width_px(3840));
    }

    /// The pipeline feeds the vertex stage two endpoints per segment plus a
    /// corner index, and the shader mirrors vanilla's screen-space
    /// perpendicular: the quad is exactly `line_width` physical pixels wide.
    #[test]
    fn debug_line_quad_expands_in_screen_space() {
        assert_eq!(DEBUG_LINE_TOPOLOGY, wgpu::PrimitiveTopology::TriangleList);
        assert_eq!(DEBUG_LINE_QUAD_VERTICES, 6);
        assert_eq!(
            std::mem::size_of::<DebugLineVertex>(),
            40,
            "start + end + color, no padding"
        );
        let attrs = DEBUG_LINE_VERTEX_LAYOUT.attributes;
        assert_eq!(DEBUG_LINE_VERTEX_LAYOUT.step_mode, wgpu::VertexStepMode::Vertex);
        assert_eq!(attrs.len(), 3, "both endpoints travel per vertex");
        assert_eq!(
            attrs
                .iter()
                .map(|attribute| (attribute.shader_location, attribute.offset))
                .collect::<Vec<_>>(),
            [(0, 0), (1, 12), (2, 24)]
        );
        assert_eq!(attrs[0].format, wgpu::VertexFormat::Float32x3);
        assert_eq!(attrs[1].format, wgpu::VertexFormat::Float32x3);
        assert_eq!(attrs[2].format, wgpu::VertexFormat::Float32x4);

        // CPU mirror of `debug_line_vs`: a horizontal NDC segment at 3840x2160
        // must come out `line_width` pixels tall and unchanged in length.
        let width = debug_line_width_px(3840);
        let screen = [3840.0f32, 2160.0];
        let start = [-0.5f32, 0.0f32];
        let end = [0.5f32, 0.0f32];
        let delta = [
            (end[0] - start[0]) * screen[0],
            (end[1] - start[1]) * screen[1],
        ];
        let length = delta[0].hypot(delta[1]);
        let direction = [delta[0] / length, delta[1] / length];
        let perpendicular = [-direction[1], direction[0]];
        let corners = [
            [0.0f32, -1.0f32],
            [0.0, 1.0],
            [1.0, -1.0],
            [1.0, -1.0],
            [1.0, 1.0],
            [0.0, 1.0],
        ];
        let pixels: Vec<[f32; 2]> = corners
            .iter()
            .map(|corner| {
                let base = if corner[0] > 0.5 { end } else { start };
                let offset = [
                    perpendicular[0] * (corner[1] * width / screen[0]),
                    perpendicular[1] * (corner[1] * width / screen[1]),
                ];
                let ndc = [base[0] + offset[0], base[1] + offset[1]];
                [ndc[0] * screen[0] * 0.5, ndc[1] * screen[1] * 0.5]
            })
            .collect();
        let span = pixels[1][1] - pixels[0][1];
        assert!(
            (span.abs() - width).abs() < 1.0e-3,
            "quad must be {width} px wide, got {span}"
        );
        assert!((pixels[0][0] - start[0] * screen[0] * 0.5).abs() < 1.0e-3);
        assert!((pixels[2][0] - end[0] * screen[0] * 0.5).abs() < 1.0e-3);

        for anchor in [
            "@group(1) @binding(0) var<uniform> line: LineUniforms;",
            "const LINE_CORNERS: array<vec2<f32>, 6>",
            "LINE_CORNERS[index % 6u]",
            "corner.y * line.params.x / screen",
        ] {
            assert!(
                DEBUG_LINE_WGSL.contains(anchor),
                "debug-line WGSL anchor missing: {anchor}"
            );
        }
    }
}

/// Producer-side colour-space boundaries: fog, clear colour and the composite
/// grade's tier lane.
#[cfg(test)]
mod color_space_boundary_tests {
    use super::{entity_quad_tint, sky_tier, srgb_rgb_to_linear, COMPOSITE_TERRAIN_WGSL};
    use crate::subworld_render::COMPOSITE_LIT_WGSL;
    use megu_client_mesh::builtin_shadow_wgsl::BuiltinShadowQuality;

    /// IEC 61966-2-1 EOTF, written out here so the shared helper cannot hide a
    /// typo behind itself.
    fn eotf(channel: f32) -> f32 {
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    }

    /// `FogRenderer.setupColor` hands over `byte / 255`; the frame uniform and
    /// the `_SRGB` clear value want linear light.
    #[test]
    fn fog_triples_are_decoded_into_linear_light() {
        // Noon Overworld fog `#649EC8`, a rainy evening, a Nether orange and
        // both ends of the transfer function.
        for fog in [
            [100.0 / 255.0, 158.0 / 255.0, 200.0 / 255.0],
            [0.18, 0.20, 0.26],
            [0.72, 0.28, 0.16],
            [0.04045, 0.5, 0.9],
            [0.0, 0.0031308, 1.0],
        ] {
            let linear = srgb_rgb_to_linear(fog);
            for channel in 0..3 {
                let expected = eotf(fog[channel]);
                assert!(
                    (linear[channel] - expected).abs() < 1.0e-6,
                    "{fog:?} channel {channel}: {} vs {expected}",
                    linear[channel]
                );
            }
        }
        // The audit's golden byte: 100 arrives at the shader as 0.1274, not
        // 0.392, so a fully fogged fragment displays 100 rather than 168.
        let fog = srgb_rgb_to_linear([100.0 / 255.0; 3]);
        assert!((fog[0] - 0.127_437_9).abs() < 1.0e-6, "{fog:?}");
        // White and black are fixed points: a clear can never drift there.
        assert_eq!(srgb_rgb_to_linear([1.0; 3]), [1.0; 3]);
        assert_eq!(srgb_rgb_to_linear([0.0; 3]), [0.0; 3]);
    }

    /// `Shadows: Off` is the vanilla-parity rung: the composite fragments emit
    /// their computed linear value untouched, which is what makes the horizon
    /// agree with the (also ungraded) dome.
    #[test]
    fn the_vanilla_rung_carries_no_grade() {
        assert_eq!(sky_tier(BuiltinShadowQuality::Off), 0.0);
        // Every preset above `Off` is a deliberate divergence and must be on.
        for quality in [
            BuiltinShadowQuality::Feather,
            BuiltinShadowQuality::Low,
            BuiltinShadowQuality::Natural,
            BuiltinShadowQuality::Medium,
            BuiltinShadowQuality::High,
        ] {
            assert!(sky_tier(quality) >= 1.0, "{quality:?}");
        }
    }

    /// The grade has one definition per world module and every fragment body
    /// calls it, so the `f16` splice and the `f32` module cannot diverge.
    #[test]
    fn both_world_modules_grade_through_the_tier_lane() {
        for (name, source, callers) in [
            ("terrain", COMPOSITE_TERRAIN_WGSL, 2),
            ("lit", COMPOSITE_LIT_WGSL, 1),
        ] {
            assert_eq!(
                source.matches("fn grade(color: vec3<f32>) -> vec3<f32>").count(),
                1,
                "{name}: the grade must have exactly one definition"
            );
            assert!(source.contains("if (env.tone.x < 1.0) {"), "{name}");
            assert_eq!(
                source.matches("grade(color),").count(),
                callers,
                "{name}: every fragment must return through the grade"
            );
            assert!(
                !source.contains("(filmic(color),"),
                "{name}: a fragment still bypasses the tier gate"
            );
        }
        // The `f16` terrain variant swaps only the dynamic-light aliases, so
        // its fragment bodies stay byte-identical to `COMPOSITE_TERRAIN_WGSL`
        // (preventing f16 drift on fluid UVs, mip gradients, cutout_mipped 0.5
        // threshold, and tier grading).
        let terrain_f16 = super::terrain_wgsl_f16();
        assert!(terrain_f16.starts_with("enable f16;\n"));
        assert!(terrain_f16.contains("alias DynLightVec = vec3<f16>;"));
        assert_eq!(
            terrain_f16
                .matches("fn grade(color: vec3<f32>) -> vec3<f32>")
                .count(),
            1
        );
        assert_eq!(terrain_f16.matches("grade(color),").count(), 2);
        let anchor = "@fragment\nfn terrain_fs(in: TerrainFragment)";
        let f32_frag =
            &COMPOSITE_TERRAIN_WGSL[COMPOSITE_TERRAIN_WGSL.find(anchor).expect("f32 anchor")..];
        let f16_frag = &terrain_f16[terrain_f16.find(anchor).expect("f16 anchor")..];
        assert_eq!(
            f16_frag, f32_frag,
            "f16 terrain fragment stages must stay byte-identical to f32"
        );
        assert!(
            f16_frag.contains("terrain_atlas_sample("),
            "f16 terrain must use terrain_atlas_sample (fluid rotation + mip grad)"
        );
        assert!(
            f16_frag.contains("select(0.1, 0.5, in.atlas_anim.z > 0.5)"),
            "f16 terrain must keep the leaves-only cutout_mipped 0.5 threshold"
        );
    }

    /// The tint lane is decoded at the producer, before the `unorm8x4` albedo
    /// pack that is symmetric and therefore space-neutral.
    #[test]
    fn the_entity_tint_lane_decodes_on_the_producer() {
        // `0x80` is sRGB 0.502, which is linear 0.2159.
        let tint = entity_quad_tint((1 << 30) | 0x0100_0000 | 0x808080, [1.0; 3]);
        assert!((tint[0] - 0.215_860_5).abs() < 1.0e-6, "{tint:?}");
    }

    /// The translucent pass draws back-to-front: the sort key is the
    /// squared distance to the section centre (`coord * 16 + 8`), ties
    /// break on `coord` so `HashMap` iteration order can never leak into
    /// the draw order.
    #[test]
    fn translucent_sections_sort_far_to_near_with_coord_ties() {
        use super::{translucent_section_distance2, translucent_section_order, SectionCoord};
        let camera = [8.0, 8.0, 8.0];
        let mut entries = vec![
            SectionCoord(0, 0, 0),
            SectionCoord(-1, 0, 0),
            SectionCoord(0, -1, 0),
            SectionCoord(1, 0, 0),
            SectionCoord(2, 0, 0),
            SectionCoord(0, 0, -3),
        ]
        .into_iter()
        .map(|coord| (translucent_section_distance2(coord, camera), coord))
        .collect::<Vec<_>>();
        entries.sort_by(translucent_section_order);
        let order: Vec<SectionCoord> = entries.iter().map(|(_, coord)| *coord).collect();
        // Centres: (0,0,-3)→z=-40, (2,0,0)→x=40, then the three 256-distance
        // ties ordered by coord, then the camera's own section last.
        assert_eq!(
            order,
            vec![
                SectionCoord(0, 0, -3),
                SectionCoord(2, 0, 0),
                SectionCoord(-1, 0, 0),
                SectionCoord(0, -1, 0),
                SectionCoord(1, 0, 0),
                SectionCoord(0, 0, 0),
            ]
        );
        // The sort is a pure function of the keys: shuffling the input
        // reproduces the identical order.
        let mut shuffled = entries.clone();
        shuffled.reverse();
        shuffled.sort_by(translucent_section_order);
        assert_eq!(
            shuffled.iter().map(|(_, c)| *c).collect::<Vec<_>>(),
            order
        );
    }

    /// `RenderType.lines()` layers its geometry with
    /// `VIEW_OFFSET_Z_LAYERING`; the debug-line pipeline carries the same
    /// pull as a negative depth bias so coplanar block faces cannot
    /// z-fight the selection outline.
    #[test]
    fn debug_lines_carry_the_view_offset_depth_bias() {
        let state = super::debug_line_depth_stencil();
        assert!(!state.depth_write_enabled.unwrap());
        assert_eq!(state.depth_compare, Some(wgpu::CompareFunction::LessEqual));
        let bias = state.bias;
        assert_eq!(bias.constant, -2);
        assert_eq!(bias.slope_scale, -1.0);
        assert_eq!(bias.clamp, 0.0);
    }

    /// `set_fog_mob_effects`/`set_world_is_flat`/`set_biome_sky_fog_colors`
    /// feed the live `FogRenderer` producers: the override priority
    /// (lava/powder snow > blindness > darkness > water > air), the
    /// `FOG_SKY`/`FOG_TERRAIN` ranges and the `clear_color_scale` void
    /// darkening all come out of `resolve_frame_sky`.
    #[test]
    fn fog_state_setters_drive_the_live_vanilla_sky() {
        use super::{request_gpu_device, GpuRenderer, OFFSCREEN_FORMAT};
        use megu_client_mesh::RenderBackendPreference;
        let Ok(ctx) = request_gpu_device(RenderBackendPreference::Auto, None, None) else {
            crate::renderer::skip_without_gpu("fog state test: no wgpu adapter");
            return;
        };
        let mut renderer = GpuRenderer::new(ctx, OFFSCREEN_FORMAT);
        let rd = crate::vanilla_render_distance_blocks(12);

        // Default procedural world: air fog, `0.03125` void scale.
        assert_eq!(
            renderer.live_vanilla_fog_override(),
            crate::atmosphere::VanillaFogOverride::None
        );
        let base = renderer.resolve_frame_sky(6_000, rd, 64.0);
        // Terrain keeps the `rd - clamp(rd/10, 4, 64)` near band; the sky
        // mode resolves `(0, rd)` on the same unfloored distance.
        assert!((base.fog_range.0 - (rd - (rd / 10.0).clamp(4.0, 64.0))).abs() < 1.0e-4);
        assert!((base.fog_range.1 - rd).abs() < 1.0e-4);
        assert_eq!(base.sky_fog_range, (0.0, rd));

        // Blindness with >20 ticks left saturates `ger$a`'s lerp: terrain
        // `(1.25, 5)`, sky `(0, 4)` at any render distance.
        renderer.set_fog_mob_effects(Some(100), None, 0.5);
        let blind = renderer.resolve_frame_sky(6_000, rd, 64.0);
        assert!((blind.fog_range.0 - 1.25).abs() < 1.0e-4);
        assert!((blind.fog_range.1 - 5.0).abs() < 1.0e-4);
        assert!((blind.sky_fog_range.0).abs() < 1.0e-6);
        assert!((blind.sky_fog_range.1 - 4.0).abs() < 1.0e-4);
        // The effect factor replaces the void factor: at the world bottom
        // the fog still reads black, not the `0.03125`-scaled void ramp.
        let blind_deep = renderer.resolve_frame_sky(6_000, rd, -63.0);
        assert!(blind_deep.fog_rgb.iter().all(|c| *c <= 0.05));

        // Darkness blend `0.5` lerps the end toward `15.0`:
        // `f6 = 192 + 0.5 * (15 - 192) = 103.5`.
        renderer.set_fog_mob_effects(None, Some(240), 0.5);
        let dark = renderer.resolve_frame_sky(6_000, rd, 64.0);
        assert!((dark.fog_range.1 - 103.5).abs() < 1.0e-3);
        assert!((dark.fog_range.0 - 77.625).abs() < 1.0e-3);
        assert!((dark.sky_fog_range.1 - 103.5).abs() < 1.0e-3);
        assert_eq!(dark.sky_fog_range.0, 0.0);

        // Both effects: blindness resolves first (`ger.c` list order).
        renderer.set_fog_mob_effects(Some(100), Some(240), 0.5);
        let both = renderer.resolve_frame_sky(6_000, rd, 64.0);
        assert!((both.fog_range.1 - 5.0).abs() < 1.0e-4);

        // Lava/powder snow beat every status effect.
        renderer.set_world_env_frame(
            0,
            0.0,
            0.0,
            0,
            crate::atmosphere::CameraFluid::Lava,
            false,
            0,
            [0.0; 3],
            0.0,
        );
        renderer.set_fog_mob_effects(Some(100), Some(240), 0.5);
        let lava = renderer.resolve_frame_sky(6_000, rd, 64.0);
        assert!((lava.fog_range.0 - 0.25).abs() < 1.0e-6);
        assert!((lava.fog_range.1 - 1.0).abs() < 1.0e-6);
        renderer.set_world_env_frame(
            0,
            0.0,
            0.0,
            0,
            crate::atmosphere::CameraFluid::None,
            false,
            0,
            [0.0; 3],
            0.0,
        );
        renderer.set_fog_mob_effects(None, None, 1.0);

        // `is_flat` lifts `clear_color_scale` to `1.0`: below the build
        // floor the void factor hits `1.0` far sooner than `0.03125`.
        let procedural = renderer.resolve_frame_sky(6_000, rd, -40.0);
        let flat = {
            renderer.set_world_is_flat(true);
            renderer.resolve_frame_sky(6_000, rd, -40.0)
        };
        renderer.set_world_is_flat(false);
        // eye -40, min_build -64: procedural factor = 24 * 0.03125 = 0.75
        // → fog * 0.5625; flat factor = 24 → clamped 1.0 → fog untouched.
        for i in 0..3 {
            assert!(
                flat.fog_rgb[i] > procedural.fog_rgb[i],
                "flat {flat:?} vs procedural {procedural:?}"
            );
        }
        let flat_deep = {
            renderer.set_world_is_flat(true);
            // At eye -63.8 (0.2 above min_build -64), flat clear_color_scale=1.0
            // yields factor 0.2 -> squared 0.04 < 0.05.
            let deep = renderer.resolve_frame_sky(6_000, rd, -63.8);
            renderer.set_world_is_flat(false);
            deep
        };
        assert!(flat_deep.fog_rgb.iter().all(|c| *c < 0.05));

        // Biome colours reach every producer the input carries.
        renderer.set_biome_sky_fog_colors([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
        renderer.set_fog_mob_effects(None, None, 1.0);
        renderer.set_world_env_frame(
            0,
            0.0,
            0.0,
            0,
            crate::atmosphere::CameraFluid::Water,
            false,
            0,
            [0.0; 3],
            0.0,
        );
        let water = renderer.resolve_frame_sky(6_000, rd, 64.0);
        assert!(water.fog_rgb.iter().any(|c| *c > 0.5), "{:?}", water.fog_rgb);
    }

    /// Both seamless-portal WGSL stages parse and validate under naga —
    /// the stencil quad rasterizer and the fullscreen composite blit.
    #[test]
    fn seamless_portal_wgsl_validates_under_naga() {
        use super::{PORTAL_COMPOSITE_WGSL, PORTAL_STENCIL_WGSL};
        use wgpu::naga::{
            front::wgsl,
            valid::{Capabilities, ValidationFlags, Validator},
        };
        for (name, source) in [
            ("PORTAL_STENCIL_WGSL", PORTAL_STENCIL_WGSL),
            ("PORTAL_COMPOSITE_WGSL", PORTAL_COMPOSITE_WGSL),
        ] {
            let module = wgsl::parse_str(source)
                .unwrap_or_else(|err| panic!("{name}: {}", err.emit_to_string(source)));
            Validator::new(ValidationFlags::all(), Capabilities::all())
                .validate(&module)
                .unwrap_or_else(|err| panic!("{name}: {}", err.emit_to_string(source)));
        }
    }

    /// A gate spec on the `+Z` source frame dead ahead of the camera —
    /// the same canonical shape `SeamlessGateSpec::new` produces.
    fn portal_test_gate(gate_id: u64, target_dim: &str) -> megu_proto::seamless_portal::SeamlessGateSpec {
        megu_proto::seamless_portal::SeamlessGateSpec::new(
            gate_id,
            "minecraft:overworld",
            target_dim,
            [0.0, 64.0, 0.0],
            [0.0, 64.0, 8.0],
        )
    }

    /// `build_portal_camera_uniforms` produces a finite, oblique-clipped
    /// destination `view_proj` (provably different from the unclipped
    /// camera projection), a stencil aperture inside NDC for a gate dead
    /// ahead, the `max_recursion.min(2)` clamp, and the off-screen
    /// collapse for a gate behind the eye.
    #[test]
    fn portal_camera_uniforms_clip_and_degrade_cleanly() {
        use super::{build_portal_camera_uniforms, Camera};
        let camera = Camera {
            position: [0.0, 64.0, 10.0],
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            ..Camera::default()
        };
        let aspect = 16.0 / 9.0;
        let mut spec = portal_test_gate(1, "minecraft:the_nether");
        spec.max_recursion = 8;

        let config = build_portal_camera_uniforms(&camera, &spec, aspect)
            .expect("finite gate in front of the camera");
        assert_eq!(config.gate_id, 1);
        // `min(2)` clamp: the wire cap is 8, the client grants 2.
        assert_eq!(config.recursion_depth, 2);
        assert!(config.view_proj.iter().flatten().all(|v| v.is_finite()));
        // The oblique near-plane clip must actually fold into the matrix:
        // `view_proj` differs from the unclipped camera projection, and
        // `camera.view_projection` is exactly that unclipped matrix.
        let unclipped = config.camera.view_projection(aspect);
        let max_delta = config
            .view_proj
            .iter()
            .flatten()
            .zip(unclipped.iter().flatten())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(
            max_delta > 1.0e-6,
            "oblique clip left the destination projection untouched (max delta {max_delta})"
        );
        // Aperture: a 2×2-block gate ~10 blocks ahead lands well inside
        // NDC — never the (2, 2) off-screen sentinel.
        for corner in config.aperture_ndc {
            assert!(
                corner[0].abs() <= 1.0 && corner[1].abs() <= 1.0,
                "aperture corner {corner:?} escaped NDC"
            );
        }
        assert_ne!(config.aperture_ndc, [[2.0; 2]; 4]);

        // `max_recursion = 0` clamps to zero — the staging setter drops
        // it, so the builder reports the honest depth.
        spec.max_recursion = 0;
        let zero = build_portal_camera_uniforms(&camera, &spec, aspect).unwrap();
        assert_eq!(zero.recursion_depth, 0);

        // Gate behind the eye (camera yawed 180°): the destination view
        // still builds, but the aperture collapses off-screen so the
        // stencil pass rasterizes nothing for it.
        let turned = Camera {
            yaw_deg: 180.0,
            ..camera
        };
        let behind = build_portal_camera_uniforms(&turned, &spec, aspect).unwrap();
        assert_eq!(behind.aperture_ndc, [[2.0; 2]; 4]);
        assert!(behind.view_proj.iter().flatten().all(|v| v.is_finite()));
    }
}
