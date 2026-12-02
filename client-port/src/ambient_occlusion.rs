// SPDX-License-Identifier: LGPL-3.0-or-later

//! Vanilla `ModelBlockRenderer$AmbientOcclusionFace` (`gfv$b`) as a pure
//! function over an explicit sample set.
//!
//! Vanilla writes four independent brightness values and four independent
//! packed light values per quad face (audits LGHT-1/LGHT-2); both come from the
//! *same* four samples per corner — the two in-plane neighbours, the in-plane
//! diagonal between them, and the face-front centre:
//!
//! ```text
//! shade = (shadeBrightness(a) + shadeBrightness(b)
//!        + shadeBrightness(diagonal) + shadeBrightness(centre)) * 0.25
//! light = blend(a, b, diagonal, centre)   // zero -> centre, then >> 2
//! ```
//!
//! `shadeBrightness` is `BlockBehaviour.d` = `isCollisionShapeFullBlock ? 0.2 :
//! 1.0`, so the brightness takes exactly five values and bottoms out at
//! **0.2** — not the 0.4 floor of an occlusion-count ramp. `blend` (`gfv$b.a`)
//! substitutes the centre sample for every term that reads `0` and then shifts
//! the packed sum right by two, i.e. it truncates instead of rounding.
//!
//! `calculate` ends with `brightness[i] *= level.getShade(direction, shade)`,
//! so the caller multiplies the directional face shade into the same corner
//! colour channel — see `crate::renderer`'s baked-face bake.
//!
//! The three predicates vanilla asks are *independent* and are carried
//! separately here: [`AoSample::full_cube`] is `isCollisionShapeFullBlock` (the
//! brightness term), and [`gate_open`] is `!(isViewBlocking &&
//! getLightBlock() != 0)` (the diagonal gate). A caller deriving both from one
//! opacity test diverges on glass, which is collision-full but not view
//! blocking. [`AoCell`] carries all four facts so [`face_samples`] can derive
//! the gate instead of trusting the caller.
//!
//! The `shape`-weighted branch (`BitSet.get(1)` + `SizeInfo.m`) is ported as
//! [`shape_weights`]/[`shape_blend`] over [`SHAPE_WEIGHT_INDICES`], whose
//! entries are extracted from the pinned client jar and checked by
//! `tools/vanilla_mesh_shadow_oracle.py`, so the table cannot drift silently.
//! The branch produces an arbitrary brightness, while the terrain wire carries
//! the five-level [`AO_BRIGHTNESS`] index, so [`quantize_brightness`] is the
//! documented quantization at that seam.

use crate::section::{
    Block, BlockShape, Direction, Light, CUTOUT, NO_FLUID, OPAQUE, TRANSLUCENT, WATERLOGGED,
};

/// `Block.getShadeBrightness` for a cell whose collision shape is a full cube.
pub const SHADE_BRIGHTNESS_FULL_CUBE: f32 = 0.2;

/// `Block.getShadeBrightness` for every other cell.
pub const SHADE_BRIGHTNESS_OPEN: f32 = 1.0;

/// The five legal corner brightness values, indexed by [`FaceCorner::shade`] —
/// the number of the four samples that shade as full cubes.
pub const AO_BRIGHTNESS: [f32; 5] = [1.0, 0.8, 0.6, 0.4, 0.2];

/// Shade level of a corner whose four samples are all open (brightest).
pub const AO_LEVEL_OPEN: u8 = 0;

/// Shade level of a corner closed on all four samples — vanilla's darkest
/// `0.2`, and the value a corner-count ramp cannot reach.
pub const AO_LEVEL_CLOSED: u8 = AO_BRIGHTNESS.len() as u8 - 1;

/// [`AO_BRIGHTNESS`] lookup that clamps out-of-range levels.
pub const fn ao_brightness(level: u8) -> f32 {
    let index = if level as usize >= AO_BRIGHTNESS.len() {
        AO_BRIGHTNESS.len() - 1
    } else {
        level as usize
    };
    AO_BRIGHTNESS[index]
}

/// One `ModelBlockRenderer$Cache` cell sample: the packed light read there plus
/// its `getShadeBrightness` class.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AoSample {
    pub light: Light,
    /// `isCollisionShapeFullBlock` of the cell, i.e. `getShadeBrightness` is
    /// [`SHADE_BRIGHTNESS_FULL_CUBE`].
    pub full_cube: bool,
}

impl AoSample {
    pub const fn new(light: Light, full_cube: bool) -> Self {
        Self { light, full_cube }
    }

    /// `getShadeBrightness` as a shade level contribution (`0` or `1`).
    const fn shade(self) -> u8 {
        if self.full_cube {
            1
        } else {
            0
        }
    }
}

/// The nine cells `AmbientOcclusionFace.calculate` reads for one quad face, in
/// face-tangent order (`u`/`v` are the face's tangent axes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FaceSamples {
    /// In-plane neighbours of the centre cell: `-u, +u, -v, +v`.
    pub sides: [AoSample; 4],
    /// In-plane diagonals: `-u-v, +u-v, +u+v, -u+v`.
    pub diagonals: [AoSample; 4],
    /// The centre sample: the face-front cell, or the block's own cell for a
    /// quad that does not sit on the block's face plane.
    pub centre: AoSample,
    /// Vanilla's per-side flags: the cell one step beyond side `i` along the
    /// face normal is not occluding, so diagonal `i` participates. A closed
    /// gate drops diagonal `i` and substitutes side `-u`, which is what drives
    /// the darkest `0.2` on an inner corner.
    pub diagonal_open: [bool; 4],
}

/// `AmbientOcclusionFace.calculate`'s diagonal gate for one side sample:
/// `!(isViewBlocking && getLightBlock() != 0)` of the cell one step beyond that
/// side along the face normal.
///
/// This is the *only* place the two predicates are joined. It is deliberately
/// separate from `isCollisionShapeFullBlock`, which drives
/// [`AoSample::shade`]: glass is collision-full (so it darkens the brightness
/// term) but not view blocking (so it never closes the gate).
pub const fn gate_open(view_blocking: bool, light_block: u8) -> bool {
    !(view_blocking && light_block != 0)
}

/// One `gfv$b` sample cell with the three predicates vanilla actually asks,
/// kept apart so a caller cannot derive the gate from the brightness class.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AoCell {
    pub light: Light,
    /// `isCollisionShapeFullBlock` — `getShadeBrightness` is 0.2 for this cell.
    pub collision_full: bool,
    /// `isViewBlocking` of the cell, before `getLightBlock` is applied.
    pub view_blocking: bool,
    /// `getLightBlock` of the cell.
    pub light_block: u8,
}

impl AoCell {
    /// A cell with no collision shape and no light blocking: the air sample.
    pub const fn open(light: Light) -> Self {
        Self {
            light,
            collision_full: false,
            view_blocking: false,
            light_block: 0,
        }
    }

    /// A cell that is a full collision cube, view blocking and opaque to light:
    /// the opaque-cube sample.
    pub const fn opaque(light: Light) -> Self {
        Self {
            light,
            collision_full: true,
            view_blocking: true,
            light_block: 15,
        }
    }

    /// The brightness-term sample this cell contributes.
    pub const fn sample(self) -> AoSample {
        AoSample::new(self.light, self.collision_full)
    }

    /// The gate this cell contributes when it is the cell one step beyond a
    /// side sample.
    pub const fn gate(self) -> bool {
        gate_open(self.view_blocking, self.light_block)
    }
}

/// The nine cells `calculate` reads plus the four gate cells, with the per-side
/// gate derived from [`AoCell::gate`] rather than supplied by the caller.
///
/// `gates[i]` is the cell one step beyond side `i` along the face normal — a
/// different cell from `sides[i]`, which is why the two cannot be folded into
/// one sample. `FaceSamples::diagonal_open[k]` is the OR of the two gates of the
/// corner that reads diagonal `k`, which is exactly what `gfv$b` tests before
/// substituting side sample 0.
pub fn face_samples(
    sides: [AoCell; 4],
    diagonals: [AoCell; 4],
    gates: [AoCell; 4],
    centre: AoCell,
) -> FaceSamples {
    let mut diagonal_open = [false; 4];
    for (side_a, side_b, diagonal) in CORNER_SIDES {
        diagonal_open[diagonal] = gates[side_a].gate() || gates[side_b].gate();
    }
    FaceSamples {
        sides: sides.map(AoCell::sample),
        diagonals: diagonals.map(AoCell::sample),
        centre: centre.sample(),
        diagonal_open,
    }
}

/// One quad corner's `AmbientOcclusionFace` output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FaceCorner {
    /// Per-corner packed light, already `blend`ed with the zero substitution.
    pub light: Light,
    /// [`AO_BRIGHTNESS`] index: how many of the four samples are full cubes.
    pub shade: u8,
}

/// Corner `i` pairs side `[i].0` with side `[i].1` and reads diagonal `[i].2`.
const CORNER_SIDES: [(usize, usize, usize); 4] = [(0, 2, 0), (1, 2, 1), (1, 3, 2), (0, 3, 3)];

/// Vanilla `AmbientOcclusionFace.blend`. A term that reads `0` is replaced by
/// the centre sample, then the four packed lights are summed and shifted right
/// by two — truncating, while each lane sum stays below a byte so the two
/// nibbles never carry into each other.
pub fn blend(a: Light, b: Light, c: Light, centre: Light) -> Light {
    let substitute = |value: Light| if value.0 == 0 { centre } else { value };
    let (a, b, c) = (substitute(a), substitute(b), substitute(c));
    let average = |lane: fn(Light) -> u8| {
        ((u16::from(lane(a)) + u16::from(lane(b)) + u16::from(lane(c)) + u16::from(lane(centre)))
            >> 2) as u8
    };
    Light::new(average(Light::block), average(Light::sky))
}

/// The four per-corner `(light, shade)` pairs `AmbientOcclusionFace.calculate`
/// writes, in corner order `(-u-v), (+u-v), (+u+v), (-u+v)`.
pub fn face_corners(samples: &FaceSamples) -> [FaceCorner; 4] {
    CORNER_SIDES.map(|(side_a, side_b, diagonal)| {
        let (a, b) = (samples.sides[side_a], samples.sides[side_b]);
        // A closed gate reuses side `-u`'s sample, exactly as vanilla's
        // `f14`/`l13` fallbacks do.
        let corner = if samples.diagonal_open[diagonal] {
            samples.diagonals[diagonal]
        } else {
            samples.sides[0]
        };
        FaceCorner {
            light: blend(a.light, b.light, corner.light, samples.centre.light),
            shade: a.shade() + b.shade() + corner.shade() + samples.centre.shade(),
        }
    })
}

/// `BlockStateBase.isCollisionShapeFullBlock` against the mesher's compact
/// block record: a renderable cell whose geometry class is a full cube.
///
/// A pure fluid reports [`BlockShape::Cube`] with no collision shape, so the
/// render flags test excludes it; a waterlogged solid keeps its own shape.
pub fn is_full_cube(block: Block) -> bool {
    block.shape() == BlockShape::Cube
        && block.flags & (OPAQUE | CUTOUT | TRANSLUCENT) != 0
        && (block.fluid() == NO_FLUID || block.flags & WATERLOGGED != 0)
}

/// `ModelBlockRenderer.tesselateBlock`'s three-way AO admission test:
/// `Minecraft.useAmbientOcclusion() && block.getLightEmission() == 0 &&
/// model.useAmbientOcclusion()`.
///
/// An emissive block (glowstone, sea lantern, shroomlight, torch) is never
/// darkened by AO in vanilla, whatever its model asks for.
pub const fn ao_enabled(
    use_ambient_occlusion: bool,
    light_emission: u8,
    model_ambient_occlusion: bool,
) -> bool {
    use_ambient_occlusion && light_emission == 0 && model_ambient_occlusion
}

/// `AdjacencyInfo.doNonCubicWeight` (`gfv$a.h`): true for all six faces, so
/// every direction runs the `shape` blend when `BitSet.get(1)` is set.
pub const DO_NON_CUBIC_WEIGHT: [bool; 6] = [true; 6];

/// `AmbientOcclusionFace`'s `SizeInfo` weight pairs, indexed
/// `[direction][corner][pair]`: the eight entries are the twelve-entry `shape`
/// array indices whose pairwise products are the four corner weights, in the
/// corner order of [`face_corners`].
///
/// Extracted from the pinned 1.21.1 client jar (`gfv$a.i/j/k/l`); the oracle
/// compares every entry against the jar on each run.
pub const SHAPE_WEIGHT_INDICES: [[[u8; 8]; 4]; 6] = [
    // DOWN
    [
        [10, 3, 10, 9, 4, 9, 4, 3],
        [10, 2, 10, 8, 4, 8, 4, 2],
        [11, 2, 11, 8, 5, 8, 5, 2],
        [11, 3, 11, 9, 5, 9, 5, 3],
    ],
    // UP
    [
        [5, 3, 5, 9, 11, 9, 11, 3],
        [5, 2, 5, 8, 11, 8, 11, 2],
        [4, 2, 4, 8, 10, 8, 10, 2],
        [4, 3, 4, 9, 10, 9, 10, 3],
    ],
    // NORTH
    [
        [1, 10, 1, 4, 7, 4, 7, 10],
        [1, 11, 1, 5, 7, 5, 7, 11],
        [0, 11, 0, 5, 6, 5, 6, 11],
        [0, 10, 0, 4, 6, 4, 6, 10],
    ],
    // SOUTH
    [
        [1, 10, 7, 10, 7, 4, 1, 4],
        [0, 10, 6, 10, 6, 4, 0, 4],
        [0, 11, 6, 11, 6, 5, 0, 5],
        [1, 11, 7, 11, 7, 5, 1, 5],
    ],
    // WEST
    [
        [1, 3, 1, 9, 7, 9, 7, 3],
        [1, 2, 1, 8, 7, 8, 7, 2],
        [0, 2, 0, 8, 6, 8, 6, 2],
        [0, 3, 0, 9, 6, 9, 6, 3],
    ],
    // EAST
    [
        [6, 3, 6, 9, 0, 9, 0, 3],
        [6, 2, 6, 8, 0, 8, 0, 2],
        [7, 2, 7, 8, 1, 8, 1, 2],
        [7, 3, 7, 9, 1, 9, 1, 3],
    ],
];

/// `AmbientOcclusionFace.calculateShape`'s twelve-entry array for one quad.
///
/// `shape[get3DDataValue(direction)]` is the quad's own bound on that
/// direction's axis (`min` for a negative step, `max` for a positive one) and
/// `shape[.. + 6]` is one minus it, so a `SizeInfo` entry selects either the
/// inset fraction or its complement. Vanilla builds it from the quad vertices,
/// which is why an inset panel only blends along the axes it is inset on.
pub fn quad_shape(positions: &[[f32; 3]; 4]) -> [f32; 12] {
    let mut low = [f32::INFINITY; 3];
    let mut high = [f32::NEG_INFINITY; 3];
    for position in positions {
        for (axis, value) in position.iter().copied().enumerate() {
            low[axis] = low[axis].min(value);
            high[axis] = high[axis].max(value);
        }
    }
    let mut shape = [0.0; 12];
    for direction in Direction::ALL {
        let axis = direction.axis();
        let value = if direction.step() < 0 {
            low[axis]
        } else {
            high[axis]
        };
        // `Direction`'s ordinal is `Direction.get3DDataValue()` for all six
        // members, which is the index `SizeInfo.m` selects.
        shape[direction as usize] = value;
        shape[direction as usize + 6] = 1.0 - value;
    }
    shape
}

/// The four `SizeInfo` weights of one corner: `shape[i] * shape[j]` per pair.
pub fn shape_weights(direction: Direction, corner: usize, shape: &[f32; 12]) -> [f32; 4] {
    let indices = &SHAPE_WEIGHT_INDICES[direction as usize][corner];
    std::array::from_fn(|pair| {
        shape[indices[pair * 2] as usize] * shape[indices[pair * 2 + 1] as usize]
    })
}

/// `AmbientOcclusionFace.blend(IIIIFFFF)`: the weighted light sum per lane,
/// truncated by the `int` cast and masked to the nibble.
pub fn blend_weighted(lights: [Light; 4], weights: [f32; 4]) -> Light {
    let weighted = |lane: [u8; 4]| {
        let total: f32 = (0..4).map(|index| f32::from(lane[index]) * weights[index]).sum();
        (total as i32 & 15) as u8
    };
    Light::new(
        weighted(lights.map(Light::block)),
        weighted(lights.map(Light::sky)),
    )
}

/// One corner after the `shape` blend: an arbitrary brightness in vanilla's
/// domain rather than one of the five [`AO_BRIGHTNESS`] steps.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ShapedCorner {
    pub brightness: f32,
    pub light: Light,
}

/// The `BitSet.get(1) && doNonCubicWeight` branch: blend the four corner
/// results of [`face_corners`] by the quad's [`shape_weights`].
///
/// Vanilla blends the shade-free brightness, so the four corners are recovered
/// through [`ao_brightness`] and re-summed as floats; the weights are not
/// normalized, exactly as `gfv$b` leaves them, which is what keeps a fully
/// inset panel darker than its face rectangle rather than averaging back to it.
pub fn shape_blend(
    corners: [FaceCorner; 4],
    direction: Direction,
    shape: &[f32; 12],
) -> [ShapedCorner; 4] {
    let brightnesses = corners.map(|corner| ao_brightness(corner.shade));
    let lights = corners.map(|corner| corner.light);
    std::array::from_fn(|corner| {
        let weights = shape_weights(direction, corner, shape);
        ShapedCorner {
            brightness: (0..4).map(|index| brightnesses[index] * weights[index]).sum(),
            light: blend_weighted(lights, weights),
        }
    })
}

/// The [`AO_BRIGHTNESS`] step nearest a blended brightness.
///
/// The terrain wire (`Quad::ao`, `BakedTerrainFace::ao`, the packed vertex and
/// the `AO_SHADE` tables in `client-gpu`/`client-app`) carries a five-level
/// index, not a float, so the `shape` blend has to land on a level. This is the
/// only quantization between vanilla's blend and Megu's mesh, it is applied
/// once here, and `client-port` tests pin it.
pub fn quantize_brightness(brightness: f32) -> u8 {
    let mut best = 0u8;
    let mut best_delta = f32::INFINITY;
    for (level, band) in AO_BRIGHTNESS.iter().copied().enumerate() {
        let delta = (band - brightness).abs();
        if delta < best_delta {
            best_delta = delta;
            best = level as u8;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The terrain quad's corner `(u, v)` pairs, in winding order.
    const CORNERS: [(usize, usize); 4] = [(0, 0), (1, 0), (1, 1), (0, 1)];

    fn sample(light: u8, full_cube: bool) -> AoSample {
        AoSample::new(Light(light), full_cube)
    }

    /// One fixture with only corner `(-u, -v)` populated: sides `-u`/`-v`,
    /// diagonal `-u-v` and the centre carry the four inputs under test.
    fn first_corner(
        side_a: AoSample,
        side_b: AoSample,
        diagonal: AoSample,
        centre: AoSample,
    ) -> FaceCorner {
        let samples = FaceSamples {
            sides: [side_a, AoSample::default(), side_b, AoSample::default()],
            diagonals: [
                diagonal,
                AoSample::default(),
                AoSample::default(),
                AoSample::default(),
            ],
            centre,
            diagonal_open: [true; 4],
        };
        face_corners(&samples)[0]
    }

    /// The five-level domain: every mix of full-cube and open samples lands on
    /// `1.0 - 0.2 * occluded`, with `0.2` reachable.
    #[test]
    fn shade_levels_span_the_vanilla_five_step_domain() {
        for (level, brightness) in AO_BRIGHTNESS.iter().copied().enumerate() {
            let expected = 1.0 - 0.2 * level as f32;
            assert!(
                (brightness - expected).abs() < 1.0e-6,
                "{brightness} vs {expected}"
            );
        }
        assert_eq!(AO_BRIGHTNESS[0], SHADE_BRIGHTNESS_OPEN);
        assert_eq!(*AO_BRIGHTNESS.last().unwrap(), SHADE_BRIGHTNESS_FULL_CUBE);
        assert_eq!(ao_brightness(AO_LEVEL_OPEN), 1.0);
        assert_eq!(ao_brightness(AO_LEVEL_CLOSED), 0.2);
        assert_eq!(ao_brightness(200), 0.2);

        // Exhaustive over the four samples' classes: the level is their count,
        // so each of vanilla's five steps is reachable and no mix collapses
        // onto the 0.4 floor.
        for mask in 0..16u8 {
            let corner = first_corner(
                sample(0, mask & 1 != 0),
                sample(0, mask & 2 != 0),
                sample(0, mask & 4 != 0),
                sample(0, mask & 8 != 0),
            );
            let expected = mask.count_ones() as u8;
            assert_eq!(corner.shade, expected, "mask {mask:#06b}");
            let brightness = ao_brightness(corner.shade);
            let formula = 1.0 - 0.2 * f32::from(corner.shade);
            assert!(
                (brightness - formula).abs() < 1.0e-6,
                "{brightness} vs {formula}"
            );
        }
    }

    /// A corner closed on both sides drops its diagonal and lands on the
    /// darkest step, which is what a lit room's inner corners were missing.
    #[test]
    fn closed_corner_reaches_the_darkest_step_through_the_gated_diagonal() {
        let closed_sides = FaceSamples {
            sides: [sample(0x21, true); 4],
            // An open, lit diagonal cell: only the gate can darken the corner.
            diagonals: [sample(0xF0, false); 4],
            centre: sample(0x21, true),
            diagonal_open: [false; 4],
        };
        let corners = face_corners(&closed_sides);
        assert!(
            corners.iter().all(|corner| corner.shade == AO_LEVEL_CLOSED),
            "both sides closed must reach 0.2: {corners:?}"
        );
        // The gated corner reads side `-u` (0x21) for all four terms.
        assert!(corners.iter().all(|corner| corner.light == Light(0x21)));

        let open_diagonal = FaceSamples {
            diagonal_open: [true; 4],
            ..closed_sides
        };
        let corners = face_corners(&open_diagonal);
        assert!(
            corners
                .iter()
                .all(|corner| corner.shade == AO_LEVEL_CLOSED - 1),
            "an open diagonal lifts the closed corner one step: {corners:?}"
        );
        // block (1 + 1 + 0 + 1) / 4 = 0, sky (2 + 2 + 15 + 2) / 4 = 5.
        assert!(corners
            .iter()
            .all(|corner| corner.light == Light::new(0, 5)));
    }

    /// `blend` substitutes the centre for a zero sample and truncates.
    #[test]
    fn blend_substitutes_zeros_and_truncates() {
        let centre = Light::new(7, 9);
        // Zero samples read the centre, so an unlit neighbour cannot drag the
        // average below the face's own light.
        assert_eq!(
            blend(Light(0), Light(0), Light(0), centre),
            Light::new(7, 9)
        );
        // Truncating, not round-half-up: 15 + 14 + 13 + 12 = 54, 54 >> 2 = 13.
        assert_eq!(
            blend(
                Light::new(15, 15),
                Light::new(14, 14),
                Light::new(13, 13),
                Light::new(12, 12)
            ),
            Light::new(13, 13)
        );
        // Two of one is zero truncating; a `+ 2` round would have made it one.
        assert_eq!(
            blend(
                Light::new(2, 2),
                Light::new(0, 0),
                Light::new(0, 0),
                Light::new(0, 0)
            ),
            Light::new(0, 0)
        );
        // The lanes average independently, and a zero sample reads the
        // centre's whole nibble pair: block 12/4/0/0 -> 4, sky 0/0/15/15 -> 7.
        assert_eq!(
            blend(
                Light::new(12, 0),
                Light::new(4, 0),
                Light(0),
                Light::new(0, 15)
            ),
            Light::new(4, 7)
        );
    }

    /// A corner whose four samples differ keeps four distinct lights and shades.
    #[test]
    fn corners_read_their_own_side_diagonal_and_centre_samples() {
        let samples = FaceSamples {
            sides: [
                sample(Light::new(10, 15).0, false),
                sample(Light::new(2, 14).0, true),
                sample(Light::new(3, 13).0, false),
                sample(Light::new(4, 12).0, true),
            ],
            diagonals: [
                sample(Light::new(5, 11).0, true),
                sample(Light::new(6, 10).0, false),
                sample(Light::new(7, 9).0, true),
                sample(Light::new(8, 8).0, false),
            ],
            centre: sample(Light::new(9, 7).0, true),
            diagonal_open: [true; 4],
        };
        let corners = face_corners(&samples);
        // block (10 + 3 + 5 + 9) / 4 = 6, sky (15 + 13 + 11 + 7) / 4 = 11.
        assert_eq!(corners[0].light, Light::new(6, 11));
        assert_eq!(corners[0].shade, AO_LEVEL_OPEN + 2);
        // block (2 + 3 + 6 + 9) / 4 = 5, sky (14 + 13 + 10 + 7) / 4 = 11.
        assert_eq!(corners[1].light, Light::new(5, 11));
        // block (2 + 4 + 7 + 9) / 4 = 5, sky (14 + 12 + 9 + 7) / 4 = 10.
        assert_eq!(corners[2].light, Light::new(5, 10));
        assert_eq!(corners[2].shade, AO_LEVEL_CLOSED);
        // block (10 + 4 + 8 + 9) / 4 = 7, sky (15 + 12 + 8 + 7) / 4 = 10.
        assert_eq!(corners[3].light, Light::new(7, 10));
        let lights: std::collections::BTreeSet<u8> =
            corners.iter().map(|corner| corner.light.0).collect();
        assert_eq!(lights.len(), 4, "four distinct corner lights: {lights:?}");
        let shades: Vec<u8> = corners.iter().map(|corner| corner.shade).collect();
        assert_eq!(shades, [2, 2, 4, 2]);
    }

    /// The gate predicate and the brightness predicate are independent, which
    /// is what keeps glass from being treated as an opaque corner occluder.
    #[test]
    fn gate_and_brightness_predicates_stay_independent() {
        // Glass is collision-full (so `getShadeBrightness` is 0.2) but not
        // view blocking, so it can never close a diagonal gate.
        let glass = AoCell {
            light: Light(0xF0),
            collision_full: true,
            view_blocking: false,
            light_block: 0,
        };
        assert!(glass.gate());
        assert_eq!(glass.sample().shade(), 1);

        let stone = AoCell::opaque(Light(0xF0));
        assert!(!stone.gate());
        assert_eq!(stone.sample().shade(), 1);

        // `gate_open` is the join of both halves: neither alone closes it.
        assert!(gate_open(false, 15), "light blocking alone is not the gate");
        assert!(gate_open(true, 0), "view blocking alone is not the gate");
        assert!(!gate_open(true, 15));

        // `face_samples` derives each diagonal's gate from the cells one step
        // beyond its two sides, not from the sides themselves.
        let boxed = face_samples(
            [glass, AoCell::open(Light(0)), glass, AoCell::open(Light(0))],
            [AoCell::open(Light(0)); 4],
            [glass; 4],
            AoCell::open(Light(0)),
        );
        assert_eq!(boxed.diagonal_open, [true; 4]);
        let sealed = face_samples(
            [stone; 4],
            [stone; 4],
            [stone; 4],
            AoCell::open(Light(0)),
        );
        assert_eq!(sealed.diagonal_open, [false; 4]);
        // A side that is itself view blocking does not close the gate: only the
        // cells beyond the sides can.
        let side_only = face_samples(
            [stone; 4],
            [stone; 4],
            [AoCell::open(Light(0)); 4],
            AoCell::open(Light(0)),
        );
        assert_eq!(side_only.diagonal_open, [true; 4]);
        // One closed gate of a pair still opens that diagonal (`open[a] ||
        // open[b]`), and the pair comes from the corner that reads it: here
        // sides 0 and 3 are both gated, which closes only diagonal 3.
        let mut gates = [AoCell::open(Light(0)); 4];
        gates[0] = stone;
        gates[3] = stone;
        let half = face_samples(
            [stone; 4],
            [stone; 4],
            gates,
            AoCell::open(Light(0)),
        );
        assert_eq!(half.diagonal_open, [true, true, true, false]);
    }

    /// `Minecraft.useAmbientOcclusion() && getLightEmission() == 0 &&
    /// model.useAmbientOcclusion()`.
    #[test]
    fn ao_enabled_rejects_emissive_blocks() {
        let mut enabled = 0;
        for global in [false, true] {
            for emission in [0u8, 1, 14, 15] {
                for model in [false, true] {
                    let expected = global && emission == 0 && model;
                    assert_eq!(ao_enabled(global, emission, model), expected);
                    enabled += usize::from(expected);
                }
            }
        }
        assert_eq!(enabled, 1, "only a non-emissive, AO-enabled model gets AO");
        // The emissive half alone disables AO whatever the two flags say.
        for global in [false, true] {
            for model in [false, true] {
                assert!(!ao_enabled(global, 15, model));
            }
        }
        assert!(ao_enabled(true, 0, true));
        assert!(!ao_enabled(false, 0, true));
    }

    /// Every corner of a full face rectangle selects exactly one source corner:
    /// the `shape` blend is the identity there, so greedy cubes are untouched.
    #[test]
    fn full_face_shape_weights_are_a_permutation() {
        for direction in Direction::ALL {
            let axis = direction.axis();
            let (u_axis, v_axis) = direction.tangents();
            let plane = if direction.step() < 0 { 0.0 } else { 1.0 };
            let full = CORNERS.map(|(cu, cv)| {
                let mut p = [0.0f32; 3];
                p[axis] = plane;
                p[u_axis] = cu as f32;
                p[v_axis] = cv as f32;
                p
            });
            let shape = quad_shape(&full);
            let mut row_sums = [0.0f32; 4];
            let mut column_sums = [0.0f32; 4];
            for (corner, row_sum) in row_sums.iter_mut().enumerate() {
                let weights = shape_weights(direction, corner, &shape);
                for pair in 0..4 {
                    *row_sum += weights[pair];
                    column_sums[pair] += weights[pair];
                }
                assert!(
                    weights.iter().all(|weight| *weight == 0.0 || *weight == 1.0),
                    "{direction:?} corner {corner} must select one source corner: {weights:?}"
                );
                assert_eq!(weights.iter().filter(|weight| **weight == 1.0).count(), 1);
            }
            for sum in row_sums.iter().chain(column_sums.iter()) {
                assert!((sum - 1.0).abs() < 1.0e-6, "{direction:?} {row_sums:?}");
            }
        }
    }

    /// An inset panel blends the corners it sits between instead of snapping to
    /// the corner containing its origin.
    #[test]
    fn inset_panel_blends_between_corners() {
        // UP face, inset to x in 0.25..0.75 and spanning z fully.
        let panel = [
            [0.25, 1.0, 0.0],
            [0.75, 1.0, 0.0],
            [0.75, 1.0, 1.0],
            [0.25, 1.0, 1.0],
        ];
        let shape = quad_shape(&panel);
        let weights = shape_weights(Direction::Up, 0, &shape);
        // 0.75 of corner 0 and 0.25 of corner 3 — the x inset weights.
        assert_eq!(weights, [0.75, 0.0, 0.0, 0.25]);

        let corners = [
            FaceCorner {
                light: Light::new(15, 15),
                shade: AO_LEVEL_OPEN,
            },
            FaceCorner {
                light: Light::new(10, 10),
                shade: 1,
            },
            FaceCorner {
                light: Light::new(5, 5),
                shade: 2,
            },
            FaceCorner {
                light: Light::new(0, 0),
                shade: AO_LEVEL_CLOSED,
            },
        ];
        let blended = shape_blend(corners, Direction::Up, &shape);
        // 0.75 * 1.0 + 0.25 * 0.2 = 0.8, between the two corner values.
        assert!((blended[0].brightness - 0.8).abs() < 1.0e-6, "{blended:?}");
        // Lights blend by the same weights and truncate: 0.75*15 = 11.
        assert_eq!(blended[0].light, Light::new(11, 11));
        // Vanilla's snap would have said the origin corner's 1.0 here.
        assert!(blended[0].brightness < ao_brightness(AO_LEVEL_OPEN));
    }

    /// The five-level wire carries the blend's nearest level, and only that.
    #[test]
    fn blended_brightness_quantizes_onto_the_five_levels() {
        for (level, band) in AO_BRIGHTNESS.iter().copied().enumerate() {
            assert_eq!(quantize_brightness(band), level as u8);
        }
        assert_eq!(quantize_brightness(0.95), 0, "0.95 is nearest 1.0");
        assert_eq!(quantize_brightness(0.85), 1, "0.85 is nearest 0.8");
        assert_eq!(quantize_brightness(0.65), 2, "0.65 is nearest 0.6");
        assert_eq!(quantize_brightness(0.45), 3, "0.45 is nearest 0.4");
        assert_eq!(quantize_brightness(0.25), 4, "0.25 is nearest 0.2");
        assert_eq!(quantize_brightness(0.1), 4, "below the floor clamps to 0.2");
        assert_eq!(quantize_brightness(1.5), 0);
    }

    /// The `doNonCubicWeight` flag is on for all six faces.
    #[test]
    fn every_face_runs_the_shape_blend() {
        assert_eq!(DO_NON_CUBIC_WEIGHT, [true; 6]);
        // Every `SizeInfo` index addresses the twelve-entry shape array.
        for face_weights in &SHAPE_WEIGHT_INDICES {
            for corner_weights in face_weights {
                for &index in corner_weights {
                    assert!(usize::from(index) < 12);
                }
            }
        }
    }

    /// The block-class test behind `getShadeBrightness`.
    #[test]
    fn full_cube_class_matches_the_collision_shape_rule() {
        assert!(!is_full_cube(Block::AIR));
        assert!(is_full_cube(Block::opaque_cube(1)));
        let cutout_cube = Block {
            flags: CUTOUT,
            occlusion: crate::ALL_FACES,
            ..Block::AIR
        };
        assert!(is_full_cube(cutout_cube), "glass is a full collision cube");
        let slab = Block::opaque_cube(2).with_shape(BlockShape::SlabBottom);
        assert!(!is_full_cube(slab));
        let water = Block {
            flags: TRANSLUCENT,
            fluid_kind: 1,
            ..Block::AIR
        };
        assert!(!is_full_cube(water), "a pure fluid has no collision shape");
        let waterlogged = Block {
            flags: OPAQUE | WATERLOGGED,
            ..Block::opaque_cube(3)
        };
        assert!(is_full_cube(waterlogged));
    }
}
