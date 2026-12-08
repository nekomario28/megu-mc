// SPDX-License-Identifier: LGPL-3.0-or-later

//! World-space procedural 3D line & rope mesh generators for Minecraft Java
//! Edition 1.21.1 (protocol 767):
//!
//! - **Leash / Lead rope** ([`build_leash_mesh`]): ports Vanilla
//!   `EntityRenderer.renderLeash` — a 24-segment sagging crossed dual-ribbon
//!   with alternating dark/light checkerboard bands and interpolated
//!   block/sky light along the span.
//! - **Fishing-rod cast line** ([`build_fishing_line_strip`] and
//!   [`build_fishing_line_mesh`]): ports Vanilla `FishingHookRenderer`'s
//!   16-segment parabolic cast line from bobber to rod tip, emitted both as a
//!   line-strip polyline (with per-vertex segment tangents) and as a portable
//!   3D crossed-ribbon triangle mesh for backends without wide lines.
//!
//! Pure `std`, zero external dependencies, deterministic, and fail-closed on
//! non-finite inputs.

/// Vanilla `EntityRenderer.renderLeash` segment count (`0..=24` rings).
pub const LEASH_SEGMENTS: usize = 24;

/// Vanilla `EntityRenderer.renderLeash` ribbon half-width in blocks (`0.025F`).
pub const LEASH_HALF_WIDTH: f32 = 0.025;

/// Vanilla `EntityRenderer.addVertexPair` base (light-band) rope albedo RGB.
pub const LEASH_LIGHT_RGB: [f32; 3] = [0.5, 0.4, 0.3];

/// Vanilla `EntityRenderer.addVertexPair` dark-band multiplier (`0.7F`).
pub const LEASH_DARK_MULTIPLIER: f32 = 0.7;

/// Vanilla `EntityRenderer.addVertexPair` dark-band rope albedo RGB.
pub const LEASH_DARK_RGB: [f32; 3] = [
    LEASH_LIGHT_RGB[0] * LEASH_DARK_MULTIPLIER,
    LEASH_LIGHT_RGB[1] * LEASH_DARK_MULTIPLIER,
    LEASH_LIGHT_RGB[2] * LEASH_DARK_MULTIPLIER,
];

/// Total quads emitted by [`build_leash_mesh`] (24 segments × 2 crossed ribbons).
pub const LEASH_QUAD_COUNT: usize = LEASH_SEGMENTS * 2;

/// Total vertices emitted by [`build_leash_mesh`] (4 vertices per quad).
pub const LEASH_VERTEX_COUNT: usize = LEASH_QUAD_COUNT * 4;

/// Total triangle indices emitted by [`build_leash_mesh`] (6 indices per quad).
pub const LEASH_INDEX_COUNT: usize = LEASH_QUAD_COUNT * 6;

/// Vanilla `FishingHookRenderer` segment count (`0..=16` sample points).
pub const FISHING_LINE_SEGMENTS: usize = 16;

/// Vanilla `FishingHookRenderer` vertex count for the 16-segment polyline.
pub const FISHING_LINE_POINT_COUNT: usize = FISHING_LINE_SEGMENTS + 1;

/// Vanilla `FishingHookRenderer` vertical attachment offset above the bobber
/// origin in blocks (`+0.25F`).
pub const FISHING_HOOK_ATTACH_Y_OFFSET: f32 = 0.25;

/// Vanilla `FishingHookRenderer` line RGBA (`setColor(0, 0, 0, 255)`).
pub const FISHING_LINE_COLOR: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// Default ribbon half-width in blocks for [`build_fishing_line_mesh`].
pub const DEFAULT_FISHING_LINE_HALF_WIDTH: f32 = 0.005;

/// Total quads emitted by [`build_fishing_line_mesh`] (16 segments × 2 crossed ribbons).
pub const FISHING_LINE_QUAD_COUNT: usize = FISHING_LINE_SEGMENTS * 2;

/// Total vertices emitted by [`build_fishing_line_mesh`].
pub const FISHING_LINE_VERTEX_COUNT: usize = FISHING_LINE_QUAD_COUNT * 4;

/// Total triangle indices emitted by [`build_fishing_line_mesh`].
pub const FISHING_LINE_INDEX_COUNT: usize = FISHING_LINE_QUAD_COUNT * 6;

/// Packed block/sky light pair `(block_light, sky_light)` in `0..=15`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LightSample {
    /// Block light level in `0..=15`.
    pub block: u8,
    /// Sky light level in `0..=15`.
    pub sky: u8,
}

impl LightSample {
    /// Construct a clamped `(block, sky)` light sample.
    pub const fn new(block: u8, sky: u8) -> Self {
        Self {
            block: if block > 15 { 15 } else { block },
            sky: if sky > 15 { 15 } else { sky },
        }
    }

    /// Fullbright light `(15, 15)`.
    pub const FULLBRIGHT: Self = Self { block: 15, sky: 15 };

    /// Pack into Vanilla's `LightTexture.pack(block, sky)` byte layout:
    /// `(block << 4) | (sky << 20)` in `u32`.
    pub const fn pack_vanilla(self) -> u32 {
        let b = if self.block > 15 { 15 } else { self.block } as u32;
        let s = if self.sky > 15 { 15 } else { self.sky } as u32;
        (b << 4) | (s << 20)
    }

    /// Linearly interpolate between `self` and `other` at `t` in `0.0..=1.0`,
    /// matching Vanilla `Mth.lerp(t, startLight, endLight)`.
    pub fn lerp(self, other: Self, t: f32) -> Self {
        let clamped = if t.is_finite() {
            t.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let b0 = self.block.min(15) as f32;
        let b1 = other.block.min(15) as f32;
        let s0 = self.sky.min(15) as f32;
        let s1 = other.sky.min(15) as f32;
        let block = (b0 + (b1 - b0) * clamped).round().clamp(0.0, 15.0) as u8;
        let sky = (s0 + (s1 - s0) * clamped).round().clamp(0.0, 15.0) as u8;
        Self { block, sky }
    }
}

/// One vertex of a procedural 3D world line/rope triangle mesh.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldLineVertex {
    /// World-space (or entity-relative) 3D position in blocks.
    pub position: [f32; 3],
    /// Outward unit surface normal.
    pub normal: [f32; 3],
    /// Linear RGBA vertex color.
    pub color: [f32; 4],
    /// Normalized `(u, v)` coordinates along `[0..1] × [0..1]`.
    pub uv: [f32; 2],
    /// Vanilla `LightTexture.pack(block, sky)` light word.
    pub light_packed: u32,
}

/// Indexed triangle mesh produced by [`build_leash_mesh`] or
/// [`build_fishing_line_mesh`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldLineMesh {
    /// Interleaved vertices (4 per quad).
    pub vertices: Vec<WorldLineVertex>,
    /// Triangle indices (6 per quad, two counter-clockwise triangles).
    pub indices: Vec<u32>,
}

impl WorldLineMesh {
    /// Number of quads emitted (`indices.len() / 6`).
    pub fn quad_count(&self) -> usize {
        self.indices.len() / 6
    }

    fn push_quad(
        &mut self,
        corners: [[f32; 3]; 4],
        color: [f32; 4],
        uvs: [[f32; 2]; 4],
        light_packed: u32,
    ) {
        let base = self.vertices.len() as u32;
        let normal = quad_normal(corners[0], corners[1], corners[2]);
        for (position, uv) in corners.into_iter().zip(uvs) {
            self.vertices.push(WorldLineVertex {
                position,
                normal,
                color,
                uv,
                light_packed,
            });
        }
        self.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

/// One point on a 1D world-space line strip (such as a fishing-rod cast line).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldLinePoint {
    /// World-space 3D position in blocks.
    pub position: [f32; 3],
    /// Unit tangent direction pointing toward the next sample along the line.
    pub tangent: [f32; 3],
    /// Linear RGBA color.
    pub color: [f32; 4],
    /// Normalized parameter `t` in `0.0..=1.0`.
    pub t: f32,
}

/// Polyline output of [`build_fishing_line_strip`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldLineStrip {
    /// Ordered sample points (`FISHING_LINE_POINT_COUNT` entries for a valid line).
    pub points: Vec<WorldLinePoint>,
}

/// Evaluate Vanilla `EntityRenderer.addVertexPair`'s vertical sag curve at
/// normalized parameter `t` in `0.0..=1.0`.
///
/// When `dy > 0.0` (holder higher than leashed entity), Vanilla uses
/// `dy * t * t`; when `dy <= 0.0`, Vanilla uses `dy - dy * (1 - t)^2`.
/// Both branches equal `0` at `t = 0`, `dy` at `t = 1`, and bow downward below
/// the straight chord in between.
pub fn leash_sag_y(dy: f32, t: f32) -> f32 {
    if !dy.is_finite() || !t.is_finite() {
        return 0.0;
    }
    let t = t.clamp(0.0, 1.0);
    if dy > 0.0 {
        dy * t * t
    } else {
        let inv = 1.0 - t;
        dy - dy * inv * inv
    }
}

/// Evaluate the 3D centerline point of a Vanilla leash between `start`
/// (leashed entity attach point) and `end` (holder attach point) at `t` in
/// `0.0..=1.0`.
pub fn leash_center_point(start: [f32; 3], end: [f32; 3], t: f32) -> [f32; 3] {
    let t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dx = end[0] - start[0];
    let dy = end[1] - start[1];
    let dz = end[2] - start[2];
    [
        start[0] + dx * t,
        start[1] + leash_sag_y(dy, t),
        start[2] + dz * t,
    ]
}

/// Vanilla `EntityRenderer.addVertexPair` checkerboard band color for segment
/// `step` and crossed-ribbon pass `pass` (`0` = first ribbon, `1` = second
/// perpendicular ribbon).
pub fn leash_band_color(step: usize, pass: usize) -> [f32; 4] {
    let is_dark = (step + pass).is_multiple_of(2);
    let rgb = if is_dark {
        LEASH_DARK_RGB
    } else {
        LEASH_LIGHT_RGB
    };
    [rgb[0], rgb[1], rgb[2], 1.0]
}

/// Build Vanilla `EntityRenderer.renderLeash`'s 24-segment sagging crossed
/// dual-ribbon mesh between `start` (leashed entity attach point) and `end`
/// (leash holder attach point).
///
/// Returns `None` if any coordinate in `start` or `end` is non-finite.
/// Purely vertical leashes (`dx == 0 && dz == 0`) gracefully fall back to an
/// X-aligned horizontal half-width vector instead of producing `NaN`.
pub fn build_leash_mesh(
    start: [f32; 3],
    end: [f32; 3],
    start_light: LightSample,
    end_light: LightSample,
) -> Option<WorldLineMesh> {
    if !all_finite3(start) || !all_finite3(end) {
        return None;
    }

    let dx = end[0] - start[0];
    let dz = end[2] - start[2];
    let horiz_sq = dx * dx + dz * dz;
    // Vanilla: `float j = Mth.invSqrt(dx*dx + dz*dz) * 0.025F / 2.0F;`
    // `ox = dz * j; oz = dx * j;`
    let (ox, oz) = if horiz_sq > 1.0e-10 {
        let factor = (LEASH_HALF_WIDTH * 0.5) / horiz_sq.sqrt();
        (dz * factor, dx * factor)
    } else {
        (LEASH_HALF_WIDTH * 0.5, 0.0)
    };

    let mut mesh = WorldLineMesh {
        vertices: Vec::with_capacity(LEASH_VERTEX_COUNT),
        indices: Vec::with_capacity(LEASH_INDEX_COUNT),
    };

    let segs_f = LEASH_SEGMENTS as f32;
    let mut ring_centers = [[0.0_f32; 3]; LEASH_SEGMENTS + 1];
    for (i, center) in ring_centers.iter_mut().enumerate() {
        *center = leash_center_point(start, end, i as f32 / segs_f);
    }

    // Two crossed perpendicular ribbons forming an X cross-section:
    // Pass 0 connects `(p + (ox, +0.025, -oz))` to `(p + (-ox, 0, +oz))`.
    // Pass 1 connects `(p + (-ox, +0.025, +oz))` to `(p + (+ox, 0, -oz))`.
    let ribbon_offsets: [([f32; 3], [f32; 3]); 2] = [
        ([ox, LEASH_HALF_WIDTH, -oz], [-ox, 0.0, oz]),
        ([-ox, LEASH_HALF_WIDTH, oz], [ox, 0.0, -oz]),
    ];

    for (pass, (off_a, off_b)) in ribbon_offsets.into_iter().enumerate() {
        for seg in 0..LEASH_SEGMENTS {
            let t0 = seg as f32 / segs_f;
            let t1 = (seg + 1) as f32 / segs_f;
            let c0 = ring_centers[seg];
            let c1 = ring_centers[seg + 1];

            let p0_a = add3(c0, off_a);
            let p0_b = add3(c0, off_b);
            let p1_b = add3(c1, off_b);
            let p1_a = add3(c1, off_a);

            let color = leash_band_color(seg, pass);
            let light = start_light.lerp(end_light, (t0 + t1) * 0.5).pack_vanilla();
            let uvs = [[t0, 0.0], [t0, 1.0], [t1, 1.0], [t1, 0.0]];

            mesh.push_quad([p0_a, p0_b, p1_b, p1_a], color, uvs, light);
        }
    }

    Some(mesh)
}

/// Evaluate Vanilla `FishingHookRenderer`'s parabolic cast line point at
/// normalized parameter `t` in `0.0..=1.0` from `bobber_pos` (with Vanilla's
/// `+0.25` block vertical bobber attachment offset) to `rod_tip_pos`.
///
/// Vanilla formula (`FishingHookRenderer.stringVertex`):
/// - `x(t) = x0 + (x1 - x0) * t`
/// - `y(t) = y0 + (y1 - y0) * (t * t + t) * 0.5`
/// - `z(t) = z0 + (z1 - z0) * t`
///
/// where `y0 = bobber_pos[1] + FISHING_HOOK_ATTACH_Y_OFFSET`.
pub fn fishing_line_point(bobber_pos: [f32; 3], rod_tip_pos: [f32; 3], t: f32) -> [f32; 3] {
    let t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let y0 = bobber_pos[1] + FISHING_HOOK_ATTACH_Y_OFFSET;
    let dx = rod_tip_pos[0] - bobber_pos[0];
    let dy = rod_tip_pos[1] - y0;
    let dz = rod_tip_pos[2] - bobber_pos[2];
    [
        bobber_pos[0] + dx * t,
        y0 + dy * (t * t + t) * 0.5,
        bobber_pos[2] + dz * t,
    ]
}

/// Build Vanilla `FishingHookRenderer`'s 16-segment parabolic cast line as a
/// 17-point [`WorldLineStrip`] from `bobber_pos` to `rod_tip_pos`.
///
/// Returns `None` if any coordinate in `bobber_pos` or `rod_tip_pos` is
/// non-finite.
pub fn build_fishing_line_strip(
    bobber_pos: [f32; 3],
    rod_tip_pos: [f32; 3],
) -> Option<WorldLineStrip> {
    if !all_finite3(bobber_pos) || !all_finite3(rod_tip_pos) {
        return None;
    }

    let segs_f = FISHING_LINE_SEGMENTS as f32;
    let mut positions = [[0.0_f32; 3]; FISHING_LINE_POINT_COUNT];
    for (i, pos) in positions.iter_mut().enumerate() {
        *pos = fishing_line_point(bobber_pos, rod_tip_pos, i as f32 / segs_f);
    }

    let mut points = Vec::with_capacity(FISHING_LINE_POINT_COUNT);
    for i in 0..FISHING_LINE_POINT_COUNT {
        let dir = if i + 1 < FISHING_LINE_POINT_COUNT {
            sub3(positions[i + 1], positions[i])
        } else {
            sub3(positions[i], positions[i - 1])
        };
        let tangent = normalize3_or(dir, [0.0, 1.0, 0.0]);
        points.push(WorldLinePoint {
            position: positions[i],
            tangent,
            color: FISHING_LINE_COLOR,
            t: i as f32 / segs_f,
        });
    }

    Some(WorldLineStrip { points })
}

/// Build Vanilla `FishingHookRenderer`'s 16-segment parabolic cast line as a
/// portable 3D crossed-ribbon [`WorldLineMesh`] with ribbon `half_width` in
/// blocks (clamped to a positive finite value; non-finite or `<= 0.0` falls
/// back to [`DEFAULT_FISHING_LINE_HALF_WIDTH`]).
///
/// Returns `None` if any coordinate in `bobber_pos` or `rod_tip_pos` is
/// non-finite.
pub fn build_fishing_line_mesh(
    bobber_pos: [f32; 3],
    rod_tip_pos: [f32; 3],
    half_width: f32,
    light: LightSample,
) -> Option<WorldLineMesh> {
    let strip = build_fishing_line_strip(bobber_pos, rod_tip_pos)?;
    let width = if half_width.is_finite() && half_width > 0.0 {
        half_width
    } else {
        DEFAULT_FISHING_LINE_HALF_WIDTH
    };

    let mut mesh = WorldLineMesh {
        vertices: Vec::with_capacity(FISHING_LINE_VERTEX_COUNT),
        indices: Vec::with_capacity(FISHING_LINE_INDEX_COUNT),
    };
    let light_packed = light.pack_vanilla();

    for seg in 0..FISHING_LINE_SEGMENTS {
        let a = strip.points[seg];
        let b = strip.points[seg + 1];
        let (side_u, side_v) = orthonormal_basis(a.tangent);
        let du = scale3(side_u, width);
        let dv = scale3(side_v, width);
        let uvs = [[a.t, 0.0], [a.t, 1.0], [b.t, 1.0], [b.t, 0.0]];

        // Crossed ribbon A along `side_u`.
        mesh.push_quad(
            [
                add3(a.position, du),
                sub3(a.position, du),
                sub3(b.position, du),
                add3(b.position, du),
            ],
            FISHING_LINE_COLOR,
            uvs,
            light_packed,
        );
        // Crossed ribbon B along `side_v`.
        mesh.push_quad(
            [
                add3(a.position, dv),
                sub3(a.position, dv),
                sub3(b.position, dv),
                add3(b.position, dv),
            ],
            FISHING_LINE_COLOR,
            uvs,
            light_packed,
        );
    }

    Some(mesh)
}

fn all_finite3(v: [f32; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

fn add3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale3(v: [f32; 3], s: f32) -> [f32; 3] {
    [v[0] * s, v[1] * s, v[2] * s]
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn normalize3_or(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let len_sq = dot3(v, v);
    if !len_sq.is_finite() || len_sq <= 1.0e-12 {
        return fallback;
    }
    let inv = len_sq.sqrt().recip();
    [v[0] * inv, v[1] * inv, v[2] * inv]
}

fn quad_normal(p0: [f32; 3], p1: [f32; 3], p2: [f32; 3]) -> [f32; 3] {
    normalize3_or(cross3(sub3(p1, p0), sub3(p2, p0)), [0.0, 1.0, 0.0])
}

fn orthonormal_basis(tangent: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let t = normalize3_or(tangent, [0.0, 1.0, 0.0]);
    let ref_axis = if t[1].abs() < 0.9 {
        [0.0, 1.0, 0.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let u = normalize3_or(cross3(ref_axis, t), [1.0, 0.0, 0.0]);
    let v = normalize3_or(cross3(t, u), [0.0, 0.0, 1.0]);
    (u, v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leash_sag_matches_vanilla_endpoints_and_bows_downward() {
        // Ascending leash (holder higher than mob): dy > 0.
        assert!((leash_sag_y(4.0, 0.0) - 0.0).abs() < 1e-6);
        assert!((leash_sag_y(4.0, 1.0) - 4.0).abs() < 1e-6);
        // At t = 0.5, dy * t^2 = 1.0 < linear midpoint 2.0 (sags downward).
        assert!((leash_sag_y(4.0, 0.5) - 1.0).abs() < 1e-6);

        // Descending leash (holder lower than mob): dy < 0.
        assert!((leash_sag_y(-4.0, 0.0) - 0.0).abs() < 1e-6);
        assert!((leash_sag_y(-4.0, 1.0) - (-4.0)).abs() < 1e-6);
        // At t = 0.5, -4 - (-4)*(0.25) = -3.0 < linear midpoint -2.0 (sags downward).
        assert!((leash_sag_y(-4.0, 0.5) - (-3.0)).abs() < 1e-6);

        // Non-finite inputs fail closed to 0.0.
        assert_eq!(leash_sag_y(f32::NAN, 0.5), 0.0);
        assert_eq!(leash_sag_y(4.0, f32::INFINITY), 0.0);
    }

    #[test]
    fn leash_mesh_emits_24_segment_crossed_dual_ribbon_with_checkerboard_bands() {
        let start = [1.0, 64.0, 2.0];
        let end = [5.0, 66.0, 5.0];
        let start_light = LightSample::new(4, 15);
        let end_light = LightSample::new(12, 15);

        let Some(mesh) = build_leash_mesh(start, end, start_light, end_light) else {
            panic!("valid finite endpoints must produce a leash mesh");
        };

        assert_eq!(mesh.quad_count(), LEASH_QUAD_COUNT);
        assert_eq!(mesh.vertices.len(), LEASH_VERTEX_COUNT);
        assert_eq!(mesh.indices.len(), LEASH_INDEX_COUNT);

        // Every vertex is finite and every index is in bounds.
        for v in &mesh.vertices {
            assert!(all_finite3(v.position));
            assert!(all_finite3(v.normal));
            assert!(v.color.iter().all(|c| c.is_finite()));
        }
        assert!(mesh
            .indices
            .iter()
            .all(|&i| (i as usize) < mesh.vertices.len()));

        // Checkerboard bands alternate dark/light along each ribbon and flip
        // parity between ribbon pass 0 and ribbon pass 1.
        let pass0_seg0 = mesh.vertices[0].color;
        let pass0_seg1 = mesh.vertices[4].color;
        let pass1_seg0 = mesh.vertices[LEASH_SEGMENTS * 4].color;
        assert_eq!(
            pass0_seg0,
            [LEASH_DARK_RGB[0], LEASH_DARK_RGB[1], LEASH_DARK_RGB[2], 1.0]
        );
        assert_eq!(
            pass0_seg1,
            [
                LEASH_LIGHT_RGB[0],
                LEASH_LIGHT_RGB[1],
                LEASH_LIGHT_RGB[2],
                1.0
            ]
        );
        assert_eq!(
            pass1_seg0,
            [
                LEASH_LIGHT_RGB[0],
                LEASH_LIGHT_RGB[1],
                LEASH_LIGHT_RGB[2],
                1.0
            ]
        );

        // Crossed ribbons have distinct non-collinear normals on the same segment.
        let n0 = mesh.vertices[0].normal;
        let n1 = mesh.vertices[LEASH_SEGMENTS * 4].normal;
        assert!(
            dot3(n0, n1).abs() < 0.25,
            "crossed ribbons must be nearly orthogonal"
        );

        // Light interpolates from start_light toward end_light.
        let first_light = mesh.vertices[0].light_packed;
        let last_light = mesh.vertices[(LEASH_SEGMENTS - 1) * 4].light_packed;
        assert_ne!(first_light, last_light);
    }

    #[test]
    fn leash_mesh_handles_vertical_span_and_rejects_non_finite() {
        let Some(vertical) = build_leash_mesh(
            [0.0, 10.0, 0.0],
            [0.0, 15.0, 0.0],
            LightSample::FULLBRIGHT,
            LightSample::FULLBRIGHT,
        ) else {
            panic!("purely vertical leash must not fail");
        };
        assert_eq!(vertical.quad_count(), LEASH_QUAD_COUNT);
        assert!(vertical.vertices.iter().all(|v| all_finite3(v.position)));

        assert!(build_leash_mesh(
            [f32::NAN, 0.0, 0.0],
            [1.0, 1.0, 1.0],
            LightSample::FULLBRIGHT,
            LightSample::FULLBRIGHT,
        )
        .is_none());
    }

    #[test]
    fn fishing_line_strip_matches_vanilla_16_segment_parabola() {
        let bobber = [10.0, 62.0, -4.0];
        let rod_tip = [14.0, 65.25, -1.0];

        let Some(strip) = build_fishing_line_strip(bobber, rod_tip) else {
            panic!("valid fishing line endpoints must produce a strip");
        };
        assert_eq!(strip.points.len(), FISHING_LINE_POINT_COUNT);

        // t = 0 starts at bobber + (0, 0.25, 0).
        let p0 = strip.points[0].position;
        assert!((p0[0] - 10.0).abs() < 1e-5);
        assert!((p0[1] - 62.25).abs() < 1e-5);
        assert!((p0[2] - (-4.0)).abs() < 1e-5);

        // t = 1 ends exactly at rod_tip.
        let p_end = strip.points[FISHING_LINE_SEGMENTS].position;
        assert!((p_end[0] - 14.0).abs() < 1e-5);
        assert!((p_end[1] - 65.25).abs() < 1e-5);
        assert!((p_end[2] - (-1.0)).abs() < 1e-5);

        // Midpoint t = 0.5: dy = 3.0, (0.25 + 0.5) * 0.5 = 0.375 -> y = 62.25 + 1.125 = 63.375
        // which sags below the straight midpoint 63.75.
        let p_mid = strip.points[FISHING_LINE_SEGMENTS / 2].position;
        assert!((p_mid[0] - 12.0).abs() < 1e-5);
        assert!((p_mid[1] - 63.375).abs() < 1e-5);
        assert!((p_mid[2] - (-2.5)).abs() < 1e-5);

        // All points use Vanilla black color and unit tangents.
        for pt in &strip.points {
            assert_eq!(pt.color, FISHING_LINE_COLOR);
            let len = dot3(pt.tangent, pt.tangent).sqrt();
            assert!((len - 1.0).abs() < 1e-4);
        }
    }

    #[test]
    fn fishing_line_mesh_emits_16_segment_crossed_ribbons_and_rejects_non_finite() {
        let Some(mesh) = build_fishing_line_mesh(
            [0.0, 62.0, 0.0],
            [6.0, 64.25, 2.0],
            0.005,
            LightSample::new(0, 15),
        ) else {
            panic!("valid fishing line must build mesh");
        };
        assert_eq!(mesh.quad_count(), FISHING_LINE_QUAD_COUNT);
        assert_eq!(mesh.vertices.len(), FISHING_LINE_VERTEX_COUNT);
        assert_eq!(mesh.indices.len(), FISHING_LINE_INDEX_COUNT);
        assert!(mesh.vertices.iter().all(|v| all_finite3(v.position)));
        assert!(mesh
            .indices
            .iter()
            .all(|&i| (i as usize) < mesh.vertices.len()));

        assert!(build_fishing_line_mesh(
            [0.0, f32::INFINITY, 0.0],
            [1.0, 2.0, 3.0],
            0.005,
            LightSample::FULLBRIGHT,
        )
        .is_none());
    }
}
