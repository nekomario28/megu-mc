// SPDX-License-Identifier: LGPL-3.0-or-later
//! Minecraft 1.21.1 projectile motion and first contact along a tick segment.
use std::array::from_fn;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectileKind {
    Arrow,
    SpectralArrow,
    Trident,
    Snowball,
    Egg,
    EnderPearl,
    SplashPotion,
    LingeringPotion,
    ExperienceBottle,
    Fireball,
    SmallFireball,
    WitherSkull,
    DangerousWitherSkull,
    WindCharge,
    FishingBobber,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectileSpec {
    pub gravity: f64,
    pub air_drag: f64,
    pub water_drag: f64,
    pub hit_margin: f64,
}

impl ProjectileKind {
    pub const fn spec(self) -> ProjectileSpec {
        use ProjectileKind::*;
        let (gravity, air_drag, water_drag) = match self {
            Arrow | SpectralArrow => (0.05, 0.99, 0.60),
            Trident => (0.05, 0.99, 0.99),
            Snowball | Egg | EnderPearl => (0.03, 0.99, 0.80),
            SplashPotion | LingeringPotion => (0.05, 0.99, 0.80),
            ExperienceBottle => (0.07, 0.99, 0.80),
            Fireball | SmallFireball | WitherSkull => (0.0, 0.95, 0.80),
            DangerousWitherSkull => (0.0, 0.73, 0.80),
            WindCharge => (0.0, 1.0, 1.0),
            FishingBobber => (0.03, 0.92, 0.92),
        };
        ProjectileSpec {
            gravity,
            air_drag,
            water_drag,
            hit_margin: 0.30,
        }
    }
}

/// Protocol 767 entity type in the Minecraft 1.21.1 registry.
pub const fn projectile_wire_entity_type(kind: ProjectileKind) -> i64 {
    use ProjectileKind::*;
    match kind {
        Arrow => 4,
        Egg => 28,
        EnderPearl => 32,
        ExperienceBottle => 37,
        Fireball => 62,
        SplashPotion | LingeringPotion => 82,
        SmallFireball => 94,
        Snowball => 97,
        SpectralArrow => 99,
        Trident => 109,
        WindCharge => 117,
        WitherSkull | DangerousWitherSkull => 121,
        FishingBobber => 129,
    }
}

pub type Point = [f64; 3];
pub type Bounds = (Point, Point);

pub fn step_projectile_kinematics(
    pos: Point,
    vel: Point,
    in_water: bool,
    spec: ProjectileSpec,
) -> (Point, Point) {
    let drag = if in_water {
        spec.water_drag
    } else {
        spec.air_drag
    };
    let mut next = vel.map(|v| v * drag);
    next[1] -= spec.gravity;
    (from_fn(|i| pos[i] + vel[i]), next)
}

/// `Projectile.shoot(Vec3 direction, velocity, inaccuracy)` (1.21.1
/// `cnp.d(DDDFF)`): the direction is normalized, each axis receives an
/// independent `RandomSource.triangle(0, 0.0172275 * inaccuracy)` draw —
/// `center + (nextDouble - nextDouble) * extent`, two uniforms per axis in
/// x,y,z order — and the result is scaled by `velocity`. `rand` must yield
/// uniforms in `[0, 1)`.
pub fn projectile_launch_velocity(
    dir: Point,
    velocity: f64,
    inaccuracy: f64,
    rand: &mut dyn FnMut() -> f64,
) -> Point {
    let length = dir.iter().map(|v| v * v).sum::<f64>().sqrt();
    let dir = if length > 0.0 {
        dir.map(|v| v / length)
    } else {
        dir
    };
    let spread = 0.0172275 * inaccuracy;
    let mut out = [0.0; 3];
    for (i, v) in out.iter_mut().enumerate() {
        *v = (dir[i] + spread * (rand() - rand())) * velocity;
    }
    out
}

/// Rodrigues rotation of `v` by `angle` radians about `axis` (the axis is
/// normalized here, matching `org.joml.Vector3f.rotateAxis`).
fn rotate_about_axis(v: Point, angle: f64, axis: Point) -> Point {
    let len = axis.iter().map(|c| c * c).sum::<f64>().sqrt();
    if len < 1e-12 || !len.is_finite() {
        return v;
    }
    let (x, y, z) = (axis[0] / len, axis[1] / len, axis[2] / len);
    let (s, c) = angle.sin_cos();
    let dot = v[0] * x + v[1] * y + v[2] * z;
    let cx = y * v[2] - z * v[1];
    let cy = z * v[0] - x * v[2];
    let cz = x * v[1] - y * v[0];
    from_fn(|i| {
        v[i] * c
            + [cx, cy, cz][i] * s
            + [x, y, z][i] * dot * (1.0 - c)
    })
}

/// `Entity.calculateViewVector` (`bsr.c(FF)`): the look direction for a
/// degrees yaw/pitch pair, `(−sin yaw·cos pitch, −sin pitch, cos yaw·cos pitch)`.
pub fn view_vector(pitch_deg: f64, yaw_deg: f64) -> Point {
    let pr = pitch_deg.to_radians();
    let yr = (-yaw_deg).to_radians();
    let (sy, cy) = yr.sin_cos();
    let (sp, cp) = pr.sin_cos();
    [sy * cp, -sp, cy * cp]
}

/// `Entity.getUpVector` (`bsr.j(F)`): `calculateViewVector` at `pitch - 90`.
pub fn up_vector(pitch_deg: f64, yaw_deg: f64) -> Point {
    view_vector(pitch_deg - 90.0, yaw_deg)
}

/// `CrossbowItem`'s crosshair fan (`ctc.a(btn, cnp, int, FFF, btn)` with a
/// null aim entity): the view vector is rotated by `spread_degrees` about the
/// `getUpVector` axis via a JOML quaternion.
pub fn spread_projectile_direction(view: Point, up: Point, spread_degrees: f64) -> Point {
    rotate_about_axis(view, spread_degrees.to_radians(), up)
}

/// `ProjectileWeaponItem.fireProjectiles`' per-index yaw spread in degrees
/// (`cvn.a(Laqu;...)`): `0` for a single projectile, otherwise
/// `2 * projectile_spread / (count - 1)` per step centred by
/// `((count - 1) % 2) * step / 2` with alternating signs starting positive.
/// `spread` is the `minecraft:projectile_spread` enchantment value (degrees).
pub fn projectile_spread_degrees(index: usize, count: usize, spread: f64) -> f64 {
    if count <= 1 {
        return 0.0;
    }
    let step = 2.0 * spread / (count - 1) as f64;
    let initial = ((count - 1) % 2) as f64 * step / 2.0;
    let magnitude = ((index + 1) / 2) as f64;
    let sign = if index % 2 == 0 { 1.0 } else { -1.0 };
    initial + sign * magnitude * step
}

/// `AbstractArrow.onHitEntity` (`cnd.a(ewz)`): the struck damage is
/// `ceil(clamp(speed * baseDamage, 0, i32::MAX))` where `speed` is the
/// delta-movement length at impact and `baseDamage` already carries the
/// weapon's `minecraft:damage` enchantment value.
pub fn arrow_impact_damage(speed: f64, base_damage: f64) -> i32 {
    (speed * base_damage).clamp(0.0, f64::from(i32::MAX)).ceil() as i32
}

/// Crit-arrow bonus bound (`ayw.a(damage / 2 + 2)`): the roll is uniform in
/// `[0, bound)` and the result is `min(damage + roll, i32::MAX)`.
pub fn arrow_crit_roll_bound(damage: i32) -> u32 {
    (damage / 2 + 2).max(0) as u32
}

pub fn arrow_crit_damage(damage: i32, roll: u32) -> i32 {
    damage.saturating_add(roll.min(i32::MAX as u32) as i32).min(i32::MAX)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Contact {
    Block { cell: [i32; 3], normal: [i8; 3] },
    Entity(i32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Impact {
    pub t: f64,
    pub point: Point,
    pub contact: Contact,
}

#[derive(Default, Debug)]
pub struct FlightContacts {
    pub age_ticks: u32,
    pub left_owner: bool,
    pub pierced: Vec<i32>,
}

// Slab entry in units of the original segment. A start inside is an
// immediate hit; a segment starting on a face and travelling away is free.
fn clip(pos: Point, vel: Point, (min, max): Bounds, limit: f64) -> Option<(f64, [i8; 3])> {
    let mut entry = f64::NEG_INFINITY;
    let mut exit = f64::INFINITY;
    let mut normal = [0; 3];
    for i in 0..3 {
        if vel[i] == 0.0 {
            if pos[i] < min[i] || pos[i] > max[i] {
                return None;
            }
            continue;
        }
        let a = (min[i] - pos[i]) / vel[i];
        let b = (max[i] - pos[i]) / vel[i];
        if a.min(b) > entry {
            entry = a.min(b);
            normal = [0; 3];
            normal[i] = if vel[i] > 0.0 { -1 } else { 1 };
        }
        exit = exit.min(a.max(b));
    }
    (exit > 0.0 && entry <= exit && entry <= limit).then_some((entry.max(0.0), normal))
}

/// Traverse voxel boundaries in increasing segment time. The world adapter
/// supplies local collision boxes for each visited cell and same-world targets
/// with their uninflated world-space bounds. A block wins exact-distance ties.
pub fn sweep_projectile_segment<I>(
    pos: Point,
    vel: Point,
    spec: ProjectileSpec,
    shooter: i32,
    flight: &mut FlightContacts,
    mut shapes: impl FnMut([i32; 3]) -> I,
    entities: impl IntoIterator<Item = (i32, Bounds)>,
) -> Option<Impact>
where
    I: IntoIterator<Item = Bounds>,
{
    if !pos.into_iter().chain(vel).all(f64::is_finite) {
        return None;
    }
    let mut cell = pos.map(|v| v.floor() as i32);
    let step: [i32; 3] = vel.map(|v| {
        if v > 0.0 {
            1
        } else if v < 0.0 {
            -1
        } else {
            0
        }
    });
    let stride = vel.map(|v| 1.0 / v.abs());
    let mut boundary: Point = from_fn(|i| {
        if step[i] == 0 {
            return f64::INFINITY;
        }
        (f64::from(cell[i]) + f64::from(step[i] > 0) - pos[i]) / vel[i]
    });
    let mut nearest = None;
    let mut limit = 1.0;
    loop {
        let local = from_fn(|i| pos[i] - f64::from(cell[i]));
        for bounds in shapes(cell) {
            if let Some((t, normal)) = clip(local, vel, bounds, limit) {
                limit = t;
                nearest = Some(Contact::Block { cell, normal });
            }
        }
        let next = boundary.into_iter().fold(f64::INFINITY, f64::min);
        if next > limit {
            break;
        }
        for i in 0..3 {
            if boundary[i] == next {
                cell[i] = cell[i].checked_add(step[i])?;
                boundary[i] += stride[i];
            }
        }
    }

    let mut touching_owner = false;
    for (id, (min, max)) in entities {
        let bounds = (
            min.map(|v| v - spec.hit_margin),
            max.map(|v| v + spec.hit_margin),
        );
        if id == shooter {
            touching_owner = (0..3).all(|i| pos[i] >= bounds.0[i] && pos[i] <= bounds.1[i]);
            if flight.age_ticks < 2 || (!flight.left_owner && touching_owner) {
                continue;
            }
        }
        if flight.pierced.contains(&id) {
            continue;
        }
        if let Some((t, _)) = clip(pos, vel, bounds, limit) {
            if nearest.is_none()
                || t < limit
                || matches!(nearest, Some(Contact::Entity(other)) if t == limit && id < other)
            {
                limit = t;
                nearest = Some(Contact::Entity(id));
            }
        }
    }
    flight.left_owner |= !touching_owner;
    nearest.map(|contact| Impact {
        t: limit,
        point: from_fn(|i| pos[i] + vel[i] * limit),
        contact,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_entity_precedes_wall_regardless_of_iteration_order() {
        let entities = [
            (3, ([5.0, 0., 0.], [6., 1., 1.])),
            (9, ([2., 0., 0.], [3., 1., 1.])),
        ];
        for targets in [entities, [entities[1], entities[0]]] {
            let hit = sweep_projectile_segment(
                [0., 0.5, 0.5],
                [10., 0., 0.],
                ProjectileKind::Arrow.spec(),
                -1,
                &mut FlightContacts::default(),
                |cell| (cell[0] == 4).then_some(([0.; 3], [1.; 3])),
                targets,
            )
            .unwrap();
            assert_eq!(hit.contact, Contact::Entity(9));
            assert!((hit.point[0] - 1.7).abs() < 1e-12);
        }
    }

    #[test]
    fn negative_direction_partial_block_and_occlusion() {
        let hit = sweep_projectile_segment(
            [5.5, 0.25, 0.5],
            [-10., 0., 0.],
            ProjectileKind::Egg.spec(),
            -1,
            &mut FlightContacts::default(),
            |c| (c[0] == -2).then_some(([0.; 3], [0.5; 3])),
            [(42, ([-4.; 3], [-3., 1., 1.]))],
        )
        .unwrap();
        assert_eq!(
            hit.contact,
            Contact::Block {
                cell: [-2, 0, 0],
                normal: [1, 0, 0]
            }
        );
        assert_eq!(hit.point, [-1.5, 0.25, 0.5]);
    }

    #[test]
    fn launch_velocity_normalizes_scales_and_stays_bounded() {
        // Zero inaccuracy: pure normalize + scale, but the six per-axis
        // uniform draws (two per axis for the triangle) are still consumed —
        // vanilla draws unconditionally.
        let mut draws = 0u32;
        let v = projectile_launch_velocity([0.0, 2.0, 0.0], 3.0, 0.0, &mut || {
            draws += 1;
            0.5
        });
        assert_eq!(draws, 6, "two nextDouble draws per axis");
        assert!((v[1] - 3.0).abs() < 1e-12);
        assert!(v[0].abs() < 1e-12 && v[2].abs() < 1e-12);
        // Equal pairs cancel: (0.5 - 0.5) * spread = 0 on every axis.
        let mut seq = [0.5f64, 0.5].iter().cycle();
        let w = projectile_launch_velocity([1.0, 0.0, 0.0], 1.0, 1.0, &mut || {
            *seq.next().unwrap()
        });
        assert!((w[0] - 1.0).abs() < 1e-12);
        assert!(w[1].abs() < 1e-12 && w[2].abs() < 1e-12);
        // First draw 0, second 1 per axis: each axis gets -spread.
        let mut seq = [0.0f64, 1.0].iter().cycle();
        let s = projectile_launch_velocity([1.0, 0.0, 0.0], 1.0, 1.0, &mut || {
            *seq.next().unwrap()
        });
        let spread = 0.0172275;
        assert!((s[0] - (1.0 - spread)).abs() < 1e-12, "{s:?}");
        assert!((s[1] + spread).abs() < 1e-12);
        assert!((s[2] + spread).abs() < 1e-12);
    }

    #[test]
    fn view_and_up_vectors_match_vanilla_angles() {
        // Level yaw=0: view is +z, up is +y.
        assert_eq!(view_vector(0.0, 0.0), [0.0, 0.0, 1.0]);
        let u0 = up_vector(0.0, 0.0);
        assert!((u0[1] - 1.0).abs() < 1e-12 && u0[0].abs() < 1e-12 && u0[2].abs() < 1e-12);
        // Pitch +90 looks straight down: view -y, up flips to horizontal.
        let d = view_vector(90.0, 0.0);
        assert!(d[1] < -0.999 && d[0].abs() < 1e-9 && d[2].abs() < 1e-9);
        let u = up_vector(90.0, 0.0);
        assert!(u[1].abs() < 1e-9 && (u[0] * u[0] + u[2] * u[2] - 1.0).abs() < 1e-9);
    }

    #[test]
    fn spread_direction_rotates_view_about_up_axis() {
        // Level aim due south (+z view, +y up): +spread rotates the view
        // around world up -> (sin a, 0, cos a).
        let view = view_vector(0.0, 0.0);
        let up = up_vector(0.0, 0.0);
        let d = spread_projectile_direction(view, up, 10.0);
        let a = 10f64.to_radians();
        assert!((d[0] - a.sin()).abs() < 1e-9, "{:?}", d);
        assert!(d[1].abs() < 1e-12);
        assert!((d[2] - a.cos()).abs() < 1e-9);
        // Negative spread mirrors it.
        let d2 = spread_projectile_direction(view, up, -10.0);
        assert!((d2[0] + a.sin()).abs() < 1e-9);
    }

    #[test]
    fn spread_offsets_match_multishot_fan() {
        // 3 projectiles, projectile_spread 10: {0, -10, +10} degrees.
        let offs: Vec<f64> = (0..3)
            .map(|i| projectile_spread_degrees(i, 3, 10.0))
            .collect();
        assert_eq!(offs, vec![0.0, -10.0, 10.0]);
        assert_eq!(projectile_spread_degrees(0, 1, 10.0), 0.0);
        // 4 projectiles: centred fan {+s/2, -s/2, +3s/2, -3s/2} with s=20/3.
        let s = 20.0 / 3.0;
        let offs4: Vec<f64> = (0..4)
            .map(|i| projectile_spread_degrees(i, 4, 10.0))
            .collect();
        for (got, want) in offs4.iter().zip([s / 2.0, -s / 2.0, 3.0 * s / 2.0, -3.0 * s / 2.0]) {
            assert!((got - want).abs() < 1e-9, "{got} != {want}");
        }
    }

    #[test]
    fn impact_damage_is_velocity_at_impact() {
        // base 2.0 (unpowered bow), full-speed 3.0 arrow: ceil(3*2)=6.
        assert_eq!(arrow_impact_damage(3.0, 2.0), 6);
        // A slowed arrow hits softer: ceil(1.5*2)=3.
        assert_eq!(arrow_impact_damage(1.5, 2.0), 3);
        // Power V bow: base 2.0+2.5=4.5 -> ceil(3*4.5)=14 (was baked 6*1.25*1.25=9.375->9 flat).
        assert_eq!(arrow_impact_damage(3.0, 4.5), 14);
        // Ceil semantics: 0.2 speed * 2.0 = 0.4 -> 1.
        assert_eq!(arrow_impact_damage(0.2, 2.0), 1);
        assert_eq!(arrow_impact_damage(0.0, 2.0), 0);
    }

    #[test]
    fn crit_bonus_stays_in_vanilla_bounds() {
        // bound = damage/2 + 2 exclusive.
        assert_eq!(arrow_crit_roll_bound(6), 5);
        assert_eq!(arrow_crit_roll_bound(1), 2);
        assert_eq!(arrow_crit_damage(6, 4), 10);
        assert_eq!(arrow_crit_damage(6, 5), 11, "roll is clamped by caller bound");
        assert_eq!(arrow_crit_damage(i32::MAX - 1, u32::MAX), i32::MAX);
    }

    #[test]
    fn owner_grace_pierce_exclusions_and_water_drag() {
        let spec = ProjectileKind::Arrow.spec();
        let mut flight = FlightContacts {
            age_ticks: 9,
            pierced: vec![2],
            ..Default::default()
        };
        let targets = [(1, ([-0.3; 3], [0.3; 3])), (2, ([1.; 3], [2.; 3]))];
        let mut sweep = |start, velocity| {
            sweep_projectile_segment(start, velocity, spec, 1, &mut flight, |_| None, targets)
        };
        assert!(sweep([0.; 3], [3.; 3]).is_none());
        assert_eq!(
            sweep([3.; 3], [-3.; 3]).unwrap().contact,
            Contact::Entity(1)
        );
        assert_eq!(
            step_projectile_kinematics([1.; 3], [2.; 3], true, spec),
            ([3.; 3], [1.2, 1.15, 1.2])
        );
    }
}
