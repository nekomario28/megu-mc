// SPDX-License-Identifier: LGPL-3.0-or-later
//! Frame/env/light UBO packing and the union light mask.

use super::*;

impl GpuRenderer {
    /// Write the frame uniform from an explicit fog state instead of the
    /// vanilla `evaluate_sky_and_fog` — the composed pass takes its fog
    /// color and distances from the atmosphere blender.
    pub(in crate::renderer) fn write_frame_uniforms(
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
    pub(in crate::renderer) fn write_frame_uniforms_with_view_proj(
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
            // `_pad[0]` = integer-tick world seconds, `_pad[1]` = sub-tick
            // fractional seconds; together `frame._pad.x + frame._pad.y` drive
            // smooth GPU-evaluated analytical kinetic rotation in `inst_vs`.
            _pad: [
                world_time_ticks as f32 / 20.0,
                uniforms::live_clock_partial() / 20.0,
                0.0,
                0.0,
            ],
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
        // staging cadence, so its matrix is rewritten on every frame that
        // draws a lane. A frame with no glint, emissive, energy-swirl or
        // `ENTITY_SHADOW` quad records no draw at all
        // (`EntityOverlayPass::encode` skips every empty ring), so its uniform
        // is never sampled and the upload is skipped instead of paid for.
        if self.entity_overlay_frame_uniforms_needed() {
            self.entity_overlay_pass.write_frame_uniforms(
                &self.ctx.queue,
                view_proj,
                camera.position,
                self.entity_overlay_clock,
                (fog_start, fog_end),
            );
        }
        // The lightning lane fades with the same `linear_fog_fade` span and
        // shares the overlay lane's wall clock (it has no scroll of its own,
        // but the uniform layout is identical). The lit beam/shell lanes mix
        // toward the same linear fog colour the terrain stream uses. Same
        // gate: no staged bolt and no staged lit lane means no draw, so no
        // uniform either.
        if self.entity_fx_frame_uniforms_needed() {
            self.entity_fx_pass.write_frame_uniforms(
                &self.ctx.queue,
                camera,
                view_proj,
                self.entity_overlay_clock,
                (fog_start, fog_end),
                srgb_rgb_to_linear(fog_rgb),
            );
        }
    }

    /// `true` while any overlay lane — the three additive ones (armor glint,
    /// emissive, energy swirl) or the alpha-composited `ENTITY_SHADOW` lane —
    /// has quads staged, the only case in which
    /// [`crate::entity_overlay_pass::EntityOverlayPass::write_frame_uniforms`]
    /// uploads a uniform something samples.
    pub(in crate::renderer) fn entity_overlay_frame_uniforms_needed(&self) -> bool {
        self.entity_overlay_pass.quad_counts() != (0, 0, 0)
            || self.entity_overlay_pass.shadow_quad_count() > 0
    }

    /// `true` while the lightning lane or either lit beam/shell lane
    /// ([`crate::entity_fx_pass::EntityFxLitLane`]) has quads staged.
    pub(in crate::renderer) fn entity_fx_frame_uniforms_needed(&self) -> bool {
        self.entity_fx_pass.quad_count() > 0 || self.entity_fx_pass.lit_quad_counts() != (0, 0)
    }

    /// Byte-compared upload of `env_ubo` — steady frames upload zero bytes.
    pub(in crate::renderer) fn write_env_ubo_dedup(&mut self, env: &CompositeEnvUniforms) {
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
    pub(in crate::renderer) fn write_lights_ubo_dedup(&mut self, lights: &VfxLightsGpu) {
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
    pub(in crate::renderer) fn lit_union_light_mask(&self, uniforms: &VfxLightUniforms) -> u64 {
        if uniforms.light_count[0] == 0
            || self.scene.is_some()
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
    pub(in crate::renderer) fn write_env_uniforms(&mut self, frame: &ComposedFrame<'_>) {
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
            // Same `FogShape`/`constantAmbientLight` lanes as the window path,
            // resolved from the frame sky this composed path stages above.
            atmo: composite_atmo_lane(
                self.frame_sky
                    .map_or(VanillaFogShape::Cylindrical, |sky| sky.fog_shape),
                self.world_env_dimension_kind,
            ),
            depth_tint: [
                atmo.depth_tint_rgb[0],
                atmo.depth_tint_rgb[1],
                atmo.depth_tint_rgb[2],
                atmo.depth_tint_strength,
            ],
            // Same rung as the window path and the dome's `render_params.x`;
            // `tone.y` wetness follows the same `MeguNatural` gate, and
            // `optics` carries the live lighting toggles + cloud deck.
            tone: [
                effective_grading_tier(self.visual_style, self.shadow_quality),
                env_tone_wetness(self.visual_style, self.rain_wetness),
                if self.post_frame.hdr { 1.0 } else { 0.0 },
                0.0,
            ],
            optics: composite_optics_lane(
                self.visual_style,
                self.comfort_exposure,
                self.indirect_light_bounce,
                self.cloud_deck_coverage(),
                frame.world_time_ticks,
            ),
        };
        self.write_env_ubo_dedup(&env);
        let uniforms = pack_vfx1_lights(frame.lights, self.shadow_quality);
        let union_mask = self.lit_union_light_mask(&uniforms);
        let packed = VfxLightsGpu::from(&uniforms.with_region_light_mask(union_mask));
        self.write_lights_ubo_dedup(&packed);
    }
}
