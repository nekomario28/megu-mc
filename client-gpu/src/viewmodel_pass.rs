// SPDX-License-Identifier: LGPL-3.0-or-later

use std::borrow::Cow;
use std::f32::consts::{PI, TAU};
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};

use crate::gpu_texture::{
    create_linear_data_texture, create_srgb_color_texture, linear_color_sampler, pixel_art_sampler,
    write_rgba8_subresource,
};
use crate::held_item_model::{
    HeldAxis, HeldElement, HeldElementRotation, HeldFaceDirection, HeldItemModel,
    HeldItemModelIndex, HeldModelBox, HeldModelKind, HeldSideElement, HeldSideFace,
    ItemDisplayTransform, MODEL_UNITS_PER_BLOCK,
};
use crate::item_visuals_3d::{resolve_builtin_entity_item_mesh, third_person_hand_pose};
use crate::renderer::{FirstPersonUseKind, FirstPersonViewmodel};

pub const VIEWMODEL_MAX_VERTICES: usize = 256;
pub const VIEWMODEL_MAX_INDICES: usize = 384;

const ARM_SKIN_SIZE: u32 = 64;
const FULL_FACE_UVS: [[f32; 4]; 6] = [[0.0, 0.0, 1.0, 1.0]; 6];

/// Per-face UV rects `[u0, v0, u1, v1]` for a held block item, in
/// [`GeometryWriter::append_box`]'s face order — `up`, `down`, `east`,
/// `west`, `south`, `north`, the same order [`ArmModel::face_uvs`] documents.
///
/// This is IR-3: vanilla's block models carry a `faces` table per element, so
/// a grass block, log, furnace or crafting table shows a distinct top, front
/// and side texture in first person instead of one sprite stretched over all
/// six faces. The rects live in the same normalised space the vertex UVs
/// already occupy — the draw pass still multiplies them by the `uv_rect`
/// uniform — so a caller binding a per-face atlas supplies absolute rects and
/// passes `uv_rect = None` (the full surface). `None`/`UNIFORM` reproduces the
/// pre-IR-3 single-rect behaviour exactly.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeldFaceUvs(pub [[f32; 4]; 6]);

impl HeldFaceUvs {
    /// Every face shares one rect — the legacy uniform mapping.
    pub const UNIFORM: Self = Self(FULL_FACE_UVS);

    /// Build from six rects, rejecting non-finite or inverted entries.
    pub fn new(rects: [[f32; 4]; 6]) -> Option<Self> {
        rects
            .iter()
            .all(|rect| {
                rect.iter().all(|v| v.is_finite()) && rect[0] <= rect[2] && rect[1] <= rect[3]
            })
            .then_some(Self(rects))
    }

    /// `true` when every face samples the same rect.
    pub fn is_uniform(&self) -> bool {
        self.0.iter().all(|rect| *rect == self.0[0])
    }
}

impl Default for HeldFaceUvs {
    fn default() -> Self {
        Self::UNIFORM
    }
}

/// `light.glsl`'s `minecraft_mix_light` inputs, from `Lighting.<clinit>`.
///
/// `faf.<clinit>` offsets **0-33** set `DIFFUSE_LIGHT_0 = normalize(0.2, 1,
/// -0.7)` and `DIFFUSE_LIGHT_1 = normalize(-0.2, 1, 0.7)`; the level pass that
/// draws the hand keeps those two (only `setupGui3DDiffuseLighting` replaces
/// them, and that is the GUI item pass). `assets/minecraft/shaders/include/
/// light.glsl` then computes
/// `min(1, (max(0, dot(L0, n)) + max(0, dot(L1, n))) * MINECRAFT_LIGHT_POWER +
/// MINECRAFT_AMBIENT_LIGHT)`, with `Normal` pose-transformed on the CPU by
/// `VertexConsumer.putBulkData` (`fbm.a` offsets 15-50 → `PoseStack$Pose
/// .transformNormal`).
///
/// That is why vanilla has no per-direction shade table for a held item: the
/// value is a function of the pose, which is what [`FaceShade`] computes.
/// Values below are the normalised vectors.
const LIGHTING_DIFFUSE_0: [f32; 3] = [0.161_690_4, 0.808_452_1, -0.565_916_4];
const LIGHTING_DIFFUSE_1: [f32; 3] = [-0.161_690_4, 0.808_452_1, 0.565_916_4];
/// `MINECRAFT_LIGHT_POWER` from `light.glsl`.
const MINECRAFT_LIGHT_POWER: f32 = 0.6;
/// `MINECRAFT_AMBIENT_LIGHT` from `light.glsl`.
const MINECRAFT_AMBIENT_LIGHT: f32 = 0.4;


/// Skin sheet column and row where vanilla's right-arm unwrap starts
/// (`CubeListBuilder.texOffs(40, 16)` for both the `player` and `player_slim`
/// models).
const ARM_SKIN_U: u32 = 40;
const ARM_SKIN_V: u32 = 16;

/// `left_arm`'s `texOffs(32, 48)` in `PlayerModel.createMesh` (`fwp.a`): the
/// left arm unwraps from its own sheet region — vanilla does not mirror the
/// right arm's UVs onto it.
const LEFT_ARM_SKIN_U: u32 = 32;
const LEFT_ARM_SKIN_V: u32 = 48;

/// `right_sleeve`/`left_sleeve` `texOffs` for the `PlayerModelPart` overlay
/// pass in `PlayerModel.createMesh` (`fwp.a`): `(40, 32)` and `(48, 48)`.
const RIGHT_SLEEVE_SKIN_U: u32 = 40;
const RIGHT_SLEEVE_SKIN_V: u32 = 32;
const LEFT_SLEEVE_SKIN_U: u32 = 48;
const LEFT_SLEEVE_SKIN_V: u32 = 48;

/// Vanilla `HumanoidArm`.
///
/// `renderPlayerArm` and the item helpers are written once for the right arm
/// and mirror every `X` term through this sign, so the left arm is the same
/// code path rather than a second pose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandArm {
    /// Vanilla right arm, `f = 1.0`.
    Right,
    /// Vanilla left arm, `f = -1.0`.
    Left,
}

impl HandArm {
    /// `float f = arm != HumanoidArm.LEFT ? 1.0F : -1.0F`.
    pub const fn sign(self) -> f32 {
        match self {
            Self::Right => 1.0,
            Self::Left => -1.0,
        }
    }
}

/// Vanilla `PlayerModel` arm structure, from `PlayerModel.createMesh`.
///
/// The wide (`player`) model uses a `(-3, -2, -2, 4, 12, 4)` cuboid on a
/// `(-5, 2, 0)` pivot; the slim (`player_slim`) model uses a
/// `(-2, -2, -2, 3, 12, 4)` cuboid on a `(-5, 2.5, 0)` pivot. Both unwrap from
/// the same skin origin, so the arm skin rects differ with the width too.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ArmModel {
    /// `player`: a 4×12×4 pixel arm.
    #[default]
    Wide,
    /// `player_slim`: a 3×12×4 pixel arm.
    Slim,
}

/// Vanilla arm cuboid size in skin pixels; 16 pixels are one block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArmDimensions {
    /// Cuboid width in skin pixels (`X`).
    pub width: u32,
    /// Cuboid height in skin pixels (`Y`).
    pub height: u32,
    /// Cuboid depth in skin pixels (`Z`).
    pub depth: u32,
}

impl ArmModel {
    /// `CubeListBuilder.addBox` dimensions for the model.
    pub const fn dimensions(self) -> ArmDimensions {
        match self {
            Self::Wide => ArmDimensions {
                width: 4,
                height: 12,
                depth: 4,
            },
            Self::Slim => ArmDimensions {
                width: 3,
                height: 12,
                depth: 4,
            },
        }
    }

    /// Half extents in blocks, matching the symmetric box `append_box` emits.
    pub const fn half_extents(self) -> [f32; 3] {
        let ArmDimensions {
            width,
            height,
            depth,
        } = self.dimensions();
        [
            width as f32 / 32.0,
            height as f32 / 32.0,
            depth as f32 / 32.0,
        ]
    }

    /// `PartPose.offset` plus the cuboid centre, in blocks.
    ///
    /// Vanilla renders the part with `translateAndRotate` (the pivot) and builds
    /// the cuboid from an origin that is not centred on it; folding both into a
    /// single offset lets the pass keep a symmetric box and still land the arm
    /// where the model puts it.
    pub const fn part_offset(self) -> [f32; 3] {
        match self {
            Self::Wide => [-6.0 / 16.0, 6.0 / 16.0, 0.0],
            Self::Slim => [-5.5 / 16.0, 6.5 / 16.0, 0.0],
        }
    }

    /// Per-face skin rects in `append_box` order for the right arm, normalised
    /// to the sheet.
    pub const fn face_uvs(self) -> [[f32; 4]; 6] {
        arm_face_uvs_at(ARM_SKIN_U, ARM_SKIN_V, self.dimensions())
    }

    /// [`Self::face_uvs`] for the physical left arm.
    ///
    /// Vanilla does not mirror the left arm's UVs: `PlayerModel.createMesh`
    /// (`fwp.a`) bakes `left_arm` at its own `texOffs(32, 48)` with an
    /// unmirrored cuboid, so the left arm unwraps from a different sheet
    /// region than the right arm's `(40, 16)`.
    pub const fn face_uvs_left(self) -> [[f32; 4]; 6] {
        arm_face_uvs_at(LEFT_ARM_SKIN_U, LEFT_ARM_SKIN_V, self.dimensions())
    }

    /// [`Self::face_uvs`] for whichever physical arm the chain draws.
    pub const fn face_uvs_for(self, left_arm: bool) -> [[f32; 4]; 6] {
        if left_arm {
            self.face_uvs_left()
        } else {
            self.face_uvs()
        }
    }

    /// Per-face skin rects for the `PlayerModelPart` sleeve overlay pass.
    ///
    /// `right_sleeve`/`left_sleeve` unwrap from their own `texOffs` —
    /// `(40, 32)` and `(48, 48)` — not a fixed offset of the base layer, so
    /// each hand resolves its own origin.
    pub const fn overlay_face_uvs(self, left_arm: bool) -> [[f32; 4]; 6] {
        if left_arm {
            arm_face_uvs_at(LEFT_SLEEVE_SKIN_U, LEFT_SLEEVE_SKIN_V, self.dimensions())
        } else {
            arm_face_uvs_at(RIGHT_SLEEVE_SKIN_U, RIGHT_SLEEVE_SKIN_V, self.dimensions())
        }
    }
}

/// Vanilla box unwrap for an arm cuboid at one `texOffs` origin.
///
/// `ModelPart.Cube` (`fyk$a`) lays the unwrap out as it does for every
/// cuboid: the `y`-max cap sits at `u + depth + width .. u + depth + 2 *
/// width` on the first `depth` rows, the `y`-min cap at `u + depth .. u +
/// depth + width`, and the four side faces fill the `depth + height` rows
/// below in `west, north, east, south` column order. Each `Polygon`
/// (`fyk$b`) assigns its corner UVs to the vertices, which fixes the `U`/`V`
/// orientation stored in each `[u0, v0, u1, v1]` — the caps keep `U`
/// reversed so the skin seams line up with the front face along the hand
/// and shoulder edges.
const fn arm_face_uvs_at(
    origin_u: u32,
    origin_v: u32,
    ArmDimensions {
        width: w,
        height: h,
        depth: d,
    }: ArmDimensions,
) -> [[f32; 4]; 6] {
    let u = origin_u;
    let v = origin_v;
    [
        skin_uv([u + d + w, v, u + d + 2 * w, v + d]), // +Y
        skin_uv([u + d, v + d, u + d + w, v]),         // -Y
        skin_uv([u + d + w, v + d + h, u + 2 * d + w, v + d]), // +X
        skin_uv([u, v + d + h, u + d, v + d]),         // -X
        skin_uv([u + 2 * d + w, v + d + h, u + 2 * d + 2 * w, v + d]), // +Z
        skin_uv([u + d, v + d + h, u + d + w, v + d]), // -Z
    ]
}

const fn skin_uv([u0, v0, u1, v1]: [u32; 4]) -> [f32; 4] {
    let size = ARM_SKIN_SIZE as f32;
    [
        u0 as f32 / size,
        v0 as f32 / size,
        u1 as f32 / size,
        v1 as f32 / size,
    ]
}

// `ItemInHandRenderer` constants. Each one is a `static final` field in the
// 1.21.1 client, so the official name survives next to the obfuscated one
// (`gev.c` … `gev.at`) and the compiler inlines the value at every
// `renderPlayerArm` / `renderArmWithItem` call site. Angles stay in degrees
// until an operation is recorded.
const ITEM_SWING_X_POS_SCALE: f32 = -0.4;
const ITEM_SWING_Y_POS_SCALE: f32 = 0.2;
const ITEM_SWING_Z_POS_SCALE: f32 = -0.2;
const ITEM_HEIGHT_SCALE: f32 = -0.6;
const ITEM_POS_X: f32 = 0.56;
const ITEM_POS_Y: f32 = -0.52;
const ITEM_POS_Z: f32 = -0.72;
const ITEM_PRESWING_ROT_Y: f32 = 45.0;
const ITEM_SWING_X_ROT_AMOUNT: f32 = -80.0;
const ITEM_SWING_Y_ROT_AMOUNT: f32 = -20.0;
const ITEM_SWING_Z_ROT_AMOUNT: f32 = -20.0;
const EAT_JIGGLE_X_ROT_AMOUNT: f32 = 10.0;
const EAT_JIGGLE_Y_ROT_AMOUNT: f32 = 90.0;
const EAT_JIGGLE_Z_ROT_AMOUNT: f32 = 30.0;
const EAT_JIGGLE_X_POS_SCALE: f32 = 0.6;
const EAT_JIGGLE_Y_POS_SCALE: f32 = -0.5;
const EAT_JIGGLE_Z_POS_SCALE: f32 = 0.0;
const EAT_JIGGLE_EXPONENT: f64 = 27.0;
const EAT_EXTRA_JIGGLE_CUTOFF: f32 = 0.8;
const EAT_EXTRA_JIGGLE_SCALE: f32 = 0.1;
const ARM_SWING_X_POS_SCALE: f32 = -0.3;
const ARM_SWING_Y_POS_SCALE: f32 = 0.4;
const ARM_SWING_Z_POS_SCALE: f32 = -0.4;
const ARM_SWING_Y_ROT_AMOUNT: f32 = 70.0;
const ARM_SWING_Z_ROT_AMOUNT: f32 = -20.0;
const ARM_HEIGHT_SCALE: f32 = -0.6;
const ARM_POS_SCALE: f32 = 0.8;
const ARM_POS_X: f32 = 0.8;
const ARM_POS_Z: f32 = -0.9;
const ARM_PRESWING_ROT_Y: f32 = 45.0;
const ARM_PREROTATION_X_OFFSET: f32 = -1.0;
const ARM_PREROTATION_Y_OFFSET: f32 = 3.6;
const ARM_PREROTATION_Z_OFFSET: f32 = 3.5;
const ARM_POSTROTATION_X_OFFSET: f32 = 5.6;
const ARM_ROT_X: f32 = 200.0;
const ARM_ROT_Y: f32 = -135.0;
const ARM_ROT_Z: f32 = 120.0;
const BOW_CHARGE_X_POS_SCALE: f32 = 0.0;
const BOW_CHARGE_Y_POS_SCALE: f32 = 0.0;
const BOW_CHARGE_Z_POS_SCALE: f32 = 0.04;
const BOW_CHARGE_SHAKE_X_SCALE: f32 = 0.0;
const BOW_CHARGE_SHAKE_Y_SCALE: f32 = 0.004;
const BOW_CHARGE_SHAKE_Z_SCALE: f32 = 0.0;
const BOW_CHARGE_Z_SCALE: f32 = 0.2;
const BOW_MIN_SHAKE_CHARGE: f32 = 0.1;

// The charge branches' offsets and tilts are inline literals in the vanilla
// source, recorded here with the value the bytecode loads at each call.
const BOW_OFFSET: [f32; 3] = [-0.2785682, 0.18344387, 0.15731531];
const BOW_TILT_X: f32 = -13.935;
const BOW_TILT_Y: f32 = 35.3;
const CROSSBOW_OFFSET: [f32; 3] = [-0.4785682, -0.094387, 0.05731531];
const CROSSBOW_TILT_X: f32 = -11.935;
const CROSSBOW_TILT_Y: f32 = 65.3;
const SPEAR_OFFSET: [f32; 3] = [-0.5, 0.7, 0.1];
const SPEAR_TILT_X: f32 = -55.0;
const SPEAR_TILT_Y: f32 = 35.3;
const CHARGE_TILT_Z: f32 = -9.785;
/// Closing `Axis.YN.rotationDegrees(i * 45.0F)` of every charge branch.
const CHARGE_FINAL_ROT_Y: f32 = 45.0;

/// Use-curve divisors of the `ItemInHandRenderer` branches that carry their
/// own charge curve. `EAT`/`DRINK` are absent on purpose: their divisor is the
/// used stack's `getUseDuration`, which is item data.
const BOW_USE_TICKS: f32 = 20.0;
/// `CrossbowItem.getChargeDuration` at the unenchanted charge modifier,
/// `Mth.floor(1.25F * 20)` — `item_use.crossbow.charge_ticks` of the graphics
/// facts. Quick Charge shortens the charge duration while `getUseDuration`
/// stays fixed, so the enchanted curve needs the stack's
/// `minecraft:enchantments` level on the wire, which
/// [`FirstPersonViewmodel`] does not carry yet; without it this is the value.
const CROSSBOW_CHARGE_TICKS: f32 = 25.0;
/// `CrossbowItem.getUseDuration` is `getChargeDuration + 3`
/// (`item_use.crossbow.use_duration_extra_ticks`), so a resolved duration
/// divides down to the charge duration the animation curve needs.
const CROSSBOW_USE_DURATION_TAIL_TICKS: f32 = 3.0;
/// `UseAnim.SPEAR` wind-up length; the branch divides its tick count by ten.
const SPEAR_USE_TICKS: f32 = 10.0;

pub const VIEWMODEL_WGSL: &str = megu_client_mesh::wgsl_with_srgb_decode!(
    r#"
// The encode half of the sRGB transfer pair. `wgsl_with_srgb_decode!` supplies
// `srgb_to_linear_rgb`; the glint composite needs the other direction too,
// because vanilla adds the foil in display space. Kept inline so this module
// stays one self-contained literal (`builtin_wgsl_naga_tests` compiles it
// standalone), and identical to `megu_client_mesh::wgsl_common`'s encoder.
fn linear_to_srgb_rgb(rgb: vec3<f32>) -> vec3<f32> {
    let power_base = max(rgb, vec3<f32>(0.0));
    return select(1.055 * pow(power_base, vec3<f32>(1.0 / 2.4)) - 0.055,
                  rgb * 12.92, rgb <= vec3<f32>(0.0031308));
}

struct ViewmodelUniforms {
    projection: mat4x4<f32>,
    uv_rect: vec4<f32>,
    light_color: vec4<f32>,
    // x = glint enabled, yzw unused.
    glint_time: vec4<f32>,
    texture_state: vec4<f32>,
    // Vanilla glint texture matrix: xy translation, z scale, w GlintAlpha.
    glint_matrix: vec4<f32>,
};

@group(0) @binding(0) var<uniform> uniforms: ViewmodelUniforms;
@group(0) @binding(1) var surface_texture: texture_2d<f32>;
@group(0) @binding(2) var surface_sampler: sampler;
@group(0) @binding(3) var glint_texture: texture_2d<f32>;
@group(0) @binding(4) var glint_sampler: sampler;

struct VertexInput {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_main(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    out.clip_position = uniforms.projection * vec4<f32>(in.position, 1.0);
    out.uv = in.uv;
    out.color = vec4<f32>(srgb_to_linear_rgb(in.color.rgb), in.color.a);
    return out;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let uv_min = uniforms.uv_rect.xy;
    let uv_span = uniforms.uv_rect.zw - uniforms.uv_rect.xy;
    let surface_uv = uv_min + in.uv * uv_span;
    let surface_sample = textureSample(surface_texture, surface_sampler, surface_uv);
    let surface_texel = vec4<f32>(1.0, 1.0, 1.0, 1.0) * (1.0 - uniforms.texture_state.x)
        + surface_sample * uniforms.texture_state.x;
    let light_factor = vec4<f32>(max(uniforms.light_color.rgb, vec3<f32>(0.0, 0.0, 0.0)), 1.0);
    var color = surface_texel * in.color * light_factor;
    if (color.a < 0.05) {
        discard;
    }
    let glint_enabled = uniforms.glint_time.x;
    if (glint_enabled > 0.0) {
        // Vanilla `setupGlintTexturing` matrix: the CPU put
        // `T(-f, f1) * Rz(0.17453292) * S(scale)` in `glint_matrix.xyz`, so the
        // shader only rolls and scales the item UV and applies the scroll.
        let glint_scale = uniforms.glint_matrix.z;
        let roll = vec2<f32>(0.98480775, 0.17364818); // Rz(10 deg)
        let rolled = vec2<f32>(
            in.uv.x * roll.x - in.uv.y * roll.y,
            in.uv.x * roll.y + in.uv.y * roll.x,
        ) * glint_scale;
        let glint_uv = rolled + uniforms.glint_matrix.xy;
        let glint_sample = textureSample(glint_texture, glint_sampler, glint_uv);
        // The sheet is uploaded as `Rgba8Unorm`, so this is vanilla's
        // `texel_srgb` — not an sRGB-decoded texel, which the `SRC_COLOR, ONE`
        // blend would square a second time.
        let glint_texel = glint_sample * uniforms.texture_state.y;
        // `rendertype_glint.fsh` discards below 0.1 and emits `texel · fade`;
        // the `SRC_COLOR, ONE` blend then squares the whole emitted colour.
        if (glint_texel.a >= 0.1) {
            let fade = uniforms.glint_matrix.w;
            let lift = glint_texel.rgb * fade;
            // Vanilla has no sRGB pipeline: it adds `(texel · fade)²` to the
            // *display* value. The hand composites inline, so unlike the
            // additive entity lane it knows the surface colour and can be
            // byte-exact: compose in display space, then hand the attachment's
            // sRGB encoder the linear argument that reproduces those bytes.
            // The hand renders into an `-srgb` attachment (`OFFSCREEN_FORMAT`,
            // and the sRGB surface format the window prefers), the same
            // invariant the lit entity stream relies on.
            let display = linear_to_srgb_rgb(color.rgb) + lift * lift;
            color = vec4<f32>(srgb_to_linear_rgb(min(display, vec3<f32>(1.0))), color.a);
        }
    }
    return color;
}
"#
);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct ViewmodelVertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    pub color: [f32; 4],
}

impl ViewmodelVertex {
    const ZERO: Self = Self {
        position: [0.0; 3],
        uv: [0.0; 2],
        color: [0.0; 4],
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewmodelGeometryKind {
    BareArm,
    HeldBlock,
    HeldItem,
}

/// Flattened summary of a hand chain, for callers that only need where the
/// hand ended up.
///
/// The ordered chain is the source of truth: `rotation` is the intrinsic
/// `Z · Y · X` Euler decomposition of the composed basis and cannot express the
/// operation order, so anything that has to reproduce the transform must use
/// [`HandTransformChain::compose`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewmodelPose {
    /// Chain origin in camera space: the arm box centre for a bare hand, the
    /// item anchor plus its placeholder placement for a held item.
    pub translation: [f32; 3],
    /// `Z · Y · X` Euler angles of the composed basis, in radians.
    pub rotation: [f32; 3],
    /// Column norms of the composed basis.
    pub scale: [f32; 3],
}

/// One `PoseStack` operation, recorded in the order vanilla applies it.
///
/// A chain keeps vanilla's call order: operation `n` acts on the frame
/// operation `n - 1` produced, exactly like a run of `poseStack.translate` and
/// `mulPose` calls. Composing left to right therefore makes the *last*
/// operation the one that touches geometry first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HandTransformOp {
    /// `poseStack.translate`.
    Translate([f32; 3]),
    /// `poseStack.mulPose(Axis.XP.rotationDegrees(..))`, in radians.
    RotateX(f32),
    /// `poseStack.mulPose(Axis.YP.rotationDegrees(..))`, in radians.
    RotateY(f32),
    /// `poseStack.mulPose(Axis.ZP.rotationDegrees(..))`, in radians.
    RotateZ(f32),
    /// `poseStack.scale`.
    Scale([f32; 3]),
}

/// Longest chain this pass records.
///
/// The bare arm is nine operations plus the model part offset; the longest item
/// branch is the bow's nine (arm transform, offset, three tilts, tremor, charge
/// push, `Z` scale, closing turn), followed by a five-operation
/// `firstperson_*` `display` and the cuboid centre, which reaches sixteen with
/// the walk bob. The bound keeps headroom for the branches that do not reach it
/// and stays fixed, so a frame never allocates for the chain.
pub const HAND_TRANSFORM_CAPACITY: usize = 24;

/// Ordered `PoseStack` operations for one first-person hand frame.
#[derive(Clone, Copy, Debug)]
pub struct HandTransformChain {
    ops: [HandTransformOp; HAND_TRANSFORM_CAPACITY],
    len: usize,
}

impl HandTransformChain {
    /// Empty chain, i.e. the identity transform.
    pub const fn new() -> Self {
        Self {
            ops: [HandTransformOp::Translate([0.0; 3]); HAND_TRANSFORM_CAPACITY],
            len: 0,
        }
    }

    /// Append one operation.
    ///
    /// Returns `false` once the chain is full; the bound is fixed so a frame
    /// never allocates for it.
    pub fn push(&mut self, op: HandTransformOp) -> bool {
        if self.len == HAND_TRANSFORM_CAPACITY {
            return false;
        }
        self.ops[self.len] = op;
        self.len += 1;
        true
    }

    /// Append every operation of `other` after this chain's operations.
    pub fn append(&mut self, other: &Self) {
        for op in other.ops() {
            if !self.push(*op) {
                return;
            }
        }
    }

    /// Recorded operations, in vanilla call order.
    pub fn ops(&self) -> &[HandTransformOp] {
        &self.ops[..self.len]
    }

    /// Number of recorded operations.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Whether the chain holds no operation and therefore no transform.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Fold the operations into the affine transform they describe.
    pub fn compose(&self) -> HandTransform {
        let mut transform = HandTransform::IDENTITY;
        for op in self.ops() {
            transform = transform.then(*op);
        }
        transform
    }

    /// Apply the whole chain to one point.
    pub fn transform_point(&self, point: [f32; 3]) -> [f32; 3] {
        self.compose().transform_point(point)
    }
}

impl Default for HandTransformChain {
    fn default() -> Self {
        Self::new()
    }
}

/// Affine transform produced by a [`HandTransformChain`], applied as
/// `point' = basis * point + offset` with `basis[row][col]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HandTransform {
    /// Rotation and scale; column `j` is the image of the local `j` axis.
    pub basis: [[f32; 3]; 3],
    /// Translation part, i.e. where the chain puts its own origin.
    pub offset: [f32; 3],
}

impl HandTransform {
    /// Identity transform.
    pub const IDENTITY: Self = Self {
        basis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        offset: [0.0; 3],
    };

    /// Apply the transform to one point.
    pub fn transform_point(&self, point: [f32; 3]) -> [f32; 3] {
        let mut out = self.offset;
        for (value, row) in out.iter_mut().zip(self.basis) {
            *value += row[0] * point[0] + row[1] * point[1] + row[2] * point[2];
        }
        out
    }

    /// Compose `self` followed by one more pose-stack operation.
    fn then(self, op: HandTransformOp) -> Self {
        let mut transform = self;
        match op {
            HandTransformOp::Translate([x, y, z]) => {
                for (value, row) in transform.offset.iter_mut().zip(self.basis) {
                    *value += row[0] * x + row[1] * y + row[2] * z;
                }
            }
            HandTransformOp::Scale(scale) => {
                for row in &mut transform.basis {
                    for (value, factor) in row.iter_mut().zip(scale) {
                        *value *= factor;
                    }
                }
            }
            HandTransformOp::RotateX(angle) => {
                let (sin, cos) = angle.sin_cos();
                transform.basis = multiply_basis(
                    self.basis,
                    [[1.0, 0.0, 0.0], [0.0, cos, -sin], [0.0, sin, cos]],
                );
            }
            HandTransformOp::RotateY(angle) => {
                let (sin, cos) = angle.sin_cos();
                transform.basis = multiply_basis(
                    self.basis,
                    [[cos, 0.0, sin], [0.0, 1.0, 0.0], [-sin, 0.0, cos]],
                );
            }
            HandTransformOp::RotateZ(angle) => {
                let (sin, cos) = angle.sin_cos();
                transform.basis = multiply_basis(
                    self.basis,
                    [[cos, -sin, 0.0], [sin, cos, 0.0], [0.0, 0.0, 1.0]],
                );
            }
        }
        transform
    }

    /// Column norms of the basis.
    ///
    /// Only the charge branches scale, and they scale `Z` alone, so this is
    /// `[1, 1, 1 + charge * 0.2]` whenever it is not the unit vector.
    pub fn scale(&self) -> [f32; 3] {
        let mut scale = [0.0; 3];
        for (col, value) in scale.iter_mut().enumerate() {
            *value = (self.basis[0][col] * self.basis[0][col]
                + self.basis[1][col] * self.basis[1][col]
                + self.basis[2][col] * self.basis[2][col])
                .sqrt();
        }
        scale
    }

    /// Intrinsic `Z · Y · X` Euler angles of the rotation part, with the column
    /// scales divided out.
    pub fn euler_xyz(&self) -> [f32; 3] {
        let scale = self.scale();
        let normalized = |row: usize, col: usize| {
            if scale[col] > f32::MIN_POSITIVE {
                self.basis[row][col] / scale[col]
            } else {
                0.0
            }
        };
        let pitch = (-normalized(2, 0)).clamp(-1.0, 1.0).asin();
        let roll = normalized(2, 1).atan2(normalized(2, 2));
        let yaw = normalized(1, 0).atan2(normalized(0, 0));
        [roll, pitch, yaw]
    }

    /// `mirror · self · mirror`, mirroring the local `X` axis.
    ///
    /// Vanilla writes the hand chain once and negates every `X` term for the
    /// left arm, which is this conjugation; the model cuboid mirrors with it, so
    /// mirroring the right-hand chain and geometry is exactly the vanilla left
    /// arm.
    pub fn mirrored_x(&self) -> Self {
        let sign = [-1.0, 1.0, 1.0];
        let mut basis = self.basis;
        for (row, row_sign) in basis.iter_mut().zip(sign) {
            for (value, col_sign) in row.iter_mut().zip(sign) {
                *value *= row_sign * col_sign;
            }
        }
        Self {
            basis,
            offset: [-self.offset[0], self.offset[1], self.offset[2]],
        }
    }

    /// Flatten the transform into a [`ViewmodelPose`].
    pub fn summary_pose(&self) -> ViewmodelPose {
        ViewmodelPose {
            translation: self.offset,
            rotation: self.euler_xyz(),
            scale: self.scale(),
        }
    }
}

fn multiply_basis(left: [[f32; 3]; 3], right: [[f32; 3]; 3]) -> [[f32; 3]; 3] {
    let mut out = [[0.0; 3]; 3];
    for (i, row) in out.iter_mut().enumerate() {
        for (j, value) in row.iter_mut().enumerate() {
            *value = left[i][0] * right[0][j] + left[i][1] * right[1][j] + left[i][2] * right[2][j];
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewmodelGeometryInfo {
    pub kind: ViewmodelGeometryKind,
    pub vertex_count: usize,
    pub index_count: usize,
    pub pose: ViewmodelPose,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ViewmodelUniforms {
    projection: [[f32; 4]; 4],
    uv_rect: [f32; 4],
    light_color: [f32; 4],
    glint_time: [f32; 4],
    texture_state: [f32; 4],
    glint_matrix: [f32; 4],
}

const VIEWMODEL_ATTRS: [wgpu::VertexAttribute; 3] = [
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
];

const VIEWMODEL_VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<ViewmodelVertex>() as wgpu::BufferAddress,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &VIEWMODEL_ATTRS,
};

pub struct FirstPersonViewmodelPass {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    surface_bind_group: wgpu::BindGroup,
    uniform_buffer: wgpu::Buffer,
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    surface_texture: wgpu::Texture,
    surface_view: wgpu::TextureView,
    arm_skin_texture: wgpu::Texture,
    arm_skin_bind_group: wgpu::BindGroup,
    block_atlas_bind_group: Option<(wgpu::TextureView, wgpu::BindGroup)>,
    pending_face_uvs: Option<HeldFaceUvs>,
    glint_texture: wgpu::Texture,
    glint_view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    glint_sampler: wgpu::Sampler,
    vertices: [ViewmodelVertex; VIEWMODEL_MAX_VERTICES],
    indices: [u16; VIEWMODEL_MAX_INDICES],
    surface_texture_size: (u32, u32),
    glint_texture_size: (u32, u32),
    surface_loaded: bool,
    glint_loaded: bool,
    surface_fallback_pending: bool,
    arm_skin_fallback_pending: bool,
    glint_fallback_pending: bool,
    arm_model: ArmModel,
    held_item_models: HeldItemModelIndex,
    /// `Options.glintSpeed` — the `setupGlintTexturing` clock scale.
    glint_speed: f32,
    /// `Options.glintStrength` — `GlintAlpha`, the fragment fade.
    glint_strength: f32,
}

impl FirstPersonViewmodelPass {
    pub fn new(
        device: &wgpu::Device,
        target_format: wgpu::TextureFormat,
        depth_format: wgpu::TextureFormat,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("first-person-viewmodel-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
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
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("first-person-viewmodel-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(VIEWMODEL_WGSL)),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("first-person-viewmodel-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("first-person-viewmodel-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[Some(VIEWMODEL_VERTEX_LAYOUT)],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..wgpu::PrimitiveState::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: depth_format,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: pipeline_cache,
        });
        Self::with_pipeline(device, pipeline, bind_group_layout)
    }

    fn with_pipeline(
        device: &wgpu::Device,
        pipeline: wgpu::RenderPipeline,
        bind_group_layout: wgpu::BindGroupLayout,
    ) -> Self {
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("first-person-viewmodel-uniforms"),
            size: std::mem::size_of::<ViewmodelUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("first-person-viewmodel-vertices"),
            size: (std::mem::size_of::<ViewmodelVertex>() * VIEWMODEL_MAX_VERTICES) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let index_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("first-person-viewmodel-indices"),
            size: (std::mem::size_of::<u16>() * VIEWMODEL_MAX_INDICES) as u64,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let surface_texture =
            create_srgb_color_texture(device, "first-person-viewmodel-surface", 1, 1, 1);
        let surface_view = surface_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let arm_skin_texture = create_srgb_color_texture(
            device,
            "first-person-viewmodel-arm-skin",
            ARM_SKIN_SIZE,
            ARM_SKIN_SIZE,
            1,
        );
        // Raw gamma bytes, exactly like the sheet `upload_glint_texture`
        // installs: the glint blend squares the *display* texel, so an sRGB
        // upload would be decoded first and then squared twice.
        let glint_texture =
            create_linear_data_texture(device, "first-person-viewmodel-glint", 1, 1, 1);
        let glint_view = glint_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = device.create_sampler(&pixel_art_sampler(wgpu::AddressMode::Repeat));
        // Vanilla creates both glint textures with `TextureStateShard(loc, true,
        // false)`: linear magnification, no mip chain, repeat.
        let glint_sampler = device.create_sampler(&linear_color_sampler(wgpu::AddressMode::Repeat));
        let surface_bind_group = make_bind_group(
            device,
            &bind_group_layout,
            &uniform_buffer,
            &surface_view,
            &sampler,
            &glint_view,
            &glint_sampler,
        );
        let arm_skin_bind_group = make_bind_group(
            device,
            &bind_group_layout,
            &uniform_buffer,
            &arm_skin_texture.create_view(&wgpu::TextureViewDescriptor::default()),
            &sampler,
            &glint_view,
            &glint_sampler,
        );
        Self {
            pipeline,
            bind_group_layout,
            surface_bind_group,
            uniform_buffer,
            vertex_buffer,
            index_buffer,
            surface_texture,
            surface_view,
            arm_skin_texture,
            arm_skin_bind_group,
            block_atlas_bind_group: None,
            pending_face_uvs: None,
            glint_texture,
            glint_view,
            sampler,
            glint_sampler,
            vertices: [ViewmodelVertex::ZERO; VIEWMODEL_MAX_VERTICES],
            indices: [0; VIEWMODEL_MAX_INDICES],
            surface_texture_size: (1, 1),
            glint_texture_size: (1, 1),
            surface_loaded: false,
            glint_loaded: false,
            surface_fallback_pending: true,
            arm_skin_fallback_pending: true,
            glint_fallback_pending: true,
            arm_model: ArmModel::Wide,
            held_item_models: HeldItemModelIndex::new(),
            glint_speed: megu_client_mesh::glint::DEFAULT_GLINT_SPEED,
            glint_strength: megu_client_mesh::glint::DEFAULT_GLINT_STRENGTH,
        }
    }

    /// Feed the two vanilla glint options: `Options.glintSpeed` (the
    /// `setupGlintTexturing` clock scale) and `Options.glintStrength`
    /// (`GlintAlpha`).
    ///
    /// Until a caller forwards its settings the pass keeps the shipped
    /// defaults, so the hand renders vanilla's appearance out of the box. A
    /// value the slider cannot produce sanitizes to the shipped default.
    pub fn set_glint_options(&mut self, speed: f32, strength: f32) {
        self.glint_speed = megu_client_mesh::glint::glint_speed_or_default(speed);
        self.glint_strength = megu_client_mesh::glint::glint_strength_or_default(strength);
    }

    /// The `(Options.glintSpeed, Options.glintStrength)` pair this pass holds.
    pub fn glint_options(&self) -> (f32, f32) {
        (self.glint_speed, self.glint_strength)
    }

    pub(crate) fn new_offhand(&self, device: &wgpu::Device) -> Self {
        let mut offhand = Self::with_pipeline(
            device,
            self.pipeline.clone(),
            self.bind_group_layout.clone(),
        );
        offhand.arm_model = self.arm_model;
        // Both hands read one `Options` block, so the off-hand inherits the
        // main hand's glint settings instead of silently reverting to the
        // defaults.
        offhand.glint_speed = self.glint_speed;
        offhand.glint_strength = self.glint_strength;
        offhand.use_glint_from(device, self);
        offhand.use_arm_skin_from(device, self);
        if let Some((view, _)) = &self.block_atlas_bind_group { offhand.set_block_atlas_view(device, view); }
        offhand
    }
    pub fn set_block_atlas_view(&mut self, device: &wgpu::Device, view: &wgpu::TextureView) {
        self.block_atlas_bind_group = Some((view.clone(), make_bind_group(device, &self.bind_group_layout, &self.uniform_buffer, view, &self.sampler, &self.glint_view, &self.glint_sampler)));
    }
    pub fn set_pending_face_uvs(&mut self, face_uvs: Option<HeldFaceUvs>) { self.pending_face_uvs = face_uvs; }

    /// Arm structure this pass draws.
    pub const fn arm_model(&self) -> ArmModel {
        self.arm_model
    }

    /// Client JAR the held-item models are read from, once one was found.
    pub fn held_item_jar_path(&self) -> Option<&std::path::Path> {
        self.held_item_models.jar_path()
    }

    /// Number of held-item ids resolved so far, including misses.
    pub fn resolved_held_item_count(&self) -> usize {
        self.held_item_models.resolved_len()
    }

    /// Select the `player` or `player_slim` arm cuboid.
    ///
    /// The skin lane owns the matching 64×64 sheet; a slim sheet uploaded
    /// through [`Self::upload_arm_skin_texture`] uses the same origin.
    pub fn set_arm_model(&mut self, arm_model: ArmModel) {
        self.arm_model = arm_model;
    }

    pub(crate) fn use_glint_from(&mut self, device: &wgpu::Device, main_hand: &Self) {
        if main_hand.glint_loaded {
            self.glint_texture = main_hand.glint_texture.clone();
            self.glint_view = main_hand.glint_view.clone();
            self.glint_texture_size = main_hand.glint_texture_size;
            self.glint_loaded = true;
            self.glint_fallback_pending = false;
            self.rebuild_bind_group(device);
        }
    }

    /// Sample the main hand's arm-skin sheet.
    ///
    /// Vanilla draws the bare arm from the main hand's
    /// `renderArmWithItem` empty-stack branch, so the sheet the player's skin
    /// already filled on the main pass is the one both hands bind. Cloning the
    /// texture handle keeps one upload per skin for both hands, the way the
    /// glint layer is shared; the bind group is rebuilt because it names the
    /// view.
    pub(crate) fn use_arm_skin_from(&mut self, device: &wgpu::Device, main_hand: &Self) {
        self.arm_skin_texture = main_hand.arm_skin_texture.clone();
        self.arm_skin_fallback_pending = main_hand.arm_skin_fallback_pending;
        self.arm_skin_bind_group = make_bind_group(
            device,
            &self.bind_group_layout,
            &self.uniform_buffer,
            &self
                .arm_skin_texture
                .create_view(&wgpu::TextureViewDescriptor::default()),
            &self.sampler,
            &self.glint_view,
            &self.glint_sampler,
        );
    }

    pub const fn vertex_capacity(&self) -> usize {
        VIEWMODEL_MAX_VERTICES
    }

    pub const fn index_capacity(&self) -> usize {
        VIEWMODEL_MAX_INDICES
    }

    pub const fn surface_texture_size(&self) -> (u32, u32) {
        self.surface_texture_size
    }

    pub const fn glint_texture_size(&self) -> (u32, u32) {
        self.glint_texture_size
    }

    pub fn upload_surface_texture(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> bool {
        if !valid_rgba_texture(device, width, height, rgba) {
            return false;
        }
        let texture =
            create_srgb_color_texture(device, "first-person-viewmodel-surface", width, height, 1);
        write_rgba8_subresource(queue, texture.as_image_copy(), texture.size(), rgba);
        self.surface_texture = texture;
        self.surface_view = self
            .surface_texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        self.surface_texture_size = (width, height);
        self.surface_loaded = true;
        self.surface_fallback_pending = false;
        self.rebuild_bind_group(device);
        true
    }

    /// Replace the arm's 64×64 skin sheet with runtime-loaded RGBA pixels.
    pub fn upload_arm_skin_texture(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> bool {
        if width != ARM_SKIN_SIZE
            || height != ARM_SKIN_SIZE
            || !valid_rgba_texture(device, width, height, rgba)
        {
            return false;
        }
        write_rgba8_subresource(
            queue,
            self.arm_skin_texture.as_image_copy(),
            self.arm_skin_texture.size(),
            rgba,
        );
        self.arm_skin_fallback_pending = false;
        true
    }

    /// Upload `textures/misc/enchanted_glint_item.png` as **raw gamma bytes**
    /// (`Rgba8Unorm`).
    ///
    /// Vanilla's `rendertype_glint.fsh` samples the display value and
    /// `GLINT_TRANSPARENCY` (`SRC_COLOR, ONE`) squares it, so an
    /// `Rgba8UnormSrgb` upload would decode the texel in hardware and the blend
    /// would square the decoded value again — `texel_srgb^4.4 · fade²` instead
    /// of vanilla's `(texel_srgb · fade)²`.
    pub fn upload_glint_texture(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> bool {
        if !valid_rgba_texture(device, width, height, rgba) {
            return false;
        }
        let texture =
            create_linear_data_texture(device, "first-person-viewmodel-glint", width, height, 1);
        write_rgba8_subresource(queue, texture.as_image_copy(), texture.size(), rgba);
        self.glint_texture = texture;
        self.glint_view = self
            .glint_texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        self.glint_texture_size = (width, height);
        self.glint_loaded = true;
        self.glint_fallback_pending = false;
        self.rebuild_bind_group(device);
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        dedicated_depth_view: &wgpu::TextureView,
        vm: &FirstPersonViewmodel,
        aspect: f32,
        light_rgb: [f32; 3],
        uv_rect: Option<[f32; 4]>,
        enchanted: bool,
        time_secs: f32,
    ) {
        self.encode_hand(
            queue,
            encoder,
            target,
            dedicated_depth_view,
            vm,
            aspect,
            light_rgb,
            uv_rect,
            enchanted,
            time_secs,
            false,
            wgpu::LoadOp::Clear(1.0),
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_hand(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        dedicated_depth_view: &wgpu::TextureView,
        vm: &FirstPersonViewmodel,
        aspect: f32,
        light_rgb: [f32; 3],
        uv_rect: Option<[f32; 4]>,
        enchanted: bool,
        time_secs: f32,
        offhand: bool,
        depth_load: wgpu::LoadOp<f32>,
    ) -> bool {
        let held_model = self.held_item_model(vm);
        // IR-2: `builtin/entity` items (shield, trident, chest, bed, banner,
        // conduit, decorated pot, shulker box, skull) draw their
        // `BlockEntityWithoutLevelRenderer` quads — vanilla's
        // `ItemRenderer.render` returns before the sprite path for them, so
        // the cuboid builder must not also emit.
        let builtin = stage_builtin_entity_held_item(
            vm,
            held_model.as_deref(),
            None,
            offhand,
            &mut self.vertices,
            &mut self.indices,
        );
        let resolved_face_uvs = self.pending_face_uvs.filter(|_| self.block_atlas_bind_group.is_some());
        let use_block_atlas = builtin.is_none() && resolved_face_uvs.is_some();
        let Some(info) = builtin.or_else(|| {
            if !offhand && held_model.is_none() && self.arm_model == ArmModel::Wide && !use_block_atlas {
                build_viewmodel_geometry_with_face_uvs(vm, aspect, Some(&HeldFaceUvs::UNIFORM), time_secs, &mut self.vertices, &mut self.indices)
            } else {
                build_hand_geometry(vm, aspect, time_secs, &mut self.vertices, &mut self.indices, offhand, self.arm_model, held_model.as_deref(), resolved_face_uvs.as_ref())
            }
        }) else {
            return false;
        };
        let bare_arm = info.kind == ViewmodelGeometryKind::BareArm;
        self.upload_pending_fallbacks(queue, bare_arm);
        queue.write_buffer(&self.vertex_buffer, 0, bytemuck::cast_slice(&self.vertices[..info.vertex_count]));
        let index_write_count = info.index_count + (info.index_count & 1);
        queue.write_buffer(&self.index_buffer, 0, bytemuck::cast_slice(&self.indices[..index_write_count]));
        let uniforms = make_uniforms(
            aspect,
            light_rgb,
            if use_block_atlas { None } else { uv_rect.filter(|_| !bare_arm) },
            held_item_glint_enabled(enchanted && !bare_arm, held_model.as_deref()),
            time_secs,
            bare_arm || use_block_atlas || self.surface_loaded,
            !bare_arm && self.glint_loaded,
            (self.glint_speed, self.glint_strength),
        );
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("first-person-viewmodel"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: dedicated_depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: depth_load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipeline);
        let bind_group = if bare_arm {
            &self.arm_skin_bind_group
        } else if use_block_atlas {
            self.block_atlas_bind_group.as_ref().map(|(_, bg)| bg).unwrap_or(&self.surface_bind_group)
        } else {
            &self.surface_bind_group
        };
        pass.set_bind_group(0, bind_group, &[]);
        pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
        pass.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint16);
        pass.draw_indexed(0..info.index_count as u32, 0, 0..1);
        true
    }

    fn rebuild_bind_group(&mut self, device: &wgpu::Device) {
        self.surface_bind_group = make_bind_group(
            device,
            &self.bind_group_layout,
            &self.uniform_buffer,
            &self.surface_view,
            &self.sampler,
            &self.glint_view,
            &self.glint_sampler,
        );
    }

    /// Held item's resolved model, or `None` when no client JAR could supply
    /// one.
    ///
    /// The first sighting of an item type opens the archive once; every later
    /// frame is a map lookup, and the model itself is shared rather than copied.
    /// It stays a separate method so [`Self::encode_hand`] holds no
    /// allocation-shaped code of its own.
    fn held_item_model(&mut self, vm: &FirstPersonViewmodel) -> Option<Arc<HeldItemModel>> {
        let name = vm.held_item_name.as_deref()?;
        // Vanilla `ItemRenderer.getModel` (`glh` offset 494) resolves the item's
        // baked model through `ItemOverrides` before anything is drawn, so a
        // drawn bow is `item/bow_pulling_1` and not `item/bow`.
        self.held_item_models
            .model_for_with(name, |predicate| item_predicate_value(vm, predicate))
    }

    fn upload_pending_fallbacks(&mut self, queue: &wgpu::Queue, bare_arm: bool) {
        if self.surface_fallback_pending {
            write_rgba8_subresource(
                queue,
                self.surface_texture.as_image_copy(),
                self.surface_texture.size(),
                &[255, 255, 255, 255],
            );
            self.surface_fallback_pending = false;
        }
        if bare_arm && self.arm_skin_fallback_pending {
            write_rgba8_subresource(
                queue,
                self.arm_skin_texture.as_image_copy(),
                self.arm_skin_texture.size(),
                &fallback_arm_skin(),
            );
            self.arm_skin_fallback_pending = false;
        }
        if self.glint_fallback_pending {
            write_rgba8_subresource(
                queue,
                self.glint_texture.as_image_copy(),
                self.glint_texture.size(),
                &[0, 0, 0, 0],
            );
            self.glint_fallback_pending = false;
        }
    }
}

/// Geometry kind from the HUD snapshot alone.
///
/// `is_block` is the client's registry-level guess, and it is only the
/// documented missing-asset fallback for [`classify_held_model`]: whenever the
/// item's model chain resolved, the model's own elements decide whether the
/// held thing is block shaped.
pub fn classify_viewmodel(vm: &FirstPersonViewmodel) -> ViewmodelGeometryKind {
    if vm.held_item_name.is_none() {
        ViewmodelGeometryKind::BareArm
    } else if vm.is_block {
        ViewmodelGeometryKind::HeldBlock
    } else {
        ViewmodelGeometryKind::HeldItem
    }
}

/// A first-person hand.
///
/// Vanilla keeps the two hands as two `renderArmWithItem` calls over one
/// `evaluateWhichHandsToRender` result; this pass keeps them as two passes, so
/// the side is an explicit argument everywhere the draw decision is made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandSide {
    /// The main hand (`InteractionHand.MAIN_HAND`).
    Main,
    /// The off hand (`InteractionHand.OFF_HAND`).
    Off,
}

/// Vanilla's decision to draw one hand.
///
/// `GameRenderer.renderLevel` owns the frame gate and folds it into
/// [`FirstPersonViewmodel::visible`] (first person, not sleeping, not
/// spectator); this function is `renderArmWithItem`'s own two predicates:
///
/// * `if (player.isScoping()) return;` runs **before** the item branches, so a
///   scoping player draws neither hand nor held item — that is what leaves the
///   scope overlay unobstructed.
/// * an empty stack draws the arm only from the main hand
///   (`if (mainHand && !player.isInvisible()) renderPlayerArm(...)`); an empty
///   off hand draws nothing at all.
///
/// `isInvisible()` has no client input yet (audit HP-2), so the arm is drawn
/// for an invisible player who is not scoping.
pub fn draws_hand(vm: &FirstPersonViewmodel, side: HandSide) -> bool {
    if !vm.visible || vm.scoping {
        return false;
    }
    match (side, vm.held_item_name.is_none()) {
        (_, false) => true,
        (HandSide::Main, true) => true,
        (HandSide::Off, true) => false,
    }
}

/// Vanilla `ItemInHandRenderer.renderArmWithItem`'s arm choice: the main
/// hand draws `options.mainHand().getArm()` and the off hand draws its
/// opposite. `main_hand_left` therefore swaps which physical arm each
/// `InteractionHand` lands on, so every "is this geometry the left arm"
/// decision — the X mirror and the `firstperson_lefthand` display entry —
/// is `offhand XOR main_hand_left`.
fn hand_draws_left_arm(vm: &FirstPersonViewmodel, offhand: bool) -> bool {
    offhand != vm.main_hand_left
}

/// `PlayerModelPart` sleeve bit for one physical arm: bit 2 is
/// `left_sleeve`, bit 3 is `right_sleeve` in `cmy` ordinal order.
fn sleeve_part_shown(skin_parts: u8, left_arm: bool) -> bool {
    let bit = if left_arm { 0x04 } else { 0x08 };
    skin_parts & bit != 0
}

/// [`ArmModel::overlay_face_uvs`] for the sleeve pass: the physical arm's
/// own `PlayerModelPart` overlay region.
fn arm_overlay_face_uvs(model: ArmModel, left_arm: bool) -> [[f32; 4]; 6] {
    model.overlay_face_uvs(left_arm)
}

/// Geometry kind for the held item, preferring the resolved model.
///
/// Vanilla never looks at the item registry here: `ItemRenderer` asks the baked
/// model for its quads, and a model with `elements` draws as block geometry
/// while a `item/generated` model draws the sprite plane. The kind therefore
/// follows [`HeldModelKind`], and `vm.is_block` is consulted only when the
/// asset pipeline had nothing to resolve.
pub fn classify_held_model(
    vm: &FirstPersonViewmodel,
    model: Option<&HeldItemModel>,
) -> ViewmodelGeometryKind {
    match (vm.held_item_name.is_some(), model) {
        (false, _) => ViewmodelGeometryKind::BareArm,
        (true, Some(model)) => match model.kind {
            HeldModelKind::Solid => ViewmodelGeometryKind::HeldBlock,
            HeldModelKind::Flat => ViewmodelGeometryKind::HeldItem,
        },
        (true, None) => classify_viewmodel(vm),
    }
}

/// `ItemProperties` value the wire can answer for one override predicate.
///
/// Vanilla registers these in `ItemProperties` (`gps`): `pulling` is
/// `ItemProperties.PULLING` (1 while the stack is being drawn), `pull` is
/// `.PULL` (`getTicksUsingItem / 20`), and the rest read components the client
/// does not mirror yet. `None` (no answer) is what keeps an unanswerable
/// override from matching.
fn item_predicate_value(vm: &FirstPersonViewmodel, predicate: &str) -> Option<f32> {
    let using = finite_or(vm.use_ticks, 0.0).max(0.0);
    match predicate {
        "pulling" => Some(if matches!(
            vm.using_kind,
            FirstPersonUseKind::BowDraw | FirstPersonUseKind::CrossbowCharge
        ) {
            1.0
        } else {
            0.0
        }),
        "pull" => match vm.using_kind {
            FirstPersonUseKind::BowDraw => Some((using / BOW_USE_TICKS).clamp(0.0, 1.0)),
            FirstPersonUseKind::CrossbowCharge => {
                Some((using / crossbow_charge_ticks(vm.use_duration_ticks)).clamp(0.0, 1.0))
            }
            _ => Some(0.0),
        },
        "blocking" => Some(if vm.using_kind == FirstPersonUseKind::ShieldBlock { 1.0 } else { 0.0 }),
        "throwing" => Some(if vm.using_kind == FirstPersonUseKind::TridentThrow { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// Cuboid the pass draws when no model data resolved for the held item.
///
/// Both are vanilla's own geometry, just not this item's: `block/cube` is a
/// full block and `ItemModelGenerator` draws a generated item as a
/// 1/16-thick sprite plane. Drawing either is the documented missing-asset
/// fallback, not a claim about the item.
fn held_model_fallback_box(kind: ViewmodelGeometryKind) -> HeldModelBox {
    match kind {
        ViewmodelGeometryKind::HeldBlock => HeldItemModel::SOLID_BOX,
        ViewmodelGeometryKind::HeldItem | ViewmodelGeometryKind::BareArm => HeldItemModel::FLAT_BOX,
    }
}

/// Model-space geometry for one hand, before [`HandTransformChain`] is applied.
///
/// Model space is the centred `0..16` model box vanilla's
/// `ItemRenderer.renderStatic` draws after its `translate(-0.5, -0.5, -0.5)`,
/// so the transform chain stays the only thing that poses the hand.
struct HandModelGeometry<'a> {
    kind: ViewmodelGeometryKind,
    arm_model: ArmModel,
    left_arm: bool,
    vm: &'a FirstPersonViewmodel,
    model: Option<&'a HeldItemModel>,
    face_uvs: Option<&'a HeldFaceUvs>,
    shade: &'a FaceShade,
}

fn write_hand_model_geometry(
    writer: &mut GeometryWriter<'_>,
    params: &HandModelGeometry<'_>,
) -> bool {
    let kind = params.kind;
    let arm_model = params.arm_model;
    let left_arm = params.left_arm;
    let vm = params.vm;
    let model = params.model;
    let face_uvs = params.face_uvs;
    let shade = params.shade;
    let model_box = model
        .map(|model| model.model_box)
        .unwrap_or_else(|| held_model_fallback_box(kind));
    // IR-3: per-face baked UVs when the caller resolved them; the uniform
    // full-surface rect otherwise, which is the pre-IR-3 behaviour.
    let held_uvs = face_uvs.map_or(FULL_FACE_UVS, |uvs| uvs.0);
    match kind {
        ViewmodelGeometryKind::BareArm => writer.append_box(
            arm_model.half_extents(),
            // Vanilla shades the arm through `minecraft_mix_light` on the
            // *pose-transformed* normal (`putBulkData`), exactly like the held
            // item below, so the swing's rotation has to reach the face
            // shades. A frozen table lit the wrong faces through a swing.
            shade.box_shades(),
            [1.0; 4],
            arm_model.face_uvs_for(left_arm),
        ),
        ViewmodelGeometryKind::HeldBlock => {
            // The model's real geometry when the chain carried `elements`: one
            // quad per element face with its own sprite slot and UV rect, which
            // is what `ItemRenderer.renderModelLists` draws. Only a model with
            // no resolvable elements (or no model at all) falls back to the
            // bounding cuboid.
            let elements = model.map(|model| model.elements.as_slice()).unwrap_or(&[]);
            if elements.is_empty() {
                writer.append_box(
                    model_box.half_extents,
                    shade.box_shades(),
                    held_color(vm),
                    held_uvs,
                )
            } else {
                append_elements(writer, elements, held_color(vm), face_uvs, shade)
            }
        }
        ViewmodelGeometryKind::HeldItem => {
            match model.and_then(|model| model.side_elements.as_deref()) {
                Some(side_elements) => {
                    append_generated_item(writer, side_elements, held_color(vm), model_box, shade)
                }
                // No sprite was read, so the silhouette is unknown: the
                // documented fallback is the 1/16-thick sprite cuboid.
                None => writer.append_box(
                    model_box.half_extents,
                    shade.box_shades(),
                    held_color(vm),
                    held_uvs,
                ),
            }
        }
    }
}

/// Vanilla `ItemInHandRenderer.renderPlayerArm`: the bare main hand.
///
/// The chain is the pose stack exactly as vanilla calls it, so the returned
/// operations must stay in order — `3.6` is a translation in the frame the
/// preceding rotations produce, not a camera-space offset. Callers that draw
/// the arm cuboid append [`ArmModel::part_offset`] themselves, because the
/// model part offset is applied by `ModelPart.translateAndRotate`, not by this
/// chain.
///
/// `equip_progress` is vanilla's `equipProgress`: `1.0` is the fully lowered
/// swap pose and `0.0` the settled hand, i.e. the inverse of
/// [`FirstPersonViewmodel::equip_progress`].
///
/// Bytecode (`gev.class`, `renderPlayerArm` offsets 0-266): the sign is
/// `arm == HumanoidArm.RIGHT ? 1 : -1`, the swing terms are
/// `-0.3*sin(sqrt(p)*PI)`, `0.4*sin(sqrt(p)*TAU)` and `-0.4*sin(p*PI)`
/// translated by `(f*0.64, -0.6 + equip*-0.6, -0.72)`, then
/// `Y(f*45)`, `Y(f*sin(sqrt(p)*PI)*70)`, `Z(f*sin(p*p*PI)*-20)`,
/// `translate(f*-1.0, 3.6, 3.5)`, `Z(f*120)`, `X(200)`, `Y(f*-135)` and
/// `translate(f*5.6, 0, 0)`.
pub fn render_player_arm_chain(
    arm: HandArm,
    equip_progress: f32,
    swing_progress: f32,
) -> HandTransformChain {
    let sign = arm.sign();
    let equip = finite_or(equip_progress, 0.0);
    let swing = unit_interval(swing_progress);
    let rooted = swing.sqrt();
    let swing_x = ARM_SWING_X_POS_SCALE * (rooted * PI).sin();
    let swing_y = ARM_SWING_Y_POS_SCALE * (rooted * TAU).sin();
    let swing_z = ARM_SWING_Z_POS_SCALE * (swing * PI).sin();
    let mut chain = HandTransformChain::new();
    chain.push(HandTransformOp::Translate([
        sign * (swing_x + ARM_POS_SCALE * ARM_POS_X),
        swing_y + ARM_HEIGHT_SCALE + equip * ARM_HEIGHT_SCALE,
        swing_z + ARM_POS_SCALE * ARM_POS_Z,
    ]));
    chain.push(HandTransformOp::RotateY(radians(sign * ARM_PRESWING_ROT_Y)));
    let preswing_y = (swing * swing * PI).sin();
    let rooted_sin = (rooted * PI).sin();
    chain.push(HandTransformOp::RotateY(radians(
        sign * rooted_sin * ARM_SWING_Y_ROT_AMOUNT,
    )));
    chain.push(HandTransformOp::RotateZ(radians(
        sign * preswing_y * ARM_SWING_Z_ROT_AMOUNT,
    )));
    chain.push(HandTransformOp::Translate([
        sign * ARM_PREROTATION_X_OFFSET,
        ARM_PREROTATION_Y_OFFSET,
        ARM_PREROTATION_Z_OFFSET,
    ]));
    chain.push(HandTransformOp::RotateZ(radians(sign * ARM_ROT_Z)));
    chain.push(HandTransformOp::RotateX(radians(ARM_ROT_X)));
    chain.push(HandTransformOp::RotateY(radians(sign * ARM_ROT_Y)));
    chain.push(HandTransformOp::Translate([
        sign * ARM_POSTROTATION_X_OFFSET,
        0.0,
        0.0,
    ]));
    chain
}

/// Vanilla `ItemInHandRenderer.applyItemArmTransform` (`gev.class` method `b`,
/// offsets 0-33): `translate(f*0.56, -0.52 + equip*-0.6, -0.72)` with
/// `f = arm == HumanoidArm.RIGHT ? 1 : -1`.
fn push_item_arm_transform(chain: &mut HandTransformChain, sign: f32, equip_progress: f32) {
    chain.push(HandTransformOp::Translate([
        sign * ITEM_POS_X,
        ITEM_POS_Y + equip_progress * ITEM_HEIGHT_SCALE,
        ITEM_POS_Z,
    ]));
}

/// Vanilla `ItemInHandRenderer.applyItemArmAttackTransform` (`gev.class`
/// method `a`, offsets 0-118): `Y(f*(45 + sin(p*p*PI)*-20))`,
/// `Z(f*sin(sqrt(p)*PI)*-20)`, `X(sin(sqrt(p)*PI)*-80)`, `Y(f*-45)`.
fn push_item_arm_attack_transform(chain: &mut HandTransformChain, sign: f32, swing: f32) {
    let preswing = (swing * swing * PI).sin();
    let rooted_sin = (swing.sqrt() * PI).sin();
    chain.push(HandTransformOp::RotateY(radians(
        sign * (ITEM_PRESWING_ROT_Y + preswing * ITEM_SWING_Y_ROT_AMOUNT),
    )));
    chain.push(HandTransformOp::RotateZ(radians(
        sign * rooted_sin * ITEM_SWING_Z_ROT_AMOUNT,
    )));
    chain.push(HandTransformOp::RotateX(radians(
        rooted_sin * ITEM_SWING_X_ROT_AMOUNT,
    )));
    chain.push(HandTransformOp::RotateY(radians(
        sign * -ITEM_PRESWING_ROT_Y,
    )));
}

/// Charge tail shared by the bow, crossbow and spear branches: the charge
/// tremor, the push along `Z`, the matching `Z` scale and the closing
/// `Axis.YN` turn.
fn push_charge_tail(
    chain: &mut HandTransformChain,
    sign: f32,
    use_ticks: f32,
    charge: f32,
    z_push: f32,
) {
    if charge > BOW_MIN_SHAKE_CHARGE {
        let wave = ((use_ticks - BOW_MIN_SHAKE_CHARGE) * 1.3).sin();
        let tremor = wave * (charge - BOW_MIN_SHAKE_CHARGE);
        chain.push(HandTransformOp::Translate([
            tremor * BOW_CHARGE_SHAKE_X_SCALE,
            tremor * BOW_CHARGE_SHAKE_Y_SCALE,
            tremor * BOW_CHARGE_SHAKE_Z_SCALE,
        ]));
    }
    chain.push(HandTransformOp::Translate([
        charge * BOW_CHARGE_X_POS_SCALE,
        charge * BOW_CHARGE_Y_POS_SCALE,
        charge * z_push,
    ]));
    chain.push(HandTransformOp::Scale([
        1.0,
        1.0,
        1.0 + charge * BOW_CHARGE_Z_SCALE,
    ]));
    chain.push(HandTransformOp::RotateY(radians(
        sign * -CHARGE_FINAL_ROT_Y,
    )));
}

/// Vanilla `UseAnim` values this pass can drive.
///
/// Vanilla dispatches `BOW`, `CROSSBOW` and `SPEAR` by item and `EAT`/`DRINK`/
/// `BLOCK` by `UseAnim`; the client HUD already collapsed that into
/// [`FirstPersonUseKind`]. `SPYGLASS` is selected from the wire's `scoping`
/// flag instead of a use-kind variant: vanilla's `Player.isScoping()` is
/// `usingItem && useItem.is(Items.SPYGLASS)`, so the flag *is* the spyglass
/// case and needs no `FirstPersonUseKind` variant (which would have to be
/// matched exhaustively in `renderer.rs`).
/// `TOOT_HORN` and `BRUSH` need the item model to read correctly and stay with
/// the model lane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HandUseAnim {
    /// `UseAnim.NONE`: the plain swing and attack chain.
    #[default]
    None,
    /// `UseAnim.EAT`.
    Eat,
    /// `UseAnim.DRINK`.
    Drink,
    /// `UseAnim.BLOCK`.
    Block,
    /// `UseAnim.BOW`.
    Bow,
    /// `UseAnim.CROSSBOW`.
    Crossbow,
    /// `UseAnim.SPEAR`, the trident wind-up.
    Spear,
    /// `UseAnim.SPYGLASS`'s raise, and the `isScoping()` pose on top of it.
    Spyglass,
}

impl HandUseAnim {
    /// The animation for the client HUD's use kind.
    pub const fn from_using_kind(kind: FirstPersonUseKind) -> Self {
        match kind {
            FirstPersonUseKind::None => Self::None,
            FirstPersonUseKind::Eat => Self::Eat,
            FirstPersonUseKind::Drink => Self::Drink,
            FirstPersonUseKind::BowDraw => Self::Bow,
            FirstPersonUseKind::CrossbowCharge => Self::Crossbow,
            FirstPersonUseKind::ShieldBlock => Self::Block,
            FirstPersonUseKind::TridentThrow => Self::Spear,
        }
    }

    /// The division this branch applies to the use clock, in ticks.
    ///
    /// `EAT`/`DRINK` are the only branches whose divisor is item data
    /// (`getUseDuration`); `None` there means the stack's duration is
    /// unresolved, so the clock has no input to normalise.
    const fn duration_ticks(self, item_duration_ticks: f32) -> Option<f32> {
        match self {
            Self::None | Self::Block => None,
            Self::Eat | Self::Drink => {
                if item_duration_ticks > 0.0 {
                    Some(item_duration_ticks)
                } else {
                    None
                }
            }
            Self::Bow => Some(BOW_USE_TICKS),
            Self::Crossbow => Some(CROSSBOW_CHARGE_TICKS),
            Self::Spear => Some(SPEAR_USE_TICKS),
            // The spyglass branch counts `getUseItemRemainingTicks() % 10`, so
            // its clock input is the stack's own duration.
            Self::Spyglass => None,
        }
    }
}

/// Vanilla `ItemInHandRenderer.renderArmWithItem` for a held item or block.
///
/// `use_ticks` is vanilla's `f` — the use clock in **ticks**, not a fraction of
/// some window — and each branch divides it by its own duration, exactly as the
/// `UseAnim` switch does. Only `EAT`/`DRINK` divide by the item's own
/// `getUseDuration` (`use_duration_ticks`); the bow, crossbow and spear
/// branches divide by constants of the renderer itself.
///
/// `use_duration_ticks == 0` means the used stack's `getUseDuration` is
/// unresolved. Vanilla's eat curve is `remaining / getUseDuration`, so without
/// a duration there is no input to evaluate and the branch contributes only
/// `applyItemArmTransform`. It is deliberately not clamped to a fallback
/// constant: the duration is per-item data (`food.eat_seconds`), not a value
/// this pass may invent.
///
/// `Block` also adds nothing beyond the arm transform: vanilla draws the raised
/// shield from the shield's block-entity-without-level model (`ShieldModel`),
/// so a hand offset here would be a second, invented raise.
pub fn render_arm_with_item_chain(
    arm: HandArm,
    anim: HandUseAnim,
    equip_progress: f32,
    swing_progress: f32,
    use_ticks: f32,
    use_duration_ticks: f32,
) -> HandTransformChain {
    let sign = arm.sign();
    let equip = finite_or(equip_progress, 0.0);
    let swing = unit_interval(swing_progress);
    let use_ticks = finite_or(use_ticks, 0.0).max(0.0);
    let mut chain = HandTransformChain::new();
    match anim {
        HandUseAnim::None => {
            let rooted = swing.sqrt();
            chain.push(HandTransformOp::Translate([
                sign * ITEM_SWING_X_POS_SCALE * (rooted * PI).sin(),
                ITEM_SWING_Y_POS_SCALE * (rooted * TAU).sin(),
                ITEM_SWING_Z_POS_SCALE * (swing * PI).sin(),
            ]));
            push_item_arm_transform(&mut chain, sign, equip);
            push_item_arm_attack_transform(&mut chain, sign, swing);
        }
        HandUseAnim::Eat | HandUseAnim::Drink => {
            // Vanilla `applyEatTransform` (`gev.class` method `a` at offsets
            // 0-170) counts down from `getUseItemRemainingTicks()`, so the
            // curve runs on the remaining ticks, not the elapsed ones: the
            // extra bob is `abs(cos(remaining/4*PI)*0.1)` while
            // `remaining/duration < 0.8`, and the jiggle is
            // `1 - pow(fraction, 27)` scaled by `(0.6*f, -0.5, 0.0)` and
            // `Y(f*90)`, `X(10)`, `Z(f*30)`.
            if let Some(duration) = anim.duration_ticks(finite_or(use_duration_ticks, 0.0)) {
                let remaining = (duration - use_ticks).clamp(0.0, duration);
                let fraction = remaining / duration;
                if fraction < EAT_EXTRA_JIGGLE_CUTOFF {
                    chain.push(HandTransformOp::Translate([
                        0.0,
                        (remaining / 4.0 * PI).cos().abs() * EAT_EXTRA_JIGGLE_SCALE,
                        0.0,
                    ]));
                }
                let jiggle = (1.0 - f64::from(fraction).powf(EAT_JIGGLE_EXPONENT)) as f32;
                chain.push(HandTransformOp::Translate([
                    jiggle * EAT_JIGGLE_X_POS_SCALE * sign,
                    jiggle * EAT_JIGGLE_Y_POS_SCALE,
                    jiggle * EAT_JIGGLE_Z_POS_SCALE,
                ]));
                chain.push(HandTransformOp::RotateY(radians(
                    sign * jiggle * EAT_JIGGLE_Y_ROT_AMOUNT,
                )));
                chain.push(HandTransformOp::RotateX(radians(
                    jiggle * EAT_JIGGLE_X_ROT_AMOUNT,
                )));
                chain.push(HandTransformOp::RotateZ(radians(
                    sign * jiggle * EAT_JIGGLE_Z_ROT_AMOUNT,
                )));
            }
            push_item_arm_transform(&mut chain, sign, equip);
        }
        HandUseAnim::Block => {
            push_item_arm_transform(&mut chain, sign, equip);
        }
        HandUseAnim::Bow => {
            push_item_arm_transform(&mut chain, sign, equip);
            chain.push(HandTransformOp::Translate([
                sign * BOW_OFFSET[0],
                BOW_OFFSET[1],
                BOW_OFFSET[2],
            ]));
            chain.push(HandTransformOp::RotateX(radians(BOW_TILT_X)));
            chain.push(HandTransformOp::RotateY(radians(sign * BOW_TILT_Y)));
            chain.push(HandTransformOp::RotateZ(radians(sign * CHARGE_TILT_Z)));
            let tension = (use_ticks / BOW_USE_TICKS).min(1.0);
            let charge = ((tension * tension + tension * 2.0) / 3.0).min(1.0);
            push_charge_tail(&mut chain, sign, use_ticks, charge, BOW_CHARGE_Z_POS_SCALE);
        }
        HandUseAnim::Crossbow => {
            push_item_arm_transform(&mut chain, sign, equip);
            chain.push(HandTransformOp::Translate([
                sign * CROSSBOW_OFFSET[0],
                CROSSBOW_OFFSET[1],
                CROSSBOW_OFFSET[2],
            ]));
            chain.push(HandTransformOp::RotateX(radians(CROSSBOW_TILT_X)));
            chain.push(HandTransformOp::RotateY(radians(sign * CROSSBOW_TILT_Y)));
            chain.push(HandTransformOp::RotateZ(radians(sign * CHARGE_TILT_Z)));
            let charge = (use_ticks / crossbow_charge_ticks(use_duration_ticks)).min(1.0);
            push_charge_tail(&mut chain, sign, use_ticks, charge, BOW_CHARGE_Z_POS_SCALE);
        }
        HandUseAnim::Spear => {
            push_item_arm_transform(&mut chain, sign, equip);
            chain.push(HandTransformOp::Translate([
                sign * SPEAR_OFFSET[0],
                SPEAR_OFFSET[1],
                SPEAR_OFFSET[2],
            ]));
            chain.push(HandTransformOp::RotateX(radians(SPEAR_TILT_X)));
            chain.push(HandTransformOp::RotateY(radians(sign * SPEAR_TILT_Y)));
            chain.push(HandTransformOp::RotateZ(radians(sign * CHARGE_TILT_Z)));
            let charge = (use_ticks / SPEAR_USE_TICKS).min(1.0);
            push_charge_tail(&mut chain, sign, use_ticks, charge, BOW_CHARGE_Z_SCALE);
        }
        HandUseAnim::Spyglass => {
            push_item_arm_transform(&mut chain, sign, equip);
            // `renderSpyglass`: `f = getUseItemRemainingTicks() % 10`,
            // `x = -15 + 75 * cos(f * 2π)`, then `translate`, `X(-80)`, `Y(±90)`
            // and the wobble `X(x)` around the eyepiece. The `-0.25, 0.22,
            // 0.35` placement is vanilla's *right*-arm branch; the left arm is
            // `0.1, 0.83, 0.35` … `-0.3, 0.22, 0.35`, which is not the mirror
            // image, so a left-hand spyglass needs a per-arm branch (the
            // current pass mirrors the right-arm chain; see the module report).
            let duration = finite_or(use_duration_ticks, 0.0);
            let remaining = (duration - use_ticks).max(0.0);
            let wobble = remaining % 10.0;
            let angle = -15.0 + 75.0 * (wobble * TAU).cos();
            match arm {
                HandArm::Right => {
                    chain.push(HandTransformOp::Translate([-0.25, 0.22, 0.35]));
                    chain.push(HandTransformOp::RotateX(radians(-80.0)));
                    chain.push(HandTransformOp::RotateY(radians(90.0)));
                    chain.push(HandTransformOp::RotateZ(radians(0.0)));
                    chain.push(HandTransformOp::RotateX(radians(angle)));
                }
                HandArm::Left => {
                    chain.push(HandTransformOp::Translate([0.1, 0.83, 0.35]));
                    chain.push(HandTransformOp::RotateX(radians(-80.0)));
                    chain.push(HandTransformOp::RotateY(radians(-90.0)));
                    chain.push(HandTransformOp::RotateX(radians(angle)));
                    chain.push(HandTransformOp::Translate([-0.3, 0.22, 0.35]));
                }
            }
        }
    }
    chain
}

/// `CrossbowItem.getChargeDuration` from the wire's `getUseDuration`.
///
/// `getUseDuration` is `getChargeDuration + 3`, so the resolved duration is the
/// data path and [`CROSSBOW_CHARGE_TICKS`] is only the no-fact answer. A Quick
/// Charge stack needs the enchanted value, which the wire does not carry yet.
fn crossbow_charge_ticks(use_duration_ticks: f32) -> f32 {
    let duration = finite_or(use_duration_ticks, 0.0);
    if duration > CROSSBOW_USE_DURATION_TAIL_TICKS {
        duration - CROSSBOW_USE_DURATION_TAIL_TICKS
    } else {
        CROSSBOW_CHARGE_TICKS
    }
}

/// The chain this pass draws: hand bob, the vanilla hand chain for the current
/// [`ViewmodelGeometryKind`], then the held model's own placement.
///
/// Model data comes from the caller. [`build_viewmodel_geometry`] and
/// [`viewmodel_pose`] pass `None` because a pure geometry helper has no asset
/// context; the pass itself resolves the model in
/// [`FirstPersonViewmodelPass::encode_hand`] and draws vanilla's real
/// `firstperson_*` placement.
pub fn viewmodel_transform_chain(
    vm: &FirstPersonViewmodel,
    arm_model: ArmModel,
) -> HandTransformChain {
    viewmodel_transform_chain_with(vm, arm_model, false, None)
}

/// [`viewmodel_transform_chain`] for one hand, with the held model's
/// `display` placement applied after vanilla's arm chain.
///
/// The chain is always composed in right-hand space; the left hand is the
/// mirror-conjugated chain applied to the *unmirrored* geometry. Vanilla's
/// own composition is exactly that conjugation: the arm chain negates its X
/// terms for the left arm (`A_left = M · A_right · M`), and
/// `ItemTransform.apply(true, ..)` negates `translation.x`/`rotation.y/z`
/// (`apply_left = M · D_left · M` for the raw `firstperson_lefthand` entry
/// `D_left`), so the world-space left-hand chain `A_left · apply_left`
/// factorises as `M · (A_right · D_left) · M`. Everything after `apply` —
/// the `translate(-0.5, -0.5, -0.5)` centring and the model geometry itself —
/// sits outside the mirror pair and must be left alone: feeding the geometry
/// through the unmirrored chain and negating X afterwards drops the inner
/// mirror, which is a model-space mirror of the item vanilla performs (and
/// the reason the shield, whose two entries are not mirror images, renders
/// offscreen when the entry is also wrong).
pub fn viewmodel_transform_chain_with(
    vm: &FirstPersonViewmodel,
    arm_model: ArmModel,
    left_hand: bool,
    model: Option<&HeldItemModel>,
) -> HandTransformChain {
    let mut chain = HandTransformChain::new();
    // `GameRenderer.bobView`'s pose-stack translate, in view space: the hand is
    // drawn on its own projection here, so vanilla's `translate(sway, bounce)`
    // rides the chain instead — the same `(sway, bounce)` the world camera
    // applies (`LiveSession::view_bob`), already in blocks of view space, so
    // no scale factor stands between the two.
    chain.push(HandTransformOp::Translate([
        finite_or(vm.walk_bob_x, 0.0).clamp(-0.12, 0.12),
        finite_or(vm.walk_bob_y, 0.0).clamp(-0.12, 0.12),
        0.0,
    ]));
    let equip_progress = 1.0 - unit_interval(vm.equip_progress);
    let swing_progress = unit_interval(vm.swing_progress);
    let use_ticks = finite_or(vm.use_ticks, 0.0).max(0.0);
    let kind = classify_held_model(vm, model);
    match kind {
        // Vanilla draws an empty stack's arm from `renderArmWithItem`'s
        // `stack.isEmpty()` branch, which exists only for the main hand
        // (`if (mainHand && !player.isInvisible())`): `applyItemArmTransform`
        // is never reached, so the bare arm keeps `renderPlayerArm`'s own
        // chain. [`draws_hand`] admits only the main hand here, and the chain
        // is always composed for the right arm — a left-handed player's main
        // hand is the physical left arm, which `hand_draws_left_arm` mirrors.
        ViewmodelGeometryKind::BareArm => {
            chain.append(&render_player_arm_chain(
                HandArm::Right,
                equip_progress,
                swing_progress,
            ));
            chain.push(HandTransformOp::Translate(arm_model.part_offset()));
        }
        ViewmodelGeometryKind::HeldBlock | ViewmodelGeometryKind::HeldItem => {
            let anim = if vm.scoping {
                HandUseAnim::Spyglass
            } else {
                HandUseAnim::from_using_kind(vm.using_kind)
            };
            chain.append(&render_arm_with_item_chain(
                HandArm::Right,
                anim,
                equip_progress,
                swing_progress,
                use_ticks,
                vm.use_duration_ticks,
            ));
            push_held_model_placement(
                &mut chain,
                model.map_or_else(|| held_model_fallback_box(kind), |model| model.model_box),
                model.and_then(|model| model.display_for_arm(left_hand)),
            );
        }
    }
    chain
}

/// Vanilla `ItemRenderer.renderStatic`'s placement: the model's `display`
/// transform, then the cuboid centre.
///
/// `ItemTransform.apply` pushes translate, `rotationXYZ` (i.e. `Rx * Ry * Rz`)
/// and scale. Vanilla then translates the model by `(-0.5, -0.5, -0.5)`; that
/// shift is already folded into [`HeldModelBox::center`], so the cuboid centre
/// rides the same frame as the display transform and follows its rotations,
/// exactly as the model quads do.
fn push_held_model_placement(
    chain: &mut HandTransformChain,
    model_box: HeldModelBox,
    display: Option<ItemDisplayTransform>,
) {
    if let Some(display) = display.filter(|display| !display.is_identity()) {
        let pose = display.for_hand(false);
        chain.push(HandTransformOp::Translate(pose.translation_blocks));
        chain.push(HandTransformOp::RotateX(pose.rotation_radians[0]));
        chain.push(HandTransformOp::RotateY(pose.rotation_radians[1]));
        chain.push(HandTransformOp::RotateZ(pose.rotation_radians[2]));
        chain.push(HandTransformOp::Scale(pose.scale));
    }
    chain.push(HandTransformOp::Translate(model_box.center));
}

/// Vanilla `ItemInHandLayer.renderArmWithItem` + `ItemRenderer.render`'s
/// `THIRD_PERSON_*_HAND` tail, as a [`HandTransformChain`] for entity staging
/// (IR-4).
///
/// The chain covers the item-side pose ops only; `translateToHand` — the
/// entity model's arm pivot — belongs to the caller's entity pose. Vanilla
/// order (`ItemInHandLayer.renderArmWithItem`, `gev`):
///
/// 1. `mulPose(XP.rotationDegrees(-90))`, `mulPose(YP.rotationDegrees(180))`,
///    `translate(±1/16, 0.125, -0.625)` — the sign is `+1` for the right arm
///    and `-1` for the left (`HumanoidArm` check at the call site).
/// 2. `ItemRenderer.render`: `getTransform(context).apply(leftHand, pose)` —
///    the model's `display.thirdperson_*` entry resolved by
///    [`third_person_hand_pose`] (lefthand falls back to righthand, and
///    `apply` negates `translation.x`/`rotation.y`/`rotation.z` for the left
///    hand), then `translate(-0.5, -0.5, -0.5)`.
///
/// `display_right`/`display_left` are the model JSON's
/// `display.thirdperson_righthand`/`thirdperson_lefthand` entries; pass
/// [`crate::item_visuals_3d::BLOCK_THIRD_PERSON_RIGHT_HAND`] for block items,
/// which inherit `block/block`'s entry.
pub fn third_person_held_item_chain(
    arm: HandArm,
    display_right: Option<ItemDisplayTransform>,
    display_left: Option<ItemDisplayTransform>,
) -> HandTransformChain {
    let left = arm == HandArm::Left;
    let mut chain = HandTransformChain::new();
    chain.push(HandTransformOp::RotateX(-std::f32::consts::FRAC_PI_2));
    chain.push(HandTransformOp::RotateY(std::f32::consts::PI));
    chain.push(HandTransformOp::Translate([
        arm.sign() / MODEL_UNITS_PER_BLOCK,
        0.125,
        -0.625,
    ]));
    if let Some(pose) = third_person_hand_pose(display_right, display_left, left)
        .filter(|pose| *pose != ItemDisplayTransform::IDENTITY.for_hand(left))
    {
        chain.push(HandTransformOp::Translate(pose.translation_blocks));
        chain.push(HandTransformOp::RotateX(pose.rotation_radians[0]));
        chain.push(HandTransformOp::RotateY(pose.rotation_radians[1]));
        chain.push(HandTransformOp::RotateZ(pose.rotation_radians[2]));
        chain.push(HandTransformOp::Scale(pose.scale));
    }
    chain.push(HandTransformOp::Translate([-0.5, -0.5, -0.5]));
    chain
}

/// Flattened summary of the hand chain.
///
/// `aspect` and `time_secs` are accepted for callers that used to shape the
/// pose here: the projection owns the aspect ratio and vanilla's swing and use
/// curves are progress-driven, with no clock term in the transform.
pub fn viewmodel_pose(vm: &FirstPersonViewmodel, _aspect: f32, _time_secs: f32) -> ViewmodelPose {
    viewmodel_transform_chain(vm, ArmModel::Wide)
        .compose()
        .summary_pose()
}

/// Generate camera-space geometry with face UVs. Atlas subrects are applied
/// by the draw pass. The UV rect argument is retained for existing callers.
///
/// Model data is not read here: this is the asset-free entry point, so it draws
/// the documented missing-asset cuboid. [`FirstPersonViewmodelPass::encode_hand`]
/// is the path that resolves the held item's model and passes it down.
#[allow(clippy::too_many_arguments)]
pub fn build_viewmodel_geometry(
    vm: &FirstPersonViewmodel,
    aspect: f32,
    _uv_rect: Option<[f32; 4]>,
    time_secs: f32,
    vertices: &mut [ViewmodelVertex],
    indices: &mut [u16],
) -> Option<ViewmodelGeometryInfo> {
    build_hand_geometry(
        vm,
        aspect,
        time_secs,
        vertices,
        indices,
        false,
        ArmModel::Wide,
        None,
        None,
    )
}

/// [`build_viewmodel_geometry`] with IR-3 per-face UVs for the held block.
///
/// `face_uvs` supplies the six baked face rects (top/bottom/north/south/
/// east/west mapped onto `append_box`'s `up/down/east/west/south/north`
/// order); `None` reproduces [`build_viewmodel_geometry`] exactly. The rects
/// are absolute coordinates into the bound surface texture, so the caller
/// should encode with `uv_rect = None` when the surface is the full atlas.
pub fn build_viewmodel_geometry_with_face_uvs(
    vm: &FirstPersonViewmodel,
    aspect: f32,
    face_uvs: Option<&HeldFaceUvs>,
    time_secs: f32,
    vertices: &mut [ViewmodelVertex],
    indices: &mut [u16],
) -> Option<ViewmodelGeometryInfo> {
    build_hand_geometry(
        vm,
        aspect,
        time_secs,
        vertices,
        indices,
        false,
        ArmModel::Wide,
        None,
        face_uvs,
    )
}

/// Generate the mirrored left-hand geometry for an item equipped in the off
/// hand. An empty off hand returns `None`: vanilla's `renderArmWithItem` draws
/// the bare arm from the main hand only.
pub fn build_offhand_viewmodel_geometry(
    vm: &FirstPersonViewmodel,
    aspect: f32,
    time_secs: f32,
    vertices: &mut [ViewmodelVertex],
    indices: &mut [u16],
) -> Option<ViewmodelGeometryInfo> {
    build_hand_geometry(
        vm,
        aspect,
        time_secs,
        vertices,
        indices,
        true,
        ArmModel::Wide,
        None,
        None,
    )
}

/// Stage a `builtin/entity` held item for one hand in a single call.
///
/// Vanilla hands these items to
/// `BlockEntityWithoutLevelRenderer.renderByItem` *inside* `ItemRenderer.render`,
/// i.e. after `ItemRenderer.renderStatic` applied the model's `display`
/// transform and its `translate(-0.5, -0.5, -0.5)`. The quads
/// [`resolve_builtin_entity_item_mesh`] emits are in that same uncentred model
/// space, so the only geometry work here is the centring shift vanilla does;
/// their UVs are already per corner, and the foil branch is unreachable for
/// these models (`held_item_glint_enabled` keeps the glint pass off them).
///
/// `model` supplies the item's own `display.firstperson_*` placement — the pass
/// assets resolve in [`FirstPersonViewmodelPass::encode_hand`] — and [`None`]
/// keeps the asset-free placement. `color_hint` is the `DyeColor` the stack
/// resolved, forwarded to the resolver. The result is [`None`] when the hand is
/// not drawn, when the held stack's item id is not a `builtin/entity` model, or
/// when the transform produces a non-finite vertex; callers keep the sprite path
/// in each of those cases, which is why this is a separate entry point rather
/// than a branch inside [`build_hand_geometry`].
pub fn stage_builtin_entity_held_item(
    vm: &FirstPersonViewmodel,
    model: Option<&HeldItemModel>,
    color_hint: Option<&str>,
    offhand: bool,
    vertices: &mut [ViewmodelVertex],
    indices: &mut [u16],
) -> Option<ViewmodelGeometryInfo> {
    let side = if offhand {
        HandSide::Off
    } else {
        HandSide::Main
    };
    if !draws_hand(vm, side) {
        return None;
    }
    let quads = resolve_builtin_entity_item_mesh(vm.held_item_name.as_deref()?, color_hint)?;
    // The arm model only shapes the bare-arm cuboid, so `HeldItem` reuses the
    // canonical right-hand item placement and mirrors X once below for the
    // left arm (`hand_draws_left_arm`), matching vanilla's two reflections.
    let left_arm = hand_draws_left_arm(vm, offhand);
    let mut transform =
        viewmodel_transform_chain_with(vm, ArmModel::Wide, left_arm, model).compose();
    if left_arm {
        transform = transform.mirrored_x();
    }
    let color = held_color(vm);
    let mut writer = GeometryWriter {
        vertices,
        indices,
        vertex_count: 0,
        index_count: 0,
    };
    for quad in &quads {
        if !writer.has_quad_capacity() {
            // `VIEWMODEL_MAX_VERTICES` bounds every vanilla BER mesh (the
            // largest, `decorated_pot`, is 28 quads), so reaching this is a
            // caller-sized buffer, not a broken item.
            break;
        }
        // `ItemRenderer.renderStatic` centres the model box before the BER
        // draws into it, so the same shift applies to these quads.
        let corners = quad.corners.map(|[x, y, z]| [x - 0.5, y - 0.5, z - 0.5]);
        writer.append_uv_quad(corners, quad.uv, color);
    }
    if writer.vertex_count == 0 {
        return None;
    }
    for vertex in &mut writer.vertices[..writer.vertex_count] {
        vertex.position = transform.transform_point(vertex.position);
        if !vertex.position.iter().all(|value| value.is_finite()) {
            return None;
        }
    }
    let mut pose = transform.summary_pose();
    for value in pose
        .translation
        .iter_mut()
        .chain(pose.rotation.iter_mut())
        .chain(pose.scale.iter_mut())
    {
        if !value.is_finite() {
            *value = 0.0;
        }
    }
    Some(ViewmodelGeometryInfo {
        // A BER item is drawn from model quads, never from block elements, so
        // it is the `HeldItem` kind whatever `vm.is_block` guessed.
        kind: ViewmodelGeometryKind::HeldItem,
        vertex_count: writer.vertex_count,
        index_count: writer.index_count,
        pose,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_hand_geometry(
    vm: &FirstPersonViewmodel,
    _aspect: f32,
    _time_secs: f32,
    vertices: &mut [ViewmodelVertex],
    indices: &mut [u16],
    offhand: bool,
    arm_model: ArmModel,
    model: Option<&HeldItemModel>,
    face_uvs: Option<&HeldFaceUvs>,
) -> Option<ViewmodelGeometryInfo> {
    if !draws_hand(
        vm,
        if offhand {
            HandSide::Off
        } else {
            HandSide::Main
        },
    ) {
        return None;
    }
    let kind = classify_held_model(vm, model);
    let left_arm = hand_draws_left_arm(vm, offhand);
    // The mirror is folded in *before* the quads are emitted: vanilla transforms
    // each vertex normal by the final pose (`putBulkData`), so a left-hand quad
    // takes the mirrored normal's `minecraft_mix_light` value, not the
    // unmirrored one. Applying `mirrored_x` to the composed transform and then
    // transforming positions is the same point mapping as before.
    let mut transform = viewmodel_transform_chain_with(vm, arm_model, left_arm, model).compose();
    if left_arm {
        transform = transform.mirrored_x();
    }
    let shade = FaceShade::new(&transform);
    let vertex_capacity = vertices.len();
    let index_capacity = indices.len();
    let mut writer = GeometryWriter {
        vertices,
        indices,
        vertex_count: 0,
        index_count: 0,
    };
    if !write_hand_model_geometry(
        &mut writer,
        &HandModelGeometry {
            kind,
            arm_model,
            left_arm,
            vm,
            model,
            face_uvs,
            shade: &shade,
        },
    ) {
        return None;
    }
    // Vanilla `ItemInHandRenderer.renderPlayerArm` re-renders the arm cuboid
    // against the skin's overlay layer when the physical arm's sleeve
    // `PlayerModelPart` is shown; the pass's alpha blend makes the mostly
    // empty overlay texels invisible, matching vanilla's translucent pass.
    if kind == ViewmodelGeometryKind::BareArm
        && sleeve_part_shown(vm.skin_parts, left_arm)
        && writer.vertex_count + 24 <= vertex_capacity
        && writer.index_count + 36 <= index_capacity
    {
        let _ = writer.append_box(
            arm_model.half_extents(),
            // Same pose-derived shading as the arm it overlays: the sleeve is
            // baked from the same `renderPlayerArm` pose, so a frozen table
            // would light the overlay differently from the skin under it.
            shade.box_shades(),
            [1.0; 4],
            arm_overlay_face_uvs(arm_model, left_arm),
        );
    }
    for vertex in &mut writer.vertices[..writer.vertex_count] {
        vertex.position = transform.transform_point(vertex.position);
        if !vertex.position.iter().all(|value| value.is_finite()) {
            return None;
        }
    }
    let mut pose = transform.summary_pose();
    for value in pose
        .translation
        .iter_mut()
        .chain(pose.rotation.iter_mut())
        .chain(pose.scale.iter_mut())
    {
        if !value.is_finite() {
            *value = 0.0;
        }
    }
    Some(ViewmodelGeometryInfo {
        kind,
        vertex_count: writer.vertex_count,
        index_count: writer.index_count,
        pose,
    })
}

/// Per-face `minecraft_mix_light` value for one hand's composed pose.
///
/// Vanilla shades a quad from its **pose-transformed** normal
/// (`VertexConsumer.putBulkData` → `PoseStack$Pose.transformNormal`) through
/// `light.glsl`'s `minecraft_mix_light`, so the same model face is brighter in
/// the GUI than in a swinging hand. [`HandTransform::basis`] is the pose's
/// linear part, so transforming the model-space normal by it and mixing that
/// against the level diffuse pair is the same computation the shader performs.
#[derive(Clone, Copy, Debug)]
struct FaceShade {
    basis: [[f32; 3]; 3],
}

impl FaceShade {
    /// Shading for a pose.
    fn new(transform: &HandTransform) -> Self {
        Self {
            basis: transform.basis,
        }
    }

    /// `minecraft_mix_light` for a model-space normal.
    fn normal(&self, normal: [f32; 3]) -> f32 {
        let n = self.transform_normal(normal);
        let d0 = dot3(LIGHTING_DIFFUSE_0, n).max(0.0);
        let d1 = dot3(LIGHTING_DIFFUSE_1, n).max(0.0);
        ((d0 + d1) * MINECRAFT_LIGHT_POWER + MINECRAFT_AMBIENT_LIGHT).min(1.0)
    }

    /// Shading for a box face.
    fn direction(&self, direction: HeldFaceDirection) -> f32 {
        self.normal(direction.normal())
    }

    /// [`GeometryWriter::append_box`]'s six faces: `up`, `down`, `east`, `west`,
    /// `south`, `north`.
    fn box_shades(&self) -> [f32; 6] {
        [
            self.direction(HeldFaceDirection::Up),
            self.direction(HeldFaceDirection::Down),
            self.direction(HeldFaceDirection::East),
            self.direction(HeldFaceDirection::West),
            self.direction(HeldFaceDirection::South),
            self.direction(HeldFaceDirection::North),
        ]
    }

    /// [`Self::normal`]'s vector step: `basis * n`, normalised.
    fn transform_normal(&self, normal: [f32; 3]) -> [f32; 3] {
        let mut out = [0.0; 3];
        for (value, row) in out.iter_mut().zip(self.basis) {
            *value = row[0] * normal[0] + row[1] * normal[1] + row[2] * normal[2];
        }
        normalize3(out)
    }
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let length = dot3(v, v).sqrt();
    if !length.is_finite() || length <= f32::EPSILON {
        return [0.0, 1.0, 0.0];
    }
    [v[0] / length, v[1] / length, v[2] / length]
}

fn held_color(vm: &FirstPersonViewmodel) -> [f32; 4] {
    let rgb = vm.held_color_rgb.map(|channel| {
        if channel.is_finite() {
            channel.clamp(0.0, 1.0)
        } else {
            1.0
        }
    });
    [rgb[0], rgb[1], rgb[2], 1.0]
}

struct GeometryWriter<'a> {
    vertices: &'a mut [ViewmodelVertex],
    indices: &'a mut [u16],
    vertex_count: usize,
    index_count: usize,
}

impl GeometryWriter<'_> {
    /// Whether one more quad fits the vertex and index buffers.
    fn has_quad_capacity(&self) -> bool {
        self.vertex_count + 4 <= self.vertices.len() && self.index_count + 6 <= self.indices.len()
    }

    fn append_box(
        &mut self,
        [x, y, z]: [f32; 3],
        shades: [f32; 6],
        base_color: [f32; 4],
        face_uvs: [[f32; 4]; 6],
    ) -> bool {
        if self.vertex_count + 24 > self.vertices.len()
            || self.index_count + 36 > self.indices.len()
        {
            return false;
        }
        let faces = [
            [[-x, y, -z], [x, y, -z], [x, y, z], [-x, y, z]],
            [[-x, -y, z], [x, -y, z], [x, -y, -z], [-x, -y, -z]],
            [[x, -y, -z], [x, -y, z], [x, y, z], [x, y, -z]],
            [[-x, -y, z], [-x, -y, -z], [-x, y, -z], [-x, y, z]],
            [[x, -y, z], [-x, -y, z], [-x, y, z], [x, y, z]],
            [[-x, -y, -z], [x, -y, -z], [x, y, -z], [-x, y, -z]],
        ];
        for ((corners, shade), uv) in faces.into_iter().zip(shades).zip(face_uvs) {
            self.append_quad(corners, shade, base_color, uv);
        }
        true
    }

    fn append_quad(
        &mut self,
        corners: [[f32; 3]; 4],
        shade: f32,
        base_color: [f32; 4],
        [u0, v0, u1, v1]: [f32; 4],
    ) {
        let uv = [[u0, v1], [u1, v1], [u1, v0], [u0, v0]];
        let color = [
            base_color[0] * shade,
            base_color[1] * shade,
            base_color[2] * shade,
            base_color[3],
        ];
        self.append_uv_quad(corners, uv, color);
    }

    /// One quad whose per-corner UVs are already resolved — what a
    /// `builtin/entity` mesh carries, since `ModelPart.Cube` bakes one UV per
    /// vertex instead of a rect. Callers bound the buffers with
    /// [`Self::has_quad_capacity`] first.
    fn append_uv_quad(&mut self, corners: [[f32; 3]; 4], uv: [[f32; 2]; 4], color: [f32; 4]) {
        let base = self.vertex_count as u16;
        for (corner, uv) in corners.into_iter().zip(uv) {
            self.vertices[self.vertex_count] = ViewmodelVertex {
                position: corner,
                uv,
                color,
            };
            self.vertex_count += 1;
        }
        for index in [base, base + 1, base + 2, base, base + 2, base + 3] {
            self.indices[self.index_count] = index;
            self.index_count += 1;
        }
    }
}

/// Everything `ItemModelGenerator` bakes for a generated item: the sprite slab
/// and the silhouette strips.
///
/// `processFrames` emits the full-size `(0,0,7.5F)`-`(16,16,8.5F)` element
/// with only its `south` and `north` faces, so the slab has no sides at all;
/// `createSideElements` supplies them from the sprite's opaque spans. Drawing
/// the slab as a closed cuboid instead — which is what this pass used to do —
/// stretches a whole sprite edge across the 1/16-block lip.
///
/// `model_box.center` is subtracted from every corner because
/// [`push_held_model_placement`] re-applies it, so the strips line up with the
/// slab whatever centre the model reports.
fn append_generated_item(
    writer: &mut GeometryWriter<'_>,
    side_elements: &[HeldSideElement],
    color: [f32; 4],
    model_box: HeldModelBox,
    shade: &FaceShade,
) -> bool {
    let [x, y, z] = model_box.half_extents;
    let origin = model_box.center;
    // `south` then `north`, in `append_box`'s corner order. The north quad
    // carries vanilla's mirrored `{16, 0, 0, 16}` face UV.
    let slab = [
        (
            [[x, -y, z], [-x, -y, z], [-x, y, z], [x, y, z]],
            shade.direction(HeldFaceDirection::South),
            [0.0, 0.0, 1.0, 1.0],
        ),
        (
            [[-x, -y, -z], [x, -y, -z], [x, y, -z], [-x, y, -z]],
            shade.direction(HeldFaceDirection::North),
            [1.0, 0.0, 0.0, 1.0],
        ),
    ];
    for (corners, shade, uv) in slab {
        if !writer.has_quad_capacity() {
            return false;
        }
        writer.append_quad(corners, shade, color, uv);
    }
    for element in side_elements {
        let (corners, uv) = generated_item_strip(element, origin);
        if !writer.has_quad_capacity() {
            // `MAX_SIDE_ELEMENTS` bounds the strips well inside the buffer, so
            // exhausting it here means a shorter list was drawn, not a broken
            // item: keep the slab and the strips already written.
            break;
        }
        writer.append_quad(corners, shade.direction(strip_direction(element.face)), color, uv);
    }
    true
}

/// `Direction` a generated item's silhouette strip faces (`SpanFacing
/// .getDirection`), i.e. the model direction whose normal shades it.
fn strip_direction(face: HeldSideFace) -> HeldFaceDirection {
    match face {
        HeldSideFace::Up => HeldFaceDirection::Up,
        HeldSideFace::Down => HeldFaceDirection::Down,
        HeldSideFace::East => HeldFaceDirection::East,
        HeldSideFace::West => HeldFaceDirection::West,
    }
}

/// Emit a block model's `elements` as quads.
///
/// One quad per element face, with the face's own UV rect (`BlockFaceUV`, in
/// `0..16` texture pixels) and its pose-derived `minecraft_mix_light` value —
/// what `ItemRenderer.renderModelLists` draws for a held block. `face_uvs`
/// overrides the rect per box face when a caller resolved six rects into a
/// bound atlas (IR-3); otherwise the model's own rect is used, which reads
/// correctly whenever the bound surface *is* the sprite the face names.
fn append_elements(
    writer: &mut GeometryWriter<'_>,
    elements: &[HeldElement],
    color: [f32; 4],
    face_uvs: Option<&HeldFaceUvs>,
    shade: &FaceShade,
) -> bool {
    let resolved = face_uvs.filter(|uvs| !uvs.is_uniform());
    for element in elements {
        for face in &element.faces {
            let corners = element_face_corners(element, face.direction);
            let uv = match resolved {
                Some(uvs) => uvs.0[box_face_index(face.direction)],
                None => face.uv.map(|unit| unit / MODEL_UNITS_PER_BLOCK),
            };
            let normal = match element.rotation {
                Some(rotation) => rotate_direction(face.direction.normal(), rotation),
                None => face.direction.normal(),
            };
            let face_shade = if element.shade {
                shade.normal(normal)
            } else {
                // `"shade": false` opts the element out of the light mix;
                // vanilla draws it at full brightness.
                1.0
            };
            if !writer.has_quad_capacity() {
                // The hand pass has a fixed vertex budget; a model with more
                // faces than it can hold keeps the quads already written
                // instead of dropping the whole hand.
                return true;
            }
            writer.append_quad(corners, face_shade, color, uv);
        }
    }
    true
}

/// [`GeometryWriter::append_box`]'s face order: `up`, `down`, `east`, `west`,
/// `south`, `north`.
fn box_face_index(direction: HeldFaceDirection) -> usize {
    match direction {
        HeldFaceDirection::Up => 0,
        HeldFaceDirection::Down => 1,
        HeldFaceDirection::East => 2,
        HeldFaceDirection::West => 3,
        HeldFaceDirection::South => 4,
        HeldFaceDirection::North => 5,
    }
}

/// One element face's four corners in block space, in
/// [`GeometryWriter::append_quad`]'s order, with the element's rotation and
/// `rescale` applied and vanilla's `translate(-0.5, -0.5, -0.5)` folded in.
fn element_face_corners(
    element: &HeldElement,
    direction: HeldFaceDirection,
) -> [[f32; 3]; 4] {
    let [x0, y0, z0] = element.from;
    let [x1, y1, z1] = element.to;
    let corners = match direction {
        HeldFaceDirection::Up => [
            [x0, y1, z0],
            [x1, y1, z0],
            [x1, y1, z1],
            [x0, y1, z1],
        ],
        HeldFaceDirection::Down => [
            [x0, y0, z1],
            [x1, y0, z1],
            [x1, y0, z0],
            [x0, y0, z0],
        ],
        HeldFaceDirection::East => [
            [x1, y0, z0],
            [x1, y0, z1],
            [x1, y1, z1],
            [x1, y1, z0],
        ],
        HeldFaceDirection::West => [
            [x0, y0, z1],
            [x0, y0, z0],
            [x0, y1, z0],
            [x0, y1, z1],
        ],
        HeldFaceDirection::South => [
            [x1, y0, z1],
            [x0, y0, z1],
            [x0, y1, z1],
            [x1, y1, z1],
        ],
        HeldFaceDirection::North => [
            [x0, y0, z0],
            [x1, y0, z0],
            [x1, y1, z0],
            [x0, y1, z0],
        ],
    };
    corners.map(|corner| {
        let corner = match element.rotation {
            Some(rotation) => rotate_point(corner, rotation),
            None => corner,
        };
        corner.map(|unit| unit / MODEL_UNITS_PER_BLOCK - 0.5)
    })
}

/// `BlockElementRotation` applied to one model-space point.
///
/// Vanilla rotates the element about `origin` on `axis` by `angle`, and scales
/// the two axes perpendicular to `axis` by `1 / cos(angle)` when `rescale` is
/// set. Both are plain formulas, and the origin/point share the same frame, so
/// the `-0.5` translate can be applied afterwards.
fn rotate_point(point: [f32; 3], rotation: HeldElementRotation) -> [f32; 3] {
    let (sin, cos) = rotation.angle_degrees.to_radians().sin_cos();
    let rescaled = if rotation.rescale && cos.abs() > f32::EPSILON {
        scale_perpendicular(point, rotation.origin, rotation.axis, 1.0 / cos.abs())
    } else {
        point
    };
    let offset = [
        rescaled[0] - rotation.origin[0],
        rescaled[1] - rotation.origin[1],
        rescaled[2] - rotation.origin[2],
    ];
    let rotated = match rotation.axis {
        HeldAxis::X => [
            offset[0],
            offset[1] * cos - offset[2] * sin,
            offset[1] * sin + offset[2] * cos,
        ],
        HeldAxis::Y => [
            offset[0] * cos + offset[2] * sin,
            offset[1],
            -offset[0] * sin + offset[2] * cos,
        ],
        HeldAxis::Z => [
            offset[0] * cos - offset[1] * sin,
            offset[0] * sin + offset[1] * cos,
            offset[2],
        ],
    };
    [
        rotated[0] + rotation.origin[0],
        rotated[1] + rotation.origin[1],
        rotated[2] + rotation.origin[2],
    ]
}

fn scale_perpendicular(
    point: [f32; 3],
    origin: [f32; 3],
    axis: HeldAxis,
    factor: f32,
) -> [f32; 3] {
    let mut out = point;
    for index in 0..3 {
        let is_axis = matches!(
            (axis, index),
            (HeldAxis::X, 0) | (HeldAxis::Y, 1) | (HeldAxis::Z, 2)
        );
        if !is_axis {
            out[index] = origin[index] + (point[index] - origin[index]) * factor;
        }
    }
    out
}

/// Rotate a normal by an element's rotation (translation-free).
fn rotate_direction(normal: [f32; 3], rotation: HeldElementRotation) -> [f32; 3] {
    let (sin, cos) = rotation.angle_degrees.to_radians().sin_cos();
    let rotated = match rotation.axis {
        HeldAxis::X => [
            normal[0],
            normal[1] * cos - normal[2] * sin,
            normal[1] * sin + normal[2] * cos,
        ],
        HeldAxis::Y => [
            normal[0] * cos + normal[2] * sin,
            normal[1],
            -normal[0] * sin + normal[2] * cos,
        ],
        HeldAxis::Z => [
            normal[0] * cos - normal[1] * sin,
            normal[0] * sin + normal[1] * cos,
            normal[2],
        ],
    };
    normalize3(rotated)
}

/// Corners and UV rect for one silhouette strip, in the order
/// [`GeometryWriter::append_quad`] expects: bottom-left, bottom-right,
/// top-right, top-left as seen from the face's outside.
///
/// The pass never culls (`cull_mode: None`), so the direction vanilla stores on
/// a span — including its surprising `LEFT`→`EAST` / `RIGHT`→`WEST` mapping —
/// only picks the strip's shade, not which side draws. The corners still keep
/// both kinds of strip readable: a horizontal strip carries the sprite's `u`
/// along `X`, a vertical one carries its `v` along `Y`, so the one texel of
/// sprite the span selects lands on the strip instead of being stretched over
/// the whole lip.
fn generated_item_strip(element: &HeldSideElement, origin: [f32; 3]) -> ([[f32; 3]; 4], [f32; 4]) {
    let block = |units: [f32; 3]| {
        [
            units[0] / MODEL_UNITS_PER_BLOCK - 0.5 - origin[0],
            units[1] / MODEL_UNITS_PER_BLOCK - 0.5 - origin[1],
            units[2] / MODEL_UNITS_PER_BLOCK - 0.5 - origin[2],
        ]
    };
    let min = block(element.min);
    let max = block(element.max);
    let (x0, x1) = (min[0], max[0]);
    let (y0, y1) = (min[1], max[1]);
    let (z0, z1) = (min[2], max[2]);
    let corners = match element.face {
        // Horizontal strips run along `X`; the `Z` band is the slab thickness.
        HeldSideFace::Up | HeldSideFace::Down => {
            [[x0, y0, z1], [x1, y0, z1], [x1, y0, z0], [x0, y0, z0]]
        }
        // Vertical strips run along `Y`, still inside the same `Z` band.
        HeldSideFace::East => [[x0, y0, z0], [x0, y0, z1], [x0, y1, z1], [x0, y1, z0]],
        HeldSideFace::West => [[x0, y0, z1], [x0, y0, z0], [x0, y1, z0], [x0, y1, z1]],
    };
    (corners, element.uv)
}

/// `ItemRenderer.render`'s foil gate.
///
/// A `builtin/entity` model is drawn by
/// `BlockEntityWithoutLevelRenderer.renderByItem` and returns **before** the
/// foil branch, so a shield, trident, banner or chest never glints however it
/// is enchanted — not in the hand, not in a slot.
fn held_item_glint_enabled(enchanted: bool, model: Option<&HeldItemModel>) -> bool {
    enchanted && !model.is_some_and(|model| model.block_entity_model)
}

#[allow(clippy::too_many_arguments)]
fn make_uniforms(
    aspect: f32,
    light_rgb: [f32; 3],
    uv_rect: Option<[f32; 4]>,
    enchanted: bool,
    time_secs: f32,
    surface_loaded: bool,
    glint_loaded: bool,
    glint: (f32, f32),
) -> ViewmodelUniforms {
    let light = light_rgb.map(|channel| {
        if channel.is_finite() {
            channel.clamp(0.0, 4.0)
        } else {
            1.0
        }
    });
    let uv_rect = uv_rect
        .filter(|rect| rect.iter().all(|v| v.is_finite()))
        .unwrap_or([0.0, 0.0, 1.0, 1.0]);
    // `setupGlintTexturing`: the scroll comes from the wall clock scaled by
    // `Options.glintSpeed`, and the translation is `(-f, +f1)`.
    let scroll = megu_client_mesh::glint::glint_scroll(
        (finite_or(time_secs, 0.0).max(0.0) * 1000.0) as u64,
        megu_client_mesh::glint::glint_speed_or_default(glint.0),
    );
    ViewmodelUniforms {
        projection: viewmodel_projection(aspect),
        uv_rect,
        light_color: [light[0], light[1], light[2], 1.0],
        glint_time: [
            if enchanted { 1.0 } else { 0.0 },
            finite_or(time_secs, 0.0),
            0.0,
            0.0,
        ],
        texture_state: [f32::from(surface_loaded), f32::from(glint_loaded), 0.0, 0.0],
        glint_matrix: [
            -scroll[0],
            scroll[1],
            megu_client_mesh::glint::GlintVariant::Item.scale(),
            megu_client_mesh::glint::glint_fade(
                megu_client_mesh::glint::glint_strength_or_default(glint.1),
                1.0,
            ),
        ],
    }
}

/// First-person hand projection.
///
/// Vanilla renders the hands with `GameRenderer.getProjectionMatrix(
/// getFov(camera, partialTick, false))`: the `useFovSetting = false` branch
/// starts from the literal `70.0` (`ges.class` `getFov` offsets 11-17, `ldc2_w
/// 70.0d`, only overridden by the death/zoom modifiers), so the hand FOV is
/// `70°` whatever the player's `options.fov` is set to. Half of that is the
/// `35.0` tangent below.
fn viewmodel_projection(aspect: f32) -> [[f32; 4]; 4] {
    let aspect = finite_or(aspect, 16.0 / 9.0).clamp(0.25, 8.0);
    let near = 0.05;
    let far = 4.0;
    let f = 1.0 / (35.0_f32.to_radians()).tan();
    let depth_scale = far / (near - far);
    let depth_bias = far * near / (near - far);
    [
        [f / aspect, 0.0, 0.0, 0.0],
        [0.0, f, 0.0, 0.0],
        [0.0, 0.0, depth_scale, -1.0],
        [0.0, 0.0, depth_bias, 0.0],
    ]
}

fn fallback_arm_skin() -> [u8; (ARM_SKIN_SIZE * ARM_SKIN_SIZE * 4) as usize] {
    let mut rgba = [0; (ARM_SKIN_SIZE * ARM_SKIN_SIZE * 4) as usize];
    // Paint the shoulder and sleeve above the exposed forearm in each arm's
    // own vanilla unwrap region — `PlayerModel.createMesh` gives the left arm
    // its own `texOffs(32, 48)` sheet area rather than mirroring the right
    // arm's `(40, 16)`, so a region left empty draws an invisible hand. The
    // left region also carries a cuff at the wrist end so it is the arm's
    // own sheet content, not a clone of the right arm's: vanilla's separate
    // `texOffs` exists precisely so the two hands can differ, and the band
    // lands on the texels the first-person pose actually shows — the
    // shoulder band above unwraps onto the arm end the view carries below
    // the frame. The unused regions of the sheet stay transparent.
    for &(origin_u, origin_v, cuffed_wrist) in &[
        (ARM_SKIN_U, ARM_SKIN_V, false),
        (LEFT_ARM_SKIN_U, LEFT_ARM_SKIN_V, true),
    ] {
        for y in origin_v..origin_v + 16 {
            for x in origin_u..origin_u + 16 {
                let color: [u8; 3] = match (x - origin_u, y - origin_v) {
                    (4..=7, 0..=3) | (_, 4..=7) => [58, 115, 133],
                    (_, 8) => [47, 96, 111],
                    (_, 14..=15) if cuffed_wrist => [58, 115, 133],
                    (8..=11, 0..=3) | (_, 9..=15) => [184, 134, 105],
                    _ => continue,
                };
                let shade = ((x ^ y) & 3) as i8 * 2 - 3;
                let [r, g, b] = color.map(|channel| channel.saturating_add_signed(shade));
                let offset = ((y * ARM_SKIN_SIZE + x) * 4) as usize;
                rgba[offset..offset + 4].copy_from_slice(&[r, g, b, 255]);
            }
        }
    }
    rgba
}

fn valid_rgba_texture(device: &wgpu::Device, width: u32, height: u32, rgba: &[u8]) -> bool {
    let max_dimension = device.limits().max_texture_dimension_2d;
    width > 0
        && height > 0
        && width <= max_dimension
        && height <= max_dimension
        && u64::from(width)
            .checked_mul(u64::from(height))
            .and_then(|pixels| pixels.checked_mul(4))
            .and_then(|bytes| usize::try_from(bytes).ok())
            == Some(rgba.len())
}

fn make_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniform_buffer: &wgpu::Buffer,
    surface_view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    glint_view: &wgpu::TextureView,
    glint_sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("first-person-viewmodel-bind-group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(surface_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(glint_view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::Sampler(glint_sampler),
            },
        ],
    })
}

fn radians(degrees: f32) -> f32 {
    degrees * PI / 180.0
}

fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

fn unit_interval(value: f32) -> f32 {
    finite_or(value, 0.0).clamp(0.0, 1.0)
}


// ---------------------------------------------------------------------------
// First-person filled map rendering (Vanilla `ItemInHandRenderer` + `MapRenderer`)
// ---------------------------------------------------------------------------

/// Vanilla `MapRenderer` canvas width and height in map texels (`128 × 128`).
pub const FILLED_MAP_CANVAS_SIZE: f32 = 128.0;

/// Vanilla `ItemInHandRenderer.renderMap` parchment border minimum (`-7.0`).
pub const FILLED_MAP_PARCHMENT_MIN: f32 = -7.0;

/// Vanilla `ItemInHandRenderer.renderMap` parchment border maximum (`135.0`).
pub const FILLED_MAP_PARCHMENT_MAX: f32 = 135.0;

/// Vanilla `MapRenderer.MapInstance.draw` Z offset (`-0.01`) placing the
/// 128×128 map canvas slightly in front of the parchment background.
pub const FILLED_MAP_CANVAS_Z_OFFSET: f32 = -0.01;

/// Vanilla `ItemInHandRenderer.renderMap` uniform map scale (`0.38F`).
pub const FILLED_MAP_SCALE: f32 = 0.38;

/// Vanilla `ItemInHandRenderer.renderMap` texel-to-unit scale (`1.0 / 128.0`).
pub const FILLED_MAP_PIXEL_SCALE: f32 = 0.007_812_5;

/// Total vertices written by [`build_filled_map_geometry`] (4 parchment + 4 canvas).
pub const FILLED_MAP_VERTEX_COUNT: usize = 8;

/// Total indices written by [`build_filled_map_geometry`] (6 parchment + 6 canvas).
pub const FILLED_MAP_INDEX_COUNT: usize = 12;

/// First-person pose branch for a held `minecraft:filled_map`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FilledMapPoseKind {
    /// Vanilla `ItemInHandRenderer.renderTwoHandedMap` (main-hand map with empty offhand).
    TwoHanded {
        /// Player camera pitch in degrees (`-90.0` looking up .. `+90.0` looking down).
        pitch_degrees: f32,
    },
    /// Vanilla `ItemInHandRenderer.renderOneHandedMap` (map held in one hand alongside another item).
    OneHanded {
        /// Which arm holds the map (`HandArm::Right` or `HandArm::Left`).
        arm: HandArm,
    },
}

/// Geometry summary returned by [`build_filled_map_geometry`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FilledMapGeometryInfo {
    /// Total vertices emitted (`FILLED_MAP_VERTEX_COUNT`).
    pub vertex_count: usize,
    /// Total indices emitted (`FILLED_MAP_INDEX_COUNT`).
    pub index_count: usize,
    /// Start index of the parchment background quad in the index buffer.
    pub parchment_first_index: usize,
    /// Index count for the parchment background quad (`6`).
    pub parchment_index_count: usize,
    /// Start index of the 128×128 map canvas quad in the index buffer.
    pub canvas_first_index: usize,
    /// Index count for the 128×128 map canvas quad (`6`).
    pub canvas_index_count: usize,
    /// Flattened summary pose of the map transform chain.
    pub pose: ViewmodelPose,
}

/// Returns `true` when `item_name` identifies a Vanilla filled map item.
pub fn is_filled_map_item(item_name: Option<&str>) -> bool {
    matches!(item_name, Some("minecraft:filled_map" | "filled_map"))
}

/// Vanilla `ItemInHandRenderer.calculateMapTilt(float pitch)`:
///
/// ```text
/// float g = clamp(1.0 - pitch / 45.0 + 0.1, 0.0, 1.0);
/// return -cos(g * PI) * 0.5 + 0.5;
/// ```
///
/// Returns `1.0` when looking horizontally or upward (`pitch <= 4.5°`) and
/// smoothly eases to `0.0` as the player looks downward (`pitch >= 49.5°`).
pub fn calculate_map_tilt(pitch_degrees: f32) -> f32 {
    let pitch = finite_or(pitch_degrees, 0.0);
    let g = (1.0 - pitch / 45.0 + 0.1).clamp(0.0, 1.0);
    -(g * PI).cos() * 0.5 + 0.5
}

/// Build the Vanilla `ItemInHandRenderer` `PoseStack` chain for a first-person
/// filled map in either two-handed or one-handed pose, including the final
/// `renderMap` canvas orientation and `1/128` pixel scale.
pub fn filled_map_transform_chain(
    pose_kind: FilledMapPoseKind,
    equip_progress: f32,
    swing_progress: f32,
) -> HandTransformChain {
    let equip = unit_interval(equip_progress);
    let swing = unit_interval(swing_progress);
    let mut chain = HandTransformChain::new();

    match pose_kind {
        FilledMapPoseKind::TwoHanded { pitch_degrees } => {
            let f = swing.sqrt();
            let g = -0.2 * (swing * PI).sin();
            let h = -0.4 * (f * PI).sin();
            chain.push(HandTransformOp::Translate([0.0, -g * 0.5, h]));
            let tilt = calculate_map_tilt(pitch_degrees);
            chain.push(HandTransformOp::Translate([
                0.0,
                0.04 + equip * -1.2 + tilt * -0.5,
                -0.72,
            ]));
            chain.push(HandTransformOp::RotateX(radians(tilt * -85.0)));
            let j = (f * PI).sin();
            chain.push(HandTransformOp::RotateX(radians(j * 20.0)));
            chain.push(HandTransformOp::Scale([2.0, 2.0, 2.0]));
        }
        FilledMapPoseKind::OneHanded { arm } => {
            let sign = arm.sign();
            chain.push(HandTransformOp::Translate([sign * 0.125, -0.125, 0.0]));
            chain.push(HandTransformOp::Translate([
                sign * 0.51,
                -0.08 + equip * -1.2,
                -0.75,
            ]));
            let g = swing.sqrt();
            let h = (g * PI).sin();
            let i = -0.5 * h;
            let j = 0.4 * (g * TAU).sin();
            let k = -0.3 * (swing * PI).sin();
            chain.push(HandTransformOp::Translate([sign * i, j - 0.3 * h, k]));
            chain.push(HandTransformOp::RotateX(radians(h * -45.0)));
            chain.push(HandTransformOp::RotateY(radians(sign * h * -30.0)));
        }
    }

    // Vanilla `ItemInHandRenderer.renderMap` canvas orientation & scale.
    chain.push(HandTransformOp::RotateY(PI));
    chain.push(HandTransformOp::RotateZ(PI));
    chain.push(HandTransformOp::Scale([FILLED_MAP_SCALE; 3]));
    chain.push(HandTransformOp::Translate([-0.5, -0.5, 0.0]));
    chain.push(HandTransformOp::Scale([FILLED_MAP_PIXEL_SCALE; 3]));
    chain
}

/// Convert a `[u0, v0, u1, v1]` rect into the 4 per-corner UVs matching
/// Vanilla `ItemInHandRenderer.renderMap` and `MapRenderer.MapInstance.draw`
/// vertex order: bottom-left, bottom-right, top-right, top-left.
pub fn filled_map_uv_corners(rect: [f32; 4]) -> [[f32; 2]; 4] {
    let valid = rect.iter().all(|v| v.is_finite()) && rect[0] <= rect[2] && rect[1] <= rect[3];
    let [u0, v0, u1, v1] = if valid { rect } else { [0.0, 0.0, 1.0, 1.0] };
    [[u0, v1], [u1, v1], [u1, v0], [u0, v0]]
}

/// Build the first-person filled map geometry (parchment background quad +
/// 128×128 map canvas quad) transformed into camera space via
/// [`filled_map_transform_chain`].
///
/// Emits 8 vertices and 12 indices:
/// - Indices `0..6`: parchment background spanning `[-7, 135] × [-7, 135]` at `z = 0.0`.
/// - Indices `6..12`: 128×128 map canvas spanning `[0, 128] × [0, 128]` at `z = -0.01`.
///
/// Returns `None` if `vertices`/`indices` lack capacity or if any transformed
/// vertex position is non-finite.
#[allow(clippy::too_many_arguments)]
pub fn build_filled_map_geometry(
    pose_kind: FilledMapPoseKind,
    equip_progress: f32,
    swing_progress: f32,
    parchment_uv_rect: [f32; 4],
    canvas_uv_rect: [f32; 4],
    vertices: &mut [ViewmodelVertex],
    indices: &mut [u16],
) -> Option<FilledMapGeometryInfo> {
    if vertices.len() < FILLED_MAP_VERTEX_COUNT || indices.len() < FILLED_MAP_INDEX_COUNT {
        return None;
    }

    let chain = filled_map_transform_chain(pose_kind, equip_progress, swing_progress);
    let transform = chain.compose();

    let mut writer = GeometryWriter {
        vertices,
        indices,
        vertex_count: 0,
        index_count: 0,
    };

    let p_min = FILLED_MAP_PARCHMENT_MIN;
    let p_max = FILLED_MAP_PARCHMENT_MAX;
    let parchment_corners = [
        [p_min, p_max, 0.0],
        [p_max, p_max, 0.0],
        [p_max, p_min, 0.0],
        [p_min, p_min, 0.0],
    ];
    let parchment_first_index = writer.index_count;
    writer.append_uv_quad(
        parchment_corners,
        filled_map_uv_corners(parchment_uv_rect),
        [1.0; 4],
    );
    let parchment_index_count = writer.index_count - parchment_first_index;

    let size = FILLED_MAP_CANVAS_SIZE;
    let z = FILLED_MAP_CANVAS_Z_OFFSET;
    let canvas_corners = [
        [0.0, size, z],
        [size, size, z],
        [size, 0.0, z],
        [0.0, 0.0, z],
    ];
    let canvas_first_index = writer.index_count;
    writer.append_uv_quad(
        canvas_corners,
        filled_map_uv_corners(canvas_uv_rect),
        [1.0; 4],
    );
    let canvas_index_count = writer.index_count - canvas_first_index;

    for vertex in &mut writer.vertices[..writer.vertex_count] {
        vertex.position = transform.transform_point(vertex.position);
        if !vertex.position.iter().all(|value| value.is_finite()) {
            return None;
        }
    }

    let mut pose = transform.summary_pose();
    for value in pose
        .translation
        .iter_mut()
        .chain(pose.rotation.iter_mut())
        .chain(pose.scale.iter_mut())
    {
        if !value.is_finite() {
            *value = 0.0;
        }
    }

    Some(FilledMapGeometryInfo {
        vertex_count: writer.vertex_count,
        index_count: writer.index_count,
        parchment_first_index,
        parchment_index_count,
        canvas_first_index,
        canvas_index_count,
        pose,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::held_item_model::HeldElementFace;
    use crate::renderer::{probe_adapters, request_gpu_device, GpuDevice};
    use megu_client_mesh::glint::{DEFAULT_GLINT_SPEED, DEFAULT_GLINT_STRENGTH};
    use megu_client_mesh::RenderBackendPreference;

    fn bare_arm() -> FirstPersonViewmodel {
        FirstPersonViewmodel {
            visible: true,
            equip_progress: 1.0,
            ..Default::default()
        }
    }

    /// The 1.21.1 `player` right-arm unwrap at `texOffs(40, 16)`: the wide arm
    /// fills all 16 columns the skin reserves for it. Rect order is
    /// `append_box`'s `+Y, -Y, +X, -X, +Z, -Z`, decoded from `ModelPart.Cube`'s
    /// (`fyk$a`) polygon UVs.
    const WIDE_ARM_UVS: [[u32; 4]; 6] = [
        [48, 16, 52, 20], // +Y
        [44, 20, 48, 16], // -Y
        [48, 32, 52, 20], // +X
        [40, 32, 44, 20], // -X
        [52, 32, 56, 20], // +Z
        [44, 32, 48, 20], // -Z
    ];

    /// The `player_slim` right-arm unwrap at the same `texOffs`: a 3-wide arm
    /// wraps over 14 of the 16 columns.
    const SLIM_ARM_UVS: [[u32; 4]; 6] = [
        [47, 16, 50, 20], // +Y
        [44, 20, 47, 16], // -Y
        [47, 32, 51, 20], // +X
        [40, 32, 44, 20], // -X
        [51, 32, 54, 20], // +Z
        [44, 32, 47, 20], // -Z
    ];

    /// The `player` left-arm unwrap at `texOffs(32, 48)`: `PlayerModel`'s
    /// `left_arm` is an unmirrored cuboid with its own sheet region, so the
    /// rects share the right arm's layout but not its texels.
    const LEFT_ARM_UVS: [[u32; 4]; 6] = [
        [40, 48, 44, 52], // +Y
        [36, 52, 40, 48], // -Y
        [40, 64, 44, 52], // +X
        [32, 64, 36, 52], // -X
        [44, 64, 48, 52], // +Z
        [36, 64, 40, 52], // -Z
    ];

    /// The `player_slim` left-arm unwrap at `texOffs(32, 48)`.
    const LEFT_SLIM_ARM_UVS: [[u32; 4]; 6] = [
        [39, 48, 42, 52], // +Y
        [36, 52, 39, 48], // -Y
        [39, 64, 43, 52], // +X
        [32, 64, 36, 52], // -X
        [43, 64, 46, 52], // +Z
        [36, 64, 39, 52], // -Z
    ];

    const fn texel_uv([u0, v0, u1, v1]: [u32; 4]) -> [f32; 4] {
        [
            u0 as f32 / 64.0,
            v0 as f32 / 64.0,
            u1 as f32 / 64.0,
            v1 as f32 / 64.0,
        ]
    }

    /// The four corner UVs `append_quad` writes for a skin rect.
    fn quad_uvs(rect: [u32; 4]) -> [[f32; 2]; 4] {
        let uv = texel_uv(rect);
        [
            [uv[0], uv[3]],
            [uv[2], uv[3]],
            [uv[2], uv[1]],
            [uv[0], uv[1]],
        ]
    }

    fn assert_transform_eq(actual: HandTransform, expected: HandTransform) {
        for (actual, expected) in actual
            .basis
            .iter()
            .flatten()
            .zip(expected.basis.iter().flatten())
        {
            assert!((actual - expected).abs() < 1e-5, "{actual} != {expected}");
        }
        for (actual, expected) in actual.offset.iter().zip(expected.offset) {
            assert!((actual - expected).abs() < 1e-5, "{actual} != {expected}");
        }
    }

    #[test]
    fn arm_models_match_the_vanilla_player_and_slim_cuboids() {
        assert_eq!(
            ArmModel::Wide.dimensions(),
            ArmDimensions {
                width: 4,
                height: 12,
                depth: 4,
            }
        );
        assert_eq!(
            ArmModel::Slim.dimensions(),
            ArmDimensions {
                width: 3,
                height: 12,
                depth: 4,
            }
        );
        // Half extents in blocks: a 4x12x4 pixel arm is 0.25 x 0.75 x 0.25.
        assert_eq!(ArmModel::Wide.half_extents(), [0.125, 0.375, 0.125]);
        assert_eq!(ArmModel::Slim.half_extents(), [0.09375, 0.375, 0.125]);
        // Cube centre plus PartPose.offset: (-5,2,0) + (-1,4,0) pixels, and
        // (-5,2.5,0) + (-0.5,4,0) for the slim model.
        assert_eq!(ArmModel::Wide.part_offset(), [-0.375, 0.375, 0.0]);
        assert_eq!(ArmModel::Slim.part_offset(), [-0.34375, 0.40625, 0.0]);
    }

    #[test]
    fn arm_skin_rects_follow_the_vanilla_box_unwrap() {
        for (model, texels, left_texels) in [
            (ArmModel::Wide, WIDE_ARM_UVS, LEFT_ARM_UVS),
            (ArmModel::Slim, SLIM_ARM_UVS, LEFT_SLIM_ARM_UVS),
        ] {
            assert_eq!(model.face_uvs(), texels.map(texel_uv));
            assert_eq!(model.face_uvs_left(), left_texels.map(texel_uv));
            // The unwrap spans `2 * depth + 2 * width` columns from each
            // `texOffs` origin: all 16 for the wide arm, 14 for the slim one.
            // Right-arm rects live in `v 16..32`, left-arm rects in `v 48..64`.
            for (origin_u, origin_v, texels) in [
                (ARM_SKIN_U, ARM_SKIN_V, texels),
                (LEFT_ARM_SKIN_U, LEFT_ARM_SKIN_V, left_texels),
            ] {
                let columns =
                    origin_u + 2 * model.dimensions().depth + 2 * model.dimensions().width;
                let rows = origin_v + model.dimensions().depth + model.dimensions().height;
                for [u0, v0, u1, v1] in texels {
                    assert!(u0 >= origin_u && u1 >= origin_u);
                    assert!(u0 <= columns && u1 <= columns);
                    assert!(v0 >= origin_v && v0 <= rows);
                    assert!(v1 >= origin_v && v1 <= rows);
                }
            }
        }
    }

    /// Handedness guard: each physical arm must read its own vanilla sheet
    /// region — `texOffs(40, 16)` for the right arm, `texOffs(32, 48)` for the
    /// left — and the sleeve overlays their own `(40, 32)`/`(48, 48)`. The
    /// regions are disjoint, so a mirrored, swapped, or shifted table cannot
    /// pass; the per-face oracle rects above pin the within-region orientation.
    #[test]
    fn arm_skin_regions_are_per_hand_and_not_mirrored() {
        let in_region = |uvs: [[f32; 4]; 6], u: (f32, f32), v: (f32, f32)| {
            uvs.iter().all(|[u0, v0, u1, v1]| {
                [*u0, *u1].iter().all(|x| (u.0..=u.1).contains(x))
                    && [*v0, *v1].iter().all(|y| (v.0..=v.1).contains(y))
            })
        };
        for model in [ArmModel::Wide, ArmModel::Slim] {
            // Base layers: right `u 40..56, v 16..32`; left `u 32..48, v 48..64`.
            assert!(in_region(
                model.face_uvs(),
                (40.0 / 64.0, 56.0 / 64.0),
                (16.0 / 64.0, 32.0 / 64.0)
            ));
            assert!(in_region(
                model.face_uvs_left(),
                (32.0 / 64.0, 48.0 / 64.0),
                (48.0 / 64.0, 64.0 / 64.0)
            ));
            // Sleeve overlays: `right_sleeve` `u 40..56, v 32..48`;
            // `left_sleeve` `u 48..64, v 48..64`.
            assert!(in_region(
                model.overlay_face_uvs(false),
                (40.0 / 64.0, 56.0 / 64.0),
                (32.0 / 64.0, 48.0 / 64.0)
            ));
            assert!(in_region(
                model.overlay_face_uvs(true),
                (48.0 / 64.0, 64.0 / 64.0),
                (48.0 / 64.0, 64.0 / 64.0)
            ));
        }

        // End-to-end through the main pass: the bare arm is the *main* hand's,
        // and the main hand is the physical right arm for a right-handed
        // player (`texOffs(40, 16)`) and the physical left arm
        // (`texOffs(32, 48)`) once `main_hand_left` swaps it.
        for (main_hand_left, expected_uvs) in [(false, WIDE_ARM_UVS), (true, LEFT_ARM_UVS)] {
            let mut vm = bare_arm();
            vm.main_hand_left = main_hand_left;
            let mut vertices = [ViewmodelVertex::ZERO; VIEWMODEL_MAX_VERTICES];
            let mut indices = [0; VIEWMODEL_MAX_INDICES];
            let info =
                build_viewmodel_geometry(&vm, 16.0 / 9.0, None, 0.0, &mut vertices, &mut indices)
                    .unwrap();
            assert_eq!(info.vertex_count, 48);
            for (face, texels) in vertices[..24]
                .as_chunks::<4>()
                .0
                .iter()
                .zip(expected_uvs)
            {
                for (vertex, uv) in face.iter().zip(quad_uvs(texels)) {
                    assert_eq!(vertex.uv, uv);
                }
            }
        }
    }

    #[test]
    fn render_player_arm_chain_keeps_vanilla_operation_order() {
        let chain = render_player_arm_chain(HandArm::Right, 0.0, 0.0);
        assert_eq!(
            chain.ops(),
            [
                HandTransformOp::Translate([0.64000005, -0.6, -0.71999997]),
                HandTransformOp::RotateY(radians(45.0)),
                HandTransformOp::RotateY(0.0),
                HandTransformOp::RotateZ(0.0),
                HandTransformOp::Translate([-1.0, 3.6, 3.5]),
                HandTransformOp::RotateZ(radians(120.0)),
                HandTransformOp::RotateX(radians(200.0)),
                HandTransformOp::RotateY(radians(-135.0)),
                HandTransformOp::Translate([5.6, 0.0, 0.0]),
            ]
        );

        // `equipProgress * ARM_HEIGHT_SCALE` lowers the swapped-in hand.
        let lowered = render_player_arm_chain(HandArm::Right, 1.0, 0.0);
        assert_eq!(
            lowered.ops()[0],
            HandTransformOp::Translate([0.64000005, -1.2, -0.71999997])
        );

        // Swing terms are `-0.3 * sin(sqrt(p) * PI)` and friends, offset from
        // the settled `(ARM_POS_SCALE * ARM_POS_X, ARM_HEIGHT_SCALE,
        // ARM_POS_SCALE * ARM_POS_Z)` base.
        let rooted = 0.5_f32.sqrt();
        let swinging = render_player_arm_chain(HandArm::Right, 0.0, 0.5);
        assert_eq!(
            swinging.ops()[0],
            HandTransformOp::Translate([
                -0.3 * (rooted * PI).sin() + 0.64000005,
                0.4 * (rooted * TAU).sin() - 0.6,
                -0.4 * (0.5 * PI).sin() - 0.71999997,
            ])
        );
        assert_eq!(
            swinging.ops()[2],
            HandTransformOp::RotateY(radians((rooted * PI).sin() * 70.0))
        );
        assert_eq!(
            swinging.ops()[3],
            HandTransformOp::RotateZ(radians((0.25 * PI).sin() * -20.0))
        );
    }

    #[test]
    fn item_chain_keeps_vanilla_swing_and_attack_curves() {
        let chain =
            render_arm_with_item_chain(HandArm::Right, HandUseAnim::None, 0.0, 0.5, 0.0, 0.0);
        let rooted = 0.5_f32.sqrt();
        let preswing = (0.5 * 0.5 * PI).sin();
        let rooted_sin = (rooted * PI).sin();
        assert_eq!(
            chain.ops(),
            [
                HandTransformOp::Translate([
                    -0.4 * (rooted * PI).sin(),
                    0.2 * (rooted * TAU).sin(),
                    -0.2 * (0.5 * PI).sin(),
                ]),
                HandTransformOp::Translate([0.56, -0.52, -0.72]),
                HandTransformOp::RotateY(radians(45.0 + preswing * -20.0)),
                HandTransformOp::RotateZ(radians(rooted_sin * -20.0)),
                HandTransformOp::RotateX(radians(rooted_sin * -80.0)),
                HandTransformOp::RotateY(radians(-45.0)),
            ]
        );

        // `applyItemArmTransform` settles 0.6 blocks above the swap pose.
        let swapped =
            render_arm_with_item_chain(HandArm::Right, HandUseAnim::None, 1.0, 0.0, 0.0, 0.0);
        assert_eq!(
            swapped.ops()[1],
            HandTransformOp::Translate([0.56, -1.12, -0.72])
        );

        // A blocking shield adds nothing beyond the arm transform: vanilla
        // raises the shield from the shield model, not from this chain.
        let block =
            render_arm_with_item_chain(HandArm::Right, HandUseAnim::Block, 0.0, 0.0, 1.0, 0.0);
        assert_eq!(
            block.ops(),
            [HandTransformOp::Translate([0.56, -0.52, -0.72])]
        );
        assert_transform_eq(
            block.compose(),
            render_arm_with_item_chain(HandArm::Right, HandUseAnim::None, 0.0, 0.0, 0.0, 0.0)
                .compose(),
        );
    }

    #[test]
    fn eat_curve_runs_on_the_remaining_fraction() {
        // `fraction = 1 - progress`, so the chew jiggle only starts once the
        // food is up and `1 - fraction^27` saturates as the bite finishes.
        let early =
            render_arm_with_item_chain(HandArm::Right, HandUseAnim::Eat, 0.0, 0.0, 3.0, 32.0);
        assert_eq!(early.ops().len(), 5);
        let late =
            render_arm_with_item_chain(HandArm::Right, HandUseAnim::Eat, 0.0, 0.0, 16.0, 32.0);
        assert_eq!(late.ops().len(), 6);
        match late.ops()[0] {
            HandTransformOp::Translate([x, y, z]) => {
                assert_eq!((x, z), (0.0, 0.0));
                assert!(y > 0.09 && y <= 0.1, "chew jiggle out of range: {y}");
            }
            other => panic!("expected the chew translate, got {other:?}"),
        }
        let jiggle = (1.0 - 0.5_f64.powi(27)) as f32;
        assert_eq!(
            late.ops()[1],
            HandTransformOp::Translate([jiggle * 0.6, jiggle * -0.5, 0.0])
        );
        assert_eq!(
            late.ops()[2],
            HandTransformOp::RotateY(radians(jiggle * 90.0))
        );
        assert_eq!(
            late.ops()[3],
            HandTransformOp::RotateX(radians(jiggle * 10.0))
        );
        assert_eq!(
            late.ops()[4],
            HandTransformOp::RotateZ(radians(jiggle * 30.0))
        );
        assert_eq!(
            late.ops()[5],
            HandTransformOp::Translate([0.56, -0.52, -0.72])
        );
    }

    #[test]
    fn charge_branches_scale_z_and_hold_no_clock_term() {
        for (anim, z_push, offset, full_ticks) in [
            (HandUseAnim::Bow, 0.04, BOW_OFFSET, BOW_USE_TICKS),
            (
                HandUseAnim::Crossbow,
                0.04,
                CROSSBOW_OFFSET,
                CROSSBOW_CHARGE_TICKS,
            ),
            (HandUseAnim::Spear, 0.2, SPEAR_OFFSET, SPEAR_USE_TICKS),
        ] {
            // Each branch normalises the tick clock by its own duration, so a
            // full charge is that many ticks — not a percentage of 1.6 s.
            let full = render_arm_with_item_chain(HandArm::Right, anim, 0.0, 0.0, full_ticks, 0.0);
            let ops = full.ops();
            // Charge tail: tremor, `Z` push, `Z` scale, closing `Axis.YN` turn.
            assert_eq!(ops[1], HandTransformOp::Translate(offset));
            assert_eq!(
                ops[ops.len() - 3],
                HandTransformOp::Translate([0.0, 0.0, z_push])
            );
            assert_eq!(ops[ops.len() - 2], HandTransformOp::Scale([1.0, 1.0, 1.2]));
            assert_eq!(ops[ops.len() - 1], HandTransformOp::RotateY(radians(-45.0)));
            let half =
                render_arm_with_item_chain(HandArm::Right, anim, 0.0, 0.0, full_ticks / 2.0, 0.0);
            assert_ne!(half.ops(), ops, "half the charge ticks must differ");

            let mut vm = FirstPersonViewmodel {
                visible: true,
                held_item_name: Some("minecraft:bow".to_owned()),
                using_kind: match anim {
                    HandUseAnim::Bow => FirstPersonUseKind::BowDraw,
                    HandUseAnim::Crossbow => FirstPersonUseKind::CrossbowCharge,
                    _ => FirstPersonUseKind::TridentThrow,
                },
                use_ticks: 0.5,
                equip_progress: 1.0,
                ..Default::default()
            };
            // The tremor is charge-driven; the clock no longer moves the hand.
            let early = viewmodel_pose(&vm, 16.0 / 9.0, 0.13);
            assert_eq!(early, viewmodel_pose(&vm, 16.0 / 9.0, 0.47));
            vm.use_ticks = 0.9;
            assert_ne!(early, viewmodel_pose(&vm, 16.0 / 9.0, 0.13));
        }
    }

    #[test]
    fn left_hand_chain_is_the_mirrored_right_hand_chain() {
        for swing in [0.0, 0.25, 0.5, 1.0] {
            let right = render_player_arm_chain(HandArm::Right, 0.3, swing).compose();
            let left = render_player_arm_chain(HandArm::Left, 0.3, swing).compose();
            assert_transform_eq(left, right.mirrored_x());
        }
        for anim in [
            HandUseAnim::None,
            HandUseAnim::Eat,
            HandUseAnim::Block,
            HandUseAnim::Bow,
            HandUseAnim::Crossbow,
            HandUseAnim::Spear,
        ] {
            for progress in [0.0, 0.4, 1.0] {
                let right = render_arm_with_item_chain(
                    HandArm::Right,
                    anim,
                    0.2,
                    0.5,
                    progress * 20.0,
                    20.0,
                )
                .compose();
                let left = render_arm_with_item_chain(
                    HandArm::Left,
                    anim,
                    0.2,
                    0.5,
                    progress * 20.0,
                    20.0,
                )
                .compose();
                assert_transform_eq(left, right.mirrored_x());
            }
        }
    }

    #[test]
    fn bare_arm_geometry_is_the_wide_cuboid_through_the_vanilla_chain() {
        let vm = bare_arm();
        let mut vertices = [ViewmodelVertex::ZERO; VIEWMODEL_MAX_VERTICES];
        let mut indices = [0; VIEWMODEL_MAX_INDICES];
        // The empty hand is the main hand's: `draws_hand` keeps the off-hand
        // pass away from it, so the arm geometry comes from the main-hand
        // entry.
        assert!(
            build_offhand_viewmodel_geometry(&vm, 16.0 / 9.0, 0.0, &mut vertices, &mut indices)
                .is_none(),
            "the off-hand pass must never draw the bare arm"
        );
        let info =
            build_viewmodel_geometry(&vm, 16.0 / 9.0, None, 0.0, &mut vertices, &mut indices)
                .unwrap();
        assert_eq!(info.kind, ViewmodelGeometryKind::BareArm);
        // Vanilla `renderPlayerArm` emits the arm twice when the physical
        // arm's sleeve `PlayerModelPart` is shown: the base layer plus the
        // `left_sleeve` overlay cuboid, so 48 vertices / 72 indices here.
        assert_eq!((info.vertex_count, info.index_count), (48, 72));
        // The main hand of a right-handed player draws the physical right
        // arm, whose cuboid unwraps from `texOffs(40, 16)` — not the left
        // arm's `(32, 48)` region. Face shades come from `minecraft_mix_light`
        // over the `renderPlayerArm` pose's transformed normals, so they are
        // derived from the same chain the geometry is posed by — not a frozen
        // per-face table.
        let left_arm = hand_draws_left_arm(&vm, false);
        let mut arm_chain =
            viewmodel_transform_chain_with(&vm, ArmModel::Wide, left_arm, None).compose();
        if left_arm {
            arm_chain = arm_chain.mirrored_x();
        }
        let arm_shades = FaceShade::new(&arm_chain).box_shades();
        let faces = [
            (WIDE_ARM_UVS[0], arm_shades[0]),
            (WIDE_ARM_UVS[1], arm_shades[1]),
            (WIDE_ARM_UVS[2], arm_shades[2]),
            (WIDE_ARM_UVS[3], arm_shades[3]),
            (WIDE_ARM_UVS[4], arm_shades[4]),
            (WIDE_ARM_UVS[5], arm_shades[5]),
        ];
        for (face, (texels, shade)) in vertices[..24].as_chunks::<4>().0.iter().zip(faces) {
            for (vertex, uv) in face.iter().zip(quad_uvs(texels)) {
                assert_eq!(vertex.uv, uv);
                assert_eq!(vertex.color, [shade, shade, shade, 1.0]);
            }
        }
        let distance = |a: usize, b: usize| {
            vertices[a]
                .position
                .iter()
                .zip(vertices[b].position)
                .map(|(a, b)| (a - b).powi(2))
                .sum::<f32>()
                .sqrt()
        };
        // 4 x 12 x 4 pixels on a 16-pixel block: a quarter block wide and three
        // quarters tall, not the half-size cuboid the pass used to emit.
        for (actual, expected) in [
            (distance(0, 1), 0.25),
            (distance(1, 2), 0.25),
            (distance(9, 10), 0.75),
        ] {
            assert!((actual - expected).abs() < 1e-5, "{actual} != {expected}");
        }

        // `renderPlayerArm` points the arm into the screen, so the hand end
        // (local +Y) sits higher, further right and further away than the
        // shoulder end.
        let chain = viewmodel_transform_chain(&vm, ArmModel::Wide);
        let hand = chain.transform_point([0.0, 0.375, 0.0]);
        let shoulder = chain.transform_point([0.0, -0.375, 0.0]);
        assert!(hand[0] > shoulder[0] && hand[1] > shoulder[1] && hand[2] < shoulder[2]);
        assert!((hand[1] - shoulder[1]).abs() < 0.4);

        let fov_y = 2.0 * (1.0 / viewmodel_projection(16.0 / 9.0)[1][1]).atan();
        assert!((fov_y.to_degrees() - 70.0).abs() < 1e-5);
    }

    #[test]
    fn main_hand_left_swaps_the_physical_arm_and_its_sleeve_layer() {
        // `Options.mainHand = LEFT` (`client_information.main_hand == 0`):
        // vanilla's `renderArmWithItem` puts the main hand on the left arm, so
        // the bare arm — which only the main hand ever draws — now reads the
        // `left_sleeve` bit (`0x04`) instead of the right one.
        let mut vm = bare_arm();
        vm.main_hand_left = true;
        let mut vertices = [ViewmodelVertex::ZERO; VIEWMODEL_MAX_VERTICES];
        let mut indices = [0; VIEWMODEL_MAX_INDICES];
        for (skin_parts, expected) in [(0x08u8, (24, 36)), (0x04, (48, 72)), (0x00, (24, 36))] {
            vm.skin_parts = skin_parts;
            let info =
                build_viewmodel_geometry(&vm, 16.0 / 9.0, None, 0.0, &mut vertices, &mut indices)
                    .unwrap();
            assert_eq!(
                (info.vertex_count, info.index_count),
                expected,
                "skin_parts {skin_parts:#04x}"
            );
        }

        // The same swap mirrors the main hand's held-item geometry: every
        // vertex lands at the negated X of the right-hand pose.
        let right = held_item_vm();
        let mut left = right.clone();
        left.main_hand_left = true;
        let mut right_vertices = [ViewmodelVertex::ZERO; VIEWMODEL_MAX_VERTICES];
        let mut right_indices = [0; VIEWMODEL_MAX_INDICES];
        let mut left_vertices = [ViewmodelVertex::ZERO; VIEWMODEL_MAX_VERTICES];
        let mut left_indices = [0; VIEWMODEL_MAX_INDICES];
        let right_info = build_hand_geometry(
            &right,
            16.0 / 9.0,
            0.0,
            &mut right_vertices,
            &mut right_indices,
            false,
            ArmModel::Wide,
            None,
            None,
        )
        .unwrap();
        let left_info = build_hand_geometry(
            &left,
            16.0 / 9.0,
            0.0,
            &mut left_vertices,
            &mut left_indices,
            false,
            ArmModel::Wide,
            None,
            None,
        )
        .unwrap();
        assert_eq!(left_info.vertex_count, right_info.vertex_count);
        // The exact composition mirrors the chain rather than the emitted
        // vertices, so the mirror correspondence holds as a set: the left
        // hand renders the same triangles at x-negated positions, with the
        // mirror permutation inside the cuboid invisible per index.
        let quantize = |v: &ViewmodelVertex| {
            [
                (v.position[0] * 4096.0).round() as i64,
                (v.position[1] * 4096.0).round() as i64,
                (v.position[2] * 4096.0).round() as i64,
            ]
        };
        let mut right_mirrored: Vec<_> = right_vertices[..right_info.vertex_count]
            .iter()
            .map(|v| {
                let mut q = quantize(v);
                q[0] = -q[0];
                q
            })
            .collect();
        let mut left_positions: Vec<_> = left_vertices[..left_info.vertex_count]
            .iter()
            .map(quantize)
            .collect();
        right_mirrored.sort();
        left_positions.sort();
        assert_eq!(left_positions, right_mirrored);
    }

    #[test]
    fn slim_arm_geometry_narrows_the_cuboid_and_its_pivot() {
        let vm = bare_arm();
        let mut vertices = [ViewmodelVertex::ZERO; VIEWMODEL_MAX_VERTICES];
        let mut indices = [0; VIEWMODEL_MAX_INDICES];
        {
            let mut writer = GeometryWriter {
                vertices: &mut vertices,
                indices: &mut indices,
                vertex_count: 0,
                index_count: 0,
            };
            assert!(writer.append_box(
                ArmModel::Slim.half_extents(),
                [1.0; 6],
                [1.0; 4],
                ArmModel::Slim.face_uvs(),
            ));
        }
        let distance = |a: usize, b: usize| {
            vertices[a]
                .position
                .iter()
                .zip(vertices[b].position)
                .map(|(a, b)| (a - b).powi(2))
                .sum::<f32>()
                .sqrt()
        };
        assert!((distance(0, 1) - 0.1875).abs() < 1e-6);
        assert!((distance(9, 10) - 0.75).abs() < 1e-6);

        // The slim pivot is half a pixel lower and the cuboid half a pixel
        // narrower, so the hand lands somewhere else entirely.
        let slim =
            viewmodel_transform_chain(&vm, ArmModel::Slim).transform_point([0.0, 0.375, 0.0]);
        let wide =
            viewmodel_transform_chain(&vm, ArmModel::Wide).transform_point([0.0, 0.375, 0.0]);
        assert!((slim[0] - wide[0]).abs() > 1e-4);
        assert!((slim[2] - wide[2]).abs() > 1e-4);
    }

    #[test]
    fn viewmodel_pose_reports_the_composed_chain() {
        let rest = viewmodel_pose(&bare_arm(), 16.0 / 9.0, 0.0);
        // Bare hand at rest: the arm cuboid centre in camera space.
        assert!((rest.translation[0] - 0.6104).abs() < 1e-3);
        assert!((rest.translation[1] + 0.6553).abs() < 1e-3);
        assert!((rest.translation[2] + 0.8319).abs() < 1e-3);
        assert!((rest.scale[0] - 1.0).abs() < 1e-5);
        assert!((rest.scale[1] - 1.0).abs() < 1e-5);
        assert!((rest.scale[2] - 1.0).abs() < 1e-5);

        // The swap pose hangs `ARM_HEIGHT_SCALE` lower than the settled hand.
        let mut swapped = bare_arm();
        swapped.equip_progress = 0.0;
        let lowered = viewmodel_pose(&swapped, 16.0 / 9.0, 0.0);
        assert!(lowered.translation[1] < rest.translation[1] - 0.59);

        // Walk bob rides the chain's first operation.
        let mut walking = bare_arm();
        walking.walk_bob_x = 0.04;
        walking.walk_bob_y = -0.03;
        let bobbed = viewmodel_pose(&walking, 16.0 / 9.0, 0.0);
        assert!(bobbed.translation[0] > rest.translation[0]);
        assert!(bobbed.translation[1] < rest.translation[1]);

        // Asset-free held items sit on the item anchor; the resolved model's
        // display transform and centred geometry are applied by the render pass.
        let held = FirstPersonViewmodel {
            visible: true,
            held_item_name: Some("minecraft:stone".to_owned()),
            is_block: true,
            equip_progress: 1.0,
            ..Default::default()
        };
        let block = viewmodel_pose(&held, 16.0 / 9.0, 0.0);
        assert!((block.translation[0] - 0.56).abs() < 1e-5);
        assert!((block.translation[1] + 0.52).abs() < 1e-5);
        assert!((block.translation[2] + 0.72).abs() < 1e-5);
    }

    #[test]
    fn fallback_skin_has_opaque_arm_faces_and_distinct_sleeve_and_wrist_colors() {
        let rgba = fallback_arm_skin();
        let pixel = |x, y| {
            let start = ((y * ARM_SKIN_SIZE + x) * 4) as usize;
            <[u8; 4]>::try_from(&rgba[start..start + 4]).unwrap()
        };
        for y in 20..32 {
            for x in 40..56 {
                assert_eq!(pixel(x, y)[3], 255);
            }
        }
        let top = pixel(44, 16);
        let sleeve = pixel(44, 20);
        let forearm = pixel(44, 28);
        let bottom = pixel(48, 16);
        assert_eq!(top, sleeve);
        assert_eq!(bottom, forearm);
        assert!(sleeve[2] > sleeve[0] && forearm[0] > forearm[2]);
        assert_ne!(pixel(44, 28), pixel(45, 28), "forearm uses pixel shading");
        assert_eq!(pixel(0, 0), [0; 4]);
    }

    #[test]
    fn shader_validates_and_decodes_vertex_srgb() {
        use wgpu::naga::{front::wgsl, valid::*};

        let module = wgsl::parse_str(VIEWMODEL_WGSL).expect("viewmodel WGSL parses");
        Validator::new(ValidationFlags::all(), Capabilities::empty())
            .validate(&module)
            .expect("viewmodel WGSL validates");
        assert!(VIEWMODEL_WGSL.contains("srgb_to_linear_rgb(in.color.rgb)"));
    }

    #[test]
    fn skin_upload_and_draw_keep_the_arm_and_item_atlas_independent() {
        let backend = RenderBackendPreference::Auto;
        if probe_adapters(backend).is_empty() {
            crate::renderer::skip_without_gpu(
                "viewmodel arm texture test: no wgpu adapter available",
            );
            return;
        }
        let ctx = request_gpu_device(backend, None, None).expect("request viewmodel test device");
        let mut pass = FirstPersonViewmodelPass::new(
            &ctx.device,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            wgpu::TextureFormat::Depth32Float,
            ctx.pipeline_cache(),
        );
        let arm = bare_arm();
        let held = FirstPersonViewmodel {
            held_item_name: Some("minecraft:stone".to_owned()),
            is_block: true,
            ..bare_arm()
        };
        let atlas = [160, 0, 0, 255].repeat(64 * 64);
        assert!(pass.upload_surface_texture(&ctx.device, &ctx.queue, 64, 64, &atlas));
        assert_eq!(
            pass.surface_texture.format(),
            wgpu::TextureFormat::Rgba8UnormSrgb
        );
        assert_eq!(
            pass.arm_skin_texture.format(),
            wgpu::TextureFormat::Rgba8UnormSrgb
        );

        // An empty stack draws the bare arm from the main hand's
        // `renderArmWithItem` branch, so the main-hand encode is the one that
        // reaches the target with the arm skin bound: right arm shows warm
        // skin (distinct from the pure-red `[160, 0, 0]` item atlas), and
        // switching to left-handed reaches the left arm's cuffed wrist texels
        // (`B > R`).
        let fallback_right = draw_pixels(&ctx, &mut pass, &arm, false);
        assert!(fallback_right
            .iter()
            .any(|p| p[3] != 0 && p[0] > p[2] && p[1] > 40 && p[2] > 40));
        let left_arm = FirstPersonViewmodel {
            main_hand_left: true,
            ..arm.clone()
        };
        let fallback_left = draw_pixels(&ctx, &mut pass, &left_arm, false);
        assert!(fallback_left.iter().any(|p| p[3] != 0 && p[2] > p[0]));

        let mut skin = fallback_arm_skin();
        for pixel in skin
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .filter(|pixel| pixel[3] != 0)
        {
            pixel.copy_from_slice(&[0, 160, 0, 255]);
        }
        assert!(pass.upload_arm_skin_texture(&ctx.device, &ctx.queue, 64, 64, &skin));
        assert!(!pass.upload_arm_skin_texture(&ctx.device, &ctx.queue, 64, 64, &skin[..4]));
        assert_eq!(pass.surface_texture_size(), (64, 64));
        for (vm, lit_channel, offhand) in [(&arm, 1, false), (&held, 0, false)] {
            let pixels = draw_pixels(&ctx, &mut pass, vm, offhand);
            let visible: Vec<_> = pixels.iter().filter(|p| p[3] != 0).collect();
            assert!(
                visible.len() > 16,
                "viewmodel did not rasterize enough pixels"
            );
            assert!(visible.iter().all(|p| {
                p[lit_channel] > 0 && p[lit_channel] <= 161 && p[1 - lit_channel] == 0 && p[2] == 0
            }));
        }
    }

    fn draw_pixels(
        ctx: &GpuDevice,
        pass: &mut FirstPersonViewmodelPass,
        vm: &FirstPersonViewmodel,
        offhand: bool,
    ) -> Vec<[u8; 4]> {
        // At 64 pixels wide, a row of RGBA is already copy-aligned.
        let size = wgpu::Extent3d {
            width: 64,
            height: 36,
            depth_or_array_layers: 1,
        };
        let texture = |format, usage| {
            ctx.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let target = texture(
            wgpu::TextureFormat::Rgba8UnormSrgb,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let depth = texture(
            wgpu::TextureFormat::Depth32Float,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let readback = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(size.width * size.height * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = ctx.device.create_command_encoder(&Default::default());
        pass.encode_hand(
            &ctx.queue,
            &mut encoder,
            &target.create_view(&Default::default()),
            &depth.create_view(&Default::default()),
            vm,
            16.0 / 9.0,
            [1.0; 3],
            Some([0.0, 0.0, 0.125, 0.125]),
            false,
            0.0,
            offhand,
            wgpu::LoadOp::Clear(1.0),
        );
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size.width * 4),
                    rows_per_image: Some(size.height),
                },
            },
            size,
        );
        ctx.queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            tx.send(result).unwrap();
        });
        ctx.device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_secs(30)),
            })
            .unwrap();
        rx.recv_timeout(std::time::Duration::from_secs(30))
            .unwrap()
            .unwrap();
        let mapped = slice.get_mapped_range().unwrap();
        bytemuck::cast_slice(&mapped).to_vec()
    }

    /// A held sprite model: `item/generated`'s geometry with the strips the
    /// JAR read produced. `None` is "no sprite was read", the documented
    /// single-cuboid fallback.
    fn generated_model(side_elements: Option<Vec<HeldSideElement>>) -> HeldItemModel {
        HeldItemModel {
            kind: HeldModelKind::Flat,
            model_box: HeldItemModel::FLAT_BOX,
            elements: Vec::new(),
            overrides: Vec::new(),
            side_elements,
            firstperson_right: None,
            firstperson_left: None,
            thirdperson_right: None,
            thirdperson_left: None,
            fixed: None,
            block_entity_model: false,
        }
    }

    /// `block/cube`'s single element: a full `0..16` box with one face per
    /// direction, each sampling its own slot.
    fn cube_element() -> HeldElement {
        HeldElement {
            from: [0.0; 3],
            to: [16.0; 3],
            rotation: None,
            shade: true,
            faces: HeldFaceDirection::ALL
                .into_iter()
                .map(|direction| HeldElementFace {
                    direction,
                    texture: format!("minecraft:block/test_{}", direction.as_str()),
                    uv: [0.0, 0.0, 16.0, 16.0],
                    tint_index: None,
                    cullface: Some(direction),
                    uv_rotation: 0,
                })
                .collect(),
        }
    }

    /// A block-shaped model, which never carries strips.
    fn solid_model() -> HeldItemModel {
        HeldItemModel {
            kind: HeldModelKind::Solid,
            model_box: HeldItemModel::SOLID_BOX,
            elements: vec![cube_element()],
            overrides: Vec::new(),
            side_elements: None,
            firstperson_right: None,
            firstperson_left: None,
            thirdperson_right: None,
            thirdperson_left: None,
            fixed: None,
            block_entity_model: false,
        }
    }

    /// A `builtin/entity` model: drawn by a BER, never by the foil pass.
    fn block_entity_model() -> HeldItemModel {
        HeldItemModel {
            block_entity_model: true,
            ..solid_model()
        }
    }

    fn held_item_vm() -> FirstPersonViewmodel {
        FirstPersonViewmodel {
            visible: true,
            held_item_name: Some("minecraft:apple".to_owned()),
            equip_progress: 1.0,
            ..Default::default()
        }
    }

    fn write_model_geometry(
        vm: &FirstPersonViewmodel,
        model: &HeldItemModel,
    ) -> (
        ViewmodelGeometryInfo,
        [ViewmodelVertex; VIEWMODEL_MAX_VERTICES],
        [u16; VIEWMODEL_MAX_INDICES],
    ) {
        let mut vertices = [ViewmodelVertex::default(); VIEWMODEL_MAX_VERTICES];
        let mut indices = [0; VIEWMODEL_MAX_INDICES];
        let info = build_hand_geometry(
            vm,
            16.0 / 9.0,
            0.0,
            &mut vertices,
            &mut indices,
            false,
            ArmModel::Wide,
            Some(model),
            None,
        )
        .expect("a held sprite emits geometry");
        (info, vertices, indices)
    }

    /// Each corner's UV as `append_quad` writes it.
    fn quad_corner_uvs(vertices: &[ViewmodelVertex], quad: usize) -> [[f32; 2]; 4] {
        let mut uvs = [[0.0; 2]; 4];
        for (slot, uv) in uvs.iter_mut().enumerate() {
            *uv = vertices[quad * 4 + slot].uv;
        }
        uvs
    }

    /// GL-6: a `builtin/entity` model is drawn by a BER and returns before the
    /// foil branch, so it must never take the glint — while an ordinary item
    /// model still does.
    #[test]
    fn builtin_entity_models_never_glint() {
        assert!(held_item_glint_enabled(true, None));
        assert!(held_item_glint_enabled(true, Some(&solid_model())));
        assert!(held_item_glint_enabled(true, Some(&generated_model(None))));
        assert!(!held_item_glint_enabled(true, Some(&block_entity_model())));
        assert!(!held_item_glint_enabled(
            false,
            Some(&generated_model(None))
        ));
    }

    /// The pass now feeds the shader the vanilla texturing matrix instead of
    /// an invented scroll: 8.0 for items, `GlintAlpha` from the shipped
    /// 0.75 default, and `(-f, +f1)` from `setupGlintTexturing`.
    #[test]
    fn the_glint_uniforms_carry_the_vanilla_matrix() {
        let defaults = (DEFAULT_GLINT_SPEED, DEFAULT_GLINT_STRENGTH);
        let uniforms = make_uniforms(16.0 / 9.0, [1.0; 3], None, true, 0.0, true, true, defaults);
        assert_eq!(
            uniforms.glint_matrix[2],
            megu_client_mesh::glint::GlintVariant::Item.scale()
        );
        assert!((uniforms.glint_matrix[3] - 0.75).abs() < 1e-6);
        assert_eq!(uniforms.glint_matrix[0], 0.0);
        assert_eq!(uniforms.glint_matrix[1], 0.0);
        // Half of the U period advances the translation by -0.5; the V phase
        // keeps its own (faster) period.
        let half_u = megu_client_mesh::glint::GLINT_U_PERIOD_MILLIS as f32
            / 2.0
            / (megu_client_mesh::glint::DEFAULT_GLINT_SPEED * 8.0)
            / 1000.0;
        let advanced = make_uniforms(
            16.0 / 9.0,
            [1.0; 3],
            None,
            true,
            half_u,
            true,
            true,
            defaults,
        );
        assert!((advanced.glint_matrix[0] + 0.5).abs() < 1e-4);
    }

    /// `Options.glintSpeed` / `Options.glintStrength` reach the uniform: the
    /// speed scales the `setupGlintTexturing` clock and the strength *is*
    /// `GlintAlpha`. A value the slider cannot produce falls back to the
    /// shipped default instead of freezing the foil.
    #[test]
    fn custom_glint_options_reach_the_viewmodel_uniform() {
        let custom = make_uniforms(
            16.0 / 9.0,
            [1.0; 3],
            None,
            true,
            1.0,
            true,
            true,
            (0.25, 1.0),
        );
        assert!((custom.glint_matrix[3] - 1.0).abs() < 1e-6);
        let scroll = megu_client_mesh::glint::glint_scroll(1_000, 0.25);
        assert!((custom.glint_matrix[0] + scroll[0]).abs() < 1e-6);
        assert!((custom.glint_matrix[1] - scroll[1]).abs() < 1e-6);

        let slow = make_uniforms(
            16.0 / 9.0,
            [1.0; 3],
            None,
            true,
            1.0,
            true,
            true,
            (0.125, 0.25),
        );
        let fast = make_uniforms(
            16.0 / 9.0,
            [1.0; 3],
            None,
            true,
            1.0,
            true,
            true,
            (0.5, 0.25),
        );
        assert!((slow.glint_matrix[3] - 0.25).abs() < 1e-6);
        // Twice the speed, twice the scroll — the periods still come from
        // `client-port`, not from the shader.
        assert!((fast.glint_matrix[1] - slow.glint_matrix[1] * 4.0).abs() < 1e-6);

        let degenerate = make_uniforms(
            16.0 / 9.0,
            [1.0; 3],
            None,
            true,
            1.0,
            true,
            true,
            (f32::NAN, f32::NAN),
        );
        let defaults = make_uniforms(
            16.0 / 9.0,
            [1.0; 3],
            None,
            true,
            1.0,
            true,
            true,
            (DEFAULT_GLINT_SPEED, DEFAULT_GLINT_STRENGTH),
        );
        assert_eq!(degenerate.glint_matrix[0], defaults.glint_matrix[0]);
        assert_eq!(degenerate.glint_matrix[1], defaults.glint_matrix[1]);
        assert_eq!(degenerate.glint_matrix[3], defaults.glint_matrix[3]);
    }

    #[test]
    fn a_generated_item_draws_the_slab_and_one_quad_per_span() {
        let strips = vec![
            HeldSideElement {
                face: HeldSideFace::Up,
                min: [2.0, 12.0, 7.5],
                max: [4.0, 12.0, 8.5],
                uv: [0.125, 0.25, 0.25, 0.3125],
            },
            HeldSideElement {
                face: HeldSideFace::East,
                min: [2.0, 11.0, 7.5],
                max: [2.0, 12.0, 8.5],
                uv: [0.125, 0.25, 0.1875, 0.375],
            },
        ];
        let (info, vertices, indices) =
            write_model_geometry(&held_item_vm(), &generated_model(Some(strips)));
        assert_eq!(info.kind, ViewmodelGeometryKind::HeldItem);
        // `processFrames` emits the slab's `south` and `north` faces only, so
        // two quads plus the strips — not the six-face cuboid the pass drew
        // before.
        assert_eq!(info.vertex_count, 4 * 4);
        assert_eq!(info.index_count, 6 * 4);
        let slab_uvs = quad_corner_uvs(&vertices, 0);
        assert_eq!(
            slab_uvs,
            [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]],
            "the south face carries the sprite unmirrored"
        );
        let back_uvs = quad_corner_uvs(&vertices, 1);
        assert_eq!(
            back_uvs,
            [[1.0, 1.0], [0.0, 1.0], [0.0, 0.0], [1.0, 0.0]],
            "the north face carries vanilla's `{{16,0,0,16}}` mirrored UV"
        );
        for index in &indices[..info.index_count] {
            assert!((*index as usize) < info.vertex_count);
        }
        for vertex in &vertices[..info.vertex_count] {
            assert!(vertex.position.iter().all(|value| value.is_finite()));
            assert!(vertex.uv.iter().all(|value| (0.0..=1.0).contains(value)));
        }
    }

    #[test]
    fn a_generated_item_without_a_sprite_keeps_the_closed_cuboid() {
        let (info, _, _) = write_model_geometry(&held_item_vm(), &generated_model(None));
        assert_eq!(info.kind, ViewmodelGeometryKind::HeldItem);
        assert_eq!(info.vertex_count, 24);
        assert_eq!(info.index_count, 36);
    }

    #[test]
    fn a_generated_item_with_no_span_keeps_the_bare_slab() {
        let (info, _, _) =
            write_model_geometry(&held_item_vm(), &generated_model(Some(Vec::new())));
        assert_eq!(
            info.vertex_count, 8,
            "a fully transparent sprite leaves the two slab faces and nothing else"
        );
        assert_eq!(info.index_count, 12);
    }

    #[test]
    fn a_silhouette_strip_lands_on_its_vanilla_span_bounds() {
        // `(2, 12..12)` on a 16x16 sprite: one texel tall, two wide, in the
        // slab's `7.5..8.5` Z band. The pass writes model space, where vanilla
        // has already translated by `-0.5`.
        let up = HeldSideElement {
            face: HeldSideFace::Up,
            min: [2.0, 12.0, 7.5],
            max: [4.0, 12.0, 8.5],
            uv: [0.125, 0.25, 0.25, 0.3125],
        };
        let (corners, uv) = generated_item_strip(&up, [0.0; 3]);
        assert_eq!(uv, up.uv);
        assert_eq!(
            corners,
            [
                [-0.375, 0.25, 0.03125],
                [-0.25, 0.25, 0.03125],
                [-0.25, 0.25, -0.03125],
                [-0.375, 0.25, -0.03125],
            ]
        );

        // A vertical strip spans `y` and is degenerate in `x`.
        let east = HeldSideElement {
            face: HeldSideFace::East,
            min: [2.0, 11.0, 7.5],
            max: [2.0, 12.0, 8.5],
            uv: [0.125, 0.25, 0.1875, 0.375],
        };
        let (corners, _) = generated_item_strip(&east, [0.0; 3]);
        for [x, _, _] in corners {
            assert_eq!(x, -0.375);
        }
        assert_eq!(corners[0][1], 0.1875);
        assert_eq!(corners[2][1], 0.25);
    }

    #[test]
    fn a_strip_is_shaded_by_the_pose_transformed_normal_it_faces() {
        // `SpanFacing.getDirection`: a `LEFT` strip is the EAST face, a `RIGHT`
        // strip the WEST one, and the shading is `minecraft_mix_light` of that
        // direction's normal through the composed pose — not a table entry.
        assert_eq!(strip_direction(HeldSideFace::Up), HeldFaceDirection::Up);
        assert_eq!(strip_direction(HeldSideFace::Down), HeldFaceDirection::Down);
        assert_eq!(strip_direction(HeldSideFace::East), HeldFaceDirection::East);
        assert_eq!(strip_direction(HeldSideFace::West), HeldFaceDirection::West);
        let identity = FaceShade::new(&HandTransform::IDENTITY);
        for direction in HeldFaceDirection::ALL {
            let value = identity.direction(direction);
            assert!(
                (0.4..=1.0).contains(&value),
                "mix_light must stay inside [0.4, 1.0], got {value} for {direction:?}"
            );
        }
        // `light.glsl`'s ambient floor is 0.4 and the up normal's mix is the
        // saturated top value.
        assert!((identity.direction(HeldFaceDirection::Up) - 1.0).abs() < 1e-6);
        assert!(
            identity.direction(HeldFaceDirection::Down) >= MINECRAFT_AMBIENT_LIGHT - 1e-6
        );
    }

    /// The pose changes the shade, which is exactly what a per-direction table
    /// could not express: the same `up` normal under a 90° pitch is the old
    /// `south` face.
    #[test]
    fn the_same_normal_shades_differently_under_a_rotated_pose() {
        let mut chain = HandTransformChain::new();
        chain.push(HandTransformOp::RotateX(std::f32::consts::FRAC_PI_2));
        let rotated = FaceShade::new(&chain.compose());
        let identity = FaceShade::new(&HandTransform::IDENTITY);
        assert!(
            (rotated.direction(HeldFaceDirection::Up)
                - identity.direction(HeldFaceDirection::South))
            .abs()
                < 1e-5,
            "a +90° X rotation must turn the up normal into south's shading"
        );
    }

    #[test]
    fn a_block_shaped_model_ignores_strip_data() {
        let mut model = solid_model();
        model.side_elements = Some(vec![HeldSideElement {
            face: HeldSideFace::Up,
            min: [0.0, 16.0, 7.5],
            max: [16.0, 16.0, 8.5],
            uv: [0.0, 0.0, 1.0, 0.0625],
        }]);
        let (info, _, _) = write_model_geometry(&held_item_vm(), &model);
        assert_eq!(info.kind, ViewmodelGeometryKind::HeldBlock);
        assert_eq!(
            info.vertex_count, 24,
            "`block/cube` is a closed cuboid; amounts are never generated"
        );
    }

    #[test]
    fn the_strip_cap_fits_the_fixed_vertex_and_index_buffers() {
        use crate::held_item_model::MAX_SIDE_ELEMENTS;
        const _: () = assert!(4 * (MAX_SIDE_ELEMENTS + 2) <= VIEWMODEL_MAX_VERTICES);
        const _: () = assert!(6 * (MAX_SIDE_ELEMENTS + 2) <= VIEWMODEL_MAX_INDICES);

        // A writer too small for the strips still draws the slab instead of
        // failing the whole hand: only the slab's two quads fit here.
        let mut vertices = [ViewmodelVertex::default(); 8];
        let mut indices = [0u16; 12];
        let mut writer = GeometryWriter {
            vertices: &mut vertices,
            indices: &mut indices,
            vertex_count: 0,
            index_count: 0,
        };
        let strips = vec![HeldSideElement {
            face: HeldSideFace::Up,
            min: [0.0, 16.0, 7.5],
            max: [16.0, 16.0, 8.5],
            uv: [0.0, 0.0, 1.0, 0.0625],
        }];
        let shade = FaceShade::new(&HandTransform::IDENTITY);
        assert!(append_generated_item(
            &mut writer,
            &strips,
            [1.0; 4],
            HeldItemModel::FLAT_BOX,
            &shade
        ));
        assert_eq!(writer.vertex_count, 8);
        assert_eq!(writer.index_count, 12);
    }

    /// IR-3: `HeldFaceUvs` validation rejects inverted or non-finite rects and
    /// detects the uniform fallback.
    #[test]
    fn held_face_uvs_validate_rects() {
        assert!(HeldFaceUvs::UNIFORM.is_uniform());
        assert!(HeldFaceUvs::new([[0.0, 0.0, 1.0, 1.0]; 6]).is_some());
        assert!(
            !HeldFaceUvs::new([[1.0, 0.0, 0.0, 1.0]; 6]).is_some(),
            "an inverted u range is rejected"
        );
        assert!(
            !HeldFaceUvs::new([[0.0, f32::NAN, 1.0, 1.0]; 6]).is_some(),
            "a non-finite coordinate is rejected"
        );
        let mixed = HeldFaceUvs::new([
            [0.0, 0.0, 0.5, 0.5],
            [0.5, 0.5, 1.0, 1.0],
            [0.0, 0.5, 0.25, 0.75],
            [0.25, 0.0, 0.5, 0.25],
            [0.5, 0.0, 0.75, 0.5],
            [0.75, 0.25, 1.0, 0.5],
        ])
        .expect("six finite ordered rects");
        assert!(!mixed.is_uniform());
    }

    fn block_vm() -> FirstPersonViewmodel {
        FirstPersonViewmodel {
            is_block: true,
            ..held_item_vm()
        }
    }

    /// IR-3: per-face held-block UVs reach every `append_box` quad in
    /// `up, down, east, west, south, north` order — the top face no longer
    /// shares the side rect.
    #[test]
    fn held_block_uses_distinct_per_face_uvs() {
        let rects = [
            [0.0, 0.0, 0.5, 0.5],   // up
            [0.5, 0.5, 1.0, 1.0],   // down
            [0.0, 0.5, 0.25, 0.75], // east
            [0.25, 0.0, 0.5, 0.25], // west
            [0.5, 0.0, 0.75, 0.5],  // south
            [0.75, 0.25, 1.0, 0.5], // north
        ];
        let face_uvs = HeldFaceUvs::new(rects).unwrap();
        let mut vertices = [ViewmodelVertex::default(); VIEWMODEL_MAX_VERTICES];
        let mut indices = [0; VIEWMODEL_MAX_INDICES];
        let info = build_viewmodel_geometry_with_face_uvs(
            &block_vm(),
            16.0 / 9.0,
            Some(&face_uvs),
            0.0,
            &mut vertices,
            &mut indices,
        )
        .expect("a held block emits geometry");
        assert_eq!(info.kind, ViewmodelGeometryKind::HeldBlock);
        // `append_quad` writes corner UVs as `[u0,v1], [u1,v1], [u1,v0], [u0,v0]`.
        assert_eq!(quad_corner_uvs(&vertices, 0)[0], [0.0, 0.5]);
        assert_eq!(quad_corner_uvs(&vertices, 1)[0], [0.5, 1.0]);
        assert_eq!(quad_corner_uvs(&vertices, 2)[0], [0.0, 0.75]);
        assert_ne!(
            quad_corner_uvs(&vertices, 0),
            quad_corner_uvs(&vertices, 2),
            "top and side must carry their own face rects"
        );
    }

    /// IR-3 backward compatibility: `None` face UVs reproduce the uniform
    /// full-surface rect on every quad.
    #[test]
    fn held_block_without_face_uvs_stays_uniform() {
        let mut vertices = [ViewmodelVertex::default(); VIEWMODEL_MAX_VERTICES];
        let mut indices = [0; VIEWMODEL_MAX_INDICES];
        let info = build_viewmodel_geometry_with_face_uvs(
            &block_vm(),
            16.0 / 9.0,
            None,
            0.0,
            &mut vertices,
            &mut indices,
        )
        .expect("a held block emits geometry");
        assert_eq!(info.kind, ViewmodelGeometryKind::HeldBlock);
        for quad in 0..6 {
            assert_eq!(quad_corner_uvs(&vertices, quad)[0], [0.0, 1.0]);
        }
    }

    /// IR-4: `third_person_held_item_chain` is `ItemInHandLayer`'s arm pose
    /// plus `ItemRenderer.render`'s `thirdperson_*` display tail for a block
    /// item — `block/block`'s `rotation [75, 45, 0]`, `translation
    /// [0, 2.5, 0]` sixteenths, `scale 0.375`.
    #[test]
    fn third_person_chain_matches_vanilla_block_display() {
        use crate::item_visuals_3d::BLOCK_THIRD_PERSON_RIGHT_HAND;
        let chain =
            third_person_held_item_chain(HandArm::Right, Some(BLOCK_THIRD_PERSON_RIGHT_HAND), None);
        let ops = chain.ops();
        assert_eq!(
            ops,
            &[
                HandTransformOp::RotateX(-std::f32::consts::FRAC_PI_2),
                HandTransformOp::RotateY(PI),
                HandTransformOp::Translate([1.0 / 16.0, 0.125, -0.625]),
                HandTransformOp::Translate([0.0, 2.5 / 16.0, 0.0]),
                HandTransformOp::RotateX(75.0_f32.to_radians()),
                HandTransformOp::RotateY(45.0_f32.to_radians()),
                HandTransformOp::RotateZ(0.0),
                HandTransformOp::Scale([0.375; 3]),
                HandTransformOp::Translate([-0.5, -0.5, -0.5]),
            ]
        );
    }

    /// IR-4: the left hand flips the arm translate sign and inherits the
    /// right-hand display entry (`ItemTransforms` lefthand fallback), with
    /// `ItemTransform.apply` negating `translation.x`, `rotation.y` and
    /// `rotation.z` only.
    #[test]
    fn third_person_left_hand_mirrors_the_display_transform() {
        use crate::item_visuals_3d::BLOCK_THIRD_PERSON_RIGHT_HAND;
        let ops = third_person_held_item_chain(HandArm::Left, None, None)
            .ops()
            .to_vec();
        // No display entries at all: identity transform, so the chain is the
        // arm pose plus the centring translate only.
        assert_eq!(
            ops,
            &[
                HandTransformOp::RotateX(-std::f32::consts::FRAC_PI_2),
                HandTransformOp::RotateY(PI),
                HandTransformOp::Translate([-1.0 / 16.0, 0.125, -0.625]),
                HandTransformOp::Translate([-0.5, -0.5, -0.5]),
            ]
        );
        let ops =
            third_person_held_item_chain(HandArm::Left, Some(BLOCK_THIRD_PERSON_RIGHT_HAND), None)
                .ops()
                .to_vec();
        assert_eq!(
            ops[2],
            HandTransformOp::Translate([-1.0 / 16.0, 0.125, -0.625])
        );
        // `for_hand(true)` negates y/z rotations: 45° becomes -45°, x stays.
        assert_eq!(ops[4], HandTransformOp::RotateX(75.0_f32.to_radians()));
        assert_eq!(ops[5], HandTransformOp::RotateY((-45.0_f32).to_radians()));
        assert_eq!(ops[6], HandTransformOp::RotateZ(0.0));
    }

    /// A held `builtin/entity` item stages through one call: the vanilla BER
    /// quads arrive centred (`ItemRenderer.renderStatic`'s
    /// `translate(-0.5, -0.5, -0.5)`), carry their own per-corner UVs, and land
    /// in the pass buffers with every index in range.
    #[test]
    fn stage_builtin_entity_held_item_flattens_ber_quads() {
        let shield = FirstPersonViewmodel {
            visible: true,
            held_item_name: Some("minecraft:shield".to_owned()),
            equip_progress: 1.0,
            ..Default::default()
        };
        let mut vertices = [ViewmodelVertex::ZERO; VIEWMODEL_MAX_VERTICES];
        let mut indices = [0u16; VIEWMODEL_MAX_INDICES];
        let info =
            stage_builtin_entity_held_item(&shield, None, None, false, &mut vertices, &mut indices)
                .expect("a shield stages through the BER path");
        assert_eq!(info.kind, ViewmodelGeometryKind::HeldItem);
        // `ShieldModel`: handle + plate, six quads each.
        assert_eq!(info.vertex_count, 2 * 6 * 4);
        assert_eq!(info.index_count, 2 * 6 * 6);
        assert!(vertices[..info.vertex_count].iter().all(|vertex| {
            vertex.position.iter().all(|value| value.is_finite())
                && vertex.uv.iter().all(|uv| (0.0..=1.0).contains(uv))
        }));
        assert!(
            indices[..info.index_count]
                .iter()
                .all(|index| usize::from(*index) < info.vertex_count),
            "every index must address a written vertex"
        );
    }

    /// Ordinary items keep the sprite/block path: the staging call reports
    /// `None` instead of inventing BER geometry, and so does a hand vanilla does
    /// not draw.
    #[test]
    fn stage_builtin_entity_held_item_rejects_non_ber_items() {
        let stage = |vm: &FirstPersonViewmodel, offhand: bool| {
            let mut vertices = [ViewmodelVertex::ZERO; VIEWMODEL_MAX_VERTICES];
            let mut indices = [0u16; VIEWMODEL_MAX_INDICES];
            stage_builtin_entity_held_item(vm, None, None, offhand, &mut vertices, &mut indices)
        };
        for name in [
            "minecraft:diamond",
            "minecraft:iron_ingot",
            "minecraft:stone",
        ] {
            let item = FirstPersonViewmodel {
                visible: true,
                held_item_name: Some(name.to_owned()),
                equip_progress: 1.0,
                ..Default::default()
            };
            assert!(stage(&item, false).is_none(), "{name} is not a BER model");
        }
        // An empty stack has no `builtin/entity` model to stage — vanilla
        // draws the bare arm there — and a scoping player draws neither hand
        // whatever the stack is.
        let empty = FirstPersonViewmodel {
            visible: true,
            equip_progress: 1.0,
            ..Default::default()
        };
        assert!(stage(&empty, false).is_none());
        let scoping = FirstPersonViewmodel {
            visible: true,
            scoping: true,
            held_item_name: Some("minecraft:shield".to_owned()),
            equip_progress: 1.0,
            ..Default::default()
        };
        assert!(stage(&scoping, false).is_none());
        assert!(stage(&scoping, true).is_none());
    }

    /// The off hand mirrors the staged geometry exactly like the hand cuboids
    /// (x negated, winding flipped), and a caller-sized buffer keeps the quads
    /// that fit instead of overrunning.
    #[test]
    fn stage_builtin_entity_held_item_mirrors_the_offhand_and_bounds_the_buffers() {
        let trident = FirstPersonViewmodel {
            visible: true,
            held_item_name: Some("minecraft:trident".to_owned()),
            equip_progress: 1.0,
            ..Default::default()
        };
        let mut right = (
            [ViewmodelVertex::ZERO; VIEWMODEL_MAX_VERTICES],
            [0u16; VIEWMODEL_MAX_INDICES],
        );
        let mut left = (
            [ViewmodelVertex::ZERO; VIEWMODEL_MAX_VERTICES],
            [0u16; VIEWMODEL_MAX_INDICES],
        );
        let right_info =
            stage_builtin_entity_held_item(&trident, None, None, false, &mut right.0, &mut right.1)
                .expect("trident in the right hand");
        let left_info =
            stage_builtin_entity_held_item(&trident, None, None, true, &mut left.0, &mut left.1)
                .expect("trident in the left hand");
        assert_eq!(right_info.vertex_count, left_info.vertex_count);
        assert_eq!(right_info.index_count, left_info.index_count);
        // The trident is not x-symmetric (`right_spike` is the mirrored
        // cube), so no mirror-image correspondence exists between the hands:
        // the exact composition applies an orientation-preserving conjugated
        // chain to the *same* geometry, keeping the model's chirality in both
        // hands exactly as vanilla does. What holds per index is the shared
        // input geometry: finite positions, the same uv, and the offhand pose
        // mirrored to negative x.
        for (main, off) in right.0[..right_info.vertex_count]
            .iter()
            .zip(left.0[..left_info.vertex_count].iter())
        {
            assert!(off.position.iter().all(|value| value.is_finite()));
            assert_eq!(main.uv, off.uv);
        }
        assert!(left_info.pose.translation[0] < 0.0);
        // The mirror conjugation is orientation-preserving: the winding is
        // preserved by the composition itself, no index swap.
        assert_eq!(
            right.1[..right_info.index_count],
            left.1[..left_info.index_count]
        );

        // Two quads fit an eight-vertex / twelve-index buffer.
        let mut small_vertices = [ViewmodelVertex::ZERO; 8];
        let mut small_indices = [0u16; 12];
        let info = stage_builtin_entity_held_item(
            &trident,
            None,
            None,
            false,
            &mut small_vertices,
            &mut small_indices,
        )
        .expect("the quads that fit are staged");
        assert_eq!(info.vertex_count, 8);
        assert_eq!(info.index_count, 12);
    }

    /// P0-6: a held block emits its model's element quads, so the up face and
    /// the north face carry their own UV rects instead of one sprite stretched
    /// over the bounding box's six faces.
    #[test]
    fn held_block_elements_emit_their_own_per_face_uvs() {
        let face = |direction: HeldFaceDirection, uv: [f32; 4]| HeldElementFace {
            direction,
            texture: format!("minecraft:block/test_{}", direction.as_str()),
            uv,
            tint_index: None,
            cullface: None,
            uv_rotation: 0,
        };
        let mut model = solid_model();
        model.elements = vec![HeldElement {
            from: [0.0; 3],
            to: [16.0; 3],
            rotation: None,
            shade: true,
            faces: vec![
                face(HeldFaceDirection::Up, [0.0, 0.0, 16.0, 16.0]),
                face(HeldFaceDirection::North, [0.0, 0.0, 16.0, 8.0]),
                face(HeldFaceDirection::East, [8.0, 8.0, 16.0, 16.0]),
            ],
        }];
        let (info, vertices, _) = write_model_geometry(&held_item_vm(), &model);
        assert_eq!(info.kind, ViewmodelGeometryKind::HeldBlock);
        assert_eq!(info.vertex_count, 12, "three element faces, one quad each");
        // `append_quad` writes `[u0,v1], [u1,v1], [u1,v0], [u0,v0]`.
        assert_eq!(quad_corner_uvs(&vertices, 0)[0], [0.0, 1.0]);
        assert_eq!(quad_corner_uvs(&vertices, 1)[0], [0.0, 0.5]);
        assert_eq!(quad_corner_uvs(&vertices, 2)[0], [0.5, 1.0]);
        assert_ne!(
            quad_corner_uvs(&vertices, 0),
            quad_corner_uvs(&vertices, 1),
            "the up and north faces of `block/grass_block` are different rects"
        );
    }

    /// The element's `0..16` model coordinates become vanilla's centred block
    /// space, so a `block/cube` element spans `-0.5..0.5` exactly.
    #[test]
    fn element_corners_are_centred_like_vanillas_translate() {
        let element = cube_element();
        let up = element_face_corners(&element, HeldFaceDirection::Up);
        for corner in up {
            assert_eq!(corner[1], 0.5, "the up face sits at +0.5");
            assert!(corner[0] == -0.5 || corner[0] == 0.5);
            assert!(corner[2] == -0.5 || corner[2] == 0.5);
        }
        // A half-height element keeps its own extent instead of the box's.
        let mut slab = element;
        slab.to = [16.0, 8.0, 16.0];
        let up = element_face_corners(&slab, HeldFaceDirection::Up);
        for corner in up {
            assert_eq!(corner[1], 0.0, "a slab's top is the block's centre");
        }
    }

    /// P1-24: the crossbow branch divides the use clock by the stack's resolved
    /// `getUseDuration` minus its tail, not by a renderer constant.
    #[test]
    fn the_crossbow_charge_duration_comes_from_the_resolved_use_duration() {
        // `minecraft:crossbow` is 28 ticks, i.e. 25 + 3.
        assert_eq!(crossbow_charge_ticks(28.0), CROSSBOW_CHARGE_TICKS);
        // No resolved duration keeps the artifact's unenchanted answer.
        assert_eq!(crossbow_charge_ticks(0.0), CROSSBOW_CHARGE_TICKS);
        // A modded crossbow with a longer pull animates over its own duration.
        assert_eq!(crossbow_charge_ticks(38.0), 35.0);
        assert_ne!(crossbow_charge_ticks(38.0), CROSSBOW_CHARGE_TICKS);
    }

    /// P1-25: `isScoping()` selects the spyglass raise, which no
    /// `FirstPersonUseKind` can express — vanilla's `SPYGLASS` case is a
    /// pose-only branch gated on `player.isScoping()`.
    #[test]
    fn scoping_raises_the_hand_into_the_spyglass_pose() {
        let mut vm = held_item_vm();
        vm.held_item_name = Some("minecraft:spyglass".to_owned());
        vm.use_duration_ticks = 1200.0;
        vm.use_ticks = 20.0;
        let resting = viewmodel_transform_chain(&vm, ArmModel::Wide).compose();
        vm.scoping = true;
        let chain = viewmodel_transform_chain(&vm, ArmModel::Wide);
        let scoped = chain.compose();
        assert_ne!(
            resting.offset, scoped.offset,
            "the scoped hand must not stay in the plain swing pose"
        );
        assert!(
            chain.ops().iter().any(|op| matches!(
                op,
                HandTransformOp::RotateX(angle) if (angle.to_degrees() + 80.0).abs() < 1e-3
            )),
            "vanilla's spyglass raise applies `X(-80)`"
        );
        assert!(
            chain.ops().iter().any(|op| matches!(
                op,
                HandTransformOp::RotateY(angle) if (angle.to_degrees() - 90.0).abs() < 1e-3
            )),
            "vanilla's spyglass raise applies `Y(90)` for the right arm"
        );
    }

    /// P1-27: the override predicates the wire can answer come from the use
    /// kind and clock; the component-driven ones answer `None` instead of
    /// guessing.
    #[test]
    fn override_predicates_come_from_the_use_kind_and_clock() {
        let mut vm = held_item_vm();
        vm.held_item_name = Some("minecraft:bow".to_owned());
        assert_eq!(item_predicate_value(&vm, "pulling"), Some(0.0));
        vm.using_kind = FirstPersonUseKind::BowDraw;
        vm.use_ticks = 10.0;
        assert_eq!(item_predicate_value(&vm, "pulling"), Some(1.0));
        assert_eq!(item_predicate_value(&vm, "pull"), Some(0.5));
        assert_eq!(item_predicate_value(&vm, "charged"), None);
        assert_eq!(item_predicate_value(&vm, "custom_model_data"), None);
        vm.using_kind = FirstPersonUseKind::CrossbowCharge;
        vm.use_duration_ticks = 28.0;
        vm.use_ticks = 12.5;
        assert_eq!(item_predicate_value(&vm, "pull"), Some(0.5));
    }

    #[test]
    fn filled_map_tilt_matches_vanilla_curve() {
        // Horizontal or looking up clamps g to 1.0 -> tilt = 1.0.
        assert!((calculate_map_tilt(0.0) - 1.0).abs() < 1e-6);
        assert!((calculate_map_tilt(-45.0) - 1.0).abs() < 1e-6);
        // Looking down >= 49.5° clamps g to 0.0 -> tilt = 0.0.
        assert!((calculate_map_tilt(49.5) - 0.0).abs() < 1e-6);
        assert!((calculate_map_tilt(90.0) - 0.0).abs() < 1e-6);
        // Mid-slope pitch = 27.0° -> g = 1.0 - 0.6 + 0.1 = 0.5 -> tilt = 0.5.
        assert!((calculate_map_tilt(27.0) - 0.5).abs() < 1e-6);
        // Non-finite pitch falls back to 0.0° -> tilt = 1.0.
        assert!((calculate_map_tilt(f32::NAN) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn filled_map_two_handed_and_one_handed_geometry_and_uvs() {
        let mut vertices = [ViewmodelVertex::ZERO; VIEWMODEL_MAX_VERTICES];
        let mut indices = [0u16; VIEWMODEL_MAX_INDICES];

        let parchment_uv = [0.0, 0.0, 0.5, 0.5];
        let canvas_uv = [0.5, 0.5, 1.0, 1.0];

        let Some(two_hand) = build_filled_map_geometry(
            FilledMapPoseKind::TwoHanded {
                pitch_degrees: 27.0,
            },
            0.0,
            0.0,
            parchment_uv,
            canvas_uv,
            &mut vertices,
            &mut indices,
        ) else {
            panic!("two-handed filled map geometry must build");
        };
        assert_eq!(two_hand.vertex_count, FILLED_MAP_VERTEX_COUNT);
        assert_eq!(two_hand.index_count, FILLED_MAP_INDEX_COUNT);
        assert_eq!(two_hand.parchment_first_index, 0);
        assert_eq!(two_hand.parchment_index_count, 6);
        assert_eq!(two_hand.canvas_first_index, 6);
        assert_eq!(two_hand.canvas_index_count, 6);
        // Parchment UVs on vertices 0..4, canvas UVs on vertices 4..8.
        assert_eq!(vertices[0].uv, [0.0, 0.5]);
        assert_eq!(vertices[2].uv, [0.5, 0.0]);
        assert_eq!(vertices[4].uv, [0.5, 1.0]);
        assert_eq!(vertices[6].uv, [1.0, 0.5]);
        // Two-handed map is centered on X = 0 when not swinging.
        let parchment_center_x: f32 = vertices[..4].iter().map(|v| v.position[0]).sum::<f32>() / 4.0;
        assert!(parchment_center_x.abs() < 1e-4);

        // One-handed right vs left arms mirror X offset.
        let mut right_verts = [ViewmodelVertex::ZERO; FILLED_MAP_VERTEX_COUNT];
        let mut right_idx = [0u16; FILLED_MAP_INDEX_COUNT];
        let mut left_verts = [ViewmodelVertex::ZERO; FILLED_MAP_VERTEX_COUNT];
        let mut left_idx = [0u16; FILLED_MAP_INDEX_COUNT];

        let Some(right_info) = build_filled_map_geometry(
            FilledMapPoseKind::OneHanded {
                arm: HandArm::Right,
            },
            0.0,
            0.0,
            [0.0, 0.0, 1.0, 1.0],
            [0.0, 0.0, 1.0, 1.0],
            &mut right_verts,
            &mut right_idx,
        ) else {
            panic!("right one-handed filled map must build");
        };
        let Some(left_info) = build_filled_map_geometry(
            FilledMapPoseKind::OneHanded { arm: HandArm::Left },
            0.0,
            0.0,
            [0.0, 0.0, 1.0, 1.0],
            [0.0, 0.0, 1.0, 1.0],
            &mut left_verts,
            &mut left_idx,
        ) else {
            panic!("left one-handed filled map must build");
        };
        let right_cx: f32 = right_verts[..4].iter().map(|v| v.position[0]).sum::<f32>() / 4.0;
        let left_cx: f32 = left_verts[..4].iter().map(|v| v.position[0]).sum::<f32>() / 4.0;
        assert!(right_cx > 0.2, "right-hand map must sit on +X side");
        assert!((right_cx + left_cx).abs() < 1e-4, "left-hand map mirrors right-hand X");
        assert_eq!(right_info.vertex_count, left_info.vertex_count);

        // Undersized buffers fail closed with None.
        let mut tiny_verts = [ViewmodelVertex::ZERO; 4];
        assert!(build_filled_map_geometry(
            FilledMapPoseKind::TwoHanded { pitch_degrees: 0.0 },
            0.0,
            0.0,
            [0.0, 0.0, 1.0, 1.0],
            [0.0, 0.0, 1.0, 1.0],
            &mut tiny_verts,
            &mut indices,
        )
        .is_none());

        assert!(is_filled_map_item(Some("minecraft:filled_map")));
        assert!(is_filled_map_item(Some("filled_map")));
        assert!(!is_filled_map_item(Some("minecraft:map")));
        assert!(!is_filled_map_item(None));
    }
}
