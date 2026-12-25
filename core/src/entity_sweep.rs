// SPDX-License-Identifier: LGPL-3.0-or-later
#![forbid(unsafe_code)]
//! The single source of truth for the 1.21.1 swept-`AABB` entity collision
//! (`Entity.collide` / `collideBoundingBox` / `collideWithShapes` /
//! `collectCandidateStepUpHeights`), so the server tick (`src/entity_collision.rs`)
//! and the client prediction (`client-kernel/src/physics.rs`) cannot drift.
//!
//! This module is the former `client-kernel/build.rs` splice of
//! `src/entity_collision.rs` plus the `EntityAabb` pieces of `src/main.rs`. The
//! kernel used to synthesize a `physics.rs` projection at build time, so the
//! same sweep compiled twice under two visibility regimes and could silently
//! drift. There is one definition now, here, and the kernel consumes it as an
//! ordinary typed dependency.
//!
//! Pinned jar SHA-1: `59353fb40c36d304f2035d51e7d6e6baa98dc05c`
//! Official mappings: `03f8985492bda0afc0898465341eb0acef35f570`
//!
//! ```text
//! net.minecraft.world.entity.Entity              -> bsr
//! net.minecraft.world.level.BlockCollisions      -> dca
//! net.minecraft.world.phys.shapes.Shapes         -> exs
//! net.minecraft.world.phys.shapes.VoxelShape     -> exv
//! net.minecraft.world.phys.AABB                  -> ewx
//! net.minecraft.util.Mth                         -> ayo
//! ```
//!
//! The registry never enters this crate. The caller resolves world geometry
//! itself and hands the sweep a shape source (`collect_world_boxes`) plus its
//! own extra boxes; the math below is the only place the axis order, the
//! `1.0E-7` shape epsilon, the step-up candidate ordering and the `1.0E-5`
//! movement epsilon live.
//!
//! Distances stay `f64` because vanilla resolves the sweep in `double`, while
//! the step height and the candidate compare stay `f32` because
//! `collectCandidateStepUpHeights` and the `Mth.equal` epsilon are `Java float`.
//! Mixing the two precisions is explicit at every call site instead of being an
//! accident.

use crate::crowd_physics::Aabb;

/// Result of a resolved movement sweep, mirroring the flags `Entity.move`
/// derives from the requested and the achieved `Vec3`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CollideResult {
    pub delta: [f64; 3],
    pub horizontal_collision: bool,
    pub vertical_collision: bool,
    pub vertical_collision_below: bool,
    pub stepped_up: bool,
}

/// `LocalPlayer.MINOR_COLLISION_ANGLE_THRESHOLD_RADIAN` (`geb.cO`, the `#72`
/// double constant `0.13962633907794952`): the angle between the tick's input
/// heading and the movement the sweep actually achieved below which
/// `Entity.move` calls the horizontal collision *minor*.
pub const MINOR_COLLISION_ANGLE_THRESHOLD_RADIAN: f64 = 0.139_626_339_077_949_52;

/// `9.999999747378752E-6` — the double value of `1.0E-5f`, the squared-length
/// floor both `isHorizontalCollisionMinor` vectors are tested against.
const MINOR_COLLISION_LENGTH_SQUARED_EPSILON: f64 = 1.0e-5f32 as f64;

/// 1.21.1 `LocalPlayer.isHorizontalCollisionMinor(Vec3)` (`geb.d`), with the
/// already world-space-rotated input heading standing in for `this.xxa` /
/// `this.zza` (the rotation is the caller's, since the kernel knows the yaw).
///
/// `Entity.move` (`bsr.a` bytecodes 382-406) sets
/// `minorHorizontalCollision = horizontalCollision && isHorizontalCollisionMinor(vec3)`
/// where `vec3` is the *achieved* movement, so a sweep that only brushed a wall
/// — deflected by less than the threshold — must not read as a blocked move.
/// That distinction is what keeps `LocalPlayer.aiStep`'s sprint-stop gate from
/// cancelling a sprint ten times a second against grass and leaves.
pub fn is_horizontal_collision_minor(
    input_horizontal: [f64; 2],
    actual_horizontal: [f64; 2],
) -> bool {
    let desired =
        input_horizontal[0] * input_horizontal[0] + input_horizontal[1] * input_horizontal[1];
    let actual =
        actual_horizontal[0] * actual_horizontal[0] + actual_horizontal[1] * actual_horizontal[1];
    if desired < MINOR_COLLISION_LENGTH_SQUARED_EPSILON
        || actual < MINOR_COLLISION_LENGTH_SQUARED_EPSILON
    {
        return false;
    }
    let dot =
        input_horizontal[0] * actual_horizontal[0] + input_horizontal[1] * actual_horizontal[1];
    // `Math.acos` of a ratio that rounds past ±1 is `NaN`, and vanilla's
    // `NaN < threshold` comparison is `false` — keep that shape rather than
    // clamping the ratio into a false "minor" verdict.
    (dot / (desired * actual).sqrt()).acos() < MINOR_COLLISION_ANGLE_THRESHOLD_RADIAN
}

/// Minimum corner of a box in XYZ order.
#[inline]
pub fn min_corner(aabb: Aabb) -> [f64; 3] {
    [aabb.min_x, aabb.min_y, aabb.min_z]
}

/// Maximum corner of a box in XYZ order.
#[inline]
pub fn max_corner(aabb: Aabb) -> [f64; 3] {
    [aabb.max_x, aabb.max_y, aabb.max_z]
}

/// 1.21.1 `AABB.move(double, double, double)` (`ewx.d(DDD)`).
#[inline]
pub fn offset(aabb: Aabb, dx: f64, dy: f64, dz: f64) -> Aabb {
    Aabb {
        min_x: aabb.min_x + dx,
        min_y: aabb.min_y + dy,
        min_z: aabb.min_z + dz,
        max_x: aabb.max_x + dx,
        max_y: aabb.max_y + dy,
        max_z: aabb.max_z + dz,
    }
}

/// 1.21.1 `AABB.expandTowards(double, double, double)` (`ewx.b(DDD)`).
#[inline]
pub fn expand_towards(aabb: Aabb, dx: f64, dy: f64, dz: f64) -> Aabb {
    Aabb {
        min_x: if dx < 0.0 { aabb.min_x + dx } else { aabb.min_x },
        min_y: if dy < 0.0 { aabb.min_y + dy } else { aabb.min_y },
        min_z: if dz < 0.0 { aabb.min_z + dz } else { aabb.min_z },
        max_x: if dx > 0.0 { aabb.max_x + dx } else { aabb.max_x },
        max_y: if dy > 0.0 { aabb.max_y + dy } else { aabb.max_y },
        max_z: if dz > 0.0 { aabb.max_z + dz } else { aabb.max_z },
    }
}

/// 1.21.1 `AABB.inflate(x, y, z)` (`ewx.c(DDD)`).
#[inline]
pub fn inflate(aabb: Aabb, dx: f64, dy: f64, dz: f64) -> Aabb {
    Aabb {
        min_x: aabb.min_x - dx,
        min_y: aabb.min_y - dy,
        min_z: aabb.min_z - dz,
        max_x: aabb.max_x + dx,
        max_y: aabb.max_y + dy,
        max_z: aabb.max_z + dz,
    }
}

/// 1.21.1 `Shapes.collide` (`exs.a(ji$a, ewx, Iterable, D)`) + `VoxelShape.collideX` (`exv.a(ja, ewx, D)`).
fn collide_axis(a_min: [f64; 3], a_max: [f64; 3], axis: usize, mut dist: f64, boxes: &[Aabb]) -> f64 {
    if dist.abs() < 1e-7 {
        return 0.0;
    }
    let (ax1, ax2) = match axis {
        0 => (1, 2),
        1 => (0, 2),
        _ => (0, 1),
    };
    for box_ in boxes {
        if dist.abs() < 1e-7 {
            return 0.0;
        }
        let (b_min, b_max) = (min_corner(*box_), max_corner(*box_));
        // VoxelShape.collideX perpendicular overlap bounds (`exv.a` bytecodes 104-208):
        // findIndex(ax, a_min + 1e-7) <= 0  <=>  a_min + 1e-7 < b_max
        // findIndex(ax, a_max - 1e-7) >= 0  <=>  a_max - 1e-7 >= b_min
        if !(a_min[ax1] + 1e-7 < b_max[ax1]
            && a_max[ax1] - 1e-7 >= b_min[ax1]
            && a_min[ax2] + 1e-7 < b_max[ax2]
            && a_max[ax2] - 1e-7 >= b_min[ax2])
        {
            continue;
        }
        if dist > 0.0 && a_max[axis] - 1e-7 < b_min[axis] {
            let e = b_min[axis] - a_max[axis];
            if e >= -1e-7 {
                dist = dist.min(e);
            }
        } else if dist < 0.0 && a_min[axis] + 1e-7 >= b_max[axis] {
            let e = b_max[axis] - a_min[axis];
            if e <= 1e-7 {
                dist = dist.max(e);
            }
        }
    }
    dist
}

/// 1.21.1 `Entity.collideWithShapes(Vec3, AABB, List<VoxelShape>)` (`bsr.a(exc, ewx, List)`).
/// Resolves Y first, then Z before X iff `|x| < |z|` (on tie `|x| == |z|`, X resolves first).
fn collide_with_shapes(delta: [f64; 3], mut aabb: Aabb, boxes: &[Aabb]) -> [f64; 3] {
    if boxes.is_empty() {
        return delta;
    }
    let mut x = delta[0];
    let mut y = delta[1];
    let mut z = delta[2];
    if y != 0.0 {
        y = collide_axis(min_corner(aabb), max_corner(aabb), 1, y, boxes);
        if y != 0.0 {
            aabb = offset(aabb, 0.0, y, 0.0);
        }
    }
    let z_first = x.abs() < z.abs();
    if z_first && z != 0.0 {
        z = collide_axis(min_corner(aabb), max_corner(aabb), 2, z, boxes);
        if z != 0.0 {
            aabb = offset(aabb, 0.0, 0.0, z);
        }
    }
    if x != 0.0 {
        x = collide_axis(min_corner(aabb), max_corner(aabb), 0, x, boxes);
        if !z_first && x != 0.0 {
            aabb = offset(aabb, x, 0.0, 0.0);
        }
    }
    if !z_first && z != 0.0 {
        z = collide_axis(min_corner(aabb), max_corner(aabb), 2, z, boxes);
    }
    [x, y, z]
}

/// 1.21.1 `Player` edge probe (`cmx.b(DDF)Z`): the box is offset horizontally
/// and extended downward by the step height plus the widened `1.0E-5f` epsilon.
fn player_edge_probe_no_collision(
    aabb: Aabb,
    dx: f64,
    dz: f64,
    step_down: f32,
    no_collision: &mut dyn FnMut(Aabb) -> bool,
) -> bool {
    no_collision(Aabb {
        min_x: aabb.min_x + dx,
        min_y: aabb.min_y - f64::from(step_down) - f64::from(1.0e-5f32),
        min_z: aabb.min_z + dz,
        max_x: aabb.max_x + dx,
        max_y: aabb.min_y,
        max_z: aabb.max_z + dz,
    })
}

/// 1.21.1 `Player.maybeBackOffFromEdge` (`cmx.a(Lexc;Lbts;)Lexc`). The caller
/// supplies the mover/flying/sneaking/support facts because this physics module
/// does not own the player object.
#[allow(clippy::too_many_arguments)]
pub fn player_maybe_back_off_from_edge(
    aabb: Aabb,
    delta: [f64; 3],
    mover_self_or_player: bool,
    flying: bool,
    sneaking: bool,
    on_ground: bool,
    fall_distance: f32,
    max_up_step: f32,
    mut no_collision: impl FnMut(Aabb) -> bool,
) -> [f64; 3] {
    if flying
        || delta[1] > 0.0
        || !mover_self_or_player
        || !sneaking
        || !delta[0].is_finite()
        || !delta[2].is_finite()
    {
        return delta;
    }
    let supported = on_ground
        || (fall_distance < max_up_step
            && !player_edge_probe_no_collision(
                aabb,
                0.0,
                0.0,
                max_up_step - fall_distance,
                &mut no_collision,
            ));
    if !supported {
        return delta;
    }

    let mut x = delta[0];
    let mut z = delta[2];
    let x_step = x.signum() * 0.05;
    let z_step = z.signum() * 0.05;
    while x != 0.0 && player_edge_probe_no_collision(aabb, x, 0.0, max_up_step, &mut no_collision) {
        if x.abs() <= 0.05 {
            x = 0.0;
        } else {
            x -= x_step;
        }
    }
    while z != 0.0 && player_edge_probe_no_collision(aabb, 0.0, z, max_up_step, &mut no_collision) {
        if z.abs() <= 0.05 {
            z = 0.0;
        } else {
            z -= z_step;
        }
    }
    while x != 0.0
        && z != 0.0
        && player_edge_probe_no_collision(aabb, x, z, max_up_step, &mut no_collision)
    {
        if x.abs() <= 0.05 {
            x = 0.0;
        } else {
            x -= x_step;
        }
        if z.abs() <= 0.05 {
            z = 0.0;
        } else {
            z -= z_step;
        }
    }
    [x, delta[1], z]
}

/// 1.21.1 `Entity.collectCandidateStepUpHeights(AABB, List<VoxelShape>, float, float)`
/// (`bsr.a(ewx, List, F, F)`). Writes the sorted, deduplicated heights into
/// `out` (cleared first) so the caller can reuse one buffer per collide.
fn collect_candidate_step_up_heights(
    aabb: Aabb,
    boxes: &[Aabb],
    max_up_step: f32,
    y_clipped: f32,
    out: &mut Vec<f32>,
) {
    out.clear();
    for box_ in boxes {
        for d in [box_.min_y, box_.max_y] {
            let f = (d - aabb.min_y) as f32;
            if f < 0.0 || f == y_clipped {
                continue;
            }
            if f > max_up_step {
                break;
            }
            let f_norm = if f == 0.0 { 0.0 } else { f };
            if !out.contains(&f_norm) {
                out.push(f_norm);
            }
        }
    }
    out.sort_by(f32::total_cmp);
}

/// Reusable buffers for one [`collide`]: the world-box list of the movement
/// sweep, the step-up sweep's list, and the candidate step heights. Kept
/// per-thread because a caller's collide calls are strictly sequential.
#[derive(Default)]
struct CollideScratch {
    shapes: Vec<Aabb>,
    step_shapes: Vec<Aabb>,
    step_heights: Vec<f32>,
}

/// Retained-capacity bound for each reused collision buffer. A rare oversized
/// sweep (giant AABB or dense geometry) must not pin its peak capacity in the
/// thread-local scratch forever; past this bound the buffer is shrunk before
/// it is stashed back.
const COLLIDE_SCRATCH_KEEP_BYTES: usize = 256 * 1024;

fn bound_collide_vec<T>(v: &mut Vec<T>) {
    let keep = COLLIDE_SCRATCH_KEEP_BYTES / std::mem::size_of::<T>().max(1);
    if v.capacity() > keep {
        v.shrink_to(keep);
    }
}

fn bound_collide_scratch(scratch: &mut CollideScratch) {
    bound_collide_vec(&mut scratch.shapes);
    bound_collide_vec(&mut scratch.step_shapes);
    bound_collide_vec(&mut scratch.step_heights);
}

thread_local! {
    static COLLIDE_SCRATCH: std::cell::RefCell<CollideScratch> = const {
        std::cell::RefCell::new(CollideScratch {
            shapes: Vec::new(),
            step_shapes: Vec::new(),
            step_heights: Vec::new(),
        })
    };
}

/// Borrow the per-thread collide scratch for `f`. The collector only reads
/// world geometry and never reaches back into this scratch, but a reentrant
/// caller still falls back to fresh buffers with identical math.
fn with_collide_scratch<R>(f: impl FnOnce(&mut CollideScratch) -> R) -> R {
    COLLIDE_SCRATCH.with(|cell| match cell.try_borrow_mut() {
        Ok(mut scratch) => {
            let result = f(&mut scratch);
            bound_collide_scratch(&mut scratch);
            result
        }
        Err(_) => f(&mut CollideScratch::default()),
    })
}

/// 1.21.1 `Entity.collide(Vec3)` (`bsr.a(exc)`) + `Entity.move` collision flags
/// (`bsr.a(bts, exc)`), with a caller-owned shape source.
///
/// `collect_world_boxes` fills the sweep's shape buffer: it is called once with
/// the movement sweep and, when a step-up is attempted, once with the raised
/// sweep. `extra_boxes` are the caller's own shapes (entity hitboxes, held
/// geometry) and are filtered against the active sweep before being appended.
pub fn collide(
    aabb: Aabb,
    delta: [f64; 3],
    on_ground: bool,
    max_up_step: f32,
    extra_boxes: &[Aabb],
    mut collect_world_boxes: impl FnMut(Aabb, &mut Vec<Aabb>),
) -> CollideResult {
    with_collide_scratch(|scratch| {
        collide_scratch(
            aabb,
            delta,
            on_ground,
            max_up_step,
            extra_boxes,
            &mut collect_world_boxes,
            scratch,
        )
    })
}

fn collide_scratch(
    aabb: Aabb,
    delta: [f64; 3],
    on_ground: bool,
    max_up_step: f32,
    extra_boxes: &[Aabb],
    collect_world_boxes: &mut impl FnMut(Aabb, &mut Vec<Aabb>),
    scratch: &mut CollideScratch,
) -> CollideResult {
    // Vanilla rejects non-finite positions when an entity is loaded; at this
    // physics boundary a malformed mover must not turn one bad component into
    // a NaN/Inf sweep or position escape. Clamp only the malformed component.
    let delta = delta.map(|v| if v.is_finite() { v } else { 0.0 });
    let len_sq = delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2];
    // A stationary entity resolves to its requested delta untouched: no sweep,
    // no world-box read, no step-up — the flags all compute to false below.
    if len_sq == 0.0 {
        return CollideResult {
            delta,
            horizontal_collision: false,
            vertical_collision: false,
            vertical_collision_below: false,
            stepped_up: false,
        };
    }
    let sweep = expand_towards(aabb, delta[0], delta[1], delta[2]);
    scratch.shapes.clear();
    collect_world_boxes(sweep, &mut scratch.shapes);
    for box_ in extra_boxes {
        if sweep.intersects(*box_) {
            scratch.shapes.push(*box_);
        }
    }
    let vec3 = collide_with_shapes(delta, aabb, &scratch.shapes);

    let x_changed = delta[0] != vec3[0];
    let y_changed = delta[1] != vec3[1];
    let z_changed = delta[2] != vec3[2];
    let initial_vertical_below = y_changed && delta[1] < 0.0;

    let mut final_delta = vec3;
    let mut stepped_up = false;

    if max_up_step > 0.0 && (initial_vertical_below || on_ground) && (x_changed || z_changed) {
        let aabb2 = if initial_vertical_below {
            offset(aabb, 0.0, vec3[1], 0.0)
        } else {
            aabb
        };
        let mut aabb3 = expand_towards(aabb2, delta[0], f64::from(max_up_step), delta[2]);
        if !initial_vertical_below {
            aabb3 = expand_towards(aabb3, 0.0, f64::from(-1.0e-5f32), 0.0);
        }
        scratch.step_shapes.clear();
        collect_world_boxes(aabb3, &mut scratch.step_shapes);
        for box_ in extra_boxes {
            if aabb3.intersects(*box_) {
                scratch.step_shapes.push(*box_);
            }
        }
        let base_h_dist_sq = vec3[0] * vec3[0] + vec3[2] * vec3[2];
        collect_candidate_step_up_heights(
            aabb2,
            &scratch.step_shapes,
            max_up_step,
            vec3[1] as f32,
            &mut scratch.step_heights,
        );
        for &h in &scratch.step_heights {
            let cand =
                collide_with_shapes([delta[0], f64::from(h), delta[2]], aabb2, &scratch.step_shapes);
            let cand_h_dist_sq = cand[0] * cand[0] + cand[2] * cand[2];
            if cand_h_dist_sq > base_h_dist_sq {
                let d = aabb.min_y - aabb2.min_y;
                final_delta = [cand[0], cand[1] - d, cand[2]];
                stepped_up = true;
                break;
            }
        }
    }

    // 1.21.1 Entity.move (`bsr.a` bytecodes 275-380):
    // horizontalCollision uses `!Mth.equal(delta, actual)` (`ayo.b(DD)Z`, eps = 1.0E-5F);
    // verticalCollision uses `delta.y != actual.y`.
    let eps = f64::from(1.0e-5f32);
    let h_x = (delta[0] - final_delta[0]).abs() >= eps;
    let h_z = (delta[2] - final_delta[2]).abs() >= eps;
    let vertical_collision = delta[1] != final_delta[1];
    let vertical_collision_below = vertical_collision && delta[1] < 0.0;

    CollideResult {
        delta: final_delta,
        horizontal_collision: h_x || h_z,
        vertical_collision,
        vertical_collision_below,
        stepped_up,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(min: [f64; 3], max: [f64; 3]) -> Aabb {
        Aabb {
            min_x: min[0],
            min_y: min[1],
            min_z: min[2],
            max_x: max[0],
            max_y: max[1],
            max_z: max[2],
        }
    }

    fn slice(all: &[Aabb], sweep: Aabb) -> Vec<Aabb> {
        all.iter()
            .copied()
            .filter(|b| sweep.intersects(*b))
            .collect()
    }

    fn overlapping(probe: Aabb, boxes: &[Aabb]) -> bool {
        boxes.iter().any(|b| probe.intersects(*b))
    }

    #[test]
    fn horizontal_collision_minor_is_the_input_to_actual_angle() {
        // No brush at all: the achieved heading equals the input heading.
        assert!(is_horizontal_collision_minor([0.0, 1.0], [0.0, 0.05]));
        // A deflection just inside the `0.13962634` rad (~8 deg) threshold.
        let inside = (0.13f64).sin();
        let inside_along = (0.13f64).cos();
        assert!(is_horizontal_collision_minor(
            [0.0, 1.0],
            [inside, inside_along]
        ));
        // Sliding along a wall: a full 90 deg deflection is a real block.
        assert!(!is_horizontal_collision_minor([0.0, 1.0], [1.0, 0.0]));
        // Deflection past the threshold but short of a slide.
        let outside = (0.15f64).sin();
        let outside_along = (0.15f64).cos();
        assert!(!is_horizontal_collision_minor(
            [0.0, 1.0],
            [outside, outside_along]
        ));
        // The `1.0E-5f` squared floor: no input or no movement is never minor.
        assert!(!is_horizontal_collision_minor([0.0, 0.0], [0.0, 1.0]));
        assert!(!is_horizontal_collision_minor([0.0, 1.0], [0.0, 0.0001]));
        // The threshold only weights the *angle*, never the magnitudes: a slow
        // tick and a fast tick deflect equally at the same heading.
        assert!(is_horizontal_collision_minor([0.0, 0.5], [0.0, 0.02]));
        assert!(!is_horizontal_collision_minor([0.0, 0.5], [0.5, 0.0]));
    }

    #[test]
    fn inflate_and_expand_towards_match_vanilla() {
        let unit = boxed([0.0; 3], [1.0; 3]);
        assert_eq!(inflate(unit, 0.5, 1.0, 0.5), boxed([-0.5, -1.0, -0.5], [1.5, 2.0, 1.5]));
        assert_eq!(
            expand_towards(unit, -0.5, 0.5, 0.0),
            boxed([-0.5, 0.0, 0.0], [1.0, 1.5, 1.0])
        );
    }

    #[test]
    fn collision_zero_delta_does_not_scan_or_step() {
        let aabb = boxed([0.0; 3], [0.6, 1.8, 0.6]);
        let res = collide(aabb, [0.0, 0.0, -0.0], true, 0.6, &[], |_, _| {
            panic!("zero-length movement must not scan collision shapes")
        });
        assert_eq!(res.delta, [0.0, 0.0, -0.0]);
        assert!(!res.horizontal_collision);
        assert!(!res.vertical_collision);
        assert!(!res.stepped_up);
    }

    #[test]
    fn collision_non_finite_delta_components_are_zeroed_before_the_sweep() {
        let aabb = boxed([0.0; 3], [0.6, 1.8, 0.6]);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let res = collide(aabb, [bad, 0.0, 0.0], true, 0.6, &[], |_, _| {
                panic!("a fully non-finite horizontal move reduces to zero before scanning")
            });
            assert_eq!(res.delta, [0.0, 0.0, 0.0]);
            assert!(!res.horizontal_collision);
        }
        let res = collide(aabb, [f64::NAN, 0.1, f64::INFINITY], false, 0.0, &[], |sweep, _| {
            assert!(min_corner(sweep).into_iter().chain(max_corner(sweep)).all(f64::is_finite));
        });
        assert_eq!(res.delta, [0.0, 0.1, 0.0]);
    }

    #[test]
    fn collision_axis_order_and_step_up_half_block_are_vanilla() {
        let pillar = [boxed([1.0, 0.0, 1.0], [2.0, 2.0, 2.0])];
        let unit = boxed([0.0; 3], [1.0; 3]);
        let z_first = collide(unit, [0.2, 0.0, 0.5], true, 0.0, &[], |sweep, out| {
            *out = slice(&pillar, sweep)
        });
        assert_eq!(z_first.delta, [0.0, 0.0, 0.5]);
        let tie_x_first = collide(unit, [0.5, 0.0, 0.5], true, 0.0, &[], |sweep, out| {
            *out = slice(&pillar, sweep)
        });
        assert_eq!(tie_x_first.delta, [0.5, 0.0, 0.0]);

        let floor_and_step = [
            boxed([-2.0, 0.0, -2.0], [4.0, 1.0, 2.0]),
            boxed([1.0, 1.0, 0.0], [2.0, 1.5, 1.0]),
        ];
        let body = boxed([0.2, 1.0, 0.2], [0.8, 2.8, 0.8]);
        let stepped = collide(body, [0.5, 0.0, 0.0], true, 0.6, &[], |sweep, out| {
            *out = slice(&floor_and_step, sweep)
        });
        assert!(stepped.stepped_up);
        assert_eq!(stepped.delta, [0.5, 0.5, 0.0]);
        let too_tall = collide(body, [0.5, 0.0, 0.0], true, 0.49, &[], |sweep, out| {
            *out = slice(&floor_and_step, sweep)
        });
        assert!(!too_tall.stepped_up);
        assert!(too_tall.horizontal_collision);
        assert!((too_tall.delta[0] - 0.2).abs() < 1e-12);
    }

    #[test]
    fn collision_crouch_edge_clamp_uses_005_steps_and_joint_diagonal_probe() {
        let straight_floor = [boxed([-8.0, 0.0, -8.0], [1.0, 1.0, 8.0])];
        let aabb = boxed([0.94, 1.0, 0.2], [1.54, 2.8, 0.8]);
        let clamped = player_maybe_back_off_from_edge(
            aabb,
            [0.1, -0.08, 0.0],
            true,
            false,
            true,
            true,
            0.0,
            0.6,
            |probe| !overlapping(probe, &straight_floor),
        );
        assert_eq!(clamped, [0.05, -0.08, 0.0]);

        // Around a convex corner the one-axis probes can still find the two
        // legs of the floor; the final joint probe is what arrests diagonal escape.
        let corner_floor = [
            boxed([-8.0, 0.0, -8.0], [1.0, 1.0, 8.0]),
            boxed([-8.0, 0.0, -8.0], [8.0, 1.0, 1.0]),
        ];
        let corner_aabb = boxed([0.94, 1.0, 0.94], [1.54, 2.8, 1.54]);
        let diagonal = player_maybe_back_off_from_edge(
            corner_aabb,
            [0.1, -0.08, 0.1],
            true,
            false,
            true,
            true,
            0.0,
            0.6,
            |probe| !overlapping(probe, &corner_floor),
        );
        assert_eq!(diagonal, [0.05, -0.08, 0.05]);

        let unchanged = player_maybe_back_off_from_edge(
            corner_aabb,
            [0.1, -0.08, 0.1],
            true,
            true,
            true,
            true,
            0.0,
            0.6,
            |probe| !overlapping(probe, &corner_floor),
        );
        assert_eq!(unchanged, [0.1, -0.08, 0.1]);
    }
}
