// SPDX-License-Identifier: LGPL-3.0-or-later

//! Standalone synchronous GPU-culling readback probes for integration tests.
//!
//! The production frame pipeline in [`super::frame`] and [`super::gpu_culling`]
//! is strictly 1-submit / 0-`PollType::Wait` (indirect args stay GPU-resident).
//! These two methods exist solely for the zero-bloat integration test harness
//! (`gpu_ramvram_zerobloat_1_tests.rs`) that reads back GPU cull verdicts to
//! cross-check them against CPU reference bounds.

use super::*;

impl GpuRenderer {
    /// Standalone submit-and-build wrapper over `encode_gpu_hiz_build` for the
    /// GPU culling integration test harness.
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

    /// Standalone GPU compute section cull with synchronous readback for
    /// integration tests (`gpu_ramvram_zerobloat_1_tests.rs`). Never invoked
    /// on the live frame render path.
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
            hiz_view_proj: self.gpu_hiz_frame_vp.unwrap_or(*view_proj),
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
        let size = (records.len() * std::mem::size_of::<IndirectArgs>()) as u64;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gpu-cull-readback"),
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        encoder.copy_buffer_to_buffer(&args_buf, 0, &readback, 0, size);
        self.ctx.queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(GPU_READBACK_TIMEOUT),
        });
        let mapped = rx
            .recv_timeout(GPU_READBACK_TIMEOUT)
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
}
