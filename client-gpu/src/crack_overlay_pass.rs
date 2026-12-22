// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla block-break crack overlay pass.
//!
//! Mirrors `LevelRenderer.renderLevel`'s `destroyProgress` loop: every
//! `BlockDestructionProgress` position is re-tessellated with its own block
//! model geometry (`BlockRenderDispatcher.renderBatched`), the crack texture is
//! projected onto that geometry from the block-local vertex position and the
//! face direction (`SheetedDecalTextureGenerator`, whose model UVs are
//! discarded), and the result is multiplied onto the already-lit destination
//! (`CRUMBLING_TRANSPARENCY`: `blendFuncSeparate(DST_COLOR, SRC_COLOR, ONE,
//! ZERO)`) with a polygon offset toward the viewer
//! (`POLYGON_OFFSET_LAYERING`).
//!
//! All decal math runs on the CPU while targets are staged: encoding a frame
//! performs one 64-byte uniform write and one indexed draw for every target at
//! once, and staging touches its scratch buffers only when the target set —
//! position, stage or decal geometry — actually changed.
//!
//! Unsupported model classes: geometry comes from the blockstate/model JSON
//! bake, so blocks Vanilla renders through a block entity (chests, beds,
//! banners, shulker boxes, signs, bells, conduits) contribute whatever their
//! model JSON contains — nothing at all when it is element-less — instead of a
//! `RenderShape`-keyed early-out. Modded dynamic states with no name in the
//! synced registry draw no crack; a session with no block-model catalog at all
//! falls back to [`crack_fallback_cube`], since Vanilla itself always has
//! models and dropping the overlay entirely would hide break progress.
//!
//! Pipeline state, bytecode-verified against the 1.21.1 client jar
//! (`RenderType.crumbling`, `gfh.class` method `F`): shader
//! `rendertype_crumbling`, the destroy-stage texture, `CRUMBLING_TRANSPARENCY`
//! (`gfg$p` field `g`), `COLOR_WRITE` (`gfg$q` field `aB` — colour yes, depth
//! no) and `POLYGON_OFFSET_LAYERING` (`gfg$f` field `aE`). Cull stays at the
//! builder default `gfg$c` field `au` (`CullStateShard(true)`) and depth test
//! at `gfg$d` field `ay` (`<=`), so back-face culling and `LessEqual` are
//! vanilla, not local choices.

use std::sync::{Arc, OnceLock};

use bytemuck::{Pod, Zeroable};

use megu_client_mesh::{BakedModelQuad, Direction};

use crate::vanilla_world_assets::{DecodedRgbaTexture, VanillaWorldAssets};

/// Number of Vanilla block-destruction stages in the horizontal strip.
pub const CRACK_STAGE_COUNT: u32 = 10;
/// Highest stage index the overlay accepts (`ModelBakery.DESTROY_TYPES` has 10).
///
/// `LevelRenderer` indexes that list with the block's destruction progress
/// verbatim — no `progress * 10` scaling: `Long2ObjectMap.get(pos.asLong())`
/// → `SortedSet.last()` → `BlockDestructionProgress.getProgress()`
/// (`gex.class` offsets 1278-1325) → `DESTROY_TYPES.get(progress)` (offsets
/// 1350-1363). Stage `9` is the highest value the progress counter produces.
pub const CRACK_STAGE_MAX: u8 = (CRACK_STAGE_COUNT - 1) as u8;
/// Vanilla `rendertype_crumbling.fsh` coverage test: `if (color.a < 0.1) discard;`
/// (the fragment shader multiplies the texel by `vertexColor`, whose alpha
/// `ModelBlockRenderer.putQuadData` writes as `1.0`, so the texel alpha alone
/// decides the discard).
pub const CRACK_ALPHA_DISCARD: f32 = 0.1;

/// WGSL for the block-model crack decal.
///
/// Every vertex carries its world position and the *unwrapped* decal UV
/// [`crack_decal_uv`] produces. The stage's own texture is bound per draw
/// ([`BlockBreakCrackPass`]) and the sampler wraps with `REPEAT` — the state
/// Vanilla's crumbling `TextureStateShard` leaves untouched, since it only ever
/// sets the filters — so the wrap happens after perspective-correct
/// interpolation, exactly like `GL_REPEAT`, and the shader itself only applies
/// the view-projection and the Vanilla alpha coverage test.
pub const CRACK_OVERLAY_WGSL: &str = r#"
struct CrackUniforms {
    view_proj: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> uniforms: CrackUniforms;
@group(0) @binding(1) var crack_stage: texture_2d<f32>;
@group(0) @binding(2) var crack_sampler: sampler;

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) decal_uv: vec2<f32>,
};

@vertex
fn vs_crack_overlay(
    @location(0) world_position: vec3<f32>,
    @location(1) decal_uv: vec2<f32>,
) -> VertexOutput {
    var out: VertexOutput;
    out.clip_position = uniforms.view_proj * vec4<f32>(world_position, 1.0);
    out.decal_uv = decal_uv;
    return out;
}

@fragment
fn fs_crack_overlay(in: VertexOutput) -> @location(0) vec4<f32> {
    let texel = textureSample(crack_stage, crack_sampler, in.decal_uv);
    if (texel.a < 0.1) {
        discard;
    }
    return texel;
}
"#;

/// One crack-decal vertex: world position plus the unwrapped decal UV.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct CrackVertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
}

/// Uniform record written by the encode path: exactly one `mat4x4<f32>`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct CrackUniforms {
    pub view_proj: [[f32; 4]; 4],
}

/// Build the exact uniform value the encode path uploads for a frame.
pub fn crack_uniform(view_proj: [[f32; 4]; 4]) -> CrackUniforms {
    CrackUniforms { view_proj }
}

const CRACK_VERTEX_ATTRS: [wgpu::VertexAttribute; 2] = [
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
];

const CRACK_VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<CrackVertex>() as wgpu::BufferAddress,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &CRACK_VERTEX_ATTRS,
};

/// Vanilla `CRUMBLING_TRANSPARENCY`
/// (`RenderStateShard.lambda$static$8`, `gfg.class` method `J`, offsets
/// 0-18): `enableBlend` then `blendFuncSeparate(DST_COLOR, SRC_COLOR, ONE,
/// ZERO)`. GL blends `src·Fsrc + dst·Fdst`, so the crack texel and the lit
/// destination multiply each other (`2·src·dst`) while the alpha channel
/// passes the texel through untouched.
pub const CRACK_BLEND: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Dst,
        dst_factor: wgpu::BlendFactor::Src,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::Zero,
        operation: wgpu::BlendOperation::Add,
    },
};

/// Vanilla `POLYGON_OFFSET_LAYERING`: `RenderSystem.polygonOffset(-1.0F,
/// -10.0F)` (`gfg.class` method `x`, offsets 0-12: `ldc_w -1.0f`, `ldc_w
/// -10.0f`, `polygonOffset`, `enablePolygonOffset`). GL calls the pair
/// `(factor, units)`, so the slope factor is `-1.0` and the constant units
/// `-10` — the two `DepthBiasState` lanes below. The decal keeps the block's
/// own geometry, so the depth bias — not an inflated hull — resolves the
/// coplanar z-fight.
pub const CRACK_DEPTH_BIAS: wgpu::DepthBiasState = wgpu::DepthBiasState {
    constant: -10,
    slope_scale: -1.0,
    clamp: 0.0,
};

/// One decal quad: the model's block-local corners plus the projected crack
/// UVs. Model UVs, textures, tint and cull face are intentionally dropped —
/// Vanilla's decal generator overrides `setUv` with the projected value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CrackQuad {
    pub positions: [[f32; 3]; 4],
    pub uv: [[f32; 2]; 4],
}

const fn face_normal(direction: Direction) -> [f32; 3] {
    match direction {
        Direction::Down => [0.0, -1.0, 0.0],
        Direction::Up => [0.0, 1.0, 0.0],
        Direction::North => [0.0, 0.0, -1.0],
        Direction::South => [0.0, 0.0, 1.0],
        Direction::West => [-1.0, 0.0, 0.0],
        Direction::East => [1.0, 0.0, 0.0],
    }
}

/// Vanilla `Direction.getNearest`: the axis direction with the largest dot
/// product against `normal`, ties resolved by `Direction.ALL` order (a zero or
/// non-axis normal therefore falls back to `Down`). The seed is
/// `Float.MIN_VALUE` (1.4e-45), the smallest positive `f32`.
pub fn crack_face_for_normal(normal: [f32; 3]) -> Direction {
    let mut best = Direction::Down;
    let mut best_dot = f32::from_bits(1);
    for direction in Direction::ALL {
        let step = face_normal(direction);
        let dot = normal[0] * step[0] + normal[1] * step[1] + normal[2] * step[2];
        if dot > best_dot {
            best_dot = dot;
            best = direction;
        }
    }
    best
}

fn rotate_y(vector: [f32; 3], angle: f32) -> [f32; 3] {
    let (sin, cos) = angle.sin_cos();
    [
        cos * vector[0] + sin * vector[2],
        vector[1],
        -sin * vector[0] + cos * vector[2],
    ]
}

fn rotate_z(vector: [f32; 3], angle: f32) -> [f32; 3] {
    let (sin, cos) = angle.sin_cos();
    [
        cos * vector[0] - sin * vector[1],
        sin * vector[0] + cos * vector[1],
        vector[2],
    ]
}

fn rotate_x(vector: [f32; 3], angle: f32) -> [f32; 3] {
    let (sin, cos) = angle.sin_cos();
    [
        vector[0],
        cos * vector[1] - sin * vector[2],
        sin * vector[1] + cos * vector[2],
    ]
}

/// `org.joml.Quaternionf.rotationXYZ(x, y, z)` as applied to a vector: the
/// composed matrix is `Rx · Ry · Rz`, so `Rz` runs first.
fn rotate_xyz(vector: [f32; 3], x: f32, y: f32, z: f32) -> [f32; 3] {
    rotate_x(rotate_y(rotate_z(vector, z), y), x)
}

/// `Direction.getRotation()` (`net.minecraft.core.Direction.b`), the six
/// `Quaternionf` literals from the enum's switch verbatim.
fn direction_rotation(vector: [f32; 3], face: Direction) -> [f32; 3] {
    use std::f32::consts::{FRAC_PI_2, PI};
    match face {
        Direction::Down => rotate_x(vector, PI),
        Direction::Up => vector,
        Direction::North => rotate_xyz(vector, FRAC_PI_2, 0.0, PI),
        Direction::South => rotate_x(vector, FRAC_PI_2),
        Direction::West => rotate_xyz(vector, FRAC_PI_2, 0.0, FRAC_PI_2),
        Direction::East => rotate_xyz(vector, FRAC_PI_2, 0.0, -FRAC_PI_2),
    }
}

/// Vanilla `SheetedDecalTextureGenerator.setNormal` decal UV: the block-local
/// vertex position is rotated by `Y(π)`, `X(−π/2)` and the face's
/// `Direction.getRotation()`, and the negated `x`/`y` components become the
/// texture coordinate with `textureScale = 1.0`. The result is unbounded: one
/// texture period per block, independent of the model's own UV layout.
///
/// Bytecode (`fbj.class`, `setNormal` offsets 74-132): `rotateY(PI)`,
/// `rotateX(-PI/2)`, `rotate(Direction.getNearest(normal).getRotation())`,
/// then `setUv(-x * textureScale, -y * textureScale)`. `LevelRenderer`
/// constructs the generator with `textureScale = 1.0F` (`gex.class` offset
/// 1368, `fconst_1`). The `Matrix4f` it inverts is the *fresh* identity
/// `PoseStack` at `gex.class` offset 732 carrying only
/// `translate(pos - cameraPos)` (offsets 1241-1275), so the inverse pose is a
/// pure block-local translation and the decal stays locked to the block —
/// it is not a screen-space projection.
pub fn crack_decal_uv(position: [f32; 3], face: Direction) -> [f32; 2] {
    use std::f32::consts::{FRAC_PI_2, PI};
    let rotated = direction_rotation(rotate_x(rotate_y(position, PI), -FRAC_PI_2), face);
    [-rotated[0], -rotated[1]]
}

/// Project one model quad onto the crack decal. Winding is preserved from the
/// baker, so back-face culling matches the terrain pass.
pub fn crack_quad_from_model(quad: &BakedModelQuad) -> CrackQuad {
    let face = crack_face_for_normal(quad.normal);
    CrackQuad {
        positions: quad.positions,
        uv: quad
            .positions
            .map(|position| crack_decal_uv(position, face)),
    }
}

/// Decal geometry for one block state. An empty result is Vanilla's own
/// outcome for states whose model has no elements (chests, beds, banners and
/// shulker boxes resolve to an element-less model, and `renderBatched` draws
/// nothing for a `RenderShape` other than `MODEL`).
pub fn crack_quads(quads: &[BakedModelQuad]) -> Vec<CrackQuad> {
    quads.iter().map(crack_quad_from_model).collect()
}

/// Unit-cube decal used only when the session carries no block-model catalog at
/// all (a Vanilla-JAR-less fallback run). Vanilla itself always has models, so
/// this keeps break feedback visible instead of silently dropping the overlay.
pub fn crack_fallback_cube() -> Vec<CrackQuad> {
    let cube = [
        cube_face(
            [0.0, -1.0, 0.0],
            [
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 0.0, 1.0],
                [0.0, 0.0, 1.0],
            ],
        ),
        cube_face(
            [0.0, 1.0, 0.0],
            [
                [0.0, 1.0, 0.0],
                [1.0, 1.0, 0.0],
                [1.0, 1.0, 1.0],
                [0.0, 1.0, 1.0],
            ],
        ),
        cube_face(
            [0.0, 0.0, -1.0],
            [
                [1.0, 0.0, 0.0],
                [0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [1.0, 1.0, 0.0],
            ],
        ),
        cube_face(
            [0.0, 0.0, 1.0],
            [
                [0.0, 0.0, 1.0],
                [1.0, 0.0, 1.0],
                [1.0, 1.0, 1.0],
                [0.0, 1.0, 1.0],
            ],
        ),
        cube_face(
            [-1.0, 0.0, 0.0],
            [
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [0.0, 1.0, 1.0],
                [0.0, 1.0, 0.0],
            ],
        ),
        cube_face(
            [1.0, 0.0, 0.0],
            [
                [1.0, 0.0, 1.0],
                [1.0, 0.0, 0.0],
                [1.0, 1.0, 0.0],
                [1.0, 1.0, 1.0],
            ],
        ),
    ];
    crack_quads(&cube)
}

/// Only positions and normals feed the decal projection; the fallback cube
/// carries no texture, tint or cull face.
fn cube_face(normal: [f32; 3], positions: [[f32; 3]; 4]) -> BakedModelQuad {
    BakedModelQuad {
        positions,
        normal,
        texture: Arc::from(""),
        texture_id: 0,
        uv: [[0.0; 2]; 4],
        cullface: None,
        tintindex: -1,
        shade: true,
    }
}

/// Fractional part, the wrap a GL `REPEAT` sampler gives the unbounded decal
/// UV inside one destroy-stage tile.
///
/// Retired from the render path: the pass binds one texture per destroy stage
/// and lets the sampler wrap, because folding at each *vertex* destroys the
/// interpolation across a face (`decal_fract(1.0) == 0.0` collapses both ends
/// of a full-block face onto the same texel). The mapping is kept as the
/// documented form of the packed-strip layout the packer still produces, and
/// [`crack_strip_uv`] remains the CPU definition its unit tests pin.
fn decal_fract(value: f32) -> f32 {
    let fract = value - value.floor();
    if fract >= 1.0 {
        0.0
    } else {
        fract
    }
}

/// Map a projected decal UV into the packed destroy-stage strip: the stage
/// picks the tile, the wrapped coordinates pick the texel inside it.
///
/// This is the *packed-strip* form of the mapping. The render path no longer
/// samples a strip — each stage is its own `REPEAT`-wrapped texture — so this
/// is the CPU reference for [`pack_destroy_stage_strip`]'s layout, not a
/// per-vertex UV the shader consumes.
pub fn crack_strip_uv(decal: [f32; 2], stage: u8) -> [f32; 2] {
    let stage = f32::from(stage.min(CRACK_STAGE_MAX));
    let tile = f32::from(CRACK_STAGE_COUNT as u16);
    [
        (stage + decal_fract(decal[0])) / tile,
        decal_fract(decal[1]),
    ]
}

/// One targeted block: its position, its rendered destroy stage, and the decal
/// geometry of the block state at that position.
#[derive(Clone, Debug)]
pub struct CrackTarget {
    pub pos: [i32; 3],
    pub stage: u8,
    pub quads: Arc<[CrackQuad]>,
}

impl CrackTarget {
    fn same_source(&self, other: &Self) -> bool {
        self.pos == other.pos && self.stage == other.stage && Arc::ptr_eq(&self.quads, &other.quads)
    }
}

/// The destroy stage a target draws with: `LevelRenderer` indexes
/// `ModelBakery.DESTROY_TYPES` with the progress value directly, so anything
/// past the last entry clamps onto it instead of sampling off the end.
fn target_stage(target: &CrackTarget) -> u8 {
    target.stage.min(CRACK_STAGE_MAX)
}

/// Emission order for `targets`: their indices grouped by destroy stage,
/// because one texture per stage means one draw per stage. Filling a caller
/// owned buffer keeps the per-frame path allocation free once it has grown.
fn stage_grouped_order(targets: &[CrackTarget], order: &mut Vec<u32>) {
    order.clear();
    for stage in 0..CRACK_STAGE_COUNT as u8 {
        order.extend(
            (0..targets.len() as u32)
                .filter(|index| target_stage(&targets[*index as usize]) == stage),
        );
    }
}

/// Emit one target's vertices and indices into the shared staging buffers.
fn push_target_geometry(
    target: &CrackTarget,
    vertices: &mut Vec<CrackVertex>,
    indices: &mut Vec<u32>,
) {
    let origin = [
        target.pos[0] as f32,
        target.pos[1] as f32,
        target.pos[2] as f32,
    ];
    for quad in target.quads.iter() {
        let base = vertices.len() as u32;
        for corner in 0..4 {
            vertices.push(CrackVertex {
                position: [
                    origin[0] + quad.positions[corner][0],
                    origin[1] + quad.positions[corner][1],
                    origin[2] + quad.positions[corner][2],
                ],
                // The raw decal, not a pre-wrapped one: `SheetedDecalTextureGenerator`
                // emits the unbounded `-x/-y` of the rotated vertex and GL's
                // `REPEAT` wrap applies *after* interpolation, so folding here
                // would map both ends of a full-block face onto one texel.
                uv: quad.uv[corner],
            });
        }
        // The baker emits outward counterclockwise corners.
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

// 64 MiB still admits a full 1024x1024-per-stage resource-pack strip while
// blocking pathological inputs that amplify one admitted decode into an
// unbounded ten-stage allocation.
const MAX_CRACK_STRIP_BYTES: usize = 64 * 1024 * 1024;

/// Packed horizontal destroy-stage strip. `width` is the total strip width
/// (`tile_width * 10`), and `rgba` is tightly packed RGBA8 row-major data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DestroyStageStrip {
    pub tile_width: u32,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub fallback_stages: [bool; 10],
}

fn texture_is_well_formed(texture: &DecodedRgbaTexture) -> bool {
    texture.width > 0
        && texture.height > 0
        && u64::from(texture.width)
            .checked_mul(u64::from(texture.height))
            .and_then(|pixels| pixels.checked_mul(4))
            == Some(texture.rgba.len() as u64)
}

fn texture_is_usable(texture: &DecodedRgbaTexture) -> bool {
    texture_is_well_formed(texture)
        && texture
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel[3] != 0)
}

fn loader_destroy_fallbacks() -> &'static [DecodedRgbaTexture; 10] {
    static FALLBACKS: OnceLock<[DecodedRgbaTexture; 10]> = OnceLock::new();
    FALLBACKS.get_or_init(|| VanillaWorldAssets::fallback().destroy_stages)
}

// Compare with the loader-owned fallback instead of duplicating its pixel
// formula; exact collisions are indistinguishable from that placeholder anyway.
fn is_builtin_loader_destroy_fallback(texture: &DecodedRgbaTexture, stage: usize) -> bool {
    !texture.from_jar && texture == &loader_destroy_fallbacks()[stage]
}

fn stage_needs_fallback(texture: &DecodedRgbaTexture, stage: usize) -> bool {
    !texture_is_usable(texture) || is_builtin_loader_destroy_fallback(texture, stage)
}

fn copy_stage_into_strip(
    source: &DecodedRgbaTexture,
    tile_width: u32,
    tile_height: u32,
    stage: usize,
    strip_width: u32,
    strip_rgba: &mut [u8],
) {
    let tile_w = tile_width as usize;
    let tile_h = tile_height as usize;
    let source_w = source.width as usize;
    let source_h = source.height as usize;
    let source_rgba = source.rgba.as_slice();
    let stride = strip_width as usize * 4;
    let x0 = stage * tile_w;

    if source.width == tile_width && source.height == tile_height {
        for y in 0..tile_h {
            let src = y * source_w * 4;
            let dst = y * stride + x0 * 4;
            strip_rgba[dst..dst + tile_w * 4].copy_from_slice(&source_rgba[src..src + tile_w * 4]);
        }
        return;
    }

    for y in 0..tile_h {
        let sy = ((y * source_h) / tile_h).min(source_h - 1);
        for x in 0..tile_w {
            let sx = ((x * source_w) / tile_w).min(source_w - 1);
            let src = (sy * source_w + sx) * 4;
            let dst = (y * strip_width as usize + x0 + x) * 4;
            strip_rgba[dst..dst + 4].copy_from_slice(&source_rgba[src..src + 4]);
        }
    }
}

fn write_procedural_stage(
    stage: u8,
    tile_width: u32,
    tile_height: u32,
    strip_width: u32,
    strip_rgba: &mut [u8],
) {
    let generated = DecodedRgbaTexture {
        width: tile_width,
        height: tile_height,
        rgba: procedural_destroy_stage_rgba(stage, tile_width, tile_height),
        from_jar: false,
    };
    copy_stage_into_strip(
        &generated,
        tile_width,
        tile_height,
        usize::from(stage),
        strip_width,
        strip_rgba,
    );
}

fn procedural_strip() -> DestroyStageStrip {
    let tile_width = 16;
    let tile_height = 16;
    let width = tile_width * CRACK_STAGE_COUNT;
    let mut rgba = vec![0; width as usize * tile_height as usize * 4];
    for stage in 0..10u8 {
        write_procedural_stage(stage, tile_width, tile_height, width, &mut rgba);
    }
    DestroyStageStrip {
        tile_width,
        width,
        height: tile_height,
        rgba,
        fallback_stages: [true; 10],
    }
}

/// Pack the ten destroy stages left-to-right into one RGBA strip.
///
/// Well-formed non-empty stages use their source texels (nearest-resampled if
/// a resource pack mixes dimensions). Malformed or fully transparent stages
/// are replaced by this module's deterministic fracture fallback so every
/// stage remains visible even without a usable local Vanilla JAR.
pub fn pack_destroy_stage_strip(assets: &VanillaWorldAssets) -> DestroyStageStrip {
    let Some((tile_width, tile_height)) = assets
        .destroy_stages
        .iter()
        .enumerate()
        .find(|(stage, texture)| !stage_needs_fallback(texture, *stage))
        .map(|(_, texture)| (texture.width, texture.height))
    else {
        return procedural_strip();
    };

    let Some(width) = tile_width.checked_mul(CRACK_STAGE_COUNT) else {
        return procedural_strip();
    };
    let Some(byte_len) = usize::try_from(width)
        .ok()
        .and_then(|w| {
            usize::try_from(tile_height)
                .ok()
                .and_then(|h| w.checked_mul(h))
        })
        .and_then(|pixels| pixels.checked_mul(4))
    else {
        return procedural_strip();
    };
    if byte_len > MAX_CRACK_STRIP_BYTES {
        return procedural_strip();
    }
    let mut rgba = vec![0; byte_len];
    let mut fallback_stages = [false; 10];
    for (stage, texture) in assets.destroy_stages.iter().enumerate() {
        if !stage_needs_fallback(texture, stage) {
            copy_stage_into_strip(texture, tile_width, tile_height, stage, width, &mut rgba);
        } else {
            fallback_stages[stage] = true;
            write_procedural_stage(stage as u8, tile_width, tile_height, width, &mut rgba);
        }
    }
    DestroyStageStrip {
        tile_width,
        width,
        height: tile_height,
        rgba,
        fallback_stages,
    }
}

fn fracture_hash(value: u32) -> u32 {
    let mut x = value;
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

fn fracture_order(width: u32, height: u32) -> (Vec<usize>, usize) {
    let pixel_count = width as usize * height as usize;
    let mut visited = vec![false; pixel_count];
    let mut order = Vec::with_capacity(pixel_count);
    let center_x = (width as i32 - 1) / 2;
    let center_y = (height as i32 - 1) / 2;
    let directions = [
        (1, 0),
        (1, 1),
        (0, 1),
        (-1, 1),
        (-1, 0),
        (-1, -1),
        (0, -1),
        (1, -1),
    ];

    for branch in 0..8u32 {
        let mut x = center_x;
        let mut y = center_y;
        let mut direction = branch as usize;
        for step in 0..width.saturating_add(height) {
            if x >= 0 && y >= 0 && x < width as i32 && y < height as i32 {
                let index = y as usize * width as usize + x as usize;
                if !visited[index] {
                    visited[index] = true;
                    order.push(index);
                }
            }
            let noise = fracture_hash(
                (x as u32).wrapping_mul(0x9e37_79b9)
                    ^ (y as u32).wrapping_mul(0x85eb_ca6b)
                    ^ branch.wrapping_mul(0xc2b2_ae35)
                    ^ step.wrapping_mul(0x27d4_eb2f),
            );
            let turn = match noise % 9 {
                0 | 1 => 7,
                2 | 3 => 1,
                _ => 0,
            };
            direction = (direction + turn) % 8;
            x += directions[direction].0;
            y += directions[direction].1;
            if x < 0 || y < 0 || x >= width as i32 || y >= height as i32 {
                break;
            }
        }
    }

    let crack_len = order.len();

    // The radial walkers cover the crack-like pixels. This deterministic tail
    // is activated only at tiny or very elongated sizes where the walkers run
    // out of unique cells before the requested stage coverage.
    for y in 0..height as usize {
        for x in 0..width as usize {
            let index = y * width as usize + x;
            if !visited[index] {
                order.push(index);
            }
        }
    }
    (order, crack_len)
}

/// Generate one deterministic high-contrast fracture stage as RGBA8 pixels.
///
/// Later stages activate a strictly larger prefix of the same stable crack
/// ordering, so coverage increases monotonically from stage 0 through 9 while
/// preserving a continuous branching fracture shape. Untouched pixels stay
/// fully transparent, which the fragment shader's Vanilla `a < 0.1` coverage
/// test discards before the multiply blend can reach them.
pub fn procedural_destroy_stage_rgba(stage: u8, width: u32, height: u32) -> Vec<u8> {
    let Some(pixel_count) = (width as usize).checked_mul(height as usize) else {
        return Vec::new();
    };
    let Some(byte_len) = pixel_count.checked_mul(4) else {
        return Vec::new();
    };
    let mut rgba = vec![0; byte_len];
    if pixel_count == 0 {
        return rgba;
    }
    let stage = usize::from(stage.min(CRACK_STAGE_MAX));
    let (order, crack_len) = fracture_order(width, height);
    let scaled = crack_len * (stage + 1) * 8 / 100;
    let target = (stage + 1).max(scaled).min(pixel_count);
    for index in order.into_iter().take(target) {
        let at = index * 4;
        rgba[at] = 18;
        rgba[at + 1] = 18;
        rgba[at + 2] = 18;
        rgba[at + 3] = 232;
    }
    rgba
}

/// One destroy stage's texture: Vanilla binds `destroy_stage_N` (16×16)
/// standalone with GL's default `REPEAT` wrap, so each stage owns its own
/// texture here instead of a shared strip whose neighbouring tile a wrapped
/// coordinate would fall into.
fn create_stage_texture(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("block-break-crack-stage"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn create_stage_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniform_buffer: &wgpu::Buffer,
    stage_view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("block-break-crack-bind-group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(stage_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

/// The destroy-stage sampler: Vanilla's `TextureStateShard` for the crumbling
/// render type only sets the filters (`false, false`, i.e. `GL_NEAREST` mag and
/// min), so the texture keeps GL's default `REPEAT` wrap on every axis — which
/// is what folds the unbounded decal UV back into one 16×16 stage.
fn crack_sampler_descriptor() -> wgpu::SamplerDescriptor<'static> {
    wgpu::SamplerDescriptor {
        label: Some("block-break-crack-nearest-sampler"),
        address_mode_u: wgpu::AddressMode::Repeat,
        address_mode_v: wgpu::AddressMode::Repeat,
        address_mode_w: wgpu::AddressMode::Repeat,
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Nearest,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..Default::default()
    }
}

/// Retained GPU state for the block-break crack overlay.
pub struct BlockBreakCrackPass {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    /// One bind group per destroy stage, because `RenderType.crumbling` binds
    /// `destroy_stage_N` itself rather than a strip that a wrapped coordinate
    /// could escape.
    bind_groups: [wgpu::BindGroup; CRACK_STAGE_COUNT as usize],
    uniform_buffer: wgpu::Buffer,
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    vertex_capacity: usize,
    index_capacity: usize,
    index_count: u32,
    /// `(index_start, index_count)` of each stage's contiguous run, so the
    /// encode path issues one draw per non-empty stage.
    stage_ranges: [(u32, u32); CRACK_STAGE_COUNT as usize],
    staged: Vec<CrackTarget>,
    staging_order: Vec<u32>,
    scratch_vertices: Vec<CrackVertex>,
    scratch_indices: Vec<u32>,
    stage_textures: [wgpu::Texture; CRACK_STAGE_COUNT as usize],
    stage_views: [wgpu::TextureView; CRACK_STAGE_COUNT as usize],
    sampler: wgpu::Sampler,
    tile_size: (u32, u32),
}

impl BlockBreakCrackPass {
    /// Allocate every static resource used by the render pass. The initial
    /// stage textures are transparent until [`upload_destroy_stages`] is called
    /// and the geometry buffers stay empty until [`prepare`] stages a target.
    pub fn new(
        device: &wgpu::Device,
        target_format: wgpu::TextureFormat,
        depth_format: wgpu::TextureFormat,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("block-break-crack-uniforms"),
            size: std::mem::size_of::<CrackUniforms>() as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let vertex_capacity = 0;
        let index_capacity = 0;
        let vertex_buffer = create_vertex_buffer(device, vertex_capacity);
        let index_buffer = create_index_buffer(device, index_capacity);

        let initial_width = 16;
        let initial_height = 16;
        let stage_textures: [wgpu::Texture; CRACK_STAGE_COUNT as usize] =
            std::array::from_fn(|_| create_stage_texture(device, initial_width, initial_height));
        let stage_views: [wgpu::TextureView; CRACK_STAGE_COUNT as usize] =
            std::array::from_fn(|index| {
                stage_textures[index].create_view(&wgpu::TextureViewDescriptor::default())
            });
        // Vanilla's crumbling texture state leaves GL's default wrap in place,
        // so the decal UV wraps at the sampler rather than on the CPU.
        let sampler = device.create_sampler(&crack_sampler_descriptor());
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("block-break-crack-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(
                            std::mem::size_of::<CrackUniforms>() as u64,
                        ),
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
        let bind_groups: [wgpu::BindGroup; CRACK_STAGE_COUNT as usize] =
            std::array::from_fn(|index| {
                create_stage_bind_group(
                    device,
                    &bind_group_layout,
                    &uniform_buffer,
                    &stage_views[index],
                    &sampler,
                )
            });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("block-break-crack-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("block-break-crack-wgsl"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(CRACK_OVERLAY_WGSL)),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("block-break-crack-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_crack_overlay"),
                compilation_options: Default::default(),
                buffers: &[Some(CRACK_VERTEX_LAYOUT)],
            },
            primitive: wgpu::PrimitiveState {
                cull_mode: Some(wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: depth_format,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: CRACK_DEPTH_BIAS,
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_crack_overlay"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(CRACK_BLEND),
                    // Preserve the swapchain's opaque alpha (`1.0`): vanilla
                    // `CRUMBLING_TRANSPARENCY` writes `src.a` into the main
                    // render target and `blitToScreen` discards alpha on
                    // present, whereas this pass targets the final surface
                    // directly where `alpha < 1.0` leaks translucency on
                    // Wayland/macOS compositors and offscreen readbacks.
                    write_mask: wgpu::ColorWrites::COLOR,
                })],
            }),
            multiview_mask: None,
            cache: pipeline_cache,
        });

        Self {
            pipeline,
            bind_group_layout,
            bind_groups,
            uniform_buffer,
            vertex_buffer,
            index_buffer,
            vertex_capacity,
            index_capacity,
            index_count: 0,
            stage_ranges: [(0, 0); CRACK_STAGE_COUNT as usize],
            staged: Vec::new(),
            staging_order: Vec::new(),
            scratch_vertices: Vec::new(),
            scratch_indices: Vec::new(),
            stage_textures,
            stage_views,
            sampler,
            tile_size: (initial_width, initial_height),
        }
    }

    /// Stage this frame's crack targets. The geometry buffers are only rebuilt
    /// when the target set — position, stage or decal geometry — actually
    /// changed, so holding the same crack for many frames uploads nothing.
    pub fn prepare(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, targets: &[CrackTarget]) {
        if self.staged.len() == targets.len()
            && self
                .staged
                .iter()
                .zip(targets.iter())
                .all(|(staged, next)| staged.same_source(next))
        {
            return;
        }

        self.scratch_vertices.clear();
        self.scratch_indices.clear();
        self.stage_ranges = [(0, 0); CRACK_STAGE_COUNT as usize];
        // One texture per stage, so the vertex stream is grouped by stage and
        // each group becomes one contiguous index range.
        stage_grouped_order(targets, &mut self.staging_order);
        for order_index in 0..self.staging_order.len() {
            let target = &targets[self.staging_order[order_index] as usize];
            let stage = target_stage(target) as usize;
            if self.stage_ranges[stage].1 == 0 {
                self.stage_ranges[stage].0 = self.scratch_indices.len() as u32;
            }
            push_target_geometry(
                target,
                &mut self.scratch_vertices,
                &mut self.scratch_indices,
            );
            self.stage_ranges[stage].1 =
                self.scratch_indices.len() as u32 - self.stage_ranges[stage].0;
        }
        self.staged.clear();
        self.staged.extend_from_slice(targets);
        self.index_count = self.scratch_indices.len() as u32;

        if self.scratch_vertices.is_empty() {
            return;
        }
        if self.scratch_vertices.len() > self.vertex_capacity {
            self.vertex_capacity = self.scratch_vertices.len().next_power_of_two();
            self.vertex_buffer = create_vertex_buffer(device, self.vertex_capacity);
        }
        if self.scratch_indices.len() > self.index_capacity {
            self.index_capacity = self.scratch_indices.len().next_power_of_two();
            self.index_buffer = create_index_buffer(device, self.index_capacity);
        }
        queue.write_buffer(
            &self.vertex_buffer,
            0,
            bytemuck::cast_slice(&self.scratch_vertices),
        );
        queue.write_buffer(
            &self.index_buffer,
            0,
            bytemuck::cast_slice(&self.scratch_indices),
        );
    }

    /// Encode every staged decal: one 64-byte uniform write, then one indexed
    /// draw per non-empty destroy stage (Vanilla binds a stage texture per
    /// draw too, so holding one crack is a single draw). `None` staging records
    /// no work.
    pub fn encode(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        queue: &wgpu::Queue,
        view_proj: [[f32; 4]; 4],
    ) {
        if self.index_count == 0 {
            return;
        }
        let uniforms = crack_uniform(view_proj);
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));
        pass.set_pipeline(&self.pipeline);
        pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
        pass.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        for (stage, (start, count)) in self.stage_ranges.iter().enumerate() {
            if *count == 0 {
                continue;
            }
            pass.set_bind_group(0, &self.bind_groups[stage], &[]);
            pass.draw_indexed(*start..*start + *count, 0, 0..1);
        }
    }

    /// Upload the ten Vanilla destroy stages, one texture each.
    /// Blank or malformed stages are replaced by the deterministic procedural
    /// fracture pattern before upload.
    pub fn upload_destroy_stages(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        assets: &VanillaWorldAssets,
    ) {
        let packed = pack_destroy_stage_strip(assets);
        let max_dimension = device.limits().max_texture_dimension_2d;
        let packed = if packed.tile_width > max_dimension || packed.height > max_dimension {
            procedural_strip()
        } else {
            packed
        };

        if (packed.tile_width, packed.height) != self.tile_size {
            let textures: [wgpu::Texture; CRACK_STAGE_COUNT as usize] = std::array::from_fn(|_| {
                create_stage_texture(device, packed.tile_width, packed.height)
            });
            let views: [wgpu::TextureView; CRACK_STAGE_COUNT as usize] =
                std::array::from_fn(|index| {
                    textures[index].create_view(&wgpu::TextureViewDescriptor::default())
                });
            let layout = &self.bind_group_layout;
            let uniforms = &self.uniform_buffer;
            let sampler = &self.sampler;
            let bind_groups: [wgpu::BindGroup; CRACK_STAGE_COUNT as usize] =
                std::array::from_fn(|index| {
                    create_stage_bind_group(device, layout, uniforms, &views[index], sampler)
                });
            self.stage_textures = textures;
            self.stage_views = views;
            self.bind_groups = bind_groups;
            self.tile_size = (packed.tile_width, packed.height);
        }

        // The packer's strip is the packing format; each stage is uploaded as
        // its own tight tile, which is the layout `destroy_stage_N` has in the
        // jar and what the per-stage binding samples.
        let tile_w = packed.tile_width as usize;
        let tile_h = packed.height as usize;
        let strip_stride = packed.width as usize * 4;
        let mut tile = vec![0u8; tile_w * tile_h * 4];
        for stage in 0..CRACK_STAGE_COUNT as usize {
            for row in 0..tile_h {
                let src = row * strip_stride + stage * tile_w * 4;
                let dst = row * tile_w * 4;
                tile[dst..dst + tile_w * 4].copy_from_slice(&packed.rgba[src..src + tile_w * 4]);
            }
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.stage_textures[stage],
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &tile,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(packed.tile_width * 4),
                    rows_per_image: Some(packed.height),
                },
                wgpu::Extent3d {
                    width: packed.tile_width,
                    height: packed.height,
                    depth_or_array_layers: 1,
                },
            );
        }
    }
}

/// Buffer size for `count` elements, never zero and always a multiple of
/// `COPY_BUFFER_ALIGNMENT` so the staging buffer stays valid before the first
/// target arrives.
fn staging_buffer_bytes(count: usize, element_size: usize) -> wgpu::BufferAddress {
    let bytes = count.saturating_mul(element_size).max(1);
    (bytes.next_multiple_of(4)) as wgpu::BufferAddress
}

fn create_vertex_buffer(device: &wgpu::Device, vertices: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("block-break-crack-vertices"),
        size: staging_buffer_bytes(vertices, std::mem::size_of::<CrackVertex>()),
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn create_index_buffer(device: &wgpu::Device, indices: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("block-break-crack-indices"),
        size: staging_buffer_bytes(indices, std::mem::size_of::<u32>()),
        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::{probe_adapters, request_gpu_device};
    use megu_client_mesh::RenderBackendPreference;

    #[test]
    fn crack_stage_textures_use_srgb_sampling() {
        let backend = RenderBackendPreference::Auto;
        if probe_adapters(backend).is_empty() {
            crate::renderer::skip_without_gpu("crack stage format test: no wgpu adapter available");
            return;
        }
        let ctx = request_gpu_device(backend, None, None).expect("request crack test device");
        let stage = create_stage_texture(&ctx.device, 16, 16);
        assert_eq!(stage.format(), wgpu::TextureFormat::Rgba8UnormSrgb);
    }

    /// Vanilla's crumbling texture state sets only the filters, so the stage
    /// texture keeps GL's default `REPEAT` wrap. The decal UV is unbounded
    /// (`SheetedDecalTextureGenerator` emits `-x/-y` of the rotated vertex), and
    /// the wrap has to happen *after* interpolation — folding it per vertex
    /// collapses `0..1` onto one texel because `decal_fract(1.0) == 0.0`.
    #[test]
    fn crack_sampler_wraps_the_decal_after_interpolation() {
        let sampler = crack_sampler_descriptor();
        for address in [
            sampler.address_mode_u,
            sampler.address_mode_v,
            sampler.address_mode_w,
        ] {
            assert_eq!(address, wgpu::AddressMode::Repeat);
        }
        assert_eq!(sampler.mag_filter, wgpu::FilterMode::Nearest);
        assert_eq!(sampler.min_filter, wgpu::FilterMode::Nearest);
        // The shader samples the raw decal; no CPU-side fold may survive.
        assert!(CRACK_OVERLAY_WGSL.contains("in.decal_uv"));
        assert!(!CRACK_OVERLAY_WGSL.contains("fract("));
        assert!(!CRACK_OVERLAY_WGSL.contains("strip_uv"));
    }

    /// The regression this pass shipped with: a full-block face spans exactly
    /// one decal period per axis, and pre-wrapping each corner destroyed the
    /// interpolation (`up` face corners `(0,0),(1,0),(1,1),(0,1)` all became
    /// `0`). The vertices now carry the raw decal, so the corner values keep
    /// the unit span the sampler wraps.
    #[test]
    fn full_block_faces_carry_an_unwrapped_decal_period() {
        let cube = crack_fallback_cube();
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        push_target_geometry(
            &CrackTarget {
                pos: [4, 5, 6],
                stage: 3,
                quads: cube.into(),
            },
            &mut vertices,
            &mut indices,
        );
        assert!(!vertices.is_empty());
        for quad in vertices.chunks(4) {
            let span_u = quad
                .iter()
                .map(|v| v.uv[0])
                .fold(f32::NEG_INFINITY, f32::max)
                - quad.iter().map(|v| v.uv[0]).fold(f32::INFINITY, f32::min);
            let span_v = quad
                .iter()
                .map(|v| v.uv[1])
                .fold(f32::NEG_INFINITY, f32::max)
                - quad.iter().map(|v| v.uv[1]).fold(f32::INFINITY, f32::min);
            // Every cube face is a full unit square in decal space, so both
            // axes span a whole texture period (the retired per-vertex fold
            // collapsed this to ~0 on every face).
            assert!((span_u - 1.0).abs() < 1.0e-5, "u span {span_u}");
            assert!((span_v - 1.0).abs() < 1.0e-5, "v span {span_v}");
        }
        // World positions still land on the target block.
        for vertex in &vertices {
            assert!(vertex.position[0] >= 4.0 && vertex.position[0] <= 5.0);
        }
    }

    /// One texture per destroy stage means one draw per stage, so the vertex
    /// stream is grouped by stage and each group's index range is contiguous.
    #[test]
    fn staged_geometry_is_grouped_by_destroy_stage() {
        let quad: Arc<[CrackQuad]> = Arc::from(crack_quads(&[cube_face(
            [0.0, 1.0, 0.0],
            [
                [0.0, 1.0, 0.0],
                [1.0, 1.0, 0.0],
                [1.0, 1.0, 1.0],
                [0.0, 1.0, 1.0],
            ],
        )]));
        let targets = [
            CrackTarget {
                pos: [0, 0, 0],
                stage: 4,
                quads: quad.clone(),
            },
            CrackTarget {
                pos: [1, 0, 0],
                stage: 1,
                quads: quad.clone(),
            },
            CrackTarget {
                pos: [2, 0, 0],
                stage: 200,
                quads: quad.clone(),
            },
        ];
        let mut order = Vec::new();
        stage_grouped_order(&targets, &mut order);
        // Stage order 1, 4, then the clamped 9 — never the caller's order.
        assert_eq!(order, vec![1, 0, 2]);
        assert_eq!(target_stage(&targets[2]), CRACK_STAGE_MAX);
        // Reusing the buffer keeps the per-frame path allocation free.
        let capacity = order.capacity();
        stage_grouped_order(&targets, &mut order);
        assert_eq!(order.capacity(), capacity);
    }

    /// `CRUMBLING_TRANSPARENCY` is `blendFuncSeparate(GL_DST_COLOR,
    /// GL_SRC_COLOR, GL_ONE, GL_ZERO)` (`gfg.class` method `J`), i.e. a
    /// multiplicative colour blend with an untouched alpha channel.
    #[test]
    fn crumbling_blend_is_multiplicative() {
        assert_eq!(CRACK_BLEND.color.src_factor, wgpu::BlendFactor::Dst);
        assert_eq!(CRACK_BLEND.color.dst_factor, wgpu::BlendFactor::Src);
        assert_eq!(CRACK_BLEND.color.operation, wgpu::BlendOperation::Add);
        assert_eq!(CRACK_BLEND.alpha.src_factor, wgpu::BlendFactor::One);
        assert_eq!(CRACK_BLEND.alpha.dst_factor, wgpu::BlendFactor::Zero);
    }

    /// `POLYGON_OFFSET_LAYERING` is `polygonOffset(-1.0F, -10.0F)`
    /// (`gfg.class` method `x`): slope factor `-1.0`, constant units `-10`,
    /// and GL clamps nothing (wgpu's `clamp: 0.0`).
    #[test]
    fn layering_polygon_offset_matches_vanilla() {
        assert_eq!(CRACK_DEPTH_BIAS.slope_scale, -1.0);
        assert_eq!(CRACK_DEPTH_BIAS.constant, -10);
        assert_eq!(CRACK_DEPTH_BIAS.clamp, 0.0);
    }

    /// `LevelRenderer` indexes `ModelBakery.DESTROY_TYPES` with the progress
    /// value directly (`gex.class` offsets 1312-1363), so the overlay accepts
    /// `0..=9` and clamps anything above the last stage onto `9`.
    #[test]
    fn stage_indexes_map_onto_the_ten_tile_strip() {
        assert_eq!(CRACK_STAGE_COUNT, 10);
        assert_eq!(CRACK_STAGE_MAX, 9);
        let strip_of = |stage: u8| crack_strip_uv([0.0, 0.0], stage)[0];
        for stage in 0..=CRACK_STAGE_MAX {
            let expected = f32::from(stage) / CRACK_STAGE_COUNT as f32;
            assert!((strip_of(stage) - expected).abs() < 1e-6, "stage {stage}");
        }
        // Values past the last stage clamp onto the final tile rather than
        // sampling past the strip.
        assert_eq!(strip_of(10), strip_of(CRACK_STAGE_MAX));
        assert_eq!(strip_of(200), strip_of(CRACK_STAGE_MAX));
    }

    /// The decal UV is one texture period per block and wraps, because the
    /// crumbling texture state leaves GL's default `REPEAT` wrap in place.
    #[test]
    fn decal_uv_wraps_inside_one_block_period() {
        assert_eq!(decal_fract(0.25), 0.25);
        assert_eq!(decal_fract(0.0), 0.0);
        assert!((decal_fract(-0.25) - 0.75).abs() < 1e-6);
        assert_eq!(decal_fract(1.0), 0.0);
        // The vertical axis is the raw wrapped coordinate; the stage only
        // selects the horizontal tile.
        let uv = crack_strip_uv([-0.25, 1.5], 3);
        assert!((uv[0] - (3.0 + 0.75) / 10.0).abs() < 1e-6);
        assert!((uv[1] - 0.5).abs() < 1e-6);
    }

    /// `SheetedDecalTextureGenerator.setNormal` (`fbj.class` offsets 74-132):
    /// rotate `Y(π)`, `X(−π/2)`, then the face rotation, then negate `x`/`y`.
    /// The origin is fixed by every rotation, and the `+X` corner of a south
    /// face lands on `u = 1`.
    #[test]
    fn decal_uv_follows_the_sheeted_decal_rotations() {
        let origin = crack_decal_uv([0.0, 0.0, 0.0], Direction::South);
        assert_eq!(origin, [0.0, 0.0]);
        let corner = crack_decal_uv([1.0, 0.0, 0.0], Direction::South);
        assert!((corner[0] - 1.0).abs() < 1e-6, "u: {corner:?}");
        assert!(corner[1].abs() < 1e-6, "v: {corner:?}");
        // Every face keeps the origin at the block centre of the decal.
        for face in Direction::ALL {
            assert_eq!(crack_decal_uv([0.0, 0.0, 0.0], face), [0.0, 0.0]);
        }
    }

    /// `Direction.getNearest` resolves an axis-aligned normal to that face and
    /// leaves a zero normal on `Down` (`Float.MIN_VALUE` seed keeps `0` from
    /// beating any face).
    #[test]
    fn face_selection_uses_the_largest_axis_dot() {
        assert_eq!(crack_face_for_normal([0.0, 1.0, 0.0]), Direction::Up);
        assert_eq!(crack_face_for_normal([0.0, -1.0, 0.0]), Direction::Down);
        assert_eq!(crack_face_for_normal([1.0, 0.0, 0.0]), Direction::East);
        assert_eq!(crack_face_for_normal([0.0, 0.0, -1.0]), Direction::North);
        assert_eq!(crack_face_for_normal([0.0, 0.0, 0.0]), Direction::Down);
    }
}
