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
//! Not ported: `gfv$b`'s `shape`-weighted branch, which blends the four
//! candidate corner values by how far a vertex is inset from the face
//! rectangle (`BitSet.get(1)` + `AmbientVertexRemap.h`). Inset quads here take
//! the value of the corner they belong to, so a fence post or torch panel
//! keeps snapped rather than faded corner contrast.

use crate::section::{
    Block, BlockShape, Light, CUTOUT, NO_FLUID, OPAQUE, TRANSLUCENT, WATERLOGGED,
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

#[cfg(test)]
mod tests {
    use super::*;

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
