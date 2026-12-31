// SPDX-License-Identifier: LGPL-3.0-or-later

//! Generic block-entity renderer draw-call elimination: the per-frame
//! batcher that turns "every block entity submits its own draw" into "one
//! instanced draw per unique (model, atlas) pair".
//!
//! The input is deliberately shape-agnostic — a chute, belt, cogwheel,
//! pipe, chest, sign, banner, item frame, or monitor all arrive as the
//! same [`BerEntityInput`]: a world AABB, a [`BerMotionState`], two
//! interior flags, an optional dynamic shell descriptor, and a slice of
//! interior items. No block-entity type name appears anywhere in the
//! pipeline, so every vanilla and modded block entity gets the same four
//! cull layers for free:
//!
//! * **Layer 1 — static-idle promotion.** An entity that is not
//!   [`BerEntityInput::is_dynamically_active`] (static motion, no live
//!   interior contents) emits zero dynamic draws: its shell is already
//!   part of the static chunk mesh.
//! * **Layer 2 — interior occlusion + frustum/wall culling.** A fully
//!   opaque-surrounded or out-of-frustum entity drops entirely; an
//!   entity whose interior is sealed (`interior_visible == false`)
//!   keeps its shell but emits zero interior-item draws.
//! * **Layer 3 — distance-tiered LOD.** [`BerLodPolicy`] draws animated
//!   interior items only inside `near_interior_dist * lod_scale` and
//!   drops the whole dynamic entity past `max_dynamic_dist * lod_scale`,
//!   where the static chunk mesh already covers it. `lod_scale` eases
//!   between [`LOD_SCALE_MIN`] and [`LOD_SCALE_MAX`] so a low-spec iGPU
//!   or a frame-P95 governor can shed distance smoothly;
//!   [`BerLodPolicy::low_spec`] ships tighter base distances for
//!   integrated GPUs.
//! * **Layer 4 — GPU hardware instancing.** Survivors pack into 40-byte
//!   [`BerInstanceData`] records grouped by `(model_id, atlas_id)` into
//!   one [`BerInstanceBatch`] per unique pair — `instanced_draw_calls`
//!   equals the number of distinct models, not the instance count.
//!
//! [`BlockEntityInstanceBatcher::build_batches_into`] writes through
//! reusable staging/output buffers; after warmup it performs zero heap
//! growth, which [`BlockEntityInstanceBatcher::growth_events`] proves.
#![forbid(unsafe_code)]

use crate::ber_vanilla_parity::{
    book_page_fold, breaking_item_quad_size, breaking_item_sub_cell,
    breaking_item_velocity, chest_lid_angle_rad, particle_blocked_y_speed_up,
    shulker_lid_y_blocks, shulker_lid_yaw_rad, sign_text_grid_y_px, sign_text_origin,
    sign_text_scale, BannerPatternSet,
};
use crate::vanilla_plus_3d::beacon_beam_glow_tint;

/// Interior-item draw distance (blocks) for the default LOD policy.
pub const DEFAULT_NEAR_INTERIOR_DIST: f32 = 24.0;
/// Whole-entity dynamic draw distance (blocks) for the default policy.
pub const DEFAULT_MAX_DYNAMIC_DIST: f32 = 64.0;
/// Interior-item draw distance (blocks) for [`BerLodPolicy::low_spec`].
pub const LOW_SPEC_NEAR_INTERIOR_DIST: f32 = 12.0;
/// Whole-entity dynamic draw distance (blocks) for
/// [`BerLodPolicy::low_spec`].
pub const LOW_SPEC_MAX_DYNAMIC_DIST: f32 = 32.0;
/// Tightest adaptive LOD scale (25% of base distances).
pub const LOD_SCALE_MIN: f32 = 0.25;
/// Full-detail adaptive LOD scale.
pub const LOD_SCALE_MAX: f32 = 1.0;
/// Bytes per [`BerInstanceData`] GPU record.
pub const BER_INSTANCE_GPU_BYTES: u32 = std::mem::size_of::<BerInstanceData>() as u32;

/// Stable id of one shared block-entity mesh template in the merged
/// geometry buffer.
pub type BerModelKey = u32;
/// Stable id of the texture atlas a model samples.
pub type BerAtlasKey = u32;

/// Whether the block entity's own geometry animates this frame.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BerMotionState {
    /// Nothing moves: the shell is drawn once inside the static chunk
    /// mesh and costs no dynamic draw.
    #[default]
    Static = 0,
    /// Some part animates (lid, belt, rotor, wobble, drum), so a dynamic
    /// shell instance is emitted while the entity survives culling.
    Moving = 1,
}

/// Dense GPU instance record: 40 bytes, `align(4)`, laid out for a
/// `std430` SSBO / interleaved instancing stream.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BerInstanceData {
    /// xyz = instance origin in render-world blocks, w = uniform scale.
    pub pos_scale: [f32; 4],
    /// xyz = rotation triplet in radians, w = animation/atlas frame
    /// index.
    pub rot_uv_frame: [f32; 4],
    /// Packed light: block-light nibble | sky-light nibble << 4.
    pub packed_light: u32,
    /// RGBA tint, one byte per channel.
    pub tint_rgba: u32,
}

/// The dynamic shell draw for one [`BerMotionState::Moving`] entity:
/// which `(model, atlas)` to instance and the per-instance transform
/// payload.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BerShellModel {
    /// Shared mesh template this shell instances.
    pub model_id: BerModelKey,
    /// Atlas the model samples.
    pub atlas_id: BerAtlasKey,
    /// Uniform shell scale.
    pub scale: f32,
    /// Rotation triplet + animation frame, packed like
    /// [`BerInstanceData::rot_uv_frame`].
    pub rot_uv_frame: [f32; 4],
    /// Packed light at the entity.
    pub packed_light: u32,
    /// RGBA tint.
    pub tint_rgba: u32,
}
/// One animated item inside a block entity's interior (the thing a
/// windowed chute shows sliding through). Items are emitted relative to
/// the entity origin and instance under their own `(model, atlas)` key.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BerInteriorItem {
    /// Position offset from the entity's `pos` corner, in blocks.
    pub offset: [f32; 3],
    /// Uniform item scale.
    pub scale: f32,
    /// Rotation triplet + animation frame.
    pub rot_uv_frame: [f32; 4],
    /// Shared mesh template this item instances.
    pub model_id: BerModelKey,
    /// Atlas the model samples.
    pub atlas_id: BerAtlasKey,
    /// Packed light at the item.
    pub packed_light: u32,
    /// RGBA tint.
    pub tint_rgba: u32,
}
/// One block entity submitted for culling and instancing this frame.
/// `pos`/`extents` describe the world AABB used for the frustum,
/// occlusion, and distance tests.
#[derive(Clone, Debug)]
pub struct BerEntityInput<'a> {
    /// Unique, stable id — the deterministic tiebreak inside one
    /// `(model, atlas)` run.
    pub entity_id: u64,
    /// World-space min corner of the entity's AABB.
    pub pos: [f32; 3],
    /// AABB extents from `pos` (a full block is `[1.0; 3]`). Must be
    /// finite and non-negative.
    pub extents: [f32; 3],
    /// Whether the entity's own geometry animates.
    pub motion_state: BerMotionState,
    /// Whether interior contents animate (items in transit, fluid
    /// level, progress gauge). Only meaningful alongside a non-empty
    /// `interior_items` slice.
    pub has_dynamic_interior: bool,
    /// Whether the interior is open/windowed so its contents can be
    /// seen. `false` = sealed/opaque interior: all interior-item draws
    /// are skipped.
    pub interior_visible: bool,
    /// All six neighbor blocks fully occlude toward this cell — nothing
    /// of the entity can be seen, so the whole entity drops.
    pub surrounded_opaque: bool,
    /// Dynamic shell descriptor, emitted when `motion_state` is
    /// [`BerMotionState::Moving`].
    pub shell: BerShellModel,
    /// Interior items candidate for drawing when `interior_visible` and
    /// inside the near-interior distance tier.
    pub interior_items: &'a [BerInteriorItem],
}
impl BerEntityInput<'_> {
    /// Layer 1 test: `true` when this entity can emit any dynamic draw
    /// — either its shell animates or it carries live interior
    /// contents. A `false` entity renders entirely through the static
    /// chunk mesh at zero dynamic cost.
    pub fn is_dynamically_active(&self) -> bool {
        self.motion_state != BerMotionState::Static
            || (self.has_dynamic_interior && !self.interior_items.is_empty())
    }
    /// Whether `pos` is finite and `extents` is finite and non-negative.
    /// Inputs failing this fail closed: they are dropped before any
    /// draw is emitted.
    fn is_valid(&self) -> bool {
        self.pos.iter().all(|v| v.is_finite())
            && self.extents.iter().all(|v| v.is_finite() && *v >= 0.0)
    }
    /// AABB center used for the distance-tier tests.
    fn center(&self) -> [f32; 3] {
        [
            self.pos[0] + self.extents[0] * 0.5,
            self.pos[1] + self.extents[1] * 0.5,
            self.pos[2] + self.extents[2] * 0.5,
        ]
    }
    /// Squared distance from the AABB center to `camera`. Non-finite
    /// input yields `f32::INFINITY`, i.e. maximum distance — a bad
    /// camera fails closed by shedding every draw.
    fn dist_sq_to(&self, camera: [f32; 3]) -> f32 {
        if !camera.iter().all(|v| v.is_finite()) {
            return f32::INFINITY;
        }
        let c = self.center();
        let d = [c[0] - camera[0], c[1] - camera[1], c[2] - camera[2]];
        d[0] * d[0] + d[1] * d[1] + d[2] * d[2]
    }
}
/// Per-frame camera state for the cull layers: eye position and the
/// frustum planes in `dot(n, p) + d >= 0` inside-half-space form.
#[derive(Clone, Copy, Debug)]
pub struct BerFrameView<'a> {
    /// Camera eye position in render-world blocks.
    pub camera_pos: [f32; 3],
    /// Frustum planes `[nx, ny, nz, d]`; an AABB fully outside any one
    /// plane is culled. An empty slice disables frustum culling.
    pub frustum_planes: &'a [[f32; 4]],
}
/// Distance-tiered LOD policy: base interior/dynamic distances plus the
/// adaptive `lod_scale` an external frame-time governor eases between
/// [`LOD_SCALE_MIN`] and [`LOD_SCALE_MAX`]. All setters scrub
/// non-finite and negative inputs fail-closed — a garbage distance
/// becomes `0.0` (draws shed), and a `NaN` scale drops to
/// [`LOD_SCALE_MIN`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BerLodPolicy {
    near_interior_dist: f32,
    max_dynamic_dist: f32,
    lod_scale: f32,
}
impl Default for BerLodPolicy {
    fn default() -> Self {
        Self::new()
    }
}
impl BerLodPolicy {
    /// Full-quality policy: [`DEFAULT_NEAR_INTERIOR_DIST`] /
    /// [`DEFAULT_MAX_DYNAMIC_DIST`] at scale 1.0.
    pub const fn new() -> Self {
        Self {
            near_interior_dist: DEFAULT_NEAR_INTERIOR_DIST,
            max_dynamic_dist: DEFAULT_MAX_DYNAMIC_DIST,
            lod_scale: LOD_SCALE_MAX,
        }
    }
    /// Integrated-GPU preset (Intel HD/UHD class): tighter interior and
    /// dynamic distances so a factory wall costs a fraction of the
    /// default tier budget.
    pub const fn low_spec() -> Self {
        Self {
            near_interior_dist: LOW_SPEC_NEAR_INTERIOR_DIST,
            max_dynamic_dist: LOW_SPEC_MAX_DYNAMIC_DIST,
            lod_scale: LOD_SCALE_MAX,
        }
    }
    /// Policy with explicit base distances; non-finite or negative
    /// values scrub to `0.0` (fail closed).
    pub fn with_distances(near_interior_dist: f32, max_dynamic_dist: f32) -> Self {
        Self {
            near_interior_dist: scrub_distance(near_interior_dist),
            max_dynamic_dist: scrub_distance(max_dynamic_dist),
            lod_scale: LOD_SCALE_MAX,
        }
    }
    /// Base interior-item draw distance (before `lod_scale`).
    pub fn near_interior_dist(&self) -> f32 {
        self.near_interior_dist
    }
    /// Base whole-entity dynamic draw distance (before `lod_scale`).
    pub fn max_dynamic_dist(&self) -> f32 {
        self.max_dynamic_dist
    }
    /// Current adaptive scale in `0.25..=1.0`.
    pub fn lod_scale(&self) -> f32 {
        self.lod_scale
    }
    /// Set the adaptive scale. Values clamp into
    /// [`LOD_SCALE_MIN`]..=[`LOD_SCALE_MAX`]; `NaN` fails closed to the
    /// tightest scale, `+inf` clamps to [`LOD_SCALE_MAX`].
    pub fn set_lod_scale(&mut self, scale: f32) {
        self.lod_scale = if scale.is_nan() {
            LOD_SCALE_MIN
        } else {
            scale.clamp(LOD_SCALE_MIN, LOD_SCALE_MAX)
        };
    }
    /// Effective interior-item draw distance this frame.
    pub fn effective_near_interior_dist(&self) -> f32 {
        self.near_interior_dist * self.lod_scale
    }
    /// Effective whole-entity dynamic draw distance this frame.
    pub fn effective_max_dynamic_dist(&self) -> f32 {
        self.max_dynamic_dist * self.lod_scale
    }
}
/// One instanced draw call: every instance of `(model_id, atlas_id)`
/// lives contiguously in [`BerFrameBatches::instances`] at
/// `first_instance .. first_instance + instance_count`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BerInstanceBatch {
    /// Shared mesh template this batch draws.
    pub model_id: BerModelKey,
    /// Atlas bound for this batch.
    pub atlas_id: BerAtlasKey,
    /// Offset of this batch's run in the packed instance stream.
    pub first_instance: u32,
    /// Instances in the run.
    pub instance_count: u32,
}
/// Reusable per-frame output: the packed instance stream and one batch
/// descriptor per unique `(model, atlas)` pair — one instanced draw
/// call each. Pass the same `BerFrameBatches` to every
/// [`BlockEntityInstanceBatcher::build_batches_into`] to keep the
/// steady state allocation-free.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BerFrameBatches {
    /// Instance records grouped by `(model_id, atlas_id)`, ordered
    /// deterministically by `(model, atlas, entity_id, emission seq)`.
    pub instances: Vec<BerInstanceData>,
    /// One instanced draw per unique `(model_id, atlas_id)`, in
    /// ascending key order.
    pub batches: Vec<BerInstanceBatch>,
}
/// Exact per-frame cull accounting. `total_inputs` entities split into
/// the cull buckets plus the survivors; `culled_interior_opaque` and
/// the interior part of `culled_distance_lod` describe partial culls of
/// entities that still emit a shell, so those two overlap the visible
/// set rather than partitioning it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BerCullStats {
    /// Entities submitted this frame.
    pub total_inputs: u32,
    /// Entities dropped by layer 1 (no motion, no live interior): zero
    /// dynamic draws, covered by the static chunk mesh.
    pub culled_static_idle: u32,
    /// Entities dropped by layer 2: malformed, fully opaque-surrounded,
    /// or outside the frustum.
    pub culled_frustum_or_occluded: u32,
    /// Entities whose dynamic interior was suppressed by layer 2
    /// because `interior_visible == false` (shell may still draw).
    pub culled_interior_opaque: u32,
    /// Layer 3 suppressions: entities fully dropped past
    /// `max_dynamic_dist * lod_scale` plus entities whose interior items
    /// were dropped past `near_interior_dist * lod_scale`.
    pub culled_distance_lod: u32,
    /// [`BerInstanceData`] records emitted into the packed stream.
    pub visible_instances: u32,
    /// Instanced draw calls emitted — one per unique
    /// `(model_id, atlas_id)` pair.
    pub instanced_draw_calls: u32,
}
/// Fail-closed distance scrub: finite non-negative passes through,
/// anything else becomes `0.0` (draw nothing beyond the origin).
fn scrub_distance(v: f32) -> f32 {
    if v.is_finite() && v >= 0.0 {
        v
    } else {
        0.0
    }
}
/// Fail-closed float scrub for per-instance payloads: non-finite
/// becomes `0.0`.
fn scrub_finite(v: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}
/// Fail-closed scale scrub: non-finite or negative becomes `0.0`.
fn scrub_scale(v: f32) -> f32 {
    if v.is_finite() && v >= 0.0 {
        v
    } else {
        0.0
    }
}
/// Positive-vertex frustum test for an arbitrary `[min, max]` AABB
/// against `dot(n, p) + d >= 0` inside-half-space planes. A `NaN`
/// corner makes every test fail — outside — so malformed geometry
/// culls rather than draws.
#[inline]
fn aabb_in_frustum(min: [f32; 3], max: [f32; 3], planes: &[[f32; 4]]) -> bool {
    planes.iter().all(|&[nx, ny, nz, d]| {
        let p = [
            if nx >= 0.0 { max[0] } else { min[0] },
            if ny >= 0.0 { max[1] } else { min[1] },
            if nz >= 0.0 { max[2] } else { min[2] },
        ];
        nx * p[0] + ny * p[1] + nz * p[2] + d >= 0.0
    })
}
/// Sort key for one emitted instance: batch grouping by
/// `(model, atlas)`, then stable `entity_id`/`seq` order so two builds
/// over identical input are byte-identical.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct BerEmitKey {
    model_id: BerModelKey,
    atlas_id: BerAtlasKey,
    entity_id: u64,
    seq: u32,
}
#[derive(Clone, Copy, Debug)]
struct BerEmit {
    key: BerEmitKey,
    data: BerInstanceData,
}
/// Push to `buf`, counting a growth event when the buffer has to
/// reallocate. Steady state keeps capacity, so the counter stays flat.
fn push_counted<T>(buf: &mut Vec<T>, item: T, growth_events: &mut u64) {
    if buf.len() == buf.capacity() {
        *growth_events += 1;
    }
    buf.push(item);
}
/// Per-frame generic block-entity batcher. Holds the [`BerLodPolicy`]
/// plus reusable scratch so [`build_batches_into`](Self::build_batches_into)
/// performs zero heap growth after warmup — verified through
/// [`growth_events`](Self::growth_events).
#[derive(Default)]
pub struct BlockEntityInstanceBatcher {
    policy: BerLodPolicy,
    /// Total buffer reallocs observed across all builds; must stay flat
    /// once working capacity has been reached.
    growth_events: u64,
    /// Reusable emission scratch: surviving instances + sort keys.
    emit_scratch: Vec<BerEmit>,
}
impl BlockEntityInstanceBatcher {
    pub fn new(policy: BerLodPolicy) -> Self {
        Self {
            policy,
            ..Self::default()
        }
    }
    /// The active LOD policy.
    pub fn policy(&self) -> BerLodPolicy {
        self.policy
    }
    /// Replace the LOD policy.
    pub fn set_policy(&mut self, policy: BerLodPolicy) {
        self.policy = policy;
    }
    /// Ease the adaptive scale (frame-P95 governor hook); see
    /// [`BerLodPolicy::set_lod_scale`].
    pub fn set_lod_scale(&mut self, scale: f32) {
        self.policy.set_lod_scale(scale);
    }
    /// Buffer reallocations observed since construction — flat after
    /// warmup, so a rising value is the zero-realloc regression signal.
    pub fn growth_events(&self) -> u64 {
        self.growth_events
    }
    /// Cull `inputs` through the four layers and pack the survivors
    /// into `out`'s instanced batches. Deterministic: instances sort by
    /// `(model_id, atlas_id, entity_id, seq)`, so identical input yields
    /// byte-identical output. `out` is cleared, not reallocated, so
    /// steady-state frames trigger zero growth events.
    pub fn build_batches_into(
        &mut self,
        inputs: &[BerEntityInput<'_>],
        view: &BerFrameView<'_>,
        out: &mut BerFrameBatches,
    ) -> BerCullStats {
        let policy = self.policy;
        let max_dyn_sq = {
            let d = policy.effective_max_dynamic_dist();
            d * d
        };
        let near_int_sq = {
            let d = policy.effective_near_interior_dist();
            d * d
        };
        let mut stats = BerCullStats {
            total_inputs: inputs.len() as u32,
            ..BerCullStats::default()
        };
        let growth = &mut self.growth_events;
        let scratch = &mut self.emit_scratch;
        scratch.clear();
        for input in inputs {
            // Layer 1 — static-idle promotion.
            if !input.is_dynamically_active() {
                stats.culled_static_idle += 1;
                continue;
            }
            // Layer 2 — validity, wall occlusion, frustum.
            if !input.is_valid() || input.surrounded_opaque {
                stats.culled_frustum_or_occluded += 1;
                continue;
            }
            let aabb_max = [
                input.pos[0] + input.extents[0],
                input.pos[1] + input.extents[1],
                input.pos[2] + input.extents[2],
            ];
            if !aabb_in_frustum(input.pos, aabb_max, view.frustum_planes) {
                stats.culled_frustum_or_occluded += 1;
                continue;
            }
            // Layer 3 — distance tiers.
            let dist_sq = input.dist_sq_to(view.camera_pos);
            if dist_sq > max_dyn_sq {
                stats.culled_distance_lod += 1;
                continue;
            }
            let mut seq = 0u32;
            if input.motion_state != BerMotionState::Static {
                let shell = &input.shell;
                push_counted(
                    scratch,
                    BerEmit {
                        key: BerEmitKey {
                            model_id: shell.model_id,
                            atlas_id: shell.atlas_id,
                            entity_id: input.entity_id,
                            seq,
                        },
                        data: BerInstanceData {
                            pos_scale: [
                                input.pos[0],
                                input.pos[1],
                                input.pos[2],
                                scrub_scale(shell.scale),
                            ],
                            rot_uv_frame: shell.rot_uv_frame.map(scrub_finite),
                            packed_light: shell.packed_light,
                            tint_rgba: shell.tint_rgba,
                        },
                    },
                    growth,
                );
                seq += 1;
            }
            if input.has_dynamic_interior && !input.interior_items.is_empty() {
                if !input.interior_visible {
                    stats.culled_interior_opaque += 1;
                } else if dist_sq > near_int_sq {
                    stats.culled_distance_lod += 1;
                } else {
                    for item in input.interior_items {
                        if !item.offset.iter().all(|v| v.is_finite()) {
                            continue;
                        }
                        push_counted(
                            scratch,
                            BerEmit {
                                key: BerEmitKey {
                                    model_id: item.model_id,
                                    atlas_id: item.atlas_id,
                                    entity_id: input.entity_id,
                                    seq,
                                },
                                data: BerInstanceData {
                                    pos_scale: [
                                        input.pos[0] + item.offset[0],
                                        input.pos[1] + item.offset[1],
                                        input.pos[2] + item.offset[2],
                                        scrub_scale(item.scale),
                                    ],
                                    rot_uv_frame: item.rot_uv_frame.map(scrub_finite),
                                    packed_light: item.packed_light,
                                    tint_rgba: item.tint_rgba,
                                },
                            },
                            growth,
                        );
                        seq += 1;
                    }
                }
            }
        }
        scratch.sort_unstable_by_key(|emit| emit.key);
        out.instances.clear();
        out.batches.clear();
        let mut run_start = 0usize;
        while run_start < scratch.len() {
            let key = scratch[run_start].key;
            let mut run_end = run_start + 1;
            while run_end < scratch.len()
                && scratch[run_end].key.model_id == key.model_id
                && scratch[run_end].key.atlas_id == key.atlas_id
            {
                run_end += 1;
            }
            let first_instance = out.instances.len() as u32;
            for emit in &scratch[run_start..run_end] {
                push_counted(&mut out.instances, emit.data, growth);
            }
            push_counted(
                &mut out.batches,
                BerInstanceBatch {
                    model_id: key.model_id,
                    atlas_id: key.atlas_id,
                    first_instance,
                    instance_count: (run_end - run_start) as u32,
                },
                growth,
            );
            run_start = run_end;
        }
        stats.visible_instances = out.instances.len() as u32;
        stats.instanced_draw_calls = out.batches.len() as u32;
        stats
    }
}
#[cfg(test)]
mod layout_tests {
    use super::*;
    use std::mem::{offset_of, size_of};
    #[test]
    fn instance_record_is_40_bytes_gpu_aligned() {
        assert_eq!(size_of::<BerInstanceData>(), 40);
        assert_eq!(BER_INSTANCE_GPU_BYTES, 40);
        assert_eq!(offset_of!(BerInstanceData, pos_scale), 0);
        assert_eq!(offset_of!(BerInstanceData, rot_uv_frame), 16);
        assert_eq!(offset_of!(BerInstanceData, packed_light), 32);
        assert_eq!(offset_of!(BerInstanceData, tint_rgba), 36);
    }
}
// ---------------------------------------------------------------------------
// Vanilla block-entity geometry
// ---------------------------------------------------------------------------
use crate::firework_particles::{
    FireworkCue, FireworkExplosion, FireworkFacts, FireworkFlashSpawn, FireworkRng,
    FireworkRuntime, FireworkSparkSpawn, VanillaFireworkFlash, VanillaFireworkSpark,
    VanillaFireworkState, FLASH_LIFETIME_TICKS, SPARK_LIFETIME_BASE_TICKS,
    SPARK_LIFETIME_JITTER_TICKS, SPARK_QUAD_SIZE_BASE, SPARK_QUAD_SIZE_SCALE,
};
use crate::vanilla_plus_3d::{cuboid_face_uvs, ExtrudedMesh, ExtrudedQuad, MAX_UPGRADE_QUADS};
use crate::Direction;
use std::collections::VecDeque;
use std::sync::Arc;
/// Vanilla block-entity renderer families supported by [`build_ber_mesh`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VanillaBerKind {
    Chest,
    Sign,
    Banner,
    Beacon,
    Bed,
    Skull,
    ItemFrame,
    Campfire,
    BrewingStand,
    Lectern,
    DecoratedPot,
    ShulkerBox,
}
/// Direction in block coordinates, where Y points upward and south is +Z.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VanillaBerFacing {
    #[default]
    North,
    South,
    East,
    West,
    Up,
    Down,
}
impl VanillaBerFacing {
    /// `Direction.get2DDataValue()` (`ji.e`): `SOUTH 0, WEST 1, NORTH 2,
    /// EAST 3`, and `-1` for the vertical axes (`DOWN`/`UP` carry `-1`).
    pub fn two_d_data_value(self) -> i32 {
        match self {
            Self::South => 0,
            Self::West => 1,
            Self::North => 2,
            Self::East => 3,
            Self::Up | Self::Down => -1,
        }
    }
    /// `Direction.from2DDataValue(int)` (`ji.b`): a positive-modulo index into
    /// the horizontal order `SOUTH, WEST, NORTH, EAST`.
    pub fn from_two_d_data_value(value: i32) -> Self {
        match value.rem_euclid(4) {
            0 => Self::South,
            1 => Self::West,
            2 => Self::North,
            _ => Self::East,
        }
    }
    /// `Direction.toYRot()` (`ji.p`): `(data2d & 3) * 90` degrees. The
    /// vertical axes keep their `-1` 2D value, so they wrap to `270`, exactly
    /// as the bitmask in the bytecode does.
    pub fn to_y_rot(self) -> f32 {
        ((self.two_d_data_value() & 3) * 90) as f32
    }
    /// `Direction.getClockWise()` (`ji.h`): a quarter turn towards the next
    /// horizontal direction. Vanilla throws for `UP`/`DOWN`, which have no
    /// clockwise neighbour; they stay put here instead of failing a render.
    pub fn get_clock_wise(self) -> Self {
        match self {
            Self::North => Self::East,
            Self::East => Self::South,
            Self::South => Self::West,
            Self::West => Self::North,
            Self::Up | Self::Down => self,
        }
    }
    /// Block-local yaw in radians for a model authored facing south, i.e.
    /// `-toYRot()`. Every Vanilla horizontal BER pose uses this sign.
    pub fn yaw_rad(self) -> f32 {
        -self.to_y_rot().to_radians()
    }
}
/// Per-family geometry state. Yaw and sway are radians unless named `*_deg`.
/// All generated vertices remain in one block's `0..=1` local volume.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VanillaBerState {
    Chest {
        lid_open: f32,
        double: bool,
        facing: VanillaBerFacing,
    },
    Sign {
        wall: bool,
        hanging: bool,
        glowing: bool,
        facing_yaw: f32,
    },
    Banner {
        wall: bool,
        sway_rad: f32,
        facing_yaw: f32,
    },
    Beacon {
        beam_height: f32,
        active: bool,
        rgb: [f32; 3],
    },
    Bed {
        is_head: bool,
        facing: VanillaBerFacing,
    },
    Skull {
        wall: bool,
        yaw_deg: f32,
    },
    ItemFrame {
        facing: VanillaBerFacing,
        glow: bool,
        rotation: u8,
    },
    Campfire {
        lit: bool,
        item_count: u8,
    },
    BrewingStand {
        bottle_mask: u8,
    },
    Lectern {
        has_book: bool,
        facing: VanillaBerFacing,
    },
    DecoratedPot {
        facing: VanillaBerFacing,
        wobble: f32,
    },
    ShulkerBox {
        open_progress: f32,
        facing: VanillaBerFacing,
    },
}
impl VanillaBerState {
    pub fn kind(self) -> VanillaBerKind {
        match self {
            Self::Chest { .. } => VanillaBerKind::Chest,
            Self::Sign { .. } => VanillaBerKind::Sign,
            Self::Banner { .. } => VanillaBerKind::Banner,
            Self::Beacon { .. } => VanillaBerKind::Beacon,
            Self::Bed { .. } => VanillaBerKind::Bed,
            Self::Skull { .. } => VanillaBerKind::Skull,
            Self::ItemFrame { .. } => VanillaBerKind::ItemFrame,
            Self::Campfire { .. } => VanillaBerKind::Campfire,
            Self::BrewingStand { .. } => VanillaBerKind::BrewingStand,
            Self::Lectern { .. } => VanillaBerKind::Lectern,
            Self::DecoratedPot { .. } => VanillaBerKind::DecoratedPot,
            Self::ShulkerBox { .. } => VanillaBerKind::ShulkerBox,
        }
    }
}
fn ber_unit(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}
fn ber_angle(angle: f32, limit: f32) -> f32 {
    if angle.is_finite() {
        angle.clamp(-limit, limit)
    } else {
        0.0
    }
}
fn ber_yaw(angle: f32) -> f32 {
    if angle.is_finite() {
        angle.rem_euclid(std::f32::consts::TAU)
    } else {
        0.0
    }
}
/// Emit one CCW face, dropping non-finite and degenerate geometry. BERs may
/// extend outside the unit cube while animating, as vanilla models do.
fn ber_face(mesh: &mut ExtrudedMesh, points: [[f32; 3]; 4], uv: [[f32; 2]; 4], tint_index: i32) {
    if mesh.quads.len() >= MAX_UPGRADE_QUADS || !points.iter().flatten().all(|v| v.is_finite()) {
        return;
    }
    let a = [
        points[1][0] - points[0][0],
        points[1][1] - points[0][1],
        points[1][2] - points[0][2],
    ];
    let b = [
        points[2][0] - points[0][0],
        points[2][1] - points[0][1],
        points[2][2] - points[0][2],
    ];
    let cross = [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
    let len = (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt();
    if len <= 1e-8 {
        return;
    }
    mesh.quads.push(ExtrudedQuad {
        positions: points,
        normal: cross.map(|n| n / len),
        uv,
        tint_index,
    });
}
/// Six outward-facing axis-aligned faces. Coordinates are local block units.
fn ber_box(mesh: &mut ExtrudedMesh, from: [f32; 3], to: [f32; 3], tint: i32) {
    let [x, y, z] = from;
    let [xx, yy, zz] = to;
    if x >= xx || y >= yy || z >= zz {
        return;
    }
    let uvs = cuboid_face_uvs([xx - x, yy - y, zz - z]);
    let faces = [
        (
            Direction::South,
            [[x, y, zz], [xx, y, zz], [xx, yy, zz], [x, yy, zz]],
        ),
        (
            Direction::North,
            [[xx, y, z], [x, y, z], [x, yy, z], [xx, yy, z]],
        ),
        (
            Direction::East,
            [[xx, y, zz], [xx, y, z], [xx, yy, z], [xx, yy, zz]],
        ),
        (
            Direction::West,
            [[x, y, z], [x, y, zz], [x, yy, zz], [x, yy, z]],
        ),
        (
            Direction::Up,
            [[x, yy, zz], [xx, yy, zz], [xx, yy, z], [x, yy, z]],
        ),
        (
            Direction::Down,
            [[x, y, z], [xx, y, z], [xx, y, zz], [x, y, zz]],
        ),
    ];
    for (direction, points) in faces {
        ber_face(mesh, points, uvs[direction as usize], tint);
    }
}
/// Right-handed rotations preserve both the face winding and the normals.
fn ber_rotate_y(mesh: &mut ExtrudedMesh, angle: f32) {
    let (s, c) = angle.sin_cos();
    mesh.affine(
        [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]],
        [0.5, 0.0, 0.5],
        [0.5, 0.0, 0.5],
    );
}
fn ber_rotate_x(mesh: &mut ExtrudedMesh, angle: f32, pivot: [f32; 3]) {
    let (s, c) = angle.sin_cos();
    mesh.affine([[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]], pivot, pivot);
}
/// Turn south-facing geometry into the requested facing. Up/down are useful
/// for item frames and shulker boxes attached to ceilings or floors.
fn ber_orient(mesh: &mut ExtrudedMesh, facing: VanillaBerFacing) {
    match facing {
        VanillaBerFacing::South => {}
        VanillaBerFacing::North => ber_rotate_y(mesh, std::f32::consts::PI),
        VanillaBerFacing::East => ber_rotate_y(mesh, std::f32::consts::FRAC_PI_2),
        VanillaBerFacing::West => ber_rotate_y(mesh, -std::f32::consts::FRAC_PI_2),
        VanillaBerFacing::Up => ber_rotate_x(mesh, -std::f32::consts::FRAC_PI_2, [0.5; 3]),
        VanillaBerFacing::Down => ber_rotate_x(mesh, std::f32::consts::FRAC_PI_2, [0.5; 3]),
    }
}
/// A shulker lid opens along local +Y, unlike the south-facing BERs.
fn ber_orient_shulker(mesh: &mut ExtrudedMesh, facing: VanillaBerFacing) {
    match facing {
        VanillaBerFacing::Up => {}
        VanillaBerFacing::Down => ber_rotate_x(mesh, std::f32::consts::PI, [0.5; 3]),
        _ => {
            ber_rotate_x(mesh, std::f32::consts::FRAC_PI_2, [0.5; 3]);
            ber_orient(mesh, facing);
        }
    }
}
/// Construct bounded, outward-CCW Vanilla 1.21.1 BER family geometry.
/// Material/texture selection is carried by `tint_index`; the beacon beam
/// stores its 24-bit RGB in that field. A beam taller than one block is
/// represented by its first local segment for instance-side repetition.
/// A mismatched `(kind, state)` pair returns an empty mesh.
fn build_legacy_ber_mesh(kind: VanillaBerKind, state: VanillaBerState) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    if state.kind() != kind {
        return mesh;
    }
    match state {
        VanillaBerState::Chest {
            lid_open,
            double,
            facing,
        } => {
            let inset = if double { 0.025 } else { 0.07 };
            ber_box(
                &mut mesh,
                [inset, 0.05, 0.09],
                [1.0 - inset, 0.59, 0.91],
                -1,
            );
            let mut lid = ExtrudedMesh::new();
            ber_box(&mut lid, [inset, 0.59, 0.17], [1.0 - inset, 0.70, 0.81], -1);
            // A block-local articulation keeps the opening lid inside the cell.
            ber_rotate_x(&mut lid, -0.46 * ber_unit(lid_open), [0.5, 0.59, 0.17]);
            mesh.append(&lid);
            ber_box(&mut mesh, [0.46, 0.40, 0.91], [0.54, 0.57, 0.96], 1);
            if double {
                ber_box(&mut mesh, [0.492, 0.06, 0.911], [0.508, 0.58, 0.921], 1);
            }
            ber_orient(&mut mesh, facing);
        }
        VanillaBerState::Sign {
            wall,
            hanging,
            glowing,
            facing_yaw,
        } => {
            ber_box(
                &mut mesh,
                [0.24, 0.43, 0.46],
                [0.76, 0.71, 0.54],
                if glowing { 1 } else { -1 },
            );
            if hanging {
                for x in [0.33, 0.66] {
                    ber_box(
                        &mut mesh,
                        [x - 0.015, 0.71, 0.48],
                        [x + 0.015, 0.92, 0.52],
                        2,
                    );
                }
            } else if wall {
                ber_box(&mut mesh, [0.45, 0.50, 0.36], [0.55, 0.57, 0.46], 2);
            } else {
                ber_box(&mut mesh, [0.475, 0.05, 0.475], [0.525, 0.43, 0.525], 2);
            }
            ber_rotate_y(&mut mesh, ber_yaw(facing_yaw));
        }
        VanillaBerState::Banner {
            wall,
            sway_rad,
            facing_yaw,
        } => {
            if wall {
                ber_box(&mut mesh, [0.27, 0.85, 0.38], [0.73, 0.89, 0.53], 2);
            } else {
                ber_box(&mut mesh, [0.48, 0.11, 0.48], [0.52, 0.96, 0.52], 2);
                ber_box(&mut mesh, [0.28, 0.83, 0.47], [0.72, 0.87, 0.53], 2);
            }
            let mut cloth = ExtrudedMesh::new();
            ber_box(&mut cloth, [0.29, 0.21, 0.475], [0.71, 0.83, 0.525], -1);
            ber_rotate_x(&mut cloth, ber_angle(sway_rad, 0.12), [0.5, 0.83, 0.5]);
            mesh.append(&cloth);
            ber_rotate_y(&mut mesh, ber_yaw(facing_yaw));
        }
        VanillaBerState::Beacon {
            beam_height,
            active,
            rgb,
        } => {
            ber_box(&mut mesh, [0.08, 0.06, 0.08], [0.92, 0.19, 0.92], 2);
            ber_box(&mut mesh, [0.16, 0.19, 0.16], [0.84, 0.68, 0.84], -1);
            ber_box(&mut mesh, [0.28, 0.68, 0.28], [0.72, 0.72, 0.72], 2);
            let height = if beam_height.is_nan() {
                0.0
            } else {
                beam_height.clamp(0.0, 384.0)
            };
            if active && height > 0.0 {
                let tint = rgb.map(|c| (ber_unit(c) * 255.0).round() as i32);
                let packed = (tint[0] << 16) | (tint[1] << 8) | tint[2];
                ber_box(
                    &mut mesh,
                    [0.44, 0.72, 0.44],
                    [0.56, (0.72 + height).min(1.0), 0.56],
                    packed,
                );
            }
        }
        VanillaBerState::Bed { is_head, facing } => {
            ber_box(&mut mesh, [0.12, 0.13, 0.08], [0.88, 0.43, 0.92], -1);
            ber_box(&mut mesh, [0.13, 0.43, 0.09], [0.87, 0.53, 0.91], 1);
            if is_head {
                ber_box(&mut mesh, [0.22, 0.53, 0.14], [0.78, 0.60, 0.42], 2);
                ber_box(&mut mesh, [0.13, 0.11, 0.08], [0.87, 0.29, 0.14], 2);
            } else {
                ber_box(&mut mesh, [0.13, 0.11, 0.85], [0.87, 0.29, 0.91], 2);
            }
            ber_orient(&mut mesh, facing);
        }
        VanillaBerState::Skull { wall, yaw_deg } => {
            ber_box(&mut mesh, [0.27, 0.37, 0.27], [0.73, 0.78, 0.73], -1);
            // Recessed face markings and jaw make the direction visible.
            for x in [0.36, 0.59] {
                ber_box(&mut mesh, [x, 0.55, 0.73], [x + 0.05, 0.61, 0.745], 1);
            }
            ber_box(&mut mesh, [0.42, 0.39, 0.73], [0.58, 0.48, 0.745], 1);
            if wall {
                ber_box(&mut mesh, [0.44, 0.48, 0.14], [0.56, 0.61, 0.27], 2);
            } else {
                ber_box(&mut mesh, [0.41, 0.28, 0.41], [0.59, 0.37, 0.59], 2);
            }
            let radians = ber_yaw(yaw_deg.to_radians());
            ber_rotate_y(&mut mesh, radians);
        }
        VanillaBerState::ItemFrame {
            facing,
            glow,
            rotation,
        } => {
            ber_box(
                &mut mesh,
                [0.22, 0.22, 0.88],
                [0.78, 0.78, 0.91],
                if glow { 1 } else { -1 },
            );
            ber_box(&mut mesh, [0.18, 0.18, 0.87], [0.82, 0.25, 0.94], 2);
            ber_box(&mut mesh, [0.18, 0.75, 0.87], [0.82, 0.82, 0.94], 2);
            ber_box(&mut mesh, [0.18, 0.25, 0.87], [0.25, 0.75, 0.94], 2);
            ber_box(&mut mesh, [0.75, 0.25, 0.87], [0.82, 0.75, 0.94], 2);
            let mut needle = ExtrudedMesh::new();
            ber_box(&mut needle, [0.48, 0.49, 0.94], [0.52, 0.73, 0.955], 1);
            let angle = f32::from(rotation % 8) * std::f32::consts::FRAC_PI_4;
            let (s, c) = angle.sin_cos();
            needle.affine(
                [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]],
                [0.5, 0.5, 0.5],
                [0.5, 0.5, 0.5],
            );
            mesh.append(&needle);
            ber_orient(&mut mesh, facing);
        }
        VanillaBerState::Campfire { lit, item_count } => {
            for angle in [std::f32::consts::FRAC_PI_4, -std::f32::consts::FRAC_PI_4] {
                let mut log = ExtrudedMesh::new();
                ber_box(&mut log, [0.22, 0.08, 0.44], [0.78, 0.23, 0.56], 2);
                ber_rotate_y(&mut log, angle);
                mesh.append(&log);
            }
            if lit {
                for (height, width) in [(0.55, 0.10), (0.77, 0.045)] {
                    ber_box(
                        &mut mesh,
                        [0.5 - width, 0.23, 0.5 - width],
                        [0.5 + width, height, 0.5 + width],
                        1,
                    );
                }
            }
            for i in 0..usize::from(item_count.min(4)) {
                let x = 0.30 + (i % 2) as f32 * 0.30;
                let z = 0.30 + (i / 2) as f32 * 0.30;
                ber_box(&mut mesh, [x, 0.25, z], [x + 0.13, 0.29, z + 0.13], 3);
            }
        }
        VanillaBerState::BrewingStand { bottle_mask } => {
            ber_box(&mut mesh, [0.31, 0.04, 0.31], [0.69, 0.12, 0.69], 2);
            ber_box(&mut mesh, [0.46, 0.12, 0.46], [0.54, 0.87, 0.54], -1);
            for (i, (x, z)) in [(0.25_f32, 0.29_f32), (0.75, 0.29), (0.50, 0.76)]
                .iter()
                .copied()
                .enumerate()
            {
                let min = [x.min(0.5) - 0.02, 0.22, z.min(0.5) - 0.02];
                let max = [x.max(0.5) + 0.02, 0.29, z.max(0.5) + 0.02];
                ber_box(&mut mesh, min, max, 2);
                if bottle_mask & (1 << i) != 0 {
                    ber_box(
                        &mut mesh,
                        [x - 0.09, 0.10, z - 0.09],
                        [x + 0.09, 0.28, z + 0.09],
                        1,
                    );
                    ber_box(
                        &mut mesh,
                        [x - 0.035, 0.28, z - 0.035],
                        [x + 0.035, 0.37, z + 0.035],
                        1,
                    );
                }
            }
        }
        VanillaBerState::Lectern { has_book, facing } => {
            ber_box(&mut mesh, [0.22, 0.03, 0.22], [0.78, 0.14, 0.78], 2);
            ber_box(&mut mesh, [0.41, 0.14, 0.41], [0.59, 0.65, 0.59], -1);
            let mut desk = ExtrudedMesh::new();
            ber_box(&mut desk, [0.22, 0.64, 0.24], [0.78, 0.70, 0.76], 2);
            if has_book {
                ber_box(&mut desk, [0.29, 0.70, 0.30], [0.71, 0.73, 0.70], 1);
                ber_box(&mut desk, [0.49, 0.73, 0.31], [0.51, 0.75, 0.69], -1);
            }
            ber_rotate_x(&mut desk, -0.18, [0.5, 0.66, 0.5]);
            mesh.append(&desk);
            ber_orient(&mut mesh, facing);
        }
        VanillaBerState::DecoratedPot { facing, wobble } => {
            ber_box(&mut mesh, [0.29, 0.06, 0.29], [0.71, 0.15, 0.71], 2);
            ber_box(&mut mesh, [0.21, 0.15, 0.21], [0.79, 0.76, 0.79], -1);
            ber_box(&mut mesh, [0.27, 0.76, 0.27], [0.73, 0.85, 0.73], 2);
            ber_box(&mut mesh, [0.32, 0.85, 0.32], [0.68, 0.88, 0.68], 1);
            ber_rotate_x(&mut mesh, ber_angle(wobble, 0.1), [0.5, 0.1, 0.5]);
            ber_orient(&mut mesh, facing);
        }
        VanillaBerState::ShulkerBox {
            open_progress,
            facing,
        } => {
            ber_box(&mut mesh, [0.12, 0.09, 0.12], [0.88, 0.55, 0.88], -1);
            let lift = ber_unit(open_progress) * 0.16;
            ber_box(
                &mut mesh,
                [0.10, 0.50 + lift, 0.10],
                [0.90, 0.79 + lift, 0.90],
                1,
            );
            ber_orient_shulker(&mut mesh, facing);
        }
    }
    // Floating-point rotations can produce tiny excursions at exact 90°.
    // Clamp these round-off errors and update the normal from the CCW winding.
    for quad in &mut mesh.quads {
        for vertex in &mut quad.positions {
            for coord in vertex {
                *coord = coord.clamp(0.0, 1.0);
            }
        }
    }
    mesh
}
// ---------------------------------------------------------------------------
// Complete Vanilla 1.21.1 BER catalogue (extension-compatible API)
// ---------------------------------------------------------------------------
/// Extended Vanilla 1.21.1 BER renderer families. The original 12-family
/// [`VanillaBerKind`] remains unchanged for mesh/upload ABI compatibility;
/// this catalogue adds the renderer types that cannot be represented there
/// without breaking downstream exhaustive matches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VanillaBerExtendedKind {
    Chest,
    ShulkerBox,
    Bed,
    Sign,
    Banner,
    Bell,
    EnchantingTable,
    Beacon,
    Conduit,
    Campfire,
    Lectern,
    DecoratedPot,
    BrushableSand,
    BrushableGravel,
    TrialSpawner,
    Vault,
    MovingPiston,
    Skull,
    ItemFrame,
    BrewingStand,
    /// `TheEndPortalRenderer` — the star field filling an end-portal block.
    EndPortal,
    /// `TheEndGatewayRenderer` — the deep-space cube and its beam column.
    EndGateway,
}
pub const VANILLA_EXTENDED_BER_KINDS: [VanillaBerExtendedKind; 22] = [
    VanillaBerExtendedKind::Chest,
    VanillaBerExtendedKind::ShulkerBox,
    VanillaBerExtendedKind::Bed,
    VanillaBerExtendedKind::Sign,
    VanillaBerExtendedKind::Banner,
    VanillaBerExtendedKind::Bell,
    VanillaBerExtendedKind::EnchantingTable,
    VanillaBerExtendedKind::Beacon,
    VanillaBerExtendedKind::Conduit,
    VanillaBerExtendedKind::Campfire,
    VanillaBerExtendedKind::Lectern,
    VanillaBerExtendedKind::DecoratedPot,
    VanillaBerExtendedKind::BrushableSand,
    VanillaBerExtendedKind::BrushableGravel,
    VanillaBerExtendedKind::TrialSpawner,
    VanillaBerExtendedKind::Vault,
    VanillaBerExtendedKind::MovingPiston,
    VanillaBerExtendedKind::Skull,
    VanillaBerExtendedKind::ItemFrame,
    VanillaBerExtendedKind::BrewingStand,
    VanillaBerExtendedKind::EndPortal,
    VanillaBerExtendedKind::EndGateway,
];
/// Every quad a BER catalogue emits names the material it is drawn with in
/// [`ExtrudedQuad::tint_index`], because Vanilla selects a material per
/// *part* rather than per mesh (`ChestRenderer` one material per chest type,
/// `DecoratedPotRenderer` a base sheet plus four per-side sherd sheets,
/// `BeaconRenderer` a packed beam colour). Three disjoint ranges share that
/// lane:
///
/// * a small family-scoped id (`10..=203`) selecting one sheet of the family
///   — chest `10..=14`, bed `20..=22`, conduit `47..=49`, piston `90..=93`,
///   pot sherd `140 + side * 16 + sherd`, and so on;
/// * [`BerDyeColor::tint_index`] (`100 + color`) selecting a dyed sheet;
/// * a packed RGB word with [`BER_PACKED_RGB_FLAG`] set, which selects no
///   sheet at all and instead multiplies the vertex albedo.
///
/// `100..=115` overlaps the family ids because a dye is only meaningful for
/// the families that use one (bed, banner, shulker), and none of those emit a
/// family id in that range.
pub const BER_PACKED_RGB_FLAG: i32 = 0x0100_0000;
/// Material id of the end-portal star surface.
pub const BER_MAT_END_PORTAL: i32 = 210;
/// Material id of the end-gateway deep-space cube.
pub const BER_MAT_END_GATEWAY_CUBE: i32 = 211;
/// Material id of the end-gateway beam column.
pub const BER_MAT_END_GATEWAY_BEAM: i32 = 212;
/// Logical per-part material role for a BER quad's `tint_index` slot.
///
/// The renderer resolves each role to its sheet and/or tint in the active
/// appearance atlas without duplicating the catalogue's numeric material ids.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BerMaterialRole {
    /// Primary family sheet (chest body/lid, bell body, enchanting/lectern
    /// book cover, conduit base shell, decorated pot base/neck, brushable
    /// block base, skull head, piston normal head, sign board, item-frame
    /// backing, brewing bottle body).
    Primary,
    /// Dyed primary sheet/tint (bed wool, shulker box shell, banner flag).
    DyedPrimary(BerDyeColor),
    /// Structural frame, mount, pole, bracket, cage, or housing (bed frame,
    /// sign post/chains/plank, banner pole/bar, bell mount, trial spawner
    /// cage, vault housing, piston base, skull mount, item-frame border,
    /// brewing stand base/arms).
    Frame,
    /// Secondary structural part (bed legs, shulker inner rim, brushable dust,
    /// vault front grate, piston arm/head plate).
    Secondary,
    /// Accent or highlight detail (chest latch, bed pillow, shulker clasp,
    /// bell clapper, enchanting book pages, lectern spine, pot lip, piston
    /// sticky head, skull eyes/mouth, brewing bottle neck).
    Accent,
    /// Emissive or glowing part (glowing sign board, normal trial spawner /
    /// vault active core, glow item frame backing, brewing stand blaze rod).
    Emissive,
    /// Ominous emissive core (ominous trial spawner / vault active core).
    OminousEmissive,
    /// Plain sign text glyph quads (`minecraft:font/ascii.png`, dyed).
    SignText(BerDyeColor),
    /// Glowing sign text glyph quads (`minecraft:font/ascii.png`, dyed).
    SignTextGlow(BerDyeColor),
    /// Conduit eye (`entity/conduit/open_eye.png` when active,
    /// `entity/conduit/closed_eye.png` when inactive).
    ConduitEye { active: bool },
    /// Conduit rotating outer cage (`entity/conduit/cage.png`).
    ConduitCage,
    /// Decorated pot side/body (`entity/decorated_pot/decorated_pot_side.png`).
    PotSide,
    /// Decorated pot sherd face (`side` 0..4, `sherd` 0..16).
    PotSherd { side: u8, sherd: u8 },
    /// Cooking or displayed item slot (campfire item, brushable protruding
    /// item, item-frame needle).
    ItemSlot,
    /// End portal / end gateway deep-space star surface (`entity/end_portal.png`).
    EndPortal,
    /// End gateway teleport beam (`entity/end_gateway_beam.png`).
    EndGatewayBeam,
}
/// One per-quad material slot emitted by [`build_extended_ber_mesh`] or
/// [`build_sign_ber_mesh_with_glyphs`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BerMaterialSlotSpec {
    pub material: u16,
    pub role: BerMaterialRole,
}
impl BerMaterialSlotSpec {
    pub const fn new(material: u16, role: BerMaterialRole) -> Self {
        Self { material, role }
    }
}
/// Return the per-quad material slot specifications for `kind` and `state`.
///
/// Covers 21/22 Vanilla 1.21.1 extended BER families (`Beacon` intentionally
/// returns empty because its beam sections encode per-quad colour directly in
/// the [`BER_PACKED_RGB_FLAG`] lane).
pub fn ber_material_slot_specs(
    kind: VanillaBerExtendedKind,
    state: VanillaBerExtendedState,
) -> Vec<BerMaterialSlotSpec> {
    use BerMaterialRole as R;
    use BerMaterialSlotSpec as S;
    if state.kind() != kind {
        return Vec::new();
    }
    match state {
        VanillaBerExtendedState::Chest { chest, .. } => {
            let (body, latch) = match chest {
                BerChestKind::Normal => (10, 1),
                BerChestKind::Trapped => (11, 13),
                BerChestKind::Ender => (12, 14),
            };
            vec![S::new(body, R::Primary), S::new(latch, R::Accent)]
        }
        VanillaBerExtendedState::ShulkerBox { dye, .. } => {
            let base = u16::try_from(dye.tint_index()).unwrap_or(100);
            vec![
                S::new(base, R::DyedPrimary(dye)),
                S::new(base + 32, R::Secondary),
                S::new(base + 48, R::Accent),
            ]
        }
        VanillaBerExtendedState::Bed { dye, .. } => {
            let wool = u16::try_from(dye.tint_index()).unwrap_or(114);
            vec![
                S::new(20, R::Frame),
                S::new(21, R::Secondary),
                S::new(22, R::Accent),
                S::new(wool, R::DyedPrimary(dye)),
            ]
        }
        VanillaBerExtendedState::Sign { .. } => vec![
            S::new(30, R::Primary),
            S::new(31, R::Emissive),
            S::new(32, R::Frame),
        ],
        VanillaBerExtendedState::SignText { dye, .. }
        | VanillaBerExtendedState::HangingSign { dye, .. } => {
            let plain = u16::try_from(dye.tint_index()).unwrap_or(115);
            let glow = 213 + dye as u16;
            vec![
                S::new(30, R::Primary),
                S::new(31, R::Emissive),
                S::new(32, R::Frame),
                S::new(plain, R::SignText(dye)),
                S::new(glow, R::SignTextGlow(dye)),
            ]
        }
        VanillaBerExtendedState::Banner { dye, .. }
        | VanillaBerExtendedState::BannerPatterns { dye, .. } => {
            let flag = u16::try_from(dye.tint_index()).unwrap_or(100);
            let mut slots = vec![S::new(33, R::Frame), S::new(flag, R::DyedPrimary(dye))];
            if let VanillaBerExtendedState::BannerPatterns { patterns, .. } = state {
                for layer in patterns.layers() {
                    let material = u16::try_from(layer.dye.tint_index()).unwrap_or(100);
                    if !slots.iter().any(|slot: &S| slot.material == material) {
                        slots.push(S::new(material, R::DyedPrimary(layer.dye)));
                    }
                }
            }
            slots
        }
        VanillaBerExtendedState::Bell { .. } => vec![
            S::new(34, R::Frame),
            S::new(35, R::Primary),
            S::new(36, R::Accent),
        ],
        VanillaBerExtendedState::EnchantingTable { .. }
        | VanillaBerExtendedState::EnchantingTableBook { .. } => {
            vec![S::new(42, R::Primary), S::new(43, R::Accent)]
        }
        VanillaBerExtendedState::Beacon { .. } | VanillaBerExtendedState::BeaconSections { .. } => {
            Vec::new()
        }
        VanillaBerExtendedState::Conduit { eye_open, .. } => vec![
            S::new(47, R::Primary),
            S::new(
                48,
                R::ConduitEye {
                    active: ber_unit(eye_open) > 0.5,
                },
            ),
            S::new(49, R::ConduitCage),
        ],
        VanillaBerExtendedState::Campfire { .. }
        | VanillaBerExtendedState::CampfireFacing { .. } => vec![
            S::new(55, R::ItemSlot),
            S::new(56, R::ItemSlot),
            S::new(57, R::ItemSlot),
            S::new(58, R::ItemSlot),
        ],
        VanillaBerExtendedState::Lectern { .. } => {
            vec![S::new(62, R::Primary), S::new(63, R::Accent)]
        }
        VanillaBerExtendedState::DecoratedPot { sherds, .. } => {
            let mut slots = Vec::with_capacity(7);
            slots.push(S::new(64, R::Primary));
            slots.push(S::new(65, R::PotSide));
            slots.push(S::new(66, R::Accent));
            for (side, sherd) in sherds.iter().copied().enumerate() {
                let clamped = sherd.min(15);
                let mat = 140 + (side as u16) * 16 + u16::from(clamped);
                slots.push(S::new(
                    mat,
                    R::PotSherd {
                        side: side as u8,
                        sherd: clamped,
                    },
                ));
            }
            slots
        }
        VanillaBerExtendedState::BrushableSand { item_id, .. }
        | VanillaBerExtendedState::BrushableGravel { item_id, .. } => {
            let base: u16 = if matches!(state, VanillaBerExtendedState::BrushableGravel { .. }) {
                70
            } else {
                71
            };
            let dust = base + 2;
            let item = 72 + item_id.min(15);
            let mut slots = vec![S::new(base, R::Primary), S::new(item, R::ItemSlot)];
            if dust != item {
                slots.push(S::new(dust, R::Secondary));
            }
            slots
        }
        VanillaBerExtendedState::TrialSpawner { .. } => vec![
            S::new(80, R::Frame),
            S::new(81, R::Emissive),
            S::new(82, R::OminousEmissive),
        ],
        VanillaBerExtendedState::Vault { .. } => vec![
            S::new(84, R::Frame),
            S::new(85, R::Secondary),
            S::new(86, R::Emissive),
            S::new(87, R::OminousEmissive),
        ],
        VanillaBerExtendedState::MovingPiston { .. }
        | VanillaBerExtendedState::MovingPistonHead { .. } => vec![
            S::new(90, R::Frame),
            S::new(91, R::Secondary),
            S::new(92, R::Primary),
            S::new(93, R::Accent),
        ],
        VanillaBerExtendedState::Skull { skull, .. } => {
            let head = match skull {
                BerSkullKind::Player => 94,
                BerSkullKind::Skeleton => 95,
                BerSkullKind::WitherSkeleton => 96,
                BerSkullKind::Zombie => 97,
                BerSkullKind::Creeper => 98,
                BerSkullKind::Piglin => 99,
                BerSkullKind::EnderDragon => 100,
            };
            vec![
                S::new(head, R::Primary),
                S::new(101, R::Accent),
                S::new(102, R::Frame),
            ]
        }
        VanillaBerExtendedState::ItemFrame { .. } => vec![
            S::new(110, R::Primary),
            S::new(111, R::Emissive),
            S::new(112, R::Frame),
            S::new(113, R::ItemSlot),
        ],
        VanillaBerExtendedState::BrewingStand { .. } => vec![
            S::new(120, R::Frame),
            S::new(121, R::Emissive),
            S::new(122, R::Primary),
            S::new(123, R::Accent),
        ],
        VanillaBerExtendedState::EndPortal => {
            vec![S::new(BER_MAT_END_PORTAL as u16, R::EndPortal)]
        }
        VanillaBerExtendedState::EndGateway { .. } => vec![
            S::new(BER_MAT_END_GATEWAY_CUBE as u16, R::EndPortal),
            S::new(BER_MAT_END_GATEWAY_BEAM as u16, R::EndGatewayBeam),
        ],
    }
}
/// Pack `0..=1` rgb into the [`BER_PACKED_RGB_FLAG`] lane so a per-quad
/// colour survives a material resolving pass unchanged.
pub fn ber_packed_rgb(rgb: [f32; 3]) -> i32 {
    let [r, g, b] = rgb.map(|v| (ber_unit(v) * 255.0).round() as i32);
    BER_PACKED_RGB_FLAG | (r << 16) | (g << 8) | b
}
/// `BeaconRenderer.MAX_RENDER_Y` (`ggv.b: sipush 1024`): the height the
/// renderer substitutes for the last beam section, so the top of the column is
/// the world ceiling rather than the section's own stained-glass level.
pub const MAX_RENDER_Y: i32 = 1024;
/// Upper bound on [`BeamSection`]s. `BeaconBlockEntity` rebuilds its
/// `beamSections` list in a `bipush 10` scan (`dqc.updateBeamSections`), which
/// caps the number of stained-glass layers that can contribute a section.
pub const MAX_BEACON_BEAM_SECTIONS: usize = 10;
/// Cross-section half-width of the inner beam (`renderBeaconBeam`'s
/// `beamRadius` argument, `0.2F`).
pub const BEACON_BEAM_RADIUS: f32 = 0.2;
/// Cross-section half-width of the outer glow (`glowRadius`, `0.25F`).
pub const BEACON_GLOW_RADIUS: f32 = 0.25;
/// One `BeaconRenderer.BeamSection` (`dqc$a`): a coloured slice of the column.
/// `height` is in blocks and may be negative, which Vanilla uses to flip the
/// beam's texture scroll direction.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BeamSection {
    pub height: i32,
    pub rgb: [f32; 3],
}
impl BeamSection {
    pub fn new(height: i32, rgb: [f32; 3]) -> Self {
        Self { height, rgb }
    }
}
/// Vanilla beam rotation for a running clock: `renderBeaconBeam` drives
/// `Axis.YP.rotationDegrees(f * 2.25F - 45.0F)` with `f` the wrapped tick
/// counter, so the column turns 2.25 degrees per tick from a `-45` offset.
/// Feed the result to [`build_beacon_beam_sections`].
pub fn beacon_beam_yaw(game_time: i64, partial_tick: f32) -> f32 {
    let f = (game_time.rem_euclid(40)) as f32 + partial_tick;
    (f * 2.25 - 45.0).to_radians()
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BerChestKind {
    #[default]
    Normal,
    Trapped,
    Ender,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BerDyeColor {
    White,
    Orange,
    Magenta,
    LightBlue,
    Yellow,
    Lime,
    Pink,
    Gray,
    LightGray,
    Cyan,
    Purple,
    Blue,
    Brown,
    Green,
    #[default]
    Red,
    Black,
}
impl BerDyeColor {
    pub const ALL: [Self; 16] = [
        Self::White, Self::Orange, Self::Magenta, Self::LightBlue,
        Self::Yellow, Self::Lime, Self::Pink, Self::Gray,
        Self::LightGray, Self::Cyan, Self::Purple, Self::Blue,
        Self::Brown, Self::Green, Self::Red, Self::Black,
    ];
    pub const fn tint_index(self) -> i32 {
        100 + self as i32
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BerBellMount {
    #[default]
    Floor,
    Wall,
    Ceiling,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BerSkullKind {
    Player,
    #[default]
    Skeleton,
    WitherSkeleton,
    Zombie,
    Creeper,
    Piglin,
    EnderDragon,
}
/// Full-fidelity state for the extended BER catalogue. Angles are radians
/// except chest `lid_open`, which is the vanilla zero-to-one hinge progress
/// rendered over the full 0..90 degree range.
#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum VanillaBerExtendedState {
    Chest { lid_open: f32, double: bool, facing: VanillaBerFacing, chest: BerChestKind },
    ShulkerBox { open_progress: f32, facing: VanillaBerFacing, dye: BerDyeColor },
    Bed { is_head: bool, facing: VanillaBerFacing, dye: BerDyeColor },
    Sign { wall: bool, hanging: bool, glowing: bool, facing_yaw: f32 },
    /// `SignRenderer.renderSignText` (`ghn`/`ghj`): the wooden sign body of
    /// [`Self::Sign`] plus the front/back text carrier quads. `dye` carries
    /// the text colour; `glowing` selects the fullbright material lane.
    /// `front_lines`/`back_lines` are the 0..=4 line counts used to size the
    /// carrier quads — glyph metrics come from [`sign_text_metrics`].
    SignText {
        wall: bool,
        hanging: bool,
        glowing: bool,
        facing_yaw: f32,
        dye: BerDyeColor,
        front_lines: u8,
        back_lines: u8,
    },
    /// Dedicated `HangingSignRenderer` (`ghj`) state: `14×10×2` wooden board
    /// suspended by parallel ceiling chains (`wall == false, attached == false`),
    /// converging V-chains (`wall == false, attached == true`), or a horizontal
    /// wall crossbar plank + short chains (`wall == true`).
    HangingSign {
        wall: bool,
        attached: bool,
        glowing: bool,
        facing_yaw: f32,
        dye: BerDyeColor,
        front_lines: u8,
        back_lines: u8,
    },
    Banner { wall: bool, sway_rad: f32, facing_yaw: f32, dye: BerDyeColor },
    /// `BannerRenderer.renderPatterns`: the base flag plus the parsed pattern
    /// layering list in application order, carried inline so the enum stays
    /// `Copy` for existing callers.
    BannerPatterns { wall: bool, sway_rad: f32, facing_yaw: f32, dye: BerDyeColor, patterns: BannerPatternSet },
    Bell { mount: BerBellMount, facing: VanillaBerFacing, swing_rad: f32 },
    EnchantingTable { facing_yaw: f32, book_yaw_rad: f32, page_open: f32 },
    /// Live `EnchantingTableBlockEntity.bookAnimationTick` frame sample.
    EnchantingTableBook { facing_yaw: f32, book_yaw_rad: f32, time_ticks: f32, page_open: f32, flip_page1: f32, flip_page2: f32, bob_y: f32 },
    /// The single-section beacon beam. `beam_height` is the section the block
    /// entity reports, but `render` substitutes [`MAX_RENDER_Y`] for the last
    /// section, so a lone section always reaches `MAX_RENDER_Y`: the field only
    /// gates whether a beam is drawn. Use [`Self::BeaconSections`] for the
    /// stained-glass segments whose heights are visible.
    Beacon { beam_height: f32, active: bool, rgb: [f32; 3], beam_yaw: f32 },
    /// The full `BeaconRenderer.render` beam: one coloured segment per
    /// [`BeamSection`], laid out from the block's own y by accumulating the
    /// section heights in order. `count` bounds the live prefix of `sections`;
    /// a zero count draws no beam, which is what an empty `beamSections` list
    /// means.
    BeaconSections {
        sections: [BeamSection; MAX_BEACON_BEAM_SECTIONS],
        count: u8,
        beam_yaw: f32,
    },
    Conduit { cage_yaw_rad: f32, eye_open: f32 },
    /// The campfire's block-state default `facing=north`, which is what a
    /// caller without the `FACING` property can express. Use
    /// [`Self::CampfireFacing`] whenever the property is known: the four item
    /// slots are rotated by `(facing + slot) % 4`.
    Campfire { lit: bool, item_count: u8, soul: bool },
    CampfireFacing { lit: bool, item_count: u8, soul: bool, facing: VanillaBerFacing },
    Lectern { has_book: bool, facing: VanillaBerFacing },
    DecoratedPot { facing: VanillaBerFacing, wobble: f32, sherds: [u8; 4] },
    BrushableSand { dusted: u8, item_id: u16, facing: VanillaBerFacing },
    BrushableGravel { dusted: u8, item_id: u16, facing: VanillaBerFacing },
    TrialSpawner { spin_rad: f32, active: bool, ominous: bool, mob_scale: f32 },
    Vault { spin_rad: f32, active: bool, ominous: bool },
    MovingPiston { facing: VanillaBerFacing, sticky: bool, extension_progress: f32 },
    /// `PistonMovingBlockEntity` + `PistonHeadRenderer` (`dsy`/`ghl`): the
    /// moving head and arm at the bytecode-interpolated travel offset.
    /// `progress` is the already frame-interpolated `dsy.a(partialTick)`
    /// value (`Mth.lerp(partial, progressO, progress)` clamped to `<= 1.0`);
    /// the facing offset is `step * (extending ? progress - 1 : 1 - progress)`
    /// per `dsy.e(F)`. `short_arm` carries `PistonHeadBlock.SHORT`.
    MovingPistonHead {
        facing: VanillaBerFacing,
        progress: f32,
        extending: bool,
        short_arm: bool,
        sticky: bool,
    },
    Skull { skull: BerSkullKind, wall: bool, yaw_deg: f32, jaw_open: f32 },
    ItemFrame { facing: VanillaBerFacing, glow: bool, rotation: u8 },
    BrewingStand { bottle_mask: u8 },
    /// The end-portal star surface. Vanilla's `TheEndPortalRenderer` draws
    /// one full-block quad from the level's end-sky layer; the block carries
    /// no animation state of its own.
    EndPortal,
    /// The end-gateway cube. `spin_rad` is driven by the block entity's
    /// `age` field and `active` gates the beam column Vanilla only renders
    /// while the gateway is teleporting.
    EndGateway { spin_rad: f32, active: bool },
}
impl VanillaBerExtendedState {
    pub fn kind(&self) -> VanillaBerExtendedKind {
        match self {
            Self::Chest { .. } => VanillaBerExtendedKind::Chest,
            Self::ShulkerBox { .. } => VanillaBerExtendedKind::ShulkerBox,
            Self::Bed { .. } => VanillaBerExtendedKind::Bed,
            Self::Sign { .. } | Self::SignText { .. } | Self::HangingSign { .. } => {
                VanillaBerExtendedKind::Sign
            }
            Self::Banner { .. } | Self::BannerPatterns { .. } => VanillaBerExtendedKind::Banner,
            Self::Bell { .. } => VanillaBerExtendedKind::Bell,
            Self::EnchantingTable { .. } | Self::EnchantingTableBook { .. } => VanillaBerExtendedKind::EnchantingTable,
            Self::Beacon { .. } => VanillaBerExtendedKind::Beacon,
            Self::BeaconSections { .. } => VanillaBerExtendedKind::Beacon,
            Self::Conduit { .. } => VanillaBerExtendedKind::Conduit,
            Self::Campfire { .. } => VanillaBerExtendedKind::Campfire,
            Self::CampfireFacing { .. } => VanillaBerExtendedKind::Campfire,
            Self::Lectern { .. } => VanillaBerExtendedKind::Lectern,
            Self::DecoratedPot { .. } => VanillaBerExtendedKind::DecoratedPot,
            Self::BrushableSand { .. } => VanillaBerExtendedKind::BrushableSand,
            Self::BrushableGravel { .. } => VanillaBerExtendedKind::BrushableGravel,
            Self::TrialSpawner { .. } => VanillaBerExtendedKind::TrialSpawner,
            Self::Vault { .. } => VanillaBerExtendedKind::Vault,
            Self::MovingPiston { .. } | Self::MovingPistonHead { .. } => VanillaBerExtendedKind::MovingPiston,
            Self::Skull { .. } => VanillaBerExtendedKind::Skull,
            Self::ItemFrame { .. } => VanillaBerExtendedKind::ItemFrame,
            Self::BrewingStand { .. } => VanillaBerExtendedKind::BrewingStand,
            Self::EndPortal => VanillaBerExtendedKind::EndPortal,
            Self::EndGateway { .. } => VanillaBerExtendedKind::EndGateway,
        }
    }
}
impl From<VanillaBerKind> for VanillaBerExtendedKind {
    fn from(kind: VanillaBerKind) -> Self {
        match kind {
            VanillaBerKind::Chest => Self::Chest,
            VanillaBerKind::Sign => Self::Sign,
            VanillaBerKind::Banner => Self::Banner,
            VanillaBerKind::Beacon => Self::Beacon,
            VanillaBerKind::Bed => Self::Bed,
            VanillaBerKind::Skull => Self::Skull,
            VanillaBerKind::ItemFrame => Self::ItemFrame,
            VanillaBerKind::Campfire => Self::Campfire,
            VanillaBerKind::BrewingStand => Self::BrewingStand,
            VanillaBerKind::Lectern => Self::Lectern,
            VanillaBerKind::DecoratedPot => Self::DecoratedPot,
            VanillaBerKind::ShulkerBox => Self::ShulkerBox,
        }
    }
}
impl From<VanillaBerState> for VanillaBerExtendedState {
    fn from(state: VanillaBerState) -> Self {
        match state {
            VanillaBerState::Chest { lid_open, double, facing } => Self::Chest { lid_open, double, facing, chest: BerChestKind::Normal },
            VanillaBerState::Sign { wall, hanging, glowing, facing_yaw } => Self::Sign { wall, hanging, glowing, facing_yaw },
            VanillaBerState::Banner { wall, sway_rad, facing_yaw } => Self::Banner { wall, sway_rad, facing_yaw, dye: BerDyeColor::Red },
            VanillaBerState::Beacon { beam_height, active, rgb } => Self::Beacon { beam_height, active, rgb, beam_yaw: 0.0 },
            VanillaBerState::Bed { is_head, facing } => Self::Bed { is_head, facing, dye: BerDyeColor::Red },
            VanillaBerState::Skull { wall, yaw_deg } => Self::Skull { skull: BerSkullKind::Skeleton, wall, yaw_deg, jaw_open: 0.0 },
            VanillaBerState::ItemFrame { facing, glow, rotation } => Self::ItemFrame { facing, glow, rotation },
            VanillaBerState::Campfire { lit, item_count } => Self::Campfire { lit, item_count, soul: false },
            VanillaBerState::BrewingStand { bottle_mask } => Self::BrewingStand { bottle_mask },
            VanillaBerState::Lectern { has_book, facing } => Self::Lectern { has_book, facing },
            VanillaBerState::DecoratedPot { facing, wobble } => Self::DecoratedPot { facing, wobble, sherds: [0; 4] },
            VanillaBerState::ShulkerBox { open_progress, facing } => Self::ShulkerBox { open_progress, facing, dye: BerDyeColor::Purple },
        }
    }
}
/// Vanilla sign text-board metrics from `SignRenderer.renderSignText`
/// (`ghn` for standing/wall signs, `ghj` for hanging signs).
///
/// Font pixels convert to blocks at `0.015625 * c()` — `c()` is `2/3` for
/// `ghn` and `0.9` for `ghj` — and the wooden board model itself is drawn at
/// scale `b()` (`2/3` / `1.0`). `plane_offset` is the `exc(0, -0.32, 0.073)`
/// translation `a(pose, front, offset)` applies between the board pose and
/// the per-side text scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SignTextMetrics {
    /// Vertical advance per text line in font pixels (`lineHeight`).
    pub line_height_px: f32,
    /// Vanilla per-line width budget in font pixels.
    pub max_width_px: f32,
    /// Font pixel → block scale, `0.015625 * c()`.
    pub px_to_block: f32,
    /// Board model scale `b()`.
    pub board_scale: f32,
    /// Text-plane offset `exc(0, -0.32, 0.073)` in the posed board frame.
    pub plane_offset: [f32; 3],
}
/// [`SignTextMetrics`] for the standing/wall (`hanging == false`) or hanging
/// (`hanging == true`) sign text board.
pub fn sign_text_metrics(hanging: bool) -> SignTextMetrics {
    if hanging {
        SignTextMetrics {
            line_height_px: 9.0,
            max_width_px: 60.0,
            px_to_block: 0.015625 * 0.9,
            board_scale: 1.0,
            plane_offset: [0.0, -0.32, 0.073],
        }
    } else {
        SignTextMetrics {
            line_height_px: 10.0,
            max_width_px: 90.0,
            px_to_block: 0.015625 * (2.0 / 3.0),
            board_scale: 2.0 / 3.0,
            plane_offset: [0.0, -0.32, 0.073],
        }
    }
}
/// `PistonMovingBlockEntity.b/c/d(F)` (`dsy`): the moving head's offset from
/// the block-entity origin along `facing`, in block units.
///
/// `progress` is the frame-interpolated `dsy.a(partialTick)` result
/// (`Mth.lerp(partial, progressO, progress)`; the bytecode clamps only the
/// upper bound at `1.0`, so values below `0` are preserved). `dsy.e(F)`
/// returns `progress - 1` while `extending` and `1 - progress` while
/// retracting, multiplied by the facing step vector.
pub fn moving_piston_offset_blocks(
    facing: VanillaBerFacing,
    progress: f32,
    extending: bool,
) -> [f32; 3] {
    let p = if progress.is_finite() {
        progress.min(1.0)
    } else {
        0.0
    };
    let travel = if extending { p - 1.0 } else { 1.0 - p };
    let step = match facing {
        VanillaBerFacing::North => [0.0, 0.0, -1.0],
        VanillaBerFacing::South => [0.0, 0.0, 1.0],
        VanillaBerFacing::East => [1.0, 0.0, 0.0],
        VanillaBerFacing::West => [-1.0, 0.0, 0.0],
        VanillaBerFacing::Up => [0.0, 1.0, 0.0],
        VanillaBerFacing::Down => [0.0, -1.0, 0.0],
    };
    step.map(|v| v * travel)
}
/// Type-erased input accepted by the compatibility-preserving generic
/// [`build_ber_mesh`]. Legacy pairs continue through the legacy mesh builder;
/// extended pairs use the full 1.21.1 catalogue; overlay pairs reach the
/// renderers that draw no block model ([`VanillaBerOverlayKind`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VanillaBerKindInput {
    Legacy(VanillaBerKind),
    Extended(VanillaBerExtendedKind),
    Overlay(VanillaBerOverlayKind),
}
#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum VanillaBerStateInput {
    Legacy(VanillaBerState),
    Extended(VanillaBerExtendedState),
    Overlay(VanillaBerOverlayState),
}
pub trait IntoVanillaBerKindInput {
    fn into_ber_kind_input(self) -> VanillaBerKindInput;
}
impl IntoVanillaBerKindInput for VanillaBerKind {
    fn into_ber_kind_input(self) -> VanillaBerKindInput { VanillaBerKindInput::Legacy(self) }
}
impl IntoVanillaBerKindInput for VanillaBerExtendedKind {
    fn into_ber_kind_input(self) -> VanillaBerKindInput { VanillaBerKindInput::Extended(self) }
}
impl IntoVanillaBerKindInput for VanillaBerOverlayKind {
    fn into_ber_kind_input(self) -> VanillaBerKindInput { VanillaBerKindInput::Overlay(self) }
}
pub trait IntoVanillaBerStateInput {
    fn into_ber_state_input(self) -> VanillaBerStateInput;
}
impl IntoVanillaBerStateInput for VanillaBerState {
    fn into_ber_state_input(self) -> VanillaBerStateInput { VanillaBerStateInput::Legacy(self) }
}
impl IntoVanillaBerStateInput for VanillaBerExtendedState {
    fn into_ber_state_input(self) -> VanillaBerStateInput { VanillaBerStateInput::Extended(self) }
}
impl IntoVanillaBerStateInput for VanillaBerOverlayState {
    fn into_ber_state_input(self) -> VanillaBerStateInput { VanillaBerStateInput::Overlay(self) }
}
/// Backwards-compatible BER mesh constructor. Existing calls using
/// [`VanillaBerKind`]/[`VanillaBerState`] compile and keep bit-identical
/// legacy geometry; new calls may pass [`VanillaBerExtendedKind`] and
/// [`VanillaBerExtendedState`] to reach the complete 1.21.1 catalogue, or
/// [`VanillaBerOverlayKind`] and [`VanillaBerOverlayState`] for the two
/// renderers that draw no block model.
pub fn build_ber_mesh<K, S>(kind: K, state: S) -> ExtrudedMesh
where
    K: IntoVanillaBerKindInput,
    S: IntoVanillaBerStateInput,
{
    match (kind.into_ber_kind_input(), state.into_ber_state_input()) {
        (VanillaBerKindInput::Legacy(k), VanillaBerStateInput::Legacy(s)) => build_legacy_ber_mesh(k, s),
        (VanillaBerKindInput::Extended(k), VanillaBerStateInput::Extended(s)) => build_extended_ber_mesh(k, s),
        (VanillaBerKindInput::Overlay(k), VanillaBerStateInput::Overlay(s)) => build_overlay_ber_mesh(k, s),
        _ => ExtrudedMesh::new(),
    }
}
fn ber_rotate_z(mesh: &mut ExtrudedMesh, angle: f32, pivot: [f32; 3]) {
    let (s, c) = angle.sin_cos();
    mesh.affine([[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]], pivot, pivot);
}
/// `PoseStack.mulPose(Axis.YP.rotationDegrees(a))` around the block-local
/// origin, which is where Vanilla's yaw sits before the block translate.
fn ber_rotate_y_origin(mesh: &mut ExtrudedMesh, angle: f32) {
    let (s, c) = angle.sin_cos();
    mesh.affine(
        [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]],
        [0.0; 3],
        [0.0; 3],
    );
}
/// `PoseStack.scale(x, y, z)` around the block-local origin. A negative factor
/// pair keeps the determinant positive, so winding and normals survive.
fn ber_scale(mesh: &mut ExtrudedMesh, scale: [f32; 3]) {
    mesh.affine(
        [
            [scale[0], 0.0, 0.0],
            [0.0, scale[1], 0.0],
            [0.0, 0.0, scale[2]],
        ],
        [0.0; 3],
        [0.0; 3],
    );
}
fn ber_part_y(mesh: &mut ExtrudedMesh, from: [f32; 3], to: [f32; 3], tint: i32, yaw: f32) {
    let mut part = ExtrudedMesh::new();
    ber_box(&mut part, from, to, tint);
    ber_rotate_y(&mut part, yaw);
    mesh.append(&part);
}
fn ber_part_x(mesh: &mut ExtrudedMesh, from: [f32; 3], to: [f32; 3], tint: i32, angle: f32, pivot: [f32; 3]) {
    let mut part = ExtrudedMesh::new();
    ber_box(&mut part, from, to, tint);
    ber_rotate_x(&mut part, angle, pivot);
    mesh.append(&part);
}
/// One of `renderBeaconBeam`'s corner-to-corner planes: the quad spans
/// `from`..`to` in the beam's own cross-section (relative to the column axis),
/// between `y0` and `y1`, with the column yaw baked into the corners.
#[allow(clippy::too_many_arguments)]
fn ber_beam_plane(
    mesh: &mut ExtrudedMesh,
    from: [f32; 2],
    to: [f32; 2],
    y0: f32,
    y1: f32,
    tint: i32,
    uv: [[f32; 2]; 4],
    (sin, cos): (f32, f32),
) {
    let rot = |c: [f32; 2]| [c[0] * cos + c[1] * sin, c[1] * cos - c[0] * sin];
    let a = rot(from);
    let b = rot(to);
    ber_face(
        mesh,
        [
            [0.5 + a[0], y1, 0.5 + a[1]],
            [0.5 + a[0], y0, 0.5 + a[1]],
            [0.5 + b[0], y0, 0.5 + b[1]],
            [0.5 + b[0], y1, 0.5 + b[1]],
        ],
        uv,
        tint,
    );
}
/// `BeaconRenderer.renderBeaconBeam` (`ggv.a(fbi,gez,akr,FFJIIIFF)V`) for one
/// section: the four inner planes at `beamRadius` plus the four glow planes at
/// `glowRadius`, both spanning `y_offset`..`y_offset + height`. Vanilla draws
/// each set as the same four-plane cross — two chords between neighbouring
/// corners plus the two full diagonals through the axis — so the column reads
/// as solid from any view direction without closing the tube. The glow keeps
/// the beam's own colour word because its alpha-32 fade is a
/// `RenderType.beaconBeam(..., true)` property, not a material.
fn ber_beacon_beam_section(
    mesh: &mut ExtrudedMesh,
    y_offset: i32,
    height: i32,
    rgb: [f32; 3],
    yaw: f32,
) {
    let (sin, cos) = yaw.sin_cos();
    let y0 = y_offset as f32;
    let y1 = y_offset.saturating_add(height) as f32;
    // `f` is the renderer's wrapped tick counter, recovered from the yaw it
    // produced (`f * 2.25 - 45`); `f1` flips the scroll for a negative height
    // and `f2 = frac(f1 * 0.2 - floor(f1 * 0.1))` is the texture offset.
    let f = (yaw.to_degrees() + 45.0) / 2.25;
    let f1 = if height < 0 { f } else { -f };
    let f2 = {
        let raw = f1 * 0.2 - (f1 * 0.1).floor();
        raw - raw.floor()
    };
    let bottom = -1.0 + f2;
    let tint = ber_packed_rgb(rgb);
    let glow_tint = beacon_beam_glow_tint(rgb);
    let r = BEACON_BEAM_RADIUS;
    let inner_top = height as f32 * (0.5 / r) + bottom;
    let uv_inner = [[1.0, inner_top], [1.0, bottom], [0.0, bottom], [0.0, inner_top]];
    for (from, to) in [
        ([0.0, r], [r, 0.0]),
        ([-r, 0.0], [0.0, -r]),
        ([r, 0.0], [-r, 0.0]),
        ([0.0, -r], [0.0, r]),
    ] {
        ber_beam_plane(mesh, from, to, y0, y1, tint, uv_inner, (sin, cos));
    }
    let g = BEACON_GLOW_RADIUS;
    let glow_top = height as f32 + bottom;
    let uv_glow = [[1.0, glow_top], [1.0, bottom], [0.0, bottom], [0.0, glow_top]];
    for (from, to) in [
        ([-g, -g], [g, -g]),
        ([-g, g], [g, g]),
        ([g, -g], [-g, g]),
        ([g, g], [-g, -g]),
    ] {
        ber_beam_plane(mesh, from, to, y0, y1, glow_tint, uv_glow, (sin, cos));
    }
}
/// `BeaconRenderer.render` (`ggv.a(dqc,FLfbi;Lgez;II)V`): walk the block
/// entity's `beamSections`, substituting [`MAX_RENDER_Y`] for the last
/// section's height and advancing the y offset by each section's own height —
/// the sign included, because `render` adds `beamSection.getHeight()` verbatim.
/// `beam_yaw` is the `Axis.YP.rotationDegrees` angle; pass
/// [`beacon_beam_yaw`] to drive it (and the texture scroll it encodes) from the
/// game clock.
pub fn build_beacon_beam_sections(sections: &[BeamSection], beam_yaw: f32) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    let yaw = ber_yaw(beam_yaw);
    let mut y_offset = 0i32;
    for (index, section) in sections.iter().copied().enumerate() {
        let height = if index + 1 == sections.len() {
            MAX_RENDER_Y
        } else {
            section.height
        };
        ber_beacon_beam_section(&mut mesh, y_offset, height, section.rgb, yaw);
        y_offset = y_offset.saturating_add(section.height);
    }
    mesh
}
/// `CampfireRenderer.render` (`ghe.a(dqn,FLfbi;Lgez;II)V`) item loop: each
/// cooked slot is the item model scaled by `0.375` and laid into the block by
/// `translate(0.5, 0.44921875, 0.5)`, `Ry(-(facing + slot).toYRot())`,
/// `Rx(90)`, `translate(-0.3125, -0.3125, 0)`. Slot `i` uses
/// `Direction.from2DDataValue((i + facing.get2DDataValue()) % 4)`.
fn ber_campfire_items(mesh: &mut ExtrudedMesh, facing: VanillaBerFacing, item_count: u8) {
    for slot in 0..usize::from(item_count.min(4)) {
        let direction = VanillaBerFacing::from_two_d_data_value(
            slot as i32 + facing.two_d_data_value(),
        );
        let mut item = ExtrudedMesh::new();
        // One flat item plate in unit item space (1 = 16 model units); the
        // plate centre sits on the slot anchor so the pose alone places it.
        ber_box(&mut item, [0.0, 0.0, -0.03125], [1.0, 1.0, 0.03125], 55 + slot as i32);
        ber_scale(&mut item, [0.375; 3]);
        item.translate([-0.3125, -0.3125, 0.0]);
        ber_rotate_x(&mut item, std::f32::consts::FRAC_PI_2, [0.0; 3]);
        ber_rotate_y_origin(&mut item, direction.yaw_rad());
        item.translate([0.5, 0.44921875, 0.5]);
        mesh.append(&item);
    }
}
fn ber_banner_mesh(
    mesh: &mut ExtrudedMesh,
    wall: bool,
    sway_rad: f32,
    facing_yaw: f32,
    dye: BerDyeColor,
    patterns: BannerPatternSet,
) {
    let mut banner = ExtrudedMesh::new();
    if !wall {
        ber_box(&mut banner, [-1.0, -30.0, -1.0], [1.0, 12.0, 1.0], 33);
    }
    ber_box(&mut banner, [-10.0, -32.0, -1.0], [10.0, -30.0, 1.0], 33);
    let mut flag = ExtrudedMesh::new();
    ber_box(&mut flag, [-10.0, 0.0, -2.0], [10.0, 40.0, -1.0], dye.tint_index());
    for (index, layer) in patterns.layers().iter().enumerate() {
        let depth = index as f32 * 0.01 + 0.005;
        let tint = layer.dye.tint_index();
        let uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let front_z = -2.0 - depth;
        let back_z = -1.0 + depth;
        ber_face(
            &mut flag,
            [[-10.0, 0.0, front_z], [10.0, 0.0, front_z], [10.0, 40.0, front_z], [-10.0, 40.0, front_z]],
            uv,
            tint,
        );
        ber_face(
            &mut flag,
            [[10.0, 0.0, back_z], [-10.0, 0.0, back_z], [-10.0, 40.0, back_z], [10.0, 40.0, back_z]],
            uv,
            tint,
        );
    }
    let sway = if sway_rad.is_finite() { sway_rad } else { 0.0 };
    ber_rotate_x(&mut flag, sway, [0.0; 3]);
    flag.translate([0.0, -32.0, 0.0]);
    banner.append(&flag);
    ber_scale(&mut banner, [1.0 / 24.0, -1.0 / 24.0, -1.0 / 24.0]);
    if wall {
        banner.translate([0.0, -0.3125, -0.4375]);
    }
    ber_rotate_y_origin(&mut banner, ber_yaw(facing_yaw));
    if wall {
        banner.translate([0.5, -1.0 / 6.0, 0.5]);
    } else {
        banner.translate([0.5, 0.5, 0.5]);
    }
    mesh.append(&banner);
}
#[allow(clippy::too_many_arguments)]
fn ber_enchanting_book(
    mesh: &mut ExtrudedMesh,
    facing_yaw: f32,
    book_yaw_rad: f32,
    time_ticks: f32,
    page_open: f32,
    flip_page1: f32,
    flip_page2: f32,
    bob_y: f32,
) {
    let open = ber_unit(page_open);
    let fold = book_page_fold(time_ticks, open);
    let page_x = fold.sin();
    let f1 = ber_unit(flip_page1);
    let f2 = ber_unit(flip_page2);
    let mut book = ExtrudedMesh::new();
    let mut part = |box_min: [f32; 3], box_max: [f32; 3], pivot: [f32; 3], y_rot: f32, tint: i32| {
        let mut mesh_part = ExtrudedMesh::new();
        ber_box(&mut mesh_part, box_min, box_max, tint);
        ber_rotate_y_origin(&mut mesh_part, y_rot);
        mesh_part.translate(pivot);
        book.append(&mesh_part);
    };
    part([-6.0, -5.0, -0.005], [6.0, 10.0, 0.005], [0.0, 0.0, -1.0], std::f32::consts::PI + fold, 42);
    part([0.0, -5.0, -0.005], [6.0, 10.0, 0.005], [0.0, 0.0, 1.0], -fold, 42);
    part([0.0, -4.0, -0.99], [5.0, 4.0, 0.01], [page_x, 0.0, 0.0], fold, 43);
    part([0.0, -4.0, -0.01], [5.0, 4.0, 0.99], [page_x, 0.0, 0.0], -fold, 43);
    part([0.0, -4.0, 0.0], [5.0, 4.0, 0.005], [page_x, 0.0, 0.0], fold - 2.0 * fold * f1, 43);
    part([0.0, -4.0, 0.0], [5.0, 4.0, 0.005], [page_x, 0.0, 0.0], fold - 2.0 * fold * f2, 43);
    ber_scale(&mut book, [1.0 / 16.0; 3]);
    ber_rotate_z(&mut book, 80.0_f32.to_radians(), [0.0; 3]);
    ber_rotate_y_origin(&mut book, if book_yaw_rad.is_finite() { -book_yaw_rad } else { 0.0 });
    book.translate([0.5, 0.75 + bob_y, 0.5]);
    mesh.append(&book);
    ber_rotate_y(mesh, ber_yaw(facing_yaw));
}
/// Build one full Vanilla 1.21.1 BER mesh in bounded, outward-CCW,
/// block-local coordinates; animated parts may extend outside the unit cube
/// exactly as vanilla BER models do. Tint indices encode logical materials: dye colors
/// are `100 + dye`, sherd slots `140 + side * 16 + sherd`, chest materials
/// 10/11/12, emissive cores use small positive ids.
pub fn build_extended_ber_mesh(kind: VanillaBerExtendedKind, state: VanillaBerExtendedState) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    if state.kind() != kind {
        return mesh;
    }
    match state {
        VanillaBerExtendedState::Chest { lid_open, double, facing, chest } => {
            let material = match chest { BerChestKind::Normal => 10, BerChestKind::Trapped => 11, BerChestKind::Ender => 12 };
            let inset = if double { 0.025 } else { 0.07 };
            let right = if double { 1.975 } else { 1.0 - inset };
            let center = if double { 1.0 } else { 0.5 };
            ber_box(&mut mesh, [inset, 0.05, 0.09], [right, 0.58, 0.91], material);
            let mut lid = ExtrudedMesh::new();
            ber_box(&mut lid, [inset, 0.58, 0.18], [right, 0.69, 0.78], material);
            ber_rotate_x(&mut lid, chest_lid_angle_rad(lid_open), [center, 0.58, 0.18]);
            mesh.append(&lid);
            let latch = match chest { BerChestKind::Trapped => 13, BerChestKind::Ender => 14, BerChestKind::Normal => 1 };
            ber_box(&mut mesh, [center - 0.04, 0.39, 0.91], [center + 0.04, 0.57, 0.96], latch);
            if double { ber_box(&mut mesh, [0.992, 0.06, 0.911], [1.008, 0.57, 0.921], latch); }
            ber_orient(&mut mesh, facing);
        }
        VanillaBerExtendedState::ShulkerBox { open_progress, facing, dye } => {
            let open = ber_unit(open_progress);
            let tint = dye.tint_index();
            ber_box(&mut mesh, [0.12, 0.08, 0.12], [0.88, 0.54, 0.88], tint);
            ber_box(&mut mesh, [0.18, 0.54, 0.18], [0.82, 0.58, 0.82], tint + 32);
            let mut lid = ExtrudedMesh::new();
            let lid_y = 1.5 - shulker_lid_y_blocks(open);
            ber_box(&mut lid, [0.10, 0.54 + lid_y, 0.10], [0.90, 0.76 + lid_y, 0.90], tint);
            ber_box(&mut lid, [0.46, 0.76 + lid_y, 0.18], [0.54, 0.80 + lid_y, 0.34], tint + 48);
            ber_rotate_y(&mut lid, shulker_lid_yaw_rad(open));
            mesh.append(&lid);
            ber_orient_shulker(&mut mesh, facing);
        }
        VanillaBerExtendedState::Bed { is_head, facing, dye } => {
            // `BedRenderer.renderPiece` (`ggw.a(fbi,gez,fyk,ji,gsq,IIZ)V`):
            //   translate(0.0F, 0.5625F, flag ? -1.0F : 0.0F)
            //   mulPose(Axis.XP.rotationDegrees(90.0F))
            //   translate(0.5F, 0.5F, 0.5F)
            //   mulPose(Axis.ZP.rotationDegrees(180.0F + facing.toYRot()))
            //   translate(-0.5F, -0.5F, -0.5F)
            // The model is the 6/16-thick slab Vanilla authored upright, so
            // that pose puts its top face at 9/16 and turns `facing` into the
            // -toYRot() yaw `ber_orient` applies. Head and foot differ by the
            // piece's leg placement: the head model carries its legs at the
            // head end (`bed/head` `left_leg`/`right_leg` at `z = 0`), the
            // foot model at the foot end (`z = -16`).
            ber_box(&mut mesh, [0.06, 0.1875, 0.03], [0.94, 0.375, 0.97], 20);
            ber_box(&mut mesh, [0.10, 0.375, 0.06], [0.90, 0.5625, 0.94], dye.tint_index());
            let legs_z = if is_head { 0.10 } else { 0.84 };
            for x in [0.16, 0.78] {
                ber_box(
                    &mut mesh,
                    [x, 0.0, legs_z],
                    [x + 0.06, 0.1875, legs_z + 0.06],
                    21,
                );
            }
            if is_head {
                ber_box(&mut mesh, [0.20, 0.5625, 0.10], [0.80, 0.625, 0.36], 22);
            }
            ber_orient(&mut mesh, facing);
        }
        VanillaBerExtendedState::Sign { wall, hanging, glowing, facing_yaw } => {
            if hanging {
                ber_hanging_sign_geometry(&mut mesh, wall, false, glowing);
            } else {
                ber_sign_body(&mut mesh, wall, false);
                let board = if glowing { 31 } else { 30 };
                ber_sign_board(&mut mesh, wall, board);
            }
            ber_rotate_y(&mut mesh, ber_yaw(facing_yaw));
        }
        VanillaBerExtendedState::SignText { wall, hanging, glowing, facing_yaw, dye, front_lines, back_lines } => {
            if hanging {
                ber_hanging_sign_geometry(&mut mesh, wall, false, glowing);
            } else {
                ber_sign_body(&mut mesh, wall, false);
                let board = if glowing { 31 } else { 30 };
                ber_sign_board(&mut mesh, wall, board);
            }
            ber_sign_text_boards(&mut mesh, hanging, wall, dye, front_lines, back_lines, glowing);
            ber_rotate_y(&mut mesh, ber_yaw(facing_yaw));
        }
        VanillaBerExtendedState::HangingSign {
            wall,
            attached,
            glowing,
            facing_yaw,
            dye,
            front_lines,
            back_lines,
        } => {
            ber_hanging_sign_geometry(&mut mesh, wall, attached, glowing);
            ber_sign_text_boards(&mut mesh, true, wall, dye, front_lines, back_lines, glowing);
            ber_rotate_y(&mut mesh, ber_yaw(facing_yaw));
        }
        VanillaBerExtendedState::Banner { wall, sway_rad, facing_yaw, dye } => {
            ber_banner_mesh(&mut mesh, wall, sway_rad, facing_yaw, dye, BannerPatternSet::default());
        }
        VanillaBerExtendedState::BannerPatterns { wall, sway_rad, facing_yaw, dye, patterns } => {
            ber_banner_mesh(&mut mesh, wall, sway_rad, facing_yaw, dye, patterns);
        }
        VanillaBerExtendedState::Bell { mount, facing, swing_rad } => {
            match mount {
                BerBellMount::Floor => {
                    ber_box(&mut mesh, [0.16, 0.05, 0.43], [0.84, 0.13, 0.57], 34);
                    ber_box(&mut mesh, [0.20, 0.13, 0.46], [0.28, 0.76, 0.54], 34);
                    ber_box(&mut mesh, [0.72, 0.13, 0.46], [0.80, 0.76, 0.54], 34);
                    ber_box(&mut mesh, [0.18, 0.72, 0.42], [0.82, 0.80, 0.58], 34);
                }
                BerBellMount::Wall => ber_box(&mut mesh, [0.28, 0.68, 0.16], [0.72, 0.80, 0.55], 34),
                BerBellMount::Ceiling => ber_box(&mut mesh, [0.24, 0.82, 0.42], [0.76, 0.94, 0.58], 34),
            }
            let mut bell = ExtrudedMesh::new();
            ber_box(&mut bell, [0.33, 0.34, 0.34], [0.67, 0.68, 0.66], 35);
            ber_box(&mut bell, [0.39, 0.24, 0.39], [0.61, 0.36, 0.61], 35);
            ber_box(&mut bell, [0.47, 0.18, 0.47], [0.53, 0.27, 0.53], 36);
            ber_rotate_z(&mut bell, ber_angle(swing_rad, 0.55), [0.5, 0.72, 0.5]);
            mesh.append(&bell);
            ber_orient(&mut mesh, facing);
        }
        VanillaBerExtendedState::EnchantingTable { facing_yaw, book_yaw_rad, page_open } => {
            ber_enchanting_book(&mut mesh, facing_yaw, book_yaw_rad, 0.0, page_open, 0.0, 0.0, 0.01);
        }
        VanillaBerExtendedState::EnchantingTableBook { facing_yaw, book_yaw_rad, time_ticks, page_open, flip_page1, flip_page2, bob_y } => {
            ber_enchanting_book(&mut mesh, facing_yaw, book_yaw_rad, time_ticks, page_open, flip_page1, flip_page2, bob_y);
        }
        VanillaBerExtendedState::Beacon { beam_height, active, rgb, beam_yaw } => {
            // `models/block/beacon.json` owns the obsidian base, the glass
            // column and the beacon cap. `BeaconRenderer.render` draws only
            // the beam, so this is the one-section case of the section list —
            // and `render` discards a lone section's own height in favour of
            // `MAX_RENDER_Y`, which is why `beam_height` only gates the beam
            // rather than sizing it.
            let height = if beam_height.is_nan() {
                0.0
            } else {
                beam_height.clamp(0.0, 384.0)
            };
            if active && height > 0.0 {
                mesh.append(&build_beacon_beam_sections(
                    &[BeamSection::new(height.round() as i32, rgb)],
                    beam_yaw,
                ));
            }
        }
        VanillaBerExtendedState::BeaconSections { sections, count, beam_yaw } => {
            let count = usize::from(count).min(MAX_BEACON_BEAM_SECTIONS);
            mesh.append(&build_beacon_beam_sections(&sections[..count], beam_yaw));
        }
        VanillaBerExtendedState::Conduit { cage_yaw_rad, eye_open } => {
            ber_box(&mut mesh, [0.36, 0.36, 0.36], [0.64, 0.64, 0.64], 47);
            let eye = ber_unit(eye_open);
            ber_box(&mut mesh, [0.43, 0.43 + 0.04 * eye, 0.43], [0.57, 0.57 + 0.04 * eye, 0.57], 48);
            let yaw = ber_yaw(cage_yaw_rad);
            for offset in [0.0, std::f32::consts::FRAC_PI_2] {
                ber_part_y(&mut mesh, [0.20, 0.47, 0.47], [0.80, 0.53, 0.53], 49, yaw + offset);
                ber_part_y(&mut mesh, [0.47, 0.20, 0.47], [0.53, 0.80, 0.53], 49, yaw + offset);
                ber_part_y(&mut mesh, [0.47, 0.47, 0.20], [0.53, 0.53, 0.80], 49, yaw + offset);
            }
        }
        VanillaBerExtendedState::Campfire { item_count, .. } => {
            // `models/block/template_campfire.json` owns the four logs, the
            // ash base and the flame quad; a soul campfire is that same model
            // with `fire`/`lit_log` swapped for `soul_fire`/`soul_lit_log`,
            // not a renderer branch. `CampfireRenderer.render` walks `Items`
            // and draws the occupied slots. This form carries no `FACING`, so
            // it uses the block state's `facing=north` default.
            ber_campfire_items(&mut mesh, VanillaBerFacing::North, item_count);
        }
        VanillaBerExtendedState::CampfireFacing { item_count, facing, .. } => {
            ber_campfire_items(&mut mesh, facing, item_count);
        }
        VanillaBerExtendedState::Lectern { has_book, facing } => {
            // `LecternRenderer.render` (`ghk.a(drk,FLfbi;Lgez;II)V`) returns
            // at its `dkj.d` (`HAS_BOOK`) read when the lectern is empty, and
            // the only thing it draws is the book model; the base, column and
            // desk are `models/block/lectern.json`, already baked per state.
            // The pose is
            //   translate(0.5F, 1.0625F, 0.5F)
            //   mulPose(Axis.YP.rotationDegrees(-FACING.getClockWise().toYRot()))
            //   mulPose(Axis.ZP.rotationDegrees(67.5F))
            //   translate(0.0F, -0.125F, 0.0F)
            if !has_book {
                return mesh;
            }
            let mut book = ExtrudedMesh::new();
            // `LecternBookModel.createBodyLayer` (`fus.a()`): two lids at
            // `z = -1`/`+1`, the `seam` spine (a `z`-extruded box rotated 90
            // degrees about Y) and the two page blocks, all in model units.
            ber_box(&mut book, [-6.0, -5.0, -1.005], [0.0, 5.0, -0.995], 62);
            ber_box(&mut book, [0.0, -5.0, 0.995], [6.0, 5.0, 1.005], 62);
            ber_box(&mut book, [-0.005, -5.0, -1.0], [0.005, 5.0, 1.0], 63);
            ber_box(&mut book, [0.0, -4.0, -0.99], [5.0, 4.0, 0.01], 62);
            ber_box(&mut book, [0.0, -4.0, -0.01], [5.0, 4.0, 0.99], 62);
            ber_scale(&mut book, [1.0 / 16.0; 3]);
            book.translate([0.0, -0.125, 0.0]);
            ber_rotate_z(&mut book, 67.5_f32.to_radians(), [0.0; 3]);
            ber_rotate_y_origin(&mut book, -facing.get_clock_wise().to_y_rot().to_radians());
            book.translate([0.5, 1.0625, 0.5]);
            mesh.append(&book);
        }
        VanillaBerExtendedState::DecoratedPot { facing, wobble, sherds } => {
            ber_box(&mut mesh, [0.30, 0.05, 0.30], [0.70, 0.15, 0.70], 64);
            ber_box(&mut mesh, [0.22, 0.15, 0.22], [0.78, 0.75, 0.78], 65);
            for (side, sherd) in sherds.iter().copied().enumerate() {
                let tint = 140 + side as i32 * 16 + i32::from(sherd.min(15));
                match side {
                    0 => ber_box(&mut mesh, [0.24, 0.24, 0.775], [0.76, 0.66, 0.795], tint),
                    1 => ber_box(&mut mesh, [0.24, 0.24, 0.205], [0.76, 0.66, 0.225], tint),
                    2 => ber_box(&mut mesh, [0.775, 0.24, 0.24], [0.795, 0.66, 0.76], tint),
                    _ => ber_box(&mut mesh, [0.205, 0.24, 0.24], [0.225, 0.66, 0.76], tint),
                }
            }
            ber_box(&mut mesh, [0.28, 0.75, 0.28], [0.72, 0.85, 0.72], 64);
            ber_box(&mut mesh, [0.32, 0.85, 0.32], [0.68, 0.89, 0.68], 66);
            ber_rotate_x(&mut mesh, ber_angle(wobble, 0.1), [0.5, 0.1, 0.5]);
            ber_orient(&mut mesh, facing);
        }
        VanillaBerExtendedState::BrushableSand { dusted, item_id, facing } | VanillaBerExtendedState::BrushableGravel { dusted, item_id, facing } => {
            let gravel = matches!(state, VanillaBerExtendedState::BrushableGravel { .. });
            let base = if gravel { 70 } else { 71 };
            ber_box(&mut mesh, [0.02, 0.02, 0.02], [0.98, 0.98, 0.98], base);
            let stage = dusted.min(3);
            let protrude = f32::from(stage) / 3.0;
            if stage > 0 {
                let item_tint = 72 + i32::from(item_id.min(15));
                ber_box(&mut mesh, [0.42, 0.96, 0.42], [0.58, 0.99 + 0.20 * protrude, 0.58], item_tint);
                for layer in 0..stage {
                    let y = 0.88 - f32::from(layer) * 0.08;
                    ber_box(&mut mesh, [0.30, y, 0.30], [0.70, y + 0.035, 0.70], base + 2);
                }
            }
            ber_orient(&mut mesh, facing);
        }
        VanillaBerExtendedState::TrialSpawner { spin_rad, active, ominous, mob_scale } => {
            let glow = if ominous { 82 } else { 81 };
            ber_box(&mut mesh, [0.16, 0.08, 0.16], [0.84, 0.16, 0.84], 80);
            for x in [0.18, 0.76] {
                for z in [0.18, 0.76] {
                    ber_box(&mut mesh, [x, 0.16, z], [x + 0.06, 0.84, z + 0.06], 80);
                }
            }
            for y in [0.20, 0.76] {
                ber_box(&mut mesh, [0.18, y, 0.18], [0.84, y + 0.05, 0.24], 80);
                ber_box(&mut mesh, [0.18, y, 0.76], [0.84, y + 0.05, 0.82], 80);
                ber_box(&mut mesh, [0.18, y, 0.18], [0.24, y + 0.05, 0.82], 80);
                ber_box(&mut mesh, [0.76, y, 0.18], [0.82, y + 0.05, 0.82], 80);
            }
            if active {
                let scale = ber_unit(mob_scale).max(0.15) * 0.28;
                ber_part_y(&mut mesh, [0.5 - scale, 0.34, 0.5 - scale], [0.5 + scale, 0.34 + scale * 1.5, 0.5 + scale * 0.58], glow, ber_yaw(spin_rad));
            }
        }
        VanillaBerExtendedState::Vault { spin_rad, active, ominous } => {
            ber_box(&mut mesh, [0.12, 0.06, 0.12], [0.88, 0.86, 0.88], 84);
            ber_box(&mut mesh, [0.20, 0.14, 0.86], [0.80, 0.72, 0.91], 85);
            ber_box(&mut mesh, [0.42, 0.36, 0.91], [0.58, 0.55, 0.96], if ominous { 87 } else { 86 });
            if active {
                ber_part_y(&mut mesh, [0.35, 0.33, 0.41], [0.65, 0.57, 0.59], if ominous { 87 } else { 86 }, ber_yaw(spin_rad));
            }
        }
        VanillaBerExtendedState::MovingPiston { facing, sticky, extension_progress } => {
            let ext = ber_unit(extension_progress);
            ber_box(&mut mesh, [0.10, 0.10, 0.10], [0.90, 0.90, 0.24], 90);
            ber_box(&mut mesh, [0.34, 0.34, 0.24], [0.66, 0.66, 0.34 + 0.55 * ext], 91);
            let head_z = 0.34 + 0.55 * ext;
            ber_box(&mut mesh, [0.08, 0.08, head_z], [0.92, 0.92, head_z + 0.16], if sticky { 93 } else { 92 });
            ber_orient(&mut mesh, facing);
        }
        VanillaBerExtendedState::MovingPistonHead { facing, progress, extending, short_arm, sticky } => {
            // `dsy.a(F)/b(F)/c(F)/d(F)` + `ghl.a(dsy,...)`: the head and arm
            // ride the interpolated `step * e(progress)` offset along facing.
            // Geometry is authored in facing-local space (+z = facing) and
            // shifted by that travel before `ber_orient` turns it; the
            // facing-local travel is the South-axis component of
            // [`moving_piston_offset_blocks`].
            let plate_z = moving_piston_offset_blocks(VanillaBerFacing::South, progress, extending)[2];
            let mut head = ExtrudedMesh::new();
            // Head plate: 0.84 x 0.84 x 0.16 slab plus a rear arm reaching
            // back toward the piston body; `short_arm` shortens the arm.
            let arm_len = if short_arm { 0.20 } else { 0.50 };
            ber_box(&mut head, [0.34, 0.34, plate_z - arm_len], [0.66, 0.66, plate_z], if sticky { 93 } else { 92 });
            ber_box(&mut head, [0.08, 0.08, plate_z], [0.92, 0.92, plate_z + 0.16], 91);
            ber_box(&mut head, [0.42, 0.42, plate_z + 0.16], [0.58, 0.58, plate_z + 0.20], 90);
            mesh.append(&head);
            ber_orient(&mut mesh, facing);
        }
        VanillaBerExtendedState::Skull { skull, wall, yaw_deg, jaw_open } => {
            let base = match skull { BerSkullKind::Player => 94, BerSkullKind::Skeleton => 95, BerSkullKind::WitherSkeleton => 96, BerSkullKind::Zombie => 97, BerSkullKind::Creeper => 98, BerSkullKind::Piglin => 99, BerSkullKind::EnderDragon => 100 };
            ber_box(&mut mesh, [-0.25, -0.5, -0.25], [0.25, 0.0, 0.25], base);
            for x in [-0.15, 0.09] { ber_box(&mut mesh, [x, -0.35, -0.25], [x + 0.06, -0.28, -0.23], 101); }
            ber_box(&mut mesh, [-0.08, -0.24, -0.25], [0.08, -0.17, -0.23], 101);
            if matches!(skull, BerSkullKind::EnderDragon) {
                let jaw = ber_unit(jaw_open) * 0.16;
                ber_part_x(&mut mesh, [-0.22, -0.42 + jaw, -0.02], [0.22, -0.34 + jaw, 0.25], base, 0.25 * ber_unit(jaw_open), [0.0, -0.42, -0.02]);
                ber_box(&mut mesh, [-0.30, -0.34, -0.14], [-0.19, -0.22, -0.02], base);
                ber_box(&mut mesh, [0.19, -0.34, -0.14], [0.30, -0.22, -0.02], base);
            } else if matches!(skull, BerSkullKind::Piglin) {
                ber_box(&mut mesh, [-0.32, -0.40, -0.16], [-0.22, -0.25, 0.05], base);
                ber_box(&mut mesh, [0.22, -0.40, -0.16], [0.32, -0.25, 0.05], base);
            }
            if wall { ber_box(&mut mesh, [-0.06, -0.25, 0.17], [0.06, -0.13, 0.25], 102); } else { ber_box(&mut mesh, [-0.09, -0.08, -0.09], [0.09, 0.0, 0.09], 102); }
            ber_rotate_y_origin(&mut mesh, ber_yaw(yaw_deg.to_radians()));
            ber_scale(&mut mesh, [-1.0, -1.0, 1.0]);
            mesh.translate(crate::ber_vanilla_parity::skull_wall_translation(wall, yaw_deg));
        }
        VanillaBerExtendedState::ItemFrame { facing, glow, rotation } => {
            let tint = if glow { 111 } else { 110 };
            ber_box(&mut mesh, [0.22, 0.22, 0.88], [0.78, 0.78, 0.91], tint);
            ber_box(&mut mesh, [0.18, 0.18, 0.87], [0.82, 0.25, 0.94], 112);
            ber_box(&mut mesh, [0.18, 0.75, 0.87], [0.82, 0.82, 0.94], 112);
            ber_box(&mut mesh, [0.18, 0.25, 0.87], [0.25, 0.75, 0.94], 112);
            ber_box(&mut mesh, [0.75, 0.25, 0.87], [0.82, 0.75, 0.94], 112);
            let mut needle = ExtrudedMesh::new();
            ber_box(&mut needle, [0.48, 0.49, 0.94], [0.52, 0.73, 0.955], 113);
            let angle = f32::from(rotation % 8) * std::f32::consts::FRAC_PI_4;
            let (sn, cs) = angle.sin_cos();
            needle.affine([[cs, -sn, 0.0], [sn, cs, 0.0], [0.0, 0.0, 1.0]], [0.5, 0.5, 0.5], [0.5, 0.5, 0.5]);
            mesh.append(&needle);
            ber_orient(&mut mesh, facing);
        }
        VanillaBerExtendedState::EndPortal => {
            // `TheEndPortalRenderer` draws one full-block quad from the
            // end-sky layer, inside the block volume.
            ber_face(
                &mut mesh,
                [
                    [0.0, 0.5, 0.0],
                    [1.0, 0.5, 0.0],
                    [1.0, 0.5, 1.0],
                    [0.0, 0.5, 1.0],
                ],
                [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
                BER_MAT_END_PORTAL,
            );
        }
        VanillaBerExtendedState::EndGateway { spin_rad, active } => {
            // `TheEndGatewayRenderer` spins a deep-space cube about the block
            // centre and raises a beam column while the gateway is teleporting.
            let spin = ber_yaw(spin_rad);
            let (sn, cs) = spin.sin_cos();
            let mut cube = ExtrudedMesh::new();
            ber_box(&mut cube, [0.30, 0.30, 0.30], [0.70, 0.70, 0.70], BER_MAT_END_GATEWAY_CUBE);
            cube.affine([[cs, -sn, 0.0], [sn, cs, 0.0], [0.0, 0.0, 1.0]], [0.5, 0.5, 0.5], [0.5, 0.5, 0.5]);
            mesh.append(&cube);
            if active {
                ber_box(
                    &mut mesh,
                    [0.45, 0.70, 0.45],
                    [0.55, 1.55, 0.55],
                    BER_MAT_END_GATEWAY_BEAM,
                );
            }
        }
        VanillaBerExtendedState::BrewingStand { bottle_mask } => {
            ber_box(&mut mesh, [0.31, 0.04, 0.31], [0.69, 0.12, 0.69], 120);
            ber_box(&mut mesh, [0.46, 0.12, 0.46], [0.54, 0.87, 0.54], 121);
            for (i, (x, z)) in [(0.25_f32, 0.29_f32), (0.75, 0.29), (0.50, 0.76)].iter().copied().enumerate() {
                ber_box(&mut mesh, [x.min(0.5) - 0.02, 0.22, z.min(0.5) - 0.02], [x.max(0.5) + 0.02, 0.29, z.max(0.5) + 0.02], 120);
                if bottle_mask & (1 << i) != 0 {
                    ber_box(&mut mesh, [x - 0.09, 0.10, z - 0.09], [x + 0.09, 0.28, z + 0.09], 122);
                    ber_box(&mut mesh, [x - 0.035, 0.28, z - 0.035], [x + 0.035, 0.37, z + 0.035], 123);
                }
            }
        }
    }
    mesh
}
fn ber_part_z_chain(mesh: &mut ExtrudedMesh, x: f32, y0: f32, y1: f32) {
    ber_box(mesh, [x - 0.012, y0, 0.47], [x + 0.012, (y0 + y1) * 0.5, 0.53], 32);
    ber_box(mesh, [x + 0.025 - 0.012, (y0 + y1) * 0.5, 0.47], [x + 0.025 + 0.012, y1, 0.53], 32);
}
/// Dedicated `HangingSignRenderer` (`ghj`) geometry: the `14×10×2` model-pixel
/// wooden board (`x = 1/16..15/16`, `y = 0..10/16`, `z = 7/16..9/16`) plus
/// either the wall crossbar plank (`16×2×4` at `y = 14/16..1`) with two short
/// vertical chains, ceiling parallel chains (`y = 10/16..1`), or converging
/// ceiling V-chains (`attached == true`).
fn ber_hanging_sign_geometry(mesh: &mut ExtrudedMesh, wall: bool, attached: bool, glowing: bool) {
    let board_tint = if glowing { 31 } else { 30 };
    // `HangingSignModel.board`: 14×10×2 model pixels centered in X and Z.
    ber_box(mesh, [0.0625, 0.0, 0.4375], [0.9375, 0.625, 0.5625], board_tint);
    if wall {
        // `HangingSignModel.plank`: 16×2×4 crossbar across the top of the block.
        ber_box(mesh, [0.0, 0.875, 0.375], [1.0, 1.0, 0.625], 32);
        // Short vertical suspension chains from board top (`y = 0.625`) to plank (`y = 0.875`).
        for x in [0.1875_f32, 0.8125_f32] {
            ber_part_z_chain(mesh, x, 0.625, 0.875);
        }
    } else if attached {
        // `HangingSignModel.vChains`: two angled chains converging from the board
        // anchors (`x = 0.1875 / 0.8125, y = 0.625`) up to the ceiling center (`0.5, 1.0`).
        let mut left_chain = ExtrudedMesh::new();
        ber_part_z_chain(&mut left_chain, 0.1875, 0.625, 1.08);
        ber_rotate_z(&mut left_chain, -0.68, [0.1875, 0.625, 0.5]);
        mesh.append(&left_chain);
        let mut right_chain = ExtrudedMesh::new();
        ber_part_z_chain(&mut right_chain, 0.8125, 0.625, 1.08);
        ber_rotate_z(&mut right_chain, 0.68, [0.8125, 0.625, 0.5]);
        mesh.append(&right_chain);
    } else {
        // `HangingSignModel.normalChains`: parallel vertical chains from board top
        // (`y = 0.625`) up to the ceiling (`y = 1.0`).
        for x in [0.1875_f32, 0.8125_f32] {
            ber_part_z_chain(mesh, x, 0.625, 1.0);
        }
    }
}
fn ber_sign_body(mesh: &mut ExtrudedMesh, wall: bool, hanging: bool) {
    if hanging {
        for x in [0.1875_f32, 0.8125_f32] {
            ber_part_z_chain(mesh, x, 0.625, 1.0);
        }
    } else if wall {
    } else {
        ber_box(mesh, [0.47, 0.05, 0.47], [0.53, 0.583, 0.53], 32);
        ber_box(mesh, [0.38, 0.03, 0.38], [0.62, 0.07, 0.62], 32);
    }
}
fn ber_sign_board(mesh: &mut ExtrudedMesh, wall: bool, tint: i32) {
    let offset = if wall {
        crate::ber_vanilla_parity::WALL_SIGN_OFFSET
    } else {
        [0.0; 3]
    };
    let min = [
        crate::ber_vanilla_parity::SIGN_BOARD_MIN[0] + offset[0],
        crate::ber_vanilla_parity::SIGN_BOARD_MIN[1] + offset[1],
        crate::ber_vanilla_parity::SIGN_BOARD_MIN[2] + offset[2],
    ];
    let max = [
        crate::ber_vanilla_parity::SIGN_BOARD_MAX[0] + offset[0],
        crate::ber_vanilla_parity::SIGN_BOARD_MAX[1] + offset[1],
        crate::ber_vanilla_parity::SIGN_BOARD_MAX[2] + offset[2],
    ];
    ber_box(mesh, min, max, tint);
}
fn ber_sign_text_boards(
    mesh: &mut ExtrudedMesh,
    hanging: bool,
    wall: bool,
    dye: BerDyeColor,
    front_lines: u8,
    back_lines: u8,
    glowing: bool,
) {
    let metrics = sign_text_metrics(hanging);
    let tint = if glowing { 213 + dye as i32 } else { dye.tint_index() };
    let scale = sign_text_scale(hanging);
    let max_width_px = metrics.max_width_px.min(if hanging { 60.0 } else { 90.0 });
    let width = max_width_px * scale;
    let line_height = if hanging { 9.0 } else { 10.0 };
    let uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    for (lines, back) in [(front_lines.min(4), false), (back_lines.min(4), true)] {
        if lines == 0 {
            continue;
        }
        let origin = sign_text_origin(hanging, wall, back);
        let top = origin[1] - sign_text_grid_y_px(0, hanging) * scale;
        let bottom = origin[1]
            - (sign_text_grid_y_px(usize::from(lines - 1), hanging) + line_height) * scale;
        let x0 = origin[0] - width * 0.5;
        let x1 = origin[0] + width * 0.5;
        let z = origin[2];
        let points = if back {
            [[x1, bottom, z], [x0, bottom, z], [x0, top, z], [x1, top, z]]
        } else {
            [[x0, bottom, z], [x1, bottom, z], [x1, top, z], [x0, top, z]]
        };
        ber_face(mesh, points, uv, tint);
    }
}
pub fn sign_font_glyph_uv(ch: char) -> [[f32; 2]; 4] {
    let code = u32::from(ch);
    let idx = if (0x20..=0xFF).contains(&code) { code } else { u32::from(b'?') };
    let col = (idx % 16) as f32;
    let row = (idx / 16) as f32;
    let step = 1.0 / 16.0;
    let u0 = col * step;
    let u1 = (col + 1.0) * step;
    let v0 = row * step;
    let v1 = (row + 1.0) * step;
    [[u0, v1], [u1, v1], [u1, v0], [u0, v0]]
}
pub fn sign_glyph_advance_px(ch: char) -> f32 {
    match ch {
        ' ' => 4.0,
        '!' | '\'' | ',' | '.' | ':' | ';' | 'i' | '|' => 2.0,
        '`' | 'l' => 3.0,
        '"' | '(' | ')' | '*' | 'I' | '[' | ']' | 't' | '{' | '}' => 4.0,
        '<' | '>' | 'f' | 'k' => 5.0,
        '@' | '~' => 7.0,
        _ => 6.0,
    }
}
pub fn ber_sign_text_glyph_quads(
    mesh: &mut ExtrudedMesh,
    hanging: bool,
    dye: BerDyeColor,
    front_lines: &[&str],
    back_lines: &[&str],
    glowing: bool,
) -> usize {
    ber_sign_text_glyph_quads_with_wall(mesh, hanging, false, dye, front_lines, back_lines, glowing)
}
#[allow(clippy::too_many_arguments)]
fn ber_sign_text_glyph_quads_with_wall(
    mesh: &mut ExtrudedMesh,
    hanging: bool,
    wall: bool,
    dye: BerDyeColor,
    front_lines: &[&str],
    back_lines: &[&str],
    glowing: bool,
) -> usize {
    let metrics = sign_text_metrics(hanging);
    let tint = if glowing { 213 + dye as i32 } else { dye.tint_index() };
    let scale = sign_text_scale(hanging);
    let max_width_px = metrics.max_width_px.min(if hanging { 60.0 } else { 90.0 });
    let glyph_height = 8.0 * scale;
    let mut emitted = 0_usize;
    for (lines, back) in [(front_lines, false), (back_lines, true)] {
        if lines.is_empty() {
            continue;
        }
        let origin = sign_text_origin(hanging, wall, back);
        for (row_idx, line) in lines.iter().take(4).enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let mut line_width_px = 0.0_f32;
            let mut visible_chars = 0_usize;
            for ch in line.chars() {
                let adv = sign_glyph_advance_px(ch);
                if line_width_px + adv > max_width_px {
                    break;
                }
                line_width_px += adv;
                visible_chars += 1;
            }
            if visible_chars == 0 || line_width_px <= 0.0 {
                continue;
            }
            let top = origin[1] - sign_text_grid_y_px(row_idx, hanging) * scale;
            let bottom = top - glyph_height;
            let mut pen_px = -line_width_px * 0.5;
            for ch in line.chars().take(visible_chars) {
                let adv = sign_glyph_advance_px(ch);
                if !ch.is_whitespace() {
                    let glyph_w_px = (adv - 1.0).max(1.0);
                    let uvs = sign_font_glyph_uv(ch);
                    let (points, quad_uvs) = if !back {
                        let x0 = origin[0] + pen_px * scale;
                        let x1 = origin[0] + (pen_px + glyph_w_px) * scale;
                        ([[x0, bottom, origin[2]], [x1, bottom, origin[2]], [x1, top, origin[2]], [x0, top, origin[2]]], uvs)
                    } else {
                        let x1 = origin[0] - pen_px * scale;
                        let x0 = origin[0] - (pen_px + glyph_w_px) * scale;
                        ([[x1, bottom, origin[2]], [x0, bottom, origin[2]], [x0, top, origin[2]], [x1, top, origin[2]]], uvs)
                    };
                    ber_face(mesh, points, quad_uvs, tint);
                    emitted += 1;
                }
                pen_px += adv;
            }
        }
    }
    emitted
}
#[allow(clippy::too_many_arguments)]
pub fn build_sign_ber_mesh_with_glyphs(
    wall: bool,
    hanging: bool,
    attached: bool,
    glowing: bool,
    facing_yaw: f32,
    dye: BerDyeColor,
    front_lines: &[&str],
    back_lines: &[&str],
) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    if hanging {
        ber_hanging_sign_geometry(&mut mesh, wall, attached, glowing);
    } else {
        ber_sign_body(&mut mesh, wall, false);
        let board = if glowing { 31 } else { 30 };
        ber_sign_board(&mut mesh, wall, board);
    }
    let _ = ber_sign_text_glyph_quads_with_wall(
        &mut mesh, hanging, wall, dye, front_lines, back_lines, glowing,
    );
    ber_rotate_y(&mut mesh, ber_yaw(facing_yaw));
    mesh
}
/// Classify a Java-edition block/entity registry id into the extended BER
/// catalogue. Accepts optional `minecraft:` prefixes and recognizes all color
/// and wood variants by their stable vanilla suffixes.
pub fn classify_vanilla_ber_extended(registry_id: &str) -> Option<VanillaBerExtendedKind> {
    use VanillaBerExtendedKind as K;
    let id = registry_id.strip_prefix("minecraft:").unwrap_or(registry_id);
    if matches!(id, "chest" | "trapped_chest" | "ender_chest") {
        return Some(K::Chest);
    }
    if id == "shulker_box" || id.ends_with("_shulker_box") {
        return Some(K::ShulkerBox);
    }
    if id.ends_with("_bed") && !id.ends_with("bedrock") {
        return Some(K::Bed);
    }
    if id.ends_with("_hanging_sign") || id.ends_with("_wall_hanging_sign") {
        return Some(K::Sign);
    }
    if id.ends_with("_sign") || id.ends_with("_wall_sign") {
        return Some(K::Sign);
    }
    if id.ends_with("_banner") || id.ends_with("_wall_banner") {
        return Some(K::Banner);
    }
    // The piston family must be resolved before the skull suffix test:
    // `piston_head` ends in `_head` but `PistonHeadRenderer` is its renderer,
    // and `moving_piston`/`piston` are the block-entity type names the moving
    // piston is registered under.
    if matches!(id, "piston" | "piston_head" | "moving_piston") {
        return Some(K::MovingPiston);
    }
    if id.ends_with("_head") || id.ends_with("_wall_head") || id.ends_with("_skull") || id.ends_with("_wall_skull") {
        return Some(K::Skull);
    }
    Some(match id {
        "bell" => K::Bell,
        "enchanting_table" => K::EnchantingTable,
        "beacon" => K::Beacon,
        "conduit" => K::Conduit,
        "campfire" | "soul_campfire" => K::Campfire,
        "lectern" => K::Lectern,
        "decorated_pot" => K::DecoratedPot,
        "suspicious_sand" => K::BrushableSand,
        "suspicious_gravel" => K::BrushableGravel,
        "trial_spawner" => K::TrialSpawner,
        "vault" => K::Vault,
        "end_portal" => K::EndPortal,
        "end_gateway" => K::EndGateway,
        "item_frame" | "glow_item_frame" => K::ItemFrame,
        "brewing_stand" => K::BrewingStand,
        _ => return None,
    })
}
/// Neutral default state for each extended kind. World/blockstate decoders
/// overwrite animation fields; this helper is primarily useful for tests,
/// debug views and registry validation.
pub fn default_extended_ber_state(kind: VanillaBerExtendedKind) -> VanillaBerExtendedState {
    use VanillaBerExtendedState as S;
    match kind {
        VanillaBerExtendedKind::Chest => S::Chest { lid_open: 0.0, double: false, facing: VanillaBerFacing::North, chest: BerChestKind::Normal },
        VanillaBerExtendedKind::ShulkerBox => S::ShulkerBox { open_progress: 0.0, facing: VanillaBerFacing::Up, dye: BerDyeColor::Purple },
        VanillaBerExtendedKind::Bed => S::Bed { is_head: true, facing: VanillaBerFacing::North, dye: BerDyeColor::Red },
        VanillaBerExtendedKind::Sign => S::Sign { wall: false, hanging: false, glowing: false, facing_yaw: 0.0 },
        VanillaBerExtendedKind::Banner => S::Banner { wall: false, sway_rad: 0.0, facing_yaw: 0.0, dye: BerDyeColor::White },
        VanillaBerExtendedKind::Bell => S::Bell { mount: BerBellMount::Floor, facing: VanillaBerFacing::North, swing_rad: 0.0 },
        VanillaBerExtendedKind::EnchantingTable => S::EnchantingTable { facing_yaw: 0.0, book_yaw_rad: 0.0, page_open: 0.5 },
        VanillaBerExtendedKind::Beacon => S::Beacon { beam_height: 0.0, active: false, rgb: [1.0; 3], beam_yaw: 0.0 },
        VanillaBerExtendedKind::Conduit => S::Conduit { cage_yaw_rad: 0.0, eye_open: 1.0 },
        VanillaBerExtendedKind::Campfire => S::Campfire { lit: true, item_count: 0, soul: false },
        VanillaBerExtendedKind::Lectern => S::Lectern { has_book: false, facing: VanillaBerFacing::North },
        VanillaBerExtendedKind::DecoratedPot => S::DecoratedPot { facing: VanillaBerFacing::North, wobble: 0.0, sherds: [0; 4] },
        VanillaBerExtendedKind::BrushableSand => S::BrushableSand { dusted: 0, item_id: 0, facing: VanillaBerFacing::Up },
        VanillaBerExtendedKind::BrushableGravel => S::BrushableGravel { dusted: 0, item_id: 0, facing: VanillaBerFacing::Up },
        VanillaBerExtendedKind::TrialSpawner => S::TrialSpawner { spin_rad: 0.0, active: false, ominous: false, mob_scale: 0.5 },
        VanillaBerExtendedKind::Vault => S::Vault { spin_rad: 0.0, active: false, ominous: false },
        VanillaBerExtendedKind::MovingPiston => S::MovingPiston { facing: VanillaBerFacing::North, sticky: false, extension_progress: 0.0 },
        VanillaBerExtendedKind::Skull => S::Skull { skull: BerSkullKind::Skeleton, wall: false, yaw_deg: 0.0, jaw_open: 0.0 },
        VanillaBerExtendedKind::ItemFrame => S::ItemFrame { facing: VanillaBerFacing::North, glow: false, rotation: 0 },
        VanillaBerExtendedKind::BrewingStand => S::BrewingStand { bottle_mask: 0 },
        VanillaBerExtendedKind::EndPortal => S::EndPortal,
        VanillaBerExtendedKind::EndGateway => S::EndGateway { spin_rad: 0.0, active: false },
    }
}
// ---------------------------------------------------------------------------
// Vanilla 1.21.1 BER families that draw no block model
// ---------------------------------------------------------------------------
/// The two 1.21.1 `BlockEntityRenderer`s whose output is neither a block model
/// nor a slot in the 22-family [`VanillaBerExtendedKind`] catalogue:
///
/// * `StructureBlockRenderer` (`ghq`, `net/minecraft/class_838`) — the
///   configured structure bounding box, drawn as a wireframe outline while the
///   block entity is in `SAVE`/`LOAD` mode.
/// * `MobSpawnerBlockEntityRenderer` (`ghp`, `net/minecraft/class_839`) — the
///   spawner's current entity, drawn as a spinning mini-mob inside the cage
///   the block model supplies.
///
/// Both are overlay passes that read state the extended catalogue's exhaustive
/// dispatch table has no slot for, so they travel through this additive lane
/// and still reach the one shared emit path, [`build_ber_mesh`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VanillaBerOverlayKind {
    StructureBlock,
    Spawner,
}
/// Every overlay renderer in a fixed order, for template caches.
pub const VANILLA_BER_OVERLAY_KINDS: [VanillaBerOverlayKind; 2] = [
    VanillaBerOverlayKind::StructureBlock,
    VanillaBerOverlayKind::Spawner,
];
/// Material id of the structure bounding-box wireframe. Continues the family
/// lane above [`BER_MAT_END_GATEWAY_BEAM`] and past the `213 + dye` glowing
/// sign-text lane.
pub const BER_MAT_STRUCTURE_OUTLINE: i32 = 230;
/// Material id of the spawner's rotating mini-mob silhouette.
pub const BER_MAT_SPAWNER_MOB: i32 = 231;
/// Half-thickness of one wireframe edge bar, in blocks.
///
/// `ghq` submits its 12 edges to `RenderLayer.getLines()`, which a rasteriser
/// expands to one screen pixel with no world-space cross-section. A quad mesh
/// needs a finite one; a full width of `1/16` block (one model texel) keeps
/// the bar sub-pixel thin at vanilla viewing distances.
pub const BER_STRUCTURE_EDGE_HALF_WIDTH: f32 = 0.03125;
/// `MobSpawnerBlockEntityRenderer`'s `0.53125F` preview scale: the largest
/// preview dimension always occupies `17/32` of a block.
pub const SPAWNER_PREVIEW_SCALE: f32 = 0.53125;
/// `ghp`'s `Axis.YP.rotationDegrees(f * 10.0F)` multiplier: one unit of the
/// stored `rotation`/`lastRotation` fields becomes ten degrees of preview yaw.
/// `MobSpawnerLogic` advances the field by `1000 / (spawnDelay + 200)` units
/// per tick, so a spawner on its default 200-tick delay turns 25 degrees of
/// preview yaw per tick.
pub const SPAWNER_YAW_DEGREES_PER_ROTATION: f64 = 10.0;
/// Vanilla `StructureMode` (`dum`, `net/minecraft/class_2776`), declared in
/// `SAVE, LOAD, CORNER, DATA` order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BerStructureMode {
    #[default]
    Save,
    Load,
    Corner,
    Data,
}
/// Vanilla `Mirror` (`dkv`, `net/minecraft/class_2415`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BerStructureMirror {
    #[default]
    None,
    LeftRight,
    FrontBack,
}
/// Vanilla `Rotation` (`dmm`, `net/minecraft/class_2470`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BerStructureRotation {
    #[default]
    None,
    Clockwise90,
    Clockwise180,
    Counterclockwise90,
}
/// Per-family state for [`VanillaBerOverlayKind`]. Field names mirror the
/// vanilla block-entity getters the renderer reads, so a wire/session decoder
/// fills them from NBT or the `SET_STRUCTURE_BLOCK` payload unchanged.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VanillaBerOverlayState {
    /// `StructureBlockBlockEntity` (`drx`) state `ghq` reads.
    StructureBlock {
        /// `getOffset()` — the box' minimum corner, relative to the block.
        offset: [i32; 3],
        /// `getSize()` — the box extent along each axis.
        size: [i32; 3],
        mode: BerStructureMode,
        mirror: BerStructureMirror,
        rotation: BerStructureRotation,
        /// `shouldShowBoundingBox()` (the `showboundingbox` NBT flag).
        show_bounding_box: bool,
    },
    /// `MobSpawnerLogic` (`dby`) state `ghp` reads.
    Spawner {
        /// `getRotation()` (`field_9161`), degrees.
        rotation: f64,
        /// `getLastRotation()` (`field_9159`), degrees.
        last_rotation: f64,
        /// Frame progress between `last_rotation` and `rotation`.
        partial_tick: f32,
        /// `Entity.getWidth()` of the entity the logic resolved.
        mob_width: f32,
        /// `Entity.getHeight()` of the entity the logic resolved.
        mob_height: f32,
        /// `getRenderedEntity` returned a live entity; without one the
        /// renderer draws nothing.
        active: bool,
    },
}
impl VanillaBerOverlayState {
    pub fn kind(self) -> VanillaBerOverlayKind {
        match self {
            Self::StructureBlock { .. } => VanillaBerOverlayKind::StructureBlock,
            Self::Spawner { .. } => VanillaBerOverlayKind::Spawner,
        }
    }
    /// Spawner preview for a running world clock.
    ///
    /// `time_seconds` maps to the vanilla tick counter at 20 ticks per second,
    /// and the `rotation`/`lastRotation` pair comes from
    /// [`spawner_rotation_pair`]. A caller that already tracks the block
    /// entity's own fields should build [`Self::Spawner`] directly instead.
    pub fn spawner_at(
        time_seconds: f32,
        spawn_delay: i32,
        mob_width: f32,
        mob_height: f32,
        active: bool,
    ) -> Self {
        let seconds = if time_seconds.is_finite() {
            time_seconds.max(0.0)
        } else {
            0.0
        };
        let ticks = f64::from(seconds) * 20.0;
        let whole = ticks.floor();
        let (last_rotation, rotation) = spawner_rotation_pair(whole as i64, spawn_delay);
        Self::Spawner {
            rotation,
            last_rotation,
            partial_tick: (ticks - whole) as f32,
            mob_width,
            mob_height,
            active,
        }
    }
}
/// Neutral per-family state, primarily for template caches and tests.
pub fn default_overlay_ber_state(kind: VanillaBerOverlayKind) -> VanillaBerOverlayState {
    match kind {
        VanillaBerOverlayKind::StructureBlock => VanillaBerOverlayState::StructureBlock {
            offset: [0, 0, 0],
            size: [1, 1, 1],
            mode: BerStructureMode::Save,
            mirror: BerStructureMirror::None,
            rotation: BerStructureRotation::None,
            show_bounding_box: false,
        },
        VanillaBerOverlayKind::Spawner => VanillaBerOverlayState::Spawner {
            rotation: 0.0,
            last_rotation: 0.0,
            partial_tick: 0.0,
            mob_width: 0.6,
            mob_height: 1.95,
            active: true,
        },
    }
}
/// Classify a Java-edition block-entity registry id into the overlay lane.
/// `minecraft:trial_spawner` stays with [`VanillaBerExtendedKind::TrialSpawner`]:
/// it has its own renderer state and already owns a catalogue slot.
pub fn classify_vanilla_ber_overlay(registry_id: &str) -> Option<VanillaBerOverlayKind> {
    match registry_id.strip_prefix("minecraft:").unwrap_or(registry_id) {
        "structure_block" => Some(VanillaBerOverlayKind::StructureBlock),
        "mob_spawner" | "spawner" => Some(VanillaBerOverlayKind::Spawner),
        _ => None,
    }
}
/// `MobSpawnerLogic.clientTick` (`dby.a(Ldcw;Ljd;)V`) rotation step in
/// degrees per client tick: `1000.0F / (spawnDelay + 200.0F)`.
pub fn spawner_spin_step_degrees(spawn_delay: i32) -> f64 {
    1000.0 / (f64::from(spawn_delay.max(0)) + 200.0)
}
/// `(lastRotation, rotation)` for a client tick counter, both wrapped to
/// `0..360` exactly as `MobSpawnerLogic` stores them.
pub fn spawner_rotation_pair(ticks: i64, spawn_delay: i32) -> (f64, f64) {
    let step = spawner_spin_step_degrees(spawn_delay);
    let tick = ticks.max(0) as f64;
    let rotation = (tick * step).rem_euclid(360.0);
    let last_rotation = ((tick - 1.0).max(0.0) * step).rem_euclid(360.0);
    (last_rotation, rotation)
}
/// `ghp`'s preview yaw in radians:
/// `Axis.YP.rotationDegrees((float)Mth.lerp(partialTick, lastRotation, rotation) * 10.0F)`.
pub fn spawner_preview_yaw_rad(last_rotation: f64, rotation: f64, partial_tick: f32) -> f32 {
    let delta = if partial_tick.is_finite() {
        f64::from(partial_tick.clamp(0.0, 1.0))
    } else {
        0.0
    };
    let blended = last_rotation + delta * (rotation - last_rotation);
    if !blended.is_finite() {
        return 0.0;
    }
    ber_yaw(((blended * SPAWNER_YAW_DEGREES_PER_ROTATION) as f32).to_radians())
}
/// `StructureBlockRenderer.render`'s bounding box in block-local coordinates.
///
/// Ports both switches of `ghq.a(drx,FLfbi;Lgez;II)V`. The `(dx, dz)` pair is
/// the mirror-mapped size (`LEFT_RIGHT` negates z, `FRONT_BACK` negates x) and
/// the rotation branch anchors the box on `offset`, adding `1` on the axis a
/// negative extent starts from — that `+1` is a block corner, which is why the
/// returned bounds are corner coordinates rather than block indices.
///
/// Returns `None` for every case the renderer draws nothing: a size axis below
/// one, a mode other than `SAVE`/`LOAD`, and `LOAD` while
/// `shouldShowBoundingBox()` is false (`SAVE` draws unconditionally). The
/// first two gates precede the `showboundingbox` check in the bytecode, so
/// `CORNER`/`DATA` never render a box even when the flag is set.
pub fn ber_structure_block_box(
    offset: [i32; 3],
    size: [i32; 3],
    mode: BerStructureMode,
    mirror: BerStructureMirror,
    rotation: BerStructureRotation,
    show_bounding_box: bool,
) -> Option<([f32; 3], [f32; 3])> {
    if size.iter().any(|axis| *axis < 1) {
        return None;
    }
    if !matches!(mode, BerStructureMode::Save | BerStructureMode::Load) {
        return None;
    }
    if mode == BerStructureMode::Load && !show_bounding_box {
        return None;
    }
    let [ox, oy, oz] = offset.map(|value| value as f32);
    let (dx, dz) = match mirror {
        BerStructureMirror::LeftRight => (size[0] as f32, -(size[2] as f32)),
        BerStructureMirror::FrontBack => (-(size[0] as f32), size[2] as f32),
        BerStructureMirror::None => (size[0] as f32, size[2] as f32),
    };
    let (min_x, min_z, max_x, max_z) = match rotation {
        BerStructureRotation::Clockwise90 => {
            let min_x = if dz < 0.0 { ox } else { ox + 1.0 };
            let min_z = if dx < 0.0 { oz + 1.0 } else { oz };
            (min_x, min_z, min_x - dz, min_z + dx)
        }
        BerStructureRotation::Clockwise180 => {
            let min_x = if dx < 0.0 { ox } else { ox + 1.0 };
            let min_z = if dz < 0.0 { oz } else { oz + 1.0 };
            (min_x, min_z, min_x - dx, min_z - dz)
        }
        BerStructureRotation::Counterclockwise90 => {
            let min_x = if dz < 0.0 { ox + 1.0 } else { ox };
            let min_z = if dx < 0.0 { oz } else { oz + 1.0 };
            (min_x, min_z, min_x + dz, min_z - dx)
        }
        BerStructureRotation::None => {
            let min_x = if dx < 0.0 { ox + 1.0 } else { ox };
            let min_z = if dz < 0.0 { oz + 1.0 } else { oz };
            (min_x, min_z, min_x + dx, min_z + dz)
        }
    };
    let min = [min_x.min(max_x), oy, min_z.min(max_z)];
    let max = [
        min_x.max(max_x),
        oy + size[1] as f32,
        min_z.max(max_z),
    ];
    Some((min, max))
}
/// One thin box centred on an edge, the quad-mesh form of a vanilla line.
fn ber_edge_bar(mesh: &mut ExtrudedMesh, from: [f32; 3], to: [f32; 3], tint: i32) {
    let half = BER_STRUCTURE_EDGE_HALF_WIDTH;
    let low = [0usize, 1, 2].map(|axis| from[axis].min(to[axis]) - half);
    let high = [0usize, 1, 2].map(|axis| from[axis].max(to[axis]) + half);
    ber_box(mesh, low, high, tint);
}
/// The 12 edges of the box `min..max` as thin bars: 4 bottom, 4 top, 4
/// vertical, emitted in a fixed order so the mesh is deterministic.
fn ber_edge_bars(mesh: &mut ExtrudedMesh, min: [f32; 3], max: [f32; 3], tint: i32) {
    let [x0, y0, z0] = min;
    let [x1, y1, z1] = max;
    let corners = [[x0, z0], [x1, z0], [x1, z1], [x0, z1]];
    for (index, [ax, az]) in corners.iter().copied().enumerate() {
        let [bx, bz] = corners[(index + 1) % corners.len()];
        ber_edge_bar(mesh, [ax, y0, az], [bx, y0, bz], tint);
        ber_edge_bar(mesh, [ax, y1, az], [bx, y1, bz], tint);
    }
    for [cx, cz] in corners {
        ber_edge_bar(mesh, [cx, y0, cz], [cx, y1, cz], tint);
    }
}
/// `MobSpawnerBlockEntityRenderer.render`'s pose chain, with a three-part
/// silhouette standing in for the resolved entity's model:
///
/// ```text
/// translate(0.5, 0.0, 0.5)
/// scale = 0.53125 / max(width, height)   when that max exceeds one block
/// translate(0.0, 0.4, 0.0)
/// mulPose(Axis.YP.rotationDegrees((float)Mth.lerp(partialTick, lastRotation, rotation) * 10.0F))
/// translate(0.0, -0.2, 0.0)
/// mulPose(Axis.XP.rotationDegrees(-30.0F))
/// scale(scale, scale, scale)
/// ```
///
/// The mesh carries no entity rig, so the drawn model is a legs/torso/head
/// silhouette inside the entity's own `width x height` box (feet at `y = 0`,
/// centred on the entity origin). Every transform above is applied unchanged,
/// which is what keeps the preview the same size and attitude as vanilla.
fn ber_spawner_preview(
    rotation: f64,
    last_rotation: f64,
    partial_tick: f32,
    mob_width: f32,
    mob_height: f32,
) -> ExtrudedMesh {
    let width = if mob_width.is_finite() {
        mob_width.clamp(1.0 / 16.0, 16.0)
    } else {
        1.0 / 16.0
    };
    let height = if mob_height.is_finite() {
        mob_height.clamp(1.0 / 16.0, 16.0)
    } else {
        1.0 / 16.0
    };
    let mut mesh = ExtrudedMesh::new();
    for (half_factor, bottom, top) in [
        (0.30_f32, 0.0_f32, 0.36_f32),
        (0.50, 0.30, 0.74),
        (0.34, 0.72, 1.0),
    ] {
        let half = width * half_factor;
        ber_box(
            &mut mesh,
            [-half, height * bottom, -half],
            [half, height * top, half],
            BER_MAT_SPAWNER_MOB,
        );
    }
    let extent = width.max(height);
    let scale = if extent > 1.0 {
        SPAWNER_PREVIEW_SCALE / extent
    } else {
        SPAWNER_PREVIEW_SCALE
    };
    ber_scale(&mut mesh, [scale; 3]);
    ber_rotate_x(&mut mesh, -std::f32::consts::FRAC_PI_6, [0.0; 3]);
    mesh.translate([0.0, -0.2, 0.0]);
    ber_rotate_y_origin(
        &mut mesh,
        spawner_preview_yaw_rad(last_rotation, rotation, partial_tick),
    );
    mesh.translate([0.0, 0.4, 0.0]);
    mesh.translate([0.5, 0.0, 0.5]);
    mesh
}
/// Mesh for one overlay family. A mismatched `(kind, state)` pair returns an
/// empty mesh, matching the other catalogue builders.
pub fn build_overlay_ber_mesh(
    kind: VanillaBerOverlayKind,
    state: VanillaBerOverlayState,
) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    if state.kind() != kind {
        return mesh;
    }
    match state {
        VanillaBerOverlayState::StructureBlock {
            offset,
            size,
            mode,
            mirror,
            rotation,
            show_bounding_box,
        } => {
            let Some((min, max)) =
                ber_structure_block_box(offset, size, mode, mirror, rotation, show_bounding_box)
            else {
                return mesh;
            };
            ber_edge_bars(&mut mesh, min, max, BER_MAT_STRUCTURE_OUTLINE);
        }
        VanillaBerOverlayState::Spawner {
            rotation,
            last_rotation,
            partial_tick,
            mob_width,
            mob_height,
            active,
        } => {
            if !active {
                return mesh;
            }
            mesh.append(&ber_spawner_preview(
                rotation,
                last_rotation,
                partial_tick,
                mob_width,
                mob_height,
            ));
        }
    }
    mesh
}
/// Per-quad material slots for one overlay mesh — the counterpart of
/// [`ber_material_slot_specs`] for [`VanillaBerOverlayKind`].
///
/// Only two [`BerMaterialRole`] values are reused: `client-gpu` resolves a role
/// through an exhaustive match over the extended catalogue's `(kind, state)`
/// pair, so a dedicated overlay role would require that crate to change in the
/// same commit. `Frame` names the structure block's bounding-box wireframe (the
/// role a cage, bracket or housing already takes) and `Primary` names the
/// spawner's mini-mob silhouette.
///
/// Three facts stay together here on purpose: [`BER_MAT_STRUCTURE_OUTLINE`] and
/// [`BER_MAT_SPAWNER_MOB`] extend the family material lane, this table says what
/// each id is, and the `overlay_material_slots_cover_every_emitted_quad` test
/// pins that no overlay quad ever emits an id outside it. The sheet a role
/// resolves to is the renderer's concern: `client-gpu` has no overlay pass yet,
/// so these ids name their part but resolve to no atlas rect until one lands.
pub fn ber_overlay_material_slot_specs(
    kind: VanillaBerOverlayKind,
    state: VanillaBerOverlayState,
) -> Vec<BerMaterialSlotSpec> {
    use BerMaterialRole as R;
    use BerMaterialSlotSpec as S;
    if state.kind() != kind {
        return Vec::new();
    }
    match state {
        VanillaBerOverlayState::StructureBlock { .. } => {
            vec![S::new(BER_MAT_STRUCTURE_OUTLINE as u16, R::Frame)]
        }
        VanillaBerOverlayState::Spawner { .. } => {
            vec![S::new(BER_MAT_SPAWNER_MOB as u16, R::Primary)]
        }
    }
}
// ---------------------------------------------------------------------------
// Bounded, deterministic Vanilla particle simulation
// ---------------------------------------------------------------------------
/// Maximum number of live Vanilla particles, including in a single burst.
///
/// Vanilla bounds each `ParticleEngine` render layer with
/// `EvictingQueue.create(16384)` (`ParticleEngine.MAX_PARTICLES_PER_LAYER`,
/// javap of `gcp.class` in the pinned 1.21.1 client jar: `sipush 16384` in
/// the queue factory), evicting the oldest particle on overflow. This store
/// keeps every layer in one FIFO, so the same number is the *total* across
/// layers instead of a per-layer allowance — never more generous than
/// vanilla, and exactly the renderer's `MAX_DYNAMIC_QUADS` billboard ring.
pub const MAX_VANILLA_PARTICLES: usize = 16_384;
/// Number of particle-type entries in the protocol-767 (Java 1.21.1) registry.
/// The registry is often described through id 106 because `raid_omen` and
/// `trial_omen` were late 1.21 additions; on the wire 1.21.1 assigns them
/// ids 107 and 108, so the complete protocol-767 range is `0..=108`.
pub const PROTOCOL767_PARTICLE_COUNT: usize = 109;
/// Highest protocol-767 particle registry id (`trial_omen`).
pub const PROTOCOL767_MAX_PARTICLE_ID: u8 = 108;
/// Vanilla particle motion family. This is a semantic rendering hint used by
/// the deterministic integrator; `Linear` remains the exact exponential drag
/// model the original bounded particle pool used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VanillaParticleMotion {
    /// Exponential drag plus constant vertical acceleration.
    Linear,
    /// No translational acceleration; used by flashes, decals and emitters.
    Static,
    /// Rise-positive particles such as bubbles, flames, smoke and souls.
    Buoyant,
    /// Swirling attractor motion used by portal, enchant and effect motes.
    Swirl,
    /// Horizontal flutter superimposed on a slow fall (leaves, ash, snow).
    Flutter,
    /// Expanding shockwave ring / radial burst.
    Shockwave,
    /// Emitter anchor with a subtle deterministic pulse.
    Emitter,
}
/// Size-over-life family for one vanilla particle sprite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VanillaParticleSizeCurve {
    Constant,
    /// Vanilla's common slow shrink, never reaching a degenerate zero quad.
    Shrink,
    /// Expanding ring/plume curve.
    Grow,
    /// Quick attack followed by a softer decay.
    Pop,
    /// Bright large flash collapsing rapidly.
    Flash,
}
impl VanillaParticleSizeCurve {
    /// Multiplier at normalized age `t` (`0..=1`). The lower bound keeps a
    /// final-frame billboard non-degenerate while retaining vanilla fade-out.
    pub fn scale(self, t: f32) -> f32 {
        let t = ber_unit(t);
        match self {
            Self::Constant => 1.0,
            Self::Shrink => 0.25 + 0.75 * (1.0 - t),
            Self::Grow => 0.25 + 1.15 * (1.0 - (1.0 - t) * (1.0 - t)),
            Self::Pop => {
                if t < 0.18 {
                    0.35 + 4.0 * t
                } else {
                    (1.15 - 0.9 * (t - 0.18) / 0.82).max(0.25)
                }
            }
            Self::Flash => (1.35 - 1.15 * t.sqrt()).max(0.20),
        }
    }
}
/// Payload layout required by a protocol particle type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VanillaParticlePayloadKind {
    None,
    /// `block`, `block_marker`, `falling_dust` and `dust_pillar` carry a
    /// vanilla block-state id.
    BlockState,
    /// `item` carries the item id (the item model supplies the sprite).
    ItemStack,
    /// `dust`: RGB plus scale.
    Dust,
    /// `dust_color_transition`: source RGB, target RGB plus scale.
    DustColorTransition,
    /// `vibration`: source, destination and travel time.
    Vibration,
    /// `entity_effect`: RGBA color bytes as floats.
    EntityEffect,
    /// `sculk_charge`: one float roll/rotation angle.
    SculkCharge,
    /// `shriek`: one VarInt delay in ticks.
    Shriek,
}
/// Static visual/physical description of one protocol-767 particle type.
/// Values are block units and seconds (lifetimes are additionally exposed in
/// vanilla ticks). `sprite_atlas_hint` is intentionally a stable logical
/// sprite key, not a baked Mojang asset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VanillaParticleSpec {
    pub protocol_id: u8,
    pub registry_name: &'static str,
    pub min_lifetime_ticks: u16,
    pub max_lifetime_ticks: u16,
    pub base_radius: f32,
    pub size_curve: VanillaParticleSizeCurve,
    pub tint_rgba: [f32; 4],
    pub fullbright: bool,
    pub sprite_atlas_hint: &'static str,
    pub payload_kind: VanillaParticlePayloadKind,
    pub motion: VanillaParticleMotion,
    /// Exponential linear drag coefficient in inverse seconds.
    pub drag_per_sec: f64,
    /// Upward-positive vertical acceleration in blocks/s².
    pub gravity_per_sec2: f64,
}
impl VanillaParticleSpec {
    fn base(kind: VanillaParticleKind) -> Self {
        Self {
            protocol_id: kind.protocol_id(),
            registry_name: kind.registry_name(),
            min_lifetime_ticks: 20,
            max_lifetime_ticks: 40,
            base_radius: 0.07,
            size_curve: VanillaParticleSizeCurve::Shrink,
            tint_rgba: [1.0; 4],
            fullbright: false,
            sprite_atlas_hint: kind.registry_name(),
            payload_kind: VanillaParticlePayloadKind::None,
            motion: VanillaParticleMotion::Linear,
            drag_per_sec: 0.8,
            gravity_per_sec2: -8.0,
        }
    }
    /// Authentic 1.21.1 visual family, lifetime range, color tendency,
    /// fullbright flag, payload shape and physics class for `kind`.
    pub fn for_kind(kind: VanillaParticleKind) -> Self {
        use VanillaParticleKind as P;
        use VanillaParticleMotion as M;
        use VanillaParticlePayloadKind as Payload;
        use VanillaParticleSizeCurve as Curve;
        let mut s = Self::base(kind);
        match kind.canonical() {
            P::AngryVillager | P::HappyVillager | P::Composter | P::Heart => {
                s.min_lifetime_ticks = 20;
                s.max_lifetime_ticks = 50;
                s.base_radius = 0.09;
                s.gravity_per_sec2 = -1.5;
                s.tint_rgba = if matches!(kind.canonical(), P::AngryVillager) {
                    [0.45, 0.45, 0.45, 1.0]
                } else if matches!(kind.canonical(), P::Heart) {
                    [1.0, 0.25, 0.35, 1.0]
                } else {
                    [0.55, 1.0, 0.35, 1.0]
                };
            }
            P::Block | P::BlockMarker | P::FallingDust | P::DustPillar => {
                s.min_lifetime_ticks = 20;
                s.max_lifetime_ticks = 60;
                s.base_radius = 0.075;
                s.payload_kind = Payload::BlockState;
                s.drag_per_sec = 1.1;
                s.gravity_per_sec2 = -9.8;
                if matches!(kind.canonical(), P::DustPillar) {
                    s.motion = M::Shockwave;
                    s.size_curve = Curve::Grow;
                    s.base_radius = 0.16;
                }
            }
            P::Bubble | P::BubblePop | P::BubbleColumnUp => {
                s.min_lifetime_ticks = 16;
                s.max_lifetime_ticks = 55;
                s.base_radius = 0.055;
                s.motion = M::Buoyant;
                s.drag_per_sec = 1.0;
                s.gravity_per_sec2 = 1.0;
                s.tint_rgba = [0.35, 0.65, 1.0, 0.85];
            }
            P::Cloud | P::Poof | P::WhiteSmoke | P::Sneeze | P::Spit => {
                s.min_lifetime_ticks = 12;
                s.max_lifetime_ticks = 45;
                s.base_radius = 0.13;
                s.drag_per_sec = 1.2;
                s.gravity_per_sec2 = 0.0;
                s.tint_rgba = [0.92, 0.92, 0.92, 0.85];
            }
            P::Crit | P::EnchantedHit | P::DamageIndicator | P::SweepAttack => {
                s.min_lifetime_ticks = 10;
                s.max_lifetime_ticks = 24;
                s.base_radius = 0.085;
                s.size_curve = Curve::Pop;
                s.drag_per_sec = 0.6;
                s.gravity_per_sec2 = -6.0;
                s.fullbright = matches!(kind.canonical(), P::EnchantedHit | P::SweepAttack);
                s.tint_rgba = if matches!(kind.canonical(), P::DamageIndicator) {
                    [1.0, 0.25, 0.1, 1.0]
                } else {
                    [1.0, 0.95, 0.45, 1.0]
                };
                if matches!(kind.canonical(), P::SweepAttack) {
                    s.motion = M::Static;
                    s.base_radius = 0.28;
                }
            }
            P::DragonBreath | P::Witch | P::Effect | P::InstantEffect | P::EntityEffect => {
                s.min_lifetime_ticks = 20;
                s.max_lifetime_ticks = 70;
                s.base_radius = 0.09;
                s.motion = M::Swirl;
                s.drag_per_sec = 1.2;
                s.gravity_per_sec2 = -0.1;
                s.tint_rgba = if matches!(kind.canonical(), P::DragonBreath) {
                    [0.72, 0.25, 0.9, 0.9]
                } else {
                    [0.65, 0.25, 0.9, 0.95]
                };
                if matches!(kind.canonical(), P::EntityEffect) {
                    s.payload_kind = Payload::EntityEffect;
                }
            }
            P::DrippingLava
            | P::FallingLava
            | P::LandingLava
            | P::DrippingDripstoneLava
            | P::FallingDripstoneLava
            | P::Lava => {
                s.min_lifetime_ticks = 15;
                s.max_lifetime_ticks = 60;
                s.base_radius = 0.065;
                s.drag_per_sec = 0.25;
                s.gravity_per_sec2 = -10.5;
                s.tint_rgba = [1.0, 0.28, 0.02, 1.0];
                s.fullbright = true;
            }
            P::DrippingWater
            | P::FallingWater
            | P::DrippingDripstoneWater
            | P::FallingDripstoneWater
            | P::Splash
            | P::Fishing
            | P::Rain
            | P::Underwater
            | P::CurrentDown => {
                s.min_lifetime_ticks = 10;
                s.max_lifetime_ticks = 50;
                s.base_radius = 0.055;
                s.drag_per_sec = if matches!(kind.canonical(), P::Rain) { 0.05 } else { 0.7 };
                s.gravity_per_sec2 = if matches!(kind.canonical(), P::Rain) {
                    -16.0
                } else {
                    -9.8
                };
                s.tint_rgba = [0.25, 0.55, 1.0, 0.9];
            }
            P::Dust => {
                s.min_lifetime_ticks = 20;
                s.max_lifetime_ticks = 100;
                s.base_radius = 0.065;
                s.size_curve = Curve::Constant;
                s.payload_kind = Payload::Dust;
                s.drag_per_sec = 0.6;
                s.gravity_per_sec2 = -0.5;
            }
            P::DustColorTransition => {
                s.min_lifetime_ticks = 30;
                s.max_lifetime_ticks = 100;
                s.base_radius = 0.07;
                s.size_curve = Curve::Constant;
                s.payload_kind = Payload::DustColorTransition;
                s.motion = M::Swirl;
                s.drag_per_sec = 0.7;
                s.gravity_per_sec2 = -0.4;
                s.tint_rgba = [0.55, 0.9, 1.0, 1.0];
            }
            P::ElderGuardian => {
                s.min_lifetime_ticks = 40;
                s.max_lifetime_ticks = 60;
                s.base_radius = 0.55;
                s.size_curve = Curve::Flash;
                s.motion = M::Static;
                s.drag_per_sec = 0.0;
                s.gravity_per_sec2 = 0.0;
                s.fullbright = true;
            }
            P::Enchant | P::Nautilus => {
                s.min_lifetime_ticks = 30;
                s.max_lifetime_ticks = 90;
                s.base_radius = 0.07;
                s.motion = M::Swirl;
                s.drag_per_sec = 1.1;
                s.gravity_per_sec2 = 0.0;
                s.tint_rgba = [0.45, 0.75, 1.0, 0.95];
            }
            P::EndRod | P::Glow | P::ElectricSpark => {
                s.min_lifetime_ticks = 8;
                s.max_lifetime_ticks = 40;
                s.base_radius = 0.075;
                s.drag_per_sec = 0.8;
                s.gravity_per_sec2 = if matches!(kind.canonical(), P::EndRod) { 0.3 } else { -1.0 };
                s.fullbright = true;
                s.tint_rgba = if matches!(kind.canonical(), P::Glow) {
                    [0.45, 1.0, 0.65, 1.0]
                } else if matches!(kind.canonical(), P::ElectricSpark) {
                    [0.65, 0.9, 1.0, 1.0]
                } else {
                    [1.0, 0.9, 0.55, 1.0]
                };
            }
            P::Firework => {
                // `FireworkParticles.SparkParticle` (`gbx$c`): lifetime
                // `48 + random.nextInt(12)` and the `SimpleAnimatedParticle`
                // full-bright light `15728880`. The per-particle `quadSize`,
                // the fade curve and the trail/twinkle schedule are exact
                // recurrence state, so they live in
                // [`crate::firework_particles::VanillaFireworkSpark`]; the
                // generic closed-form motion constants here are only what a
                // particle store without that state would fall back to.
                s.min_lifetime_ticks = 48;
                s.max_lifetime_ticks = 59;
                s.base_radius = 0.075;
                s.size_curve = Curve::Constant;
                s.drag_per_sec = 0.0;
                s.gravity_per_sec2 = 0.0;
                s.fullbright = true;
                s.tint_rgba = [1.0, 1.0, 1.0, 0.99];
            }
            P::Flash => {
                // The vanilla `flash` particle is
                // `FireworkParticles.OverlayParticle` (`gbx$b`): four ticks and
                // an `quadSize = 7.1F * Mth.sin((age + partial - 1) * 0.25F *
                // PI)` schedule that no size family can express, so the state in
                // [`crate::firework_particles`] owns it. This entry is only what
                // a *legacy logical* `LightningFlash`-style spawn reads; the
                // protocol `flash` and the explosion centre both take the
                // overlay state instead, which is why the values here stay the
                // pre-existing billboard rather than changing an unrelated
                // visual.
                s.min_lifetime_ticks = 8;
                s.max_lifetime_ticks = 40;
                s.base_radius = 0.50;
                s.size_curve = Curve::Flash;
                s.motion = M::Static;
                s.drag_per_sec = 0.0;
                s.gravity_per_sec2 = 0.0;
                s.fullbright = true;
                s.tint_rgba = [1.0, 0.9, 0.55, 1.0];
            }
            P::ExplosionEmitter => {
                // `HugeExplosionSeedParticle`: eight ticks of lifetime, no
                // sprite of its own, six `explosion` children per tick (see
                // `VanillaParticleWorld::step`).
                s.min_lifetime_ticks = 8;
                s.max_lifetime_ticks = 8;
                s.base_radius = 0.0;
                s.size_curve = Curve::Constant;
                s.motion = M::Static;
                s.drag_per_sec = 0.0;
                s.gravity_per_sec2 = 0.0;
            }
            P::GustEmitterLarge | P::GustEmitterSmall => {
                s.min_lifetime_ticks = 30;
                s.max_lifetime_ticks = 80;
                s.base_radius = 0.24;
                s.size_curve = Curve::Grow;
                s.motion = M::Emitter;
                s.drag_per_sec = 1.5;
                s.gravity_per_sec2 = 0.0;
                s.tint_rgba = [0.85, 0.85, 0.85, 0.75];
            }
            P::Explosion => {
                // `HugeExplosionParticle`: `lifetime = 6 + rand(4)`, a static
                // full-bright puff whose quad size is `2 * (1 - xd * 0.5)`
                // from the spawn velocity argument (see `spawn_protocol`).
                s.min_lifetime_ticks = 6;
                s.max_lifetime_ticks = 9;
                s.base_radius = 1.0;
                s.size_curve = Curve::Constant;
                s.motion = M::Static;
                s.drag_per_sec = 0.0;
                s.gravity_per_sec2 = 0.0;
                s.fullbright = true;
                // Midpoint of vanilla's `0.4 + rand * 0.6` grey; the seeded
                // draw in `spawn_protocol` supplies the per-particle value.
                s.tint_rgba = [0.7, 0.7, 0.7, 1.0];
            }
            P::Gust | P::SmallGust | P::SonicBoom | P::DustPlume => {
                s.min_lifetime_ticks = 4;
                s.max_lifetime_ticks = 24;
                s.base_radius = match kind.canonical() {
                    P::SmallGust => 0.14,
                    P::Gust => 0.24,
                    P::SonicBoom => 0.28,
                    P::DustPlume => 0.18,
                    _ => 0.35,
                };
                s.size_curve = Curve::Grow;
                s.motion = M::Shockwave;
                s.drag_per_sec = 1.4;
                s.gravity_per_sec2 = 0.0;
                s.fullbright = matches!(kind.canonical(), P::SonicBoom);
                s.tint_rgba = if matches!(kind.canonical(), P::SonicBoom) {
                    [0.25, 0.9, 1.0, 1.0]
                } else if matches!(kind.canonical(), P::DustPlume) {
                    [0.65, 0.55, 0.42, 0.85]
                } else {
                    [0.92, 0.92, 0.88, 0.95]
                };
            }
            P::Flame | P::SmallFlame | P::SoulFireFlame => {
                s.min_lifetime_ticks = 10;
                s.max_lifetime_ticks = 25;
                s.base_radius = if matches!(kind.canonical(), P::SmallFlame) { 0.055 } else { 0.09 };
                s.motion = M::Buoyant;
                s.drag_per_sec = 1.8;
                s.gravity_per_sec2 = 0.6;
                s.fullbright = true;
                s.tint_rgba = if matches!(kind.canonical(), P::SoulFireFlame) {
                    [0.15, 0.85, 1.0, 1.0]
                } else {
                    [1.0, 0.42, 0.05, 1.0]
                };
            }
            P::Infested => {
                s.min_lifetime_ticks = 30;
                s.max_lifetime_ticks = 70;
                s.base_radius = 0.075;
                s.tint_rgba = [0.55, 0.65, 0.45, 1.0];
            }
            P::CherryLeaves => {
                s.min_lifetime_ticks = 40;
                s.max_lifetime_ticks = 120;
                s.base_radius = 0.065;
                s.motion = M::Flutter;
                s.drag_per_sec = 0.4;
                s.gravity_per_sec2 = -1.2;
                s.tint_rgba = [0.97, 0.55, 0.75, 0.95];
            }
            P::SculkSoul | P::Soul => {
                s.min_lifetime_ticks = 20;
                s.max_lifetime_ticks = 70;
                s.base_radius = 0.085;
                s.motion = M::Buoyant;
                s.drag_per_sec = 0.9;
                s.gravity_per_sec2 = 1.1;
                s.fullbright = matches!(kind.canonical(), P::SculkSoul);
                s.tint_rgba = if matches!(kind.canonical(), P::SculkSoul) {
                    [0.1, 0.75, 0.85, 0.95]
                } else {
                    [0.35, 0.45, 0.65, 0.9]
                };
            }
            P::SculkCharge | P::SculkChargePop | P::Shriek => {
                s.min_lifetime_ticks = 12;
                s.max_lifetime_ticks = 40;
                s.base_radius = 0.13;
                s.size_curve = if matches!(kind.canonical(), P::SculkChargePop | P::Shriek) {
                    Curve::Pop
                } else {
                    Curve::Constant
                };
                s.motion = if matches!(kind.canonical(), P::Shriek) { M::Static } else { M::Buoyant };
                s.drag_per_sec = 0.9;
                s.gravity_per_sec2 = 0.3;
                s.fullbright = true;
                s.tint_rgba = [0.1, 0.85, 0.9, 1.0];
                if matches!(kind.canonical(), P::SculkCharge) {
                    s.payload_kind = Payload::SculkCharge;
                } else if matches!(kind.canonical(), P::Shriek) {
                    s.payload_kind = Payload::Shriek;
                }
            }
            P::Item | P::ItemSlime | P::ItemCobweb | P::ItemSnowball => {
                s.min_lifetime_ticks = 15;
                s.max_lifetime_ticks = 45;
                s.base_radius = 0.065;
                s.drag_per_sec = 1.1;
                s.gravity_per_sec2 = -9.8;
                if matches!(kind.canonical(), P::Item) {
                    s.payload_kind = Payload::ItemStack;
                }
            }
            P::Vibration => {
                s.min_lifetime_ticks = 20;
                s.max_lifetime_ticks = 100;
                s.base_radius = 0.08;
                s.motion = M::Swirl;
                s.payload_kind = Payload::Vibration;
                s.drag_per_sec = 0.0;
                s.gravity_per_sec2 = 0.0;
                s.fullbright = true;
                s.tint_rgba = [0.2, 0.9, 1.0, 1.0];
            }
            P::LargeSmoke | P::Smoke | P::CampfireCosySmoke | P::CampfireSignalSmoke => {
                s.min_lifetime_ticks = 45;
                s.max_lifetime_ticks = if matches!(kind.canonical(), P::CampfireSignalSmoke) {
                    180
                } else {
                    120
                };
                s.base_radius = if matches!(kind.canonical(), P::LargeSmoke) { 0.18 } else { 0.14 };
                s.size_curve = Curve::Grow;
                s.motion = M::Buoyant;
                s.drag_per_sec = 0.8;
                s.gravity_per_sec2 = 0.15;
                s.tint_rgba = [0.35, 0.35, 0.35, 0.8];
            }
            P::Mycelium | P::Note | P::Portal | P::ReversePortal | P::TotemOfUndying => {
                s.min_lifetime_ticks = 25;
                s.max_lifetime_ticks = 90;
                s.base_radius = 0.075;
                s.motion = M::Swirl;
                s.drag_per_sec = 1.0;
                s.gravity_per_sec2 = 0.0;
                s.fullbright = matches!(kind.canonical(), P::TotemOfUndying);
                s.tint_rgba = match kind.canonical() {
                    P::Note => [0.2, 1.0, 0.35, 1.0],
                    P::Mycelium => [0.65, 0.45, 0.75, 0.9],
                    P::TotemOfUndying => [1.0, 0.85, 0.2, 1.0],
                    _ => [0.55, 0.2, 0.9, 0.95],
                };
            }
            P::SquidInk | P::GlowSquidInk => {
                s.min_lifetime_ticks = 25;
                s.max_lifetime_ticks = 80;
                s.base_radius = 0.12;
                s.motion = M::Buoyant;
                s.drag_per_sec = 0.7;
                s.gravity_per_sec2 = 0.15;
                s.fullbright = matches!(kind.canonical(), P::GlowSquidInk);
                s.tint_rgba = if matches!(kind.canonical(), P::GlowSquidInk) {
                    [0.15, 0.85, 0.8, 0.95]
                } else {
                    [0.03, 0.04, 0.08, 0.95]
                };
            }
            P::DrippingHoney
            | P::FallingHoney
            | P::LandingHoney
            | P::FallingNectar
            | P::FallingSporeBlossom
            | P::SporeBlossomAir => {
                s.min_lifetime_ticks = 20;
                s.max_lifetime_ticks = 100;
                s.base_radius = 0.06;
                s.motion = if matches!(kind.canonical(), P::FallingSporeBlossom | P::SporeBlossomAir) {
                    M::Flutter
                } else {
                    M::Linear
                };
                s.drag_per_sec = 0.25;
                s.gravity_per_sec2 = -5.5;
                s.tint_rgba = if matches!(kind.canonical(), P::FallingSporeBlossom | P::SporeBlossomAir) {
                    [0.55, 0.9, 0.45, 0.95]
                } else {
                    [1.0, 0.65, 0.1, 1.0]
                };
            }
            P::Ash
            | P::CrimsonSpore
            | P::WarpedSpore
            | P::WhiteAsh
            | P::Snowflake => {
                s.min_lifetime_ticks = 40;
                s.max_lifetime_ticks = 140;
                s.base_radius = if matches!(kind.canonical(), P::Snowflake) { 0.065 } else { 0.055 };
                s.motion = M::Flutter;
                s.drag_per_sec = 0.4;
                s.gravity_per_sec2 = if matches!(kind.canonical(), P::Snowflake) { -1.6 } else { -0.7 };
                s.tint_rgba = match kind.canonical() {
                    P::CrimsonSpore => [0.75, 0.15, 0.2, 0.9],
                    P::WarpedSpore => [0.1, 0.65, 0.65, 0.9],
                    P::Snowflake | P::WhiteAsh => [0.92, 0.95, 1.0, 0.95],
                    _ => [0.45, 0.43, 0.40, 0.9],
                };
            }
            P::DrippingObsidianTear | P::FallingObsidianTear | P::LandingObsidianTear => {
                s.min_lifetime_ticks = 20;
                s.max_lifetime_ticks = 80;
                s.base_radius = 0.06;
                s.drag_per_sec = 0.25;
                s.gravity_per_sec2 = -8.0;
                s.tint_rgba = [0.35, 0.1, 0.55, 1.0];
            }
            P::WaxOn | P::WaxOff | P::Scrape => {
                s.min_lifetime_ticks = 8;
                s.max_lifetime_ticks = 25;
                s.base_radius = 0.055;
                s.drag_per_sec = 1.0;
                s.gravity_per_sec2 = -3.0;
                s.fullbright = matches!(kind.canonical(), P::WaxOn);
                s.tint_rgba = if matches!(kind.canonical(), P::Scrape) {
                    [0.75, 0.45, 0.18, 1.0]
                } else {
                    [1.0, 0.85, 0.35, 1.0]
                };
            }
            P::EggCrack => {
                s.min_lifetime_ticks = 15;
                s.max_lifetime_ticks = 35;
                s.base_radius = 0.07;
                s.drag_per_sec = 1.1;
                s.gravity_per_sec2 = -9.8;
                s.tint_rgba = [0.95, 0.9, 0.75, 1.0];
            }
            P::Dolphin => {
                s.min_lifetime_ticks = 20;
                s.max_lifetime_ticks = 70;
                s.base_radius = 0.07;
                s.motion = M::Buoyant;
                s.drag_per_sec = 0.8;
                s.gravity_per_sec2 = 0.5;
                s.tint_rgba = [0.25, 0.75, 0.55, 0.95];
            }
            P::TrialSpawnerDetectedPlayer
            | P::TrialSpawnerDetectedPlayerOminous
            | P::VaultConnection
            | P::OminousSpawning
            | P::RaidOmen
            | P::TrialOmen => {
                let ominous = matches!(
                    kind.canonical(),
                    P::TrialSpawnerDetectedPlayerOminous | P::OminousSpawning | P::RaidOmen | P::TrialOmen
                );
                s.min_lifetime_ticks = 15;
                s.max_lifetime_ticks = 60;
                s.base_radius = 0.11;
                s.size_curve = if matches!(kind.canonical(), P::VaultConnection) {
                    Curve::Constant
                } else {
                    Curve::Grow
                };
                s.motion = if matches!(kind.canonical(), P::VaultConnection) {
                    M::Swirl
                } else {
                    M::Shockwave
                };
                s.drag_per_sec = 0.9;
                s.gravity_per_sec2 = 0.0;
                s.fullbright = true;
                s.tint_rgba = if ominous {
                    [0.15, 0.55, 1.0, 1.0]
                } else {
                    [1.0, 0.45, 0.08, 1.0]
                };
            }
            // Legacy compatibility variants canonicalize before this match, so
            // no arm here can select them: they keep the spec `base` already
            // set and are listed only for exhaustiveness.
            P::BlockBreak
            | P::BlockDig
            | P::WaterSplash
            | P::RainDrop
            | P::SnowFlake
            | P::LightningFlash
            | P::PotionSwirl => {}
        }
        s
    }
}
/// Particle sprite/shader families. Canonical variants are in exact
/// protocol-767 registry order. The seven trailing legacy variants preserve
/// the original public API and canonicalize onto the protocol entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VanillaParticleKind {
    AngryVillager,
    Block,
    BlockMarker,
    Bubble,
    Cloud,
    Crit,
    DamageIndicator,
    DragonBreath,
    DrippingLava,
    FallingLava,
    LandingLava,
    DrippingWater,
    FallingWater,
    Dust,
    DustColorTransition,
    Effect,
    ElderGuardian,
    EnchantedHit,
    Enchant,
    EndRod,
    EntityEffect,
    ExplosionEmitter,
    Explosion,
    Gust,
    SmallGust,
    GustEmitterLarge,
    GustEmitterSmall,
    SonicBoom,
    FallingDust,
    Firework,
    Fishing,
    Flame,
    Infested,
    CherryLeaves,
    SculkSoul,
    SculkCharge,
    SculkChargePop,
    SoulFireFlame,
    Soul,
    Flash,
    HappyVillager,
    Composter,
    Heart,
    InstantEffect,
    Item,
    Vibration,
    ItemSlime,
    ItemCobweb,
    ItemSnowball,
    LargeSmoke,
    Lava,
    Mycelium,
    Note,
    Poof,
    Portal,
    Rain,
    Smoke,
    WhiteSmoke,
    Sneeze,
    Spit,
    SquidInk,
    SweepAttack,
    TotemOfUndying,
    Underwater,
    Splash,
    Witch,
    BubblePop,
    CurrentDown,
    BubbleColumnUp,
    Nautilus,
    Dolphin,
    CampfireCosySmoke,
    CampfireSignalSmoke,
    DrippingHoney,
    FallingHoney,
    LandingHoney,
    FallingNectar,
    FallingSporeBlossom,
    Ash,
    CrimsonSpore,
    WarpedSpore,
    SporeBlossomAir,
    DrippingObsidianTear,
    FallingObsidianTear,
    LandingObsidianTear,
    ReversePortal,
    WhiteAsh,
    SmallFlame,
    Snowflake,
    DrippingDripstoneLava,
    FallingDripstoneLava,
    DrippingDripstoneWater,
    FallingDripstoneWater,
    GlowSquidInk,
    Glow,
    WaxOn,
    WaxOff,
    ElectricSpark,
    Scrape,
    Shriek,
    EggCrack,
    DustPlume,
    TrialSpawnerDetectedPlayer,
    TrialSpawnerDetectedPlayerOminous,
    VaultConnection,
    DustPillar,
    OminousSpawning,
    RaidOmen,
    TrialOmen,
    // Backwards-compatible logical families from the original renderer.
    BlockBreak,
    BlockDig,
    WaterSplash,
    RainDrop,
    SnowFlake,
    LightningFlash,
    PotionSwirl,
}
/// Exact protocol-767 particle kinds indexed by registry id.
pub const PROTOCOL767_PARTICLE_KINDS: [VanillaParticleKind; PROTOCOL767_PARTICLE_COUNT] = [
    VanillaParticleKind::AngryVillager,
    VanillaParticleKind::Block,
    VanillaParticleKind::BlockMarker,
    VanillaParticleKind::Bubble,
    VanillaParticleKind::Cloud,
    VanillaParticleKind::Crit,
    VanillaParticleKind::DamageIndicator,
    VanillaParticleKind::DragonBreath,
    VanillaParticleKind::DrippingLava,
    VanillaParticleKind::FallingLava,
    VanillaParticleKind::LandingLava,
    VanillaParticleKind::DrippingWater,
    VanillaParticleKind::FallingWater,
    VanillaParticleKind::Dust,
    VanillaParticleKind::DustColorTransition,
    VanillaParticleKind::Effect,
    VanillaParticleKind::ElderGuardian,
    VanillaParticleKind::EnchantedHit,
    VanillaParticleKind::Enchant,
    VanillaParticleKind::EndRod,
    VanillaParticleKind::EntityEffect,
    VanillaParticleKind::ExplosionEmitter,
    VanillaParticleKind::Explosion,
    VanillaParticleKind::Gust,
    VanillaParticleKind::SmallGust,
    VanillaParticleKind::GustEmitterLarge,
    VanillaParticleKind::GustEmitterSmall,
    VanillaParticleKind::SonicBoom,
    VanillaParticleKind::FallingDust,
    VanillaParticleKind::Firework,
    VanillaParticleKind::Fishing,
    VanillaParticleKind::Flame,
    VanillaParticleKind::Infested,
    VanillaParticleKind::CherryLeaves,
    VanillaParticleKind::SculkSoul,
    VanillaParticleKind::SculkCharge,
    VanillaParticleKind::SculkChargePop,
    VanillaParticleKind::SoulFireFlame,
    VanillaParticleKind::Soul,
    VanillaParticleKind::Flash,
    VanillaParticleKind::HappyVillager,
    VanillaParticleKind::Composter,
    VanillaParticleKind::Heart,
    VanillaParticleKind::InstantEffect,
    VanillaParticleKind::Item,
    VanillaParticleKind::Vibration,
    VanillaParticleKind::ItemSlime,
    VanillaParticleKind::ItemCobweb,
    VanillaParticleKind::ItemSnowball,
    VanillaParticleKind::LargeSmoke,
    VanillaParticleKind::Lava,
    VanillaParticleKind::Mycelium,
    VanillaParticleKind::Note,
    VanillaParticleKind::Poof,
    VanillaParticleKind::Portal,
    VanillaParticleKind::Rain,
    VanillaParticleKind::Smoke,
    VanillaParticleKind::WhiteSmoke,
    VanillaParticleKind::Sneeze,
    VanillaParticleKind::Spit,
    VanillaParticleKind::SquidInk,
    VanillaParticleKind::SweepAttack,
    VanillaParticleKind::TotemOfUndying,
    VanillaParticleKind::Underwater,
    VanillaParticleKind::Splash,
    VanillaParticleKind::Witch,
    VanillaParticleKind::BubblePop,
    VanillaParticleKind::CurrentDown,
    VanillaParticleKind::BubbleColumnUp,
    VanillaParticleKind::Nautilus,
    VanillaParticleKind::Dolphin,
    VanillaParticleKind::CampfireCosySmoke,
    VanillaParticleKind::CampfireSignalSmoke,
    VanillaParticleKind::DrippingHoney,
    VanillaParticleKind::FallingHoney,
    VanillaParticleKind::LandingHoney,
    VanillaParticleKind::FallingNectar,
    VanillaParticleKind::FallingSporeBlossom,
    VanillaParticleKind::Ash,
    VanillaParticleKind::CrimsonSpore,
    VanillaParticleKind::WarpedSpore,
    VanillaParticleKind::SporeBlossomAir,
    VanillaParticleKind::DrippingObsidianTear,
    VanillaParticleKind::FallingObsidianTear,
    VanillaParticleKind::LandingObsidianTear,
    VanillaParticleKind::ReversePortal,
    VanillaParticleKind::WhiteAsh,
    VanillaParticleKind::SmallFlame,
    VanillaParticleKind::Snowflake,
    VanillaParticleKind::DrippingDripstoneLava,
    VanillaParticleKind::FallingDripstoneLava,
    VanillaParticleKind::DrippingDripstoneWater,
    VanillaParticleKind::FallingDripstoneWater,
    VanillaParticleKind::GlowSquidInk,
    VanillaParticleKind::Glow,
    VanillaParticleKind::WaxOn,
    VanillaParticleKind::WaxOff,
    VanillaParticleKind::ElectricSpark,
    VanillaParticleKind::Scrape,
    VanillaParticleKind::Shriek,
    VanillaParticleKind::EggCrack,
    VanillaParticleKind::DustPlume,
    VanillaParticleKind::TrialSpawnerDetectedPlayer,
    VanillaParticleKind::TrialSpawnerDetectedPlayerOminous,
    VanillaParticleKind::VaultConnection,
    VanillaParticleKind::DustPillar,
    VanillaParticleKind::OminousSpawning,
    VanillaParticleKind::RaidOmen,
    VanillaParticleKind::TrialOmen,
];
impl VanillaParticleKind {
    /// Canonical protocol variant for this kind. Legacy logical families map
    /// to their closest exact vanilla particle entry.
    pub const fn canonical(self) -> Self {
        match self {
            Self::BlockBreak | Self::BlockDig => Self::Block,
            Self::WaterSplash => Self::Splash,
            Self::RainDrop => Self::Rain,
            Self::SnowFlake => Self::Snowflake,
            Self::LightningFlash => Self::Flash,
            Self::PotionSwirl => Self::Effect,
            _ => self,
        }
    }
    /// Resolve one protocol-767 registry id (`0..=108`).
    pub fn from_protocol_id(protocol_id: u8) -> Option<Self> {
        PROTOCOL767_PARTICLE_KINDS.get(usize::from(protocol_id)).copied()
    }
    /// Resolve a vanilla registry name. Two common 1.21 documentation aliases
    /// (`trial_spawner_detection*`) are accepted in addition to the exact wire
    /// names (`trial_spawner_detected_player*`).
    pub fn from_registry_name(name: &str) -> Option<Self> {
        let name = name.strip_prefix("minecraft:").unwrap_or(name);
        Some(match name {
            "angry_villager" => Self::AngryVillager,
            "block" => Self::Block,
            "block_marker" => Self::BlockMarker,
            "bubble" => Self::Bubble,
            "cloud" => Self::Cloud,
            "crit" => Self::Crit,
            "damage_indicator" => Self::DamageIndicator,
            "dragon_breath" => Self::DragonBreath,
            "dripping_lava" => Self::DrippingLava,
            "falling_lava" => Self::FallingLava,
            "landing_lava" => Self::LandingLava,
            "dripping_water" => Self::DrippingWater,
            "falling_water" => Self::FallingWater,
            "dust" => Self::Dust,
            "dust_color_transition" => Self::DustColorTransition,
            "effect" => Self::Effect,
            "elder_guardian" => Self::ElderGuardian,
            "enchanted_hit" => Self::EnchantedHit,
            "enchant" => Self::Enchant,
            "end_rod" => Self::EndRod,
            "entity_effect" => Self::EntityEffect,
            "explosion_emitter" => Self::ExplosionEmitter,
            "explosion" => Self::Explosion,
            "gust" => Self::Gust,
            "small_gust" => Self::SmallGust,
            "gust_emitter_large" => Self::GustEmitterLarge,
            "gust_emitter_small" => Self::GustEmitterSmall,
            "sonic_boom" => Self::SonicBoom,
            "falling_dust" => Self::FallingDust,
            "firework" => Self::Firework,
            "fishing" => Self::Fishing,
            "flame" => Self::Flame,
            "infested" => Self::Infested,
            "cherry_leaves" => Self::CherryLeaves,
            "sculk_soul" => Self::SculkSoul,
            "sculk_charge" => Self::SculkCharge,
            "sculk_charge_pop" => Self::SculkChargePop,
            "soul_fire_flame" => Self::SoulFireFlame,
            "soul" => Self::Soul,
            "flash" => Self::Flash,
            "happy_villager" => Self::HappyVillager,
            "composter" => Self::Composter,
            "heart" => Self::Heart,
            "instant_effect" => Self::InstantEffect,
            "item" => Self::Item,
            "vibration" => Self::Vibration,
            "item_slime" => Self::ItemSlime,
            "item_cobweb" => Self::ItemCobweb,
            "item_snowball" => Self::ItemSnowball,
            "large_smoke" => Self::LargeSmoke,
            "lava" => Self::Lava,
            "mycelium" => Self::Mycelium,
            "note" => Self::Note,
            "poof" => Self::Poof,
            "portal" => Self::Portal,
            "rain" => Self::Rain,
            "smoke" => Self::Smoke,
            "white_smoke" => Self::WhiteSmoke,
            "sneeze" => Self::Sneeze,
            "spit" => Self::Spit,
            "squid_ink" => Self::SquidInk,
            "sweep_attack" => Self::SweepAttack,
            "totem_of_undying" => Self::TotemOfUndying,
            "underwater" => Self::Underwater,
            "splash" => Self::Splash,
            "witch" => Self::Witch,
            "bubble_pop" => Self::BubblePop,
            "current_down" => Self::CurrentDown,
            "bubble_column_up" => Self::BubbleColumnUp,
            "nautilus" => Self::Nautilus,
            "dolphin" => Self::Dolphin,
            "campfire_cosy_smoke" => Self::CampfireCosySmoke,
            "campfire_signal_smoke" => Self::CampfireSignalSmoke,
            "dripping_honey" => Self::DrippingHoney,
            "falling_honey" => Self::FallingHoney,
            "landing_honey" => Self::LandingHoney,
            "falling_nectar" => Self::FallingNectar,
            "falling_spore_blossom" => Self::FallingSporeBlossom,
            "ash" => Self::Ash,
            "crimson_spore" => Self::CrimsonSpore,
            "warped_spore" => Self::WarpedSpore,
            "spore_blossom_air" => Self::SporeBlossomAir,
            "dripping_obsidian_tear" => Self::DrippingObsidianTear,
            "falling_obsidian_tear" => Self::FallingObsidianTear,
            "landing_obsidian_tear" => Self::LandingObsidianTear,
            "reverse_portal" => Self::ReversePortal,
            "white_ash" => Self::WhiteAsh,
            "small_flame" => Self::SmallFlame,
            "snowflake" => Self::Snowflake,
            "dripping_dripstone_lava" => Self::DrippingDripstoneLava,
            "falling_dripstone_lava" => Self::FallingDripstoneLava,
            "dripping_dripstone_water" => Self::DrippingDripstoneWater,
            "falling_dripstone_water" => Self::FallingDripstoneWater,
            "glow_squid_ink" => Self::GlowSquidInk,
            "glow" => Self::Glow,
            "wax_on" => Self::WaxOn,
            "wax_off" => Self::WaxOff,
            "electric_spark" => Self::ElectricSpark,
            "scrape" => Self::Scrape,
            "shriek" => Self::Shriek,
            "egg_crack" => Self::EggCrack,
            "dust_plume" => Self::DustPlume,
            "trial_spawner_detected_player" | "trial_spawner_detection" => {
                Self::TrialSpawnerDetectedPlayer
            }
            "trial_spawner_detected_player_ominous" | "trial_spawner_detection_ominous" => {
                Self::TrialSpawnerDetectedPlayerOminous
            }
            "vault_connection" => Self::VaultConnection,
            "dust_pillar" => Self::DustPillar,
            "ominous_spawning" => Self::OminousSpawning,
            "raid_omen" => Self::RaidOmen,
            "trial_omen" => Self::TrialOmen,
            _ => return None,
        })
    }
    /// Exact unnamespaced vanilla registry name of the canonical kind.
    pub fn registry_name(self) -> &'static str {
        match self.canonical() {
            Self::AngryVillager => "angry_villager",
            Self::Block => "block",
            Self::BlockMarker => "block_marker",
            Self::Bubble => "bubble",
            Self::Cloud => "cloud",
            Self::Crit => "crit",
            Self::DamageIndicator => "damage_indicator",
            Self::DragonBreath => "dragon_breath",
            Self::DrippingLava => "dripping_lava",
            Self::FallingLava => "falling_lava",
            Self::LandingLava => "landing_lava",
            Self::DrippingWater => "dripping_water",
            Self::FallingWater => "falling_water",
            Self::Dust => "dust",
            Self::DustColorTransition => "dust_color_transition",
            Self::Effect => "effect",
            Self::ElderGuardian => "elder_guardian",
            Self::EnchantedHit => "enchanted_hit",
            Self::Enchant => "enchant",
            Self::EndRod => "end_rod",
            Self::EntityEffect => "entity_effect",
            Self::ExplosionEmitter => "explosion_emitter",
            Self::Explosion => "explosion",
            Self::Gust => "gust",
            Self::SmallGust => "small_gust",
            Self::GustEmitterLarge => "gust_emitter_large",
            Self::GustEmitterSmall => "gust_emitter_small",
            Self::SonicBoom => "sonic_boom",
            Self::FallingDust => "falling_dust",
            Self::Firework => "firework",
            Self::Fishing => "fishing",
            Self::Flame => "flame",
            Self::Infested => "infested",
            Self::CherryLeaves => "cherry_leaves",
            Self::SculkSoul => "sculk_soul",
            Self::SculkCharge => "sculk_charge",
            Self::SculkChargePop => "sculk_charge_pop",
            Self::SoulFireFlame => "soul_fire_flame",
            Self::Soul => "soul",
            Self::Flash => "flash",
            Self::HappyVillager => "happy_villager",
            Self::Composter => "composter",
            Self::Heart => "heart",
            Self::InstantEffect => "instant_effect",
            Self::Item => "item",
            Self::Vibration => "vibration",
            Self::ItemSlime => "item_slime",
            Self::ItemCobweb => "item_cobweb",
            Self::ItemSnowball => "item_snowball",
            Self::LargeSmoke => "large_smoke",
            Self::Lava => "lava",
            Self::Mycelium => "mycelium",
            Self::Note => "note",
            Self::Poof => "poof",
            Self::Portal => "portal",
            Self::Rain => "rain",
            Self::Smoke => "smoke",
            Self::WhiteSmoke => "white_smoke",
            Self::Sneeze => "sneeze",
            Self::Spit => "spit",
            Self::SquidInk => "squid_ink",
            Self::SweepAttack => "sweep_attack",
            Self::TotemOfUndying => "totem_of_undying",
            Self::Underwater => "underwater",
            Self::Splash => "splash",
            Self::Witch => "witch",
            Self::BubblePop => "bubble_pop",
            Self::CurrentDown => "current_down",
            Self::BubbleColumnUp => "bubble_column_up",
            Self::Nautilus => "nautilus",
            Self::Dolphin => "dolphin",
            Self::CampfireCosySmoke => "campfire_cosy_smoke",
            Self::CampfireSignalSmoke => "campfire_signal_smoke",
            Self::DrippingHoney => "dripping_honey",
            Self::FallingHoney => "falling_honey",
            Self::LandingHoney => "landing_honey",
            Self::FallingNectar => "falling_nectar",
            Self::FallingSporeBlossom => "falling_spore_blossom",
            Self::Ash => "ash",
            Self::CrimsonSpore => "crimson_spore",
            Self::WarpedSpore => "warped_spore",
            Self::SporeBlossomAir => "spore_blossom_air",
            Self::DrippingObsidianTear => "dripping_obsidian_tear",
            Self::FallingObsidianTear => "falling_obsidian_tear",
            Self::LandingObsidianTear => "landing_obsidian_tear",
            Self::ReversePortal => "reverse_portal",
            Self::WhiteAsh => "white_ash",
            Self::SmallFlame => "small_flame",
            Self::Snowflake => "snowflake",
            Self::DrippingDripstoneLava => "dripping_dripstone_lava",
            Self::FallingDripstoneLava => "falling_dripstone_lava",
            Self::DrippingDripstoneWater => "dripping_dripstone_water",
            Self::FallingDripstoneWater => "falling_dripstone_water",
            Self::GlowSquidInk => "glow_squid_ink",
            Self::Glow => "glow",
            Self::WaxOn => "wax_on",
            Self::WaxOff => "wax_off",
            Self::ElectricSpark => "electric_spark",
            Self::Scrape => "scrape",
            Self::Shriek => "shriek",
            Self::EggCrack => "egg_crack",
            Self::DustPlume => "dust_plume",
            Self::TrialSpawnerDetectedPlayer => "trial_spawner_detected_player",
            Self::TrialSpawnerDetectedPlayerOminous => "trial_spawner_detected_player_ominous",
            Self::VaultConnection => "vault_connection",
            Self::DustPillar => "dust_pillar",
            Self::OminousSpawning => "ominous_spawning",
            Self::RaidOmen => "raid_omen",
            Self::TrialOmen => "trial_omen",
            // `canonical()` above already mapped every legacy variant onto an
            // exact registry entry, so these arms cannot be selected; asking
            // the canonical kind keeps the answer correct if that ever changes.
            Self::BlockBreak
            | Self::BlockDig
            | Self::WaterSplash
            | Self::RainDrop
            | Self::SnowFlake
            | Self::LightningFlash
            | Self::PotionSwirl => self.canonical().registry_name(),
        }
    }
    /// Protocol-767 registry id. Legacy logical kinds report the id of their
    /// canonical vanilla equivalent.
    pub fn protocol_id(self) -> u8 {
        let canonical = self.canonical();
        PROTOCOL767_PARTICLE_KINDS
            .iter()
            .position(|kind| *kind == canonical)
            .expect("every canonical particle kind is in the protocol table") as u8
    }
    /// Static visual and physical specification for this particle.
    pub fn spec(self) -> VanillaParticleSpec {
        VanillaParticleSpec::for_kind(self)
    }
    /// Linear drag in inverse seconds and upward-positive gravity in blocks/s².
    fn physics(self) -> (f64, f64) {
        let spec = self.spec();
        (spec.drag_per_sec, spec.gravity_per_sec2)
    }
    /// Billboard half-size in blocks at age zero, prior to lifetime scaling.
    fn radius(self) -> f32 {
        self.spec().base_radius
    }
}
/// Optional typed payload carried by data-driven vanilla particles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VanillaParticlePayload {
    None,
    BlockState(u32),
    ItemStack(u32),
    Dust { rgb: [f32; 3], scale: f32 },
    DustColorTransition { from_rgb: [f32; 3], to_rgb: [f32; 3], scale: f32 },
    Vibration { origin: [f32; 3], destination: [f32; 3], travel_ticks: u16 },
    EntityEffect { rgba: [f32; 4] },
    SculkCharge { roll: f32 },
    Shriek { delay_ticks: u32 },
}
impl VanillaParticlePayload {
    fn kind(self) -> VanillaParticlePayloadKind {
        match self {
            Self::None => VanillaParticlePayloadKind::None,
            Self::BlockState(_) => VanillaParticlePayloadKind::BlockState,
            Self::ItemStack(_) => VanillaParticlePayloadKind::ItemStack,
            Self::Dust { .. } => VanillaParticlePayloadKind::Dust,
            Self::DustColorTransition { .. } => VanillaParticlePayloadKind::DustColorTransition,
            Self::Vibration { .. } => VanillaParticlePayloadKind::Vibration,
            Self::EntityEffect { .. } => VanillaParticlePayloadKind::EntityEffect,
            Self::SculkCharge { .. } => VanillaParticlePayloadKind::SculkCharge,
            Self::Shriek { .. } => VanillaParticlePayloadKind::Shriek,
        }
    }
    fn validate(self) -> bool {
        match self {
            Self::None | Self::BlockState(_) | Self::ItemStack(_) => true,
            Self::Dust { rgb, scale } => {
                rgb.iter().all(|v| v.is_finite()) && scale.is_finite() && scale > 0.0
            }
            Self::DustColorTransition { from_rgb, to_rgb, scale } => {
                from_rgb.iter().chain(to_rgb.iter()).all(|v| v.is_finite())
                    && scale.is_finite()
                    && scale > 0.0
            }
            Self::Vibration { origin, destination, travel_ticks } => {
                travel_ticks > 0
                    && origin.iter().chain(destination.iter()).all(|v| v.is_finite())
            }
            Self::EntityEffect { rgba } => rgba.iter().all(|v| v.is_finite()),
            Self::SculkCharge { roll } => roll.is_finite(),
            Self::Shriek { delay_ticks } => delay_ticks <= 0x7fff_ffff,
        }
    }
}
fn default_particle_payload(
    kind: VanillaParticleKind,
    color: [f32; 4],
    pos: [f32; 3],
) -> VanillaParticlePayload {
    match kind.spec().payload_kind {
        VanillaParticlePayloadKind::None => VanillaParticlePayload::None,
        VanillaParticlePayloadKind::ItemStack => VanillaParticlePayload::ItemStack(0),
        VanillaParticlePayloadKind::BlockState => VanillaParticlePayload::BlockState(0),
        VanillaParticlePayloadKind::Dust => VanillaParticlePayload::Dust {
            rgb: [color[0], color[1], color[2]],
            scale: 1.0,
        },
        VanillaParticlePayloadKind::DustColorTransition => VanillaParticlePayload::DustColorTransition {
            from_rgb: [0.2, 0.9, 1.0],
            to_rgb: [0.8, 0.2, 1.0],
            scale: 1.0,
        },
        VanillaParticlePayloadKind::Vibration => VanillaParticlePayload::Vibration {
            origin: pos,
            destination: pos,
            travel_ticks: 20,
        },
        VanillaParticlePayloadKind::EntityEffect => {
            VanillaParticlePayload::EntityEffect { rgba: color }
        }
        VanillaParticlePayloadKind::SculkCharge => VanillaParticlePayload::SculkCharge { roll: 0.0 },
        VanillaParticlePayloadKind::Shriek => VanillaParticlePayload::Shriek { delay_ticks: 0 },
    }
}
/// `Particle.tick`'s 20 Hz recurrence state, ported from the pinned 1.21.1
/// client jar (`gcn.a()V` / `gcn.a(DDD)V`). Vanilla advances these fields in a
/// fixed operation order — gravity, collision-clipped move, the blocked-Y
/// speed-up, friction, then the on-ground drag — so a closed-form drag
/// integrator cannot reproduce the trajectory
/// (`audit/gfx-particles-effects-jar-audit-20261129.md` PL-1/PL-2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VanillaParticleTicks {
    /// Render position — the AABB *bottom* centre, `setLocationFromBoundingbox`.
    pub pos: [f64; 3],
    /// `xd`/`yd`/`zd` in blocks per tick.
    pub vel: [f64; 3],
    /// Vanilla `gravity`: `yd -= 0.04 * gravity` before every move.
    pub gravity: f32,
    /// Vanilla `friction`, `0.98` unless a class overrides it.
    pub friction: f32,
    /// `Particle.onGround`, latched by the move.
    pub on_ground: bool,
    /// `Particle.stoppedByCollision`: a blocked Y move freezes the particle.
    pub stopped_by_collision: bool,
    /// Integrated ticks (`Particle.age`) and the lifetime it removes at.
    pub age: u32,
    pub lifetime: u32,
    /// 20 Hz ticks [`VanillaParticleWorld::step`] has already run.
    pub integrated: u32,
}
impl VanillaParticleTicks {
    /// Vanilla `Particle.setPos` AABB: `p`/`q` are the `0.2F × 0.2F`
    /// `setSize` values the base constructor passes, with the *bottom* on `y`.
    fn bounds(&self) -> [f64; 6] {
        let (x, y, z) = (self.pos[0], self.pos[1], self.pos[2]);
        [x - 0.1, y, z - 0.1, x + 0.1, y + 0.2, z + 0.1]
    }
    /// Run `count` whole `Particle.tick()` steps. `blocks` is the
    /// `CollisionGetter.getBlockCollisions` stand-in: given
    /// `[min_x, min_y, min_z, max_x, max_y, max_z]` it returns the block boxes
    /// in that sweep. Returns `false` once the lifetime is spent — the tick
    /// vanilla calls `remove()` on, after which no further tick runs.
    pub fn run_ticks<F>(&mut self, count: u32, blocks: &mut F) -> bool
    where
        F: FnMut([f64; 6]) -> Vec<[f64; 6]>,
    {
        self.run_ticks_with_speed_up(count, blocks, false)
    }
    /// [`Self::run_ticks`] with `Particle.speedUpWhenYMotionIsBlocked`.
    pub fn run_ticks_with_speed_up<F>(&mut self, count: u32, blocks: &mut F, speed_up: bool) -> bool
    where
        F: FnMut([f64; 6]) -> Vec<[f64; 6]>,
    {
        for _ in 0..count {
            if !particle_tick(self, blocks, speed_up) {
                return false;
            }
        }
        true
    }
}
/// Vanilla `TerrainParticle` state: the block-sprite sub-cell it picks at
/// spawn, the `SingleQuadParticle.quadSize` it halves, and the recurrence that
/// replaces the shared closed-form integrator for block debris.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VanillaTerrainParticle {
    /// Block-sprite atlas rect in `[u_min, v_min, u_max, v_max]` order — the
    /// `TextureAtlasSprite` the block's `particle` material resolves to. `None`
    /// keeps the particle's own atlas sprite.
    pub sprite: Option<[f32; 4]>,
    /// `TerrainParticle.uo` / `.vo`: `random.nextFloat() * 3.0F`, the `0..3`
    /// sub-cell the `/4.0F` UV lookup indexes.
    pub sub_cell: [f32; 2],
    /// `SingleQuadParticle.quadSize` after `TerrainParticle`'s `/= 2.0F`.
    /// Vanilla emits the quad at `±quadSize` around the position, so this is
    /// the billboard half-size and carries no size-over-life curve.
    pub quad_size: f32,
    /// `Particle.tick` recurrence state.
    pub ticks: VanillaParticleTicks,
    /// `Particle.speedUpWhenYMotionIsBlocked`.
    pub speed_up_when_y_blocked: bool,
}
impl VanillaTerrainParticle {
    /// `TerrainParticle.getU0()..getV1()`: the `/4.0F` sub-cell of the block
    /// sprite as a `[u_min, v_min, u_max, v_max]` rect. Vanilla's `getU0` is
    /// `sprite.getU((uo + 1.0F) / 4.0F)` (the *upper* edge, because
    /// `renderVertex` maps it to the `-1` corner); the quad struct here stores
    /// min/max order, so that becomes `u_max`.
    pub fn uv_rect(&self) -> Option<[f32; 4]> {
        let [u0, v0, u1, v1] = self.sprite?;
        let fu0 = self.sub_cell[0] / 4.0;
        let fu1 = (self.sub_cell[0] + 1.0) / 4.0;
        let fv0 = self.sub_cell[1] / 4.0;
        let fv1 = (self.sub_cell[1] + 1.0) / 4.0;
        Some([
            u0 + (u1 - u0) * fu0,
            v0 + (v1 - v0) * fv0,
            u0 + (u1 - u0) * fu1,
            v0 + (v1 - v0) * fv1,
        ])
    }
}
/// Vanilla `BreakingItemParticle` state: item-sprite sub-cell, halved
/// `quadSize`, and the shared `Particle.tick` recurrence.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VanillaItemParticle {
    pub sprite: Option<[f32; 4]>,
    pub sub_cell: [f32; 2],
    pub quad_size: f32,
    pub ticks: VanillaParticleTicks,
    pub speed_up_when_y_blocked: bool,
}
impl VanillaItemParticle {
    pub fn uv_rect(&self) -> Option<[f32; 4]> {
        let [u0, v0, u1, v1] = self.sprite?;
        let fu0 = self.sub_cell[0] / 4.0;
        let fu1 = (self.sub_cell[0] + 1.0) / 4.0;
        let fv0 = self.sub_cell[1] / 4.0;
        let fv1 = (self.sub_cell[1] + 1.0) / 4.0;
        Some([
            u0 + (u1 - u0) * fu0,
            v0 + (v1 - v0) * fv0,
            u0 + (u1 - u0) * fu1,
            v0 + (v1 - v0) * fv1,
        ])
    }
}
/// One live particle's state, exposed for direct GPU staging and inspection.
/// Original values are retained in f64 so integration never accumulates
/// position/velocity error across different frame partitions.
#[derive(Clone, Debug, PartialEq)]
pub struct VanillaParticle {
    pub kind: VanillaParticleKind,
    pub pos: [f32; 3],
    pub vel: [f32; 3],
    pub color: [f32; 4],
    pub age_secs: f32,
    pub max_age_secs: f32,
    pub payload: VanillaParticlePayload,
    /// Block debris state, present for vanilla `TerrainParticle`s.
    pub terrain: Option<VanillaTerrainParticle>,
    /// Item debris state, present for vanilla `BreakingItemParticle`s.
    pub item: Option<VanillaItemParticle>,
    /// Firework family state — `FireworkParticles.SparkParticle` or
    /// `OverlayParticle`. Those classes move and size themselves on whole 20 Hz
    /// ticks with per-particle state the shared spec cannot carry, so they skip
    /// the closed-form integrator below.
    pub firework: Option<VanillaFireworkState>,
    origin: [f64; 3],
    initial_velocity: [f64; 3],
    elapsed: f64,
    size_scale: f32,
    motion_phase: f32,
    /// Child-spawn stream for the emitter kinds.
    emit_state: u64,
    /// How many of the kind's 20 Hz ticks have already spawned children.
    emitted_ticks: u16,
}
/// Per-spawn values vanilla derives from the spawn call itself rather than
/// from a particle payload.
#[derive(Clone, Copy, Debug)]
struct VanillaParticleSpawn {
    /// Sprite tint the constructor resolves before the payload is inspected.
    color: [f32; 4],
    /// Explicit size multiplier — vanilla `quadSize` over the spec radius.
    size_scale: Option<f32>,
    /// Child-spawn stream for the emitter kinds.
    stream_seed: Option<u64>,
}
impl VanillaParticleSpawn {
    fn tinted(color: [f32; 4]) -> Self {
        Self {
            color,
            size_scale: None,
            stream_seed: None,
        }
    }
}
/// A camera-aligned CCW quad, ready for GPU vertex expansion or upload.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VanillaParticleQuad {
    pub kind: VanillaParticleKind,
    pub positions: [[f32; 3]; 4],
    pub uv: [[f32; 2]; 4],
    pub color: [f32; 4],
}
impl VanillaParticleQuad {
    /// `ParticleRenderType.TERRAIN_SHEET` — vanilla draws `block` debris from
    /// the *blocks* atlas (the sprite is the block's own `particle` texture),
    /// which is a different bind than the particle sheet every other quad
    /// samples.
    pub fn is_terrain_sheet(&self) -> bool {
        matches!(self.kind.canonical(), VanillaParticleKind::Block | VanillaParticleKind::BlockMarker | VanillaParticleKind::DustPillar | VanillaParticleKind::Item | VanillaParticleKind::ItemSlime | VanillaParticleKind::ItemCobweb | VanillaParticleKind::ItemSnowball)
    }
}
impl VanillaParticle {
    fn start_delay_secs(&self) -> f64 {
        match self.payload {
            VanillaParticlePayload::Shriek { delay_ticks } => f64::from(delay_ticks) / 20.0,
            _ => 0.0,
        }
    }
    /// In-plane rotation for the CPU and instanced billboard paths.
    pub fn billboard_roll_rad(&self) -> f32 {
        match self.payload {
            VanillaParticlePayload::SculkCharge { roll } => roll,
            _ => 0.0,
        }
    }
    /// Lifetime progress used by animated sprites, tint and scale.
    pub fn normalized_age(&self) -> f32 {
        if self.max_age_secs > 0.0 {
            ber_unit(self.age_secs / self.max_age_secs)
        } else {
            1.0
        }
    }
    /// Age-scaled billboard half-size in blocks — the identical factor
    /// [`VanillaParticleWorld::billboard_quads`] multiplies the camera axes by.
    /// GPU-instanced paths pack this per particle instead of four expanded
    /// corners.
    pub fn billboard_half_size(&self) -> f32 {
        if self.elapsed < self.start_delay_secs() {
            return 0.0;
        }
        // The firework classes own their own quad schedule: `SparkParticle`
        // keeps the constructor's randomised `quadSize` for its whole life and
        // hides on its twinkle off-frames, `OverlayParticle` grows on
        // `7.1F * sin(...)`. Zero is the store's "no quad this frame".
        if let Some(firework) = &self.firework {
            return match firework {
                VanillaFireworkState::Spark { spark, ticks } => {
                    if spark.renders_at(ticks.age, ticks.lifetime) {
                        spark.quad_size
                    } else {
                        0.0
                    }
                }
                VanillaFireworkState::Flash { flash, ticks } => {
                    let age_partial = ticks.age as f32 + self.intra_tick_ticks();
                    // `gbx$b.b(F)F` is signed and `-5.0205` on the spawn tick.
                    // Vanilla spends that sign on `Vector3f.mul` where the four
                    // corners are centre-symmetric, so it draws the same quad
                    // mirrored; the store carries the extent and keeps its zero
                    // "no quad this frame" only for the real zero crossing.
                    flash.quad_size_at(age_partial).abs()
                }
            };
        }
        // `SingleQuadParticle.getQuadSize` has no size-over-life term, and
        // `TerrainParticle` halves `quadSize` once in its constructor.
        if let Some(terrain) = self.terrain {
            return terrain.quad_size;
        }
        if let Some(item) = self.item {
            return item.quad_size;
        }
        self.kind.radius()
            * self.size_scale
            * self.kind.spec().size_curve.scale(self.normalized_age())
    }
    /// Fraction of the current 20 Hz tick already elapsed — vanilla's
    /// `partialTick` argument to `getQuadSize`/`render`.
    fn intra_tick_ticks(&self) -> f32 {
        let ticks = self.elapsed * 20.0;
        (ticks - ticks.floor()) as f32
    }
    /// Color at the current age, including `dust_color_transition`'s vanilla
    /// source-to-target interpolation.
    ///
    /// Payload colours are gamma-encoded bytes (`DustParticleOptions` builds
    /// `new Vector3f(red/255, green/255, blue/255)`) and vanilla multiplies
    /// them into a gamma sprite. The sprite here is sRGB-decoded, so the
    /// payload lanes cross the boundary once, at this producer: the alpha lane
    /// is never gamma-encoded and passes through untouched, and the
    /// interpolation stays in vanilla's gamma space so the transition timing is
    /// unchanged. Sprite tints (`VanillaParticleSpec::tint_rgba`) are authored
    /// in this crate rather than on the wire and keep their own space.
    pub fn color_at_age(&self) -> [f32; 4] {
        // `SimpleAnimatedParticle.tick()` fades a spark toward its
        // `setFadeColor` target after half life and drains its alpha linearly;
        // `OverlayParticle.render` walks `0.6F - (age + partial - 1) * 0.125F`.
        // Both are gamma-authored on the wire, so they cross into linear light
        // here exactly once, like every other payload colour.
        if let Some(firework) = &self.firework {
            return match firework {
                VanillaFireworkState::Spark { spark, ticks } => {
                    let rgb = particle_color_linear(spark.color_at(ticks.age, ticks.lifetime));
                    let alpha = spark.alpha_at(ticks.age, ticks.lifetime).clamp(0.0, 1.0);
                    [rgb[0], rgb[1], rgb[2], alpha]
                }
                VanillaFireworkState::Flash { flash, ticks } => {
                    let age_partial = ticks.age as f32 + self.intra_tick_ticks();
                    [
                        self.color[0],
                        self.color[1],
                        self.color[2],
                        flash.alpha_at(age_partial),
                    ]
                }
            };
        }
        let t = self.normalized_age();
        match self.payload {
            VanillaParticlePayload::DustColorTransition {
                from_rgb, to_rgb, ..
            } => {
                let rgb = std::array::from_fn(|channel| {
                    from_rgb[channel] + (to_rgb[channel] - from_rgb[channel]) * t
                });
                let rgb = particle_color_linear(rgb);
                [rgb[0], rgb[1], rgb[2], self.color[3]]
            }
            VanillaParticlePayload::Dust { rgb, .. } => {
                let rgb = particle_color_linear(rgb);
                [rgb[0], rgb[1], rgb[2], self.color[3]]
            }
            VanillaParticlePayload::EntityEffect { rgba } => {
                let rgb = particle_color_linear([rgba[0], rgba[1], rgba[2]]);
                [rgb[0], rgb[1], rgb[2], rgba[3]]
            }
            _ => self.color,
        }
    }
}
/// Decode one gamma-authored `0..=1` particle colour triple into linear light.
fn particle_color_linear(rgb: [f32; 3]) -> [f32; 3] {
    rgb.map(crate::color::srgb_to_linear)
}
/// One decoded `level_particles` body — the packet fields
/// [`VanillaParticleWorld::spawn_level_particle`] spawns from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VanillaLevelParticleBurst {
    /// Palette particle id (`0..=108`); anything else is a Mod particle and
    /// the store rejects it.
    pub protocol_id: u8,
    /// Packet `x`/`y`/`z`.
    pub pos: [f64; 3],
    /// Packet `xDist`/`yDist`/`zDist` — the per-axis position spread.
    pub spread: [f32; 3],
    /// Packet `maxSpeed` — the velocity scale.
    pub max_speed: f32,
    /// Packet `count`: `0` is the single directional burst, `> 0` the
    /// Gaussian scatter, `< 0` nothing.
    pub count: i32,
    /// Deterministic jitter stream selector.
    pub seed: u64,
    /// Decoded particle-specific payload.
    pub payload: VanillaParticlePayload,
}
/// FIFO particle pool. Identical calls produce identical meshes and states.
/// The oldest live particle is evicted when a spawn exceeds the fixed cap.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VanillaParticleWorld {
    particles: VecDeque<VanillaParticle>,
    /// `FireworkParticles.Starter` instances and their sound cues. Starters are
    /// not registry particles, so they are not in the FIFO.
    firework: FireworkRuntime,
}
impl VanillaParticleWorld {
    pub fn new() -> Self {
        Self {
            particles: VecDeque::with_capacity(MAX_VANILLA_PARTICLES),
            firework: FireworkRuntime::default(),
        }
    }
    /// Install the generated `FireworkExplosion$Shape` facts. Until this runs,
    /// [`Self::spawn_firework_starter`] refuses every explosion — the
    /// documented no-fact path.
    pub fn set_firework_facts(&mut self, facts: FireworkFacts) {
        self.firework.set_facts(Arc::new(facts));
    }
    pub fn firework_facts(&self) -> Option<&FireworkFacts> {
        self.firework.facts()
    }
    pub fn firework(&self) -> &FireworkRuntime {
        &self.firework
    }
    /// Live `FireworkParticles.Starter` count.
    pub fn firework_starters(&self) -> usize {
        self.firework.starter_count()
    }
    /// Take this frame's firework sound cues (`FIREWORK_ROCKET_BLAST` and
    /// friends). The session owns audio; the store only queues.
    pub fn drain_firework_cues(&mut self) -> Vec<FireworkCue> {
        self.firework.drain_cues()
    }
    /// `ClientLevel.createFireworks` with a non-empty explosion list: queue one
    /// `FireworkParticles.Starter` at `pos` with the rocket's velocity.
    ///
    /// The caller resolves the explosion list from the rocket item's
    /// `minecraft:fireworks` component; an empty list is vanilla's cloud
    /// branch and belongs to the caller, not here.
    pub fn spawn_firework_starter(
        &mut self,
        pos: [f64; 3],
        vel: [f64; 3],
        explosions: Vec<FireworkExplosion>,
        seed: u64,
    ) -> bool {
        self.firework.spawn_starter(pos, vel, explosions, seed)
    }
    /// `FireworkRocketEntity.tick`'s client `addParticle(FIREWORK, ...)`: the
    /// next whole 20 Hz tick spawns one trail spark at `pos`.
    pub fn queue_firework_rocket_trail(&mut self, pos: [f64; 3], vel: [f64; 3], seed: u64) {
        self.firework.queue_rocket_trail(pos, vel, seed);
    }
    /// Spawn one `FireworkParticles.SparkParticle` from a spawn record the
    /// starter or a trailed spark produced.
    pub fn spawn_firework_spark(&mut self, spawn: FireworkSparkSpawn) -> bool {
        let lifetime = u32::from(spawn.lifetime_ticks).max(1);
        let mut ticks = VanillaParticleTicks {
            pos: spawn.pos,
            vel: spawn.vel,
            // `SimpleAnimatedParticle` builder: `friction = 0.91F`,
            // `gravity = 0.1F` (the `gbx$c` super() argument).
            gravity: 0.1,
            friction: 0.91,
            on_ground: false,
            stopped_by_collision: false,
            age: u32::from(spawn.initial_age_ticks).min(lifetime.saturating_sub(1)),
            lifetime,
            integrated: 0,
        };
        // The trail-child age is set by direct field write in vanilla
        // (`sparkParticle.age = sparkParticle.lifetime / 2`), so the ticks it
        // never ran are not integrated: start the count at the same age so the
        // first `run` call is a no-op only when the child is already expired.
        ticks.integrated = ticks.age;
        // `setColor(int)` stays gamma-encoded, the same boundary as the dust
        // payload; the sprite is sRGB-decoded, so the tint crosses here once.
        let rgb = particle_color_linear(spawn.color);
        let firework = VanillaFireworkState::Spark {
            spark: VanillaFireworkSpark {
                trail: spawn.trail,
                twinkle: spawn.twinkle,
                spawn_color: spawn.color,
                fade_color: spawn.fade,
                quad_size: spawn.quad_size,
                rng_seed: particle_mix(
                    spawn.pos[0].to_bits()
                        ^ (spawn.pos[1].to_bits() << 13)
                        ^ (spawn.pos[2].to_bits() << 29)
                        ^ u64::from(lifetime),
                ),
            },
            ticks,
        };
        if !self.particles.is_empty() && self.particles.len() == MAX_VANILLA_PARTICLES {
            self.particles.pop_front();
        }
        self.particles.push_back(VanillaParticle {
            kind: VanillaParticleKind::Firework,
            pos: spawn.pos.map(|value| value as f32),
            vel: spawn.vel.map(|value| value as f32),
            color: [rgb[0], rgb[1], rgb[2], 0.99],
            age_secs: ticks.age as f32 / 20.0,
            max_age_secs: lifetime as f32 / 20.0,
            payload: VanillaParticlePayload::None,
            terrain: None,
            item: None,
            firework: Some(firework),
            origin: spawn.pos,
            initial_velocity: spawn.vel,
            elapsed: ticks.age as f64 / 20.0,
            size_scale: 1.0,
            motion_phase: 0.0,
            emit_state: 0,
            emitted_ticks: 0,
        });
        true
    }
    /// Spawn one `FireworkParticles.OverlayParticle` (`flash`) at the centre of
    /// an explosion that just fired.
    pub fn spawn_firework_flash(&mut self, spawn: FireworkFlashSpawn) -> bool {
        if !spawn.pos.iter().all(|value| value.is_finite()) {
            return false;
        }
        let ticks = VanillaParticleTicks {
            pos: spawn.pos,
            vel: [0.0; 3],
            // `OverlayParticle` never moves: `TextureSheetParticle`'s own
            // default gravity is `0.0F` and it is spawned with no velocity.
            gravity: 0.0,
            friction: 0.98,
            on_ground: false,
            stopped_by_collision: false,
            age: 0,
            lifetime: u32::from(FLASH_LIFETIME_TICKS),
            integrated: 0,
        };
        let firework = VanillaFireworkState::Flash {
            flash: VanillaFireworkFlash {
                lifetime_ticks: FLASH_LIFETIME_TICKS,
            },
            ticks,
        };
        if self.particles.len() == MAX_VANILLA_PARTICLES {
            self.particles.pop_front();
        }
        // `gbx$e.tick` calls `setColor(channel / 255.0F)` on the overlay, so the
        // tint is the first explosion colour and the schedule owns the alpha.
        let rgb = particle_color_linear(spawn.color);
        self.particles.push_back(VanillaParticle {
            kind: VanillaParticleKind::Flash,
            pos: spawn.pos.map(|value| value as f32),
            vel: [0.0; 3],
            color: [rgb[0], rgb[1], rgb[2], 0.6],
            age_secs: 0.0,
            max_age_secs: f32::from(FLASH_LIFETIME_TICKS) / 20.0,
            payload: VanillaParticlePayload::None,
            terrain: None,
            item: None,
            firework: Some(firework),
            origin: spawn.pos,
            initial_velocity: [0.0; 3],
            elapsed: 0.0,
            size_scale: 1.0,
            motion_phase: 0.0,
            emit_state: 0,
            emitted_ticks: 0,
        });
        true
    }
    pub fn len(&self) -> usize {
        self.particles.len()
    }
    pub fn is_empty(&self) -> bool {
        self.particles.is_empty()
    }
    pub fn clear(&mut self) {
        self.particles.clear();
        self.firework.clear();
    }
    pub fn particles(&self) -> &VecDeque<VanillaParticle> {
        &self.particles
    }
    /// Add a particle. Invalid positions, velocities and lifetimes are rejected.
    /// Colors are clamped to [0,1], with non-finite channels replaced by zero.
    /// Returns whether the spawn was accepted.
    pub fn spawn(
        &mut self,
        kind: VanillaParticleKind,
        pos: [f32; 3],
        vel: [f32; 3],
        color: [f32; 4],
        max_age_secs: f32,
    ) -> bool {
        self.spawn_with_payload(kind, pos, vel, color, max_age_secs, VanillaParticlePayload::None)
    }
    /// Add a particle with an explicit protocol payload. A `None` payload for
    /// a data-driven type is replaced by the type's safe default so the legacy
    /// spawn API remains source-compatible.
    pub fn spawn_with_payload(
        &mut self,
        kind: VanillaParticleKind,
        pos: [f32; 3],
        vel: [f32; 3],
        color: [f32; 4],
        max_age_secs: f32,
        payload: VanillaParticlePayload,
    ) -> bool {
        self.spawn_sized(
            kind,
            pos,
            vel,
            max_age_secs,
            payload,
            VanillaParticleSpawn::tinted(color),
        )
    }
    /// [`Self::spawn_with_payload`] carrying the per-spawn constructor
    /// arguments vanilla derives outside the payload.
    fn spawn_sized(
        &mut self,
        kind: VanillaParticleKind,
        pos: [f32; 3],
        vel: [f32; 3],
        max_age_secs: f32,
        payload: VanillaParticlePayload,
        spawn: VanillaParticleSpawn,
    ) -> bool {
        if !pos.iter().chain(vel.iter()).all(|v| v.is_finite())
            || !max_age_secs.is_finite()
            || max_age_secs <= 0.0
            || !payload.validate()
        {
            return false;
        }
        let color = spawn.color.map(ber_unit);
        let required = kind.spec().payload_kind;
        let payload = if payload.kind() == required {
            payload
        } else if matches!(payload, VanillaParticlePayload::None) {
            default_particle_payload(kind, color, pos)
        } else {
            return false;
        };
        let (pos, vel, max_age_secs) = match payload {
            VanillaParticlePayload::Vibration {
                origin,
                destination,
                travel_ticks,
            } => {
                let seconds = f32::from(travel_ticks) / 20.0;
                let vel = std::array::from_fn(|axis| {
                    ((f64::from(destination[axis]) - f64::from(origin[axis])) / f64::from(seconds))
                        as f32
                });
                if !vel.iter().all(|value| value.is_finite()) {
                    return false;
                }
                (origin, vel, seconds)
            }
            _ => (pos, vel, max_age_secs),
        };
        let size_scale = spawn.size_scale.unwrap_or(match payload {
            VanillaParticlePayload::Dust { scale, .. }
            | VanillaParticlePayload::DustColorTransition { scale, .. } => scale.clamp(0.01, 4.0),
            _ => 1.0,
        });
        if self.particles.len() == MAX_VANILLA_PARTICLES {
            self.particles.pop_front();
        }
        let motion_seed = pos[0].to_bits() as u64
            ^ ((pos[1].to_bits() as u64) << 21)
            ^ ((pos[2].to_bits() as u64) << 42)
            ^ u64::from(kind.protocol_id());
        self.particles.push_back(VanillaParticle {
            kind,
            pos,
            vel,
            color,
            age_secs: 0.0,
            max_age_secs,
            payload,
            terrain: None,
            item: None,
            firework: None,
            origin: pos.map(f64::from),
            initial_velocity: vel.map(f64::from),
            elapsed: 0.0,
            size_scale,
            motion_phase: particle_hash01(motion_seed) * std::f32::consts::TAU,
            emit_state: spawn.stream_seed.unwrap_or_else(|| particle_mix(motion_seed)),
            emitted_ticks: 0,
        });
        true
    }
    /// Spawn a protocol particle with its authentic vanilla lifetime sampled
    /// deterministically from `seed` inside the kind's 1.21.1 lifetime range.
    pub fn spawn_protocol(
        &mut self,
        protocol_id: u8,
        pos: [f32; 3],
        vel: [f32; 3],
        seed: u64,
        payload: VanillaParticlePayload,
    ) -> bool {
        self.spawn_protocol_sprite(protocol_id, pos, vel, seed, payload, None)
    }
    /// [`Self::spawn_protocol`] carrying the block sprite a `block` particle
    /// samples. Every `block` spawn is a vanilla `TerrainParticle` — the class
    /// owns the constructor chain, so it takes the dedicated path here.
    pub fn spawn_protocol_sprite(
        &mut self,
        protocol_id: u8,
        pos: [f32; 3],
        vel: [f32; 3],
        seed: u64,
        payload: VanillaParticlePayload,
        block_sprite: Option<[f32; 4]>,
    ) -> bool {
        let Some(kind) = VanillaParticleKind::from_protocol_id(protocol_id) else {
            return false;
        };
        if matches!(kind.canonical(), VanillaParticleKind::Block | VanillaParticleKind::BlockMarker | VanillaParticleKind::DustPillar) {
            if let VanillaParticlePayload::BlockState(state) = payload {
                return self.spawn_block_particle(
                    protocol_id,
                    pos.map(f64::from),
                    vel.map(f64::from),
                    state,
                    block_sprite,
                    seed,
                );
            }
        }
        if matches!(kind.canonical(), VanillaParticleKind::Item | VanillaParticleKind::ItemSlime | VanillaParticleKind::ItemCobweb | VanillaParticleKind::ItemSnowball) {
            return self.spawn_breaking_item_particle(
                pos.map(f64::from),
                vel.map(f64::from),
                payload,
                block_sprite,
                seed,
            );
        }
        // `ParticleTypes.FIREWORK` is `SparkParticle` and `ParticleTypes.FLASH`
        // is `OverlayParticle`. Both own per-particle state the shared spec
        // cannot hold, so a packet-spawned one takes the same path the starter's
        // children do — one owner, no second behaviour for the same sprite.
        match kind.canonical() {
            VanillaParticleKind::Firework => {
                let mut rng = FireworkRng::new(seed);
                let lifetime_ticks = SPARK_LIFETIME_BASE_TICKS
                    + rng.next_int(u32::from(SPARK_LIFETIME_JITTER_TICKS)) as u16;
                return self.spawn_firework_spark(FireworkSparkSpawn {
                    pos: pos.map(f64::from),
                    vel: vel.map(f64::from),
                    // `addParticle` leaves the sprite's own white tint.
                    color: [1.0; 3],
                    fade: None,
                    trail: false,
                    twinkle: false,
                    quad_size: SPARK_QUAD_SIZE_BASE
                        * (rng.next_float() * 0.5 + 0.5)
                        * 2.0
                        * SPARK_QUAD_SIZE_SCALE,
                    lifetime_ticks,
                    initial_age_ticks: 0,
                });
            }
            VanillaParticleKind::Flash => {
                return self.spawn_firework_flash(FireworkFlashSpawn {
                    pos: pos.map(f64::from),
                    color: [1.0; 3],
                });
            }
            _ => {}
        }
        let mut vel = vel;
        let spec = kind.spec();
        let spread = spec.max_lifetime_ticks.saturating_sub(spec.min_lifetime_ticks);
        let jitter = if spread == 0 {
            0
        } else {
            (particle_hash01(seed ^ u64::from(protocol_id)) * f32::from(spread)).round() as u16
        };
        let lifetime = f32::from(spec.min_lifetime_ticks + jitter) / 20.0;
        let color = match payload {
            // Same payload boundary as `color_at_age`: gamma bytes in, linear
            // light out, so the spawn colour and every later age colour agree.
            VanillaParticlePayload::Dust { rgb, .. } => {
                let rgb = particle_color_linear(rgb);
                [rgb[0], rgb[1], rgb[2], 1.0]
            }
            VanillaParticlePayload::DustColorTransition { from_rgb, .. } => {
                let rgb = particle_color_linear(from_rgb);
                [rgb[0], rgb[1], rgb[2], 1.0]
            }
            VanillaParticlePayload::EntityEffect { rgba } => {
                let rgb = particle_color_linear([rgba[0], rgba[1], rgba[2]]);
                [rgb[0], rgb[1], rgb[2], rgba[3]]
            }
            _ => spec.tint_rgba,
        };
        // `HugeExplosionParticle` takes its quad size from the `xd` spawn
        // argument (`2.0F * (1.0F - xd * 0.5F)`, the emitter passes
        // `age / lifetime`), zeroes that velocity, and picks one grey
        // `0.4F + rand * 0.6F` for all three channels.
        let mut spawn = VanillaParticleSpawn::tinted(color);
        match kind.canonical() {
            VanillaParticleKind::Explosion => {
                let xd = vel[0].clamp(0.0, 1.0);
                let grey = 0.4 + 0.6 * particle_hash01(seed.rotate_left(17));
                spawn.size_scale = Some(2.0 * (1.0 - xd * 0.5));
                spawn.color = [grey, grey, grey, 1.0];
                vel = [0.0; 3];
            }
            // `HugeExplosionSeedParticle` renders nothing itself and drives
            // its children from the stream its own spawn seed selects, so two
            // blasts at the same centre still differ.
            VanillaParticleKind::ExplosionEmitter => {
                spawn.stream_seed = Some(particle_mix(seed ^ PARTICLE_GOLDEN));
            }
            _ => {}
        }
        self.spawn_sized(kind, pos, vel, lifetime, payload, spawn)
    }
    /// Spawn one `level_particles` packet with vanilla's exact distribution
    /// (`ClientPacketListener.handleParticleEvent`).
    ///
    /// `count == 0` spawns a single particle at `pos` whose velocity is
    /// `max_speed * spread` per axis — the packet's directional burst.
    /// `count > 0` spawns `count` particles, each from six independent
    /// standard-normal draws: three position offsets scaled by the axis
    /// spread and three velocity components scaled by `max_speed`, in the
    /// draw order `x, y, z, vx, vy, vz`. A negative `count` spawns nothing,
    /// matching vanilla's empty `for` loop.
    ///
    /// `seed` selects the jitter stream, so a caller that wants replayable
    /// packets derives it from the packet and a session counter. Vanilla
    /// draws from its shared client `RandomSource`; this is the same
    /// distribution with a deterministic stream, and the per-particle
    /// lifetime jitter of [`Self::spawn_protocol`] rides on the same stream.
    ///
    /// The loop is bounded by [`MAX_VANILLA_PARTICLES`]: vanilla also draws
    /// every `count` value against a per-layer evicting queue, so a larger
    /// loop can only evict what it just spawned. Returns the spawn count of
    /// the particles the store admitted.
    pub fn spawn_level_particle(&mut self, burst: VanillaLevelParticleBurst) -> usize {
        self.spawn_level_particle_with_sprite(burst, None)
    }
    /// [`Self::spawn_level_particle`] with the block sprite the `block` family
    /// samples. Vanilla's `TerrainParticle` reads its UVs from the block's own
    /// `particle` atlas sprite, not from the particle sheet, so the packet
    /// path resolves that rect at spawn (`audit/gfx-particles-effects-jar-audit-20261129.md`
    /// IO-1). `block_sprite` is `[u_min, v_min, u_max, v_max]`; every other
    /// kind ignores it.
    pub fn spawn_level_particle_with_sprite(
        &mut self,
        burst: VanillaLevelParticleBurst,
        block_sprite: Option<[f32; 4]>,
    ) -> usize {
        let VanillaLevelParticleBurst {
            protocol_id,
            pos,
            spread,
            max_speed,
            count,
            seed,
            payload,
        } = burst;
        if !pos.iter().all(|value| value.is_finite())
            || !spread.iter().all(|value| value.is_finite())
            || !max_speed.is_finite()
        {
            return 0;
        }
        if count == 0 {
            let velocity = spread.map(|axis| axis * max_speed);
            return usize::from(self.spawn_protocol_sprite(
                protocol_id,
                pos.map(|value| value as f32),
                velocity,
                seed,
                payload,
                block_sprite,
            ));
        }
        if count < 0 {
            return 0;
        }
        let mut spawned = 0;
        for index in 0..(count as usize).min(MAX_VANILLA_PARTICLES) {
            let stream = particle_mix(seed ^ (index as u64).wrapping_mul(PARTICLE_GOLDEN));
            let draw = |channel: u32| vanilla_particle_gaussian(stream, channel);
            let at = [
                (pos[0] + f64::from(draw(0) * spread[0])) as f32,
                (pos[1] + f64::from(draw(1) * spread[1])) as f32,
                (pos[2] + f64::from(draw(2) * spread[2])) as f32,
            ];
            let velocity = [
                draw(3) * max_speed,
                draw(4) * max_speed,
                draw(5) * max_speed,
            ];
            spawned += usize::from(self.spawn_protocol_sprite(
                protocol_id,
                at,
                velocity,
                stream,
                payload,
                block_sprite,
            ));
        }
        spawned
    }
    /// `ParticleEngine.destroy(BlockPos, BlockState)` — the `0.25`-block
    /// lattice of `TerrainParticle`s a broken block spawns
    /// (`gcp.a(Ljd;Ldtc;)V`, lambda `gcp.a(Ljd;Ldtc;DDDDDD)V` in the pinned
    /// 1.21.1 client jar).
    ///
    /// `shape_boxes` are the state's `VoxelShape.forAllBoxes` boxes in block
    /// space (`[min_x, min_y, min_z, max_x, max_y, max_z]`), and `sprite` is
    /// the block's `particle` atlas rect. Per axis, `e = min(1, extent)` and
    /// `n = max(2, ceil(e / 0.25))`, so a full cube is `4×4×4 = 64` particles
    /// and a bottom slab `4×2×4 = 32`. Each particle spawns at
    /// `pos + box.min + f * e` with `f = (i + 0.5) / n` on every axis and the
    /// raw `f - 0.5` velocity the `Particle(level, x, y, z, xd, yd, zd)`
    /// constructor then jitters (see [`Self::spawn_block_particle`]).
    ///
    /// Returns how many particles the store admitted.
    pub fn spawn_terrain_destroy(
        &mut self,
        state: u32,
        pos: [i32; 3],
        shape_boxes: &[[f64; 6]],
        sprite: Option<[f32; 4]>,
        seed: u64,
    ) -> usize {
        let mut spawned = 0;
        for (box_index, shape) in shape_boxes.iter().enumerate() {
            if !shape.iter().all(|value| value.is_finite()) {
                continue;
            }
            let extents = [
                (shape[3] - shape[0]).min(1.0),
                (shape[4] - shape[1]).min(1.0),
                (shape[5] - shape[2]).min(1.0),
            ];
            if extents.iter().any(|extent| *extent <= 0.0) {
                continue;
            }
            let divisions = extents.map(|extent| {
                (extent / 0.25)
                    .ceil()
                    .max(0.0)
                    .min(MAX_VANILLA_PARTICLES as f64) as usize
            });
            let divisions = divisions.map(|count| count.max(2));
            for i in 0..divisions[0] {
                let fx = (i as f64 + 0.5) / divisions[0] as f64;
                for j in 0..divisions[1] {
                    let fy = (j as f64 + 0.5) / divisions[1] as f64;
                    for k in 0..divisions[2] {
                        let fz = (k as f64 + 0.5) / divisions[2] as f64;
                        let offset = [
                            f64::from(pos[0]) + shape[0] + fx * extents[0],
                            f64::from(pos[1]) + shape[1] + fy * extents[1],
                            f64::from(pos[2]) + shape[2] + fz * extents[2],
                        ];
                        let index = (i * divisions[1] + j) * divisions[2] + k;
                        let stream = particle_mix(
                            seed ^ (box_index as u64).wrapping_mul(PARTICLE_GOLDEN)
                                ^ (index as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9),
                        );
                        spawned += usize::from(self.spawn_block_particle(
                            VanillaParticleKind::Block.protocol_id(),
                            offset,
                            [fx - 0.5, fy - 0.5, fz - 0.5],
                            state,
                            sprite,
                            stream,
                        ));
                    }
                }
            }
        }
        spawned
    }
    /// One `BreakingItemParticle`: `Particle(level,x,y,z,0,0,0)` jitter
    /// multiplied by `0.1` plus the spawn arguments, `gravity = 1.0`,
    /// `quadSize /= 2.0`, and the `/4.0F` item-sprite sub-cell.
    pub fn spawn_breaking_item_particle(
        &mut self,
        pos: [f64; 3],
        spawn_args: [f64; 3],
        payload: VanillaParticlePayload,
        sprite: Option<[f32; 4]>,
        seed: u64,
    ) -> bool {
        if !pos.iter().chain(spawn_args.iter()).all(|value| value.is_finite()) {
            return false;
        }
        let payload = match payload {
            VanillaParticlePayload::ItemStack(id) => VanillaParticlePayload::ItemStack(id),
            VanillaParticlePayload::None => VanillaParticlePayload::ItemStack(0),
            _ => return false,
        };
        let mut stream = particle_mix(seed);
        let lifetime = particle_default_lifetime_ticks(particle_unit(&mut stream) as f32);
        let mut jittered = [0.0f64; 3];
        for slot in &mut jittered {
            *slot = (particle_unit(&mut stream) * 2.0 - 1.0) * 0.4;
        }
        let speed =
            (jittered[0] * jittered[0] + jittered[1] * jittered[1] + jittered[2] * jittered[2])
                .sqrt();
        let scale = (particle_unit(&mut stream) + particle_unit(&mut stream) + 1.0) * 0.15 * 0.4;
        let base = if speed > 0.0 {
            [
                jittered[0] / speed * scale,
                jittered[1] / speed * scale + 0.1,
                jittered[2] / speed * scale,
            ]
        } else {
            [0.0, 0.1, 0.0]
        };
        let velocity = breaking_item_velocity(base, spawn_args);
        let quad_size = breaking_item_quad_size(particle_unit(&mut stream) as f32);
        let sub_cell = breaking_item_sub_cell(
            particle_unit(&mut stream) as f32,
            particle_unit(&mut stream) as f32,
        );
        let pos32 = pos.map(|value| value as f32);
        if !pos32.iter().all(|value| value.is_finite())
            || !velocity.iter().all(|value| value.is_finite())
        {
            return false;
        }
        let motion_seed = pos32[0].to_bits() as u64
            ^ ((pos32[1].to_bits() as u64) << 21)
            ^ ((pos32[2].to_bits() as u64) << 42)
            ^ u64::from(VanillaParticleKind::Item.protocol_id());
        if self.particles.len() == MAX_VANILLA_PARTICLES {
            self.particles.pop_front();
        }
        self.particles.push_back(VanillaParticle {
            kind: VanillaParticleKind::Item,
            pos: pos32,
            vel: velocity.map(|value| value as f32),
            color: [1.0, 1.0, 1.0, 1.0],
            age_secs: 0.0,
            max_age_secs: lifetime as f32 / 20.0,
            payload,
            terrain: None,
            item: Some(VanillaItemParticle {
                sprite,
                sub_cell,
                quad_size,
                ticks: VanillaParticleTicks {
                    pos,
                    vel: velocity,
                    gravity: 1.0,
                    friction: 0.98,
                    on_ground: false,
                    stopped_by_collision: false,
                    age: 0,
                    lifetime,
                    integrated: 0,
                },
                speed_up_when_y_blocked: false,
            }),
            firework: None,
            origin: pos,
            initial_velocity: velocity,
            elapsed: 0.0,
            size_scale: 1.0,
            motion_phase: particle_hash01(motion_seed) * std::f32::consts::TAU,
            emit_state: particle_mix(motion_seed),
            emitted_ticks: 0,
        });
        true
    }
    /// One vanilla `TerrainParticle` with the class chain's constructor values
    /// and the `Particle.tick` recurrence instead of the shared closed-form
    /// integrator.
    ///
    /// Draw order is the bytecode order of the constructor chain: the base
    /// `Particle(level, x, y, z)`, the six-argument velocity jitter, the
    /// `SingleQuadParticle` `quadSize`, then `TerrainParticle`'s `uo`/`vo`.
    /// Vanilla draws the jitter from the process-global `Math.random()` and
    /// the rest from the particle's own `RandomSource`; both are the same
    /// uniform stream here, keyed on `seed` so a replay is identical (the
    /// documented divergence the existing packet stream already makes).
    pub fn spawn_block_particle(
        &mut self,
        protocol_id: u8,
        pos: [f64; 3],
        vel: [f64; 3],
        state: u32,
        sprite: Option<[f32; 4]>,
        seed: u64,
    ) -> bool {
        let Some(kind) = VanillaParticleKind::from_protocol_id(protocol_id) else {
            return false;
        };
        if !matches!(kind.canonical(), VanillaParticleKind::Block | VanillaParticleKind::BlockMarker | VanillaParticleKind::DustPillar)
            || !pos.iter().chain(vel.iter()).all(|value| value.is_finite())
        {
            return false;
        }
        let mut stream = particle_mix(seed);
        // `Particle(ClientLevel, x, y, z)` — `(int)(4.0F / (rand * 0.9F + 0.1F))`.
        let lifetime = particle_default_lifetime_ticks(particle_unit(&mut stream) as f32);
        // `Particle(ClientLevel, x, y, z, xd, yd, zd)`: jitter each axis by
        // `(Math.random() * 2.0 - 1.0) * 0.4`, then rescale the vector to
        // `(rand + rand + 1.0) * 0.15 * 0.4` with `+0.1` on `yd` alone.
        let mut jittered = [0.0f64; 3];
        for axis in 0..3 {
            jittered[axis] = vel[axis] + (particle_unit(&mut stream) * 2.0 - 1.0) * 0.4;
        }
        let speed = (jittered[0] * jittered[0]
            + jittered[1] * jittered[1]
            + jittered[2] * jittered[2])
            .sqrt();
        let scale = (particle_unit(&mut stream) + particle_unit(&mut stream) + 1.0) * 0.15 * 0.4;
        // A zero-length velocity (a shape whose middle lattice cell sits
        // exactly on the centre) divides by zero in vanilla and poisons the
        // particle; the jittered vector is used unchanged instead.
        let velocity = if speed > 0.0 {
            [
                jittered[0] / speed * scale,
                jittered[1] / speed * scale + 0.1,
                jittered[2] / speed * scale,
            ]
        } else {
            jittered
        };
        // `SingleQuadParticle` `quadSize` then `TerrainParticle`'s `/= 2.0F`.
        let quad_size = 0.1 * (particle_unit(&mut stream) as f32 * 0.5 + 0.5) * 2.0 * 0.5;
        let sub_cell = [
            particle_unit(&mut stream) as f32 * 3.0,
            particle_unit(&mut stream) as f32 * 3.0,
        ];
        let pos32 = pos.map(|value| value as f32);
        if !pos32.iter().all(|value| value.is_finite())
            || !velocity.iter().all(|value| value.is_finite())
        {
            return false;
        }
        if self.particles.len() == MAX_VANILLA_PARTICLES {
            self.particles.pop_front();
        }
        let motion_seed = pos32[0].to_bits() as u64
            ^ ((pos32[1].to_bits() as u64) << 21)
            ^ ((pos32[2].to_bits() as u64) << 42)
            ^ u64::from(protocol_id);
        self.particles.push_back(VanillaParticle {
            kind,
            pos: pos32,
            vel: velocity.map(|value| value as f32),
            // `TerrainParticle` writes `0.6F` to all three channels unless the
            // block has a `BlockColors` handler (grass block is skipped).
            color: [0.6, 0.6, 0.6, 1.0],
            age_secs: 0.0,
            max_age_secs: lifetime as f32 / 20.0,
            payload: VanillaParticlePayload::BlockState(state),
            item: None,
            terrain: Some(VanillaTerrainParticle {
                sprite,
                sub_cell,
                quad_size,
                ticks: VanillaParticleTicks {
                    pos,
                    vel: velocity,
                    gravity: 1.0,
                    friction: 0.98,
                    on_ground: false,
                    stopped_by_collision: false,
                    age: 0,
                    lifetime,
                    integrated: 0,
                },
                speed_up_when_y_blocked: false,
            }),
            firework: None,
            origin: pos,
            initial_velocity: velocity,
            elapsed: 0.0,
            size_scale: 1.0,
            motion_phase: particle_hash01(motion_seed) * std::f32::consts::TAU,
            emit_state: particle_mix(motion_seed),
            emitted_ticks: 0,
        });
        true
    }
    /// Advance analytically under `dv/dt = -drag*v + gravity`, using the
    /// exact exponential for drag. Invalid, negative or zero dt is a no-op.
    /// Swirl/flutter/shockwave overlays are likewise closed-form functions of
    /// elapsed time, so 30 FPS and 120 FPS have the same trajectory for the
    /// same elapsed time (within float rounding). Expired and numerically
    /// overflowed particles are removed.
    ///
    /// Vanilla `TerrainParticle`s do not take this path: their
    /// [`VanillaParticle::terrain`] recurrence advances on whole 20 Hz ticks
    /// with no collision shapes, i.e. as if they fell through every block.
    /// Callers with world access use [`Self::step_with_collision`].
    pub fn step(&mut self, dt_secs: f32) {
        self.step_inner(dt_secs, |_: [f64; 6]| Vec::new());
    }
    /// [`Self::step`] with the world's block-collision boxes: `blocks` is
    /// queried with a `[min_x, min_y, min_z, max_x, max_y, max_z]` sweep and
    /// returns the block boxes inside it, the way vanilla
    /// `CollisionGetter.getBlockCollisions(null, aabb)` feeds
    /// `Entity.collideBoundingBox`. Terrain particles clip their move against
    /// those boxes, latch `onGround`, and stop dead on a blocked Y move.
    pub fn step_with_collision(
        &mut self,
        dt_secs: f32,
        blocks: impl FnMut([f64; 6]) -> Vec<[f64; 6]>,
    ) {
        self.step_inner(dt_secs, blocks);
    }
    fn step_inner<F>(&mut self, dt_secs: f32, mut blocks: F)
    where
        F: FnMut([f64; 6]) -> Vec<[f64; 6]>,
    {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return;
        }
        let dt = f64::from(dt_secs);
        // `FireworkParticles.Starter` instances and the rocket trail each own a
        // 20 Hz clock of their own, so they advance outside the FIFO pass.
        let mut firework_sparks: Vec<FireworkSparkSpawn> = Vec::new();
        let mut firework_flashes: Vec<FireworkFlashSpawn> = Vec::new();
        self.firework
            .advance(dt_secs, &mut firework_sparks, &mut firework_flashes);
        let mut children = Vec::new();
        let mut trail_children: Vec<FireworkSparkSpawn> = Vec::new();
        self.particles.retain_mut(|particle| {
            particle.elapsed += dt;
            if particle.firework.is_some() {
                return advance_firework_particle(
                    particle,
                    &mut blocks,
                    &mut trail_children,
                );
            }
            if particle.terrain.is_some() {
                let VanillaParticle {
                    pos,
                    vel,
                    age_secs,
                    elapsed,
                    terrain,
                    ..
                } = particle;
                // The guard above already proved the payload exists; a missing
                // one falls through to the ordinary particle path.
                if let Some(terrain) = terrain.as_mut() {
                    return advance_terrain_particle(
                        pos,
                        vel,
                        age_secs,
                        *elapsed,
                        terrain,
                        &mut blocks,
                    );
                }
            }
            if particle.item.is_some() {
                let VanillaParticle {
                    pos,
                    vel,
                    age_secs,
                    elapsed,
                    item,
                    ..
                } = particle;
                if let Some(item) = item.as_mut() {
                    return advance_item_particle(
                        pos,
                        vel,
                        age_secs,
                        *elapsed,
                        item,
                        &mut blocks,
                    );
                }
            }
            let t = particle.elapsed - particle.start_delay_secs();
            if t < 0.0 {
                return true;
            }
            if particle.kind.canonical() == VanillaParticleKind::ExplosionEmitter {
                // Vanilla emits its last six children on the tick that also
                // removes it, so the pass runs before the expiry test.
                append_emitter_children(particle, t, &mut children);
            }
            let duration = f64::from(particle.max_age_secs);
            if t >= duration {
                return false;
            }
            particle.age_secs = t as f32;
            if let VanillaParticlePayload::Vibration { destination, .. } = particle.payload {
                let progress = t / duration;
                particle.pos = std::array::from_fn(|axis| {
                    let from = particle.origin[axis];
                    let to = f64::from(destination[axis]);
                    (from + (to - from) * progress) as f32
                });
                return true;
            }
            let (drag, gravity) = particle.kind.physics();
            let (velocity_scale, distance_scale, gravity_displacement) = if drag > 0.0 {
                let one_minus_decay = -(-drag * t).exp_m1();
                let position_integral = one_minus_decay / drag;
                (
                    1.0 - one_minus_decay,
                    position_integral,
                    gravity / drag * (t - position_integral),
                )
            } else {
                (1.0, t, gravity * t * t * 0.5)
            };
            for axis in 0..3 {
                let acceleration = if axis == 1 { gravity } else { 0.0 };
                let velocity = if drag > 0.0 {
                    particle.initial_velocity[axis] * velocity_scale
                        + acceleration / drag * (1.0 - velocity_scale)
                } else {
                    particle.initial_velocity[axis] + acceleration * t
                };
                let position = particle.origin[axis]
                    + particle.initial_velocity[axis] * distance_scale
                    + if axis == 1 { gravity_displacement } else { 0.0 };
                particle.vel[axis] = velocity as f32;
                particle.pos[axis] = position as f32;
            }
            apply_vanilla_motion_overlay(particle, t as f32);
            particle
                .pos
                .iter()
                .chain(particle.vel.iter())
                .all(|v| v.is_finite())
        });
        for (pos, xd, seed) in children {
            self.spawn_protocol(
                VanillaParticleKind::Explosion.protocol_id(),
                pos,
                [xd, 0.0, 0.0],
                seed,
                VanillaParticlePayload::None,
            );
        }
        for spawn in firework_sparks {
            self.spawn_firework_spark(spawn);
        }
        for spawn in firework_flashes {
            self.spawn_firework_flash(spawn);
        }
        for spawn in trail_children {
            self.spawn_firework_spark(spawn);
        }
    }
    /// Orthonormalized billboard basis `(right, up)` — the exact axes
    /// [`Self::billboard_quads`] expands corners with. GPU-instanced
    /// particle paths scale these per particle instead of materializing
    /// the four world-space corners on the CPU.
    pub fn billboard_axes(
        camera_right: [f32; 3],
        camera_up: [f32; 3],
    ) -> ([f32; 3], [f32; 3]) {
        let right = particle_normalize(camera_right).unwrap_or([1.0, 0.0, 0.0]);
        let up_dot = particle_dot(right, camera_up);
        let orthogonal_up = [
            camera_up[0] - right[0] * up_dot,
            camera_up[1] - right[1] * up_dot,
            camera_up[2] - right[2] * up_dot,
        ];
        let fallback_up = if right[1].abs() < 0.9 {
            [0.0, 1.0, 0.0]
        } else {
            [0.0, 0.0, 1.0]
        };
        let up = particle_normalize(orthogonal_up).unwrap_or_else(|| {
            let projection = particle_dot(right, fallback_up);
            particle_normalize([
                fallback_up[0] - right[0] * projection,
                fallback_up[1] - right[1] * projection,
                fallback_up[2] - right[2] * projection,
            ])
            .unwrap_or([0.0, 1.0, 0.0])
        });
        (right, up)
    }
    /// Build screen-facing quads in oldest-to-newest spawn order. Degenerate
    /// camera axes use world-space fallbacks; non-finite quads are omitted.
    pub fn billboard_quads(
        &self,
        camera_right: [f32; 3],
        camera_up: [f32; 3],
    ) -> Vec<VanillaParticleQuad> {
        self.billboard_quads_with_uvs(camera_right, camera_up, |_, _| [0.0, 0.0, 1.0, 1.0])
    }
    /// Expand quads with each particle's age-selected atlas rectangle in
    /// `[u_min, v_min, u_max, v_max]` order.
    pub fn billboard_quads_with_uvs(
        &self,
        camera_right: [f32; 3],
        camera_up: [f32; 3],
        uv_rect: impl Fn(u16, f32) -> [f32; 4],
    ) -> Vec<VanillaParticleQuad> {
        let mut quads = Vec::with_capacity(self.particles.len());
        self.append_billboard_quads_with_uvs(camera_right, camera_up, uv_rect, &mut quads);
        quads
    }
    /// Append textured billboards to a caller's reusable staging buffer.
    pub fn append_billboard_quads_with_uvs(
        &self,
        camera_right: [f32; 3],
        camera_up: [f32; 3],
        uv_rect: impl Fn(u16, f32) -> [f32; 4],
        quads: &mut Vec<VanillaParticleQuad>,
    ) {
        let (right, up) = Self::billboard_axes(camera_right, camera_up);
        for particle in &self.particles {
            let size = particle.billboard_half_size();
            if size <= 0.0 {
                continue;
            }
            let (sin, cos) = particle.billboard_roll_rad().sin_cos();
            let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
            let positions = corners.map(|(x, y)| {
                let u = x * cos - y * sin;
                let v = x * sin + y * cos;
                [
                    particle.pos[0] + size * (u * right[0] + v * up[0]),
                    particle.pos[1] + size * (u * right[1] + v * up[1]),
                    particle.pos[2] + size * (u * right[2] + v * up[2]),
                ]
            });
            if positions.iter().flatten().all(|value| value.is_finite()) {
                // `TerrainParticle.getU0..getV1` reads the block sprite's `/4`
                // sub-cell; everything else reads its own particle-atlas frame.
                let [u0, v0, u1, v1] = particle
                    .terrain
                    .and_then(|terrain| terrain.uv_rect())
                    .or_else(|| particle.item.and_then(|item| item.uv_rect()))
                    .unwrap_or_else(|| {
                        uv_rect(
                            particle.kind.protocol_id().into(),
                            particle.normalized_age(),
                        )
                    });
                quads.push(VanillaParticleQuad {
                    kind: particle.kind,
                    positions,
                    uv: [[u0, v1], [u1, v1], [u1, v0], [u0, v0]],
                    color: particle.color_at_age(),
                });
            }
        }
    }
}
/// `HugeExplosionSeedParticle.tick()`: six `explosion` children per 20 Hz
/// tick, every axis offset by `(rand - rand) * 4.0`, and the `age / lifetime`
/// ratio handed over as the child's `xd` spawn argument. The last six spawn on
/// the tick that also removes the seed, so the caller emits before the expiry
/// test.
fn append_emitter_children(
    particle: &mut VanillaParticle,
    elapsed_secs: f64,
    children: &mut Vec<([f32; 3], f32, u64)>,
) {
    let lifetime_ticks = (particle.max_age_secs * 20.0).round().max(1.0);
    let due = ((elapsed_secs * 20.0).floor().max(0.0) as u32).min(lifetime_ticks as u32);
    while u32::from(particle.emitted_ticks) < due {
        let tick = u64::from(particle.emitted_ticks);
        let xd = (tick as f32 / lifetime_ticks).min(1.0);
        for child in 0..6u64 {
            // Each child draws its offset from the emitter's own stream, so a
            // replay is identical and two emitters never share a pattern.
            let base = particle.emit_state
                ^ tick.wrapping_mul(PARTICLE_GOLDEN)
                ^ child.wrapping_mul(0xbf58_476d_1ce4_e5b9);
            let offset: [f32; 3] = std::array::from_fn(|axis| {
                let high_seed = base ^ (axis as u64 * 2).wrapping_mul(PARTICLE_GOLDEN);
                let low_seed = base ^ (axis as u64 * 2 + 1).wrapping_mul(PARTICLE_GOLDEN);
                (particle_hash01(high_seed) - particle_hash01(low_seed)) * 4.0
            });
            children.push((
                [
                    particle.pos[0] + offset[0],
                    particle.pos[1] + offset[1],
                    particle.pos[2] + offset[2],
                ],
                xd,
                base,
            ));
        }
        particle.emitted_ticks += 1;
    }
}
/// `Particle.MAXIMUM_COLLISION_VELOCITY_SQUARED` (`Mth.square(100.0)`, the
/// `static {}` of `gcn` in the pinned jar): a move faster than 100 blocks per
/// tick skips collision entirely instead of tunnelling through a loaded chunk.
const MAXIMUM_COLLISION_VELOCITY_SQUARED: f64 = 10_000.0;
/// Vanilla `Particle.<init>`'s lifetime draw:
/// `(int)(4.0F / (random.nextFloat() * 0.9F + 0.1F))`, i.e. `4..=40` ticks.
fn particle_default_lifetime_ticks(draw: f32) -> u32 {
    let lifetime = (4.0 / (draw.clamp(0.0, 1.0) * 0.9 + 0.1)) as i64;
    lifetime.clamp(1, 40) as u32
}
/// Advance one firework-family particle on whole 20 Hz ticks and mirror the
/// recurrence onto the particle's public fields.
///
/// `gbx$c.tick()` (`SparkParticle`) is `super.tick()` followed by the trail
/// check, so the child spawn happens *after* the parent's own move. The child
/// is a fresh `gbx$c` with the parent's colour, both flags, no velocity, and
/// `age = lifetime / 2`.
fn advance_firework_particle<F>(
    particle: &mut VanillaParticle,
    blocks: &mut F,
    trail_children: &mut Vec<FireworkSparkSpawn>,
) -> bool
where
    F: FnMut([f64; 6]) -> Vec<[f64; 6]>,
{
    let due = (particle.elapsed * 20.0).floor().max(0.0) as u32;
    let state = particle.firework;
    match state {
        Some(VanillaFireworkState::Spark { spark, mut ticks }) => {
            let want = due.saturating_sub(ticks.integrated);
            for _ in 0..want {
                if !terrain_tick(&mut ticks, blocks) {
                    return false;
                }
                if spark.trail_child_due(ticks.age, ticks.lifetime) {
                    trail_children.push(trail_child_spawn(&spark, &ticks));
                }
            }
            particle.pos = ticks.pos.map(|value| value as f32);
            particle.vel = ticks.vel.map(|value| value as f32);
            particle.age_secs = ticks.age as f32 / 20.0;
            particle.firework = Some(VanillaFireworkState::Spark { spark, ticks });
        }
        Some(VanillaFireworkState::Flash { flash, mut ticks }) => {
            let want = due.saturating_sub(ticks.integrated);
            for _ in 0..want {
                ticks.age += 1;
                if ticks.age >= ticks.lifetime {
                    return false;
                }
                ticks.integrated += 1;
            }
            particle.age_secs = ticks.age as f32 / 20.0;
            particle.firework = Some(VanillaFireworkState::Flash { flash, ticks });
        }
        None => {}
    }
    particle
        .pos
        .iter()
        .chain(particle.vel.iter())
        .all(|value| value.is_finite())
}
/// `gbx$c.tick()V:38-155` — the trail child record.
fn trail_child_spawn(spark: &VanillaFireworkSpark, ticks: &VanillaParticleTicks) -> FireworkSparkSpawn {
    let mut rng = FireworkRng::new(spark.rng_seed ^ (u64::from(ticks.age) << 32));
    let lifetime_ticks = SPARK_LIFETIME_BASE_TICKS
        + rng.next_int(u32::from(SPARK_LIFETIME_JITTER_TICKS)) as u16;
    FireworkSparkSpawn {
        // `new SparkParticle(level, x, y, z, 0.0, 0.0, 0.0, engine, sprites)`:
        // the child sits where the parent is and inherits its colour, its fade
        // target and both flags, but not its velocity.
        pos: ticks.pos,
        vel: [0.0; 3],
        color: spark.spawn_color,
        fade: spark.fade_color,
        trail: spark.trail,
        twinkle: spark.twinkle,
        quad_size: SPARK_QUAD_SIZE_BASE
            * (rng.next_float() * 0.5 + 0.5)
            * 2.0
            * SPARK_QUAD_SIZE_SCALE,
        lifetime_ticks,
        initial_age_ticks: lifetime_ticks / 2,
    }
}
/// Run one `Particle.tick()` per 20 Hz tick `dt_secs` has not covered yet for
/// a `TerrainParticle`, then mirror the recurrence state onto the particle's
/// public fields. Returns `false` when the lifetime is spent, which drops the
/// particle the tick vanilla calls `remove()` on.
fn advance_terrain_particle<F>(
    pos: &mut [f32; 3],
    vel: &mut [f32; 3],
    age_secs: &mut f32,
    elapsed: f64,
    terrain: &mut VanillaTerrainParticle,
    blocks: &mut F,
) -> bool
where
    F: FnMut([f64; 6]) -> Vec<[f64; 6]>,
{
    let due = ((elapsed * 20.0).floor().max(0.0) as u32)
        .saturating_sub(terrain.ticks.integrated);
    if !terrain
        .ticks
        .run_ticks_with_speed_up(due, blocks, terrain.speed_up_when_y_blocked)
    {
        return false;
    }
    *pos = terrain.ticks.pos.map(|value| value as f32);
    *vel = terrain.ticks.vel.map(|value| value as f32);
    *age_secs = terrain.ticks.age as f32 / 20.0;
    pos.iter()
        .chain(vel.iter())
        .all(|value| value.is_finite())
}
fn advance_item_particle<F>(
    pos: &mut [f32; 3],
    vel: &mut [f32; 3],
    age_secs: &mut f32,
    elapsed: f64,
    item: &mut VanillaItemParticle,
    blocks: &mut F,
) -> bool
where
    F: FnMut([f64; 6]) -> Vec<[f64; 6]>,
{
    let due = ((elapsed * 20.0).floor().max(0.0) as u32)
        .saturating_sub(item.ticks.integrated);
    if !item
        .ticks
        .run_ticks_with_speed_up(due, blocks, item.speed_up_when_y_blocked)
    {
        return false;
    }
    *pos = item.ticks.pos.map(|value| value as f32);
    *vel = item.ticks.vel.map(|value| value as f32);
    *age_secs = item.ticks.age as f32 / 20.0;
    pos.iter()
        .chain(vel.iter())
        .all(|value| value.is_finite())
}
/// `Particle.tick()` (`gcn.a()V`): remove when `age >= lifetime` (post-inc
/// `age++ >= lifetime`), gravity, clipped move, Y-blocked speedup, friction.
fn particle_tick<F>(ticks: &mut VanillaParticleTicks, blocks: &mut F, speed_up: bool) -> bool
where
    F: FnMut([f64; 6]) -> Vec<[f64; 6]>,
{
    if ticks.age >= ticks.lifetime {
        return false;
    }
    ticks.age += 1;
    ticks.vel[1] -= 0.04 * f64::from(ticks.gravity);
    let y_before = ticks.pos[1];
    terrain_move(ticks, blocks);
    particle_blocked_y_speed_up(&mut ticks.vel, y_before, ticks.pos[1], speed_up);
    let friction = f64::from(ticks.friction);
    for velocity in ticks.vel.iter_mut() {
        *velocity *= friction;
    }
    if ticks.on_ground {
        ticks.vel[0] *= 0.699_999_988_079_071;
        ticks.vel[2] *= 0.699_999_988_079_071;
    }
    ticks.integrated += 1;
    true
}
fn terrain_tick<F>(ticks: &mut VanillaParticleTicks, blocks: &mut F) -> bool
where
    F: FnMut([f64; 6]) -> Vec<[f64; 6]>,
{
    particle_tick(ticks, blocks, false)
}
/// `Particle.move(xd, yd, zd)` (`gcn.a(DDD)V`): clip against the block shapes
/// the sweep touches, latch `onGround`/`stoppedByCollision`, and zero the
/// horizontal velocity of any axis the clip shortened.
fn terrain_move<F>(ticks: &mut VanillaParticleTicks, blocks: &mut F)
where
    F: FnMut([f64; 6]) -> Vec<[f64; 6]>,
{
    if ticks.stopped_by_collision {
        return;
    }
    let applied = ticks.vel;
    let mut clipped = applied;
    let squared = clipped[0] * clipped[0] + clipped[1] * clipped[1] + clipped[2] * clipped[2];
    if (clipped[0] != 0.0 || clipped[1] != 0.0 || clipped[2] != 0.0)
        && squared < MAXIMUM_COLLISION_VELOCITY_SQUARED
    {
        let bounds = ticks.bounds();
        let sweep = [
            bounds[0] + clipped[0].min(0.0),
            bounds[1] + clipped[1].min(0.0),
            bounds[2] + clipped[2].min(0.0),
            bounds[3] + clipped[0].max(0.0),
            bounds[4] + clipped[1].max(0.0),
            bounds[5] + clipped[2].max(0.0),
        ];
        let shapes = blocks(sweep);
        clipped = collide_with_shapes(clipped, bounds, &shapes);
    }
    if clipped[0] != 0.0 || clipped[1] != 0.0 || clipped[2] != 0.0 {
        // `setLocationFromBoundingbox`: the render position is the moved AABB
        // bottom centre, which is the old position plus the clipped delta.
        for (position, delta) in ticks.pos.iter_mut().zip(clipped) {
            *position += delta;
        }
    }
    if applied[1].abs() >= 1.0e-5 && clipped[1].abs() < 1.0e-5 {
        ticks.stopped_by_collision = true;
    }
    ticks.on_ground = applied[1] != clipped[1] && applied[1] < 0.0;
    if applied[0] != clipped[0] {
        ticks.vel[0] = 0.0;
    }
    if applied[2] != clipped[2] {
        ticks.vel[2] = 0.0;
    }
}
/// `Entity.collideWithShapes(movement, box, shapes)`: Y first, then the
/// smaller of |X|/|Z|, then the other one — the order that decides which face
/// a diagonal move slides along.
fn collide_with_shapes(movement: [f64; 3], bounds: [f64; 6], shapes: &[[f64; 6]]) -> [f64; 3] {
    if shapes.is_empty() {
        return movement;
    }
    let [mut dx, mut dy, mut dz] = movement;
    let mut bounds = bounds;
    if dy != 0.0 {
        dy = shapes_collide(1, bounds, shapes, dy);
        if dy != 0.0 {
            bounds = moved_bounds(bounds, [0.0, dy, 0.0]);
        }
    }
    let x_first = dx.abs() < dz.abs();
    if x_first && dz != 0.0 {
        dz = shapes_collide(2, bounds, shapes, dz);
        if dz != 0.0 {
            bounds = moved_bounds(bounds, [0.0, 0.0, dz]);
        }
    }
    if dx != 0.0 {
        dx = shapes_collide(0, bounds, shapes, dx);
        if !x_first && dx != 0.0 {
            bounds = moved_bounds(bounds, [dx, 0.0, 0.0]);
        }
    }
    if !x_first && dz != 0.0 {
        dz = shapes_collide(2, bounds, shapes, dz);
    }
    [dx, dy, dz]
}
/// `Shapes.collide(axis, box, shapes, movement)`.
fn shapes_collide(axis: usize, bounds: [f64; 6], shapes: &[[f64; 6]], movement: f64) -> f64 {
    let mut movement = movement;
    for shape in shapes {
        if movement.abs() < 1.0e-7 {
            return 0.0;
        }
        movement = clip_axis(axis, *shape, bounds, movement);
    }
    movement
}
/// `VoxelShape.collide(axis, collisionBox, desiredOffset)` for one box: a
/// box that does not overlap on the two cross axes clips nothing, and an
/// overlapping one shortens the move to its face.
fn clip_axis(axis: usize, block: [f64; 6], bounds: [f64; 6], movement: f64) -> f64 {
    const EPSILON: f64 = 1.0e-7;
    let (first, second) = match axis {
        0 => (1, 2),
        1 => (0, 2),
        _ => (0, 1),
    };
    if bounds[first + 3] - block[first] <= -EPSILON
        || bounds[first] - block[first + 3] >= EPSILON
        || bounds[second + 3] - block[second] <= -EPSILON
        || bounds[second] - block[second + 3] >= EPSILON
    {
        return movement;
    }
    if movement > 0.0 {
        let limit = block[axis] - bounds[axis + 3];
        if limit >= -EPSILON {
            return movement.min(limit);
        }
    } else {
        let limit = block[axis + 3] - bounds[axis];
        if limit <= EPSILON {
            return movement.max(limit);
        }
    }
    movement
}
fn moved_bounds(bounds: [f64; 6], delta: [f64; 3]) -> [f64; 6] {
    [
        bounds[0] + delta[0],
        bounds[1] + delta[1],
        bounds[2] + delta[2],
        bounds[3] + delta[0],
        bounds[4] + delta[1],
        bounds[5] + delta[2],
    ]
}
fn apply_vanilla_motion_overlay(particle: &mut VanillaParticle, t: f32) {
    let spec = particle.kind.spec();
    let phase = particle.motion_phase;
    match spec.motion {
        VanillaParticleMotion::Linear | VanillaParticleMotion::Buoyant => {}
        VanillaParticleMotion::Static => {
            particle.pos = particle.origin.map(|v| v as f32);
            particle.vel = [0.0; 3];
        }
        VanillaParticleMotion::Flutter => {
            let omega = 2.1 + 1.1 * (phase / std::f32::consts::TAU);
            let amplitude = 0.045 + spec.base_radius * 0.35;
            let x = amplitude * (omega * t + phase).sin();
            let z = amplitude * (omega * t * 0.83 + phase * 1.37).cos();
            particle.pos[0] += x;
            particle.pos[2] += z;
            particle.vel[0] += amplitude * omega * (omega * t + phase).cos();
            particle.vel[2] -= amplitude * omega * 0.83 * (omega * t * 0.83 + phase * 1.37).sin();
        }
        VanillaParticleMotion::Swirl => {
            let omega = 3.2 + 1.4 * (phase / std::f32::consts::TAU);
            let radius = spec.base_radius * (0.35 + 0.65 * (1.0 + (t * 0.7).sin()) * 0.5);
            let angle = omega * t + phase;
            let x = radius * angle.cos();
            let z = radius * angle.sin();
            particle.pos[0] += x;
            particle.pos[2] += z;
            particle.vel[0] += -radius * omega * angle.sin();
            particle.vel[2] += radius * omega * angle.cos();
        }
        VanillaParticleMotion::Shockwave => {
            let expansion = 1.0 + 0.85 * t;
            let vel = particle.initial_velocity.map(|v| v as f32);
            for (axis, &v) in vel.iter().enumerate() {
                particle.pos[axis] = particle.origin[axis] as f32 + v * t * expansion;
                particle.vel[axis] = v * (1.0 + 1.7 * t);
            }
        }
        VanillaParticleMotion::Emitter => {
            let bob = 0.025 * (t * 2.4 + phase).sin();
            particle.pos = particle.origin.map(|v| v as f32);
            particle.pos[1] += bob;
            particle.vel = [0.0, 0.06 * (t * 2.4 + phase).cos(), 0.0];
        }
    }
}
fn particle_hash01(mut x: u64) -> f32 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    ((x >> 40) as f32) / 16_777_215.0
}
/// One uniform `0.0..=1.0` draw from `seed` — the deterministic stand-in for
/// vanilla's shared client `RandomSource.nextFloat()` used by every
/// packet-driven spawn site. Each logical draw needs its own seed.
pub fn vanilla_particle_unit(seed: u64) -> f32 {
    particle_hash01(seed)
}
fn particle_dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
/// SplitMix64 increment, used to derive one independent stream per
/// packet particle.
const PARTICLE_GOLDEN: u64 = 0x9e37_79b9_7f4a_7c15;
fn particle_mix(mut state: u64) -> u64 {
    state = state.wrapping_add(PARTICLE_GOLDEN);
    let mut z = state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}
/// One uniform draw in `(0, 1]` on a 53-bit mantissa.
fn particle_unit(state: &mut u64) -> f64 {
    *state = particle_mix(*state);
    ((*state >> 11) as f64 + 0.5) / 9_007_199_254_740_992.0
}
/// Standard-normal draw `channel` of the stream `seed` — vanilla's
/// `RandomSource.nextGaussian`, Box–Muller over two SplitMix64 words.
/// Independent per channel and deterministic per `(seed, channel)`.
fn vanilla_particle_gaussian(seed: u64, channel: u32) -> f32 {
    let mut state = seed ^ (u64::from(channel) + 1).wrapping_mul(PARTICLE_GOLDEN);
    let radius = (-2.0 * particle_unit(&mut state).ln()).sqrt();
    (radius * (std::f64::consts::TAU * particle_unit(&mut state)).cos()) as f32
}
fn particle_normalize(v: [f32; 3]) -> Option<[f32; 3]> {
    if !v.iter().all(|c| c.is_finite()) {
        return None;
    }
    let length = particle_dot(v, v).sqrt();
    if !length.is_finite() || length < 1e-8 {
        return None;
    }
    Some(v.map(|c| c / length))
}
#[cfg(test)]
mod hanging_sign_tests {
    use super::*;
    fn mesh_y_bounds(mesh: &ExtrudedMesh) -> (f32, f32) {
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for quad in &mesh.quads {
            for p in &quad.positions {
                lo = lo.min(p[1]);
                hi = hi.max(p[1]);
            }
        }
        (lo, hi)
    }
    #[test]
    fn hanging_sign_variants_emit_dedicated_board_chains_and_wall_plank() {
        let ceiling_parallel = build_extended_ber_mesh(
            VanillaBerExtendedKind::Sign,
            VanillaBerExtendedState::HangingSign {
                wall: false,
                attached: false,
                glowing: false,
                facing_yaw: 0.0,
                dye: BerDyeColor::Black,
                front_lines: 2,
                back_lines: 0,
            },
        );
        let ceiling_v = build_extended_ber_mesh(
            VanillaBerExtendedKind::Sign,
            VanillaBerExtendedState::HangingSign {
                wall: false,
                attached: true,
                glowing: false,
                facing_yaw: 0.0,
                dye: BerDyeColor::Black,
                front_lines: 2,
                back_lines: 0,
            },
        );
        let wall_hanging = build_extended_ber_mesh(
            VanillaBerExtendedKind::Sign,
            VanillaBerExtendedState::HangingSign {
                wall: true,
                attached: false,
                glowing: false,
                facing_yaw: 0.0,
                dye: BerDyeColor::Black,
                front_lines: 2,
                back_lines: 0,
            },
        );
        // Wall hanging sign adds the top crossbar plank (6 extra quads over parallel ceiling chains).
        assert_eq!(wall_hanging.quads.len(), ceiling_parallel.quads.len() + 6);
        assert_eq!(ceiling_v.quads.len(), ceiling_parallel.quads.len());

        // Dedicated hanging board sits at y = 0.0..0.625, spanning x = 0.0625..0.9375.
        let (lo_y, hi_y) = mesh_y_bounds(&wall_hanging);
        assert!(lo_y.abs() < 1e-5, "hanging board bottom at y=0, got {lo_y}");
        assert!((hi_y - 1.0).abs() < 1e-5, "wall plank top at y=1, got {hi_y}");

        // Legacy `Sign { hanging: true, .. }` routes through the same dedicated geometry.
        let legacy_hanging = build_extended_ber_mesh(
            VanillaBerExtendedKind::Sign,
            VanillaBerExtendedState::Sign {
                wall: true,
                hanging: true,
                glowing: false,
                facing_yaw: 0.0,
            },
        );
        let standing = build_extended_ber_mesh(
            VanillaBerExtendedKind::Sign,
            VanillaBerExtendedState::Sign {
                wall: false,
                hanging: false,
                glowing: false,
                facing_yaw: 0.0,
            },
        );
        assert_ne!(legacy_hanging.quads.len(), standing.quads.len());
    }

    #[test]
    fn sign_glyph_quads_generate_atlas_uvs_and_skip_whitespace() {
        let uv_a = sign_font_glyph_uv('A');
        // 'A' is 0x41 -> col 1, row 4 in the 16×16 ascii.png grid.
        assert!((uv_a[0][0] - 1.0 / 16.0).abs() < 1e-6);
        assert!((uv_a[1][0] - 2.0 / 16.0).abs() < 1e-6);
        assert!((uv_a[2][1] - 4.0 / 16.0).abs() < 1e-6);
        assert!((uv_a[0][1] - 5.0 / 16.0).abs() < 1e-6);

        let mut mesh = ExtrudedMesh::new();
        let emitted = ber_sign_text_glyph_quads(
            &mut mesh,
            true,
            BerDyeColor::Cyan,
            &["Hi A", "   ", "B"],
            &["OK"],
            true,
        );
        // "Hi A" (3 non-space) + "B" (1) + "OK" (2) = 6 glyph quads.
        assert_eq!(emitted, 6);
        assert_eq!(mesh.quads.len(), 6);
        let glow_tint = 213 + BerDyeColor::Cyan as i32;
        assert!(mesh.quads.iter().all(|q| q.tint_index == glow_tint));
        let front_count = mesh.quads.iter().filter(|q| q.normal[2] > 0.9).count();
        let back_count = mesh.quads.iter().filter(|q| q.normal[2] < -0.9).count();
        assert_eq!(front_count, 4);
        assert_eq!(back_count, 2);
    }
}

#[cfg(test)]
mod multi_material_ber_tests {
    use super::*;
    use std::collections::HashSet;

    fn slot_set(kind: VanillaBerExtendedKind, state: VanillaBerExtendedState) -> HashSet<i32> {
        ber_material_slot_specs(kind, state)
            .into_iter()
            .map(|spec| i32::from(spec.material))
            .collect()
    }

    #[test]
    fn multi_material_ber_slots_cover_21_of_22_kinds_and_every_emitted_quad() {
        let mut covered = 0usize;
        for kind in VANILLA_EXTENDED_BER_KINDS {
            let state = default_extended_ber_state(kind);
            let specs = ber_material_slot_specs(kind, state);
            if kind == VanillaBerExtendedKind::Beacon {
                assert!(specs.is_empty(), "beacon uses packed-RGB beam lane");
                continue;
            }
            assert!(
                !specs.is_empty(),
                "expected multi-material slot specs for {kind:?}"
            );
            covered += 1;

            let ids: HashSet<i32> = specs.iter().map(|s| i32::from(s.material)).collect();
            assert_eq!(
                ids.len(),
                specs.len(),
                "duplicate material ids in slot specs for {kind:?}"
            );

            let mesh = build_extended_ber_mesh(kind, state);
            for quad in &mesh.quads {
                assert!(
                    ids.contains(&quad.tint_index),
                    "{kind:?} emitted quad tint_index {} missing from slot specs {specs:?}",
                    quad.tint_index
                );
            }
        }
        assert_eq!(covered, 21);
    }

    #[test]
    fn upgraded_ber_families_assign_distinct_per_part_slots_and_roles() {
        // Banner: pole/bar (Frame) vs dyed flag (DyedPrimary)
        let banner_state = VanillaBerExtendedState::Banner {
            wall: false,
            sway_rad: 0.1,
            facing_yaw: 0.0,
            dye: BerDyeColor::Blue,
        };
        let banner_specs = ber_material_slot_specs(VanillaBerExtendedKind::Banner, banner_state);
        assert!(banner_specs
            .iter()
            .any(|s| s.material == 33 && s.role == BerMaterialRole::Frame));
        assert!(banner_specs.iter().any(|s| {
            s.material == BerDyeColor::Blue.tint_index() as u16
                && s.role == BerMaterialRole::DyedPrimary(BerDyeColor::Blue)
        }));

        // EnchantingTable: book covers (Primary) vs open pages (Accent)
        let enc_state = VanillaBerExtendedState::EnchantingTable {
            facing_yaw: 0.0,
            book_yaw_rad: 0.5,
            page_open: 0.8,
        };
        let enc_specs = ber_material_slot_specs(VanillaBerExtendedKind::EnchantingTable, enc_state);
        assert_eq!(
            enc_specs,
            vec![
                BerMaterialSlotSpec::new(42, BerMaterialRole::Primary),
                BerMaterialSlotSpec::new(43, BerMaterialRole::Accent),
            ]
        );

        // Bell: mount frame (Frame) vs bell body (Primary) vs clapper (Accent)
        let bell_specs = ber_material_slot_specs(
            VanillaBerExtendedKind::Bell,
            default_extended_ber_state(VanillaBerExtendedKind::Bell),
        );
        assert_eq!(bell_specs.len(), 3);
        assert_eq!(bell_specs[0].role, BerMaterialRole::Frame);
        assert_eq!(bell_specs[1].role, BerMaterialRole::Primary);
        assert_eq!(bell_specs[2].role, BerMaterialRole::Accent);

        // Conduit: base shell vs active eye vs rotating cage
        let conduit_state = VanillaBerExtendedState::Conduit {
            cage_yaw_rad: 1.0,
            eye_open: 1.0,
        };
        let conduit_specs = ber_material_slot_specs(VanillaBerExtendedKind::Conduit, conduit_state);
        assert_eq!(
            conduit_specs,
            vec![
                BerMaterialSlotSpec::new(47, BerMaterialRole::Primary),
                BerMaterialSlotSpec::new(48, BerMaterialRole::ConduitEye { active: true }),
                BerMaterialSlotSpec::new(49, BerMaterialRole::ConduitCage),
            ]
        );

        // DecoratedPot: base/neck, body side, lip, plus 4 sherd faces
        let pot_state = VanillaBerExtendedState::DecoratedPot {
            facing: VanillaBerFacing::North,
            wobble: 0.0,
            sherds: [1, 2, 3, 4],
        };
        let pot_specs = ber_material_slot_specs(VanillaBerExtendedKind::DecoratedPot, pot_state);
        assert_eq!(pot_specs.len(), 7);
        let pot_mesh = build_extended_ber_mesh(VanillaBerExtendedKind::DecoratedPot, pot_state);
        let pot_ids = slot_set(VanillaBerExtendedKind::DecoratedPot, pot_state);
        assert!(pot_mesh.quads.iter().all(|q| pot_ids.contains(&q.tint_index)));

        // TrialSpawner & Vault: frame vs normal/ominous cores
        let ts_state = VanillaBerExtendedState::TrialSpawner {
            spin_rad: 0.4,
            active: true,
            ominous: true,
            mob_scale: 0.8,
        };
        let ts_mesh = build_extended_ber_mesh(VanillaBerExtendedKind::TrialSpawner, ts_state);
        let ts_ids = slot_set(VanillaBerExtendedKind::TrialSpawner, ts_state);
        assert!(ts_mesh.quads.iter().all(|q| ts_ids.contains(&q.tint_index)));

        let vault_state = VanillaBerExtendedState::Vault {
            spin_rad: 0.4,
            active: true,
            ominous: true,
        };
        let vault_mesh = build_extended_ber_mesh(VanillaBerExtendedKind::Vault, vault_state);
        let vault_ids = slot_set(VanillaBerExtendedKind::Vault, vault_state);
        assert!(vault_mesh.quads.iter().all(|q| vault_ids.contains(&q.tint_index)));

        // ShulkerBox, Lectern, Campfire, Brushable, MovingPiston, Skull, EndGateway
        for state in [
            VanillaBerExtendedState::ShulkerBox {
                open_progress: 0.5,
                facing: VanillaBerFacing::Up,
                dye: BerDyeColor::Cyan,
            },
            VanillaBerExtendedState::Lectern {
                has_book: true,
                facing: VanillaBerFacing::South,
            },
            VanillaBerExtendedState::CampfireFacing {
                lit: true,
                item_count: 4,
                soul: false,
                facing: VanillaBerFacing::East,
            },
            VanillaBerExtendedState::BrushableSand {
                dusted: 3,
                item_id: 5,
                facing: VanillaBerFacing::Up,
            },
            VanillaBerExtendedState::BrushableGravel {
                dusted: 2,
                item_id: 0,
                facing: VanillaBerFacing::Up,
            },
            VanillaBerExtendedState::MovingPistonHead {
                facing: VanillaBerFacing::North,
                progress: 0.5,
                extending: true,
                short_arm: false,
                sticky: true,
            },
            VanillaBerExtendedState::Skull {
                skull: BerSkullKind::EnderDragon,
                wall: false,
                yaw_deg: 45.0,
                jaw_open: 0.4,
            },
            VanillaBerExtendedState::EndGateway {
                spin_rad: 0.2,
                active: true,
            },
        ] {
            let kind = state.kind();
            let mesh = build_extended_ber_mesh(kind, state);
            let ids = slot_set(kind, state);
            assert!(!mesh.quads.is_empty(), "{kind:?} should emit quads");
            assert!(
                mesh.quads.iter().all(|q| ids.contains(&q.tint_index)),
                "{kind:?} emitted quad tint_index outside slot specs"
            );
        }
    }

    #[test]
    fn build_sign_ber_mesh_with_glyphs_covers_standing_and_hanging_slots() {
        let state = VanillaBerExtendedState::SignText {
            wall: false,
            hanging: true,
            glowing: true,
            facing_yaw: 0.0,
            dye: BerDyeColor::Yellow,
            front_lines: 2,
            back_lines: 1,
        };
        let mesh = build_sign_ber_mesh_with_glyphs(
            false,
            true,
            false,
            true,
            0.0,
            BerDyeColor::Yellow,
            &["Hello", "World"],
            &["Back"],
        );
        let ids = slot_set(VanillaBerExtendedKind::Sign, state);
        let glow_text_mat = 213 + BerDyeColor::Yellow as i32;
        // "Hello"(5) + "World"(5) + "Back"(4) = 14 glyph quads.
        let glyph_quads = mesh
            .quads
            .iter()
            .filter(|q| q.tint_index == glow_text_mat)
            .count();
        assert_eq!(glyph_quads, 14);
        assert!(mesh.quads.iter().all(|q| ids.contains(&q.tint_index)));
    }
}

#[cfg(test)]
mod structure_and_spawner_overlay_tests {
    use super::*;

    fn mesh_bounds(mesh: &ExtrudedMesh) -> ([f32; 3], [f32; 3]) {
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        for point in mesh.quads.iter().flat_map(|quad| quad.positions.iter()) {
            for (axis, value) in point.iter().enumerate() {
                lo[axis] = lo[axis].min(*value);
                hi[axis] = hi[axis].max(*value);
            }
        }
        (lo, hi)
    }

    fn quad_extent(quad: &ExtrudedQuad) -> [f32; 3] {
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        for point in &quad.positions {
            for (axis, value) in point.iter().enumerate() {
                lo[axis] = lo[axis].min(*value);
                hi[axis] = hi[axis].max(*value);
            }
        }
        [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]]
    }

    fn structure_state(
        offset: [i32; 3],
        size: [i32; 3],
        mode: BerStructureMode,
        show_bounding_box: bool,
    ) -> VanillaBerOverlayState {
        VanillaBerOverlayState::StructureBlock {
            offset,
            size,
            mode,
            mirror: BerStructureMirror::None,
            rotation: BerStructureRotation::None,
            show_bounding_box,
        }
    }

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() <= 1e-5,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn structure_block_emits_twelve_edge_bars_over_offset_and_size() {
        let mesh = build_overlay_ber_mesh(
            VanillaBerOverlayKind::StructureBlock,
            structure_state([2, 5, -3], [3, 4, 5], BerStructureMode::Save, true),
        );
        // 12 edges, each a six-face bar.
        assert_eq!(mesh.quads.len(), 72, "expected 12 edge bars");
        assert!(mesh
            .quads
            .iter()
            .all(|quad| quad.tint_index == BER_MAT_STRUCTURE_OUTLINE));
        // Every quad is a bar: at least two axes are within one edge width.
        for quad in &mesh.quads {
            let extent = quad_extent(quad);
            let thin = extent
                .iter()
                .filter(|axis| **axis <= 2.0 * BER_STRUCTURE_EDGE_HALF_WIDTH + 1e-5)
                .count();
            assert!(thin >= 2, "quad extents {extent:?} are not a thin bar");
        }
        let (lo, hi) = mesh_bounds(&mesh);
        let half = BER_STRUCTURE_EDGE_HALF_WIDTH;
        // The box spans `[offset, offset + size]`, inflated by the bar width.
        for (axis, (origin, length)) in [(2_i32, 3_i32), (5, 4), (-3, 5)].iter().copied().enumerate() {
            assert_close(lo[axis], origin as f32 - half);
            assert_close(hi[axis], origin as f32 + length as f32 + half);
        }
    }

    #[test]
    fn structure_block_outline_is_gated_by_mode_flag_and_size() {
        let cases = [
            (structure_state([0; 3], [0, 2, 2], BerStructureMode::Save, true), 0usize),
            (structure_state([0; 3], [2, 0, 2], BerStructureMode::Load, true), 0usize),
            (structure_state([0; 3], [2, 2, 0], BerStructureMode::Save, true), 0usize),
            (structure_state([0; 3], [2, 2, 2], BerStructureMode::Corner, true), 0usize),
            (structure_state([0; 3], [2, 2, 2], BerStructureMode::Data, true), 0usize),
            (structure_state([0; 3], [2, 2, 2], BerStructureMode::Load, false), 0usize),
            (structure_state([0; 3], [2, 2, 2], BerStructureMode::Load, true), 72usize),
            // `SAVE` draws the box whether or not `showboundingbox` is set.
            (structure_state([0; 3], [2, 2, 2], BerStructureMode::Save, false), 72usize),
        ];
        for (state, expected) in cases {
            let mesh = build_overlay_ber_mesh(VanillaBerOverlayKind::StructureBlock, state);
            assert_eq!(mesh.quads.len(), expected, "state {state:?}");
        }
    }

    #[test]
    fn structure_block_mirror_and_rotation_place_the_box_like_vanilla() {
        // offset `[2, 0, 3]`, size `[3, 2, 5]`, as
        // `(mirror, rotation, min_x, max_x, min_z, max_z)`.
        //
        // The mirror signs `(dx, dz)` and the rotation branch anchors the box
        // on `offset`, adding `1` on the axis a negative extent starts from.
        // `LEFT_RIGHT` negates z, so its box starts one block along +z and runs
        // back towards -z; a quarter turn swaps the extents.
        let cases = [
            (BerStructureMirror::None, BerStructureRotation::None, 2.0_f32, 5.0_f32, 3.0_f32, 8.0_f32),
            (BerStructureMirror::None, BerStructureRotation::Clockwise90, 3.0, -2.0, 3.0, 6.0),
            (BerStructureMirror::None, BerStructureRotation::Clockwise180, 3.0, 0.0, 4.0, -1.0),
            (
                BerStructureMirror::None,
                BerStructureRotation::Counterclockwise90,
                2.0,
                7.0,
                4.0,
                1.0,
            ),
            (BerStructureMirror::LeftRight, BerStructureRotation::None, 2.0, 5.0, 4.0, -1.0),
            (BerStructureMirror::FrontBack, BerStructureRotation::None, 3.0, 0.0, 3.0, 8.0),
        ];
        let half = BER_STRUCTURE_EDGE_HALF_WIDTH;
        for (mirror, rotation, min_x, max_x, min_z, max_z) in cases {
            let state = VanillaBerOverlayState::StructureBlock {
                offset: [2, 0, 3],
                size: [3, 2, 5],
                mode: BerStructureMode::Save,
                mirror,
                rotation,
                show_bounding_box: true,
            };
            let (lo, hi) = mesh_bounds(&build_overlay_ber_mesh(
                VanillaBerOverlayKind::StructureBlock,
                state,
            ));
            assert_close(lo[0], min_x.min(max_x) - half);
            assert_close(hi[0], min_x.max(max_x) + half);
            assert_close(lo[2], min_z.min(max_z) - half);
            assert_close(hi[2], min_z.max(max_z) + half);
            // The y span is never mirrored or rotated.
            assert_close(lo[1], -half);
            assert_close(hi[1], 2.0 + half);
        }
    }

    #[test]
    fn spawner_preview_emits_centred_mini_mob_inside_the_cage() {
        // Tall, cube and wide entity bounds all normalise through the renderer
        // scale, so the preview stays orthotopic to the cage.
        for (width, height) in [(0.6_f32, 1.95_f32), (0.4, 0.4), (1.95, 2.2)] {
            let state = VanillaBerOverlayState::spawner_at(0.0, 200, width, height, true);
            let mesh = build_overlay_ber_mesh(VanillaBerOverlayKind::Spawner, state);
            assert!(!mesh.quads.is_empty(), "empty preview for {width}x{height}");
            assert!(mesh
                .quads
                .iter()
                .all(|quad| quad.tint_index == BER_MAT_SPAWNER_MOB));
            assert!(
                mesh.quads
                    .iter()
                    .flat_map(|quad| quad.positions.iter().flatten())
                    .all(|value| value.is_finite()),
                "non-finite preview vertex"
            );
            let (lo, hi) = mesh_bounds(&mesh);
            assert!(lo[1] >= 0.1 && hi[1] <= 0.9, "y span {lo:?}..{hi:?}");
            assert!(lo[0] >= 0.0 && hi[0] <= 1.0, "x span {lo:?}..{hi:?}");
            assert!(lo[2] >= 0.0 && hi[2] <= 1.0, "z span {lo:?}..{hi:?}");

            let count = mesh.quads.iter().map(|quad| quad.positions.len()).sum::<usize>() as f32;
            let mut centre = [0.0_f32; 3];
            for point in mesh.quads.iter().flat_map(|quad| quad.positions.iter()) {
                for (axis, value) in point.iter().enumerate() {
                    centre[axis] += *value;
                }
            }
            let centre = centre.map(|axis| axis / count);
            assert!((centre[0] - 0.5).abs() <= 0.2, "x centre {centre:?}");
            assert!((centre[2] - 0.5).abs() <= 0.2, "z centre {centre:?}");
        }
    }

    #[test]
    fn spawner_preview_rotates_monotonically_with_time() {
        let mut previous: Option<f32> = None;
        let mut advanced = 0usize;
        // Start at 0.1s: `MobSpawnerLogic` initialises both rotation fields to
        // zero, so the whole first tick interpolates zero to zero and the
        // preview only starts turning on the second tick.
        for step in 0..20 {
            let time_seconds = 0.1 + step as f32 * 0.01;
            let state = VanillaBerOverlayState::spawner_at(time_seconds, 200, 0.6, 1.95, true);
            let mesh = build_overlay_ber_mesh(VanillaBerOverlayKind::Spawner, state);
            // The highest vertex keeps its height through a yaw rotation, so
            // tracking it isolates the spin from the fixed -30 degree pitch.
            let mut top = [0.0_f32; 3];
            for point in mesh.quads.iter().flat_map(|quad| quad.positions.iter()) {
                if point[1] > top[1] {
                    top = *point;
                }
            }
            let bearing = (top[2] - 0.5).atan2(top[0] - 0.5).rem_euclid(std::f32::consts::TAU);
            if let Some(last) = previous {
                // `Axis.YP.rotationDegrees` turns +X towards -Z, so a positive
                // yaw lowers the bearing of the tracked corner by the yaw step.
                let delta = (last - bearing).rem_euclid(std::f32::consts::TAU);
                assert!(
                    delta > 0.0 && delta < std::f32::consts::FRAC_PI_2,
                    "spin did not advance at {time_seconds}s: {last} -> {bearing}"
                );
                advanced += 1;
            }
            previous = Some(bearing);
        }
        assert_eq!(advanced, 19);
        // The rendered yaw itself is the vanilla `lerp * 10` chain, so it must
        // advance with the tick clock too.
        let early = spawner_preview_yaw_rad(0.0, spawner_spin_step_degrees(200), 0.0);
        let late = spawner_preview_yaw_rad(0.0, spawner_spin_step_degrees(200), 1.0);
        assert!(late > early);
        assert!(early.is_finite() && late.is_finite());
    }

    #[test]
    fn spawner_clock_matches_mob_spawner_logic() {
        // `1000 / (spawnDelay + 200)` degrees per tick, wrapped to 0..360.
        assert_close(spawner_spin_step_degrees(200) as f32, 2.5);
        assert_close(spawner_spin_step_degrees(800) as f32, 1.0);
        let (last, current) = spawner_rotation_pair(1, 200);
        assert_close(last as f32, 0.0);
        assert_close(current as f32, 2.5);
        // Tick 144 reaches 360 degrees and wraps back to zero.
        let (last, current) = spawner_rotation_pair(145, 200);
        assert_close(last as f32, 0.0);
        assert_close(current as f32, 2.5);
    }

    #[test]
    fn overlay_lane_dispatches_through_the_shared_emit_path() {
        let spawner = default_overlay_ber_state(VanillaBerOverlayKind::Spawner);
        let direct = build_overlay_ber_mesh(VanillaBerOverlayKind::Spawner, spawner);
        let routed = build_ber_mesh(VanillaBerOverlayKind::Spawner, spawner);
        assert!(!direct.quads.is_empty());
        assert_eq!(direct.quads.len(), routed.quads.len());

        // A mismatched pair stays empty instead of panicking.
        let mismatched = build_ber_mesh(VanillaBerOverlayKind::StructureBlock, spawner);
        assert!(mismatched.quads.is_empty());

        // An inactive spawner draws no mini-mob.
        let dormant = VanillaBerOverlayState::Spawner {
            rotation: 0.0,
            last_rotation: 0.0,
            partial_tick: 0.0,
            mob_width: 0.6,
            mob_height: 1.95,
            active: false,
        };
        assert!(build_ber_mesh(VanillaBerOverlayKind::Spawner, dormant)
            .quads
            .is_empty());

        // The legacy and extended lanes are untouched by the overlay variant.
        let legacy = build_ber_mesh(
            VanillaBerKind::Chest,
            VanillaBerState::Chest {
                lid_open: 0.0,
                double: false,
                facing: VanillaBerFacing::North,
            },
        );
        assert!(!legacy.quads.is_empty());
    }

    #[test]
    fn overlay_material_slots_cover_every_emitted_quad() {
        for kind in VANILLA_BER_OVERLAY_KINDS {
            let state = default_overlay_ber_state(kind);
            let specs = ber_overlay_material_slot_specs(kind, state);
            assert_eq!(specs.len(), 1, "expected one material per overlay family");
            let ids: Vec<i32> = specs.iter().map(|spec| i32::from(spec.material)).collect();
            let mesh = build_overlay_ber_mesh(kind, state);
            assert!(!mesh.quads.is_empty());
            for quad in &mesh.quads {
                assert!(
                    ids.contains(&quad.tint_index),
                    "{kind:?} emitted tint_index {} outside the slot specs",
                    quad.tint_index
                );
            }
        }
        // A mismatched pair carries no slots, mirroring the empty mesh.
        let spawner = default_overlay_ber_state(VanillaBerOverlayKind::Spawner);
        assert!(ber_overlay_material_slot_specs(VanillaBerOverlayKind::StructureBlock, spawner)
            .is_empty());
    }

    #[test]
    fn overlay_classification_covers_the_two_remaining_renderers() {
        assert_eq!(
            classify_vanilla_ber_overlay("minecraft:structure_block"),
            Some(VanillaBerOverlayKind::StructureBlock)
        );
        assert_eq!(
            classify_vanilla_ber_overlay("mob_spawner"),
            Some(VanillaBerOverlayKind::Spawner)
        );
        // The trial spawner keeps its own extended catalogue slot and state.
        assert_eq!(classify_vanilla_ber_overlay("minecraft:trial_spawner"), None);
        assert_eq!(
            classify_vanilla_ber_extended("minecraft:trial_spawner"),
            Some(VanillaBerExtendedKind::TrialSpawner)
        );
        for kind in VANILLA_BER_OVERLAY_KINDS {
            assert_eq!(default_overlay_ber_state(kind).kind(), kind);
        }
    }
}
