// SPDX-License-Identifier: LGPL-3.0-or-later

//! The additive, lightmap-free entity overlay lane.
//!
//! Three vanilla render types paint entity layers in the world without ever
//! sampling the light map. Two of them write additively, so neither can ride
//! the lit alpha-blended entity/BER stream:
//!
//! * `RenderType.armorEntityGlint()` — `HumanoidArmorLayer`'s foil pass over
//!   the worn armor shells. `rendertype_armor_entity_glint.vsh` transforms the
//!   model UV through `TextureMat` (the `ENTITY_GLINT_TEXTURING` matrix), the
//!   fragment stage discards `a < 0.1` and emits `rgb * fade` with
//!   `fade = linear_fog_fade · GlintAlpha`, and `GLINT_TRANSPARENCY`
//!   (`blendFuncSeparate(SRC_COLOR, ONE, ZERO, ONE)`) adds `(texel · fade)²`.
//!   The texture is `misc/enchanted_glint_entity.png`, which is fully opaque —
//!   it is sampled standalone with a repeating sampler, never out of the
//!   entity atlas.
//! * `RenderType.eyes(...)` — `EyesLayer` (spider, enderman, phantom, breeze,
//!   warden). `rendertype_eyes.fsh` is `texture(Sampler0, texCoord0) *
//!   vertexColor`, the composite state binds no light map and no overlay
//!   coordinate, and `ADDITIVE_TRANSPARENCY` is `blendFunc(ONE, ONE)`.
//! * `RenderType.ENTITY_SHADOW` — `EntityRenderDispatcher.renderShadow`
//!   (`gkh`), the black radial decal vanilla drops on the solid face under an
//!   entity. `gfh.<clinit>`'s `entity_shadow` shard set is
//!   `rendertype_entity_shadow_shader` + `TextureStateShard(SHADOW_LOCATION,
//!   false, false)` + `TRANSLUCENT_TRANSPARENCY` (`SRC_ALPHA,
//!   ONE_MINUS_SRC_ALPHA`) + `LEQUAL_DEPTH_TEST`, and its fragment stage is
//!   `texture(Sampler0, clamp(texCoord0, 0, 1)) * vertexColor * ColorModulator`
//!   with **no** `a < 0.1` discard — the sheet's own alpha *is* the falloff.
//!   So this lane is the one alpha-composited member: it darkens the already
//!   resolved ground instead of adding to it, and it binds `misc/shadow.png`
//!   standalone (the sheet carries `{"texture": {"clamp": true}}` and is never
//!   atlased).
//!
//! Colour space: vanilla has no sRGB pipeline, so both the sampled texel and
//! the addition are *display* values. The glint lane uploads its sheet as raw
//! gamma bytes ([`create_linear_data_texture`], never `Rgba8UnormSrgb`) and
//! emits `sqrt(srgb_to_linear((texel · fade)²))`, so the `SRC_COLOR, ONE`
//! square — which the hardware applies in linear light on an `Rgba8UnormSrgb`
//! target — lands on the sRGB-linear decode of vanilla's display-space lift. On
//! a black surface that is byte-exact vanilla; over a lit surface an additive
//! lane cannot be exact (the linear value a display lift needs depends on the
//! destination), so it stays conservative: never brighter than vanilla. See
//! [`megu_client_mesh::glint`] for the derivation and
//! [`EntityOverlayPass::set_glint_options`] for `Options.glintSpeed` /
//! `Options.glintStrength`.
//!
//! This module is the single owner of all three render types: it decides what
//! the transported [`EntityVisualLayers`] facts paint, builds the overlay vertex
//! streams (bounded per lane by [`MAX_OVERLAY_QUADS`]), and records the four
//! lane pipelines. The glint matrix cadence is *not* re-derived here —
//! [`overlay_uniforms`] calls [`megu_client_mesh::glint`], the same owner the
//! first-person pass uses.
//!
//! `RenderType.entityGlint(...)` shares the whole shard set of
//! `armorEntityGlint` — the same `misc/enchanted_glint_entity.png` under
//! `ENTITY_GLINT_TEXTURING(0.16f)`, the same `GLINT_TRANSPARENCY`, the same
//! `COLOR_WRITE` and the same `EQUAL` depth test (`gfh.<clinit>` field `bw`,
//! offsets 687-766) — so a foil **dropped item / held item / item frame**
//! rides the [`EntityOverlayLane::ArmorGlint`] stream through
//! [`entity_glint_overlay`]. That is the 3-D foil `ItemRenderer` paints on the
//! world model.
//!
//! Deferred: the 2-D item-icon foil layer, which composites over the GUI sprite
//! sheet instead of world geometry (a different owner: the HUD item draw).

use megu_client_mesh::entity_rig::{
    armor_shell_mesh, armor_shell_mesh_for_slots, armor_trim_mesh_for_slots, armor_trim_slot,
    cape_shell_mesh, cape_shell_slot, ARMOR_SLOT_CHEST, ARMOR_SLOT_FEET, ARMOR_SLOT_HEAD,
    ARMOR_SLOT_LEGS,
};
use megu_client_mesh::glint::{
    glint_fade, glint_scroll, glint_speed_or_default, glint_strength_or_default, GlintVariant,
    DEFAULT_GLINT_SPEED, DEFAULT_GLINT_STRENGTH, GLINT_ROLL_RADIANS,
};
use megu_client_mesh::vanilla_plus_3d::ExtrudedMesh;

use crate::entity_appearance::{EntityOverlayKind, EntityOverlayLayer, EntityVisualLayers};
use crate::gpu_texture::{
    create_linear_data_texture, create_srgb_color_texture, linear_color_sampler, pixel_art_sampler,
    write_rgba8_subresource,
};

/// Per-lane quad ceiling. Every lane keeps its own bound so a crowded glint
/// set can never starve the emissive set (or the reverse); the value matches
/// the composite dynamic-geometry bound.
pub const MAX_OVERLAY_QUADS: usize = 16_384;

/// Depth attachment format the lane's pipelines are built against — the
/// composed world pass's depth texture. Exposed so a probe can create the
/// matching attachment instead of guessing the format.
pub const ENTITY_OVERLAY_DEPTH_FORMAT: wgpu::TextureFormat = crate::renderer::DEPTH_FORMAT;

/// `RenderType.armorEntityGlint()`'s blend:
/// `blendFuncSeparate(SRC_COLOR, ONE, ZERO, ONE)` — RGB adds `src · src`, and
/// the alpha channel is left untouched, which is what lets the glint sit over
/// the armor instead of replacing it.
pub const ARMOR_GLINT_BLEND: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Src,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Zero,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
};

/// `RenderType.eyes(...)`'s blend: `ADDITIVE_TRANSPARENCY` is
/// `blendFunc(ONE, ONE)`, so the layer adds its colour outright.
pub const EMISSIVE_BLEND: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
};

/// `RenderType.ENTITY_SHADOW`'s blend: `TRANSLUCENT_TRANSPARENCY`, i.e.
/// `blendFuncSeparate(SRC_ALPHA, ONE_MINUS_SRC_ALPHA, ONE, ONE_MINUS_SRC_ALPHA)`
/// — the one alpha composite in this module. `misc/shadow.png`'s rgb is exactly
/// `#000000`, so `src · a + dst · (1 - a)` is the ground multiplied by
/// `1 - a`: the sheet's alpha is the whole shadow.
pub const ENTITY_SHADOW_BLEND: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::SrcAlpha,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
};

/// Which overlay lane one overlay draw belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityOverlayLane {
    /// `RenderType.armorEntityGlint()` — worn armor foil.
    ArmorGlint,
    /// `RenderType.eyes(...)` — an emissive layer over the entity model.
    Emissive,
    /// `RenderType.energy_swirl` (`gfh.b(tex, u, v)`) — the charged-creeper
    /// `EnergySwirlLayer` (`gny`/`gog`). Same `ONE, ONE` blend as the emissive
    /// lane but *does* write depth (the composite state's default
    /// `write_mask_state` is `aA` = colour+depth) and discards `a < 0.1`.
    EnergySwirl,
    /// `RenderType.ENTITY_SHADOW` (`gfh.H(loc)`) — `renderShadow`'s
    /// `misc/shadow.png` decal. The only alpha-composited lane: vanilla binds
    /// `TRANSLUCENT_TRANSPARENCY`, `LEQUAL_DEPTH_TEST` and no write-mask shard.
    EntityShadow,
}

impl EntityOverlayLane {
    /// Every lane, in draw order. The shadow comes last so it composites over
    /// the additive lanes' result rather than under them — vanilla draws
    /// `renderShadow` before the model, but every Megu overlay here is
    /// depth-read-only against already-resolved geometry, so only the blend
    /// order is observable.
    pub const ALL: [Self; 4] = [
        Self::ArmorGlint,
        Self::Emissive,
        Self::EnergySwirl,
        Self::EntityShadow,
    ];

    /// The blend state the vanilla render type binds.
    pub const fn blend(self) -> wgpu::BlendState {
        match self {
            Self::ArmorGlint => ARMOR_GLINT_BLEND,
            Self::Emissive | Self::EnergySwirl => EMISSIVE_BLEND,
            Self::EntityShadow => ENTITY_SHADOW_BLEND,
        }
    }

    /// Fragment entry point in [`ENTITY_OVERLAY_WGSL`].
    pub const fn fragment_entry(self) -> &'static str {
        match self {
            Self::ArmorGlint => "glint_fs",
            Self::Emissive => "emissive_fs",
            Self::EnergySwirl => "energy_swirl_fs",
            Self::EntityShadow => "shadow_fs",
        }
    }

    /// Pipeline/ring label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::ArmorGlint => "entity-overlay-armor-glint",
            Self::Emissive => "entity-overlay-emissive",
            Self::EnergySwirl => "entity-overlay-energy-swirl",
            Self::EntityShadow => "entity-overlay-entity-shadow",
        }
    }

    const fn slot(self) -> usize {
        match self {
            Self::ArmorGlint => 0,
            Self::Emissive => 1,
            Self::EnergySwirl => 2,
            Self::EntityShadow => 3,
        }
    }

    /// The fixed-function state this lane's pipeline binds.
    ///
    /// `EntityOverlayPass::new` reads exactly this struct, so a contract test
    /// that pins it pins the production pipeline rather than a copy of it.
    pub const fn depth_compare(self) -> wgpu::CompareFunction {
        // `RenderType.<clinit>` (`gfh`) builds `armor_entity_glint` (field `bt`,
        // offsets 447-526), `entity_glint` (field `bw`, offsets 687-766) and
        // `entity_glint_direct` (field `bx`, offsets 769-842) with the
        // `DepthTestStateShard` field `gfg.ax` — `"=="` / `514`, i.e.
        // `GL_EQUAL`. The glint only paints the texels the base pass already
        // wrote at exactly this depth, which is what keeps it from bleeding
        // through a neighbouring shell or z-fighting the surface it decorates.
        //
        // `eyes` (`gfh.a(akr, gfg$p)` offsets 11-55) and `energy_swirl`
        // (`gfh.b(akr, F, F)` offsets 0-79) bind **no** depth-test shard at
        // all, so the `CompositeRenderType` default `LEQUAL` applies — and so
        // does `entity_shadow` (`gfh.H(loc)`), which binds `LEQUAL_DEPTH_TEST`
        // explicitly (depth-test shard `ay`, `""`/515).
        match self {
            Self::ArmorGlint => wgpu::CompareFunction::Equal,
            Self::Emissive | Self::EnergySwirl | Self::EntityShadow => {
                wgpu::CompareFunction::LessEqual
            }
        }
    }

    pub const fn pipeline_state(self) -> EntityOverlayPipelineState {
        EntityOverlayPipelineState {
            blend: self.blend(),
            // `RenderStateShard.COLOR_WRITE` for the glint and eyes render
            // types: depth-tested against the base pass, never written.
            // `energy_swirl` carries no write-mask shard, so the composite
            // default `aA` (`write_color + write_depth`) applies — the swirl
            // writes depth exactly like vanilla.
            //
            // `entity_shadow` also carries no write-mask shard (its shard set
            // is shader, texture, `h` = `TRANSLUCENT_TRANSPARENCY`, light map,
            // overlay, `NO_CULL`, `ay` = `LEQUAL_DEPTH_TEST`, texturing state),
            // but this lane deliberately keeps the depth *read*-only: it draws
            // after the resolved opaque ground it darkens, where the write is a
            // no-op against the terrain already at that depth, and it keeps a
            // semi-transparent decal from occluding the translucent terrain
            // drawn after the entity phase.
            depth_write: matches!(self, Self::EnergySwirl),
            depth_compare: self.depth_compare(),
            // The lit entity stream is double-sided, so the overlay is too.
            cull: None,
        }
    }
}

/// Fixed-function state of one overlay lane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityOverlayPipelineState {
    pub blend: wgpu::BlendState,
    pub depth_write: bool,
    pub depth_compare: wgpu::CompareFunction,
    pub cull: Option<wgpu::Face>,
}

/// One additive overlay draw: a rig mesh, its world origin, and the fact that
/// names which layer texture the lane samples.
#[derive(Clone, Copy, Debug)]
pub struct EntityAdditiveOverlay<'a> {
    /// Geometry to paint. For the glint this is the armor-shell subset
    /// (`megu_client_mesh::entity_rig::armor_shell_mesh`) of the rig; for an
    /// emissive layer it is the whole rig, because vanilla's `EyesLayer`
    /// re-renders the model.
    pub mesh: &'a ExtrudedMesh,
    /// World-space origin added to every quad position.
    pub origin: [f32; 3],
    /// Normalized atlas window the layer texture lives at, or `None` to keep
    /// the mesh's own UVs. `None` is the glint lane: its texture is bound
    /// standalone in model-UV space, so an atlas window would offset it.
    pub uv: Option<[f32; 4]>,
    /// Vertex colour factor. The armor glint fragment stage ignores it
    /// (vanilla never reads `vertexColor` there); the eyes and energy-swirl
    /// stages multiply by it — for the swirl that carries vanilla's
    /// `-8355712` (`0xFF808080`) charge tint.
    ///
    /// [`EntityOverlayLane::EntityShadow`] reads only the strength in
    /// [`Self::tint`]`[0]` (and writes it to every channel): its colour is
    /// `misc/shadow.png`'s black, and the per-cell `renderShadowPart` alpha
    /// rides each quad's packed-RGB `tint_index` word instead.
    pub tint: [f32; 3],
    /// `TextureMat` translation for `energy_swirl` — vanilla binds
    /// `gfg.j(u, v)` with `u = v = (age * 0.01) % 1`. Applied to the model UV
    /// and wrapped (`fract`) before the atlas window, matching the shader's
    /// `(TextureMat * UV0).xy` on a `REPEAT` sampler. `[0, 0]` on every other
    /// lane.
    pub scroll: [f32; 2],
    pub lane: EntityOverlayLane,
}

/// `true` when the resolved layer stack asks for `ARMOR_ENTITY_GLINT` — i.e.
/// at least one worn piece reported `ItemStack.hasFoil()`.
pub fn armor_glint_requested(layers: &EntityVisualLayers) -> bool {
    layers.armor_glint
}

/// The armor **model** one worn armor layer re-renders.
///
/// Vanilla `HumanoidArmorLayer` (`gol`) picks its model by equipment slot, not
/// by texture: `getArmorModel(HEAD|CHEST|FEET)` is the layer-1 outer model
/// (`fyh`, `CubeDeformation(1.0f)`) and `getArmorModel(LEGS)` is the layer-2
/// leggings model (`CubeDeformation(0.5f)`). The sheet a piece paints follows
/// the same split — `models/armor/*_layer_1.png` for head/chest/feet and
/// `*_layer_2.png` for legs — so one sheet may only ever paint its own model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArmorShellLayer {
    /// Layer 1 — the head, chest and feet slots.
    Outer,
    /// Layer 2 — the leggings slot.
    Leggings,
}

impl ArmorShellLayer {
    /// The `ARMOR_SLOT_*` mask whose shells this model re-renders, as packed
    /// into the rig quads' armor-shell tint by `armor_shell_tint`.
    fn slot_mask(self) -> u8 {
        match self {
            Self::Outer => ARMOR_SLOT_HEAD | ARMOR_SLOT_CHEST | ARMOR_SLOT_FEET,
            Self::Leggings => ARMOR_SLOT_LEGS,
        }
    }
}

/// The armor model a lit overlay re-renders, or `None` for a layer that
/// re-renders the whole entity model (every non-armor layer).
pub fn armor_shell_layer(kind: EntityOverlayKind) -> Option<ArmorShellLayer> {
    match kind {
        EntityOverlayKind::ArmorLayer1 => Some(ArmorShellLayer::Outer),
        EntityOverlayKind::ArmorLayer2 => Some(ArmorShellLayer::Leggings),
        _ => None,
    }
}

/// The `ARMOR_SLOT_*` bit one `renderTrim` overlay re-renders, or `None` for
/// every other layer kind.
///
/// `HumanoidArmorLayer.renderTrim` runs per **piece**: the trimmed stack's own
/// slot selects the model (`getArmorModel(slot)`) *and* the parts
/// `setPartVisibility(slot)` keeps, so the head, chest, legs and feet trims are
/// four independent draws. A single layer-1-wide trim kind would paint a
/// helmet's pattern sprite across the chestplate shells of the same wearer.
pub fn armor_trim_shell_layer(kind: EntityOverlayKind) -> Option<u8> {
    match kind {
        EntityOverlayKind::ArmorTrimHead => Some(ARMOR_SLOT_HEAD),
        EntityOverlayKind::ArmorTrimChest => Some(ARMOR_SLOT_CHEST),
        EntityOverlayKind::ArmorTrimLegs => Some(ARMOR_SLOT_LEGS),
        EntityOverlayKind::ArmorTrimFeet => Some(ARMOR_SLOT_FEET),
        _ => None,
    }
}

/// Index of one `ARMOR_SLOT_*` bit in [`EntityArmorShells::trim`].
fn armor_trim_index(slot: u8) -> Option<usize> {
    [
        ARMOR_SLOT_HEAD,
        ARMOR_SLOT_CHEST,
        ARMOR_SLOT_LEGS,
        ARMOR_SLOT_FEET,
    ]
    .iter()
    .position(|bit| *bit == slot)
}

/// The armor-model selections one cached entity rig carries, split once per
/// rig rebuild.
///
/// `HumanoidArmorLayer` re-renders a *slot-filtered* humanoid model per worn
/// piece, so a lit armor sheet (and the trim/glint passes over it) must paint
/// that model and nothing else. The rig already marks exactly those quads
/// (`ARMOR_SHELL_TINT_INDEX` plus the worn slot mask), so this is a filter over
/// one built rig rather than a second geometry pass. Painting the whole rig
/// instead would smear one armor sheet across the mob's skin, the unworn slots
/// and the other layer's parts.
pub struct EntityArmorShells {
    /// Every worn shell — the geometry `RenderType.armorEntityGlint` paints.
    pub worn: ExtrudedMesh,
    /// Layer 1: the head, chest and feet slots.
    pub outer: ExtrudedMesh,
    /// Layer 2: the leggings slot.
    pub leggings: ExtrudedMesh,
    /// `CapeLayer`'s cloak quads — the `PlayerModel` `10x16x1` px box, selected
    /// by [`cape_shell_slot`] so the cape sheet paints the cloak and nothing
    /// else. Empty for a rig with no cloak.
    pub cape: ExtrudedMesh,
    /// `renderTrim`'s per-piece shells, in [`ARMOR_SLOT_HEAD`], [`ARMOR_SLOT_CHEST`],
    /// [`ARMOR_SLOT_LEGS`], [`ARMOR_SLOT_FEET`] order.
    ///
    /// These are the rig's `ARMOR_TRIM_TINT_INDEX` quads — the trim model
    /// inflated [`ARMOR_TRIM_SHELL_OFFSET`](megu_client_mesh::entity_rig::ARMOR_TRIM_SHELL_OFFSET)
    /// past the armor shell it decorates — and they are **not** part of the
    /// base rig the lit entity stream draws (see [`without_armor_trim_shells`]).
    pub trim: [ExtrudedMesh; 4],
}

impl Default for EntityArmorShells {
    /// Every selection empty — an entity wearing no armor, or one whose sheets
    /// did not resolve. Written out rather than derived because the trim
    /// selections are an array of meshes, not a single `Default` field.
    fn default() -> Self {
        Self {
            worn: ExtrudedMesh::new(),
            outer: ExtrudedMesh::new(),
            leggings: ExtrudedMesh::new(),
            cape: ExtrudedMesh::new(),
            trim: std::array::from_fn(|_| ExtrudedMesh::new()),
        }
    }
}

impl EntityArmorShells {
    /// Split `rig` into the selections. A rig with no armor shells — an entity
    /// wearing no armor, or one whose sheets did not resolve — yields empty
    /// meshes, never a fallback to the body.
    pub fn from_rig(rig: &ExtrudedMesh) -> Self {
        let mut out = Self {
            worn: armor_shell_mesh(rig),
            outer: armor_shell_mesh_for_slots(rig, ArmorShellLayer::Outer.slot_mask()),
            leggings: armor_shell_mesh_for_slots(rig, ArmorShellLayer::Leggings.slot_mask()),
            cape: cape_shell_mesh(rig),
            trim: std::array::from_fn(|_| ExtrudedMesh::new()),
        };
        // One scan decides whether the four per-slot filters are worth running:
        // an untrimmed rig (the common case) pays nothing here.
        if rig
            .quads
            .iter()
            .any(|quad| armor_trim_slot(quad.tint_index).is_some())
        {
            for (index, slot) in [
                ARMOR_SLOT_HEAD,
                ARMOR_SLOT_CHEST,
                ARMOR_SLOT_LEGS,
                ARMOR_SLOT_FEET,
            ]
            .into_iter()
            .enumerate()
            {
                out.trim[index] = armor_trim_mesh_for_slots(rig, slot);
            }
        }
        out
    }

    /// The selection `layer` paints, or `None` when the layer re-renders the
    /// whole model.
    pub fn for_layer(&self, layer: &EntityOverlayLayer) -> Option<&ExtrudedMesh> {
        // `CapeLayer` (`gnv`) re-renders the model's `cloak` part against the
        // cape sheet. A `None` here made every caller fall back to the whole
        // model, which painted the cape texture across the player's head,
        // torso, arms and legs; the cloak shell is the only geometry that sheet
        // covers.
        if layer.kind == EntityOverlayKind::Cape {
            return Some(&self.cape);
        }
        if let Some(slot) = armor_trim_shell_layer(layer.kind) {
            return armor_trim_index(slot).map(|index| &self.trim[index]);
        }
        match armor_shell_layer(layer.kind)? {
            ArmorShellLayer::Outer => Some(&self.outer),
            ArmorShellLayer::Leggings => Some(&self.leggings),
        }
    }
}

/// `mesh` without its `renderTrim` shells — the geometry the base entity row
/// may draw.
///
/// Vanilla never draws the trim quads as part of the model: `renderTrim` is a
/// second pass that binds the pattern sprite, and the quads it draws are the
/// armor model inflated past the armor layer. Leaving them in the base rig made
/// the entity's own skin texture paint a shell *outside* the armor plate — the
/// armor-trim skin bleed. Splitting them here is the same shape as the
/// translucent slime shell split: the quads move to the owner that can bind
/// their texture instead of being tinted by one that cannot.
///
/// Takes the mesh by value: the caller already owns the freshly built rig, so
/// the split is a filter in place rather than a clone.
pub fn without_armor_trim_shells(mesh: ExtrudedMesh) -> ExtrudedMesh {
    split_layer_shells(mesh, |quad| armor_trim_slot(quad.tint_index).is_some())
}

/// `mesh` without **any** layer shell the base row cannot texture: the
/// `renderTrim` quads ([`without_armor_trim_shells`]) and `CapeLayer`'s cloak
/// ([`cape_shell_slot`]).
///
/// The cape is the same defect class as the trim shell: its quads are selected
/// by [`cape_shell_slot`], and the layer that binds the cape sheet paints
/// exactly that selection. A base rig that kept the cloak would paint the
/// *skin* sheet on the cape box — a skin-coloured slab hanging off the back —
/// and a caller that bound the cape sheet to the whole model would paint the
/// cape over the player. Vanilla draws neither: `PlayerModel.renderCloak`
/// renders the cloak part only, and only from `CapeLayer`.
///
/// Takes the mesh by value: the caller already owns the freshly built rig.
pub fn without_layer_shells(mesh: ExtrudedMesh) -> ExtrudedMesh {
    split_layer_shells(mesh, |quad| {
        armor_trim_slot(quad.tint_index).is_some() || cape_shell_slot(quad.tint_index)
    })
}

/// `mesh` without `CapeLayer`'s cloak quads.
///
/// The narrow form of [`without_layer_shells`], for a caller that already
/// stripped its `renderTrim` shells and now needs the cloak gone from the base
/// row it draws with the skin sheet. Mirrors [`cape_shell_slot`]: a rig with no
/// cloak is returned untouched.
pub fn without_cape_shell(mesh: ExtrudedMesh) -> ExtrudedMesh {
    split_layer_shells(mesh, |quad| cape_shell_slot(quad.tint_index))
}

/// Remove every quad `is_shell` selects, keeping the rest in build order.
///
/// One pass, and no allocation at all when the rig carries none of them — the
/// common case for every non-player and every uncloaked rig.
fn split_layer_shells(
    mesh: ExtrudedMesh,
    is_shell: impl Fn(&megu_client_mesh::vanilla_plus_3d::ExtrudedQuad) -> bool,
) -> ExtrudedMesh {
    if !mesh.quads.iter().any(|quad| is_shell(quad)) {
        return mesh;
    }
    ExtrudedMesh {
        quads: mesh.quads.into_iter().filter(|quad| !is_shell(quad)).collect(),
    }
}

/// One `ItemStack.hasFoil()` **world item** — a dropped item, a held item or an
/// item frame's contents — as a `RenderType.entityGlint(...)` draw.
///
/// Vanilla owner: `ItemRenderer.render` (`glh`) branches on
/// `itemStack.hasFoil()` and re-submits the already-built item model through
/// `RenderType.entityGlint()` (`gfh.<clinit>` field `bw`, offsets 687-766) —
/// the foil is *not* a tint on the item. `gfh`'s `entity_glint`,
/// `entity_glint_direct` and `armor_entity_glint` share one texture
/// (`misc/enchanted_glint_entity.png`), one `ENTITY_GLINT_TEXTURING(0.16f)`,
/// one `GLINT_TRANSPARENCY`, one `COLOR_WRITE` write mask and one `EQUAL` depth
/// test, so this lane paints all three.
///
/// Megu owner: this constructor. `mesh` is the item model in model space
/// (the same quads the lit stream draws), `origin` its world position. The UV
/// window stays `None` because the glint sheet is bound standalone in model-UV
/// space — an atlas window would offset the scroll.
///
/// The foil therefore needs no new lane, no new pipeline and no new texture
/// binding; a staging loop only has to forward the fact it already decodes
/// (`item_stack_has_foil`) instead of dropping it.
pub fn entity_glint_overlay<'a>(
    mesh: &'a ExtrudedMesh,
    origin: [f32; 3],
) -> EntityAdditiveOverlay<'a> {
    EntityAdditiveOverlay {
        mesh,
        origin,
        uv: None,
        tint: [1.0, 1.0, 1.0],
        scroll: [0.0, 0.0],
        lane: EntityOverlayLane::ArmorGlint,
    }
}

/// `renderShadowPart`'s per-cell shadow strength, decoded from a staged quad's
/// `tint_index` word.
///
/// Vanilla owner: `EntityRenderDispatcher.renderShadow` (`gkh`) walks the block
/// under an entity, computes one alpha per accepted cell
/// (`h = opacity - (entityY - scanY) * 0.5`, `g = h * 0.5 * brightness`, clamped
/// to `1.0`) and leaves the rest of the shape to `misc/shadow.png`'s texel
/// alpha. Megu's staged quad carries that alpha in the lit stream's packed-RGB
/// `tint_index` lane — `entity_aux_visuals::shadow_tint_index` writes
/// `linear_to_srgb(1 - darkness)` into all three channels, because the lit
/// stream has no alpha lane of its own. So the shadow lane's strength is exactly
/// `1 - srgb_to_linear(byte)`; getting that inversion wrong is how a shadow ends
/// up inverted (white on black) or invisible.
///
/// Returns `None` for a quad with no packed-RGB word (`tint_index < 0`, or a
/// word missing the flag pair): such a quad carries no per-cell darkness, and
/// the overlay's own mesh-level strength applies instead.
pub fn entity_shadow_quad_strength(tint_index: i32) -> Option<f32> {
    // The packed-RGB flag pair `entity_quad_tint` (`renderer::entity_meshes`)
    // and `shadow_tint_index` (`entity_aux_visuals`) agree on.
    const PACKED_RGB_FLAGS: u32 = 0x0100_0000 | (1 << 30);
    let packed = tint_index as u32;
    if tint_index < 0 || packed & PACKED_RGB_FLAGS != PACKED_RGB_FLAGS {
        return None;
    }
    // All three channels hold the same byte, so the red one is the value.
    let lightness = megu_client_mesh::color::SrgbRgb8::from_packed_rgb(packed & 0x00ff_ffff)
        .to_linear()
        .0[0];
    Some((1.0 - lightness).clamp(0.0, 1.0))
}

/// One `RenderType.ENTITY_SHADOW` draw.
///
/// Vanilla owner: `EntityRenderDispatcher.renderShadow` (`gkh`) plus
/// `RenderType.ENTITY_SHADOW` (`gfh.H`). Megu owner: this constructor and
/// [`EntityOverlayLane::EntityShadow`]'s pipeline. `mesh` must already carry the
/// shadow-space UVs `renderShadowPart` writes
/// (`u = 0.5 - relX / (2 * radius)`, `radius = shadowRadius`), which is what lets
/// the lane resolve the sheet's radial alpha per texel instead of approximating
/// the disc with one per-quad tint. Positions are world-space, so the staging
/// origin stays zero.
///
/// `tint[3]` is the mesh-level strength used by quads that carry no packed-RGB
/// word. `EntityAdditiveOverlay` has a three-channel tint, so the strength is
/// written to all three: the lane's colour is `misc/shadow.png`'s black by
/// construction, and each cell's own value still arrives on its `tint_index`.
pub fn entity_shadow_overlay<'a>(
    mesh: &'a ExtrudedMesh,
    tint: [f32; 4],
) -> EntityAdditiveOverlay<'a> {
    let strength = if tint[3].is_finite() {
        tint[3].clamp(0.0, 1.0)
    } else {
        0.0
    };
    EntityAdditiveOverlay {
        mesh,
        origin: [0.0, 0.0, 0.0],
        uv: None,
        tint: [strength; 3],
        scroll: [0.0, 0.0],
        lane: EntityOverlayLane::EntityShadow,
    }
}

/// The emissive overlays of a resolved layer stack, in draw order.
///
/// Only facts that transported the flag are painted: a layer is emissive
/// because [`EntityOverlayLayer::emissive`] says so, never because this module
/// recognised its kind or its texture path.
pub fn emissive_overlays(layers: &EntityVisualLayers) -> impl Iterator<Item = &EntityOverlayLayer> {
    layers.overlays.iter().filter(|layer| layer.emissive)
}

/// The lit-stream overlays of a resolved layer stack — every layer that is
/// not emissive and not routed to a dedicated additive lane. This is the
/// complement of [`emissive_overlays`] and [`energy_swirl_overlays`], so one
/// layer is never painted by two streams.
pub fn lit_overlays(layers: &EntityVisualLayers) -> impl Iterator<Item = &EntityOverlayLayer> {
    layers
        .overlays
        .iter()
        .filter(|layer| !layer.emissive && layer.kind != EntityOverlayKind::CreeperCharge)
}

/// The `energy_swirl` overlays of a resolved layer stack — vanilla's
/// `EnergySwirlLayer`/`CreeperPowerLayer` (`gny`/`gog`), which the
/// [`EntityOverlayKind::CreeperCharge`] fact transports. The kind — not a
/// texture-path guess — selects the render type, exactly like the emissive
/// flag selects `eyes`.
pub fn energy_swirl_overlays(
    layers: &EntityVisualLayers,
) -> impl Iterator<Item = &EntityOverlayLayer> {
    layers
        .overlays
        .iter()
        .filter(|layer| layer.kind == EntityOverlayKind::CreeperCharge)
}

/// One vertex of an overlay lane: world position, model-space UV, vertex
/// colour. There is no light attribute and no normal — neither render type
/// reads one, and their absence is what makes the lane unlit.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct EntityOverlayVertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    pub tint: [f32; 4],
}

/// Vertex layout of [`EntityOverlayVertex`].
pub const ENTITY_OVERLAY_VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> =
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<EntityOverlayVertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x3,
                offset: 0,
                shader_location: 0,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 12,
                shader_location: 1,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 20,
                shader_location: 2,
            },
        ],
    };

/// Four vertex streams, one per lane.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EntityOverlayGeometry {
    pub glint_vertices: Vec<EntityOverlayVertex>,
    pub glint_indices: Vec<u32>,
    pub emissive_vertices: Vec<EntityOverlayVertex>,
    pub emissive_indices: Vec<u32>,
    pub energy_swirl_vertices: Vec<EntityOverlayVertex>,
    pub energy_swirl_indices: Vec<u32>,
    pub shadow_vertices: Vec<EntityOverlayVertex>,
    pub shadow_indices: Vec<u32>,
}

impl EntityOverlayGeometry {
    /// Quad counts of the three additive lanes,
    /// `(armor glint, emissive, energy swirl)`.
    ///
    /// The alpha-composited [`EntityOverlayLane::EntityShadow`] stream is
    /// reported by [`Self::shadow_quad_count`]: it is a different render type
    /// with a different blend, and folding it into this tuple would make the
    /// additive-lane diagnostics lie.
    pub fn quad_counts(&self) -> (usize, usize, usize) {
        (
            self.glint_vertices.len() / 4,
            self.emissive_vertices.len() / 4,
            self.energy_swirl_vertices.len() / 4,
        )
    }

    /// Quads staged on [`EntityOverlayLane::EntityShadow`].
    pub fn shadow_quad_count(&self) -> usize {
        self.shadow_vertices.len() / 4
    }

    /// `true` when no lane staged a single quad.
    pub fn is_empty(&self) -> bool {
        self.glint_indices.is_empty()
            && self.emissive_indices.is_empty()
            && self.energy_swirl_indices.is_empty()
            && self.shadow_indices.is_empty()
    }

    /// The mutable stream pair of one lane.
    fn lane_mut(
        &mut self,
        lane: EntityOverlayLane,
    ) -> (&mut Vec<EntityOverlayVertex>, &mut Vec<u32>) {
        match lane {
            EntityOverlayLane::ArmorGlint => (&mut self.glint_vertices, &mut self.glint_indices),
            EntityOverlayLane::Emissive => {
                (&mut self.emissive_vertices, &mut self.emissive_indices)
            }
            EntityOverlayLane::EnergySwirl => (
                &mut self.energy_swirl_vertices,
                &mut self.energy_swirl_indices,
            ),
            EntityOverlayLane::EntityShadow => {
                (&mut self.shadow_vertices, &mut self.shadow_indices)
            }
        }
    }

    /// Pack every overlay fact into its lane's stream. Pure CPU work, so
    /// the staging contract is testable without a device.
    pub fn build(overlays: &[EntityAdditiveOverlay<'_>]) -> Self {
        let mut geometry = Self::default();
        for overlay in overlays {
            if overlay.mesh.quads.is_empty()
                || !overlay.origin.iter().all(|v| v.is_finite())
                || !overlay.tint.iter().all(|v| v.is_finite())
                || overlay.uv.is_some_and(|rect| !valid_atlas_window(rect))
            {
                continue;
            }
            let (vertices, indices) = geometry.lane_mut(overlay.lane);
            for quad in &overlay.mesh.quads {
                if vertices.len() / 4 >= MAX_OVERLAY_QUADS {
                    break;
                }
                let positions = quad.positions.map(|point| {
                    [
                        point[0] + overlay.origin[0],
                        point[1] + overlay.origin[1],
                        point[2] + overlay.origin[2],
                    ]
                });
                if !positions.iter().flatten().all(|v| v.is_finite()) {
                    continue;
                }
                // `energy_swirl`'s `TextureMat` scroll runs in texture space
                // on a `REPEAT` sampler: translate the model UV, wrap it back
                // into `[0, 1)`, then resolve the atlas window — the same
                // order `rendertype_energy_swirl.vsh` applies.
                let model_uv = if overlay.lane == EntityOverlayLane::EnergySwirl {
                    quad.uv.map(|[u, v]| {
                        [
                            (u + overlay.scroll[0]).rem_euclid(1.0),
                            (v + overlay.scroll[1]).rem_euclid(1.0),
                        ]
                    })
                } else {
                    quad.uv
                };
                let uv = overlay.uv.map_or(model_uv, |[u0, v0, u1, v1]| {
                    model_uv.map(|[u, v]| [u0 + (u1 - u0) * u, v0 + (v1 - v0) * v])
                });
                // `armorEntityGlint` never reads `vertexColor`; the eyes and
                // energy-swirl stages multiply by it. Baking white into the
                // glint stream states that difference instead of handing the
                // shader a colour it is expected to ignore.
                //
                // The shadow stage reads only `vertexColor.a` — the sheet
                // supplies the colour (black) and the radial shape, so the
                // per-cell `renderShadowPart` strength is the whole of the
                // vertex value, and vanilla's `tint_index` word carries it.
                let tint = match overlay.lane {
                    EntityOverlayLane::ArmorGlint => [1.0, 1.0, 1.0, 1.0],
                    EntityOverlayLane::Emissive | EntityOverlayLane::EnergySwirl => {
                        [overlay.tint[0], overlay.tint[1], overlay.tint[2], 1.0]
                    }
                    EntityOverlayLane::EntityShadow => [
                        0.0,
                        0.0,
                        0.0,
                        entity_shadow_quad_strength(quad.tint_index)
                            .unwrap_or(overlay.tint[0])
                            .clamp(0.0, 1.0),
                    ],
                };
                let base = vertices.len() as u32;
                for (position, uv) in positions.into_iter().zip(uv) {
                    vertices.push(EntityOverlayVertex { position, uv, tint });
                }
                indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
            }
        }
        geometry
    }
}

fn valid_atlas_window(rect: [f32; 4]) -> bool {
    let [u0, v0, u1, v1] = rect;
    rect.iter().all(|v| v.is_finite()) && u0 <= u1 && v0 <= v1
}

/// Frame uniform of the overlay lane.
///
/// `glint` and `glint_roll` carry the `ENTITY_GLINT_TEXTURING` matrix
/// decomposed into its translation, scale and roll, so the fragment stage can
/// transform a model UV without owning the cadence. `fog` is the
/// `linear_fog_fade` span: these render types multiply by the fade instead of
/// mixing toward the fog colour, which for an additive lane would add fog.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct EntityOverlayUniforms {
    pub view_proj: [[f32; 4]; 4],
    pub camera_pos: [f32; 4],
    pub glint: [f32; 4],
    pub glint_roll: [f32; 4],
    pub fog: [f32; 4],
}

impl Default for EntityOverlayUniforms {
    fn default() -> Self {
        Self {
            view_proj: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
            camera_pos: [0.0; 4],
            glint: [0.0; 4],
            glint_roll: [0.0; 4],
            fog: [0.0; 4],
        }
    }
}

/// `Options.glintSpeed` / `Options.glintStrength` as the vanilla defaults.
pub const DEFAULT_GLINT_OPTIONS: (f32, f32) = (DEFAULT_GLINT_SPEED, DEFAULT_GLINT_STRENGTH);

/// Build the frame uniform for one frame.
///
/// `clock_secs` is `Util.getMillis() / 1000`; the scroll periods, the entity
/// scale, the roll and `GlintAlpha` all come from [`megu_client_mesh::glint`],
/// the owner the first-person pass reads too. `glint` is the pass's
/// `(Options.glintSpeed, Options.glintStrength)` pair — see
/// [`EntityOverlayPass::set_glint_options`] and [`DEFAULT_GLINT_OPTIONS`]. A
/// non-finite or negative clock pins the matrix at phase zero instead of
/// poisoning the uniform.
pub fn overlay_uniforms(
    view_proj: [[f32; 4]; 4],
    camera_pos: [f32; 3],
    clock_secs: f32,
    fog: (f32, f32),
    glint: (f32, f32),
) -> EntityOverlayUniforms {
    let millis = if clock_secs.is_finite() && clock_secs > 0.0 {
        (f64::from(clock_secs) * 1000.0) as u64
    } else {
        0
    };
    let scroll = glint_scroll(millis, glint_speed_or_default(glint.0));
    let (roll_sin, roll_cos) = GLINT_ROLL_RADIANS.sin_cos();
    let finite = |value: f32, fallback: f32| {
        if value.is_finite() {
            value
        } else {
            fallback
        }
    };
    EntityOverlayUniforms {
        view_proj,
        camera_pos: [
            finite(camera_pos[0], 0.0),
            finite(camera_pos[1], 0.0),
            finite(camera_pos[2], 0.0),
            0.0,
        ],
        glint: [
            -scroll[0],
            scroll[1],
            GlintVariant::Armor.scale(),
            glint_fade(glint_strength_or_default(glint.1), 1.0),
        ],
        glint_roll: [roll_cos, roll_sin, 0.0, 0.0],
        // A non-positive span (the default) means "no fog" to the shader, so
        // headless and demo frames keep the lane at full strength.
        fog: [finite(fog.0, 0.0), finite(fog.1, 0.0), 0.0, 0.0],
    }
}

/// The overlay lane's WGSL: one vertex stage, the two vanilla fragment stages.
///
/// `glint_fs` reproduces `rendertype_armor_entity_glint.{vsh,fsh}`;
/// `emissive_fs` reproduces `rendertype_eyes.{vsh,fsh}`. Neither stage binds a
/// light map, an overlay coordinate, a normal or a point light, which is what
/// makes the lane unlit-fullbright by construction rather than by a brightness
/// constant. The sRGB transfer helpers come from
/// [`megu_client_mesh::wgsl_with_srgb_decode`]; `glint_fs` needs the decode half
/// because its addition is expressed in linear light.
pub const ENTITY_OVERLAY_WGSL: &str = megu_client_mesh::wgsl_with_srgb_decode!(
    r#"
struct OverlayFrame {
    view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,
    // xy: `setupGlintTexturing` translation `(-f, f1)`,
    // z: `ENTITY_GLINT_TEXTURING` scale, w: `GlintAlpha`.
    glint: vec4<f32>,
    // xy: the `Rz(0.17453292)` roll as (cos, sin).
    glint_roll: vec4<f32>,
    // x: fog start, y: fog end of the `linear_fog_fade` span.
    fog: vec4<f32>,
};

@group(0) @binding(0) var<uniform> frame: OverlayFrame;
@group(0) @binding(1) var lane_tex: texture_2d<f32>;
@group(0) @binding(2) var lane_sampler: sampler;

struct OverlayVertex {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) tint: vec4<f32>,
};

struct OverlayFragment {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) tint: vec4<f32>,
    // `vertexDistance` for `linear_fog_fade`, in the same cylindrical metric
    // (`fog.glsl`'s non-sphere shape) the composed-pass fog uses.
    @location(2) distance: f32,
};

@vertex
fn vs_main(vertex: OverlayVertex) -> OverlayFragment {
    var out: OverlayFragment;
    out.clip = frame.view_proj * vec4<f32>(vertex.position, 1.0);
    out.uv = vertex.uv;
    out.tint = vertex.tint;
    let relative = vertex.position - frame.camera_pos.xyz;
    out.distance = max(length(relative.xz), abs(relative.y));
    return out;
}

// `fog.glsl`'s `linear_fog_fade`: a multiplier, not a colour mix. A frame with
// no fog span (headless or demo paths) keeps the layer at full strength.
fn linear_fog_fade(vertex_distance: f32, fog_start: f32, fog_end: f32) -> f32 {
    if (fog_end <= fog_start) {
        return 1.0;
    }
    if (vertex_distance <= fog_start) {
        return 1.0;
    }
    if (vertex_distance >= fog_end) {
        return 0.0;
    }
    return smoothstep(fog_end, fog_start, vertex_distance);
}

@fragment
fn glint_fs(in: OverlayFragment) -> @location(0) vec4<f32> {
    // `rendertype_armor_entity_glint.vsh`:
    // `texCoord0 = (TextureMat * vec4(UV0, 0.0, 1.0)).xy` — scale, then the
    // roll, then the translation, sampled with a repeating sampler because
    // the scrolled UV leaves the 0..1 range by design.
    let scaled = in.uv * frame.glint.z;
    let rolled = vec2<f32>(
        scaled.x * frame.glint_roll.x - scaled.y * frame.glint_roll.y,
        scaled.x * frame.glint_roll.y + scaled.y * frame.glint_roll.x,
    );
    let texel = textureSample(lane_tex, lane_sampler, rolled + frame.glint.xy);
    // `rendertype_armor_entity_glint.fsh`: `if (color.a < 0.1) discard;`
    if (texel.a < 0.1) {
        discard;
    }
    let fade = linear_fog_fade(in.distance, frame.fog.x, frame.fog.y) * frame.glint.w;
    // The sheet is uploaded as `Rgba8Unorm`, so `texel.rgb` *is* vanilla's
    // `texel_srgb`, not an sRGB-decoded value.
    let lift = texel.rgb * fade;
    // Vanilla has no sRGB pipeline: `GLINT_TRANSPARENCY` adds `(texel · fade)²`
    // to the display value. The attachment here is `Rgba8UnormSrgb`, where the
    // hardware blends in linear light and re-encodes the sum, so the term to
    // add is the sRGB-linear decode of that lift. `SRC_COLOR, ONE` squares the
    // emission before adding it, hence the square root.
    let addition = srgb_to_linear_rgb(lift * lift);
    return vec4<f32>(sqrt(max(addition, vec3<f32>(0.0))), texel.a);
}

@fragment
fn emissive_fs(in: OverlayFragment) -> @location(0) vec4<f32> {
    // `rendertype_eyes.fsh`: `texture(Sampler0, texCoord0) * vertexColor`,
    // then `* ColorModulator * linear_fog_fade`. No light map is bound, so the
    // layer stays full bright in an unlit cave.
    let texel = textureSample(lane_tex, lane_sampler, in.uv);
    let fade = linear_fog_fade(in.distance, frame.fog.x, frame.fog.y);
    return vec4<f32>(texel.rgb * in.tint.rgb * fade, texel.a * in.tint.a);
}

@fragment
fn energy_swirl_fs(in: OverlayFragment) -> @location(0) vec4<f32> {
    // `rendertype_energy_swirl.fsh`: `texture * vertexColor *
    // ColorModulator`, `a < 0.1` discard, then `* linear_fog_fade` on all
    // four channels. `texCoord0` already carries the `TextureMat` scroll the
    // vertex stage would have applied (`build` wraps it into `[0, 1)`).
    let texel = textureSample(lane_tex, lane_sampler, in.uv);
    var color = texel * in.tint;
    if (color.a < 0.1) {
        discard;
    }
    let fade = linear_fog_fade(in.distance, frame.fog.x, frame.fog.y);
    return color * fade;
}

@fragment
fn shadow_fs(in: OverlayFragment) -> @location(0) vec4<f32> {
    // `rendertype_entity_shadow.fsh`: `texture(Sampler0, clamp(texCoord0, 0,
    // 1)) * vertexColor * ColorModulator`. There is deliberately **no**
    // `a < 0.1` discard: `misc/shadow.png` is a black sheet whose entire
    // content is a smooth radial alpha ramp (`PLTE` all `#000000`, `tRNS`
    // stepping `0..=255`), so a threshold would cut the disc's rim into a hard
    // edge. `ColorModulator` is `RenderSystem.getShaderColor()`, white for the
    // world pass, so it drops out.
    //
    // The sheet's rgb is exactly zero, so under `TRANSLUCENT_TRANSPARENCY`
    // this composites as `dst * (1 - a)`: the ground darkened by the disc.
    let texel = textureSample(lane_tex, lane_sampler, clamp(in.uv, vec2<f32>(0.0), vec2<f32>(1.0)));
    return vec4<f32>(texel.rgb, texel.a * in.tint.a);
}
"#
);

/// One GPU-resident lane: its vertex/index ring and how many indices to draw.
struct OverlayRing {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    vertex_capacity: usize,
    index_capacity: usize,
    index_count: u32,
}

impl OverlayRing {
    fn write(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        label: &str,
        vertices: &[EntityOverlayVertex],
        indices: &[u32],
    ) {
        if self.vertex_capacity < vertices.len() || self.index_capacity < indices.len() {
            let vertex_capacity = vertices.len().max(self.vertex_capacity * 2);
            let index_capacity = indices.len().max(self.index_capacity * 2);
            self.vertices = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: (vertex_capacity * std::mem::size_of::<EntityOverlayVertex>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.indices = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: (index_capacity * std::mem::size_of::<u32>()) as u64,
                usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.vertex_capacity = vertex_capacity;
            self.index_capacity = index_capacity;
        }
        queue.write_buffer(&self.vertices, 0, bytemuck::cast_slice(vertices));
        queue.write_buffer(&self.indices, 0, bytemuck::cast_slice(indices));
        self.index_count = indices.len() as u32;
    }
}

/// The additive entity overlay pass: one pipeline per lane, the standalone
/// glint and shadow sheets, the entity atlas view the emissive lane samples, and
/// the four geometry rings.
pub struct EntityOverlayPass {
    layout: wgpu::BindGroupLayout,
    pipelines: [wgpu::RenderPipeline; 4],
    uniform_buffer: wgpu::Buffer,
    uniforms: EntityOverlayUniforms,
    glint_sampler: wgpu::Sampler,
    atlas_sampler: wgpu::Sampler,
    shadow_sampler: wgpu::Sampler,
    /// Set once the real texture of that lane has been uploaded.
    glint_resident: bool,
    atlas_resident: bool,
    /// `true` once `misc/shadow.png` itself was uploaded. The shadow lane draws
    /// either way — its pre-upload binding is
    /// [`crate::vanilla_world_assets::procedural_entity_shadow_texture`], the
    /// same radial disc — so this flag is what keeps a jar-less frame
    /// observable instead of silently approximate.
    shadow_resident: bool,
    glint_bind_group: wgpu::BindGroup,
    atlas_bind_group: wgpu::BindGroup,
    shadow_bind_group: wgpu::BindGroup,
    rings: [Option<OverlayRing>; 4],
    /// Quads staged per lane, indexed by [`EntityOverlayLane::slot`].
    lane_quads: [usize; 4],
    /// `Options.glintSpeed` — the `setupGlintTexturing` clock scale.
    glint_speed: f32,
    /// `Options.glintStrength` — `GlintAlpha`, the fragment fade.
    glint_strength: f32,
}

impl EntityOverlayPass {
    /// Build one pipeline per lane against `target_format` with the composed
    /// pass's depth contract.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_format: wgpu::TextureFormat,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("entity-overlay-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<
                            EntityOverlayUniforms,
                        >() as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("entity-overlay-pipeline-layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("entity-overlay-wgsl"),
            source: wgpu::ShaderSource::Wgsl(ENTITY_OVERLAY_WGSL.into()),
        });
        let pipelines = EntityOverlayLane::ALL.map(|lane| {
            let state = lane.pipeline_state();
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(lane.label()),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[Some(ENTITY_OVERLAY_VERTEX_LAYOUT)],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    // A culled overlay would drop exactly the shells the
                    // double-sided base entity stream just painted.
                    cull_mode: state.cull,
                    ..wgpu::PrimitiveState::default()
                },
                // `COLOR_WRITE`: depth-tested against the base pass, never
                // written, so one additive layer can never occlude another.
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: ENTITY_OVERLAY_DEPTH_FORMAT,
                    depth_write_enabled: Some(state.depth_write),
                    depth_compare: Some(state.depth_compare),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(lane.fragment_entry()),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_format,
                        blend: Some(state.blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: pipeline_cache,
            })
        });
        let uniforms = EntityOverlayUniforms::default();
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("entity-overlay-uniforms"),
            size: std::mem::size_of::<EntityOverlayUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&uniform_buffer, 0, bytemuck::bytes_of(&uniforms));
        // `misc/enchanted_glint_entity.png` is a `TextureStateShard(loc, blur =
        // true, mipmap = false)` under GL's default repeat wrap: linear
        // filtering, no mip chain, and the scrolled UV tiles.
        let glint_sampler = device.create_sampler(&linear_color_sampler(wgpu::AddressMode::Repeat));
        // The emissive lane samples the entity atlas, exactly like the lit
        // overlay stream it replaces.
        let atlas_sampler =
            device.create_sampler(&pixel_art_sampler(wgpu::AddressMode::ClampToEdge));
        // A 1x1 white texel keeps both bind groups valid before the first
        // upload. Neither lane draws until its real texture is bound, so the
        // fallback can never paint anything visible.
        let fallback = create_srgb_color_texture(device, "entity-overlay-fallback", 1, 1, 1);
        write_rgba8_subresource(
            queue,
            fallback.as_image_copy(),
            fallback.size(),
            &[255, 255, 255, 255],
        );
        let fallback_view = fallback.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = |view: &wgpu::TextureView, sampler: &wgpu::Sampler, label: &str| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uniform_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                ],
            })
        };
        let glint_bind_group =
            bind_group(&fallback_view, &glint_sampler, "entity-overlay-glint-bg");
        let atlas_bind_group =
            bind_group(&fallback_view, &atlas_sampler, "entity-overlay-atlas-bg");
        // `misc/shadow.png` carries `{"texture": {"clamp": true}}`: GL clamps
        // to edge and filters linearly (`TextureStateShard(loc, blur = false,
        // mipmap = false)`). The lane's pre-upload binding is the procedural
        // disc, not the 1x1 texel the other lanes retire: a shadow is a
        // *shape*, and a white texel would paint the whole cell opaque black.
        let shadow_sampler =
            device.create_sampler(&linear_color_sampler(wgpu::AddressMode::ClampToEdge));
        let shadow_disc = crate::vanilla_world_assets::procedural_entity_shadow_texture();
        let shadow_texture = create_linear_data_texture(
            device,
            "entity-overlay-shadow-fallback",
            shadow_disc.width,
            shadow_disc.height,
            1,
        );
        write_rgba8_subresource(
            queue,
            shadow_texture.as_image_copy(),
            shadow_texture.size(),
            &shadow_disc.rgba,
        );
        let shadow_fallback_view =
            shadow_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let shadow_bind_group = bind_group(
            &shadow_fallback_view,
            &shadow_sampler,
            "entity-overlay-shadow-bg",
        );
        Self {
            layout,
            pipelines,
            uniform_buffer,
            uniforms,
            glint_sampler,
            atlas_sampler,
            shadow_sampler,
            glint_resident: false,
            atlas_resident: false,
            shadow_resident: false,
            glint_bind_group,
            atlas_bind_group,
            shadow_bind_group,
            rings: [None, None, None, None],
            lane_quads: [0; 4],
            glint_speed: DEFAULT_GLINT_SPEED,
            glint_strength: DEFAULT_GLINT_STRENGTH,
        }
    }

    fn bind_group(
        &self,
        device: &wgpu::Device,
        view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
        label: &str,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        })
    }

    /// Upload `misc/enchanted_glint_entity.png`. Returns `false` for a
    /// malformed image, in which case the lane keeps its fallback binding and
    /// paints nothing.
    ///
    /// The sheet is bound as **raw gamma bytes** (`Rgba8Unorm`): vanilla's
    /// `rendertype_armor_entity_glint.fsh` samples the display value and
    /// `GLINT_TRANSPARENCY` squares it, so an `Rgba8UnormSrgb` upload would
    /// decode the texel once in hardware and the blend would square the decoded
    /// value a second time (`texel_srgb^4.4 · fade²`).
    pub fn upload_glint_texture(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> bool {
        if width == 0 || height == 0 || rgba.len() != (width as usize * height as usize * 4) {
            return false;
        }
        let texture = create_linear_data_texture(device, "entity-overlay-glint", width, height, 1);
        write_rgba8_subresource(queue, texture.as_image_copy(), texture.size(), rgba);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.glint_bind_group = self.bind_group(
            device,
            &view,
            &self.glint_sampler,
            "entity-overlay-glint-bg",
        );
        self.glint_resident = true;
        true
    }

    /// Upload `misc/shadow.png`. Returns `false` for a malformed image, in
    /// which case the lane keeps its procedural-disc binding.
    ///
    /// The sheet is bound as **raw gamma bytes** (`Rgba8Unorm`) like the glint:
    /// its rgb is `#000000` and its alpha is the whole shadow, so nothing may
    /// cross an sRGB decode on the way to the blend.
    pub fn set_entity_shadow_texture(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> bool {
        if width == 0 || height == 0 || rgba.len() != (width as usize * height as usize * 4) {
            return false;
        }
        let texture = create_linear_data_texture(device, "entity-overlay-shadow", width, height, 1);
        write_rgba8_subresource(queue, texture.as_image_copy(), texture.size(), rgba);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.shadow_bind_group = self.bind_group(
            device,
            &view,
            &self.shadow_sampler,
            "entity-overlay-shadow-bg",
        );
        self.shadow_resident = true;
        true
    }

    /// Bind the entity atlas the emissive layers resolve their windows in.
    pub fn set_entity_atlas(&mut self, device: &wgpu::Device, texture: &wgpu::Texture) {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.atlas_bind_group = self.bind_group(
            device,
            &view,
            &self.atlas_sampler,
            "entity-overlay-atlas-bg",
        );
        self.atlas_resident = true;
    }

    /// `true` once the standalone glint texture is resident.
    pub fn glint_loaded(&self) -> bool {
        self.glint_resident
    }

    /// `true` once the entity atlas is bound.
    pub fn atlas_loaded(&self) -> bool {
        self.atlas_resident
    }

    /// `true` once `misc/shadow.png` itself is resident. A `false` here means
    /// the lane is painting the procedural radial disc, so a degraded install
    /// is visible in diagnostics rather than passing as a clean load.
    pub fn shadow_texture_resident(&self) -> bool {
        self.shadow_resident
    }

    /// The uniform `write_frame_uniforms` last uploaded.
    pub fn uniforms(&self) -> EntityOverlayUniforms {
        self.uniforms
    }

    /// Quad counts of the three additive lanes currently staged,
    /// `(armor glint, emissive, energy swirl)`.
    ///
    /// [`EntityOverlayLane::EntityShadow`] is reported by
    /// [`Self::shadow_quad_count`]: it is an alpha composite, not an additive
    /// lane, and the tuple is what the additive-lane diagnostics read.
    pub fn quad_counts(&self) -> (usize, usize, usize) {
        (self.lane_quads[0], self.lane_quads[1], self.lane_quads[2])
    }

    /// Quads staged on [`EntityOverlayLane::EntityShadow`].
    pub fn shadow_quad_count(&self) -> usize {
        self.lane_quads[EntityOverlayLane::EntityShadow.slot()]
    }

    /// Index counts currently staged, `(armor glint, emissive, energy swirl)`.
    pub fn index_counts(&self) -> (u32, u32, u32) {
        (
            self.rings[0].as_ref().map_or(0, |ring| ring.index_count),
            self.rings[1].as_ref().map_or(0, |ring| ring.index_count),
            self.rings[2].as_ref().map_or(0, |ring| ring.index_count),
        )
    }

    /// Stage one frame of overlay facts into the four rings. An empty list
    /// clears every lane exactly once — no overlay geometry is ever invented
    /// for an entity whose facts carry none.
    pub fn stage(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        overlays: &[EntityAdditiveOverlay<'_>],
    ) {
        let geometry = EntityOverlayGeometry::build(overlays);
        self.lane_quads = [0, 0, 0, 0];
        self.lane_quads[EntityOverlayLane::ArmorGlint.slot()] = geometry.quad_counts().0;
        self.lane_quads[EntityOverlayLane::Emissive.slot()] = geometry.quad_counts().1;
        self.lane_quads[EntityOverlayLane::EnergySwirl.slot()] = geometry.quad_counts().2;
        self.lane_quads[EntityOverlayLane::EntityShadow.slot()] = geometry.shadow_quad_count();
        for lane in EntityOverlayLane::ALL {
            let (vertices, indices) = match lane {
                EntityOverlayLane::ArmorGlint => {
                    (&geometry.glint_vertices, &geometry.glint_indices)
                }
                EntityOverlayLane::Emissive => {
                    (&geometry.emissive_vertices, &geometry.emissive_indices)
                }
                EntityOverlayLane::EnergySwirl => (
                    &geometry.energy_swirl_vertices,
                    &geometry.energy_swirl_indices,
                ),
                EntityOverlayLane::EntityShadow => {
                    (&geometry.shadow_vertices, &geometry.shadow_indices)
                }
            };
            if indices.is_empty() {
                if let Some(ring) = self.rings[lane.slot()].as_mut() {
                    ring.index_count = 0;
                }
                continue;
            }
            let ring = self.rings[lane.slot()].get_or_insert_with(|| OverlayRing {
                vertices: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(lane.label()),
                    size: (vertices.len() * std::mem::size_of::<EntityOverlayVertex>()) as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                indices: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(lane.label()),
                    size: (indices.len() * std::mem::size_of::<u32>()) as u64,
                    usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                vertex_capacity: vertices.len(),
                index_capacity: indices.len(),
                index_count: 0,
            });
            ring.write(device, queue, lane.label(), vertices, indices);
        }
    }

    /// Write the per-frame matrix from the supplied camera/fog state. Called
    /// once per frame — the scroll is a wall clock, not a staging event, so
    /// the 20 Hz entity staging cadence never freezes it.
    pub fn write_frame_uniforms(
        &mut self,
        queue: &wgpu::Queue,
        view_proj: [[f32; 4]; 4],
        camera_pos: [f32; 3],
        clock_secs: f32,
        fog: (f32, f32),
    ) {
        let uniforms = overlay_uniforms(
            view_proj,
            camera_pos,
            clock_secs,
            fog,
            (self.glint_speed, self.glint_strength),
        );
        self.uniforms = uniforms;
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));
    }

    /// Feed the two vanilla glint options: `Options.glintSpeed` (the
    /// `setupGlintTexturing` clock scale) and `Options.glintStrength`
    /// (`GlintAlpha`).
    ///
    /// Without a call the lane keeps [`DEFAULT_GLINT_OPTIONS`], so a caller that
    /// has no settings source still renders the shipped appearance. A value the
    /// slider cannot produce sanitizes to the shipped default instead of
    /// poisoning the matrix.
    pub fn set_glint_options(&mut self, speed: f32, strength: f32) {
        self.glint_speed = glint_speed_or_default(speed);
        self.glint_strength = glint_strength_or_default(strength);
    }

    /// The `(Options.glintSpeed, Options.glintStrength)` pair this pass holds.
    pub fn glint_options(&self) -> (f32, f32) {
        (self.glint_speed, self.glint_strength)
    }

    /// Record both lanes into the composed world pass. Returns how many draws
    /// were emitted so the caller can report diagnostics.
    pub fn encode(&self, pass: &mut wgpu::RenderPass<'_>) -> u64 {
        let mut draws = 0;
        for lane in EntityOverlayLane::ALL {
            let Some(ring) = self.rings[lane.slot()].as_ref() else {
                continue;
            };
            if ring.index_count == 0 {
                continue;
            }
            // A lane whose real texture never loaded paints nothing: the
            // fallback texel is not a substitute for a missing vanilla asset.
            // The shadow lane is the exception by design — its pre-upload
            // binding is the procedural `shadow.png` disc, so a frame without
            // the jar sheet paints vanilla's shape and reports the degradation
            // through `shadow_texture_resident`.
            let bind_group = match lane {
                EntityOverlayLane::ArmorGlint if self.glint_resident => &self.glint_bind_group,
                EntityOverlayLane::Emissive | EntityOverlayLane::EnergySwirl
                    if self.atlas_resident =>
                {
                    &self.atlas_bind_group
                }
                EntityOverlayLane::EntityShadow => &self.shadow_bind_group,
                _ => continue,
            };
            pass.set_pipeline(&self.pipelines[lane.slot()]);
            pass.set_bind_group(0, bind_group, &[]);
            pass.set_vertex_buffer(0, ring.vertices.slice(..));
            pass.set_index_buffer(ring.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..ring.index_count, 0, 0..1);
            draws += 1;
        }
        draws
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use megu_client_mesh::entity_rig::{
        build_entity_rig_mesh_with_pose, classify_entity_rig, EntityRigPose,
    };

    const IDENTITY: [[f32; 4]; 4] = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];

    /// The lane ships the vanilla options until a caller forwards its own, and
    /// `overlay_uniforms` is the only place either option enters the uniform:
    /// `glint.w` is `GlintAlpha`, `glint.xy` is the clock scaled by
    /// `glintSpeed`.
    #[test]
    fn custom_glint_options_reach_the_uniform_buffer() {
        let defaults = overlay_uniforms(IDENTITY, [0.0; 3], 1.0, (0.0, 0.0), DEFAULT_GLINT_OPTIONS);
        assert_eq!(DEFAULT_GLINT_OPTIONS, (0.5, 0.75));
        assert!((defaults.glint[3] - 0.75).abs() < 1e-6);

        // A custom strength is the whole of `GlintAlpha`; the entity scale and
        // the clock keep their own owners.
        let stronger = overlay_uniforms(IDENTITY, [0.0; 3], 1.0, (0.0, 0.0), (0.5, 1.0));
        assert!((stronger.glint[3] - 1.0).abs() < 1e-6);
        let weaker = overlay_uniforms(IDENTITY, [0.0; 3], 1.0, (0.0, 0.0), (0.5, 0.25));
        assert!((weaker.glint[3] - 0.25).abs() < 1e-6);
        assert_eq!(stronger.glint[2], GlintVariant::Armor.scale());

        // A custom speed scales the `setupGlintTexturing` clock: at one second
        // the phase is `ms · speed · 8`, so four times the speed advances the
        // translation by four times as much.
        let slow = overlay_uniforms(IDENTITY, [0.0; 3], 1.0, (0.0, 0.0), (0.125, 0.75));
        let fast = overlay_uniforms(IDENTITY, [0.0; 3], 1.0, (0.0, 0.0), (0.5, 0.75));
        let slow_scroll = glint_scroll(1_000, 0.125);
        assert!((slow.glint[0] + slow_scroll[0]).abs() < 1e-6);
        assert!((slow.glint[1] - slow_scroll[1]).abs() < 1e-6);
        assert!(fast.glint[0].abs() > (slow.glint[0].abs() * 3.5));
        assert!((fast.glint[1] - (slow.glint[1] * 4.0)).abs() < 1e-6);

        // A value the slider cannot produce falls back to the shipped default
        // rather than pinning the matrix at zero.
        let degenerate = overlay_uniforms(
            IDENTITY,
            [0.0; 3],
            1.0,
            (0.0, 0.0),
            (f32::NAN, f32::INFINITY),
        );
        assert_eq!(degenerate.glint[0], fast.glint[0]);
        assert_eq!(degenerate.glint[1], fast.glint[1]);
        assert!((degenerate.glint[3] - 0.75).abs() < 1e-6);
        // Strength cannot exceed one: `GlintAlpha` is a fade.
        let clamped = overlay_uniforms(IDENTITY, [0.0; 3], 1.0, (0.0, 0.0), (0.5, 4.0));
        assert!((clamped.glint[3] - 1.0).abs() < 1e-6);
    }

    /// `RenderType.energy_swirl` (`gfh.b(tex, u, v)`): `additive_transparency`
    /// is `blendFunc(ONE, ONE)`, the composite write-mask default `aA` keeps
    /// colour *and* depth writes on (unlike the eyes/glint lanes whose
    /// `COLOR_WRITE` shard drops depth), the default `LEQUAL` depth test
    /// stays, and `av` disables culling.
    #[test]
    fn energy_swirl_lane_matches_vanilla_render_type() {
        let state = EntityOverlayLane::EnergySwirl.pipeline_state();
        assert_eq!(state.blend.color.src_factor, wgpu::BlendFactor::One);
        assert_eq!(state.blend.color.dst_factor, wgpu::BlendFactor::One);
        assert_eq!(state.blend.alpha.src_factor, wgpu::BlendFactor::One);
        assert_eq!(state.blend.alpha.dst_factor, wgpu::BlendFactor::One);
        assert!(
            state.depth_write,
            "energy_swirl carries no write-mask shard, so the default aA writes depth"
        );
        assert_eq!(state.depth_compare, wgpu::CompareFunction::LessEqual);
        assert_eq!(state.cull, None);
        assert_eq!(
            EntityOverlayLane::EnergySwirl.fragment_entry(),
            "energy_swirl_fs"
        );
        // The eyes lane keeps its own contract: additive but depth-read-only.
        assert!(!EntityOverlayLane::Emissive.pipeline_state().depth_write);
    }

    /// `gfh.<clinit>`: the three glint render types bind the `EQUAL` depth test
    /// (`gfg.ax`, `"=="`/514) with the `COLOR_WRITE` mask, while `eyes` and
    /// `energy_swirl` bind no depth-test shard at all and keep the
    /// `CompositeRenderType` default `LEQUAL`.
    #[test]
    fn glint_lanes_depth_test_equal_while_eyes_and_swirl_stay_lequal() {
        let glint = EntityOverlayLane::ArmorGlint.pipeline_state();
        assert_eq!(glint.depth_compare, wgpu::CompareFunction::Equal);
        assert!(!glint.depth_write, "COLOR_WRITE keeps depth read-only");
        assert_eq!(glint.cull, None);
        for lane in [EntityOverlayLane::Emissive, EntityOverlayLane::EnergySwirl] {
            assert_eq!(
                lane.pipeline_state().depth_compare,
                wgpu::CompareFunction::LessEqual,
                "{} binds no depth-test shard",
                lane.label()
            );
        }
        assert_eq!(
            EntityOverlayLane::ArmorGlint.depth_compare(),
            wgpu::CompareFunction::Equal
        );
    }

    /// A foil world item rides the glint lane verbatim: model-space UVs, white
    /// vertex colour, no `TextureMat` scroll, and the same standalone glint
    /// sheet the armor pass binds.
    #[test]
    fn foil_world_items_stage_on_the_entity_glint_lane() {
        use megu_client_mesh::vanilla_plus_3d::ExtrudedQuad;
        let mesh = ExtrudedMesh {
            quads: vec![ExtrudedQuad {
                positions: [
                    [0.0, 0.0, 0.0],
                    [0.125, 0.0, 0.0],
                    [0.125, 0.125, 0.0],
                    [0.0, 0.125, 0.0],
                ],
                normal: [0.0, 0.0, 1.0],
                uv: [[0.0, 0.5], [0.25, 0.5], [0.25, 0.75], [0.0, 0.75]],
                tint_index: 0,
            }],
        };
        let overlay = entity_glint_overlay(&mesh, [4.0, 65.0, -2.0]);
        assert_eq!(overlay.lane, EntityOverlayLane::ArmorGlint);
        assert_eq!(overlay.uv, None, "the glint sheet is bound standalone");
        assert_eq!(overlay.tint, [1.0, 1.0, 1.0]);
        assert_eq!(overlay.scroll, [0.0, 0.0]);

        let geometry = EntityOverlayGeometry::build(&[overlay]);
        assert_eq!(geometry.quad_counts(), (1, 0, 0));
        assert_eq!(geometry.glint_vertices[0].position, [4.0, 65.0, -2.0]);
        // Model UVs reach the stage untouched, and the glint stage ignores the
        // vertex colour (`rendertype_armor_entity_glint.fsh` samples only).
        assert_eq!(geometry.glint_vertices[1].uv, [0.25, 0.5]);
        assert_eq!(geometry.glint_vertices[1].tint, [1.0, 1.0, 1.0, 1.0]);
    }

    /// `EntityOverlayKind::CreeperCharge` is the only kind the energy-swirl
    /// lane paints: the powered-creeper fact must not also ride the lit
    /// entity stream or the eyes lane.
    #[test]
    fn creeper_charge_routes_only_to_the_energy_swirl_lane() {
        let layers = EntityVisualLayers {
            overlays: vec![EntityOverlayLayer {
                uv: [0.1, 0.1, 0.2, 0.2],
                tint: [128.0 / 255.0; 3],
                emissive: false,
                inflated: 0.0,
                kind: EntityOverlayKind::CreeperCharge,
            }],
            ..EntityVisualLayers::default()
        };
        assert_eq!(energy_swirl_overlays(&layers).count(), 1);
        assert_eq!(emissive_overlays(&layers).count(), 0);
        assert_eq!(lit_overlays(&layers).count(), 0);
    }

    /// `gog.a`: the charge re-renders the creeper model through
    /// `RenderType.energy_swirl` with `TextureMat` scroll
    /// `u = v = (age * 0.01) % 1` — `build` must translate the model UV,
    /// wrap it back into `[0, 1)` (the vanilla `REPEAT` sampler), then
    /// resolve the armor sheet's atlas window, and bake vanilla's
    /// `-8355712` (`0xFF808080`) vertex tint on all four channels' alpha.
    #[test]
    fn energy_swirl_geometry_scrolls_wraps_and_tints() {
        use megu_client_mesh::vanilla_plus_3d::ExtrudedQuad;
        let mesh = ExtrudedMesh {
            quads: vec![ExtrudedQuad {
                positions: [
                    [0.0, 0.0, 0.0],
                    [1.0, 0.0, 0.0],
                    [1.0, 1.0, 0.0],
                    [0.0, 1.0, 0.0],
                ],
                normal: [0.0, 1.0, 0.0],
                uv: [[0.5, 0.5], [0.9, 0.5], [0.9, 0.9], [0.5, 0.9]],
                tint_index: 0,
            }],
        };
        let overlay = EntityAdditiveOverlay {
            mesh: &mesh,
            origin: [10.0, 64.0, -2.0],
            uv: Some([0.2, 0.2, 0.4, 0.4]),
            tint: [128.0 / 255.0; 3],
            scroll: [0.6, 0.6],
            lane: EntityOverlayLane::EnergySwirl,
        };
        let geometry = EntityOverlayGeometry::build(&[overlay]);
        assert_eq!(geometry.quad_counts(), (0, 0, 1));
        // Vertex 1: model uv (0.9, 0.5) + scroll 0.6 -> (0.5, 0.1) after
        // `rem_euclid`; window [0.2, 0.2]-[0.4, 0.4] -> (0.3, 0.22).
        let staged = geometry.energy_swirl_vertices[1];
        assert_eq!(staged.position, [11.0, 64.0, -2.0]);
        assert!((staged.uv[0] - 0.3).abs() < 1e-6, "uv {:?}", staged.uv);
        assert!((staged.uv[1] - 0.22).abs() < 1e-6, "uv {:?}", staged.uv);
        let expected_tint = [128.0 / 255.0, 128.0 / 255.0, 128.0 / 255.0, 1.0];
        assert_eq!(staged.tint, expected_tint);
        assert_eq!(geometry.energy_swirl_indices.len(), 6);
    }

    // -----------------------------------------------------------------------
    // `HumanoidArmorLayer.renderTrim` shells
    // -----------------------------------------------------------------------

    /// An overlay layer shaped the way the appearance atlas emits a
    /// `renderTrim` pass.
    fn trim_layer(kind: EntityOverlayKind) -> EntityOverlayLayer {
        EntityOverlayLayer {
            uv: [0.25, 0.25, 0.5, 0.5],
            tint: [1.0; 3],
            emissive: false,
            inflated: 0.0,
            kind,
        }
    }

    fn zombie_rig(pose: EntityRigPose) -> ExtrudedMesh {
        let spec = classify_entity_rig(124).expect("zombie rig");
        build_entity_rig_mesh_with_pose(spec, pose)
    }

    /// `HumanoidArmorLayer.renderTrim` re-renders one slot model per trimmed
    /// piece, so the rig's trim shells split per `ARMOR_SLOT_*` bit and a trim
    /// overlay only ever paints its own slot's shells. A single
    /// layer-1-wide trim kind would paint a helmet's pattern across the
    /// chestplate of the same wearer.
    #[test]
    fn trim_overlay_kinds_paint_their_own_slot_shell() {
        let rig = zombie_rig(EntityRigPose {
            armor_visible: true,
            armor_trim_slots: ARMOR_SLOT_HEAD
                | ARMOR_SLOT_CHEST
                | ARMOR_SLOT_LEGS
                | ARMOR_SLOT_FEET,
            ..EntityRigPose::default()
        });
        let shells = EntityArmorShells::from_rig(&rig);
        for (kind, index, slot) in [
            (EntityOverlayKind::ArmorTrimHead, 0, ARMOR_SLOT_HEAD),
            (EntityOverlayKind::ArmorTrimChest, 1, ARMOR_SLOT_CHEST),
            (EntityOverlayKind::ArmorTrimLegs, 2, ARMOR_SLOT_LEGS),
            (EntityOverlayKind::ArmorTrimFeet, 3, ARMOR_SLOT_FEET),
        ] {
            assert_eq!(
                armor_trim_shell_layer(kind),
                Some(slot),
                "{kind:?} must name its own armor slot"
            );
            let mesh = shells
                .for_layer(&trim_layer(kind))
                .expect("a trim layer paints a shell");
            assert!(
                std::ptr::eq(mesh, &shells.trim[index]),
                "{kind:?} must paint the slot's own trim shells"
            );
            assert!(!mesh.quads.is_empty(), "{kind:?} shell has geometry");
            assert!(
                mesh.quads
                    .iter()
                    .all(|quad| armor_trim_slot(quad.tint_index) == Some(slot)),
                "{kind:?} must not carry another slot's quads"
            );
        }
        // The armor sheets keep their own models — the trim kinds do not
        // re-route them.
        assert!(std::ptr::eq(
            shells
                .for_layer(&trim_layer(EntityOverlayKind::ArmorLayer1))
                .expect("layer-1 sheet"),
            &shells.outer
        ));
        assert!(std::ptr::eq(
            shells
                .for_layer(&trim_layer(EntityOverlayKind::ArmorLayer2))
                .expect("layer-2 sheet"),
            &shells.leggings
        ));
        // `CapeLayer` is a *part* layer, not a whole-model layer: it answers the
        // cloak shell the rig marked. Answering `None` made every caller fall
        // back to the rig, which painted the cape sheet over the whole player.
        assert!(std::ptr::eq(
            shells
                .for_layer(&trim_layer(EntityOverlayKind::Cape))
                .expect("the cloak shell"),
            &shells.cape
        ));
        assert_eq!(armor_trim_shell_layer(EntityOverlayKind::Cape), None);
    }

    /// The base entity row may only draw the body: `renderTrim`'s shells stand
    /// [`ARMOR_TRIM_SHELL_OFFSET`](megu_client_mesh::entity_rig::ARMOR_TRIM_SHELL_OFFSET)
    /// proud of the armor plate, so leaving them on the rig painted the
    /// wearer's **skin** across a shell in front of the armor — the armor-trim
    /// skin bleed.
    #[test]
    fn the_base_rig_never_carries_trim_shells() {
        let rig = zombie_rig(EntityRigPose {
            armor_visible: true,
            armor_trim_slots: ARMOR_SLOT_HEAD | ARMOR_SLOT_LEGS,
            ..EntityRigPose::default()
        });
        let rig_quads = rig.quads.len();
        let shells = EntityArmorShells::from_rig(&rig);
        assert!(!shells.trim[0].quads.is_empty(), "head trim shells");
        assert!(shells.trim[1].quads.is_empty(), "no chestplate trim");
        assert!(!shells.trim[2].quads.is_empty(), "leggings trim shells");
        assert!(shells.trim[3].quads.is_empty(), "no boot trim");

        let trim_quads: usize = shells.trim.iter().map(|mesh| mesh.quads.len()).sum();
        let body = without_armor_trim_shells(rig);
        assert!(trim_quads > 0, "the fixture wears trims");
        assert_eq!(
            body.quads.len(),
            rig_quads - trim_quads,
            "the body drops exactly the trim shells"
        );
        assert!(
            body.quads
                .iter()
                .all(|quad| armor_trim_slot(quad.tint_index).is_none()),
            "no trim shell survives on the base rig"
        );
        assert!(
            !shells.worn.quads.is_empty(),
            "the armor sheets still own their own shells"
        );
    }

    /// An untrimmed rig owns no trim shells at all and is returned untouched —
    /// `renderTrim` costs nothing for a wearer without the component.
    #[test]
    fn an_untrimmed_rig_owns_no_trim_shells() {
        let rig = zombie_rig(EntityRigPose {
            armor_visible: true,
            armor_slots: ARMOR_SLOT_HEAD | ARMOR_SLOT_CHEST | ARMOR_SLOT_LEGS | ARMOR_SLOT_FEET,
            ..EntityRigPose::default()
        });
        let quads = rig.quads.len();
        let shells = EntityArmorShells::from_rig(&rig);
        assert!(shells.trim.iter().all(|mesh| mesh.quads.is_empty()));
        assert!(
            shells
                .for_layer(&trim_layer(EntityOverlayKind::ArmorTrimHead))
                .is_some_and(|mesh| mesh.quads.is_empty()),
            "a trim layer on an untrimmed rig paints nothing"
        );
        assert_eq!(
            without_armor_trim_shells(rig).quads.len(),
            quads,
            "an untrimmed rig is returned unchanged"
        );
    }
}
