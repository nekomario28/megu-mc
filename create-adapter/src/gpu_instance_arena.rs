// SPDX-License-Identifier: LGPL-3.0-or-later
#![forbid(unsafe_code)]

//! Phase 4 Create Client Comfort Core:
//!
//! 1. **Content-Addressed Lazy Model Deduplication** ([`LazyModelDeduplicator`]):
//!    Deduplicates identical Create part / contraption static meshes by canonical
//!    128-bit content hash and bakes GPU geometry lazily on first visible demand.
//! 2. **Analytical GPU-Instanced Kinetic Arena** ([`AnalyticalKineticInstanceArena`]):
//!    Packs each rotating Create part (shaft, cogwheel, large cogwheel, water wheel)
//!    into a 32-byte `#[repr(C)]` [`GpuKineticInstance`] updated ONLY on kinetic
//!    topology/RPM diff (`KineticUpdateTag`) — **0 bytes uploaded and 0 per-part
//!    CPU matrix evaluations on steady frames**.
//! 3. **Contraption Rigid Sub-Arena** ([`ContraptionSubArena`]):
//!    Separates static glued block geometry (shared via [`LazyModelDeduplicator`])
//!    from a single 32-byte [`GpuContraptionPose`] per moving contraption
//!    (`O(N_contraptions)` instead of `O(N_contraption_blocks)`).

use std::collections::{BTreeMap, HashMap};
use std::mem::size_of;

use crate::create_compat::{
    cogwheel_half_tooth_deg, KineticBerPart, KINETIC_DEG_PER_RPM_TICK, KINETIC_TICKS_PER_SECOND,
};
use crate::factory::{Axis, DimBlockPos, KineticUpdateTag};

/// Canonical 128-bit content hash for geometry / model deduplication.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModelHash(pub u64, pub u64);

impl ModelHash {
    /// Deterministic 128-bit FNV-1a twin hash over canonical geometry bytes.
    pub fn of_bytes(bytes: &[u8]) -> Self {
        let mut h1 = 0xcbf2_9ce4_8422_2325u64;
        let mut h2 = 0xaf63_dc4c_8601_ec8cu64;
        for &b in bytes {
            h1 ^= u64::from(b);
            h1 = h1.wrapping_mul(0x0000_0100_0000_01b3);
            h2 ^= u64::from(b).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            h2 = h2.rotate_left(7).wrapping_mul(0x0000_0100_0000_01b3);
        }
        Self(h1, h2)
    }
}

/// Stable GPU mesh handle returned by [`LazyModelDeduplicator`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModelHandle(pub u32);

#[derive(Clone, Debug)]
struct DeduplicatedModel {
    raw_bytes_per_instance: usize,
    ref_count: u32,
    baked: bool,
    baked_bytes: usize,
}

/// Memory & deduplication accounting snapshot for Create asset RAM tracking.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ModelDedupStats {
    pub logical_instances: usize,
    pub unique_models: usize,
    pub baked_models: usize,
    pub unbaked_lazy_models: usize,
    pub unshared_raw_bytes: usize,
    pub resident_dedup_bytes: usize,
    pub ram_saved_pct: f64,
}

/// Content-addressed lazy model baker & deduplicator for Create parts and
/// contraption sub-meshes.
#[derive(Default)]
pub struct LazyModelDeduplicator {
    by_hash: HashMap<ModelHash, ModelHandle>,
    models: Vec<DeduplicatedModel>,
    logical_instances: usize,
}

impl LazyModelDeduplicator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Intern a model by canonical geometry descriptor without baking GPU
    /// buffers until [`Self::ensure_baked`] is called on first visible frame.
    pub fn intern_lazy(&mut self, canonical_descriptor: &[u8], baked_bytes: usize) -> ModelHandle {
        let hash = ModelHash::of_bytes(canonical_descriptor);
        self.logical_instances += 1;
        if let Some(&handle) = self.by_hash.get(&hash) {
            self.models[handle.0 as usize].ref_count += 1;
            return handle;
        }
        let handle = ModelHandle(self.models.len() as u32);
        self.by_hash.insert(hash, handle);
        self.models.push(DeduplicatedModel {
            raw_bytes_per_instance: baked_bytes,
            ref_count: 1,
            baked: false,
            baked_bytes,
        });
        handle
    }

    /// Bake the model on first visible demand; subsequent calls are O(1) no-ops.
    /// Returns `true` iff this call triggered the one-time bake.
    pub fn ensure_baked(&mut self, handle: ModelHandle) -> bool {
        let Some(entry) = self.models.get_mut(handle.0 as usize) else {
            return false;
        };
        if entry.baked {
            return false;
        }
        entry.baked = true;
        true
    }

    pub fn is_baked(&self, handle: ModelHandle) -> bool {
        self.models.get(handle.0 as usize).is_some_and(|e| e.baked)
    }

    pub fn stats(&self) -> ModelDedupStats {
        let unique_models = self.models.len();
        let mut baked_models = 0usize;
        let mut unshared_raw_bytes = 0usize;
        let mut resident_dedup_bytes = 0usize;
        for m in &self.models {
            unshared_raw_bytes += m.raw_bytes_per_instance * m.ref_count as usize;
            if m.baked {
                baked_models += 1;
                resident_dedup_bytes += m.baked_bytes;
            }
        }
        let ram_saved_pct = if unshared_raw_bytes == 0 {
            0.0
        } else {
            (1.0 - (resident_dedup_bytes as f64 / unshared_raw_bytes as f64)) * 100.0
        };
        ModelDedupStats {
            logical_instances: self.logical_instances,
            unique_models,
            baked_models,
            unbaked_lazy_models: unique_models - baked_models,
            unshared_raw_bytes,
            resident_dedup_bytes,
            ram_saved_pct,
        }
    }
}

/// 32-byte GPU-resident analytical rotating kinetic instance.
///
/// Uploaded ONCE when RPM or topology changes; GPU evaluates
/// `angle_deg = (ticks * deg_per_tick + phase_deg) mod 360` every frame with
/// zero per-frame CPU work.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpuKineticInstance {
    pub origin_x: f32,
    pub origin_y: f32,
    pub origin_z: f32,
    /// `rpm * KINETIC_DEG_PER_RPM_TICK` (degrees per tick; sign encodes direction).
    pub deg_per_tick: f32,
    /// Static phase offset in degrees (e.g. cogwheel interlocking half-tooth offset).
    pub phase_deg: f32,
    /// Deduplicated static model handle in [`LazyModelDeduplicator`].
    pub model_handle: u32,
    /// `[axis:2][overstressed:1][large_cog:1][active:1]`
    pub axis_and_flags: u32,
    /// `[sky_light:4][block_light:4][tint_rgb:24]`
    pub light_and_tint: u32,
}

const _: () = assert!(size_of::<GpuKineticInstance>() == 32);

impl GpuKineticInstance {
    pub const FLAG_OVERSTRESSED: u32 = 1 << 2;
    pub const FLAG_LARGE_COG: u32 = 1 << 3;
    pub const FLAG_ACTIVE: u32 = 1 << 4;

    pub fn new(
        pos: DimBlockPos,
        axis: Axis,
        part: KineticBerPart,
        rpm: f32,
        overstressed: bool,
        model_handle: ModelHandle,
        light_and_tint: u32,
    ) -> Self {
        let rpm = if rpm.is_finite() && !overstressed {
            rpm
        } else {
            0.0
        };
        let (phase_deg, large_flag) = match part {
            KineticBerPart::Cogwheel { large } => {
                let dir = if rpm > 0.0 {
                    1.0
                } else if rpm < 0.0 {
                    -1.0
                } else {
                    0.0
                };
                (
                    cogwheel_half_tooth_deg(large) * dir,
                    if large { Self::FLAG_LARGE_COG } else { 0 },
                )
            }
            _ => (0.0, 0),
        };
        let axis_bits = (axis.index() as u32) & 0x3;
        let stress_bit = if overstressed {
            Self::FLAG_OVERSTRESSED
        } else {
            0
        };
        Self {
            origin_x: pos.x as f32,
            origin_y: pos.y as f32,
            origin_z: pos.z as f32,
            deg_per_tick: rpm * KINETIC_DEG_PER_RPM_TICK,
            phase_deg,
            model_handle: model_handle.0,
            axis_and_flags: axis_bits | stress_bit | large_flag | Self::FLAG_ACTIVE,
            light_and_tint,
        }
    }

    /// Reference CPU mirror of the GPU vertex shader's analytical rotation formula.
    #[inline]
    pub fn eval_angle_deg(&self, elapsed_secs: f32, partial_tick: f32) -> f32 {
        let elapsed = if elapsed_secs.is_finite() {
            elapsed_secs.max(0.0)
        } else {
            0.0
        };
        let pt = if partial_tick.is_finite() {
            partial_tick.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let ticks = elapsed * KINETIC_TICKS_PER_SECOND + pt;
        let ticks = if ticks.is_finite() { ticks } else { 0.0 };
        ((ticks * self.deg_per_tick).rem_euclid(360.0) + self.phase_deg).rem_euclid(360.0)
    }
}

/// Companion WGSL struct & analytical rotation formula matching [`GpuKineticInstance`].
pub const CREATE_KINETIC_INSTANCE_WGSL: &str = r#"
struct GpuKineticInstance {
    origin_x: f32,
    origin_y: f32,
    origin_z: f32,
    deg_per_tick: f32,
    phase_deg: f32,
    model_handle: u32,
    axis_and_flags: u32,
    light_and_tint: u32,
};

fn kinetic_angle_rad(inst: GpuKineticInstance, ticks: f32) -> f32 {
    let base_deg = ticks * inst.deg_per_tick + inst.phase_deg;
    let wrapped = base_deg - floor(base_deg / 360.0) * 360.0;
    return wrapped * 0.01745329252;
}
"#;

/// Dirty-patchable GPU instance table for rotating Create blocks.
///
/// Only slots modified by [`Self::upsert`] / [`Self::sync_kinetic_diffs`] /
/// [`Self::remove`] enter `dirty_slots`; steady frames drain **0 dirty slots**
/// and perform **0 CPU transform computations**.
#[derive(Default)]
pub struct AnalyticalKineticInstanceArena {
    instances: Vec<GpuKineticInstance>,
    meta: Vec<(DimBlockPos, Axis, KineticBerPart, ModelHandle, u32)>,
    slot_by_pos: HashMap<DimBlockPos, u32>,
    free_slots: Vec<u32>,
    dirty_slots: Vec<u32>,
}

impl AnalyticalKineticInstanceArena {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn live_count(&self) -> usize {
        self.slot_by_pos.len()
    }

    pub fn pending_dirty_count(&self) -> usize {
        self.dirty_slots.len()
    }

    pub fn upsert(
        &mut self,
        pos: DimBlockPos,
        axis: Axis,
        part: KineticBerPart,
        rpm: f32,
        overstressed: bool,
        model_handle: ModelHandle,
        light_and_tint: u32,
    ) -> u32 {
        let inst = GpuKineticInstance::new(
            pos,
            axis,
            part,
            rpm,
            overstressed,
            model_handle,
            light_and_tint,
        );
        if let Some(&slot) = self.slot_by_pos.get(&pos) {
            let idx = slot as usize;
            self.meta[idx] = (pos, axis, part, model_handle, light_and_tint);
            if self.instances[idx] != inst {
                self.instances[idx] = inst;
                self.dirty_slots.push(slot);
            }
            return slot;
        }
        let slot = if let Some(reused) = self.free_slots.pop() {
            let idx = reused as usize;
            self.instances[idx] = inst;
            self.meta[idx] = (pos, axis, part, model_handle, light_and_tint);
            reused
        } else {
            let slot = self.instances.len() as u32;
            self.instances.push(inst);
            self.meta.push((pos, axis, part, model_handle, light_and_tint));
            slot
        };
        self.slot_by_pos.insert(pos, slot);
        self.dirty_slots.push(slot);
        slot
    }

    pub fn remove(&mut self, pos: DimBlockPos) -> bool {
        let Some(slot) = self.slot_by_pos.remove(&pos) else {
            return false;
        };
        self.instances[slot as usize] = GpuKineticInstance::default();
        self.free_slots.push(slot);
        self.dirty_slots.push(slot);
        true
    }

    /// Patch ONLY the GPU instance slots touched by server-side `KineticUpdateTag`s.
    pub fn sync_kinetic_diffs(&mut self, diffs: &[KineticUpdateTag]) -> usize {
        let mut patched = 0usize;
        for tag in diffs {
            let Some(&slot) = self.slot_by_pos.get(&tag.pos) else {
                continue;
            };
            let idx = slot as usize;
            let (pos, axis, part, handle, light) = self.meta[idx];
            let next = GpuKineticInstance::new(
                pos,
                axis,
                part,
                tag.speed_rpm as f32,
                tag.overstressed,
                handle,
                light,
            );
            if self.instances[idx] != next {
                self.instances[idx] = next;
                self.dirty_slots.push(slot);
                patched += 1;
            }
        }
        patched
    }

    /// Drain dirty `(slot_index, 32-byte instance)` patches for GPU DMA upload.
    /// Steady frames return 0 patches in O(1) without iterating `instances`.
    pub fn drain_dirty_patches(&mut self, out: &mut Vec<(u32, GpuKineticInstance)>) -> usize {
        out.clear();
        if self.dirty_slots.is_empty() {
            return 0;
        }
        self.dirty_slots.sort_unstable();
        self.dirty_slots.dedup();
        out.reserve(self.dirty_slots.len());
        for slot in self.dirty_slots.drain(..) {
            out.push((slot, self.instances[slot as usize]));
        }
        out.len()
    }

    pub fn instance(&self, pos: DimBlockPos) -> Option<&GpuKineticInstance> {
        self.slot_by_pos
            .get(&pos)
            .map(|&slot| &self.instances[slot as usize])
    }
}

/// 32-byte GPU-resident rigid pose for an entire assembled Create contraption.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpuContraptionPose {
    pub tx: f32,
    pub ty: f32,
    pub tz: f32,
    pub yaw_rad: f32,
    pub pitch_rad: f32,
    pub roll_rad: f32,
    pub sub_arena_model: u32,
    pub block_count_and_flags: u32,
}

const _: () = assert!(size_of::<GpuContraptionPose>() == 32);

/// Separates static glued contraption geometry (deduplicated via
/// [`LazyModelDeduplicator`]) from per-tick 32-byte rigid poses.
#[derive(Default)]
pub struct ContraptionSubArena {
    poses: BTreeMap<u64, GpuContraptionPose>,
    dirty: Vec<u64>,
}

impl ContraptionSubArena {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(
        &mut self,
        contraption_id: u64,
        dedup: &mut LazyModelDeduplicator,
        canonical_blocks_bytes: &[u8],
        block_count: u32,
        baked_mesh_bytes: usize,
        initial_translation: [f32; 3],
    ) -> ModelHandle {
        let model = dedup.intern_lazy(canonical_blocks_bytes, baked_mesh_bytes);
        dedup.ensure_baked(model);
        let pose = GpuContraptionPose {
            tx: initial_translation[0],
            ty: initial_translation[1],
            tz: initial_translation[2],
            yaw_rad: 0.0,
            pitch_rad: 0.0,
            roll_rad: 0.0,
            sub_arena_model: model.0,
            block_count_and_flags: block_count,
        };
        self.poses.insert(contraption_id, pose);
        self.dirty.push(contraption_id);
        model
    }

    /// O(1) rigid pose update per moving contraption (independent of block count).
    pub fn update_pose(
        &mut self,
        contraption_id: u64,
        translation: [f32; 3],
        yaw_rad: f32,
        pitch_rad: f32,
        roll_rad: f32,
    ) -> bool {
        let Some(pose) = self.poses.get_mut(&contraption_id) else {
            return false;
        };
        let next = GpuContraptionPose {
            tx: translation[0],
            ty: translation[1],
            tz: translation[2],
            yaw_rad,
            pitch_rad,
            roll_rad,
            ..*pose
        };
        if *pose != next {
            *pose = next;
            self.dirty.push(contraption_id);
            true
        } else {
            false
        }
    }

    pub fn drain_dirty_poses(&mut self, out: &mut Vec<(u64, GpuContraptionPose)>) -> usize {
        out.clear();
        if self.dirty.is_empty() {
            return 0;
        }
        self.dirty.sort_unstable();
        self.dirty.dedup();
        out.reserve(self.dirty.len());
        for id in self.dirty.drain(..) {
            if let Some(&pose) = self.poses.get(&id) {
                out.push((id, pose));
            }
        }
        out.len()
    }

    pub fn contraption_count(&self) -> usize {
        self.poses.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::create_compat::evaluate_kinetic_ber_transform;

    #[test]
    fn analytical_gpu_instance_matches_cpu_ber_transform_across_parts_and_rpms() {
        let parts = [
            KineticBerPart::Shaft,
            KineticBerPart::WaterWheel,
            KineticBerPart::Cogwheel { large: false },
            KineticBerPart::Cogwheel { large: true },
        ];
        let rpms = [-256.0f32, -64.0, -16.0, 0.0, 8.0, 32.0, 128.0, 256.0];
        let times = [(0.0f32, 0.0f32), (1.25, 0.5), (17.3, 0.75), (120.0, 0.25)];
        let pos = DimBlockPos::new(0, 10, 64, -20);
        for part in parts {
            for &axis in &[Axis::X, Axis::Y, Axis::Z] {
                for &rpm in &rpms {
                    let inst = GpuKineticInstance::new(
                        pos,
                        axis,
                        part,
                        rpm,
                        false,
                        ModelHandle(1),
                        0x00ff_ffff,
                    );
                    for &(secs, pt) in &times {
                        let ref_xform = evaluate_kinetic_ber_transform(part, axis, rpm, secs, pt);
                        let gpu_deg = inst.eval_angle_deg(secs, pt);
                        let diff = (ref_xform.angle_deg - gpu_deg).abs();
                        let wrapped_diff = diff.min(360.0 - diff);
                        assert!(
                            wrapped_diff < 1e-3,
                            "part={part:?} rpm={rpm} secs={secs} pt={pt}: ref={} gpu={}",
                            ref_xform.angle_deg,
                            gpu_deg
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn steady_frame_has_zero_dirty_patches_and_diff_sync_patches_only_changed_nodes() {
        let mut arena = AnalyticalKineticInstanceArena::new();
        let mut patches = Vec::new();
        for x in 0..1000i32 {
            arena.upsert(
                DimBlockPos::new(0, x, 64, 0),
                Axis::X,
                KineticBerPart::Shaft,
                32.0,
                false,
                ModelHandle(0),
                0,
            );
        }
        assert_eq!(arena.drain_dirty_patches(&mut patches), 1000);
        // Steady frame: 0 CPU work, 0 dirty patches.
        assert_eq!(arena.drain_dirty_patches(&mut patches), 0);

        // Server diff updates only 2 nodes (1 unchanged, 1 speed changed).
        let diffs = [
            KineticUpdateTag {
                pos: DimBlockPos::new(0, 5, 64, 0),
                speed_rpm: 32.0,
                stress_capacity: 512.0,
                stress_load: 64.0,
                overstressed: false,
            },
            KineticUpdateTag {
                pos: DimBlockPos::new(0, 42, 64, 0),
                speed_rpm: 64.0,
                stress_capacity: 512.0,
                stress_load: 64.0,
                overstressed: false,
            },
        ];
        assert_eq!(arena.sync_kinetic_diffs(&diffs), 1);
        assert_eq!(arena.drain_dirty_patches(&mut patches), 1);
        assert!((patches[0].1.deg_per_tick - 64.0 * KINETIC_DEG_PER_RPM_TICK).abs() < 1e-5);
    }

    #[test]
    fn lazy_model_dedup_shares_identical_parts_and_defers_unseen_models() {
        let mut dedup = LazyModelDeduplicator::new();
        let shaft = dedup.intern_lazy(b"create:shaft:axis=x", 4096);
        for _ in 0..999 {
            assert_eq!(dedup.intern_lazy(b"create:shaft:axis=x", 4096), shaft);
        }
        let unseen_cog = dedup.intern_lazy(b"create:large_cogwheel:axis=y", 16384);
        assert!(!dedup.is_baked(shaft));
        assert!(!dedup.is_baked(unseen_cog));
        assert!(dedup.ensure_baked(shaft));
        assert!(!dedup.ensure_baked(shaft));
        let st = dedup.stats();
        assert_eq!(st.logical_instances, 1001);
        assert_eq!(st.unique_models, 2);
        assert_eq!(st.baked_models, 1);
        assert_eq!(st.unbaked_lazy_models, 1);
        assert!(st.ram_saved_pct > 99.5, "saved={}", st.ram_saved_pct);
    }
}
