// SPDX-License-Identifier: LGPL-3.0-or-later
//! Frame sky resolution, fog lanes, the celestial/weather frame, cloud
//! coverage, and the stellar sky staging.

use super::*;

impl GpuRenderer {
    /// `ClientLevel.getSkyColor`, `FogRenderer.setupColor` and `setupFog` for
    /// one frame — the single producer of the sky colour, fog colour and fog
    /// range every downstream consumer reads. Both the window entry point and
    /// the offscreen composed path call it, so the clear colour, the frame
    /// UBO and the dome can never disagree.
    pub(in crate::renderer) fn resolve_frame_sky(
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
            // `Camera.getLookVector` staged by `set_camera` /
            // `render_offscreen_composed_frame`: `FogRenderer.setupColor`'s
            // dawn/dusk fog tint is the look-axis dot against the sunrise
            // direction, so a zero vector keeps that term inert.
            camera_forward: self.frame_camera_forward,
            // `GameRenderer.getNightVisionScale` is gated on
            // `!hasEffect(DARKNESS)`: the live Darkness lane suppresses the
            // Night Vision fog lift exactly like vanilla.
            night_vision_scale: if self.light_darkness > 0.0 {
                0.0
            } else {
                self.light_night_vision
            },
            water_vision: self.fog_modifiers.0,
            closer_water_fog: self.fog_modifiers.1,
            is_spectator: self.fog_modifiers.2,
            fire_resistance: self.fog_modifiers.3,
            darkness_active: self.fog_modifiers.4,
            boss_world_fog: self.fog_modifiers.5,
        })
    }

    /// Live `FogRenderer` medium modifiers: underwater vision clarity (`0..=1`),
    /// `#minecraft:has_closer_water_fog` swamp biome flag, spectator bypass,
    /// lava Fire Resistance lift, active Darkness effect, and boss world fog.
    pub fn set_fog_modifiers(
        &mut self,
        water_vision: f32,
        closer_water_fog: bool,
        is_spectator: bool,
        fire_resistance: bool,
        darkness_active: bool,
        boss_world_fog: bool,
    ) {
        self.fog_modifiers = (
            if water_vision.is_finite() { water_vision.clamp(0.0, 1.0) } else { 1.0 },
            closer_water_fog,
            is_spectator,
            fire_resistance,
            darkness_active,
            boss_world_fog,
        );
    }

    /// `ClientLevelData.isFlat` — flat worlds lift the void darkening's
    /// `clear_color_scale` from `0.03125` to `1.0`.
    pub fn set_world_is_flat(&mut self, is_flat: bool) {
        self.world_is_flat = is_flat;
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
    pub(in crate::renderer) fn live_vanilla_fog_override(&self) -> crate::atmosphere::VanillaFogOverride {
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

    pub(in crate::renderer) fn celestial_weather_frame(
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
            // `ClientLevel.getThunderLevel(float)` — the same producer
            // `getSkyDarken` and the light map already read, so the cloud deck
            // applies vanilla's thunder blend on top of the rain blend.
            thunder_level: self.world_env_thunder_level,
            snowy: self.world_env_snowy,
            cloud_alpha: if self.draw_textured_cloud_deck {
                1.0
            } else {
                0.0
            },
            cloud_height: crate::world_env_pass::VANILLA_CLOUD_HEIGHT,
            time_secs: self.world_env_time_secs,
            // `ClientLevelData.getHorizonHeight(level)`: superflat worlds pin
            // the horizon to `minBuildHeight` (`-64`), while normal Overworld
            // worlds use sea level (`63`).
            horizon_height: Some(if self.world_is_flat {
                VANILLA_MIN_BUILD_Y as f32
            } else {
                crate::world_env_pass::vanilla_horizon_height(u32::from(
                    self.world_env_dimension_kind,
                ))
            }),
            sky_rgb: self
                .frame_sky
                .map(|sky| sky.sky_rgb)
                .unwrap_or(megu_kernel::VANILLA_PLAINS_SKY_RGB),
        }
    }

    /// Broken-cloud coverage `0..=1` for the hybrid cloud-shadow field —
    /// the nature pack's own [`evaluate_weather_cloud_conditions`] fed
    /// with the live rain ramp. No forecast channel reaches the renderer
    /// on external servers, so `ticks_until_rain_change` stays `None`
    /// and the vanilla early-ramp path drives the gather; the documented
    /// neutral `0.5` biome humidity is the pack's plains/forest midpoint.
    pub(in crate::renderer) fn cloud_shadow_coverage(&self) -> f32 {
        evaluate_weather_cloud_conditions(&WeatherForecastState {
            rain_strength: self.world_env_rain_level,
            ticks_until_rain_change: None,
            currently_raining: self.world_env_rain_level > 0.0,
            biome_humidity: 0.5,
        })
        .broken_cloud_coverage
    }

    /// Deck coverage published to terrain receivers: the live hybrid cloud
    /// field while the opt-in deck is on, else exactly `0.0` — no deck means
    /// no cloud shadow, so the shader's `env.optics.y > 0.0` gate is free.
    pub(in crate::renderer) fn cloud_deck_coverage(&self) -> f32 {
        if self.hybrid_cubic_clouds {
            self.cloud_shadow_coverage()
        } else {
            0.0
        }
    }

    /// Exposure the stellar profile samples: the test override when set,
    /// else the live HDR auto-exposure read — `0.0` EV when the HDR chain
    /// is inactive (Vanilla LDR), matching the CPU mirror's neutral.
    fn stellar_exposure_ev(&self) -> f32 {
        self.stellar_exposure_ev_override.unwrap_or_else(|| {
            self.hdr_pipeline
                .as_ref()
                .map(|hdr| hdr.adapted_ev())
                .unwrap_or(0.0)
        })
    }

    /// Lazily (re)build the stellar pass for `format`; a format change
    /// (surface reconfigure) rebuilds rather than reusing a mismatched
    /// pipeline.
    fn ensure_stellar_sky_gpu(&mut self, format: wgpu::TextureFormat) {
        if self
            .stellar_sky_gpu
            .as_ref()
            .is_none_or(|gpu| gpu.format != format)
        {
            self.stellar_sky_gpu = Some(StellarSkyGpu::new(&self.ctx, format));
        }
    }

    /// Decide + stage this frame's stellar draw. Returns `true` only when
    /// the toggle is on, the resolved sky admits a dome (`Normal`/`End`),
    /// and the dimension profile is enabled — every other combination is
    /// the zero-cost Vanilla path. Uploads the
    /// [`StellarSkyGpuUniform`] the pass binds.
    pub(in crate::renderer) fn prepare_stellar_sky_frame(&mut self, target: &ComposedWorldTarget<'_>) -> bool {
        if !self.stellar_night_sky {
            return false;
        }
        let Some(sky_kind) = self.frame_sky.map(|sky| sky.sky_kind) else {
            return false;
        };
        if !matches!(
            sky_kind,
            crate::atmosphere::VanillaSkyKind::Normal | crate::atmosphere::VanillaSkyKind::End
        ) {
            return false;
        }
        // Any medium/status override replaces the ordinary sky — stars,
        // aurora and coronae must not composite over lava, water, powder
        // snow, blindness or darkness fog.
        if !matches!(
            self.live_vanilla_fog_override(),
            crate::atmosphere::VanillaFogOverride::None
        ) {
            return false;
        }
        let mut profile =
            StellarSkyProfile::for_dimension_kind(u32::from(self.world_env_dimension_kind));
        profile.exposure_ev = self.stellar_exposure_ev();
        if !profile.enabled {
            return false;
        }
        let sun = compute_sun_direction(target.world_time_ticks);
        let sun_elevation = sun[1].clamp(-1.0, 1.0);
        // The same twilight ramp `resolve_vanilla_sky` folds into
        // `night_strength`: smooth `-0.12..=0.12` around the horizon, no
        // threshold.
        let t = ((sun_elevation + 0.12) / 0.24).clamp(0.0, 1.0);
        let night_factor = 1.0 - t * t * (3.0 - 2.0 * t);
        let frame = StellarSkyFrame {
            night_factor,
            // Rain overcast is the live occlusion the shader's
            // `darkness = night * (1 - cloud)` gate reads; snow is weather,
            // not a cloud deck.
            cloud_occlusion: self.world_env_rain_level,
            cold_biome: self.world_env_cold_biome,
            sun_dir: sun,
            sun_elevation,
            moon_dir: [-sun[0], -sun[1], -sun[2]],
            time_sec: target.world_time_ticks as f32 / 20.0,
        }
        .sanitized();
        let aspect = target.size.0.max(1) as f32 / target.size.1.max(1) as f32;
        let tan_half_fov_y = (target.camera.fov_deg.to_radians() * 0.5).tan();
        let uniform = stellar_sky_gpu_uniform(
            &profile,
            &frame,
            target.camera.forward_vector(),
            target.camera.right_vector(),
            target.camera.up_vector(),
            tan_half_fov_y,
            aspect,
        );
        self.last_stellar_uniform = Some(uniform);
        self.ensure_stellar_sky_gpu(target.format);
        let gpu = self.stellar_sky_gpu.as_ref().expect("stellar sky ensured");
        self.ctx
            .queue
            .write_buffer(&gpu.uniform, 0, bytemuck::bytes_of(&uniform));
        true
    }

    /// The live world clock in ticks, recovered from the sun direction the
    /// window pushes through [`Self::set_world_env_frame`] (that vector is
    /// `(cos, sin, 0)` of the day phase, so `atan2` inverts it exactly).
    /// Falls back to clear noon before the first live frame.
    pub(in crate::renderer) fn live_day_time_ticks(&self) -> i64 {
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

    /// The depth comparison the post-opaque sky pipeline runs with —
    /// always [`SKY_DEPTH_COMPARE`]; exposed so tests pin the policy to
    /// the live pipeline descriptor rather than a re-declared literal.
    pub fn sky_depth_compare(&self) -> wgpu::CompareFunction {
        SKY_DEPTH_COMPARE
    }
}
