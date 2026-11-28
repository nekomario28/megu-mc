// SPDX-License-Identifier: LGPL-3.0-or-later
//! Held-item model selection and `firstperson_*` `display` transforms.
//!
//! The first-person hand pass draws one cuboid per held item. Which cuboid, and
//! where vanilla puts it, both come from the item's model JSON: the `parent`
//! chain decides whether the held thing is a block-shaped (element) model or a
//! flat generated sprite, and `display.firstperson_righthand` /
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
//! - `gge` = `ItemModelGenerator`: a generated (flat) item is the sprite box
//!   from `(minU, minV, 7.5F)` to `(maxU, maxV, 8.5F)` — a 1/16-thick plane,
//!   with `16.0F` as the sprite extent.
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
use crate::vanilla_jar::AssetLayer;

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

/// Largest single model JSON read from the JAR.
const MAX_MODEL_BYTES: usize = 256 * 1024;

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

/// One held item's model data, resolved through its `parent` chain.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeldItemModel {
    /// Element model or generated sprite.
    pub kind: HeldModelKind,
    /// Cuboid the pass draws for it.
    pub model_box: HeldModelBox,
    /// `display.firstperson_righthand` of the chain, if any ancestor sets it.
    pub firstperson_right: Option<ItemDisplayTransform>,
    /// `display.firstperson_lefthand` of the chain, if any ancestor sets it.
    pub firstperson_left: Option<ItemDisplayTransform>,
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
}

/// The fields of one model JSON file this lane reads.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemModelJson {
    /// `parent`, namespace-qualified as written in the file.
    pub parent: Option<String>,
    /// `elements`, in `0..16` pixels; `None` inherits the parent's elements and
    /// `Some(empty)` replaces them with nothing, per vanilla semantics.
    pub elements: Option<Option<ElementBounds>>,
    /// `display.firstperson_righthand`.
    pub firstperson_right: Option<ItemDisplayTransform>,
    /// `display.firstperson_lefthand`.
    pub firstperson_left: Option<ItemDisplayTransform>,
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
            .map(|elements| elements.as_array().and_then(ElementBounds::from_elements));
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
            firstperson_right: context("firstperson_righthand"),
            firstperson_left: context("firstperson_lefthand"),
        })
    }

    /// Parse model JSON text under this module's limits.
    pub fn from_text(text: &str) -> Option<Self> {
        let value = parse_json_with_limits(text, JSON_LIMITS, true).ok()?;
        Self::from_json(&value)
    }
}

impl ElementBounds {
    /// Union of every element's `from`/`to`, or `None` when the array is empty
    /// or every element is malformed.
    fn from_elements(elements: &[JsonValue]) -> Option<Self> {
        let mut bounds: Option<Self> = None;
        for element in elements {
            let (Some(from), Some(to)) = (element.get("from"), element.get("to")) else {
                continue;
            };
            let (Some(from), Some(to)) = (coordinate(from), coordinate(to)) else {
                continue;
            };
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

/// Walk `model_id`'s `parent` chain and fold it into one [`HeldItemModel`].
///
/// Later links only fill what an earlier one left unset, which is vanilla's
/// `BlockModel(parent, ...)` contract: a child's `elements` replace the
/// parent's wholesale, and each `display` context is inherited individually
/// (`ItemTransforms.copyOf`).
pub fn resolve_model(
    model_id: &str,
    mut lookup: impl FnMut(&str) -> Option<ItemModelJson>,
) -> Option<HeldItemModel> {
    let mut elements: Option<Option<ElementBounds>> = None;
    let mut firstperson_right = None;
    let mut firstperson_left = None;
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
        firstperson_right = firstperson_right.or(model.firstperson_right);
        firstperson_left = firstperson_left.or(model.firstperson_left);
        match model.parent {
            Some(parent) => current = qualify(&parent),
            None => break,
        }
    }
    if !found {
        return None;
    }
    let solid = elements.flatten();
    let model_box = match solid {
        Some(bounds) => bounds.model_box(),
        None => HeldItemModel::FLAT_BOX,
    };
    Some(HeldItemModel {
        kind: if solid.is_some() {
            HeldModelKind::Solid
        } else {
            HeldModelKind::Flat
        },
        model_box,
        firstperson_right,
        firstperson_left,
    })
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
fn split_model_id(model_id: &str) -> (&str, &str) {
    match model_id.split_once(':') {
        Some((namespace, path)) => (namespace_or_default(namespace), path),
        None => ("minecraft", model_id),
    }
}

/// Archive path of a model resource, or `None` when the path is not a plain
/// relative resource path this reader will load.
fn model_archive_path(model_id: &str) -> Option<String> {
    let (namespace, path) = split_model_id(model_id);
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
    Some(format!("assets/{namespace}/models/{path}.json"))
}

/// Lazily resolved, per-pass cache of held-item models read from the local
/// client JAR.
///
/// The JAR is opened on the first item that needs resolving rather than at
/// pass construction: a frame that never holds an item pays nothing, and an
/// install without a client JAR never touches the file system at all. Each
/// distinct item costs one archive open (the mount has read-ahead, and the
/// open is bounded to `assets/*/models/*.json` entries), and the result —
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
        let key = item_model_id(item_id);
        if let Some(cached) = self.resolved.get(&key) {
            return cached.clone();
        }
        let model = self.load(&key).map(Arc::new);
        self.resolved.insert(key, model.clone());
        model
    }

    fn load(&mut self, model_id: &str) -> Option<HeldItemModel> {
        let jar = self.jar()?.to_owned();
        let mut layer = AssetLayer::open(&jar, false, |name| {
            name.starts_with("assets/") && name.contains("/models/") && name.ends_with(".json")
        })
        .ok()?;
        let mut cache: BTreeMap<String, Option<ItemModelJson>> = BTreeMap::new();
        let read = |model_id: &str| -> Option<ItemModelJson> {
            if let Some(cached) = cache.get(model_id) {
                return cached.clone();
            }
            let parsed = model_archive_path(model_id)
                .and_then(|name| layer.read(&name, MAX_MODEL_BYTES).ok())
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .and_then(|text| ItemModelJson::from_text(&text));
            cache.insert(model_id.to_owned(), parsed.clone());
            parsed
        };
        resolve_model(model_id, read)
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
    use super::{
        item_model_id, resolve_model, ElementBounds, HeldItemModel, HeldModelKind,
        ItemDisplayTransform, ItemModelJson,
    };

    fn model(text: &str) -> ItemModelJson {
        ItemModelJson::from_text(text).expect("model parses")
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
        let bounds = parsed.elements.flatten().expect("bounds");
        assert_eq!(
            bounds,
            ElementBounds {
                min: [-16.0, 0.0, 0.0],
                max: [32.0, 16.0, 16.0],
            }
        );
    }
}
