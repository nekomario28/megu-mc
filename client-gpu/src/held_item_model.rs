// SPDX-License-Identifier: LGPL-3.0-or-later
//! Held-item model selection and `firstperson_*` `display` transforms.
//!
//! The first-person hand pass draws one cuboid per block-shaped held item, and
//! a sprite slab plus its silhouette strips for a generated one. Which shape,
//! and where vanilla puts it, both come from the item's model JSON: the
//! `parent` chain decides whether the held thing is a block-shaped (element)
//! model or a flat generated sprite, and `display.firstperson_righthand` /
//! `display.firstperson_lefthand` place it around the arm origin.
//!
//! Evidence: 1.21.1 client JAR, official names from the ProGuard mappings
//! (`javap -p -c -constants` of the obfuscated classes).
//!
//! - `ggh` = `ItemTransform`. `ggh.a(boolean leftHand, PoseStack)` is `apply`:
//!   `if (this == NO_TRANSFORM) return;`, then, with `f = leftHand ? -1 : 1`,
//!   `poseStack.translate(f * translation.x, translation.y, translation.z)`,
//!   `poseStack.mulPose(new Quaternionf().rotationXYZ(rotation.x * 0.017453292F,
//!   rotation.y * f * 0.017453292F, rotation.z * f * 0.017453292F))`, then
//!   `poseStack.scale(scale.x, scale.y, scale.z)`. A JOML `rotationXYZ` is
//!   `Rx * Ry * Rz`, so the rotations compose in that order.
//! - `ggh$a` = `ItemTransform.Deserializer`: `rotation`, `translation` and
//!   `scale` are exactly three-element arrays, defaulting to `(0,0,0)`,
//!   `(0,0,0)` and `(1,1,1)`. The translation is multiplied by `0.0625F` — the
//!   JSON unit is 1/16 block — and clamped to `±ggh$a.a = ±5.0F`; the scale is
//!   clamped to `±ggh$a.b = ±4.0F`; the rotation stays in degrees until `apply`.
//! - `ggi` = `ItemTransforms`: eight `display` contexts, and `getTransform`
//!   answers `ggh.a` (`NO_TRANSFORM`) for every context the model does not set.
//! - `glh` = `ItemRenderer.renderStatic`: `pushPose()`,
//!   `getTransforms().getTransform(context).apply(leftHand, poseStack)`,
//!   `translate(-0.5F, -0.5F, -0.5F)`, then the model quads. Element
//!   coordinates are therefore `0..16` pixels of a block whose centre vanilla
//!   moves to the pose origin.
//! - `gge` = `ItemModelGenerator`. `generateBlockModel` rewrites a generated
//!   item from its sprite: `processFrames` emits the full-size slab
//!   `(0,0,7.5F)`-`(16,16,8.5F)` with only its `south` and `north` faces, then
//!   `createSideElements` appends one quad per opaque sprite span. The slab
//!   therefore has no side faces at all — the silhouette strips are the sides,
//!   and a single closed cuboid stretches a whole sprite edge across the
//!   1/16-thick lip instead.
//! - `gge.b`/`gge.c` are `MIN_Z = 7.5F`/`MAX_Z = 8.5F`, the slab's `Z` band.
//! - `gge.a(gqf)` = `getSpans`: for every frame from
//!   `SpriteContents.getUniqueFrames()` (`gqf.d()`) it scans rows then columns
//!   and, per texel, `checkTransition` (`gge.a(gge$b,List,gqf,int,int,int,int,
//!   int,boolean)`) for `UP`, `DOWN`, `LEFT`, `RIGHT` in that order. A
//!   transition fires when the texel is opaque and its `SpanFacing` neighbour
//!   (`xOffset`/`yOffset`) is not; `createOrExpandSpan`
//!   (`gge.a(List,gge$b,int,int)`) then extends the span with the same facing
//!   and anchor, where the anchor is `y` for the horizontal facings (`UP`,
//!   `DOWN`) and `x` for the vertical ones.
//! - `gqf.a(int,int,int)` = `SpriteContents.isTransparent(frame, x, y)`:
//!   out-of-bounds counts as transparent, and the texel is transparent only
//!   when its alpha byte is exactly `0`.
//! - `gge.a(gqf,String,int)` = `createSideElements`: `t = 16/width`,
//!   `u = 16/height`; `x` is scaled by `t`, `y` by `u` and then negated as
//!   `16 - y` (model `y` grows up, sprite rows grow down), and both UV axes
//!   are scaled the same way. The per-facing `from`/`to` and face UV are
//!   reproduced in [`Span::element`], including vanilla's inverted `from.y >
//!   to.y` for the vertical spans, which this module stores ordered.
//! - `gge.a` is the `LAYERS` list `layer0`..`layer4`, and `generateBlockModel`
//!   stops at the first layer the model does not name. This module reads
//!   `layer0` only, which is every item whose icon is a single sprite; a
//!   layered item keeps the layer0 silhouette and its other layers stay
//!   undrawn, as they already were.
//!
//! [`side_elements_for_sprite`] scans one frame rather than
//! `getUniqueFrames()`' full set: the pass uploads a single static sprite, so
//! strips for frames nothing can select would only overlap the ones it draws.
//!
//! Model text is read from the user's own client JAR; nothing Mojang owns is
//! shipped here, and every failure path answers `None` so the pass can fall
//! back to its documented missing-asset geometry.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use megu_core::json::{parse_json_with_limits, JsonLimits, JsonValue};

use crate::live_session::SessionPaths;
use crate::vanilla_bootstrap::{
    is_valid_jar_candidate, local_vanilla_jar_candidates, MEGU_VANILLA_JAR_ENV,
};
use crate::vanilla_jar::{check_png_budget, decode_asset_png, AssetLayer};

/// One model coordinate unit is 1/16 of a block.
pub const MODEL_UNITS_PER_BLOCK: f32 = 16.0;

/// `ItemTransform.Deserializer` clamps `translation` to `±5.0F` blocks.
const MAX_TRANSLATION_BLOCKS: f32 = 5.0;

/// `ItemTransform.Deserializer` clamps `scale` to `±4.0F`.
const MAX_SCALE: f32 = 4.0;

/// `ItemModelGenerator`'s flat-quad `Z` band (`gge.b`..`gge.c`).
const FLAT_MODEL_MIN_Z: f32 = 7.5;
const FLAT_MODEL_MAX_Z: f32 = 8.5;

/// `BlockElement` coordinate range vanilla accepts.
const MIN_MODEL_COORD: f32 = -16.0;
const MAX_MODEL_COORD: f32 = 32.0;

/// `parent` links followed before the chain is treated as a cycle.
const MAX_PARENT_DEPTH: usize = 32;

/// `overrides` hops followed from one item model before the chain is treated as
/// a cycle (`bow` → `bow_pulling_2` → …).
const MAX_OVERRIDE_DEPTH: usize = 4;

/// The model `ItemRenderer` treats as "this item is drawn by a
/// `BlockEntityWithoutLevelRenderer`", as written in the JAR's model JSON.
const BUILTIN_ENTITY_MODEL: &str = "minecraft:builtin/entity";

/// `textures` entries read from one model file. Vanilla items use `layer0`
/// and at most a handful of named slots.
const MAX_TEXTURE_ENTRIES: usize = 16;

/// `elements` entries read from one model file.
///
/// Vanilla has no cap; a hostile model with thousands of boxes would blow the
/// hand pass's fixed vertex budget, so the read stops at the same order of
/// magnitude the pass can draw.
const MAX_ELEMENTS: usize = 128;

/// `overrides` entries read from one model file.
///
/// The largest vanilla table is the trim set (ten entries); a mod's
/// `custom_model_data` list can be longer, and only the matching entries
/// matter, so the bound stays well above the observed maximum.
const MAX_OVERRIDES: usize = 512;

/// `#name` texture references followed before the slot is treated as a cycle.
const MAX_TEXTURE_REF_DEPTH: usize = 8;

/// Largest single model JSON read from the JAR.
const MAX_MODEL_BYTES: usize = 256 * 1024;

/// Largest sprite PNG read from the JAR before decoding.
const MAX_SPRITE_BYTES: usize = 1024 * 1024;

/// Widest or tallest sprite the silhouette scan accepts. Vanilla item sprites
/// are 16 or 32 texels wide; the cap keeps a hostile or modded sheet from
/// turning the scan into an unbounded walk.
const MAX_SPRITE_DIM: u32 = 64;

/// Most silhouette strips one generated model may carry.
///
/// Vanilla emits one element per `getSpans` span, so a noisy sprite produces
/// hundreds. The pass has a fixed vertex budget, and the strips only fill a
/// 1/16-thick lip, so the scan stops at this many and the pass draws what it
/// was given.
pub const MAX_SIDE_ELEMENTS: usize = 32;

const JSON_LIMITS: JsonLimits = JsonLimits {
    max_depth: 32,
    max_nodes: 20_000,
    max_bytes: MAX_MODEL_BYTES,
};

/// Smallest half extent the pass draws, so a model stored as a zero-thickness
/// plane still produces a visible cuboid instead of a degenerate one.
const MIN_HALF_EXTENT: f32 = 1.0 / 32.0;

/// Vanilla `ItemTransform`: one `display` entry, in the units `apply` reads.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ItemDisplayTransform {
    /// `rotation`, in degrees; `apply` converts them per axis.
    pub rotation_degrees: [f32; 3],
    /// `translation`, in blocks (the JSON unit is 1/16 block).
    pub translation_blocks: [f32; 3],
    /// `scale`.
    pub scale: [f32; 3],
}

/// The values vanilla `ItemTransform.apply` feeds the pose stack for one hand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ItemDisplayPose {
    /// `poseStack.translate` argument, in blocks.
    pub translation_blocks: [f32; 3],
    /// `rotationXYZ` angles, in radians.
    pub rotation_radians: [f32; 3],
    /// `poseStack.scale` argument.
    pub scale: [f32; 3],
}

impl ItemDisplayTransform {
    /// `ItemTransform.NO_TRANSFORM`, i.e. the value every unset context gets.
    pub const IDENTITY: Self = Self {
        rotation_degrees: [0.0; 3],
        translation_blocks: [0.0; 3],
        scale: [1.0; 3],
    };

    /// Parse one `display` entry with `ItemTransform.Deserializer`'s rules.
    ///
    /// Returns `None` when a present field is not three finite numbers, which
    /// vanilla treats as a broken model rather than a defaulted one.
    pub fn from_json(value: &JsonValue) -> Option<Self> {
        let rotation = vector3(value, "rotation", [0.0; 3])?;
        let translation = clamp_scaled(
            vector3(value, "translation", [0.0; 3])?,
            1.0 / MODEL_UNITS_PER_BLOCK,
            MAX_TRANSLATION_BLOCKS,
        );
        let scale = clamp_scaled(vector3(value, "scale", [1.0; 3])?, 1.0, MAX_SCALE);
        Some(Self {
            rotation_degrees: rotation,
            translation_blocks: translation,
            scale,
        })
    }

    /// `true` when the entry leaves the pose stack untouched.
    pub fn is_identity(&self) -> bool {
        *self == Self::IDENTITY
    }

    /// Vanilla `ItemTransform.apply`'s values for one hand.
    ///
    /// Vanilla compares against `NO_TRANSFORM` by identity; the numeric form is
    /// the same transform, and callers skip an identity entry instead of
    /// pushing five no-ops. The left hand negates `translation.x`,
    /// `rotation.y` and `rotation.z` — and only those three.
    pub fn for_hand(&self, left_hand: bool) -> ItemDisplayPose {
        let sign = if left_hand { -1.0 } else { 1.0 };
        ItemDisplayPose {
            translation_blocks: [
                sign * self.translation_blocks[0],
                self.translation_blocks[1],
                self.translation_blocks[2],
            ],
            rotation_radians: [
                self.rotation_degrees[0].to_radians(),
                (sign * self.rotation_degrees[1]).to_radians(),
                (sign * self.rotation_degrees[2]).to_radians(),
            ],
            scale: self.scale,
        }
    }
}

/// How vanilla draws the resolved model: element geometry or a flat sprite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldModelKind {
    /// The resolved chain supplies `elements`, so the held thing is block
    /// shaped (`block/cube` and friends).
    Solid,
    /// No `elements` anywhere in the chain: `item/generated` draws the sprite
    /// as a 1/16-thick plane.
    Flat,
}

/// Cuboid extents of a resolved model, in block space and already centred the
/// way vanilla's `translate(-0.5, -0.5, -0.5)` centres them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeldModelBox {
    /// Cuboid centre relative to the pose origin, in blocks.
    pub center: [f32; 3],
    /// Cuboid half extents, in blocks.
    pub half_extents: [f32; 3],
}

/// Which face of the generated item one silhouette strip is drawn on.
///
/// This is `SpanFacing.getDirection`, which is *not* the sprite edge the span
/// marks: vanilla maps `LEFT` to `Direction.EAST` and `RIGHT` to
/// `Direction.WEST`, so a left or right edge's quad faces into the sprite's
/// opaque region instead of out of it. The names are kept as vanilla has them
/// so the pass can shade by direction without guessing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldSideFace {
    /// `SpanFacing.UP` -> `Direction.UP`; the strip is a top edge.
    Up,
    /// `SpanFacing.DOWN` -> `Direction.DOWN`; the strip is a bottom edge.
    Down,
    /// `SpanFacing.LEFT` -> `Direction.EAST`; the strip is a left edge.
    East,
    /// `SpanFacing.RIGHT` -> `Direction.WEST`; the strip is a right edge.
    West,
}

/// One `ItemModelGenerator.createSideElements` element: a single quad on a
/// silhouette edge of the item's `layer0` sprite.
///
/// Vanilla hands these to `BlockElement` as zero-thickness boxes whose one
/// face is the strip; a renderer that draws the quad directly gets the same
/// surface without the degenerate volume.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeldSideElement {
    /// Face the quad is built for.
    pub face: HeldSideFace,
    /// Quad bounds in model units (`0..16` per block, `y` growing up), per
    /// axis ordered. The strip is degenerate in `y` for `Up`/`Down` and in
    /// `x` for `East`/`West`, so that bound has `min == max`.
    pub min: [f32; 3],
    /// Quad bound, see [`Self::min`].
    pub max: [f32; 3],
    /// Sprite-local UV rect, `[u0, v0, u1, v1]` in `0..1` with `v` running
    /// down the sprite.
    pub uv: [f32; 4],
}

/// Vanilla `Direction`, in the order `BlockFace` iterates and
/// `elements[].faces` is keyed by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldFaceDirection {
    Down,
    Up,
    North,
    South,
    West,
    East,
}

impl HeldFaceDirection {
    /// Declaration order (`Direction.values()`): `DOWN, UP, NORTH, SOUTH,
    /// WEST, EAST`.
    pub const ALL: [Self; 6] = [
        Self::Down,
        Self::Up,
        Self::North,
        Self::South,
        Self::West,
        Self::East,
    ];

    /// The JSON key this direction is written with.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Down => "down",
            Self::Up => "up",
            Self::North => "north",
            Self::South => "south",
            Self::West => "west",
            Self::East => "east",
        }
    }

    /// Parse the JSON key.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|face| face.as_str() == name)
    }

    /// The outward face normal in model space (`y` up, `0..16` per block).
    pub const fn normal(self) -> [f32; 3] {
        match self {
            Self::Down => [0.0, -1.0, 0.0],
            Self::Up => [0.0, 1.0, 0.0],
            Self::North => [0.0, 0.0, -1.0],
            Self::South => [0.0, 0.0, 1.0],
            Self::West => [-1.0, 0.0, 0.0],
            Self::East => [1.0, 0.0, 0.0],
        }
    }

    /// `Direction.Axis` of the normal (`BlockElementRotation`'s axis letters).
    pub const fn axis(self) -> HeldAxis {
        match self {
            Self::Down | Self::Up => HeldAxis::Y,
            Self::North | Self::South => HeldAxis::Z,
            Self::West | Self::East => HeldAxis::X,
        }
    }
}

/// `Direction.Axis`, the rotation axes `BlockElementRotation` names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldAxis {
    X,
    Y,
    Z,
}

impl HeldAxis {
    /// Parse the JSON key (`"x"`, `"y"`, `"z"`).
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "x" => Some(Self::X),
            "y" => Some(Self::Y),
            "z" => Some(Self::Z),
            _ => None,
        }
    }
}

/// `BlockElementRotation`: an element rotated about `origin` on `axis`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeldElementRotation {
    /// Rotation centre, in `0..16` model units.
    pub origin: [f32; 3],
    /// Axis to rotate about.
    pub axis: HeldAxis,
    /// Angle in degrees.
    pub angle_degrees: f32,
    /// `rescale`: scale the element back to its unrotated extent.
    pub rescale: bool,
}

/// One `elements[].faces.<direction>` quad.
#[derive(Clone, Debug, PartialEq)]
pub struct HeldElementFace {
    /// Which face of the box the quad is.
    pub direction: HeldFaceDirection,
    /// Sprite the quad samples, namespace-qualified and resolved through the
    /// model's `textures` map; empty when the slot does not resolve.
    pub texture: String,
    /// `uv` rect in texture pixels (`0..16`), `[u0, v0, u1, v1]`.
    pub uv: [f32; 4],
    /// `tintindex`, when the face is tinted.
    pub tint_index: Option<u32>,
    /// `cullface`, which the held-item pass does not cull against (there is no
    /// world occlusion in the hand) but which the icon path may read.
    pub cullface: Option<HeldFaceDirection>,
    /// `rotation` of the UV rect, in quarter turns (`0..3`).
    pub uv_rotation: u8,
}

/// One `elements[]` box of a block model.
#[derive(Clone, Debug, PartialEq)]
pub struct HeldElement {
    /// `from`, in `0..16` model units.
    pub from: [f32; 3],
    /// `to`, in `0..16` model units.
    pub to: [f32; 3],
    /// `rotation`, when the element is rotated.
    pub rotation: Option<HeldElementRotation>,
    /// `shade`: `false` disables the light mix on this element's quads.
    pub shade: bool,
    /// The element's faces, in [`HeldFaceDirection::ALL`] order.
    pub faces: Vec<HeldElementFace>,
}

/// One `overrides[]` entry: the model a matching predicate selects.
#[derive(Clone, Debug, PartialEq)]
pub struct HeldModelOverride {
    /// Namespace-qualified model id the entry selects.
    pub model: String,
    /// `predicate` map; every entry must reach its threshold for the entry to
    /// match. Empty for `custom_model_data`-style entries that vanilla treats
    /// as always matching.
    pub predicates: BTreeMap<String, f32>,
}

/// Vanilla `ItemOverrides.resolve`'s selection rule.
///
/// The jar writes each `overrides` list with ascending thresholds, and vanilla
/// keeps the **last** entry every predicate admits, i.e. the highest threshold
/// that the stack reaches. A predicate the caller cannot answer (`None`)
/// disqualifies the entry rather than being treated as zero, because a
/// four-way `pulling` curve would otherwise snap to its first frame.
pub fn select_override(
    overrides: &[HeldModelOverride],
    value_of: impl Fn(&str) -> Option<f32>,
) -> Option<&HeldModelOverride> {
    let mut selected = None;
    for entry in overrides {
        let mut matches = true;
        for (predicate, threshold) in &entry.predicates {
            match value_of(predicate) {
                Some(value) if value >= *threshold => {}
                Some(_) => {
                    matches = false;
                    break;
                }
                None => {
                    matches = false;
                    break;
                }
            }
        }
        if matches {
            selected = Some(entry);
        }
    }
    selected
}

/// One held item's model data, resolved through its `parent` chain.
#[derive(Clone, Debug, PartialEq)]
pub struct HeldItemModel {
    /// Element model or generated sprite.
    pub kind: HeldModelKind,
    /// Cuboid the pass draws for it.
    pub model_box: HeldModelBox,
    /// The model's real `elements` boxes, in `0..16` model units.
    ///
    /// Vanilla draws these quads verbatim (`glh` = `ItemRenderer.render`
    /// offsets 364-376), one per element face, each with its own sprite, UV
    /// rect, normal and `cullface`. Empty for a `item/generated` model, whose
    /// geometry is the sprite slab plus [`Self::side_elements`].
    pub elements: Vec<HeldElement>,
    /// `overrides` of the chain, child entries first.
    ///
    /// Vanilla `ItemOverrides` (`gps`) replaces the model when a predicate
    /// matches — a bow's `pulling` 0/1/2, a crossbow's `charged`/`firework`, a
    /// clock's `time`, `custom_model_data`, and any modded predicate. The JAR
    /// records the table in the item model itself, so an item lane that ignores
    /// it can only ever draw the un-overridden model.
    pub overrides: Vec<HeldModelOverride>,
    /// Silhouette strips `ItemModelGenerator.createSideElements` cuts from the
    /// generated model's `layer0` sprite.
    ///
    /// `None` when no sprite was read, in which case the pass keeps its
    /// documented single-cuboid fallback. `Some(empty)` means the sprite *was*
    /// read and has no opaque span, so the generated item is the bare slab.
    pub side_elements: Option<Vec<HeldSideElement>>,
    /// `display.firstperson_righthand` of the chain, if any ancestor sets it.
    pub firstperson_right: Option<ItemDisplayTransform>,
    /// `display.firstperson_lefthand` of the chain, if any ancestor sets it.
    pub firstperson_left: Option<ItemDisplayTransform>,
    /// `display.thirdperson_righthand` of the chain, if any ancestor sets it.
    pub thirdperson_right: Option<ItemDisplayTransform>,
    /// `display.thirdperson_lefthand` of the chain, if any ancestor sets it.
    pub thirdperson_left: Option<ItemDisplayTransform>,
    /// `display.fixed` of the chain, if any ancestor sets it.
    pub fixed: Option<ItemDisplayTransform>,
    /// The chain reaches `minecraft:builtin/entity`.
    ///
    /// Vanilla marks these models out of band — `ItemRenderer.render` hands
    /// them to `BlockEntityWithoutLevelRenderer.renderByItem` and returns
    /// **before** any foil branch — so an item with this flag never glints,
    /// whatever its components say. The flag comes from the model JSON's
    /// `parent`, which is where the JAR records the fact
    /// (`models/item/shield.json` -> `"parent": "builtin/entity"`).
    pub block_entity_model: bool,
}

impl HeldItemModel {
    /// The cuboid vanilla's `block/cube` describes: a full block.
    pub const SOLID_BOX: HeldModelBox = HeldModelBox {
        center: [0.0; 3],
        half_extents: [0.5, 0.5, 0.5],
    };

    /// The cuboid `ItemModelGenerator` describes for a full 16x16 sprite.
    pub const FLAT_BOX: HeldModelBox = HeldModelBox {
        center: [0.0; 3],
        half_extents: [
            0.5,
            0.5,
            (FLAT_MODEL_MAX_Z - FLAT_MODEL_MIN_Z) / (2.0 * MODEL_UNITS_PER_BLOCK),
        ],
    };

    /// Vanilla `display` lookup for one arm.
    ///
    /// `ItemTransforms.Deserializer` fills a missing `firstperson_lefthand`
    /// from `firstperson_righthand` and leaves the mirroring to
    /// `ItemTransform.apply`, so the right-hand entry is the left-hand answer
    /// whenever the model does not name one.
    pub fn display_for_arm(&self, left_arm: bool) -> Option<ItemDisplayTransform> {
        if left_arm {
            self.firstperson_left.or(self.firstperson_right)
        } else {
            self.firstperson_right
        }
    }

    /// `display.thirdperson_*` of the chain for one hand.
    ///
    /// Same fallback rule as [`Self::display_for_arm`]: vanilla's
    /// `ItemTransforms` deserializer fills a missing lefthand entry from the
    /// righthand one and `ItemTransform.apply` does the mirroring.
    pub fn thirdperson_for_arm(&self, left_arm: bool) -> Option<ItemDisplayTransform> {
        if left_arm {
            self.thirdperson_left.or(self.thirdperson_right)
        } else {
            self.thirdperson_right
        }
    }
}

/// `SpanFacing`, in vanilla's declaration order.
///
/// The neighbour offsets are the constructor arguments: `UP` looks one texel
/// up, `LEFT` one texel left, and so on. `UP`/`DOWN` are the *horizontal*
/// spans — they extend along `x` and are anchored on a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpanFacing {
    Up,
    Down,
    Left,
    Right,
}

impl SpanFacing {
    /// Declaration order, which is the order `getSpans` tests each texel in.
    const ALL: [Self; 4] = [Self::Up, Self::Down, Self::Left, Self::Right];

    /// `SpanFacing.getXOffset`.
    const fn x_offset(self) -> i32 {
        match self {
            Self::Up | Self::Down => 0,
            Self::Left => -1,
            Self::Right => 1,
        }
    }

    /// `SpanFacing.getYOffset`.
    const fn y_offset(self) -> i32 {
        match self {
            Self::Up => -1,
            Self::Down => 1,
            Self::Left | Self::Right => 0,
        }
    }

    /// `SpanFacing.isHorizontal`: the span extends along `x`.
    const fn is_horizontal(self) -> bool {
        matches!(self, Self::Up | Self::Down)
    }

    /// `SpanFacing.getDirection`, in this module's face names.
    const fn face(self) -> HeldSideFace {
        match self {
            Self::Up => HeldSideFace::Up,
            Self::Down => HeldSideFace::Down,
            Self::Left => HeldSideFace::East,
            Self::Right => HeldSideFace::West,
        }
    }
}

/// One `ItemModelGenerator.Span`: a run of opaque texels with one facing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    facing: SpanFacing,
    /// First coordinate along the span, inclusive.
    min: i32,
    /// Last coordinate along the span, inclusive.
    max: i32,
    /// Fixed perpendicular coordinate: the row for a horizontal span, the
    /// column for a vertical one.
    anchor: i32,
}

impl Span {
    /// `Span.expand`: widen the run to cover `pos`.
    fn expand(&mut self, pos: i32) {
        if pos < self.min {
            self.min = pos;
        } else if pos > self.max {
            self.max = pos;
        }
    }

    /// The element `createSideElements` builds from this span.
    ///
    /// Vanilla writes the vertical spans as `from.y = min`, `to.y = max + 1`
    /// and only afterwards turns both into `16 - y`, so their `from` ends up
    /// above their `to`; the same inversion shows up in their face UV, which
    /// vanilla also writes reversed. Both are stored ordered here, which is
    /// the same quad without the degenerate-box bookkeeping.
    ///
    /// The UV rect is sprite-local `0..1`: vanilla builds it in `0..16` model
    /// units (`gga`, `BlockFaceUV`) and normalizes by `16` when it bakes the
    /// quad, which is the form the pass samples with.
    fn element(&self, width: u32, height: u32) -> HeldSideElement {
        let scale_x = MODEL_UNITS_PER_BLOCK / width as f32;
        let scale_y = MODEL_UNITS_PER_BLOCK / height as f32;
        let min = self.min as f32;
        let max = self.max as f32;
        let anchor = self.anchor as f32;
        // Per-facing `from`/`to`, still in texel units and before the negate.
        let (x0, x1, y0, y1) = match self.facing {
            SpanFacing::Up => (min, max + 1.0, anchor, anchor),
            SpanFacing::Down => (min, max + 1.0, anchor + 1.0, anchor + 1.0),
            SpanFacing::Left => (anchor, anchor, min, max + 1.0),
            SpanFacing::Right => (anchor + 1.0, anchor + 1.0, min, max + 1.0),
        };
        // Per-facing face UV, also in texel units.
        let (u0, u1, v0, v1) = match self.facing {
            SpanFacing::Up | SpanFacing::Down => (min, max + 1.0, anchor, anchor + 1.0),
            SpanFacing::Left | SpanFacing::Right => (anchor, anchor + 1.0, min, max + 1.0),
        };
        let (x0, x1) = (x0 * scale_x, x1 * scale_x);
        let (y0, y1) = (
            MODEL_UNITS_PER_BLOCK - y0 * scale_y,
            MODEL_UNITS_PER_BLOCK - y1 * scale_y,
        );
        HeldSideElement {
            face: self.facing.face(),
            min: [x0.min(x1), y0.min(y1), FLAT_MODEL_MIN_Z],
            max: [x0.max(x1), y0.max(y1), FLAT_MODEL_MAX_Z],
            uv: [
                u0 * scale_x / MODEL_UNITS_PER_BLOCK,
                v0 * scale_y / MODEL_UNITS_PER_BLOCK,
                u1 * scale_x / MODEL_UNITS_PER_BLOCK,
                v1 * scale_y / MODEL_UNITS_PER_BLOCK,
            ],
        }
    }
}

/// `ItemModelGenerator.createSideElements` for an already decoded `layer0`
/// sprite: one quad per opaque silhouette span, in vanilla's scan order.
///
/// `width`/`height` are the sprite's *frame* size — `SpriteContents.width()`
/// and `height()`, which for an animated sheet are the frame dimensions, not
/// the stacked sheet. Only the first frame is read here; the animated item
/// models vanilla ships as separate `clock_00`-style textures swap models
/// instead of frames, and per-frame side elements are out of this lane.
///
/// Returns `None` when the sprite cannot be scanned at all (zero or oversized
/// dimensions, or an `rgba` buffer that does not match them), which the caller
/// reports as "no sprite" so the pass keeps its cuboid fallback. A readable
/// sprite with no opaque texel answers `Some(empty)`.
pub fn side_elements_for_sprite(
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Option<Vec<HeldSideElement>> {
    if width == 0 || height == 0 || width > MAX_SPRITE_DIM || height > MAX_SPRITE_DIM {
        return None;
    }
    let pixels = usize::try_from(width).ok()? * usize::try_from(height).ok()?;
    if rgba.len() != pixels.checked_mul(4)? {
        return None;
    }
    let opaque = |x: i32, y: i32| -> bool {
        let (x, y) = (x as usize, y as usize);
        if x >= width as usize || y >= height as usize {
            return false;
        }
        // `SpriteContents.isTransparent` compares the alpha byte with zero.
        rgba[(y * width as usize + x) * 4 + 3] != 0
    };
    let spans = scan_spans(width as i32, height as i32, opaque);
    Some(
        spans
            .iter()
            .map(|span| span.element(width, height))
            .collect(),
    )
}

/// One `layer0` PNG from the JAR, decoded and scanned for silhouette spans.
///
/// The decode is bounded before it allocates: `check_png_budget` reads the
/// header and refuses a sheet larger than [`MAX_SPRITE_DIM`], so a hostile or
/// modded 4096² icon never reaches the decoder.
fn side_elements_from_png(bytes: &[u8]) -> Option<Vec<HeldSideElement>> {
    check_png_budget(bytes, MAX_SPRITE_DIM as usize * MAX_SPRITE_DIM as usize * 4).ok()?;
    let (width, height, rgba) = decode_asset_png(bytes).ok()?;
    side_elements_for_sprite(width, height, &rgba)
}

/// `getSpans` + `checkTransition`, stopping at [`MAX_SIDE_ELEMENTS`].
fn scan_spans(width: i32, height: i32, opaque: impl Fn(i32, i32) -> bool) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let here = opaque(x, y);
            for facing in SpanFacing::ALL {
                if spans.len() >= MAX_SIDE_ELEMENTS {
                    return spans;
                }
                let neighbour = opaque(x + facing.x_offset(), y + facing.y_offset());
                if here && !neighbour {
                    create_or_expand_span(&mut spans, facing, x, y);
                }
            }
        }
    }
    spans
}

/// `createOrExpandSpan`: extend the span with this facing and anchor, or start
/// one at `x`/`y`.
fn create_or_expand_span(spans: &mut Vec<Span>, facing: SpanFacing, x: i32, y: i32) {
    let (anchor, pos) = if facing.is_horizontal() {
        (y, x)
    } else {
        (x, y)
    };
    match spans
        .iter_mut()
        .find(|span| span.facing == facing && span.anchor == anchor)
    {
        Some(span) => span.expand(pos),
        None => spans.push(Span {
            facing,
            min: pos,
            max: pos,
            anchor,
        }),
    }
}

/// The fields of one model JSON file this lane reads.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemModelJson {
    /// `parent`, namespace-qualified as written in the file.
    pub parent: Option<String>,
    /// `elements`, in `0..16` pixels; `None` inherits the parent's elements and
    /// `Some(empty)` replaces them with nothing, per vanilla semantics. Each
    /// element keeps its own `faces` table, so a held `grass_block` draws its
    /// `up`/`north`/`south`/`east`/`west`/`down` quads with their own sprites
    /// and UVs instead of one sprite over a bounding box.
    pub elements: Option<Option<Vec<HeldElement>>>,
    /// `overrides`, in file order (ascending thresholds, as the jar writes
    /// them).
    pub overrides: Vec<HeldModelOverride>,
    /// `textures`, as written: values are sprite ids or `#slot` references.
    ///
    /// `ItemModelGenerator.generateBlockModel` reads `layer0` from the merged
    /// map, so the chain is folded key by key and the child wins.
    pub textures: Option<BTreeMap<String, String>>,
    /// `display.firstperson_righthand`.
    pub firstperson_right: Option<ItemDisplayTransform>,
    /// `display.firstperson_lefthand`.
    pub firstperson_left: Option<ItemDisplayTransform>,
    /// `display.thirdperson_righthand`.
    pub thirdperson_right: Option<ItemDisplayTransform>,
    /// `display.thirdperson_lefthand`.
    pub thirdperson_left: Option<ItemDisplayTransform>,
    /// `display.fixed` — the `ItemDisplayContext.FIXED` entry item frames,
    /// item displays and dropped-item stacks pose with.
    pub fixed: Option<ItemDisplayTransform>,
}

/// Union `from`/`to` bounds of a model's elements, in `0..16` pixel units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ElementBounds {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl ItemModelJson {
    /// Parse the subset of a model file this lane reads.
    ///
    /// A model whose `display` entry is malformed fails as a whole, matching
    /// vanilla's `JsonParseException` on a bad array; a malformed element is
    /// dropped and reported as `Some(empty)` so the chain cannot inherit a
    /// broken parent's geometry.
    pub fn from_json(value: &JsonValue) -> Option<Self> {
        let parent = match value.get("parent") {
            Some(parent) => Some(parent.as_str()?.to_owned()),
            None => None,
        };
        // A non-array `elements` replaces the parent's geometry with nothing
        // instead of inheriting it: vanilla rejects the file, so inheriting
        // would draw a shape the model does not describe.
        let elements = value
            .get("elements")
            .map(|elements| elements.as_array().map(parse_elements));
        let display = value.get("display");
        let context = |key: &str| -> Option<ItemDisplayTransform> {
            match display.and_then(|display| display.get(key)) {
                Some(value) => ItemDisplayTransform::from_json(value),
                None => None,
            }
        };
        Some(Self {
            parent,
            elements,
            overrides: value.get("overrides").map(parse_overrides).unwrap_or_default(),
            textures: value.get("textures").and_then(texture_map),
            firstperson_right: context("firstperson_righthand"),
            firstperson_left: context("firstperson_lefthand"),
            thirdperson_right: context("thirdperson_righthand"),
            thirdperson_left: context("thirdperson_lefthand"),
            fixed: context("fixed"),
        })
    }

    /// Parse model JSON text under this module's limits.
    pub fn from_text(text: &str) -> Option<Self> {
        let value = parse_json_with_limits(text, JSON_LIMITS, true).ok()?;
        Self::from_json(&value)
    }
}

impl ElementBounds {
    /// Union of every element's `from`/`to`.
    fn of(elements: &[HeldElement]) -> Option<Self> {
        let mut bounds: Option<Self> = None;
        for element in elements {
            let (from, to) = (element.from, element.to);
            bounds = Some(match bounds {
                Some(bounds) => Self {
                    min: [
                        bounds.min[0].min(from[0]),
                        bounds.min[1].min(from[1]),
                        bounds.min[2].min(from[2]),
                    ],
                    max: [
                        bounds.max[0].max(to[0]),
                        bounds.max[1].max(to[1]),
                        bounds.max[2].max(to[2]),
                    ],
                },
                None => Self { min: from, max: to },
            });
        }
        bounds
    }

    /// Cuboid extents in block space, after vanilla's `translate(-0.5, ...)`.
    fn model_box(self) -> HeldModelBox {
        let min = self.min.map(|unit| unit / MODEL_UNITS_PER_BLOCK);
        let max = self.max.map(|unit| unit / MODEL_UNITS_PER_BLOCK);
        HeldModelBox {
            center: [
                (min[0] + max[0]) / 2.0 - 0.5,
                (min[1] + max[1]) / 2.0 - 0.5,
                (min[2] + max[2]) / 2.0 - 0.5,
            ],
            half_extents: [
                ((max[0] - min[0]) / 2.0).abs().max(MIN_HALF_EXTENT),
                ((max[1] - min[1]) / 2.0).abs().max(MIN_HALF_EXTENT),
                ((max[2] - min[2]) / 2.0).abs().max(MIN_HALF_EXTENT),
            ],
        }
    }
}

/// Parse one model's `elements` array into box/face entries.
///
/// A malformed element is dropped rather than failing the file: vanilla throws
/// `JsonParseException` on one, and a single bad element in a mod pack must not
/// remove every other box from the model. An element with no usable face is
/// still kept, because its extents bound the model.
fn parse_elements(elements: &[JsonValue]) -> Vec<HeldElement> {
    let mut out = Vec::new();
    for element in elements.iter().take(MAX_ELEMENTS) {
        let (Some(from), Some(to)) = (
            element.get("from").and_then(coordinate),
            element.get("to").and_then(coordinate),
        ) else {
            continue;
        };
        let mut faces = Vec::new();
        if let Some(table) = element.get("faces").and_then(JsonValue::as_object) {
            for (name, face) in table {
                let Some(direction) = HeldFaceDirection::from_name(name) else {
                    continue;
                };
                let Some(texture) = face.get("texture").and_then(JsonValue::as_str) else {
                    continue;
                };
                faces.push(HeldElementFace {
                    direction,
                    texture: texture.to_owned(),
                    // `BlockFaceUV`'s default rect is the whole sprite.
                    uv: face.get("uv").and_then(uv_rect).unwrap_or([0.0, 0.0, 16.0, 16.0]),
                    tint_index: face
                        .get("tintindex")
                        .and_then(JsonValue::as_u64)
                        .and_then(|index| u32::try_from(index).ok()),
                    cullface: face
                        .get("cullface")
                        .and_then(JsonValue::as_str)
                        .and_then(HeldFaceDirection::from_name),
                    uv_rotation: face
                        .get("rotation")
                        .and_then(JsonValue::as_u64)
                        .map_or(0, |rotation| (rotation % 4) as u8),
                });
            }
        }
        // `Direction.values()` order, which is the order a baked model's quads
        // come back in and therefore the order neighbouring faces must be
        // emitted in for a translucent hand pass.
        faces.sort_by_key(|face| {
            HeldFaceDirection::ALL
                .iter()
                .position(|direction| *direction == face.direction)
        });
        out.push(HeldElement {
            from,
            to,
            rotation: element.get("rotation").and_then(parse_element_rotation),
            shade: element
                .get("shade")
                .and_then(JsonValue::as_bool)
                .unwrap_or(true),
            faces,
        });
    }
    out
}

/// `BlockElementRotation`: `origin`, `axis`, `angle`, `rescale`.
fn parse_element_rotation(value: &JsonValue) -> Option<HeldElementRotation> {
    Some(HeldElementRotation {
        origin: coordinate(value.get("origin")?)?,
        axis: HeldAxis::from_name(value.get("axis")?.as_str()?)?,
        // Vanilla only accepts multiples of 22.5°; the clamp keeps a hostile
        // angle from producing a non-finite basis later.
        angle_degrees: finite_f32(value.get("angle")?)?.clamp(-45.0, 45.0),
        rescale: value
            .get("rescale")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false),
    })
}

/// `overrides`: the `{model, predicate}` entries of one model file.
fn parse_overrides(value: &JsonValue) -> Vec<HeldModelOverride> {
    let Some(entries) = value.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.iter().take(MAX_OVERRIDES) {
        let Some(model) = entry.get("model").and_then(JsonValue::as_str) else {
            continue;
        };
        let mut predicates = BTreeMap::new();
        if let Some(table) = entry.get("predicate").and_then(JsonValue::as_object) {
            for (name, threshold) in table {
                if let Some(threshold) = finite_f32(threshold) {
                    predicates.insert(name.clone(), threshold);
                }
            }
        }
        out.push(HeldModelOverride {
            model: qualify(model),
            predicates,
        });
    }
    out
}

/// Four-element `uv` rect in texture pixels.
fn uv_rect(value: &JsonValue) -> Option<[f32; 4]> {
    let values = value.as_array()?;
    if values.len() != 4 {
        return None;
    }
    let mut out = [0.0; 4];
    for (out, value) in out.iter_mut().zip(values) {
        *out = finite_f32(value)?;
    }
    Some(out)
}

/// Walk `model_id`'s `parent` chain and fold it into one [`HeldItemModel`].
///
/// Later links only fill what an earlier one left unset, which is vanilla's
/// `BlockModel(parent, ...)` contract: a child's `elements` replace the
/// parent's wholesale, each `textures` entry is overridden by key
/// (`TextureSlots`), and each `display` context is inherited individually
/// (`ItemTransforms.copyOf`).
///
/// The generated item's silhouette strips are not read here; callers that have
/// the `layer0` sprite use [`resolve_model_with_spans`].
pub fn resolve_model(
    model_id: &str,
    lookup: impl FnMut(&str) -> Option<ItemModelJson>,
) -> Option<HeldItemModel> {
    resolve_model_with_spans(model_id, lookup, |_| None)
}

/// [`resolve_model`] plus the side elements cut from the model's `layer0`
/// sprite.
///
/// `spans` is called at most once, with the namespace-qualified sprite id the
/// chain resolved (`minecraft:item/apple`), and only for a generated model: a
/// block-shaped model has its own elements and vanilla never runs
/// `ItemModelGenerator` on it, so no sprite is requested.
pub fn resolve_model_with_spans(
    model_id: &str,
    mut lookup: impl FnMut(&str) -> Option<ItemModelJson>,
    mut spans: impl FnMut(&str) -> Option<Vec<HeldSideElement>>,
) -> Option<HeldItemModel> {
    let mut elements: Option<Option<Vec<HeldElement>>> = None;
    let mut overrides: Vec<HeldModelOverride> = Vec::new();
    let mut textures: BTreeMap<String, String> = BTreeMap::new();
    let mut firstperson_right = None;
    let mut firstperson_left = None;
    let mut thirdperson_right = None;
    let mut thirdperson_left = None;
    let mut fixed = None;
    let mut block_entity_model = false;
    let mut found = false;
    let mut visited: Vec<String> = Vec::new();
    let mut current = model_id.to_owned();
    for _ in 0..MAX_PARENT_DEPTH {
        if visited.contains(&current) {
            break;
        }
        visited.push(current.clone());
        let Some(model) = lookup(&current) else {
            break;
        };
        found = true;
        if elements.is_none() {
            elements = model.elements;
        }
        // Vanilla `ItemOverrides(BlockModel, parent, list, …)` concatenates the
        // child's entries ahead of the parent's, so the nearest entry wins a
        // tie and the highest matching threshold still selects last.
        overrides.extend(model.overrides);
        if let Some(model_textures) = model.textures {
            for (slot, texture) in model_textures {
                textures.entry(slot).or_insert(texture);
            }
        }
        firstperson_right = firstperson_right.or(model.firstperson_right);
        firstperson_left = firstperson_left.or(model.firstperson_left);
        thirdperson_right = thirdperson_right.or(model.thirdperson_right);
        thirdperson_left = thirdperson_left.or(model.thirdperson_left);
        fixed = fixed.or(model.fixed);
        match model.parent {
            Some(parent) => {
                current = qualify(&parent);
                block_entity_model |= current == BUILTIN_ENTITY_MODEL;
            }
            None => break,
        }
    }
    if !found {
        return None;
    }
    // A present-but-empty `elements` array is not geometry: vanilla replaces the
    // parent's boxes with nothing, which leaves `ItemModelGenerator` to supply
    // the generated item's slab.
    let mut solid_elements = elements
        .flatten()
        .filter(|elements| !elements.is_empty())
        .unwrap_or_default();
    for element in &mut solid_elements {
        for face in &mut element.faces {
            if let Some(slot) = face.texture.strip_prefix('#') {
                face.texture = resolve_texture_slot(&textures, slot).unwrap_or_default();
            }
        }
    }
    let model_box = ElementBounds::of(&solid_elements)
        .map_or(HeldItemModel::FLAT_BOX, ElementBounds::model_box);
    let side_elements = if solid_elements.is_empty() {
        layer0_sprite(&textures).and_then(|sprite| spans(&sprite))
    } else {
        None
    };
    Some(HeldItemModel {
        kind: if solid_elements.is_empty() {
            HeldModelKind::Flat
        } else {
            HeldModelKind::Solid
        },
        model_box,
        elements: solid_elements,
        overrides,
        side_elements,
        firstperson_right,
        firstperson_left,
        thirdperson_right,
        thirdperson_left,
        fixed,
        block_entity_model,
    })
}

/// Resolve a texture slot to a sprite id, following `#slot` references.
///
/// Vanilla `TextureSlots.getMaterial` walks the references with a cycle guard;
/// a slot that resolves to nothing, or whose reference chain does not settle in
/// [`MAX_TEXTURE_REF_DEPTH`] hops, has no sprite.
fn resolve_texture_slot(textures: &BTreeMap<String, String>, slot: &str) -> Option<String> {
    let mut current = slot.to_owned();
    for _ in 0..MAX_TEXTURE_REF_DEPTH {
        let value = textures.get(&current)?;
        match value.strip_prefix('#') {
            Some(reference) => current = reference.to_owned(),
            None => return Some(qualify(value)),
        }
    }
    None
}

/// The sprite `ItemModelGenerator` builds a generated item from: the `layer0`
/// slot, namespace-qualified.
fn layer0_sprite(textures: &BTreeMap<String, String>) -> Option<String> {
    resolve_texture_slot(textures, "layer0")
}

/// The model resource vanilla loads for an item, e.g. `minecraft:stone` ->
/// `minecraft:item/stone`.
pub fn item_model_id(item_id: &str) -> String {
    let (namespace, path) = match item_id.split_once(':') {
        Some((namespace, path)) => (namespace, path),
        None => ("minecraft", item_id),
    };
    format!("{}:item/{}", namespace_or_default(namespace), path)
}

fn namespace_or_default(namespace: &str) -> &str {
    if namespace.is_empty() {
        "minecraft"
    } else {
        namespace
    }
}

/// Namespace-qualify a `parent` value written without one.
fn qualify(model: &str) -> String {
    match model.split_once(':') {
        Some(_) => model.to_owned(),
        None => format!("minecraft:{model}"),
    }
}

/// Split `namespace:path` into a namespace and a resource path.
fn split_resource_id(resource_id: &str) -> (&str, &str) {
    match resource_id.split_once(':') {
        Some((namespace, path)) => (namespace_or_default(namespace), path),
        None => ("minecraft", resource_id),
    }
}

/// Archive path of a resource under one asset folder, or `None` when the id is
/// not a plain relative resource path this reader will load.
fn resource_archive_path(resource_id: &str, folder: &str, extension: &str) -> Option<String> {
    let (namespace, path) = split_resource_id(resource_id);
    let valid = |part: &str| {
        !part.is_empty()
            && part.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_.-".contains(&byte)
            })
            && part != "."
            && part != ".."
    };
    if !valid(namespace) || path.split('/').any(|part| !valid(part)) {
        return None;
    }
    Some(format!("assets/{namespace}/{folder}/{path}.{extension}"))
}

/// Archive path of a model resource, e.g. `minecraft:item/apple` ->
/// `assets/minecraft/models/item/apple.json`.
fn model_archive_path(model_id: &str) -> Option<String> {
    resource_archive_path(model_id, "models", "json")
}

/// Archive path of a sprite resource, e.g. `minecraft:item/apple` ->
/// `assets/minecraft/textures/item/apple.png`.
fn sprite_archive_path(sprite_id: &str) -> Option<String> {
    resource_archive_path(sprite_id, "textures", "png")
}

/// Lazily resolved, per-pass cache of held-item models read from the local
/// client JAR.
///
/// The JAR is opened on the first item that needs resolving rather than at
/// pass construction: a frame that never holds an item pays nothing, and an
/// install without a client JAR never touches the file system at all. Each
/// distinct item costs one archive open (the mount has read-ahead, and the
/// open is bounded to `assets/*/models/*.json` entries) plus, for a generated
/// item, one more for its `assets/*/textures/*.png` sprite, and the result —
/// including a negative one — is cached, so the per-frame path is a map
/// lookup.
#[derive(Debug, Default)]
pub struct HeldItemModelIndex {
    jar: Option<PathBuf>,
    jar_probed: bool,
    resolved: BTreeMap<String, Option<Arc<HeldItemModel>>>,
}

impl HeldItemModelIndex {
    /// Empty index; nothing is read until a model is requested.
    pub fn new() -> Self {
        Self::default()
    }

    /// Client JAR the index reads, once one has been found.
    pub fn jar_path(&self) -> Option<&Path> {
        self.jar.as_deref()
    }

    /// Number of item ids resolved so far, including negative answers.
    pub fn resolved_len(&self) -> usize {
        self.resolved.len()
    }

    /// Resolved model for one item id, `None` when no model data is available.
    pub fn model_for(&mut self, item_id: &str) -> Option<Arc<HeldItemModel>> {
        self.model_for_model_id(&item_model_id(item_id))
    }

    /// Resolved model for one model resource id
    /// (`minecraft:item/bow_pulling_1`).
    pub fn model_for_model_id(&mut self, model_id: &str) -> Option<Arc<HeldItemModel>> {
        let key = qualify(model_id);
        if let Some(cached) = self.resolved.get(&key) {
            return cached.clone();
        }
        let model = self.load(&key).map(Arc::new);
        self.resolved.insert(key, model.clone());
        model
    }

    /// [`Self::model_for`] followed through the model's `overrides` — vanilla
    /// `ItemOverrides.resolve`.
    ///
    /// `value_of` answers one registered predicate (`pulling`, `pull`,
    /// `charged`, `firework`, `time`, `compass`, `custom_model_data`, …). `None`
    /// means the caller cannot answer it, which disqualifies every entry naming
    /// it: a bow's curve would otherwise snap to its first frame on a stack the
    /// client cannot read.
    pub fn model_for_with(
        &mut self,
        item_id: &str,
        value_of: impl Fn(&str) -> Option<f32>,
    ) -> Option<Arc<HeldItemModel>> {
        let mut model = self.model_for(item_id)?;
        for _ in 0..MAX_OVERRIDE_DEPTH {
            let Some(selected) = select_override(&model.overrides, &value_of) else {
                break;
            };
            let Some(next) = self.model_for_model_id(&selected.model) else {
                break;
            };
            if Arc::ptr_eq(&next, &model) {
                break;
            }
            model = next;
        }
        Some(model)
    }

    fn load(&mut self, model_id: &str) -> Option<HeldItemModel> {
        let jar = self.jar()?.to_owned();
        let mut models = AssetLayer::open(&jar, false, |name| {
            name.starts_with("assets/") && name.contains("/models/") && name.ends_with(".json")
        })
        .ok()?;
        let mut cache: BTreeMap<String, Option<ItemModelJson>> = BTreeMap::new();
        let mut read = |model_id: &str| -> Option<ItemModelJson> {
            if let Some(cached) = cache.get(model_id) {
                return cached.clone();
            }
            let parsed = model_archive_path(model_id)
                .and_then(|name| models.read(&name, MAX_MODEL_BYTES).ok())
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .and_then(|text| ItemModelJson::from_text(&text));
            cache.insert(model_id.to_owned(), parsed.clone());
            parsed
        };
        let mut textures: Option<AssetLayer> = None;
        let mut sprite = |sprite_id: &str| -> Option<Vec<HeldSideElement>> {
            if textures.is_none() {
                textures = Some(
                    AssetLayer::open(&jar, false, |name| {
                        name.starts_with("assets/")
                            && name.contains("/textures/")
                            && name.ends_with(".png")
                    })
                    .ok()?,
                );
            }
            let layer = textures.as_mut()?;
            let name = sprite_archive_path(sprite_id)?;
            let bytes = layer.read(&name, MAX_SPRITE_BYTES).ok()?;
            side_elements_from_png(&bytes)
        };
        resolve_model_with_spans(model_id, &mut read, &mut sprite)
    }

    fn jar(&mut self) -> Option<&Path> {
        if !self.jar_probed {
            self.jar_probed = true;
            self.jar = discover_client_jar();
        }
        self.jar.as_deref()
    }
}

/// First readable client JAR on this host.
///
/// The explicit launcher handoff wins, then the same launcher-cache chain the
/// client itself resolves through. A pass has no session paths of its own, so
/// the chain runs without a `--gameDir` root; a session passed on the command
/// line still resolves through `MEGU_VANILLA_JAR` or the shared caches.
fn discover_client_jar() -> Option<PathBuf> {
    let explicit = std::env::var_os(MEGU_VANILLA_JAR_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    if let Some(explicit) = explicit.filter(|jar| is_valid_jar_candidate(jar)) {
        return Some(explicit);
    }
    local_vanilla_jar_candidates(&SessionPaths::default())
        .into_iter()
        .find(|jar| is_valid_jar_candidate(jar))
}

/// `textures`, as a slot -> `sprite id` or `#slot` map.
///
/// Only the first [`MAX_TEXTURE_ENTRIES`] string-valued entries are kept; a
/// non-object `textures` (vanilla rejects the file) and non-string values are
/// dropped rather than defaulted, so a slot this lane cannot read never
/// invents a sprite.
fn texture_map(value: &JsonValue) -> Option<BTreeMap<String, String>> {
    let entries = value.as_object()?;
    let mut map = BTreeMap::new();
    for (slot, texture) in entries {
        if map.len() >= MAX_TEXTURE_ENTRIES {
            break;
        }
        let Some(texture) = texture.as_str() else {
            continue;
        };
        map.insert(slot.clone(), texture.to_owned());
    }
    Some(map)
}

fn vector3(value: &JsonValue, key: &str, default: [f32; 3]) -> Option<[f32; 3]> {
    let Some(field) = value.get(key) else {
        return Some(default);
    };
    let values = field.as_array()?;
    if values.len() != 3 {
        return None;
    }
    let mut out = [0.0; 3];
    for (out, value) in out.iter_mut().zip(values) {
        *out = finite_f32(value)?;
    }
    Some(out)
}

/// One `from`/`to` triple, clamped to vanilla's `BlockElement` range.
fn coordinate(value: &JsonValue) -> Option<[f32; 3]> {
    let values = value.as_array()?;
    if values.len() != 3 {
        return None;
    }
    let mut out = [0.0; 3];
    for (out, value) in out.iter_mut().zip(values) {
        *out = finite_f32(value)?.clamp(MIN_MODEL_COORD, MAX_MODEL_COORD);
    }
    Some(out)
}

fn finite_f32(value: &JsonValue) -> Option<f32> {
    let number = value.as_f64()? as f32;
    number.is_finite().then_some(number)
}

/// `ItemTransform.Deserializer`'s `value.mul(factor)` followed by
/// `clamp(±limit)`.
fn clamp_scaled([x, y, z]: [f32; 3], factor: f32, limit: f32) -> [f32; 3] {
    [
        (x * factor).clamp(-limit, limit),
        (y * factor).clamp(-limit, limit),
        (z * factor).clamp(-limit, limit),
    ]
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{
        item_model_id, resolve_model, resolve_model_with_spans, select_override,
        side_elements_for_sprite, ElementBounds, HeldAxis, HeldFaceDirection, HeldItemModel,
        HeldItemModelIndex, HeldModelKind, HeldSideElement, HeldSideFace, ItemDisplayTransform,
        ItemModelJson, MAX_SIDE_ELEMENTS,
    };

    fn model(text: &str) -> ItemModelJson {
        ItemModelJson::from_text(text).expect("model parses")
    }

    /// A `width`x`height` sprite buffer with `opaque` texels listed by
    /// `(x, y)`; every other texel is fully transparent.
    fn sprite(width: u32, height: u32, opaque: &[(u32, u32)]) -> Vec<u8> {
        let mut rgba = vec![0; (width * height * 4) as usize];
        for &(x, y) in opaque {
            let offset = ((y * width + x) * 4) as usize;
            rgba[offset..offset + 4].copy_from_slice(&[200, 120, 60, 255]);
        }
        rgba
    }

    fn strip(face: HeldSideFace, min: [f32; 3], max: [f32; 3], uv: [f32; 4]) -> HeldSideElement {
        HeldSideElement { face, min, max, uv }
    }

    #[test]
    fn item_model_id_defaults_the_namespace_and_keeps_the_item_path() {
        assert_eq!(item_model_id("minecraft:stone"), "minecraft:item/stone");
        assert_eq!(item_model_id("stone"), "minecraft:item/stone");
        assert_eq!(item_model_id("mymod:wrench"), "mymod:item/wrench");
        assert_eq!(
            item_model_id(":stone"),
            "minecraft:item/stone",
            "an empty namespace falls back to `minecraft`"
        );
    }

    #[test]
    fn display_translation_is_scaled_from_sixteenths_and_clamped() {
        let transform = ItemDisplayTransform::from_json(
            &megu_core::json::parse_json(
                r#"{"rotation":[0,-90,25],"translation":[1.13,3.2,1.13],"scale":[0.68,0.68,0.68]}"#,
            )
            .unwrap(),
        )
        .expect("bow firstperson entry parses");
        assert_eq!(transform.rotation_degrees, [0.0, -90.0, 25.0]);
        assert_eq!(
            transform.translation_blocks,
            [1.13 / 16.0, 3.2 / 16.0, 1.13 / 16.0]
        );
        assert_eq!(transform.scale, [0.68, 0.68, 0.68]);

        let clamped = ItemDisplayTransform::from_json(
            &megu_core::json::parse_json(r#"{"translation":[0,160,0],"scale":[0,9,1]}"#).unwrap(),
        )
        .unwrap();
        assert_eq!(clamped.translation_blocks, [0.0, 5.0, 0.0]);
        assert_eq!(clamped.scale, [0.0, 4.0, 1.0]);
    }

    #[test]
    fn display_defaults_and_malformed_arrays_follow_the_deserializer() {
        let empty = ItemDisplayTransform::from_json(&megu_core::json::parse_json("{}").unwrap())
            .expect("absent fields default");
        assert_eq!(empty, ItemDisplayTransform::IDENTITY);
        assert!(empty.is_identity());

        for bad in [
            r#"{"rotation":[0,0]}"#,
            r#"{"rotation":[0,0,0,0]}"#,
            r#"{"translation":["a",0,0]}"#,
            r#"{"scale":null}"#,
        ] {
            assert_eq!(
                ItemDisplayTransform::from_json(&megu_core::json::parse_json(bad).unwrap()),
                None,
                "{bad} must be rejected"
            );
        }
    }

    #[test]
    fn apply_negates_only_the_left_hand_translation_x_and_rotation_y_z() {
        let transform = ItemDisplayTransform {
            rotation_degrees: [10.0, -20.0, 30.0],
            translation_blocks: [0.25, 0.5, 0.75],
            scale: [0.5, 0.5, 0.5],
        };
        let right = transform.for_hand(false);
        let left = transform.for_hand(true);
        assert_eq!(right.translation_blocks, [0.25, 0.5, 0.75]);
        assert_eq!(left.translation_blocks, [-0.25, 0.5, 0.75]);
        assert_eq!(right.rotation_radians[0], 10.0f32.to_radians());
        assert_eq!(left.rotation_radians[0], 10.0f32.to_radians());
        assert_eq!(left.rotation_radians[1], 20.0f32.to_radians());
        assert_eq!(left.rotation_radians[2], (-30.0f32).to_radians());
        assert_eq!(left.scale, right.scale);
    }

    #[test]
    fn a_block_chain_resolves_to_its_element_cube() {
        // `item/stone` -> `block/stone` -> `block/cube_all` -> `block/cube`
        // (elements) -> `block/block` (display).
        let chain = std::collections::BTreeMap::from([
            (
                "minecraft:item/stone".to_owned(),
                model(r#"{"parent":"minecraft:block/stone"}"#),
            ),
            (
                "minecraft:block/stone".to_owned(),
                model(r#"{"parent":"block/cube_all","textures":{"all":"block/stone"}}"#),
            ),
            (
                "minecraft:block/cube_all".to_owned(),
                model(r#"{"parent":"block/cube"}"#),
            ),
            (
                "minecraft:block/cube".to_owned(),
                model(
                    r#"{"parent":"block/block","elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{}}]}"#,
                ),
            ),
            (
                "minecraft:block/block".to_owned(),
                model(
                    r#"{"display":{"firstperson_righthand":{"rotation":[0,45,0],"translation":[0,0,0],"scale":[0.4,0.4,0.4]}}}"#,
                ),
            ),
        ]);
        let resolved = resolve_model("minecraft:item/stone", |id| chain.get(id).cloned())
            .expect("chain resolves");
        assert_eq!(resolved.kind, HeldModelKind::Solid);
        assert_eq!(resolved.model_box, HeldItemModel::SOLID_BOX);
        assert_eq!(
            resolved
                .display_for_arm(false)
                .expect("block firstperson display")
                .rotation_degrees,
            [0.0, 45.0, 0.0]
        );
        assert_eq!(
            resolved.display_for_arm(true),
            resolved.display_for_arm(false),
            "an unset left entry falls back to the right one"
        );
    }

    #[test]
    fn a_generated_item_is_the_flat_sprite_plane() {
        let chain = std::collections::BTreeMap::from([
            (
                "minecraft:item/apple".to_owned(),
                model(
                    r#"{"parent":"minecraft:item/generated","textures":{"layer0":"item/apple"}}"#,
                ),
            ),
            (
                "minecraft:item/generated".to_owned(),
                model(
                    r#"{"parent":"builtin/generated","display":{"firstperson_righthand":{"rotation":[0,-90,25],"translation":[1.13,3.2,1.13],"scale":[0.68,0.68,0.68]}}}"#,
                ),
            ),
        ]);
        let resolved = resolve_model("minecraft:item/apple", |id| chain.get(id).cloned())
            .expect("chain resolves");
        assert_eq!(resolved.kind, HeldModelKind::Flat);
        assert_eq!(resolved.model_box, HeldItemModel::FLAT_BOX);
        // `builtin/generated` is a hardcoded vanilla model, so the walk stops
        // there and the generated display transform is the inherited one.
        assert_eq!(
            resolved
                .display_for_arm(false)
                .expect("generated display")
                .scale,
            [0.68, 0.68, 0.68]
        );
    }

    #[test]
    fn a_handheld_left_entry_overrides_the_right_one() {
        let chain = std::collections::BTreeMap::from([
            (
                "minecraft:item/iron_sword".to_owned(),
                model(r#"{"parent":"minecraft:item/handheld"}"#),
            ),
            (
                "minecraft:item/handheld".to_owned(),
                model(
                    r#"{"display":{"firstperson_righthand":{"rotation":[0,-90,25]},"firstperson_lefthand":{"rotation":[0,90,-25]}}}"#,
                ),
            ),
        ]);
        let resolved = resolve_model("minecraft:item/iron_sword", |id| chain.get(id).cloned())
            .expect("chain resolves");
        assert_eq!(
            resolved
                .display_for_arm(false)
                .expect("right display")
                .rotation_degrees,
            [0.0, -90.0, 25.0]
        );
        assert_eq!(
            resolved
                .display_for_arm(true)
                .expect("left display")
                .rotation_degrees,
            [0.0, 90.0, -25.0]
        );
    }

    #[test]
    fn thirdperson_display_entries_merge_through_the_parent_chain() {
        // `item/chest`'s real shape: the chest model declares only
        // `thirdperson_righthand`, `fixed`, and `gui` on top of the
        // `builtin/entity` ancestor — every other context stays absent so the
        // chain never invents a pose.
        let chain = std::collections::BTreeMap::from([
            (
                "minecraft:item/chest".to_owned(),
                model(
                    r#"{"parent":"builtin/entity","display":{"thirdperson_righthand":{"rotation":[75,315,0],"translation":[0,2.5,0],"scale":[0.375,0.375,0.375]},"fixed":{"rotation":[180,0,0],"translation":[0,0,-16],"scale":[0.5,0.5,0.5]}}}"#,
                ),
            ),
            (
                "minecraft:item/banner".to_owned(),
                model(
                    r#"{"parent":"builtin/entity","display":{"thirdperson_righthand":{"rotation":[90,-90,0],"scale":[0.625,0.625,0.625]},"thirdperson_lefthand":{"rotation":[90,90,0],"scale":[0.625,0.625,0.625]}}}"#,
                ),
            ),
        ]);
        let resolved = resolve_model("minecraft:item/chest", |id| chain.get(id).cloned())
            .expect("chain resolves");
        let right = resolved.thirdperson_for_arm(false).expect("chest right");
        assert_eq!(right.rotation_degrees, [75.0, 315.0, 0.0]);
        assert_eq!(right.scale, [0.375, 0.375, 0.375]);
        // An unset left entry falls back to the right one — the same rule
        // `ItemTransforms.getTransform` applies for `ItemDisplayContext`.
        assert_eq!(
            resolved.thirdperson_for_arm(true).unwrap().rotation_degrees,
            [75.0, 315.0, 0.0]
        );
        let fixed = resolved.fixed.as_ref().expect("chest fixed");
        assert_eq!(fixed.translation_blocks, [0.0, 0.0, -1.0]);

        let banner = resolve_model("minecraft:item/banner", |id| chain.get(id).cloned())
            .expect("banner chain resolves");
        assert_eq!(
            banner
                .thirdperson_for_arm(true)
                .expect("banner left")
                .rotation_degrees,
            [90.0, 90.0, 0.0],
            "an explicit lefthand entry wins over the righthand fallback"
        );
    }

    #[test]
    fn a_partial_element_set_is_bounded_to_its_own_extent() {
        let chain = std::collections::BTreeMap::from([(
            "minecraft:block/torch".to_owned(),
            model(
                r#"{"elements":[
                    {"from":[7,0,7],"to":[9,16,9],"faces":{}},
                    {"from":[7,0,0],"to":[9,16,16],"faces":{}}
                ]}"#,
            ),
        )]);
        let resolved =
            resolve_model("minecraft:block/torch", |id| chain.get(id).cloned()).expect("resolves");
        assert_eq!(resolved.kind, HeldModelKind::Solid);
        // Union: x 7..9, y 0..16, z 0..16 -> half extents 1/16, 8/16, 8/16.
        assert_eq!(resolved.model_box.half_extents, [1.0 / 16.0, 0.5, 0.5]);
        assert_eq!(
            resolved.model_box.center,
            [8.0 / 16.0 - 0.5, 0.0, 0.0],
            "the centre moves with the -0.5 translation"
        );
    }

    #[test]
    fn empty_elements_replace_the_parent_geometry() {
        let chain = std::collections::BTreeMap::from([
            (
                "minecraft:item/flat".to_owned(),
                model(r#"{"parent":"minecraft:block/cube","elements":[]}"#),
            ),
            (
                "minecraft:block/cube".to_owned(),
                model(r#"{"elements":[{"from":[0,0,0],"to":[16,16,16]}]}"#),
            ),
        ]);
        let resolved =
            resolve_model("minecraft:item/flat", |id| chain.get(id).cloned()).expect("resolves");
        assert_eq!(
            resolved.kind,
            HeldModelKind::Flat,
            "`Some([])` must not inherit the parent's cube"
        );
    }

    #[test]
    fn a_parent_cycle_terminates_without_losing_the_layers_seen_so_far() {
        let chain = std::collections::BTreeMap::from([
            (
                "minecraft:item/loop_a".to_owned(),
                model(
                    r#"{"parent":"item/loop_b","display":{"firstperson_righthand":{"rotation":[1,2,3]}}}"#,
                ),
            ),
            (
                "minecraft:item/loop_b".to_owned(),
                model(r#"{"parent":"item/loop_a"}"#),
            ),
        ]);
        let resolved =
            resolve_model("minecraft:item/loop_a", |id| chain.get(id).cloned()).expect("resolves");
        assert_eq!(
            resolved
                .display_for_arm(false)
                .expect("right display")
                .rotation_degrees,
            [1.0, 2.0, 3.0]
        );
        assert_eq!(resolved.kind, HeldModelKind::Flat);
    }

    #[test]
    fn a_model_that_is_not_in_the_jar_resolves_to_nothing() {
        assert_eq!(resolve_model("minecraft:item/absent", |_| None), None);
    }

    #[test]
    fn element_bounds_clamp_out_of_range_coordinates() {
        let parsed = model(r#"{"elements":[{"from":[-40,0,0],"to":[48,16,16]}]}"#);
        let elements = parsed.elements.flatten().expect("elements");
        let bounds = ElementBounds::of(&elements).expect("bounds");
        assert_eq!(
            bounds,
            ElementBounds {
                min: [-16.0, 0.0, 0.0],
                max: [32.0, 16.0, 16.0],
            }
        );
    }

    #[test]
    fn one_opaque_texel_emits_the_four_span_walls() {
        let rgba = sprite(16, 16, &[(8, 8)]);
        let strips = side_elements_for_sprite(16, 16, &rgba).expect("sprite scans");
        // `getSpans` checks `UP`, `DOWN`, `LEFT`, `RIGHT` per texel, so the four
        // walls of a 1x1 island arrive in that order. Every one covers the
        // texel's edge at `(8, 8)` in model units, inside the slab's Z band.
        let uv = [8.0 / 16.0, 8.0 / 16.0, 9.0 / 16.0, 9.0 / 16.0];
        assert_eq!(
            strips,
            vec![
                // `UP`: the row above the texel is transparent, so the strip
                // sits on the top edge, at model `y = 16 - 8`.
                strip(HeldSideFace::Up, [8.0, 8.0, 7.5], [9.0, 8.0, 8.5], uv),
                // `DOWN`: the row below is transparent; the edge is one row
                // lower, at model `y = 16 - 9`.
                strip(HeldSideFace::Down, [8.0, 7.0, 7.5], [9.0, 7.0, 8.5], uv),
                // `LEFT` marks the left edge and stores `Direction.EAST`.
                strip(HeldSideFace::East, [8.0, 7.0, 7.5], [8.0, 8.0, 8.5], uv),
                // `RIGHT` stores `Direction.WEST` and sits at `anchor + 1`.
                strip(HeldSideFace::West, [9.0, 7.0, 7.5], [9.0, 8.0, 8.5], uv),
            ]
        );
    }

    #[test]
    fn a_run_of_opaque_texels_widens_one_span_per_edge() {
        // A 2x2 block at x 2..4, y 4..6: `createOrExpandSpan` finds the run's
        // existing span by facing and anchor, so each edge is one strip.
        let rgba = sprite(16, 16, &[(2, 4), (3, 4), (2, 5), (3, 5)]);
        let strips = side_elements_for_sprite(16, 16, &rgba).expect("sprite scans");
        assert_eq!(
            strips,
            vec![
                // Created on row 4 at x=2, widened to x=3.
                strip(
                    HeldSideFace::Up,
                    [2.0, 12.0, 7.5],
                    [4.0, 12.0, 8.5],
                    [0.125, 0.25, 0.25, 0.3125]
                ),
                strip(
                    HeldSideFace::East,
                    [2.0, 10.0, 7.5],
                    [2.0, 12.0, 8.5],
                    [0.125, 0.25, 0.1875, 0.375]
                ),
                // Created on row 4 at x=3, where the right neighbour is empty.
                strip(
                    HeldSideFace::West,
                    [4.0, 10.0, 7.5],
                    [4.0, 12.0, 8.5],
                    [0.1875, 0.25, 0.25, 0.375]
                ),
                // Created on row 5, one row after the top edge.
                strip(
                    HeldSideFace::Down,
                    [2.0, 10.0, 7.5],
                    [4.0, 10.0, 8.5],
                    [0.125, 0.3125, 0.25, 0.375]
                ),
            ]
        );
    }

    #[test]
    fn a_full_sprite_keeps_only_its_four_outer_edges() {
        // `isTransparent` compares the alpha byte with zero, so alpha `1` is
        // opaque. A full-bleed sprite has no interior transitions and every
        // out-of-bounds neighbour reads as transparent.
        let rgba = vec![1u8; 16 * 16 * 4];
        let strips = side_elements_for_sprite(16, 16, &rgba).expect("sprite scans");
        assert_eq!(
            strips,
            vec![
                strip(
                    HeldSideFace::Up,
                    [0.0, 16.0, 7.5],
                    [16.0, 16.0, 8.5],
                    [0.0, 0.0, 1.0, 0.0625]
                ),
                strip(
                    HeldSideFace::East,
                    [0.0, 0.0, 7.5],
                    [0.0, 16.0, 8.5],
                    [0.0, 0.0, 0.0625, 1.0]
                ),
                strip(
                    HeldSideFace::West,
                    [16.0, 0.0, 7.5],
                    [16.0, 16.0, 8.5],
                    [0.9375, 0.0, 1.0, 1.0]
                ),
                strip(
                    HeldSideFace::Down,
                    [0.0, 0.0, 7.5],
                    [16.0, 0.0, 8.5],
                    [0.0, 0.9375, 1.0, 1.0]
                ),
            ]
        );
    }

    #[test]
    fn a_fully_transparent_sprite_is_a_readable_sprite_with_no_strips() {
        let rgba = sprite(16, 16, &[]);
        assert_eq!(
            side_elements_for_sprite(16, 16, &rgba),
            Some(Vec::new()),
            "no span is `Some(empty)`, not a failed read"
        );
    }

    #[test]
    fn a_noisy_sprite_stops_at_the_side_element_cap() {
        // A checkerboard makes every texel its own 1x1 island: four spans each,
        // far past the cap.
        let opaque: Vec<(u32, u32)> = (0..16u32)
            .flat_map(|y| (0..16u32).map(move |x| (x, y)))
            .filter(|&(x, y)| (x + y).is_multiple_of(2))
            .collect();
        let rgba = sprite(16, 16, &opaque);
        let strips = side_elements_for_sprite(16, 16, &rgba).expect("sprite scans");
        assert_eq!(strips.len(), MAX_SIDE_ELEMENTS);
    }

    #[test]
    fn a_sprite_that_cannot_be_scanned_reports_no_strips() {
        assert_eq!(side_elements_for_sprite(0, 16, &[]), None);
        assert_eq!(side_elements_for_sprite(16, 0, &[]), None);
        assert_eq!(
            side_elements_for_sprite(16, 16, &[0; 4]),
            None,
            "a buffer that does not match the sprite is not a sprite"
        );
        // `MAX_SPRITE_DIM` keeps a modded sheet from turning the scan into an
        // unbounded walk.
        let wide = vec![0; 128 * 128 * 4];
        assert_eq!(side_elements_for_sprite(128, 128, &wide), None);
    }

    /// GL-6: `builtin/entity` is the model-side marker vanilla's
    /// `ItemRenderer` uses to hand the item to a BER, and it is recorded in
    /// the JAR's model JSON — `models/item/shield.json` is
    /// `{"parent": "builtin/entity", ...}`.
    #[test]
    fn the_builtin_entity_parent_is_recognised() {
        let chain = BTreeMap::from([
            (
                "minecraft:item/shield".to_owned(),
                model(r#"{"parent":"builtin/entity","gui_light":"front"}"#),
            ),
            (
                "minecraft:item/apple".to_owned(),
                model(
                    r#"{"parent":"minecraft:item/generated","textures":{"layer0":"item/apple"}}"#,
                ),
            ),
            (
                "minecraft:item/generated".to_owned(),
                model(r#"{"parent":"builtin/generated","textures":{"layer0":"item/apple"}}"#),
            ),
        ]);
        let resolve = |id: &str| {
            resolve_model_with_spans(id, |item| chain.get(item).cloned(), |_| None)
                .expect("chain resolves")
        };
        assert!(resolve("minecraft:item/shield").block_entity_model);
        assert!(!resolve("minecraft:item/apple").block_entity_model);
    }

    #[test]
    fn a_generated_chain_asks_for_its_layer0_sprite_once() {
        let chain = BTreeMap::from([
            (
                "minecraft:item/apple".to_owned(),
                model(r##"{"parent":"minecraft:item/generated","textures":{"layer0":"#base"}}"##),
            ),
            (
                "minecraft:item/generated".to_owned(),
                model(r#"{"parent":"builtin/generated","textures":{"base":"item/apple"}}"#),
            ),
        ]);
        let mut asked: Vec<String> = Vec::new();
        let strips = vec![strip(
            HeldSideFace::Up,
            [0.0, 16.0, 7.5],
            [16.0, 16.0, 8.5],
            [0.0, 0.0, 1.0, 0.0625],
        )];
        let resolved = resolve_model_with_spans(
            "minecraft:item/apple",
            |id| chain.get(id).cloned(),
            |sprite_id| {
                asked.push(sprite_id.to_owned());
                Some(strips.clone())
            },
        )
        .expect("chain resolves");
        assert_eq!(
            asked,
            ["minecraft:item/apple"],
            "`#base` resolves through the child's slot to a qualified sprite id"
        );
        assert_eq!(resolved.kind, HeldModelKind::Flat);
        assert_eq!(resolved.side_elements, Some(strips));
    }

    #[test]
    fn a_block_shaped_model_never_asks_for_a_sprite() {
        let chain = BTreeMap::from([
            (
                "minecraft:item/stone".to_owned(),
                model(r#"{"parent":"minecraft:block/stone","textures":{"all":"block/stone"}}"#),
            ),
            (
                "minecraft:block/stone".to_owned(),
                model(r#"{"elements":[{"from":[0,0,0],"to":[16,16,16]}]}"#),
            ),
        ]);
        let mut asked = 0;
        let resolved = resolve_model_with_spans(
            "minecraft:item/stone",
            |id| chain.get(id).cloned(),
            |_| {
                asked += 1;
                None
            },
        )
        .expect("chain resolves");
        assert_eq!(
            asked, 0,
            "vanilla never runs `ItemModelGenerator` on a block"
        );
        assert_eq!(resolved.kind, HeldModelKind::Solid);
        assert_eq!(resolved.side_elements, None);
    }

    #[test]
    fn a_generated_chain_without_layer0_keeps_the_flat_shape_and_no_strips() {
        let chain = BTreeMap::from([(
            "minecraft:item/blank".to_owned(),
            model(r#"{"parent":"builtin/generated"}"#),
        )]);
        let mut asked = 0;
        let resolved = resolve_model_with_spans(
            "minecraft:item/blank",
            |id| chain.get(id).cloned(),
            |_| {
                asked += 1;
                Some(Vec::new())
            },
        )
        .expect("chain resolves");
        assert_eq!(asked, 0);
        assert_eq!(resolved.kind, HeldModelKind::Flat);
        assert_eq!(resolved.side_elements, None);
    }

    #[test]
    fn a_texture_slot_reference_cycle_resolves_to_no_sprite() {
        let chain = BTreeMap::from([(
            "minecraft:item/loop".to_owned(),
            model(
                r##"{"parent":"builtin/generated","textures":{"layer0":"#other","other":"#layer0"}}"##,
            ),
        )]);
        let mut asked = 0;
        let resolved = resolve_model_with_spans(
            "minecraft:item/loop",
            |id| chain.get(id).cloned(),
            |_| {
                asked += 1;
                None
            },
        )
        .expect("chain resolves");
        assert_eq!(asked, 0);
        assert_eq!(resolved.side_elements, None);
    }

    /// A stored-ZIP archive with the given entries, so the JAR reader is
    /// exercised through its real path instead of a stubbed closure.
    fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, bytes) in entries {
            let offset = out.len() as u32;
            let name = name.as_bytes();
            let crc = megu_core::hash::crc32_ieee(bytes);
            out.extend_from_slice(&0x04034b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&[0; 2]);
            out.extend_from_slice(&[0; 2]);
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&[0; 2]);
            out.extend_from_slice(name);
            out.extend_from_slice(bytes);
            central.extend_from_slice(&0x02014b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&[0; 4]);
            central.extend_from_slice(&[0; 4]);
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            central.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&[0; 6]);
            central.extend_from_slice(&[0; 2]);
            central.extend_from_slice(&[0; 4]);
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name);
        }
        let central_start = out.len() as u32;
        let central_len = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x06054b50u32.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&central_len.to_le_bytes());
        out.extend_from_slice(&central_start.to_le_bytes());
        out.extend_from_slice(&[0; 2]);
        out
    }

    /// A `width`x`height` RGBA PNG with filter type 0 on every scanline.
    fn png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
        let mut data = Vec::with_capacity((width as usize * 4 + 1) * height as usize);
        for row in rgba.chunks_exact(width as usize * 4) {
            data.push(0);
            data.extend_from_slice(row);
        }
        let zlib = megu_core::zip_archive::zlib_compress_stored(&data);
        fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], bytes: &[u8]) {
            out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
            let start = out.len();
            out.extend_from_slice(kind);
            out.extend_from_slice(bytes);
            out.extend_from_slice(&megu_core::hash::crc32_ieee(&out[start..]).to_be_bytes());
        }
        let mut out = vec![137, 80, 78, 71, 13, 10, 26, 10];
        let mut ihdr = width.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        chunk(&mut out, b"IHDR", &ihdr);
        chunk(&mut out, b"IDAT", &zlib);
        chunk(&mut out, b"IEND", &[]);
        out
    }

    #[test]
    fn the_model_index_reads_a_generated_item_silhouette_from_the_jar() {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let sprite_png = png(16, 16, &sprite(16, 16, &[(2, 4), (3, 4), (2, 5), (3, 5)]));
        let apple = br#"{"parent":"minecraft:item/generated","textures":{"layer0":"item/apple"}}"#;
        let generated = br#"{"parent":"builtin/generated","display":{"firstperson_righthand":{"rotation":[0,-90,25],"translation":[1.13,3.2,1.13],"scale":[0.68,0.68,0.68]}}}"#;
        let stone = br#"{"elements":[{"from":[0,0,0],"to":[16,16,16]}]}"#;
        let archive = zip(&[
            ("assets/minecraft/models/item/apple.json", apple),
            ("assets/minecraft/models/item/generated.json", generated),
            ("assets/minecraft/models/item/stone.json", stone),
            ("assets/minecraft/textures/item/apple.png", &sprite_png),
        ]);
        let path: PathBuf = std::env::temp_dir().join(format!(
            "held-item-model-{}-{}.jar",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, &archive).expect("write fixture jar");
        let mut index = HeldItemModelIndex {
            jar: Some(path.clone()),
            jar_probed: true,
            resolved: BTreeMap::new(),
        };
        let apple = index.model_for("minecraft:apple").expect("apple resolves");
        assert_eq!(apple.kind, HeldModelKind::Flat);
        assert_eq!(apple.model_box, HeldItemModel::FLAT_BOX);
        assert_eq!(
            apple
                .display_for_arm(false)
                .expect("generated display")
                .scale,
            [0.68, 0.68, 0.68]
        );
        assert_eq!(
            apple.side_elements.as_deref().expect("sprite was read"),
            &[
                strip(
                    HeldSideFace::Up,
                    [2.0, 12.0, 7.5],
                    [4.0, 12.0, 8.5],
                    [0.125, 0.25, 0.25, 0.3125]
                ),
                strip(
                    HeldSideFace::East,
                    [2.0, 10.0, 7.5],
                    [2.0, 12.0, 8.5],
                    [0.125, 0.25, 0.1875, 0.375]
                ),
                strip(
                    HeldSideFace::West,
                    [4.0, 10.0, 7.5],
                    [4.0, 12.0, 8.5],
                    [0.1875, 0.25, 0.25, 0.375]
                ),
                strip(
                    HeldSideFace::Down,
                    [2.0, 10.0, 7.5],
                    [4.0, 10.0, 8.5],
                    [0.125, 0.3125, 0.25, 0.375]
                ),
            ][..]
        );

        // A block-shaped item resolves through the same index and asks for no
        // sprite, so its strips stay `None`.
        let stone = index.model_for("minecraft:stone").expect("stone resolves");
        assert_eq!(stone.kind, HeldModelKind::Solid);
        assert_eq!(stone.side_elements, None);
        assert_eq!(index.resolved_len(), 2);
        assert!(
            std::sync::Arc::ptr_eq(&index.model_for("minecraft:apple").expect("cached"), &apple),
            "the second lookup answers the cached model, not a re-read"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// P0-6: the held item keeps its model's real `elements` — one box per
    /// `elements[]` entry, one face per `faces` key, each face's `#slot`
    /// resolved through the folded `textures` map.
    ///
    /// `block/grass_block` is the shape that matters: the icon/texture of a
    /// grass block is *not* one sprite, so a lane that only carries a bounding
    /// box can never draw it.
    #[test]
    fn held_elements_keep_each_face_texture_and_uv() {
        let grass = model(
            r##"{
                "parent": "minecraft:block/block",
                "textures": {
                    "particle": "block/dirt",
                    "bottom": "block/dirt",
                    "top": "block/grass_block_top",
                    "side": "block/grass_block_side",
                    "overlay": "block/grass_block_side_overlay"
                },
                "elements": [
                    {
                        "from": [0, 0, 0],
                        "to": [16, 16, 16],
                        "faces": {
                            "down":  {"uv": [0, 0, 16, 16], "texture": "#bottom"},
                            "up":    {"uv": [0, 0, 16, 16], "texture": "#top", "tintindex": 0},
                            "north": {"uv": [0, 0, 16, 16], "texture": "#side"},
                            "south": {"uv": [4, 4, 12, 12], "texture": "#side"},
                            "west":  {"uv": [0, 0, 16, 16], "texture": "#side"},
                            "east":  {"uv": [0, 0, 16, 16], "texture": "#side"}
                        }
                    },
                    {
                        "from": [0, 0, 0],
                        "to": [16, 16, 16],
                        "faces": {
                            "north": {"texture": "#overlay", "tintindex": 0},
                            "south": {"texture": "#overlay", "tintindex": 0}
                        }
                    }
                ]
            }"##,
        );
        let resolver = |id: &str| -> Option<ItemModelJson> {
            (id == "minecraft:item/grass_block").then(|| grass.clone())
        };
        let resolved = resolve_model("minecraft:item/grass_block", resolver).expect("resolves");
        assert_eq!(resolved.kind, HeldModelKind::Solid);
        assert_eq!(resolved.elements.len(), 2);
        let base = &resolved.elements[0];
        assert_eq!(base.from, [0.0; 3]);
        assert_eq!(base.to, [16.0; 3]);
        assert_eq!(base.faces.len(), 6);
        let face = |direction: HeldFaceDirection| {
            base.faces
                .iter()
                .find(|face| face.direction == direction)
                .expect("face present")
        };
        assert_eq!(face(HeldFaceDirection::Up).texture, "minecraft:block/grass_block_top");
        assert_eq!(face(HeldFaceDirection::Up).tint_index, Some(0));
        assert_eq!(face(HeldFaceDirection::Down).texture, "minecraft:block/dirt");
        assert_eq!(
            face(HeldFaceDirection::North).texture,
            "minecraft:block/grass_block_side"
        );
        assert_eq!(face(HeldFaceDirection::South).uv, [4.0, 4.0, 12.0, 12.0]);
        // The overlay element keeps its own slot and tint.
        assert_eq!(
            resolved.elements[1].faces[0].texture,
            "minecraft:block/grass_block_side_overlay"
        );
        // Faces are stored in `Direction.values()` order.
        assert_eq!(base.faces[0].direction, HeldFaceDirection::Down);
        assert_eq!(base.faces[1].direction, HeldFaceDirection::Up);
    }

    /// A malformed element is dropped, a slot that does not resolve leaves the
    /// face's texture empty rather than guessing, and an element rotation is
    /// carried through.
    #[test]
    fn malformed_elements_drop_and_rotations_are_carried() {
        let value = model(
            r##"{
                "textures": {"all": "block/stone"},
                "elements": [
                    {"from": [0, 0], "to": [16, 16, 16]},
                    {
                        "from": [4, 0, 4],
                        "to": [12, 16, 12],
                        "rotation": {"origin": [8, 8, 8], "axis": "y", "angle": 45, "rescale": true},
                        "shade": false,
                        "faces": {"up": {"texture": "#all"}, "down": {"texture": "#missing"}}
                    }
                ]
            }"##,
        );
        let resolver = |id: &str| -> Option<ItemModelJson> {
            (id == "minecraft:item/test").then(|| value.clone())
        };
        let resolved = resolve_model("minecraft:item/test", resolver).expect("resolves");
        assert_eq!(resolved.elements.len(), 1, "the two-coordinate element drops");
        let element = &resolved.elements[0];
        assert!(!element.shade);
        let rotation = element.rotation.expect("rotation parses");
        assert_eq!(rotation.axis, HeldAxis::Y);
        assert_eq!(rotation.angle_degrees, 45.0);
        assert_eq!(rotation.origin, [8.0, 8.0, 8.0]);
        assert!(rotation.rescale);
        assert_eq!(element.faces[1].direction, HeldFaceDirection::Up);
        assert_eq!(element.faces[1].texture, "minecraft:block/stone");
        assert_eq!(
            element.faces[0].texture, "",
            "an unresolved slot leaves the face untextured instead of guessing"
        );
    }

    /// P1-27: `overrides` parse in file order and the selector keeps the last
    /// (highest) threshold every predicate admits — the bow's own table.
    #[test]
    fn overrides_select_the_highest_matching_threshold() {
        let bow = model(
            r##"{
                "parent": "item/generated",
                "textures": {"layer0": "item/bow"},
                "overrides": [
                    {"predicate": {"pulling": 1}, "model": "item/bow_pulling_0"},
                    {"predicate": {"pulling": 1, "pull": 0.65}, "model": "item/bow_pulling_1"},
                    {"predicate": {"pulling": 1, "pull": 0.9}, "model": "item/bow_pulling_2"}
                ]
            }"##,
        );
        let resolver = |id: &str| -> Option<ItemModelJson> {
            (id == "minecraft:item/bow").then(|| bow.clone())
        };
        let resolved = resolve_model("minecraft:item/bow", resolver).expect("resolves");
        assert_eq!(resolved.overrides.len(), 3);
        assert_eq!(resolved.overrides[0].model, "minecraft:item/bow_pulling_0");
        assert_eq!(resolved.overrides[1].predicates.get("pull"), Some(&0.65));

        let select = |pulling: f32, pull: f32| {
            select_override(&resolved.overrides, |predicate| match predicate {
                "pulling" => Some(pulling),
                "pull" => Some(pull),
                _ => None,
            })
            .map(|entry| entry.model.as_str())
        };
        assert_eq!(select(0.0, 0.0), None, "an undrawn bow keeps the base model");
        assert_eq!(select(1.0, 0.10), Some("minecraft:item/bow_pulling_0"));
        assert_eq!(select(1.0, 0.65), Some("minecraft:item/bow_pulling_1"));
        assert_eq!(select(1.0, 0.99), Some("minecraft:item/bow_pulling_2"));
        // An unanswerable predicate disqualifies its entries instead of
        // defaulting to zero.
        let unknown = select_override(&resolved.overrides, |predicate| match predicate {
            "pulling" => Some(1.0),
            _ => None,
        });
        assert_eq!(
            unknown.map(|entry| entry.model.as_str()),
            Some("minecraft:item/bow_pulling_0"),
            "the entry naming only `pulling` still matches"
        );
    }
}
