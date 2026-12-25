// SPDX-License-Identifier: LGPL-3.0-or-later
//! Adapter probing, device negotiation, and the GPU-dependent test gate.

use super::*;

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

/// A live `wgpu` adapter+device pair plus the negotiated client-port
/// pipeline verdicts. Shared by the offscreen and surface render paths.
pub struct GpuDevice {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub report: AdapterReport,
    /// Driver pipeline cache negotiated via `Features::PIPELINE_CACHE` and
    /// seeded from [`crate::pipeline_cache_store::PipelineCacheStore`] at
    /// device creation (`None` when the adapter lacks the feature or no
    /// cache directory is available). Pipeline descriptors reference it
    /// through [`Self::pipeline_cache`]; [`Self::save_pipeline_cache`]
    /// persists `get_data` back to the store.
    pub(super) pipeline_cache: Option<wgpu::PipelineCache>,
    /// `(store, key)` backing [`Self::pipeline_cache`]; `None` whenever the
    /// cache itself is `None`.
    pub(super) pipeline_cache_store: Option<(
        crate::pipeline_cache_store::PipelineCacheStore,
        crate::pipeline_cache_store::PipelineCacheKey,
    )>,
}

impl GpuDevice {
    /// Clone the shared device handles with a replaced adapter report; the
    /// negotiated pipeline cache rides along. Tests use this to exercise a
    /// precision path the adapter report gates without rebuilding the device.
    pub fn clone_with_report(&self, report: AdapterReport) -> Self {
        Self {
            instance: self.instance.clone(),
            adapter: self.adapter.clone(),
            device: self.device.clone(),
            queue: self.queue.clone(),
            report,
            pipeline_cache: self.pipeline_cache.clone(),
            pipeline_cache_store: self.pipeline_cache_store.clone(),
        }
    }

    /// The negotiated pipeline cache for `RenderPipelineDescriptor::cache` /
    /// `ComputePipelineDescriptor::cache`, or `None` when the feature was
    /// not granted.
    pub fn pipeline_cache(&self) -> Option<&wgpu::PipelineCache> {
        self.pipeline_cache.as_ref()
    }

    /// Persist the pipeline cache blob through the store (atomic write +
    /// prune). Observable: logs the byte count on success, the reason on
    /// failure. No-op without a negotiated cache.
    pub fn save_pipeline_cache(&self) {
        let Some((store, key)) = &self.pipeline_cache_store else {
            return;
        };
        let Some(cache) = &self.pipeline_cache else {
            return;
        };
        match cache.get_data() {
            Some(data) => match store.save_atomic(key, &data) {
                Ok(()) => {
                    eprintln!(
                        "pipeline cache: saved {} bytes to {}",
                        data.len(),
                        store.dir().display()
                    );
                }
                Err(error) => {
                    eprintln!("pipeline cache: save failed: {error}");
                }
            },
            None => {
                eprintln!("pipeline cache: driver returned no data to persist");
            }
        }
    }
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

    // Uncaptured-error sink, installed before the first resource exists: a
    // validation error raised while building the frame's pipelines then names
    // itself in the log instead of panicking on wgpu's callback thread or
    // silently poisoning every later frame. Device loss travels on its own
    // callback in wgpu, so it gets its own lane beside it.
    device.on_uncaptured_error(Arc::new(|error: wgpu::Error| record_gpu_error(&error)));
    device.set_device_lost_callback(|reason, message| {
        record_gpu_device_lost(reason, &message);
    });

    // Disk-backed pipeline cache: only when the adapter granted
    // `Features::PIPELINE_CACHE`. The store keys entries on the full
    // `(vendor, device, backend, driver, shader-source hash, version)`
    // identity, so a driver/GPU/shader/client change lands on a fresh
    // file instead of a stale hit. `store.load` is fail-closed — its
    // output is always bytes a previous `PipelineCache::get_data`
    // produced, which is exactly the safety precondition of
    // `Device::create_pipeline_cache`'s `data` field.
    let mut pipeline_cache = None;
    let mut pipeline_cache_store = None;
    if required_features.contains(wgpu::Features::PIPELINE_CACHE) {
        let shader_source = pipeline_cache_shader_source();
        let key = crate::pipeline_cache_store::PipelineCacheKey::from_adapter_info(
            &adapter.get_info(),
            &shader_source,
            env!("CARGO_PKG_VERSION"),
        );
        let store = crate::vanilla_bootstrap::default_vanilla_cache_dir()
            .map(|dir| dir.join("pipeline-cache"))
            .and_then(|dir| {
                crate::pipeline_cache_store::PipelineCacheStore::open(
                    dir,
                    crate::pipeline_cache_store::DEFAULT_MAX_ENTRIES,
                )
                .map_err(|error| {
                    eprintln!("pipeline cache: cannot open store: {error}");
                    error
                })
                .ok()
            });
        if let Some(store) = store {
            let data = store.load(&key);
            match &data {
                Some(blob) => {
                    eprintln!(
                        "pipeline cache: loaded {} bytes for {}",
                        blob.len(),
                        key.backend
                    );
                }
                None => {
                    eprintln!("pipeline cache: miss — compiling cold");
                }
            }
            // `PipelineCacheStore::load` is fail-closed: it only returns bytes
            // an earlier `PipelineCache::get_data` produced for this exact key,
            // which is the precondition the crate's `create_pipeline_cache`
            // wrapper documents and checks.
            let cache =
                crate::create_pipeline_cache(&device, "megu-pipeline-cache", data.as_deref());
            pipeline_cache = Some(cache);
            pipeline_cache_store = Some((store, key));
        } else {
            eprintln!("pipeline cache: no cache directory — session-only caching disabled");
        }
    }
    Ok(GpuDevice {
        instance,
        adapter,
        device,
        queue,
        report,
        pipeline_cache,
        pipeline_cache_store,
    })
}

/// Shader-source identity hashed into [`PipelineCacheKey`]: every builtin
/// WGSL module the renderer can compile, concatenated with its file name
/// so reordering cannot alias. Runtime shaderpack sources are not
/// enumerable here — the wgpu cache keys pipelines internally, so this
/// hash only decides which on-disk envelope the blob lives in.
pub(super) fn pipeline_cache_shader_source() -> Vec<u8> {
    use megu_client_mesh::builtin_shadow_wgsl::{
        BUILTIN_SHADOW_CASTER_SHADERS, BUILTIN_SHADOW_SHADERS,
    };
    let mut out = Vec::new();
    for (name, source) in BUILTIN_SHADOW_SHADERS
        .iter()
        .chain(BUILTIN_SHADOW_CASTER_SHADERS.iter())
    {
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        out.extend_from_slice(source.as_bytes());
        out.push(0);
    }
    out
}

/// Error text when neither the hardware pass nor the software-fallback
/// retry produced an adapter — kept as a named function so the fallback
/// policy's failure surface is unit-testable without a GPU.
pub(super) fn no_adapter_message(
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

/// Parse the strict-mode switch. `None` (unset) and `""`/`"0"` mean "a host
/// without an adapter may skip"; `"1"` means "a GPU-dependent test that did
/// not run is a failure here". Any other spelling is a configuration error, not
/// a truthy string: `MEGU_REQUIRE_GPU=yes` silently reading as "off" is the
/// same false green as a skip.
pub(super) fn parse_require_gpu(value: Option<&str>) -> bool {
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

/// `true` when `device_type` is a CPU rasterizer (Microsoft WARP via
/// `force_fallback_adapter`, or a lavapipe/llvmpipe device the platform
/// offered anyway) — the session warns once at adapter negotiation.
pub(super) fn adapter_is_software_fallback(device_type: wgpu::DeviceType) -> bool {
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
/// [`terrain_wgsl`]/[`sky_wgsl`]), `SUBGROUP` (subgroup-op shaders),
/// `PIPELINE_CACHE` (the disk-backed [`wgpu::PipelineCache`] persisted by
/// [`crate::pipeline_cache_store::PipelineCacheStore`]), and
/// `INDIRECT_FIRST_INSTANCE` (non-zero `first_instance` in indirect draw args,
/// which is how the baked-quad batch selects a section's metadata record).
/// The result is `supported` intersected with that set — a bit the adapter
/// does not advertise is never requested, so `request_device` stays infallible
/// on adapters lacking any of them.
pub fn optional_device_features(supported: wgpu::Features) -> wgpu::Features {
    supported
        & (wgpu::Features::SHADER_F16
            | wgpu::Features::SUBGROUP
            | wgpu::Features::PIPELINE_CACHE
            | wgpu::Features::INDIRECT_FIRST_INSTANCE)
}

/// Shutdown persist: the driver pipeline cache only fills as pipelines
/// are created, so the last `get_data` snapshot is written once when
/// the device is torn down (window close, quit, session end).
impl Drop for GpuDevice {
    fn drop(&mut self) {
        self.save_pipeline_cache();
    }
}
