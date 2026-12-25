// SPDX-License-Identifier: LGPL-3.0-or-later
//! Per-frame render data: entity entries, shadows, lights, clouds and effects.

use super::*;

/// Reserved `subworlds` id for the layered voxel-cloud sheet (kept clear of
/// contraption ids, which allocate from 1 upward).
pub const CLOUD_SUBWORLD_ID: u64 = u64::MAX;

/// Altocumulus deck of the hybrid cloud set — same reserved-id scheme as
/// [`CLOUD_SUBWORLD_ID`], one slot below.
pub const CLOUD_SUBWORLD_ID_ALTO: u64 = u64::MAX - 1;

/// Cirrus deck of the hybrid cloud set.
pub const CLOUD_SUBWORLD_ID_CIRRUS: u64 = u64::MAX - 2;

/// All three cloud deck ids in deck order: cumulus, altocumulus, cirrus.
/// `Vanilla`/`Fast` cloud modes keep only index 0 resident.
pub const CLOUD_DECK_IDS: [u64; 3] = [
    CLOUD_SUBWORLD_ID,
    CLOUD_SUBWORLD_ID_ALTO,
    CLOUD_SUBWORLD_ID_CIRRUS,
];

/// `true` for every reserved cloud deck id — shadow-caster filters and
/// dimension cleanup key on this so all three decks are managed as one
/// family.
pub fn is_cloud_subworld_id(id: u64) -> bool {
    CLOUD_DECK_IDS.contains(&id)
}

/// How `refresh_voxel_clouds` manages the cloud decks — derived by
/// `window.rs` from `CloudMode` x `VisualStylePreset`, never a user
/// setting of its own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CloudDeckMode {
    /// `Clouds: Off` — no cloud subworlds at all.
    Off,
    /// One deck sampled from the vanilla cloud texture, or a greedy-meshed
    /// cubic deck when the texture is unavailable.
    #[default]
    Vanilla,
    /// Three greedy-meshed decks (cumulus/altocumulus/cirrus) with
    /// independent parallax wind, gentle sine bob/sway and
    /// `MAT_FLAG_CLOUD` cubic x realistic hybrid optics.
    Hybrid,
}

/// Per-deck hybrid-cloud tuning returned by [`cloud_deck_spec`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CloudDeckSpec {
    /// Reserved `subworlds` id for this deck.
    pub id: u64,
    /// Draw alpha: cumulus 0.82 > altocumulus 0.58 > cirrus 0.35.
    pub alpha: f32,
    /// Parallax wind-speed multiplier vs the base cloud scroll.
    pub wind_multiplier: f32,
    /// Extra height on top of the baked mesh base (blocks).
    pub y_offset: f32,
    /// Vertical bob amplitude (blocks).
    pub bob_amplitude: f32,
    /// Bob angular frequency (rad per world-second; 14-22s periods).
    pub bob_freq: f32,
    /// Cross-wind sway amplitude (blocks).
    pub sway_amplitude: f32,
    /// Sway angular frequency.
    pub sway_freq: f32,
    /// Phase offset so the decks never bob in lockstep.
    pub phase: f32,
}

/// Tuning for one hybrid cloud deck by index into [`CLOUD_DECK_IDS`].
/// Deck 0 is the backwards-compatible cumulus sheet every mode shares;
/// decks 1-2 only exist under [`CloudDeckMode::Hybrid`].
pub fn cloud_deck_spec(deck: usize) -> CloudDeckSpec {
    const TAU: f32 = std::f32::consts::TAU;
    match deck {
        1 => CloudDeckSpec {
            id: CLOUD_SUBWORLD_ID_ALTO,
            alpha: 0.58,
            wind_multiplier: 1.28,
            y_offset: 14.0,
            bob_amplitude: 0.42,
            bob_freq: TAU / 16.0,
            sway_amplitude: 0.35,
            sway_freq: TAU / 23.0,
            phase: 2.1,
        },
        2 => CloudDeckSpec {
            id: CLOUD_SUBWORLD_ID_CIRRUS,
            alpha: 0.35,
            wind_multiplier: 1.62,
            y_offset: 26.0,
            bob_amplitude: 0.55,
            bob_freq: TAU / 14.0,
            sway_amplitude: 0.35,
            sway_freq: TAU / 19.0,
            phase: 4.2,
        },
        _ => CloudDeckSpec {
            id: CLOUD_SUBWORLD_ID,
            alpha: 0.82,
            wind_multiplier: 1.0,
            y_offset: 0.0,
            bob_amplitude: 0.28,
            bob_freq: TAU / 18.0,
            sway_amplitude: 0.35,
            sway_freq: TAU / 26.0,
            phase: 0.0,
        },
    }
}

/// Per-deck cloud mesh cache slot: the integer-cell key the deck's mesh
/// was last generated for plus the quantized (1/32) cloud-lighting key
/// (weather or day-phase shifts that change the baked tint force a
/// regenerate even inside one cell).
#[derive(Clone, Copy, Default)]
pub(in crate::live_session) struct CloudDeckCache {
    pub(in crate::live_session) mesh_key: Option<(i64, i64, i64, u32, u32)>,
    pub(in crate::live_session) lighting_key: Option<[u32; 10]>,
}

/// SW6D v1 pose-flag bit marking the sub-world the local player rides and
/// helms — the binding [`LiveSession::send_subworld_helm`] commands target.
pub(in crate::live_session) const SUBWORLD_POSE_PLAYER_ABOARD: u8 = 0x01;

/// Quantize one [`CloudLighting`] state to 1/32 steps for the cloud-mesh
/// cache key: the tint is baked into vertex albedo, so a real change must
/// regenerate the mesh while sub-step drift keeps the cached frame.
pub(in crate::live_session) fn cloud_lighting_key(lighting: &CloudLighting) -> [u32; 10] {
    let q = |v: f32| {
        if v.is_finite() {
            (v * 32.0).round() as i64 as u32
        } else {
            0
        }
    };
    [
        q(lighting.top_rgb[0]),
        q(lighting.top_rgb[1]),
        q(lighting.top_rgb[2]),
        q(lighting.side_rgb[0]),
        q(lighting.side_rgb[1]),
        q(lighting.side_rgb[2]),
        q(lighting.bottom_rgb[0]),
        q(lighting.bottom_rgb[1]),
        q(lighting.bottom_rgb[2]),
        q(lighting.rim_warmth),
    ]
}

impl LiveSession {
    /// Active local `hurt_animation` pose (`None` once the 10-tick animation
    /// has played out) — the input to `GameRenderer.bobHurt`.
    pub fn local_hurt_animation(&self) -> Option<LocalHurtAnimation> {
        self.local_hurt
    }

    /// Regenerate the layered voxel-cloud sheet from the live camera/world
    /// time and mirror it into `subworlds` for the translucent lit pass.
    /// Cells come from [`generate_layered_voxel_clouds_with_atmosphere`]:
    /// skylight-bearing dimensions with a non-vacuum atmosphere (the
    /// `DimensionAdaptationPolicy::enable_voxel_clouds` intent, resolved
    /// here through `dimension.has_skylight` + the blender's air-density
    /// proxy) emit cells, while Nether/End/vacuum-orbit produce an empty
    /// set — the pack's `enabled`/`layered_voxel_clouds` toggles gate on
    /// top of that (an empty set removes the sheet instead of leaving a
    /// stale frame).
    /// The mesh is cached per deck on the integer cell grid `(cloud_cx,
    /// cloud_cz, scroll_cell, cloud_layers, cloud_height)`:
    /// `generate` bakes `cx*cell - scroll` into `min.x`, so feeding the
    /// cell-aligned canonical tick produces a mesh whose only drift
    /// inside one cell is the sub-cell X remainder — applied to the
    /// existing `SubWorld` model matrix via `set_transform` instead of a
    /// geometry rebuild. `cloud_mesh_reuses` counts the matrix-only
    /// slides. `CloudDeckMode::Hybrid` keeps three decks alive (each
    /// with its own parallax scroll, gentle bob and `MAT_FLAG_CLOUD`
    /// hybrid optics). The cubic deck is the fallback when Vanilla cloud
    /// pixels are unavailable. Cloudless dimensions and `Off` use no deck.
    pub fn refresh_voxel_clouds(&mut self) {
        // The gate `generate_layered_voxel_clouds_with_atmosphere`
        // applies (`allow_clouds` + `density >= MIN_SKY_ATMOSPHERE`) plus
        // the deck-mode switch: a closed gate or `Off` removes every
        // deck — Nether/End/vacuum and orbit-ascent density dips can
        // never matrix-slide a stale sheet.
        if self.cloud_deck_mode == CloudDeckMode::Off
            || !self.clouds_open()
            || self.uses_textured_cloud_deck()
        {
            self.remove_cloud_decks();
            return;
        }
        let (cam_x, cam_z) = self
            .pose
            .map(|pose| (pose.feet[0] as f32, pose.feet[2] as f32))
            .unwrap_or((0.0, 0.0));
        let time = self.world.time_of_day.max(0) as u64;
        let cell = f64::from(CLOUD_CELL_BLOCKS);
        let scroll_rate = f64::from(CLOUD_SCROLL_BLOCKS_PER_TICK);
        let scroll = time as f64 * scroll_rate;
        let cam_x = if cam_x.is_finite() { cam_x } else { 0.0 };
        let cam_z = if cam_z.is_finite() { cam_z } else { 0.0 };
        let cloud_cz = (f64::from(cam_z) / cell).floor() as i64;
        // Cloned so per-deck `self` mutation inside the loop can borrow
        // mutably while generation re-reads the config.
        let nature = self.vanilla_plus_cfg.nature.clone();
        let cloud_layers = u32::from(nature.effective_cloud_layers());
        let cloud_height = nature.effective_cloud_height().to_bits();
        let density = self.tactile_atmosphere_density();
        let has_skylight = self.world.dimension.has_skylight;
        // Vanilla celestial angle: 0 = sunrise, 6000 = noon, 18000 = midnight.
        let sun_elevation = ((time % 24_000) as f32 * (std::f32::consts::TAU / 24_000.0)).sin();
        let lighting = compute_cloud_lighting(
            sun_elevation,
            self.world.rain_level,
            self.world.thunder_level,
        );
        let lighting_key = cloud_lighting_key(&lighting);
        let hybrid = self.cloud_deck_mode == CloudDeckMode::Hybrid;
        // World-time seconds drive the gentle bob/sway phases.
        let time_sec = time as f32 / 20.0;
        for deck in 0..CLOUD_DECK_IDS.len() {
            let spec = cloud_deck_spec(deck);
            if !hybrid && deck > 0 {
                self.deactivate_cloud_deck(deck);
                continue;
            }
            // Per-deck parallax: each hybrid deck scrolls at its own
            // wind multiplier, so its canonical cell alignment (and mesh
            // cache key) drifts independently — zero mesh rebuilds on
            // sub-cell ticks.
            let deck_scroll = scroll * f64::from(spec.wind_multiplier);
            let scroll_cell = (deck_scroll / cell).floor() as i64;
            // Canonical tick whose baked scroll lands on the cell grid:
            // `generate` computes `min.x = cx*cell - ticks*rate`, so this
            // tick makes the cached mesh carry only whole-cell offsets.
            let canon_ticks = ((scroll_cell as f64 * cell) / scroll_rate)
                .round()
                .clamp(0.0, u64::MAX as f64) as u64;
            let canon_scroll = canon_ticks as f64 * scroll_rate;
            let cloud_cx = ((f64::from(cam_x) + canon_scroll) / cell).floor() as i64;
            let key = (cloud_cx, cloud_cz, scroll_cell, cloud_layers, cloud_height);
            // Sub-cell drift this frame: the model matrix slides the
            // cached mesh by the fraction of a cell scrolled since the
            // last boundary. Hybrid decks add a bounded sine bob + sway.
            let slide_x = -((deck_scroll - canon_scroll) as f32);
            let (lift_y, sway_z) = if hybrid {
                (
                    spec.y_offset
                        + spec.bob_amplitude * (time_sec * spec.bob_freq + spec.phase).sin(),
                    spec.sway_amplitude * (time_sec * spec.sway_freq + spec.phase * 1.7).sin(),
                )
            } else {
                (0.0, 0.0)
            };
            let transform = SubWorldTransform {
                position: [slide_x, lift_y, sway_z],
                ..SubWorldTransform::IDENTITY
            };
            let cache = &self.cloud_deck_cache[deck];
            if cache.mesh_key == Some(key)
                && cache.lighting_key == Some(lighting_key)
                && self.subworlds.get(spec.id).is_some()
            {
                self.subworlds.set_transform(spec.id, transform);
                self.cloud_mesh_reuses += 1;
                continue;
            }
            let cells = if has_skylight && density.is_finite() && density >= 0.15 {
                generate_layered_voxel_clouds(&nature, cam_x, cam_z, canon_ticks)
            } else {
                Vec::new()
            };
            if cells.is_empty() {
                self.subworlds.remove(spec.id);
                self.cloud_deck_cache[deck] = CloudDeckCache::default();
                continue;
            }
            let (vertices, indices) = if hybrid {
                let style = CloudGeometryStyle {
                    layers: nature.effective_cloud_layers(),
                    viewer_xz: [cam_x, cam_z],
                    ..CloudGeometryStyle::default()
                };
                let batches = voxel_clouds_to_geometry_styled(&cells, &lighting, &style);
                let total_verts: usize = batches.iter().map(|b| b.vertices.len()).sum();
                let total_indices: usize = batches.iter().map(|b| b.indices.len()).sum();
                let mut merged_verts = Vec::with_capacity(total_verts);
                let mut merged_indices = Vec::with_capacity(total_indices);
                let cloud_flag = u32::from(MAT_FLAG_CLOUD) << 24;
                for batch in batches {
                    let base = merged_verts.len() as u32;
                    merged_verts.extend(batch.vertices.into_iter().map(|mut v| {
                        v.packed_albedo |= cloud_flag;
                        v
                    }));
                    merged_indices.extend(batch.indices.into_iter().map(|idx| idx + base));
                }
                (merged_verts, merged_indices)
            } else {
                voxel_clouds_to_geometry_flagged(&cells, &lighting, 0)
            };
            if vertices.is_empty() {
                self.subworlds.remove(spec.id);
                self.cloud_deck_cache[deck] = CloudDeckCache::default();
                continue;
            }
            let mut entry = SubWorldRenderEntry::new(spec.id, transform, vertices, indices);
            entry.alpha = if hybrid {
                spec.alpha
            } else {
                CLOUD_RENDER_ALPHA
            };
            self.subworlds.upsert(entry);
            self.cloud_deck_cache[deck] = CloudDeckCache {
                mesh_key: Some(key),
                lighting_key: Some(lighting_key),
            };
        }
    }

    pub(in crate::live_session) fn clouds_open(&self) -> bool {
        self.world.dimension.has_skylight && self.tactile_atmosphere_density() >= 0.15
    }

    pub(crate) fn uses_textured_cloud_deck(&self) -> bool {
        self.cloud_deck_mode == CloudDeckMode::Vanilla
            && self.has_vanilla_cloud_texture
            && self.clouds_open()
    }

    /// Drop one cloud deck's subworld and invalidate its mesh cache.
    pub(in crate::live_session) fn deactivate_cloud_deck(&mut self, deck: usize) {
        self.subworlds.remove(CLOUD_DECK_IDS[deck]);
        self.cloud_deck_cache[deck] = CloudDeckCache::default();
    }

    /// Remove every cloud deck subworld and clear the per-deck mesh
    /// caches — `CloudDeckMode::Off`, skylight-less dimensions and
    /// dimension resets all route through here.
    pub(in crate::live_session) fn remove_cloud_decks(&mut self) {
        for deck in 0..CLOUD_DECK_IDS.len() {
            self.deactivate_cloud_deck(deck);
        }
    }

    /// `Camera.getFluidInCamera()` at the *render camera* (audit CAM-9).
    ///
    /// Vanilla tests water against the camera's own block column height first,
    /// then walks the five near-plane points (forward plus the four frustum
    /// corners at the 0.05 near depth) for lava and powder snow. A third-person
    /// camera that dips into water therefore fogs like vanilla even while the
    /// player's own eye stays dry. `aspect` is the framebuffer aspect; the
    /// offsets come from [`Camera::near_plane_offsets`].
    pub fn camera_fluid_kind(
        &self,
        camera: &Camera,
        aspect: f32,
    ) -> crate::atmosphere::CameraFluid {
        use crate::atmosphere::CameraFluid;
        use megu_kernel::FluidKind;

        let floor = |value: f32| {
            if value.is_finite() {
                value.floor() as i32
            } else {
                0
            }
        };
        // `FluidState.getHeight(BlockGetter, BlockPos)` delegates to
        // `Fluid.getHeight(state, level, pos)` (`epc.a(epe,dcc,jd)`, offsets
        // 0-15): `1.0F` when a same-kind fluid sits directly above the cell,
        // the fluid's own `getAmount() / 9` otherwise. That is the height
        // vanilla compares every sample against, so a camera above a source
        // block's own `8/9` surface is still submerged while the column
        // continues above it.
        let cell_height = |x: i32, y: i32, z: i32, kind: FluidKind, amount: u8| {
            if self.world.fluid_cell_at(x, y + 1, z).kind == Some(kind) {
                1.0
            } else {
                f32::from(amount) / 9.0
            }
        };
        let water_height = |x: i32, y: i32, z: i32| {
            let cell = self.world.fluid_cell_at(x, y, z);
            if cell.kind == Some(FluidKind::Water) {
                Some(cell_height(x, y, z, FluidKind::Water, cell.amount))
            } else {
                None
            }
        };

        let position = camera.position;
        let own = [floor(position[0]), floor(position[1]), floor(position[2])];
        if let Some(height) = water_height(own[0], own[1], own[2]) {
            // Vanilla keeps this test on the camera's own block only.
            if position[1] < own[1] as f32 + height {
                return CameraFluid::Water;
            }
        }

        for offset in camera.near_plane_offsets(aspect) {
            let sample = [
                position[0] + offset[0],
                position[1] + offset[1],
                position[2] + offset[2],
            ];
            let pos = [floor(sample[0]), floor(sample[1]), floor(sample[2])];
            let cell = self.world.fluid_cell_at(pos[0], pos[1], pos[2]);
            if cell.kind == Some(FluidKind::Lava) {
                let height = cell_height(pos[0], pos[1], pos[2], FluidKind::Lava, cell.amount);
                if sample[1] <= pos[1] as f32 + height {
                    return CameraFluid::Lava;
                }
            } else if self.block_is_named(pos, "minecraft:powder_snow") {
                return CameraFluid::PowderSnow;
            }
        }
        CameraFluid::None
    }
}
