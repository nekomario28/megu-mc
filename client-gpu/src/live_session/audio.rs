// SPDX-License-Identifier: LGPL-3.0-or-later
//! Sound, music, ambience, tactile feedback and voice relay.

use super::*;

/// Vanilla sound-source id for the Music channel (`gvf` channel 1) — the
/// same wire fact `audio_out`'s voice-steal rank keys on. Category `1`
/// events with a `music.` name take the stereo-bypass lane.
pub(in crate::live_session) const MUSIC_SOUND_CATEGORY: i32 = 1;

/// `LevelEvent.SOUND_PLAY_JUKEBOX_SONG` — `data` is the
/// `minecraft:jukebox_song` registry id the record starts.
pub(in crate::live_session) const LEVEL_EVENT_JUKEBOX_PLAY: i32 = 1010;

/// `LevelEvent.SOUND_STOP_JUKEBOX_SONG` — the record on the `RECORDS` bus
/// stops.
pub(in crate::live_session) const LEVEL_EVENT_JUKEBOX_STOP: i32 = 1011;

/// The `RECORDS` bus ordinal, as the "stop sound by source" seam takes it.
pub(in crate::live_session) const JUKEBOX_RECORD_CATEGORY: u8 = SOUND_CATEGORY_RECORD as u8;

/// `LevelRenderer.playJukeboxSong`'s pushed volume
/// (`SimpleSoundInstance(sound, RECORDS, 4.0F, 1.0F, …)`).
pub(in crate::live_session) const JUKEBOX_RECORD_VOLUME: f32 = 4.0;

/// `LevelRenderer.tickRain`'s re-roll slice: while the level's rain level
/// stays above [`RAIN_SOUND_MIN_LEVEL`] the rain bed re-rolls on this tick
/// slice, so a downpour is one bed rather than one sound per tick.
pub(in crate::live_session) const RAIN_SOUND_INTERVAL_TICKS: u32 = 16;

/// Below this rain level the level is not raining audibly
/// (`getRainLevel(1.0F)` gating the `weather.rain` bed).
pub(in crate::live_session) const RAIN_SOUND_MIN_LEVEL: f32 = 0.05;

/// `SoundEvents.WEATHER_RAIN` — the open-sky rain bed.
pub(in crate::live_session) const RAIN_SOUND: &str = "minecraft:weather.rain";

/// `SoundEvents.WEATHER_RAIN_ABOVE` — the roofed rain bed.
pub(in crate::live_session) const RAIN_ABOVE_SOUND: &str = "minecraft:weather.rain.above";

/// `SimpleSoundInstance.forAmbientSound(WEATHER_RAIN, …)`'s pushed volume.
pub(in crate::live_session) const RAIN_SOUND_VOLUME: f32 = 0.2;

/// The roofed bed's quieter volume.
pub(in crate::live_session) const RAIN_ABOVE_SOUND_VOLUME: f32 = 0.1;

/// Roof probe depth: a `MOTION_BLOCKING` cell within ten blocks overhead is
/// what makes the listener "under" the rain.
pub(in crate::live_session) const RAIN_COVER_SCAN_BLOCKS: i32 = 10;

/// `SoundEvents.AMBIENT_UNDERWATER_LOOP`.
pub(in crate::live_session) const UNDERWATER_LOOP_SOUND: &str = "minecraft:ambient.underwater.loop";

/// `SoundEvents.AMBIENT_UNDERWATER_LOOP_ADDITIONS`.
pub(in crate::live_session) const UNDERWATER_ADDITIONS_SOUND: &str =
    "minecraft:ambient.underwater.loop.additions";

/// `SoundEvents.AMBIENT_UNDERWATER_LOOP_ADDITIONS_RARE`.
pub(in crate::live_session) const UNDERWATER_ADDITIONS_RARE_SOUND: &str =
    "minecraft:ambient.underwater.loop.additions.rare";

/// `SoundEvents.AMBIENT_UNDERWATER_LOOP_ADDITIONS_ULTRA_RARE`.
pub(in crate::live_session) const UNDERWATER_ADDITIONS_ULTRA_RARE_SOUND: &str =
    "minecraft:ambient.underwater.loop.additions.ultra_rare";

/// The additions re-roll slice while the eye stays submerged.
pub(in crate::live_session) const UNDERWATER_ADDITIONS_INTERVAL_TICKS: u32 = 240;

/// The additions family's own rare/ultra-rare weighting: the ultra-rare row
/// is the tail of the same distribution the regular additions row covers.
pub(in crate::live_session) const UNDERWATER_ADDITIONS_ULTRA_RARE_CHANCE: f32 = 0.001;

pub(in crate::live_session) const UNDERWATER_ADDITIONS_RARE_CHANCE: f32 = 0.01;

/// `BiomeAmbientSoundsHandler`'s mood decay in a lit spot (`0.01` per tick).
pub(in crate::live_session) const MOOD_SOUND_DECAY_PER_TICK: f32 = 0.01;

/// Seed for the ambience lanes' deterministic `RandomSource` stand-in.
pub(in crate::live_session) const AMBIENCE_RNG_SEED: u64 = 0x4d45_4755_414d_4231;

/// Emission telemetry for the client-side ambience lanes
/// (`BiomeAmbientSoundsHandler`, `UnderwaterAmbientSoundHandler`,
/// `LevelRenderer.tickRain`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AmbientSoundTelemetry {
    /// Mood sounds emitted, and the last one's event id.
    pub mood_sounds: u64,
    pub last_mood_sound: Option<String>,
    /// `ambient.underwater.loop` starts/stops.
    pub underwater_loop_starts: u64,
    pub underwater_loop_stops: u64,
    /// `ambient.underwater.loop.additions*` emitted, and the last id.
    pub underwater_additions: u64,
    pub last_underwater_addition: Option<String>,
    /// Rain ambience emitted, and the last event id (`weather.rain` /
    /// `weather.rain.above`).
    pub rain_sounds: u64,
    pub last_rain_sound: Option<String>,
}

/// Vanilla `LevelRenderer.renderSnowAndRain`'s per-column world facts, as
/// [`LiveSession::precipitation_column`] reads them from the loaded voxel
/// columns. The light nibbles are kept raw so the renderer resolves the tint
/// against the *current* light map (day/night, weather) at encode time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PrecipitationColumnFacts {
    /// `level.getHeight(Heightmap.Types.MOTION_BLOCKING, x, z)`.
    pub surface_y: i32,
    /// `biome.getPrecipitationAt(pos)`.
    pub kind: crate::world_env_pass::ColumnPrecipitation,
    /// `getLightColor(level, pos)` block nibble at `(x, sample_y, z)`.
    pub block_light: u8,
    /// The same sample's sky nibble.
    pub sky_light: u8,
}

/// Vanilla `Biome.getPrecipitationAt(BlockPos)` (`ddw.a(jd)`): `NONE` unless
/// the biome's `climateSettings.hasPrecipitation()` is set, then `SNOW` when
/// `getHeightAdjustedTemperature(pos) < 0.15` (`temperature_modifier` and
/// `y > 80` altitude cooling evaluated through `megu_core::biome_climate`) and
/// `RAIN` otherwise.
///
/// The registry id is the chunk palette's biome index, matching the
/// alphabetical datapack/registry order `vanilla_world_facts_1211.json`
/// `biome_visuals` emits. A missing biome or artifact answers `NONE`.
pub(in crate::live_session) fn column_precipitation(
    biome_id: u32,
    x: i32,
    y: i32,
    z: i32,
) -> crate::world_env_pass::ColumnPrecipitation {
    use crate::world_env_pass::ColumnPrecipitation;
    let Some(facts) = megu_client::visual_facts::active_world_facts() else {
        return ColumnPrecipitation::None;
    };
    let Some((_, biome)) = facts.biomes().nth(biome_id as usize) else {
        return ColumnPrecipitation::None;
    };
    if !biome.has_precipitation {
        return ColumnPrecipitation::None;
    }
    if megu_core::biome_climate::cold_enough_to_snow(
        biome.temperature,
        biome.temperature_modifier == "frozen",
        x,
        y,
        z,
    ) {
        ColumnPrecipitation::Snow
    } else {
        ColumnPrecipitation::Rain
    }
}

/// `Heightmap.Types.MOTION_BLOCKING`'s cell predicate:
/// `blockState.blocksMotion() || !blockState.getFluidState().isEmpty()`.
///
/// `blocksMotion()` is "the collision shape is non-empty", which is exactly
/// what [`BlockTable::push_collision_aabbs`] enumerates
/// (`megu_client::world::BlockTable`), and `!getFluidState().isEmpty()` is a
/// [`FluidCell`](megu_client::world::FluidCell) with a fluid kind. Using the
/// loaded shape bounds keeps fences, slabs and stairs blocking — an `is_solid`
/// cube test would let rain through them.
pub(in crate::live_session) fn cell_blocks_motion(
    world: &WorldState,
    state: u32,
    scratch: &mut Vec<Aabb>,
) -> bool {
    scratch.clear();
    world.blocks.push_collision_aabbs(state, 0, 0, 0, scratch);
    if !scratch.is_empty() {
        return true;
    }
    world.blocks.fluid_cell(state).kind.is_some()
}

impl LiveSession {
    /// Install a new tactile-effects configuration, propagating it into
    /// the retained sim. `TactilePreset::Off` (the default) keeps every
    /// emit path and the camera micro-physics completely silent.
    pub fn set_tactile_config(&mut self, config: TactileEffectsConfig) {
        self.tactile_sim.set_config(config.clone());
        self.tactile_config = config;
    }

    /// The retained tactile-effect particle sim (read-only view for the
    /// renderer's particle pass).
    pub fn tactile_sim(&self) -> &TactileEffectsSim {
        &self.tactile_sim
    }

    /// The active tactile-effects configuration.
    pub fn tactile_config(&self) -> &TactileEffectsConfig {
        &self.tactile_config
    }

    /// Latest deterministic night-sky layer from `step_tactile_frame`.
    pub fn latest_night_sky_drama(&self) -> &NightSkyDrama {
        &self.latest_night_sky_drama
    }

    /// Latest environment audio occlusion/reverb/muffle hint.
    pub fn latest_audio_hint(&self) -> EnvironmentAudioHint {
        self.latest_audio_hint
    }

    /// Set the listener-underwater flag sent on the next
    /// `AudioCmd::UpdateListener` to the dedicated mix thread. The
    /// window layer derives it from [`Self::latest_audio_hint`]'s
    /// `underwater_lowpass`, so the real-time audio path applies the
    /// same submersion muffle the synchronous mixer already had.
    pub fn set_listener_submerged(&mut self, submerged: bool) {
        if self.listener_submerged != submerged {
            self.listener_submerged = submerged;
            self.update_audio_listener();
        }
    }

    /// Environment values currently affecting spatial DSP.
    pub fn audio_environment_hint(&self) -> EnvironmentAudioHint {
        self.audio.mixer.environment_hint()
    }

    pub fn audio_stats(&self) -> &AudioStats {
        self.audio.stats()
    }

    pub fn audio_sink_label(&self) -> &'static str {
        self.audio.sink_label()
    }

    /// Deterministic audio pump for embedded sessions and integration tests.
    pub fn pump_audio_frames(&mut self, frames: usize) {
        self.audio.pump_frames(frames);
    }

    /// Vanilla `LevelRenderer.renderSnowAndRain`'s per-column world facts for
    /// one column of its 21×21 window (`gex.a(gey, float, double, double,
    /// double)`).
    ///
    /// `(x, z)` are absolute block columns and `light_y` is the Y vanilla
    /// samples the column's light at (`l2 = max(i2, j)` — the surface or the
    /// camera's own layer, whichever is higher; bytecode 295..308). `None`
    /// means the column has no loaded chunk or one of its cells cannot be read,
    /// which is the only case the caller must treat as "no column": an
    /// unloaded column draws no precipitation and is counted, never guessed.
    ///
    /// The three facts, each from its own owner:
    ///
    /// * `surface_y` — `level.getHeight(Heightmap.Types.MOTION_BLOCKING, x, z)`:
    ///   the first Y above the highest cell whose block `blocksMotion()`
    ///   (a non-empty collision shape) **or** whose fluid state is non-empty
    ///   (`Heightmap.Types.MOTION_BLOCKING`'s predicate). `renderSnowAndRain`
    ///   clamps the quad's bottom onto it (245..293), which is what stops rain
    ///   and snow under roofs and overhangs;
    /// * `kind` — `biome.getPrecipitationAt(pos)` (`ddw.a(jd)`): `NONE` when
    ///   `climateSettings.hasPrecipitation()` is false, else `SNOW` when
    ///   `getTemperature(pos) < 0.15` (`ddw.c(jd)` is the `>= 0.15` rain test)
    ///   and `RAIN` otherwise. The biome registry id comes from the section's
    ///   `biomes` quart cell, the flag/temperature from the pinned
    ///   `vanilla_world_facts_1211.json` artifact;
    /// * `block_light`/`sky_light` — `getLightColor(level, pos)`'s nibbles at
    ///   `(x, max(surface_y, light_y), z)`, which the pass turns into the
    ///   light-map tint with [`crate::lightmap::lightmap_rgb`].
    ///
    /// `scratch` is caller-owned so the 441-column window scans without
    /// allocating.
    pub fn precipitation_column(
        &self,
        x: i32,
        z: i32,
        light_y: i32,
        scratch: &mut Vec<Aabb>,
    ) -> Option<PrecipitationColumnFacts> {
        let column = self
            .world
            .columns
            .get(&(x.div_euclid(16), z.div_euclid(16)))?;
        let min_section = self.world.dimension.min_section_y();
        let local_x = x.rem_euclid(16) as usize;
        let local_z = z.rem_euclid(16) as usize;
        // `MOTION_BLOCKING` scan, top-down. `has_non_air` skips the all-air
        // sections above the surface in one compare, so a surface column costs
        // a handful of cell probes rather than the full height.
        let mut surface_y = None;
        for (index, section) in column.sections.iter().enumerate().rev() {
            if !section.has_non_air {
                continue;
            }
            let base_y = (min_section + index as i32) * 16;
            for local_y in (0..16usize).rev() {
                let state = section
                    .palette
                    .get(section_index(local_x, local_y, local_z))
                    .ok()?;
                if cell_blocks_motion(&self.world, state, scratch) {
                    surface_y = Some(base_y + local_y as i32 + 1);
                    break;
                }
            }
            if surface_y.is_some() {
                break;
            }
        }
        // An all-air column's heightmap value is the dimension floor: vanilla
        // `Heightmap.getFirstAvailable` never returns less than the minimum Y.
        let surface_y = surface_y.unwrap_or(self.world.dimension.min_y);
        // `l2 = max(i2, j)`: the light sample is at the column's surface or the
        // camera's own layer, whichever is higher.
        let sample_y = surface_y.max(light_y);
        let sample_index = sample_y.div_euclid(16) - min_section;
        let section = usize::try_from(sample_index)
            .ok()
            .and_then(|index| column.sections.get(index))?;
        let local_y = sample_y.rem_euclid(16) as usize;
        let cell = section_index(local_x, local_y, local_z);
        let biome_id = section.biomes[(local_y / 4) * 16 + (local_z / 4) * 4 + local_x / 4];
        Some(PrecipitationColumnFacts {
            surface_y,
            kind: column_precipitation(biome_id, x, sample_y, z),
            block_light: section.block_light.nibble(cell),
            sky_light: section.sky_light.nibble(cell),
        })
    }

    /// `true` when the pinned `vanilla_world_facts_1211.json` biome data is
    /// loaded, i.e. when [`Self::precipitation_column`] can answer
    /// `hasPrecipitation`/`temperature` instead of falling back to `NONE`.
    /// The renderer counts this once per column-window rebuild so a missing
    /// artifact is visible rather than silent.
    pub fn biome_precipitation_facts_available(&self) -> bool {
        megu_client::visual_facts::active_world_facts().is_some()
    }

    /// Install a new spatial-audio quality tier on the caller-side mixer,
    /// preserving the live acoustic-world binding (`Off` is the bit-exact
    /// vanilla passthrough, `Realistic`/`Ultra` the ray-traced tiers).
    /// With the dedicated real-time mix thread running, the caller-side
    /// mixer is a parked fallback — the thread's DSP keeps the preset it
    /// was spawned with.
    pub fn set_spatial_audio_preset(&mut self, preset: SpatialAudioPreset) {
        let mut mixer =
            megu_client::session::SoundMixer::new(self.audio.mixer.sample_rate(), preset);
        mixer.set_world(Box::new(self.acoustic_world.clone()));
        self.audio.mixer = mixer;
        // Mirror the retune onto `AudioRuntime` and the dedicated mix thread —
        // its DSP keeps the spawn preset otherwise (`AudioCmd::SetPreset`
        // applies to voices admitted after the command drains).
        self.audio.set_spatial_preset(preset);
    }

    /// Hand the audio sink to the dedicated real-time `AudioMixThread`
    /// and return the lock-free command ring. Windowed sessions call this
    /// once at startup; headless/unit-test sessions skip it and keep the
    /// synchronous `pump()` path.
    pub fn enable_dedicated_audio_mix(&mut self) -> std::sync::Arc<AudioCmdRing> {
        self.audio.enable_dedicated_mix_thread()
    }

    /// `true` once [`Self::enable_dedicated_audio_mix`] handed the sink
    /// to the real-time mix thread.
    pub fn dedicated_audio_mix(&self) -> bool {
        self.audio.mix_thread().is_some()
    }

    /// Accept a decoded 0x68 or 0x67 sound event on the interactive client.
    pub fn ingest_sound_event(&mut self, mut event: WireSoundEvent) {
        // Entity-bound sounds keep their `entity_id`: the mixer (or the
        // dedicated mix thread) follows the live pose fed by
        // `set_entity_position`, so the voice tracks the mob. The tracked
        // position only seeds `event.position` as the admission-time
        // emission point — clearing `entity_id` here is what froze
        // entity sounds at the ingest snapshot.
        if let Some(position) = event
            .entity_id
            .and_then(|id| self.entity_positions.get(&id))
        {
            event.position = Some(position.map(|coord| coord as f32));
        }
        self.audio.ingest(&event);
    }

    /// Latest opt-in camera micro-physics offset.
    pub fn latest_camera_micro_offset(&self) -> CameraMicroOffset {
        self.latest_camera_micro_offset
    }

    /// A body broke a fluid surface: mass/speed-scaled water droplets and
    /// concentric [`WaterRippleRing`]s, or lava sizzle sparks and steam.
    /// Silent while the preset is `Off`.
    pub fn on_fluid_entry(&mut self, event: FluidEntryEvent) {
        self.emit_player_sound(
            if event.is_lava {
                "minecraft:entity.generic.extinguish_fire"
            } else {
                "minecraft:entity.player.splash"
            },
            0.8,
            1.0,
        );
        self.tactile_sim.emit_fluid_entry(&event);
    }

    /// A trunk punch/chop or gust: a downward-spiralling canopy burst.
    /// `kind == None` picks the canopy family from the live
    /// `season_ambience` (Spring -> `CherrySakura`, Autumn ->
    /// `AutumnMaple`, Winter -> `SpruceNeedle`, Summer/seasonless ->
    /// `OakGreen`). Silent while the preset is `Off`.
    pub fn on_tree_shake(
        &mut self,
        canopy_pos: [f32; 3],
        kind: Option<LeafCanopyKind>,
        intensity: f32,
    ) {
        let kind = kind.unwrap_or_else(|| self.seasonal_canopy_kind());
        let tick = self.next_tactile_event_tick();
        self.tactile_sim
            .emit_tree_shake_burst(canopy_pos, kind, intensity, tick);
    }

    /// Footstep or landing dust for `surface`; heavy landings also feed
    /// the camera micro-physics dip impulse on the next
    /// `step_tactile_frame`. Silent while the preset is `Off`.
    ///
    /// Audio split follows vanilla ownership: footsteps are client-predicted
    /// (`Entity.playStepSound` on the local player → `SoundType.step` at
    /// `volume * 0.15` / `pitch` through the PLAYERS source), while landing
    /// thumps are server-owned (`entity.player.*_fall` plus the block `fall`
    /// event, both gated on positive fall damage) — a landing therefore
    /// only feeds the dust/tactile path here and never double-plays.
    pub fn on_footstep_or_landing(
        &mut self,
        pos: [f32; 3],
        surface: GroundSurfaceKind,
        landing_speed: f32,
    ) {
        if landing_speed <= 0.0 || landing_speed.is_nan() {
            // The block the feet rest on: `y - 0.01` keeps a full block's
            // top face (feet exactly on `y = N`) resolving to the support
            // at `N - 1` while a slab/carpet top still resolves to itself.
            let (bx, by, bz) = (
                pos[0].floor() as i32,
                (pos[1] - 0.01).floor() as i32,
                pos[2].floor() as i32,
            );
            let step = self
                .world
                .get_block_state(bx, by, bz)
                .and_then(|state| state_block_name(&self.world, self.mod_registry.as_ref(), state))
                .and_then(block_sound_group_fact)
                .filter(|group| group.step_sound != "intentionally_empty")
                .map(|group| {
                    (
                        format!("minecraft:{}", group.step_sound),
                        group.volume * 0.15,
                        group.pitch,
                    )
                });
            if let Some((sound, volume, pitch)) = step {
                self.emit_effect_sound(&sound, 7, volume, pitch, pos);
            }
        }
        if landing_speed.is_finite() && landing_speed > 0.0 {
            self.tactile_landing_impulse = self.tactile_landing_impulse.max(landing_speed);
        }
        let tick = self.next_tactile_event_tick();
        self.tactile_sim
            .emit_footstep_or_landing(pos, surface, landing_speed, tick);
    }

    /// Vanilla `MultiPlayerGameMode.continueDestroyBlock` 4-tick mining hit
    /// sound: resolves the block's data-driven `hit_sound` group.
    pub(in crate::live_session) fn play_block_hit_sound(&mut self, pos: [i32; 3]) {
        let hit = self
            .world
            .get_block_state(pos[0], pos[1], pos[2])
            .and_then(|state| state_block_name(&self.world, self.mod_registry.as_ref(), state))
            .and_then(block_sound_group_fact)
            .filter(|group| group.hit_sound != "intentionally_empty")
            .map(|group| {
                (
                    format!("minecraft:{}", group.hit_sound),
                    (group.volume + 1.0) * 0.125,
                    group.pitch * 0.5,
                )
            });
        if let Some((sound, volume, pitch)) = hit {
            self.emit_effect_sound(
                &sound,
                4, // SoundSource.BLOCKS
                volume,
                pitch,
                [pos[0] as f32 + 0.5, pos[1] as f32 + 0.5, pos[2] as f32 + 0.5],
            );
        }
    }

    /// Vanilla `LivingEntity.triggerItemUseEffects` (`btn.b` offsets 15-123)
    /// periodic eating/drinking sound cadence, volume, and pitch.
    pub(in crate::live_session) fn play_item_use_effect_sound(&mut self, drink: bool) {
        let pos = self.pose.map_or([0.0f32; 3], |p| [p.feet[0] as f32, p.feet[1] as f32 + 1.2, p.feet[2] as f32]);
        let next_f = |rng: &mut u64| -> f32 {
            *rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            ((*rng >> 40) as f32) / ((1u32 << 24) as f32)
        };
        let (sound, volume, pitch) = if drink {
            let r = next_f(&mut self.ambience_rng);
            ("minecraft:entity.generic.drink", 0.5, r * 0.1 + 0.9)
        } else {
            let bit = ((self.ambience_rng >> 63) & 1) as f32;
            let r1 = next_f(&mut self.ambience_rng);
            let r2 = next_f(&mut self.ambience_rng);
            ("minecraft:entity.generic.eat", 0.5 + 0.5 * bit, (r1 - r2) * 0.2 + 1.0)
        };
        self.emit_effect_sound(sound, 7, volume, pitch, pos);
    }

    /// Brief crisp sparks on an ore strike, shield block, crit or arrow
    /// flyby. Silent while the preset is `Off`.
    pub fn on_impact_sparks(&mut self, pos: [f32; 3], normal: [f32; 3], material: ImpactMaterial) {
        let tick = self.next_tactile_event_tick();
        self.tactile_sim
            .emit_impact_sparks(pos, normal, material, tick);
    }

    /// Advance the whole tactile & sky layer by one frame:
    ///
    /// * steps the particle sim and the wetness tracker (soaked while
    ///   `is_submerged || is_raining`, drip anchor at the live pose),
    /// * steps the opt-in camera micro-physics with velocities derived
    ///   from the live pose stream plus the queued landing impulse,
    /// * evaluates the deterministic night sky with the live
    ///   `season_ambience` (winter season or `snow_override` -> polar
    ///   aurora) and the session's atmosphere density,
    /// * refreshes the environment audio hint.
    ///
    /// Completely silent (zero particles, zero sky drama, zero offsets)
    /// while `tactile_config.preset == TactilePreset::Off`.
    #[allow(clippy::too_many_arguments)]
    pub fn step_tactile_frame(
        &mut self,
        dt_sec: f32,
        world_time_ticks: u64,
        is_clear_sky: bool,
        is_submerged: bool,
        sky_light: u8,
        enclosed_wall_ratio: f32,
        is_raining: bool,
    ) {
        // Wetness tracking only feeds drip particles: skip it (and the
        // particle-aging it performs) once the tactile preset is off and
        // no particles remain to drain — camera/audio evaluation below
        // is independent and keeps running.
        if self.tactile_sim.config().preset.is_active() || !self.tactile_sim.is_empty() {
            if let Some(pose) = self.pose {
                self.tactile_sim.wetness_mut().set_position([
                    pose.feet[0] as f32,
                    pose.feet[1] as f32,
                    pose.feet[2] as f32,
                ]);
            }
            self.tactile_sim
                .step_with_wetness(dt_sec, is_submerged || is_raining);
        }

        let (strafe_vel, vertical_vel) = self.tactile_camera_velocities(dt_sec);
        let landing = self.tactile_landing_impulse;
        self.tactile_landing_impulse = 0.0;
        self.latest_camera_micro_offset = self.tactile_sim.camera_mut().step(
            strafe_vel,
            vertical_vel,
            landing,
            0.0,
            dt_sec,
            &self.tactile_config,
        );

        let season = self.season_ambience.sanitized();
        let is_cold_or_winter = !season.is_seasonless
            && !season.is_tropical
            && (matches!(season.season, ActiveSeasonKind::Winter) || season.snow_override);
        self.latest_night_sky_drama = evaluate_night_sky_drama(
            world_time_ticks,
            is_clear_sky && !is_raining,
            is_cold_or_winter,
            self.tactile_atmosphere_density(),
            &self.tactile_config,
        );
        self.latest_audio_hint = compute_environment_audio_hint(
            is_submerged,
            sky_light,
            enclosed_wall_ratio,
            is_raining,
        );
        self.audio
            .mixer
            .set_environment_hint(self.latest_audio_hint);
    }

    /// Seasonal canopy family for `on_tree_shake` when the caller has no
    /// concrete `LeafCanopyKind`: sakura bloom in spring, crimson maple
    /// in autumn, evergreen spruce through the dormant winter and plain
    /// oak otherwise (including the seasonless fallback).
    pub(in crate::live_session) fn seasonal_canopy_kind(&self) -> LeafCanopyKind {
        match self.season_ambience.sanitized().season {
            ActiveSeasonKind::Spring => LeafCanopyKind::CherrySakura,
            ActiveSeasonKind::Summer => LeafCanopyKind::OakGreen,
            ActiveSeasonKind::Autumn => LeafCanopyKind::AutumnMaple,
            ActiveSeasonKind::Winter => LeafCanopyKind::SpruceNeedle,
        }
    }

    /// Normalized `0..=1` air density for the night-sky layer: `0` on
    /// skylight-less dimensions (nether/end) and vacuum-thin air, `1` at
    /// the overworld reference. The blender's `fog_density` is the
    /// session's air-transmission proxy — `AtmosphereParams::for_policy`
    /// scales it by the dimension's acoustic air transmission and
    /// `vacuum_orbit` keeps it at `0`.
    pub(in crate::live_session) fn tactile_atmosphere_density(&self) -> f32 {
        if !self.world.dimension.has_skylight {
            return 0.0;
        }
        let reference = AtmosphereParams::default().fog_density;
        if reference <= 0.0 {
            return 0.0;
        }
        (self.atmosphere_blender.current().fog_density / reference).clamp(0.0, 1.0)
    }

    /// Sideways/vertical camera velocity (blocks/sec) derived from the
    /// live pose stream: sideways is the horizontal delta projected onto
    /// the camera-right axis, vertical is the vertical delta per second over
    /// the tick that produced it. `(0, 0)` on the first frame, a degenerate
    /// `dt`, or a teleport-pop delta (> 4 blocks).
    ///
    /// The pose only moves on a physics tick, so the velocity is measured
    /// over the interval that produced the delta — the tick period in the
    /// normal case — and then *latched*: a frame between ticks reports the
    /// last tick's velocity instead of `delta / frame_dt`, which would be a
    /// 16x spike on tick frames and zero on every other one. Past one tick of
    /// stillness the latch decays exponentially, so a stopped player settles
    /// instead of keeping a stale push.
    pub(in crate::live_session) fn tactile_camera_velocities(&mut self, dt_sec: f32) -> (f32, f32) {
        /// The 20 Hz physics period the pose advances at.
        const TICK_SEC: f32 = 0.05;
        if !dt_sec.is_finite() || dt_sec <= 0.0 {
            return self.tactile_camera_velocity;
        }
        let dt = dt_sec.min(0.25);
        let Some(pose) = self.pose else {
            self.tactile_last_pose = None;
            self.tactile_pose_age = 0.0;
            self.tactile_camera_velocity = (0.0, 0.0);
            return (0.0, 0.0);
        };
        let previous = self.tactile_last_pose.replace(pose);
        let age = self.tactile_pose_age;
        let Some(previous) = previous else {
            // First sample: nothing to differentiate against yet.
            self.tactile_pose_age = 0.0;
            self.tactile_camera_velocity = (0.0, 0.0);
            return (0.0, 0.0);
        };
        let dx = (pose.feet[0] - previous.feet[0]) as f32;
        let dy = (pose.feet[1] - previous.feet[1]) as f32;
        let dz = (pose.feet[2] - previous.feet[2]) as f32;
        let moved = dx != 0.0 || dy != 0.0 || dz != 0.0;
        if !moved {
            self.tactile_pose_age = (age + dt).min(1.0);
            // Hold the tick's velocity for one interval, then let it decay so
            // a stationary player's camera settles.
            let idle = (self.tactile_pose_age - TICK_SEC).max(0.0);
            let decay = (-idle / TICK_SEC).exp();
            self.tactile_camera_velocity = (
                self.tactile_camera_velocity.0 * decay,
                self.tactile_camera_velocity.1 * decay,
            );
            return self.tactile_camera_velocity;
        }
        if !dx.is_finite()
            || !dy.is_finite()
            || !dz.is_finite()
            || dx * dx + dy * dy + dz * dz > 16.0
        {
            // A teleport pop is not a velocity: drop the latch rather than
            // turning a 30-block jump into a camera impulse.
            self.tactile_pose_age = 0.0;
            self.tactile_camera_velocity = (0.0, 0.0);
            return (0.0, 0.0);
        }
        // The interval that produced the delta: the tick it landed on, or the
        // several ticks one slow frame swallowed.
        let interval = (age + dt).max(TICK_SEC);
        // MC yaw 0 faces +Z; the camera-right axis is (-cos(yaw), -sin(yaw)).
        let yaw = pose.yaw.to_radians();
        let strafe_vel = -(dx * yaw.cos() + dz * yaw.sin()) / interval;
        let vertical_vel = dy / interval;
        self.tactile_pose_age = 0.0;
        self.tactile_camera_velocity = (strafe_vel, vertical_vel);
        self.tactile_camera_velocity
    }

    /// Deterministic event-seed counter for the `on_*` emit paths: same
    /// session event order -> same spread/phase hashing, no RNG, no clock.
    pub(in crate::live_session) fn next_tactile_event_tick(&mut self) -> u64 {
        self.tactile_event_tick = self.tactile_event_tick.wrapping_add(1);
        self.tactile_event_tick
    }

    /// Apply the audio settings sliders (vanilla `SoundSource` categories):
    /// `AudioSettings::category_gains` is the one owner of the ten-bus mapping,
    /// so every slider — master, music, record, weather, blocks, hostile,
    /// neutral, players, ambient, voice — reaches its own mixer gain with no
    /// fan-out here. `max_volume_cap`/`max_concurrent_same_sound` retune the
    /// admission limiter. Applies immediately to both the synchronous mixer
    /// and, via `SetVolumes`, the dedicated mix thread.
    pub fn set_audio_volumes(&mut self, audio: &megu_ui::state::AudioSettings) {
        let pct = |value: u8| f32::from(value.min(100)) / 100.0;
        // Vanilla `SoundSource` is a ten-entry table (`avq`) and every entry is
        // an independent slider; `AudioSettings::category_gains` is the single
        // owner of that mapping, so this seam never re-derives it (the retired
        // five-slider fan-out pinned music/friendly onto several buses and left
        // `record`/`weather`/`players`/`ambient`/`voice` at `1.0`).
        let (master, categories) = audio.category_gains();
        self.audio
            .set_volume_profile(master, categories, pct(audio.max_volume_cap));
        self.audio
            .mixer
            .limiter
            .set_max_concurrent_same_sound(audio.max_concurrent_same_sound);
    }

    /// Vanilla `options.directionalAudio` (HRTF) — the settings screen's
    /// `soundDevice` neighbour. Forwarded to the audio runtime, which applies
    /// it to the synchronous mixer and the dedicated mix thread alike; with
    /// the vanilla-default spatial preset `Off` a positional voice keeps its
    /// linear distance law and stereo pan and gains only the interaural lag,
    /// exactly like vanilla applying the option to its OpenAL sources.
    ///
    /// `&mut self`: [`AudioRuntime::set_directional_audio`] mutates the mixer
    /// and pushes an `AudioCmd::SetDirectionalAudio` at the mix thread, so the
    /// session cannot forward it from a shared borrow — the settings screen
    /// already holds the session exclusively when it applies options.
    pub fn set_directional_audio(&mut self, enabled: bool) {
        self.audio.set_directional_audio(enabled);
    }

    pub(in crate::live_session) fn update_audio_listener(&mut self) {
        self.sync_local_player_render();
        if let Some(pose) = self.pose {
            // Dedicated mix thread: stream the pose over the lock-free
            // ring — `update_listener` below still runs for the
            // caller-side mirrors (`listener_eye_pos` is the fallback
            // emission point `submit_play` resolves for events carrying
            // no position), so both paths stay fed.
            self.audio.submit_cmd_nonblocking(AudioCmd::UpdateListener {
                pos: [
                    pose.feet[0] as f32,
                    (pose.feet[1] + 1.62) as f32,
                    pose.feet[2] as f32,
                ],
                vel: [0.0; 3],
                yaw_deg: pose.yaw,
                pitch_deg: pose.pitch,
                submerged: self.listener_submerged,
            });
            self.audio
                .update_listener(pose.feet, Some(pose.yaw), Some(pose.pitch));
            if let Some(entity_id) = self.player_entity_id {
                self.entity_positions.insert(entity_id, pose.feet);
                self.audio.update_entity_position(entity_id, pose.feet);
            }
        }
    }

    /// One 20 Hz `MusicManager` step (`gva.a()`): pick this tick's
    /// situational track through [`situational_music`], probe the audio
    /// engine's music-channel liveness, and forward the emitted
    /// [`MusicCommand`]s — `Play` becomes a category-1 non-positional
    /// `WireSoundEvent` (the stereo-bypass lane), `Stop` a category-scoped
    /// `ingest_stop`.
    pub(in crate::live_session) fn tick_music_manager(&mut self) {
        let playing_underwater = self.music_manager.is_playing_music(&MUSIC_UNDER_WATER);
        let ctx = self.music_context();
        let channel_active = self.music_channel_active();
        let commands = self
            .music_manager
            .tick(&situational_music(&ctx, playing_underwater), channel_active);
        self.apply_music_commands(commands);
    }

    /// One 20 Hz step of the client-side ambience lanes that own no packet:
    /// `BiomeAmbientSoundsHandler`'s dark-enclosure mood,
    /// `UnderwaterAmbientSoundHandler`'s submerged loop and additions, and
    /// `LevelRenderer.tickRain`'s rain bed.
    pub(in crate::live_session) fn tick_ambient_sounds(&mut self) {
        self.tick_biome_mood_sound();
        self.tick_underwater_ambience();
        self.tick_rain_ambient();
    }

    /// Port of `BiomeAmbientSoundsHandler.tick`'s darkness gate.
    ///
    /// Vanilla samples the sky light of a random block inside the biome's
    /// `mood_sound.block_search_extent` box around the player's eye. A dark
    /// sample (`skyLight == 0`, i.e. no sky reaches the cell — an enclosure or
    /// a cave) ramps `moodLevel` by `(15 - blockLight) / tickDelay`; a lit one
    /// decays it by `0.01` per tick. A full meter plays the biome's own
    /// `mood_sound.sound` on the `AMBIENT` source at the sampled position and
    /// resets to zero — the sound is `minecraft:ambient.cave` for the
    /// overworld family and the Nether's own id everywhere else, always read
    /// from the biome document, never a name in this file.
    pub(in crate::live_session) fn tick_biome_mood_sound(&mut self) {
        let Some(pose) = self.pose else {
            self.cave_mood = (self.cave_mood - MOOD_SOUND_DECAY_PER_TICK).max(0.0);
            return;
        };
        let Some(mood) = self.player_mood_spec() else {
            self.cave_mood = 0.0;
            return;
        };
        let eye = [
            pose.feet[0],
            pose.feet[1] + f64::from(self.eye_height),
            pose.feet[2],
        ];
        let extent = mood.block_search_extent.max(0);
        let offset = [
            self.next_ambience_offset(extent),
            self.next_ambience_offset(extent),
            self.next_ambience_offset(extent),
        ];
        let sample = [eye[0] + offset[0], eye[1] + offset[1], eye[2] + offset[2]];
        let (block_light, sky_light) =
            self.sample_block_and_sky_light(sample[0] as f32, sample[1] as f32, sample[2] as f32);
        if sky_light == 0 {
            let tick_delay = mood.tick_delay.max(1) as f32;
            self.cave_mood += f32::from(15u8.saturating_sub(block_light)) / tick_delay;
            if self.cave_mood < 1.0 {
                return;
            }
            self.cave_mood = 0.0;
            let position = [sample[0] as f32, sample[1] as f32, sample[2] as f32];
            self.emit_effect_sound(&mood.sound, SOUND_CATEGORY_AMBIENT, 1.0, 1.0, position);
            let telemetry = &mut self.ambient_telemetry;
            telemetry.mood_sounds = telemetry.mood_sounds.saturating_add(1);
            telemetry.last_mood_sound = Some(mood.sound.clone());
            return;
        }
        self.cave_mood = (self.cave_mood - MOOD_SOUND_DECAY_PER_TICK).max(0.0);
    }

    /// Port of `UnderwaterAmbientSoundHandler`: the submerged loop and its
    /// additions family.
    ///
    /// Vanilla starts `minecraft:ambient.underwater.loop` on the `AMBIENT`
    /// source the moment the eye enters water, re-rolls the
    /// `ambient.underwater.loop.additions{,.rare,.ultra_rare}` family while it
    /// stays submerged, and stops the loop when the eye surfaces. The loop is
    /// stopped by *name* on the same source, so a surfacing player never keeps
    /// a stale underwater bed sounding.
    pub(in crate::live_session) fn tick_underwater_ambience(&mut self) {
        let eye = self.pose.map(|pose| {
            [
                pose.feet[0],
                pose.feet[1] + f64::from(self.eye_height),
                pose.feet[2],
            ]
        });
        let submerged = eye.is_some_and(|eye| {
            self.world
                .fluid_cell_at(eye[0] as i32, eye[1] as i32, eye[2] as i32)
                .kind
                == Some(megu_kernel::FluidKind::Water)
        });
        let Some(eye) = eye.filter(|_| submerged) else {
            if !self.underwater_ambience_active {
                return;
            }
            self.underwater_ambience_active = false;
            self.underwater_ticks = 0;
            self.underwater_additions_cooldown = 0;
            self.audio.ingest_stop(&WireStopSound {
                category: Some(SOUND_CATEGORY_AMBIENT),
                name: Some(UNDERWATER_LOOP_SOUND.to_owned()),
            });
            let telemetry = &mut self.ambient_telemetry;
            telemetry.underwater_loop_stops = telemetry.underwater_loop_stops.saturating_add(1);
            return;
        };
        let position = [eye[0] as f32, eye[1] as f32, eye[2] as f32];
        if !self.underwater_ambience_active {
            self.underwater_ambience_active = true;
            self.underwater_ticks = 0;
            self.underwater_additions_cooldown = 0;
            self.emit_effect_sound(
                UNDERWATER_LOOP_SOUND,
                SOUND_CATEGORY_AMBIENT,
                1.0,
                1.0,
                position,
            );
            let telemetry = &mut self.ambient_telemetry;
            telemetry.underwater_loop_starts = telemetry.underwater_loop_starts.saturating_add(1);
        }
        self.underwater_ticks = self.underwater_ticks.saturating_add(1);
        if self.underwater_additions_cooldown > 0 {
            self.underwater_additions_cooldown -= 1;
            return;
        }
        self.underwater_additions_cooldown = UNDERWATER_ADDITIONS_INTERVAL_TICKS;
        let roll = self.next_ambience_unit();
        let addition = if roll < UNDERWATER_ADDITIONS_ULTRA_RARE_CHANCE {
            UNDERWATER_ADDITIONS_ULTRA_RARE_SOUND
        } else if roll < UNDERWATER_ADDITIONS_RARE_CHANCE {
            UNDERWATER_ADDITIONS_RARE_SOUND
        } else {
            UNDERWATER_ADDITIONS_SOUND
        };
        self.emit_effect_sound(addition, SOUND_CATEGORY_AMBIENT, 1.0, 1.0, position);
        let telemetry = &mut self.ambient_telemetry;
        telemetry.underwater_additions = telemetry.underwater_additions.saturating_add(1);
        telemetry.last_underwater_addition = Some(addition.to_owned());
    }

    /// Port of `LevelRenderer.tickRain`'s rain bed.
    ///
    /// While the level's rain level is audibly up (`> 0.05`) and the player
    /// stands in a biome whose document enables precipitation, the level
    /// renderer re-rolls the rain ambience on a tick slice: the open-sky id
    /// (`minecraft:weather.rain`, volume `0.2`) while the sky is visible above
    /// the player, and the roofed id (`minecraft:weather.rain.above`, volume
    /// `0.1`) when a `MOTION_BLOCKING` cell sits within ten blocks overhead.
    pub(in crate::live_session) fn tick_rain_ambient(&mut self) {
        self.rain_sound_cooldown = self.rain_sound_cooldown.saturating_sub(1);
        if self.world.rain_level <= RAIN_SOUND_MIN_LEVEL {
            return;
        }
        let Some(pose) = self.pose else {
            return;
        };
        let Some(biome_id) = self.biome_id_at(pose.feet[0], pose.feet[1], pose.feet[2]) else {
            return;
        };
        if !self.biome_has_precipitation(biome_id) {
            return;
        }
        if self.rain_sound_cooldown > 0 {
            return;
        }
        self.rain_sound_cooldown = RAIN_SOUND_INTERVAL_TICKS;
        let (sound, volume) = if self.rain_cover_above(pose.feet) {
            (RAIN_ABOVE_SOUND, RAIN_ABOVE_SOUND_VOLUME)
        } else {
            (RAIN_SOUND, RAIN_SOUND_VOLUME)
        };
        let position = [
            pose.feet[0] as f32,
            pose.feet[1] as f32 + self.eye_height,
            pose.feet[2] as f32,
        ];
        self.emit_effect_sound(sound, SOUND_CATEGORY_WEATHER, volume, 1.0, position);
        let telemetry = &mut self.ambient_telemetry;
        telemetry.rain_sounds = telemetry.rain_sounds.saturating_add(1);
        telemetry.last_rain_sound = Some(sound.to_owned());
    }

    /// `LevelRenderer.tickRain`'s roof probe: whether a `MOTION_BLOCKING` cell
    /// (a collision shape or a non-empty fluid) sits within
    /// [`RAIN_COVER_SCAN_BLOCKS`] above `feet`. An unloaded cell above the
    /// player ends the probe as open sky — a missing column is not a roof.
    pub(in crate::live_session) fn rain_cover_above(&self, feet: [f64; 3]) -> bool {
        let x = feet[0] as i32;
        let z = feet[2] as i32;
        let base = feet[1] as i32;
        let mut scratch = Vec::new();
        // One column, ten cells: reuse the column lookup the tall-scan path
        // caches instead of resolving the chunk ten times.
        let mut cached = None;
        for step in 1..=RAIN_COVER_SCAN_BLOCKS {
            let y = base.saturating_add(step);
            let Some(state) = self
                .world
                .get_block_state_column_cached(x, y, z, &mut cached)
            else {
                return false;
            };
            if cell_blocks_motion(&self.world, state, &mut scratch) {
                return true;
            }
        }
        false
    }

    /// The biome mood spec of the player's own biome
    /// (`Biome.getMoodSound()`), `None` when the position is outside every
    /// loaded column or the catalog carries no document for that biome.
    pub(in crate::live_session) fn player_mood_spec(&self) -> Option<&'static BiomeMoodSpec> {
        let pose = self.pose?;
        let biome_id = self.biome_id_at(pose.feet[0], pose.feet[1], pose.feet[2])?;
        let name = Self::biome_name(biome_id)?;
        self.biome_audio()?.spec(name)?.mood_sound.as_ref()
    }

    /// Biome registry id at one world position, read from the loaded chunk's
    /// own 4×4×4 `biomes` cells — the palette the chunk wire format and
    /// `vanilla_world_facts_1211.json`'s `biome_visuals` order share.
    pub(in crate::live_session) fn biome_id_at(&self, x: f64, y: f64, z: f64) -> Option<u32> {
        if !x.is_finite() || !y.is_finite() || !z.is_finite() {
            return None;
        }
        let (bx, by, bz) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
        let column = self
            .world
            .columns
            .get(&(bx.div_euclid(16), bz.div_euclid(16)))?;
        let min_section = self.world.dimension.min_section_y();
        let index = usize::try_from(by.div_euclid(16).checked_sub(min_section)?).ok()?;
        let section = column.sections.get(index)?;
        let cell = (by.rem_euclid(16) as usize / 4) * 16
            + (bz.rem_euclid(16) as usize / 4) * 4
            + (bx.rem_euclid(16) as usize / 4);
        Some(section.biomes[cell])
    }

    /// Registry name of the biome at world position `(x, y, z)`, or `None`
    /// while the chunk or world facts are not loaded.
    pub fn biome_name_at(&self, x: f64, y: f64, z: f64) -> Option<&'static str> {
        Self::biome_name(self.biome_id_at(x, y, z)?)
    }

    /// Number of currently playing audio voices on the session's mix thread.
    pub fn active_audio_voices(&self) -> usize {
        self.audio
            .mix_thread()
            .map_or(0, |mix| mix.active_voice_count())
    }

    /// Registry name of one biome palette id, from the pinned
    /// `vanilla_world_facts_1211.json` `biome_visuals` order.
    pub(in crate::live_session) fn biome_name(biome_id: u32) -> Option<&'static str> {
        let facts = megu_client::visual_facts::active_world_facts()?;
        facts.biomes().nth(biome_id as usize).map(|(name, _)| name)
    }

    /// `Biome.hasPrecipitation()` at one palette id: the biome audio catalog's
    /// own document field first, the world-facts artifact second (both are
    /// generated from the same `worldgen/biome` documents), `false` when
    /// neither is loaded — the observable no-fact path, never a guessed
    /// precipitation.
    pub(in crate::live_session) fn biome_has_precipitation(&self, biome_id: u32) -> bool {
        if let Some(name) = Self::biome_name(biome_id) {
            if let Some(spec) = self.biome_audio().and_then(|catalog| catalog.spec(name)) {
                return spec.has_precipitation;
            }
        }
        megu_client::visual_facts::active_world_facts()
            .and_then(|facts| facts.biomes().nth(biome_id as usize))
            .is_some_and(|(_, biome)| biome.has_precipitation)
    }

    /// The session's biome audio catalog: an injected fixture wins, else the
    /// process-wide one loaded from the datapack tree or client JAR.
    pub fn biome_audio(&self) -> Option<&'static BiomeAudioCatalog> {
        self.biome_audio_catalog_override
            .or_else(|| biome_audio_catalog(&self.session_paths))
    }

    /// Install a fixture catalog; `None` restores the process-wide load.
    pub fn set_biome_audio_catalog(&mut self, catalog: Option<&'static BiomeAudioCatalog>) {
        self.biome_audio_catalog_override = catalog;
    }

    /// One SplitMix64 draw, the ambience lanes' deterministic
    /// `RandomSource` stand-in.
    pub(in crate::live_session) fn next_ambience_u64(&mut self) -> u64 {
        self.ambience_rng = self.ambience_rng.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.ambience_rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// One draw in `[0, 1)`.
    pub(in crate::live_session) fn next_ambience_unit(&mut self) -> f32 {
        let value = self.next_ambience_u64();
        ((value >> 40) as f32) / (1u32 << 24) as f32
    }

    /// One draw in `[-extent, extent]` — the box vanilla samples its darkness
    /// probe in (`random.nextDouble() * 2.0 * extent - extent`).
    pub(in crate::live_session) fn next_ambience_offset(&mut self, extent: i32) -> f64 {
        let span = f64::from(extent.max(0));
        f64::from(self.next_ambience_unit()) * 2.0 * span - span
    }

    /// Forward one tick's `MusicCommand`s to the audio runtime.
    ///
    /// The vanilla music channel is singular (`gvf` owns one channel), so every
    /// command — `Play` or `Stop` — first silences the music bus; `Play` then
    /// starts the track as a category-1 non-positional event (the stereo-bypass
    /// lane). A replaced track therefore never overlaps its predecessor.
    pub(in crate::live_session) fn apply_music_commands(&mut self, commands: Vec<MusicCommand>) {
        for command in commands {
            self.audio.ingest_stop(&WireStopSound {
                category: Some(MUSIC_SOUND_CATEGORY),
                name: None,
            });
            let MusicCommand::Play(sound) = command else {
                continue;
            };
            self.audio.ingest(&WireSoundEvent {
                name: Some(sound),
                registry_id: None,
                category: MUSIC_SOUND_CATEGORY,
                position: None,
                entity_id: None,
                volume: 1.0,
                pitch: 1.0,
                seed: 0,
                fixed_range: None,
            });
        }
    }

    /// `Minecraft.getSituationalMusic()`'s inputs, read off the live session.
    ///
    /// Every field is a fact this session already holds: the dimension, the
    /// End's dragon fight (the live dragon entity — vanilla asks
    /// `EndDragonFight`, whose only client-visible projection is that
    /// entity), the eye's fluid state, the creative/spectator ability bits, the
    /// credits screen hint, and the player's own biome (music + the
    /// `#minecraft:plays_underwater_music` tag) resolved through
    /// [`BiomeAudioCatalog`].
    pub(in crate::live_session) fn music_context(&self) -> MusicContext<'static> {
        let dimension = match self.dimension_kind() {
            1 => Some(MusicDimension::Nether),
            2 => Some(MusicDimension::End {
                dragon_alive: self.ender_dragon_alive(),
            }),
            _ => Some(MusicDimension::Overworld),
        };
        let is_nether = matches!(dimension, Some(MusicDimension::Nether));
        let (biome_music, biome_plays_underwater_music) = self.biome_music_context();
        MusicContext {
            // `Screen::B` — the credits/win screen asks for `MUSIC_CREDITS`.
            screen_music: self.music_credits.then_some(MUSIC_CREDITS),
            dimension,
            eye_in_water: self.physics_state.eye_in_water,
            biome_plays_underwater_music,
            creative_flight_abilities: self.player_abilities.instabuild()
                && self.player_abilities.may_fly()
                && !is_nether,
            biome_music,
        }
    }

    /// `Biome.getBackgroundMusic()` and `BiomeTags.PLAYS_UNDERWATER_MUSIC` for
    /// the player's own biome.
    ///
    /// The biome is the one at the player's feet, resolved from the loaded
    /// chunk's biome palette through the registry order
    /// `vanilla_world_facts_1211.json` pins; the two answers then come from the
    /// biome's own `worldgen/biome` document. An unloaded position, an absent
    /// catalog or a biome the documents do not cover answers `(None, false)` —
    /// the documented no-fact path `getSituationalMusic` falls back from to
    /// `music.game`, never a guessed track.
    pub(in crate::live_session) fn biome_music_context(
        &self,
    ) -> (Option<MusicTrack<'static>>, bool) {
        let Some(pose) = self.pose else {
            return (None, false);
        };
        let Some(biome_id) = self.biome_id_at(pose.feet[0], pose.feet[1], pose.feet[2]) else {
            return (None, false);
        };
        let Some(name) = Self::biome_name(biome_id) else {
            return (None, false);
        };
        let Some(catalog) = self.biome_audio() else {
            return (None, false);
        };
        let Some(spec) = catalog.spec(name) else {
            return (None, false);
        };
        let music = spec.music.as_ref().map(|music| {
            MusicTrack::new(
                music.sound.as_str(),
                music.min_delay,
                music.max_delay,
                music.replace_current_music,
            )
        });
        (music, catalog.plays_underwater_music(name))
    }

    /// `true` while an Ender Dragon is a live client entity — the client-side
    /// projection of the `EndDragonFight` check that picks `music.dragon`
    /// over `music.end`.
    pub(in crate::live_session) fn ender_dragon_alive(&self) -> bool {
        self.world.entities.values().any(|entity| {
            protocol_767_entity_name(entity.entity_type) == Some("minecraft:ender_dragon")
        })
    }

    /// Tell the `MusicManager` the credits screen owns the music now.
    ///
    /// Vanilla `Screen.getBackgroundMusic` returns `MUSIC_CREDITS` for
    /// `WinScreen`/`CreditsScreen`; `LiveSession` owns the manager, so the
    /// window forwards that screen fact here instead of keeping a second
    /// scheduler.
    pub fn set_music_screen_hint(&mut self, in_credits: bool) {
        self.music_credits = in_credits;
    }

    /// One 20 Hz menu-music step for a screen that has no level yet (the title
    /// and loading screens — vanilla's `player == null` branch, which picks
    /// `MusicManager`'s `MUSIC_MENU` track).
    ///
    /// Kept separate from [`Self::tick_music_manager`] because those screens
    /// run before — or without — a play session; the window drives whichever
    /// one matches the screen it is showing.
    pub fn tick_menu_music(&mut self, dt_secs: f32) {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return;
        }
        self.menu_music_accumulator += dt_secs.min(0.25);
        let ticks = (self.menu_music_accumulator / 0.05).floor() as i32;
        if ticks <= 0 {
            return;
        }
        self.menu_music_accumulator -= ticks as f32 * 0.05;
        let ctx = MusicContext {
            screen_music: self.music_credits.then_some(MUSIC_CREDITS),
            dimension: None,
            eye_in_water: false,
            biome_plays_underwater_music: false,
            creative_flight_abilities: false,
            biome_music: None,
        };
        for _ in 0..ticks {
            // Vanilla re-reads `gvf.c(avn.a)` every tick, so a track that
            // started on this tick is live for the next one.
            let channel_active = self.music_channel_active();
            let commands = self
                .music_manager
                .tick(&situational_music(&ctx, false), channel_active);
            self.apply_music_commands(commands);
        }
    }

    /// Whether the audio engine still sounds the playing music track —
    /// `gvf.c(channel)` liveness.
    ///
    /// The probe must ask the runtime, not the caller-side mixer: the
    /// dedicated mix thread owns the sink and every voice, so the parked
    /// synchronous `SoundMixer` holds no labels at all and label probing read
    /// every track as finished on its first tick (`audit G3` P2).
    /// [`AudioRuntime::is_music_active`] answers from the mix core's exact
    /// music-voice count on both paths.
    pub(in crate::live_session) fn music_channel_active(&self) -> bool {
        self.music_manager.playing_sound().is_some() && self.audio.is_music_active()
    }

    pub fn thunder_flash(&self) -> f32 {
        self.thunder_flash
    }

    /// Vanilla `AbstractButton.playDownSound` →
    /// `SimpleSoundInstance.forUI(SoundEvents.UI_BUTTON_CLICK, 1.0F)`.
    ///
    /// `forUI` builds a **MASTER** (`SoundSource.MASTER`) non-positional
    /// instance, so a screen click is governed by the Master slider alone.
    /// Sending it on the Players source made muting Players silence every
    /// button in the game (`audit G3` P3).
    pub fn play_ui_click(&mut self) {
        self.emit_ui_sound("minecraft:ui.button.click", 0.25, 1.0);
    }

    /// Play the sound `WorldState` queued for one `level_event`, resolved from
    /// `assets/level_event_sounds_1211.json`.
    ///
    /// The row names the sound, the source category and the two floats: a
    /// pushed literal, or a term evaluated here with the client's own random
    /// source. A `block_sound_group:` row names the destroyed block state
    /// (`data`) instead, and its terms read that state's `SoundType` scalars —
    /// the vanilla `2001` case's `(volume + 1) / 2` and `pitch * 0.8`.
    ///
    /// Three row shapes need more than the row: a `global` case
    /// (`globalLevelEvent` — wither spawn, dragon death, End portal) plays at
    /// the listener with no distance falloff, a jukebox case starts or stops a
    /// record on the `RECORDS` bus, and both are decided by the packet's own
    /// fields rather than by a sound name.
    pub(in crate::live_session) fn play_level_event_sound_at(
        &mut self,
        event: i32,
        pos: Option<[i32; 3]>,
        data: i32,
    ) {
        let queued_cue = loop {
            let Some(queued) = self.world.level_event_sound_cues.pop_front() else {
                break None;
            };
            if queued.event == event {
                break Some(queued);
            }
        };
        let Some(cue) = queued_cue else {
            self.play_fallback_fx_level_event_sound(event, pos, data, None);
            return;
        };
        // `LevelEvent.SOUND_PLAY_JUKEBOX_SONG` / `SOUND_STOP_JUKEBOX_SONG`: the
        // `data` field is the `minecraft:jukebox_song` registry id (id `0` is
        // the `11` disc, so only an out-of-range id plays nothing), and the
        // record bus is singular — a new disc silences the old one first.
        if event == LEVEL_EVENT_JUKEBOX_PLAY || event == LEVEL_EVENT_JUKEBOX_STOP {
            self.stop_jukebox_record();
            if event == LEVEL_EVENT_JUKEBOX_STOP {
                return;
            }
            let Some(sound_event) = jukebox_song_registry()
                .and_then(|registry| registry.sound_event(cue.data))
                .map(str::to_owned)
            else {
                return;
            };
            // `LevelRenderer.playJukeboxSong`: `SimpleSoundInstance(sound,
            // RECORDS, 4.0F, 1.0F, …)` at the jukebox. The range is the
            // `music_disc.*` definition's own `attenuation_distance` (64), so
            // only the vanilla scalars are emitted here.
            let volume = cue.volume.unwrap_or(JUKEBOX_RECORD_VOLUME);
            let pitch = cue.pitch.unwrap_or(1.0);
            self.emit_effect_sound(
                &sound_event,
                SOUND_CATEGORY_RECORD,
                volume,
                pitch,
                cue.center,
            );
            return;
        }
        let group = cue
            .block_sound_group
            .as_deref()
            .and_then(|_| {
                state_block_name(
                    &self.world,
                    self.mod_registry.as_ref(),
                    cue.data.max(0) as u32,
                )
            })
            .and_then(block_sound_group_fact);
        let name = match (cue.name.as_deref(), cue.block_sound_group.as_deref(), group) {
            (Some(name), _, _) => Some(name.to_owned()),
            (None, Some(member), Some(group)) => {
                block_group_sound(group, member).map(|sound| format!("minecraft:{sound}"))
            }
            _ => None,
        };
        let Some(name) = name else {
            self.play_fallback_fx_level_event_sound(
                event,
                pos,
                cue.data,
                Some((cue.center, cue.source_id.map(i32::from), cue.global)),
            );
            return;
        };
        // A row that names a sound also names the source it plays on; the
        // ordinal is the wire category id.
        let Some(category) = cue.source_id.map(i32::from) else {
            return;
        };
        let scalars = group.map(|group| (group.volume, group.pitch));
        let mut seed = self.next_particle_seed(cue.center.map(f64::from));
        let mut draw = || {
            seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
            vanilla_particle_unit(seed)
        };
        let volume = level_event_scalar(cue.volume, cue.volume_term.as_ref(), &mut draw, scalars);
        let pitch = level_event_scalar(cue.pitch, cue.pitch_term.as_ref(), &mut draw, scalars);
        let (Some(volume), Some(pitch)) = (volume, pitch) else {
            return;
        };
        if cue.global {
            // `globalLevelEvent`: `SimpleSoundInstance.forUI` semantics — the
            // sound plays at the listener with no attenuation, so a dragon
            // death or wither spawn is heard everywhere in the level.
            self.emit_global_effect_sound(&name, category, volume, pitch);
        } else {
            self.emit_effect_sound(&name, category, volume, pitch, cue.center);
        }
    }

    fn play_fallback_fx_level_event_sound(
        &mut self,
        event: i32,
        pos: Option<[i32; 3]>,
        data: i32,
        cue_ctx: Option<([f32; 3], Option<i32>, bool)>,
    ) {
        let Some(fx) = megu_client::vanilla_fx_facts::vanilla_fx_facts()
            .and_then(|facts| facts.level_event(event))
        else {
            return;
        };
        let use_alt = fx.alt_sound.is_some()
            && ((event == 1500 && data == 0)
                || (event == 3008
                    && state_block_name(&self.world, self.mod_registry.as_ref(), data.max(0) as u32)
                        .is_some_and(|name| name.contains("gravel"))));
        let Some(raw_sound) = (if use_alt {
            fx.alt_sound.as_deref()
        } else {
            fx.sound.as_deref()
        }) else {
            return;
        };
        let name = if raw_sound.contains(':') {
            raw_sound.to_owned()
        } else {
            format!("minecraft:{raw_sound}")
        };
        let (center, category, global) = match (cue_ctx, pos) {
            (Some((center, cat, global)), _) => (
                center,
                cat.unwrap_or(megu_client::audio_out::SOUND_CATEGORY_BLOCK),
                global,
            ),
            (None, Some(pos)) => (
                [
                    pos[0] as f32 + 0.5,
                    pos[1] as f32 + 0.5,
                    pos[2] as f32 + 0.5,
                ],
                megu_client::audio_out::SOUND_CATEGORY_BLOCK,
                false,
            ),
            (None, None) => return,
        };
        if global {
            self.emit_global_effect_sound(&name, category, fx.volume, fx.pitch);
        } else {
            self.emit_effect_sound(&name, category, fx.volume, fx.pitch, center);
        }
    }

    /// Stop the record sounding on the vanilla `RECORDS` bus.
    pub(in crate::live_session) fn stop_jukebox_record(&mut self) {
        self.audio.stop_category(JUKEBOX_RECORD_CATEGORY);
    }

    /// Play one named spatial sound through the live audio runtime —
    /// the synthesized counterpart of a `sound_effect` packet for
    /// events that carry an effect id instead of a sound holder.
    pub(in crate::live_session) fn emit_effect_sound(
        &mut self,
        name: &str,
        category: i32,
        volume: f32,
        pitch: f32,
        position: [f32; 3],
    ) {
        self.audio.ingest(&WireSoundEvent {
            name: Some(name.to_string()),
            registry_id: None,
            category,
            position: Some(position),
            entity_id: None,
            volume,
            pitch,
            seed: 0,
            fixed_range: None,
        });
    }

    /// [`Self::emit_effect_sound`] for a `globalLevelEvent` case: vanilla
    /// builds its `SimpleSoundInstance` with `sound.isRelative() == true`, so
    /// the sound plays at the listener and never attenuates with distance —
    /// `position: None` is exactly the runtime's non-positional lane.
    pub(in crate::live_session) fn emit_global_effect_sound(
        &mut self,
        name: &str,
        category: i32,
        volume: f32,
        pitch: f32,
    ) {
        self.audio.ingest(&WireSoundEvent {
            name: Some(name.to_string()),
            registry_id: None,
            category,
            position: None,
            entity_id: None,
            volume,
            pitch,
            seed: 0,
            fixed_range: None,
        });
    }

    /// [`Self::emit_effect_sound`] for a `sound_event` registry id —
    /// resolution flows through the synced registry table like the
    /// packet-decoded `registry_id` path.
    pub(in crate::live_session) fn emit_registry_sound(
        &mut self,
        id: u32,
        category: i32,
        volume: f32,
        pitch: f32,
        position: [f32; 3],
    ) {
        self.audio.ingest(&WireSoundEvent {
            name: None,
            registry_id: Some(id),
            category,
            position: Some(position),
            entity_id: None,
            volume,
            pitch,
            seed: 0,
            fixed_range: None,
        });
    }

    /// Play one named sound on the MASTER source at the listener —
    /// vanilla `SimpleSoundInstance.forUI`, the lane every screen click
    /// rides. UI feedback is not the player's body audio: it stays audible
    /// when the Players slider is muted and only the Master slider scales it.
    pub(in crate::live_session) fn emit_ui_sound(&mut self, name: &str, volume: f32, pitch: f32) {
        self.audio.ingest(&WireSoundEvent {
            name: Some(name.to_string()),
            registry_id: None,
            category: SOUND_CATEGORY_MASTER,
            position: None,
            entity_id: None,
            volume,
            pitch,
            seed: 0,
            fixed_range: None,
        });
    }

    /// Play one named sound on the PLAYERS source anchored to the local
    /// player (`None` position = non-positional when the pose is not
    /// known yet).
    pub(in crate::live_session) fn emit_player_sound(
        &mut self,
        name: &str,
        volume: f32,
        pitch: f32,
    ) {
        let position = self.pose.map(|pose| pose.feet.map(|coord| coord as f32));
        self.audio.ingest(&WireSoundEvent {
            name: Some(name.to_string()),
            registry_id: None,
            category: 7,
            position,
            entity_id: None,
            volume,
            pitch,
            seed: 0,
            fixed_range: None,
        });
    }

    /// The latest decoded `megu:voice_v1` (`VCFG`) proximity-voice notice — the
    /// server's `VCR1` UDP port, this session's 16-byte auth secret and the two
    /// earshot radii.
    ///
    /// `None` until a server that offers a voice relay sends the notice, and on
    /// every vanilla server, which is what keeps the opt-in voice lane from ever
    /// opening a socket on the default path. The window reads it every frame and
    /// builds a `Vcr1VoiceClient` only when the player turned proximity voice on.
    pub fn voice_config(&self) -> Option<VoiceConfigNotice> {
        self.voice_config
    }

    /// Push one decoded `VCR1` voice frame into the audio runtime, which owns the
    /// distance fade, stereo pan and whisper drop (see
    /// [`AudioRuntime::push_voice_pcm`]). `false` when the bounded audio command
    /// ring is full, so a saturated frame drops instead of blocking the frame
    /// loop.
    #[allow(clippy::too_many_arguments)]
    pub fn push_voice_pcm(
        &mut self,
        sender_hash: u64,
        samples: Arc<[f32]>,
        pos: Option<[f32; 3]>,
        distance_sq: f32,
        max_distance: f32,
        whispering: bool,
        gain: f32,
    ) -> bool {
        self.audio.push_voice_pcm(
            sender_hash,
            samples,
            pos,
            distance_sq,
            max_distance,
            whispering,
            gain,
        )
    }

    /// Advertise this client's `megu:voice_v1` receive capability with a
    /// `minecraft:register` payload naming just that channel.
    ///
    /// Sent when the player turns proximity voice on, never at join: a
    /// pure-vanilla client must not signal a voice lane it will not use. The
    /// registration is what puts this peer in the server's `megu:*` capability
    /// set — the channel-negotiation model `megu:lod_v1` already gates on — so a
    /// server that starts gating the `VCFG` notice on registration finds this
    /// client ready. (Today's join burst sends the notice whether or not the
    /// peer registered.) `false` while the session has not reached `Playing` (a
    /// plugin channel is a play-phase packet, so the caller retries next frame)
    /// and when the bounded worker queue is full.
    pub fn advertise_voice_channel(&self) -> bool {
        if !matches!(self.status, SessionStatus::Playing) {
            return false;
        }
        let mut payload = Vec::with_capacity(VOICE_CONFIG_CHANNEL.len() + 1);
        payload.extend_from_slice(VOICE_CONFIG_CHANNEL.as_bytes());
        payload.push(0);
        self.send_cmd(WorkerCommand::SendCustomPayload {
            channel: CHANNEL_MINECRAFT_REGISTER.to_owned(),
            payload,
        })
    }
}
