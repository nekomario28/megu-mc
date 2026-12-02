// SPDX-License-Identifier: LGPL-3.0-or-later
//! Data-driven vanilla `assets/minecraft/shaders/post/*.json` PostChain
//! execution on wgpu (W5-GFX-POSTCHAIN).
//!
//! [`PostChainSpec`] parses the vanilla 1.21.1 post-effect chain documents
//! (`blur`, `entity_outline`, `invert`, `creeper`, `spider`, `transparency`,
//! ...) with the canonical [`megu_core::json`] reader — no serde, no
//! hand-maintained chain tables. [`ProgramSpec`] does the same for the
//! `assets/minecraft/shaders/program/*.json` shader-program documents that
//! declare each pass kind's default uniforms, so uniform values flow from
//! the JAR (or the embedded vanilla fallbacks) instead of being re-typed
//! into Rust.
//!
//! [`PostChainRuntime`] compiles one Naga-validated WGSL stand-in module per
//! vanilla pass kind (`box_blur`, `entity_outline_box_blur`, `blit`,
//! `invert`, `color_convolve`, `entity_outline` — the Sobel alpha-edge glow
//! behind glowing entities, `spider`, `bits`) and executes the chain over
//! ping-pong intermediate textures. Unsupported pass kinds and broken
//! chains surface as [`PostChainError`], never a panic.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;

use bytemuck::{Pod, Zeroable};
use megu_core::json::{parse_json_with_limits, JsonError, JsonLimits, JsonValue};

use crate::vanilla_jar::JarEntry;

// ---------------------------------------------------------------------------
// Chain + program document model
// ---------------------------------------------------------------------------

/// Bounded reader limits for post-chain documents: they are small admin
/// assets, never world data.
const POST_JSON_LIMITS: JsonLimits = JsonLimits {
    max_depth: 32,
    max_nodes: 8_192,
    max_bytes: 256 * 1024,
};

/// One `auxtargets` entry: a named extra sampler bound to another chain
/// target (`{"name": "BlurSampler", "id": "largeBlur"}`).
#[derive(Clone, Debug, PartialEq)]
pub struct PostChainAuxTarget {
    pub name: String,
    pub id: String,
}

/// One `uniforms` entry inside a pass: a named scalar/array value list
/// (`{"name": "BlurDir", "values": [1.0, 0.0]}`).
#[derive(Clone, Debug, PartialEq)]
pub struct PostChainUniform {
    pub name: String,
    pub values: Vec<f32>,
}

/// One pass of a [`PostChainSpec`], mirroring the vanilla JSON fields.
#[derive(Clone, Debug, PartialEq)]
pub struct PostChainPass {
    /// Shader-program name (`box_blur`, `entity_outline`, `blit`, ...).
    pub name: String,
    /// Chain target read as `DiffuseSampler` (`minecraft:main` when absent).
    pub intarget: String,
    /// Chain target the pass renders into (`minecraft:main` when absent).
    pub outtarget: String,
    /// Vanilla `use_linear_filter`: linear vs nearest sampling of the input.
    pub use_linear_filter: bool,
    pub auxtargets: Vec<PostChainAuxTarget>,
    /// Uniform overrides layered over the program's declared defaults.
    pub uniforms: Vec<PostChainUniform>,
}

/// A parsed `assets/minecraft/shaders/post/<name>.json` document.
#[derive(Clone, Debug, PartialEq)]
pub struct PostChainSpec {
    /// Document name (the `post/<name>.json` stem).
    pub name: String,
    /// Scratch targets the chain allocates (`swap`, `final`, ...).
    pub targets: Vec<String>,
    pub passes: Vec<PostChainPass>,
}

/// A parsed `assets/minecraft/shaders/program/<name>.json` document: the
/// uniform defaults a post pass inherits before chain overrides apply.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProgramSpec {
    /// Program name (file stem).
    pub name: String,
    /// `uniforms[].name -> values` defaults, in document order.
    pub uniforms: BTreeMap<String, Vec<f32>>,
}

fn json_err(chain: &str, err: JsonError) -> PostChainError {
    PostChainError::Json {
        document: chain.to_owned(),
        source: err,
    }
}

fn malformed(document: &str, reason: impl Into<String>) -> PostChainError {
    PostChainError::Malformed {
        document: document.to_owned(),
        reason: reason.into(),
    }
}

fn req_str<'a>(obj: &'a JsonValue, key: &str, document: &str) -> Result<&'a str, PostChainError> {
    obj.get_str(key)
        .ok_or_else(|| malformed(document, format!("missing string field {key:?}")))
}

fn opt_str(obj: &JsonValue, key: &str, default: &str) -> String {
    obj.get_str(key).unwrap_or(default).to_owned()
}

fn f32_list(value: &JsonValue, document: &str, what: &str) -> Result<Vec<f32>, PostChainError> {
    let items = value
        .as_array()
        .ok_or_else(|| malformed(document, format!("{what}: expected an array")))?;
    let mut out = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let n = item.as_f64().ok_or_else(|| {
            malformed(
                document,
                format!("{what}[{index}]: expected a number, got {item:?}"),
            )
        })?;
        if !n.is_finite() {
            return Err(malformed(
                document,
                format!("{what}[{index}]: non-finite uniform value"),
            ));
        }
        out.push(n as f32);
    }
    Ok(out)
}

fn string_list(value: &JsonValue, document: &str, what: &str) -> Result<Vec<String>, PostChainError> {
    let items = value
        .as_array()
        .ok_or_else(|| malformed(document, format!("{what}: expected an array")))?;
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            item.as_str().map(str::to_owned).ok_or_else(|| {
                malformed(document, format!("{what}[{index}]: expected a string"))
            })
        })
        .collect()
}

impl PostChainSpec {
    /// Parse one `shaders/post/<name>.json` document. `name` is the chain
    /// label used in diagnostics (the file stem).
    pub fn parse(name: &str, text: &str) -> Result<Self, PostChainError> {
        let root = parse_json_with_limits(text, POST_JSON_LIMITS, true)
            .map_err(|err| json_err(name, err))?;
        let document = format!("post/{name}.json");
        let targets = match root.get("targets") {
            Some(value) => string_list(value, &document, "targets")?,
            None => Vec::new(),
        };
        let pass_values = root
            .get("passes")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| malformed(&document, "missing \"passes\" array"))?;
        let mut passes = Vec::with_capacity(pass_values.len());
        for (index, value) in pass_values.iter().enumerate() {
            passes.push(PostChainPass::parse(&document, index, value)?);
        }
        Ok(Self {
            name: name.to_owned(),
            targets,
            passes,
        })
    }

    /// The outtarget of the last pass — the texture [`PostChainRuntime::run`]
    /// reads back. `None` for an empty chain.
    pub fn final_outtarget(&self) -> Option<&str> {
        self.passes.last().map(|pass| pass.outtarget.as_str())
    }

    /// Validate the chain schema before any device work: every pass must map
    /// to a WGSL stand-in kind and every referenced target must be
    /// `minecraft:main` or a declared scratch target. `PostChainRuntime::new`
    /// runs this first, so a broken chain fails before a single texture is
    /// allocated.
    pub fn validate(&self) -> Result<(), PostChainError> {
        if self.passes.is_empty() {
            return Err(PostChainError::Malformed {
                document: format!("post/{}.json", self.name),
                reason: "chain declares no passes".to_owned(),
            });
        }
        for pass in &self.passes {
            let kind = PassKind::for_pass_name(&pass.name).ok_or_else(|| {
                PostChainError::UnsupportedPass {
                    chain: self.name.clone(),
                    pass: pass.name.clone(),
                }
            })?;
            // The spider composite needs its `BlurSampler` aux target; a
            // pass without one cannot build a bind group.
            if kind.has_aux_sampler() && pass.auxtargets.is_empty() {
                return Err(PostChainError::Malformed {
                    document: format!("post/{}.json", self.name),
                    reason: format!("pass {:?} declares no auxtargets", pass.name),
                });
            }
            for target in std::iter::once(&pass.intarget)
                .chain(std::iter::once(&pass.outtarget))
                .chain(pass.auxtargets.iter().map(|aux| &aux.id))
            {
                if target != "minecraft:main" && !self.targets.iter().any(|t| t == target) {
                    return Err(PostChainError::UnknownTarget {
                        chain: self.name.clone(),
                        target: target.clone(),
                    });
                }
            }
        }
        Ok(())
    }
}

impl PostChainPass {
    fn parse(document: &str, index: usize, value: &JsonValue) -> Result<Self, PostChainError> {
        let what = format!("{document} passes[{index}]");
        let name = req_str(value, "name", &what)?.to_owned();
        let intarget = opt_str(value, "intarget", "minecraft:main");
        let outtarget = opt_str(value, "outtarget", "minecraft:main");
        let use_linear_filter = value.get_bool("use_linear_filter", false);

        let mut auxtargets = Vec::new();
        if let Some(aux) = value.get("auxtargets").and_then(JsonValue::as_array) {
            for (aux_index, aux_value) in aux.iter().enumerate() {
                let aux_what = format!("{what}.auxtargets[{aux_index}]");
                auxtargets.push(PostChainAuxTarget {
                    name: req_str(aux_value, "name", &aux_what)?.to_owned(),
                    id: req_str(aux_value, "id", &aux_what)?.to_owned(),
                });
            }
        }

        let mut uniforms = Vec::new();
        if let Some(entries) = value.get("uniforms").and_then(JsonValue::as_array) {
            for (uniform_index, uniform_value) in entries.iter().enumerate() {
                let uniform_what = format!("{what}.uniforms[{uniform_index}]");
                // Vanilla `PostChain.parseUniformNode` reads only `name` and
                // `values`; sibling keys such as blur.json's
                // `"RadiusMultiplier": 0.5` are ignored, matching the jar's
                // bytecode-verified behaviour.
                let uniform_name = req_str(uniform_value, "name", &uniform_what)?.to_owned();
                let values = match uniform_value.get("values") {
                    Some(values) => f32_list(values, &uniform_what, "values")?,
                    None => Vec::new(),
                };
                uniforms.push(PostChainUniform {
                    name: uniform_name,
                    values,
                });
            }
        }

        Ok(Self {
            name,
            intarget,
            outtarget,
            use_linear_filter,
            auxtargets,
            uniforms,
        })
    }

    /// Chain uniform overrides as `name -> values`; a repeated name keeps the
    /// last write, matching vanilla's uniform-map semantics.
    pub fn uniform_overrides(&self) -> BTreeMap<String, Vec<f32>> {
        let mut map = BTreeMap::new();
        for uniform in &self.uniforms {
            map.insert(uniform.name.clone(), uniform.values.clone());
        }
        map
    }
}

impl ProgramSpec {
    /// Parse one `shaders/program/<name>.json` document.
    pub fn parse(name: &str, text: &str) -> Result<Self, PostChainError> {
        let root = parse_json_with_limits(text, POST_JSON_LIMITS, true)
            .map_err(|err| json_err(name, err))?;
        let document = format!("program/{name}.json");
        let mut uniforms = BTreeMap::new();
        if let Some(entries) = root.get("uniforms").and_then(JsonValue::as_array) {
            for (index, value) in entries.iter().enumerate() {
                let what = format!("{document} uniforms[{index}]");
                let uniform_name = req_str(value, "name", &what)?.to_owned();
                let values = match value.get("values") {
                    Some(values) => f32_list(values, &what, "values")?,
                    None => Vec::new(),
                };
                uniforms.insert(uniform_name, values);
            }
        }
        Ok(Self {
            name: name.to_owned(),
            uniforms,
        })
    }

    /// The embedded vanilla 1.21.1 program defaults for every pass kind the
    /// runtime implements. JAR-loaded [`ProgramSpec`]s layer over these, so a
    /// host without the client JAR still gets authoritative uniform defaults.
    pub fn vanilla_defaults() -> BTreeMap<String, ProgramSpec> {
        let mut map = BTreeMap::new();
        for &(name, text) in VANILLA_PROGRAM_JSON {
            // The embedded documents are compile-time constants verified by
            // the parse tests; a parse failure here is a build defect, so it
            // surfaces as a panic-free empty entry rather than a crash path.
            if let Ok(spec) = ProgramSpec::parse(name, text) {
                map.insert(spec.name.clone(), spec);
            }
        }
        map
    }
}

/// Collect [`ProgramSpec`]s from decompressed JAR entries, keeping only
/// `assets/minecraft/shaders/program/*.json` members. Malformed documents
/// are skipped — callers that need strictness should parse individually.
pub fn program_specs_from_entries<'a>(
    entries: impl IntoIterator<Item = &'a JarEntry>,
) -> BTreeMap<String, ProgramSpec> {
    let mut map = BTreeMap::new();
    for entry in entries {
        let Some(stem) = entry
            .name
            .strip_prefix("assets/minecraft/shaders/program/")
            .and_then(|rest| rest.strip_suffix(".json"))
        else {
            continue;
        };
        if stem.contains('/') {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&entry.bytes) else {
            continue;
        };
        if let Ok(spec) = ProgramSpec::parse(stem, text) {
            map.insert(spec.name.clone(), spec);
        }
    }
    map
}

/// Collect [`PostChainSpec`]s from decompressed JAR entries, keeping only
/// `assets/minecraft/shaders/post/*.json` members.
pub fn post_chain_specs_from_entries<'a>(
    entries: impl IntoIterator<Item = &'a JarEntry>,
) -> BTreeMap<String, PostChainSpec> {
    let mut map = BTreeMap::new();
    for entry in entries {
        let Some(stem) = entry
            .name
            .strip_prefix("assets/minecraft/shaders/post/")
            .and_then(|rest| rest.strip_suffix(".json"))
        else {
            continue;
        };
        if stem.contains('/') {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&entry.bytes) else {
            continue;
        };
        if let Ok(spec) = PostChainSpec::parse(stem, text) {
            map.insert(spec.name.clone(), spec);
        }
    }
    map
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Fail-closed post-chain error: every broken document, unsupported pass
/// kind and GPU-side failure is a value, never a panic.
#[derive(Debug)]
pub enum PostChainError {
    /// The chain/program JSON document failed the canonical reader.
    Json {
        document: String,
        source: JsonError,
    },
    /// The document parsed but violated the post-chain schema.
    Malformed { document: String, reason: String },
    /// A pass names a shader program with no WGSL stand-in.
    UnsupportedPass { chain: String, pass: String },
    /// A pass references a target that is neither `minecraft:main` nor a
    /// declared chain target (including `*:depth` aux targets).
    UnknownTarget { chain: String, target: String },
    /// An input payload did not match its target's texel size.
    InvalidInput {
        target: String,
        expected: usize,
        got: usize,
    },
    /// wgpu device/pipeline construction failed.
    Device(String),
    /// GPU readback of the final target failed.
    Readback(String),
}

impl fmt::Display for PostChainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json { document, source } => write!(f, "{document}: {source}"),
            Self::Malformed { document, reason } => write!(f, "{document}: {reason}"),
            Self::UnsupportedPass { chain, pass } => {
                write!(f, "post chain {chain:?}: unsupported pass {pass:?}")
            }
            Self::UnknownTarget { chain, target } => {
                write!(f, "post chain {chain:?}: unknown target {target:?}")
            }
            Self::InvalidInput {
                target,
                expected,
                got,
            } => write!(
                f,
                "post-chain input {target:?}: expected {expected} RGBA bytes, got {got}"
            ),
            Self::Device(msg) => write!(f, "post-chain device error: {msg}"),
            Self::Readback(msg) => write!(f, "post-chain readback error: {msg}"),
        }
    }
}

impl std::error::Error for PostChainError {}

// ---------------------------------------------------------------------------
// WGSL stand-ins (vanilla 1.21.1 shaders/program/*.fsh ports)
// ---------------------------------------------------------------------------

/// Shared fullscreen-triangle vertex stage prepended to every post module:
/// emits clip position and a 0..1 texture coordinate. Every post pass is a
/// single `draw(0..3)`. `concat!` only accepts literals, so the vertex block
/// lives inside this macro rather than a `const`.
macro_rules! post_module {
    ($fragment:literal) => {
        concat!(
            r#"
struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> VsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let ndc = positions[vertex_index];
    var out: VsOut;
    out.position = vec4<f32>(ndc, 0.0, 1.0);
    // uv (0,0) is the top-left texel row — matching how `write_texture`
    // uploads row-major RGBA — so a blit round-trips without a flip.
    out.uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    return out;
}
"#,
            $fragment
        )
    };
}

/// `box_blur` — separable vanilla box blur. Ports `box_blur.fsh`:
/// `actualRadius = round(Radius * RadiusMultiplier)`, samples at half-texel
/// offsets `-r+0.5, -r+2.5, ...` plus a half-weight tap at `+r`, normalized
/// by `r + 0.5`. `use_linear_filter` sampling matches vanilla's GL_LINEAR.
pub const BOX_BLUR_WGSL: &str = post_module!(r#"
struct BoxBlurUniforms {
    in_size: vec4<f32>,
    out_size: vec4<f32>,
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: BoxBlurUniforms;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let one_texel = vec2<f32>(1.0) / u.in_size.xy;
    let step = one_texel * u.params.xy;
    let actual_radius = round(u.params.z * u.params.w);
    var blurred = vec4<f32>(0.0);
    var a = -actual_radius + 0.5;
    while (a <= actual_radius) {
        blurred += textureSample(tex, samp, in.uv + step * a);
        a += 2.0;
    }
    blurred += textureSample(tex, samp, in.uv + step * actual_radius) * 0.5;
    return blurred / (actual_radius + 0.5);
}
"#);

/// `entity_outline_box_blur` — the fixed-radius (2.0) blur vanilla applies
/// to the Sobel edge field. Ports `entity_outline_box_blur.fsh` exactly:
/// colour is normalized but alpha passes through unnormalized so the glow
/// keeps its edge energy.
pub const ENTITY_OUTLINE_BOX_BLUR_WGSL: &str = post_module!(r#"
struct EntityOutlineBoxBlurUniforms {
    in_size: vec4<f32>,
    blur_dir: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: EntityOutlineBoxBlurUniforms;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let one_texel = vec2<f32>(1.0) / u.in_size.xy;
    let step = one_texel * u.blur_dir.xy;
    let radius = 2.0;
    var blurred = vec4<f32>(0.0);
    var a = -radius + 0.5;
    while (a <= radius) {
        blurred += textureSample(tex, samp, in.uv + step * a);
        a += 2.0;
    }
    blurred += textureSample(tex, samp, in.uv + step * radius) * 0.5;
    return vec4<f32>((blurred / (radius + 0.5)).rgb, blurred.a);
}
"#);

/// `blit` — vanilla copy pass with `ColorModulate`. Ports `blit.fsh`.
pub const BLIT_WGSL: &str = post_module!(r#"
struct BlitUniforms {
    out_size: vec4<f32>,
    color_modulate: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: BlitUniforms;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return textureSample(tex, samp, in.uv) * u.color_modulate;
}
"#);

/// `invert` — spectator/night-vision inversion. Ports `invert.fsh`:
/// `mix(diffuse, 1 - diffuse, InverseAmount)` with alpha forced opaque.
pub const INVERT_WGSL: &str = post_module!(r#"
struct InvertUniforms {
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: InvertUniforms;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let diffuse = textureSample(tex, samp, in.uv);
    let inverted = vec4<f32>(1.0) - diffuse;
    return vec4<f32>(mix(diffuse.rgb, inverted.rgb, u.params.x), 1.0);
}
"#);

/// `color_convolve` — the creeper channel matrix. Ports `color_convolve.fsh`:
/// per-channel dot products, offset/scale, then saturation around luma.
pub const COLOR_CONVOLVE_WGSL: &str = post_module!(r#"
struct ColorConvolveUniforms {
    gray: vec4<f32>,
    red: vec4<f32>,
    green: vec4<f32>,
    blue: vec4<f32>,
    offset_sat: vec4<f32>,
    scale_pad: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: ColorConvolveUniforms;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let t = textureSample(tex, samp, in.uv);
    let red_value = dot(t.rgb, u.red.xyz);
    let green_value = dot(t.rgb, u.green.xyz);
    let blue_value = dot(t.rgb, u.blue.xyz);
    var out_color = vec3<f32>(red_value, green_value, blue_value);
    out_color = out_color * u.scale_pad.xyz + u.offset_sat.xyz;
    let luma = dot(out_color, u.gray.xyz);
    let chroma = out_color - luma;
    out_color = chroma * u.offset_sat.w + luma;
    return vec4<f32>(out_color, 1.0);
}
"#);

/// `entity_outline` — the Sobel alpha-edge detector behind glowing entities
/// (`POST-1`). Ports `entity_sobel.fsh`: neighbour alpha differences become
/// the outline alpha while neighbouring colour accumulates weighted by
/// coverage.
pub const ENTITY_OUTLINE_WGSL: &str = post_module!(r#"
struct EntityOutlineUniforms {
    in_size: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: EntityOutlineUniforms;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let one_texel = vec2<f32>(1.0) / u.in_size.xy;
    let center = textureSample(tex, samp, in.uv);
    let left = textureSample(tex, samp, in.uv - vec2<f32>(one_texel.x, 0.0));
    let right = textureSample(tex, samp, in.uv + vec2<f32>(one_texel.x, 0.0));
    let up = textureSample(tex, samp, in.uv - vec2<f32>(0.0, one_texel.y));
    let down = textureSample(tex, samp, in.uv + vec2<f32>(0.0, one_texel.y));
    let left_diff = abs(center.a - left.a);
    let right_diff = abs(center.a - right.a);
    let up_diff = abs(center.a - up.a);
    let down_diff = abs(center.a - down.a);
    let total = clamp(left_diff + right_diff + up_diff + down_diff, 0.0, 1.0);
    let out_color = center.rgb * center.a
        + left.rgb * left.a
        + right.rgb * right.a
        + up.rgb * up.a
        + down.rgb * down.a;
    return vec4<f32>(out_color * 0.2, total);
}
"#);

/// `spider` — the spider-view blur composite. Ports `spiderclip.fsh`
/// (rotated/scaled diffuse sample composited over the blurred auxiliary
/// sampler outside the scissor/vignette window).
pub const SPIDER_WGSL: &str = post_module!(r#"
struct SpiderUniforms {
    size_scale: vec4<f32>,
    offset_rot: vec4<f32>,
    scissor: vec4<f32>,
    vignette: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: SpiderUniforms;
@group(0) @binding(1) var diffuse_tex: texture_2d<f32>;
@group(0) @binding(2) var blur_tex: texture_2d<f32>;
@group(0) @binding(3) var samp: sampler;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let radians = u.offset_rot.z * 0.0174532925;
    let c = cos(radians);
    let s = sin(radians);
    let rot_u = in.uv.x * c - in.uv.y * s;
    let rot_v = in.uv.y * c + in.uv.x * s;
    var scaled = vec2<f32>(rot_u, rot_v) * u.size_scale.zw + u.offset_rot.xy;

    var out_texel = textureSample(diffuse_tex, samp, scaled);
    let blur_texel = textureSample(blur_tex, samp, in.uv);

    if (scaled.x < u.scissor.x
        || scaled.y < u.scissor.y
        || scaled.x > u.scissor.z
        || scaled.y > u.scissor.w) {
        out_texel = blur_texel;
    }
    // Vanilla `spiderclip.fsh` clamps scaledCoord before the vignette mixes.
    scaled = clamp(scaled, vec2<f32>(0.0), vec2<f32>(1.0));
    if (scaled.x < u.vignette.x) {
        out_texel = mix(blur_texel, out_texel,
            (u.scissor.x - scaled.x) / (u.scissor.x - u.vignette.x));
    }
    if (scaled.y < u.vignette.y) {
        out_texel = mix(blur_texel, out_texel,
            (u.scissor.y - scaled.y) / (u.scissor.y - u.vignette.y));
    }
    if (scaled.x > u.vignette.z) {
        out_texel = mix(blur_texel, out_texel,
            (u.scissor.z - scaled.x) / (u.scissor.z - u.vignette.z));
    }
    if (scaled.y > u.vignette.w) {
        out_texel = mix(blur_texel, out_texel,
            (u.scissor.w - scaled.y) / (u.scissor.w - u.vignette.w));
    }
    return vec4<f32>(out_texel.rgb, 1.0);
}
"#);

/// `bits` — the creeper pixelation/mosaic dither. Ports `bits.fsh`.
pub const BITS_WGSL: &str = post_module!(r#"
struct BitsUniforms {
    params: vec4<f32>,
    misc: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: BitsUniforms;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let mosaic_in_size = u.params.xy / u.misc.x;
    let fract_pix = fract(in.uv * mosaic_in_size) / mosaic_in_size;
    var base = textureSample(tex, samp, in.uv - fract_pix);
    let fract_texel = base.rgb - fract(base.rgb * u.params.z) / u.params.z;
    let luma = dot(fract_texel, vec3<f32>(0.3, 0.59, 0.11));
    let chroma = (fract_texel - luma) * u.params.w;
    base = vec4<f32>(luma + chroma, base.a);
    base.a = 1.0;
    return base;
}
"#);

// ---------------------------------------------------------------------------
// Uniform block layouts (must mirror the WGSL structs field-for-field)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct UniformBoxBlur {
    pub in_size: [f32; 4],
    pub out_size: [f32; 4],
    /// xy = BlurDir, z = Radius, w = RadiusMultiplier.
    pub params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct UniformEntityOutlineBoxBlur {
    pub in_size: [f32; 4],
    pub blur_dir: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct UniformBlit {
    pub out_size: [f32; 4],
    pub color_modulate: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct UniformInvert {
    /// x = InverseAmount.
    pub params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct UniformColorConvolve {
    pub gray: [f32; 4],
    pub red: [f32; 4],
    pub green: [f32; 4],
    pub blue: [f32; 4],
    /// xyz = Offset, w = Saturation.
    pub offset_sat: [f32; 4],
    /// xyz = ColorScale.
    pub scale_pad: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct UniformEntityOutline {
    pub in_size: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct UniformSpider {
    /// xy = InSize, zw = InScale.
    pub size_scale: [f32; 4],
    /// xy = InOffset, z = InRotation, w = Time.
    pub offset_rot: [f32; 4],
    pub scissor: [f32; 4],
    pub vignette: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct UniformBits {
    /// xy = InSize, z = Resolution, w = Saturation.
    pub params: [f32; 4],
    /// x = MosaicSize.
    pub misc: [f32; 4],
}

// ---------------------------------------------------------------------------
// Pass kinds + uniform resolution
// ---------------------------------------------------------------------------

/// The WGSL stand-in a vanilla pass name maps to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum PassKind {
    BoxBlur,
    EntityOutlineBoxBlur,
    Blit,
    Invert,
    ColorConvolve,
    EntityOutline,
    Spider,
    Bits,
}

impl PassKind {
    fn for_pass_name(name: &str) -> Option<Self> {
        match name {
            "box_blur" => Some(Self::BoxBlur),
            "entity_outline_box_blur" => Some(Self::EntityOutlineBoxBlur),
            "blit" => Some(Self::Blit),
            "invert" => Some(Self::Invert),
            "color_convolve" => Some(Self::ColorConvolve),
            "entity_outline" => Some(Self::EntityOutline),
            "spider" => Some(Self::Spider),
            "bits" => Some(Self::Bits),
            _ => None,
        }
    }

    fn wgsl(self) -> &'static str {
        match self {
            Self::BoxBlur => BOX_BLUR_WGSL,
            Self::EntityOutlineBoxBlur => ENTITY_OUTLINE_BOX_BLUR_WGSL,
            Self::Blit => BLIT_WGSL,
            Self::Invert => INVERT_WGSL,
            Self::ColorConvolve => COLOR_CONVOLVE_WGSL,
            Self::EntityOutline => ENTITY_OUTLINE_WGSL,
            Self::Spider => SPIDER_WGSL,
            Self::Bits => BITS_WGSL,
        }
    }

    /// `true` for the two-texture spider composite (`DiffuseSampler` +
    /// `BlurSampler`); every other kind binds one texture + one sampler.
    fn has_aux_sampler(self) -> bool {
        matches!(self, Self::Spider)
    }
}

fn uniform_at(uniforms: &BTreeMap<String, Vec<f32>>, name: &str, index: usize) -> Option<f32> {
    uniforms.get(name).and_then(|values| values.get(index)).copied()
}

fn uniform_f32(uniforms: &BTreeMap<String, Vec<f32>>, name: &str, index: usize, default: f32) -> f32 {
    uniform_at(uniforms, name, index).unwrap_or(default)
}

fn uniform_vec3(uniforms: &BTreeMap<String, Vec<f32>>, name: &str, default: [f32; 3]) -> [f32; 4] {
    let mut out = [0.0; 4];
    for i in 0..3 {
        out[i] = uniform_f32(uniforms, name, i, default[i]);
    }
    out
}

fn uniform_vec4(uniforms: &BTreeMap<String, Vec<f32>>, name: &str, default: [f32; 4]) -> [f32; 4] {
    let mut out = [0.0; 4];
    for i in 0..4 {
        out[i] = uniform_f32(uniforms, name, i, default[i]);
    }
    out
}

fn uniform_vec2(uniforms: &BTreeMap<String, Vec<f32>>, name: &str, default: [f32; 2]) -> [f32; 4] {
    let mut out = [0.0; 4];
    out[0] = uniform_f32(uniforms, name, 0, default[0]);
    out[1] = uniform_f32(uniforms, name, 1, default[1]);
    out
}

/// Resolve one pass's effective uniforms: program defaults from
/// `shaders/program/<pass>.json`, overlaid by the chain pass's own
/// `uniforms` entries (chain wins — that is how `blur.json`'s
/// `RadiusMultiplier` shrinks later passes and how `spider.json` injects
/// `Radius`).
fn resolve_uniforms(
    pass: &PostChainPass,
    programs: &BTreeMap<String, ProgramSpec>,
) -> BTreeMap<String, Vec<f32>> {
    let mut resolved = programs
        .get(&pass.name)
        .map(|spec| spec.uniforms.clone())
        .unwrap_or_default();
    for (name, values) in pass.uniform_overrides() {
        resolved.insert(name, values);
    }
    resolved
}

/// Build the uniform buffer bytes for one pass. `size` is the texel
/// dimensions shared by every target in this runtime (vanilla chains in the
/// jar use uniform target sizes; per-target `width`/`height`/`clear` fields
/// are accepted by the parser but not needed by the vanilla chains we run).
fn uniform_bytes(
    kind: PassKind,
    uniforms: &BTreeMap<String, Vec<f32>>,
    size: [f32; 2],
) -> Vec<u8> {
    let size4 = [size[0], size[1], 0.0, 0.0];
    match kind {
        PassKind::BoxBlur => {
            let u = UniformBoxBlur {
                in_size: size4,
                out_size: size4,
                params: [
                    uniform_f32(uniforms, "BlurDir", 0, 1.0),
                    uniform_f32(uniforms, "BlurDir", 1, 1.0),
                    uniform_f32(uniforms, "Radius", 0, 5.0),
                    uniform_f32(uniforms, "RadiusMultiplier", 0, 1.0),
                ],
            };
            bytemuck::bytes_of(&u).to_vec()
        }
        PassKind::EntityOutlineBoxBlur => {
            let u = UniformEntityOutlineBoxBlur {
                in_size: size4,
                blur_dir: uniform_vec2(uniforms, "BlurDir", [1.0, 1.0]),
            };
            bytemuck::bytes_of(&u).to_vec()
        }
        PassKind::Blit => {
            let u = UniformBlit {
                out_size: size4,
                color_modulate: uniform_vec4(uniforms, "ColorModulate", [1.0; 4]),
            };
            bytemuck::bytes_of(&u).to_vec()
        }
        PassKind::Invert => {
            let u = UniformInvert {
                params: [uniform_f32(uniforms, "InverseAmount", 0, 0.0), 0.0, 0.0, 0.0],
            };
            bytemuck::bytes_of(&u).to_vec()
        }
        PassKind::ColorConvolve => {
            let u = UniformColorConvolve {
                gray: uniform_vec3(uniforms, "Gray", [0.3, 0.59, 0.11]),
                red: uniform_vec3(uniforms, "RedMatrix", [1.0, 0.0, 0.0]),
                green: uniform_vec3(uniforms, "GreenMatrix", [0.0, 1.0, 0.0]),
                blue: uniform_vec3(uniforms, "BlueMatrix", [0.0, 0.0, 1.0]),
                offset_sat: [
                    uniform_f32(uniforms, "Offset", 0, 0.0),
                    uniform_f32(uniforms, "Offset", 1, 0.0),
                    uniform_f32(uniforms, "Offset", 2, 0.0),
                    uniform_f32(uniforms, "Saturation", 0, 1.8),
                ],
                scale_pad: uniform_vec3(uniforms, "ColorScale", [1.0; 3]),
            };
            bytemuck::bytes_of(&u).to_vec()
        }
        PassKind::EntityOutline => {
            let u = UniformEntityOutline { in_size: size4 };
            bytemuck::bytes_of(&u).to_vec()
        }
        PassKind::Spider => {
            let u = UniformSpider {
                size_scale: [
                    size[0],
                    size[1],
                    uniform_f32(uniforms, "InScale", 0, 1.0),
                    uniform_f32(uniforms, "InScale", 1, 1.0),
                ],
                offset_rot: [
                    uniform_f32(uniforms, "InOffset", 0, 0.0),
                    uniform_f32(uniforms, "InOffset", 1, 0.0),
                    uniform_f32(uniforms, "InRotation", 0, 0.0),
                    uniform_f32(uniforms, "Time", 0, 0.0),
                ],
                scissor: uniform_vec4(uniforms, "Scissor", [0.0, 0.0, 1.0, 1.0]),
                vignette: uniform_vec4(uniforms, "Vignette", [0.0, 0.0, 1.0, 1.0]),
            };
            bytemuck::bytes_of(&u).to_vec()
        }
        PassKind::Bits => {
            let u = UniformBits {
                params: [
                    size[0],
                    size[1],
                    uniform_f32(uniforms, "Resolution", 0, 4.0),
                    uniform_f32(uniforms, "Saturation", 0, 1.5),
                ],
                misc: [uniform_f32(uniforms, "MosaicSize", 0, 8.0), 0.0, 0.0, 0.0],
            };
            bytemuck::bytes_of(&u).to_vec()
        }
    }
}

// ---------------------------------------------------------------------------
// Runtime
// ---------------------------------------------------------------------------

/// RGBA8 texel payload uploaded into one chain target before execution.
/// `target` is a chain name: `minecraft:main` for the world frame or one of
/// the spec's declared scratch targets (e.g. `final` for the glowing-entity
/// mask in `entity_outline`).
#[derive(Clone, Copy, Debug)]
pub struct PostChainInput<'a> {
    pub target: &'a str,
    /// Tight `width * height * 4` RGBA bytes.
    pub rgba: &'a [u8],
}

/// The pixels the chain produced: the last pass's outtarget, read back.
#[derive(Clone, Debug)]
pub struct PostChainOutput {
    pub target: String,
    pub width: u32,
    pub height: u32,
    /// Tight `width * height * 4` RGBA bytes.
    pub rgba: Vec<u8>,
}

struct KindResources {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
}

/// One pass's GPU state: which program to draw, where its output lands, and
/// the bind group the draw uses. The pass uniform buffer is not retained
/// here — the bind group owns the buffer for as long as the binding lives
/// (wgpu clones the handle in `create_bind_group`), and nothing re-uploads
/// per-pass uniforms after [`PostChainRuntime::new`].
struct CompiledPass {
    kind: PassKind,
    outtarget: String,
    bind_group: wgpu::BindGroup,
}

/// One compiled vanilla post chain over ping-pong intermediate textures.
/// Construct once per (chain, size, format); call [`Self::run`] per frame.
pub struct PostChainRuntime {
    spec_name: String,
    width: u32,
    height: u32,
    last_outtarget: String,
    kinds: BTreeMap<PassKind, KindResources>,
    /// `minecraft:main` plus every declared scratch target.
    textures: BTreeMap<String, wgpu::Texture>,
    views: BTreeMap<String, wgpu::TextureView>,
    passes: Vec<CompiledPass>,
}

impl PostChainRuntime {
    /// Compile `spec` for `width`x`height` targets in `format`. `programs`
    /// supplies `shaders/program/*.json` uniform defaults — pass
    /// [`ProgramSpec::vanilla_defaults`] (or JAR-loaded specs merged over it)
    /// so chain uniforms resolve against vanilla declarations.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        spec: &PostChainSpec,
        programs: &BTreeMap<String, ProgramSpec>,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Result<Self, PostChainError> {
        if width == 0 || height == 0 {
            return Err(PostChainError::Malformed {
                document: format!("post/{}.json", spec.name),
                reason: "target size must be nonzero".to_owned(),
            });
        }
        spec.validate()?;
        let document = format!("post/{}.json", spec.name);
        // `validate` proved the shapes below, but every lookup still reports a
        // broken document instead of asserting: a hand-edited chain must fail
        // loudly, never take the render thread down.
        let malformed = |reason: String| PostChainError::Malformed {
            document: document.clone(),
            reason,
        };

        let mut kinds_used = std::collections::BTreeSet::new();
        for pass in &spec.passes {
            let kind = PassKind::for_pass_name(&pass.name).ok_or_else(|| {
                malformed(format!("pass {:?} has no WGSL stand-in", pass.name))
            })?;
            kinds_used.insert(kind);
        }

        let target_names: Vec<String> = std::iter::once("minecraft:main".to_owned())
            .chain(spec.targets.iter().cloned())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut textures = BTreeMap::new();
        let mut views = BTreeMap::new();
        for name in &target_names {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("post-chain-target"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            textures.insert(name.clone(), texture);
            views.insert(name.clone(), view);
        }

        let sampler_linear = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("post-chain-linear-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let sampler_nearest = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("post-chain-nearest-sampler"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let mut kinds = BTreeMap::new();
        for kind in kinds_used {
            kinds.insert(
                kind,
                create_kind_resources(device, format, kind, pipeline_cache)?,
            );
        }

        let size = [width as f32, height as f32];
        let mut passes = Vec::with_capacity(spec.passes.len());
        for pass in &spec.passes {
            let kind = PassKind::for_pass_name(&pass.name).ok_or_else(|| {
                malformed(format!("pass {:?} has no WGSL stand-in", pass.name))
            })?;
            let uniforms = resolve_uniforms(pass, programs);
            let bytes = uniform_bytes(kind, &uniforms, size);
            let uniform = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("post-chain-uniform"),
                size: bytes.len() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&uniform, 0, &bytes);

            let resources = kinds.get(&kind).ok_or_else(|| {
                malformed(format!("pass {:?} kind resources were not built", pass.name))
            })?;
            let sampler = if pass.use_linear_filter {
                &sampler_linear
            } else {
                &sampler_nearest
            };
            let intarget_view = views.get(&pass.intarget).ok_or_else(|| {
                malformed(format!(
                    "pass {:?} reads undeclared target {:?}",
                    pass.name, pass.intarget
                ))
            })?;
            let bind_group = if kind.has_aux_sampler() {
                // `spider`: binding 2 is the first `auxtargets` texture.
                let aux_view = pass
                    .auxtargets
                    .first()
                    .and_then(|aux| views.get(&aux.id))
                    .ok_or_else(|| {
                        malformed(format!(
                            "pass {:?} declares no usable auxtarget",
                            pass.name
                        ))
                    })?;
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("post-chain-spider-bind-group"),
                    layout: &resources.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(intarget_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(aux_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::Sampler(sampler),
                        },
                    ],
                })
            } else {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("post-chain-bind-group"),
                    layout: &resources.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(intarget_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(sampler),
                        },
                    ],
                })
            };

            passes.push(CompiledPass {
                kind,
                outtarget: pass.outtarget.clone(),
                bind_group,
            });
        }

        let last_outtarget = spec
            .final_outtarget()
            .ok_or_else(|| malformed("chain declares no passes".to_owned()))?
            .to_owned();

        Ok(Self {
            spec_name: spec.name.clone(),
            width,
            height,
            last_outtarget,
            kinds,
            textures,
            views,
            passes,
        })
    }

    /// Chain document name.
    pub fn name(&self) -> &str {
        &self.spec_name
    }

    /// Number of compiled passes.
    pub fn pass_count(&self) -> usize {
        self.passes.len()
    }

    /// The target [`Self::run`] reads back (last pass's `outtarget`).
    pub fn last_outtarget(&self) -> &str {
        &self.last_outtarget
    }

    /// Target names this runtime allocated (`minecraft:main` first).
    pub fn target_names(&self) -> impl Iterator<Item = &str> {
        self.textures.keys().map(String::as_str)
    }

    /// Upload `inputs`, execute every pass in order, and read back the final
    /// outtarget. Targets without a supplied input are cleared to transparent
    /// black first, so undeclared scratch never leaks stale frames.
    pub fn run(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        inputs: &[PostChainInput<'_>],
    ) -> Result<PostChainOutput, PostChainError> {
        let expected = (self.width * self.height * 4) as usize;
        for input in inputs {
            if input.rgba.len() != expected {
                return Err(PostChainError::InvalidInput {
                    target: input.target.to_owned(),
                    expected,
                    got: input.rgba.len(),
                });
            }
            if !self.textures.contains_key(input.target) {
                return Err(PostChainError::UnknownTarget {
                    chain: self.spec_name.clone(),
                    target: input.target.to_owned(),
                });
            }
        }

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("post-chain-encoder"),
        });

        // Clear every target that has no supplied input, then let inputs
        // overwrite theirs. `queue.write_texture` lands before this encoder's
        // submit, so a cleared-then-uploaded target would lose its input —
        // input targets are skipped here because the upload covers them
        // texel-for-texel anyway.
        let supplied: std::collections::BTreeSet<&str> =
            inputs.iter().map(|input| input.target).collect();
        for (name, view) in &self.views {
            if supplied.contains(name.as_str()) {
                continue;
            }
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("post-chain-clear"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            drop(pass);
        }

        for input in inputs {
            let texture = self.textures.get(input.target).ok_or_else(|| {
                PostChainError::UnknownTarget {
                    chain: self.spec_name.clone(),
                    target: input.target.to_owned(),
                }
            })?;
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                input.rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.width * 4),
                    rows_per_image: Some(self.height),
                },
                wgpu::Extent3d {
                    width: self.width,
                    height: self.height,
                    depth_or_array_layers: 1,
                },
            );
        }

        for compiled in &self.passes {
            let resources = self.kinds.get(&compiled.kind).ok_or_else(|| {
                PostChainError::Malformed {
                    document: format!("post/{}.json", self.spec_name),
                    reason: format!("pass kind {:?} has no resources", compiled.kind),
                }
            })?;
            let out_view = self.views.get(&compiled.outtarget).ok_or_else(|| {
                PostChainError::UnknownTarget {
                    chain: self.spec_name.clone(),
                    target: compiled.outtarget.clone(),
                }
            })?;
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("post-chain-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: out_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&resources.pipeline);
            pass.set_bind_group(0, &compiled.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }

        // Read back the final outtarget through the same encoder.
        let out_texture = self
            .textures
            .get(&self.last_outtarget)
            .ok_or_else(|| PostChainError::UnknownTarget {
                chain: self.spec_name.clone(),
                target: self.last_outtarget.clone(),
            })?;
        let padded_bpr = crate::aligned_copy_bytes_per_row(self.width);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("post-chain-readback"),
            size: u64::from(padded_bpr) * u64::from(self.height),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: out_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bpr),
                    rows_per_image: Some(self.height),
                },
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);

        let rgba = crate::renderer::map_rgba_readback(
            device,
            &readback,
            self.width,
            padded_bpr,
            self.height,
        )
        .map_err(|err| PostChainError::Readback(err.to_string()))?;

        Ok(PostChainOutput {
            target: self.last_outtarget.clone(),
            width: self.width,
            height: self.height,
            rgba,
        })
    }
}

fn create_kind_resources(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    kind: PassKind,
    pipeline_cache: Option<&wgpu::PipelineCache>,
) -> Result<KindResources, PostChainError> {
    let dual_texture = kind.has_aux_sampler();
    let mut entries = vec![
        wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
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
    ];
    if dual_texture {
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        });
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 3,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        });
    } else {
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        });
    }
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("post-chain-bind-group-layout"),
        entries: &entries,
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("post-chain-shader"),
        source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(kind.wgsl())),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("post-chain-pipeline-layout"),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("post-chain-pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                // Vanilla post programs declare blend state, but every pass
                // here renders into a texture the next pass fully rewrites;
                // replace semantics keep the chain deterministic.
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: pipeline_cache,
    });
    Ok(KindResources { pipeline, layout })
}

// ---------------------------------------------------------------------------
// Embedded vanilla 1.21.1 documents (fallback when the client JAR is absent)
// ---------------------------------------------------------------------------

/// `assets/minecraft/shaders/post/blur.json` verbatim from the 1.21.1 client
/// JAR — the SCR-BG-1 menu-background chain (`GameRenderer.processBlurEffect`).
pub const VANILLA_BLUR_POST_JSON: &str = r#"{
    "targets": [
        "swap"
    ],
    "passes": [
        {
            "name": "box_blur",
            "intarget": "minecraft:main",
            "outtarget": "swap",
            "use_linear_filter": true,
            "uniforms": [
                {
                    "name": "BlurDir",
                    "values": [ 1.0, 0.0 ]
                }
            ]
        },
        {
            "name": "box_blur",
            "intarget": "swap",
            "outtarget": "minecraft:main",
            "use_linear_filter": true,
            "uniforms": [
                {
                    "name": "BlurDir",
                    "values": [ 0.0, 1.0 ]
                }
            ]
        }, {
            "name": "box_blur",
            "intarget": "minecraft:main",
            "outtarget": "swap",
            "use_linear_filter": true,
            "uniforms": [
                {
                    "name": "BlurDir",
                    "values": [ 1.0, 0.0 ],
                    "RadiusMultiplier" : 0.5
                }
            ]
        },
        {
            "name": "box_blur",
            "intarget": "swap",
            "outtarget": "minecraft:main",
            "use_linear_filter": true,
            "uniforms": [
                {
                    "name": "BlurDir",
                    "values": [ 0.0, 1.0 ],
                    "RadiusMultiplier" : 0.5
                }
            ]
        }, {
            "name": "box_blur",
            "intarget": "minecraft:main",
            "outtarget": "swap",
            "use_linear_filter": true,
            "uniforms": [
                {
                    "name": "BlurDir",
                    "values": [ 1.0, 0.0 ],
                    "RadiusMultiplier" : 0.25
                }
            ]
        },
        {
            "name": "box_blur",
            "intarget": "swap",
            "outtarget": "minecraft:main",
            "use_linear_filter": true,
            "uniforms": [
                {
                    "name": "BlurDir",
                    "values": [ 0.0, 1.0 ],
                    "RadiusMultiplier" : 0.25
                }
            ]
        }
    ]
}"#;

/// `assets/minecraft/shaders/post/entity_outline.json` verbatim — the
/// glowing-entity (`POST-1`) chain: Sobel edge detect, two fixed-radius
/// outline blurs, final blit.
pub const VANILLA_ENTITY_OUTLINE_POST_JSON: &str = r#"{
    "targets": [
        "swap",
        "final"
    ],
    "passes": [
        {
            "name": "entity_outline",
            "intarget": "final",
            "outtarget": "swap"
        },
        {
            "name": "entity_outline_box_blur",
            "intarget": "swap",
            "outtarget": "final",
            "use_linear_filter": true,
            "uniforms": [
                {
                    "name": "BlurDir",
                    "values": [ 1.0, 0.0 ]
                }
            ]
        },
        {
            "name": "entity_outline_box_blur",
            "intarget": "final",
            "outtarget": "swap",
            "use_linear_filter": true,
            "uniforms": [
                {
                    "name": "BlurDir",
                    "values": [ 0.0, 1.0 ]
                }
            ]
        },
        {
            "name": "blit",
            "intarget": "swap",
            "outtarget": "final"
        }
    ]
}"#;

/// `assets/minecraft/shaders/post/invert.json` verbatim — the spectator
/// inversion chain.
pub const VANILLA_INVERT_POST_JSON: &str = r#"{
    "targets": [
        "swap"
    ],
    "passes": [
        {
            "name": "invert",
            "intarget": "minecraft:main",
            "outtarget": "swap",
            "uniforms": [
                {
                    "name": "InverseAmount",
                    "values": [ 0.8 ]
                }
            ]
        },
        {
            "name": "blit",
            "intarget": "swap",
            "outtarget": "minecraft:main"
        }
    ]
}"#;

/// `assets/minecraft/shaders/post/creeper.json` verbatim — the creeper-vision
/// chain (`color_convolve` channel matrix + `bits` mosaic dither).
pub const VANILLA_CREEPER_POST_JSON: &str = r#"{
    "targets": [
        "swap"
    ],
    "passes": [
        {
            "name": "color_convolve",
            "intarget": "minecraft:main",
            "outtarget": "swap",
            "uniforms": [
                {
                    "name": "RedMatrix",
                    "values": [ 0.0, 0.0, 0.0 ]
                },
                {
                    "name": "GreenMatrix",
                    "values": [ 0.3, 0.59, 0.11 ]
                },
                {
                    "name": "BlueMatrix",
                    "values": [ 0.0, 0.0, 0.0 ]
                }
            ]
        },
        {
            "name": "bits",
            "intarget": "swap",
            "outtarget": "minecraft:main",
            "uniforms": [
                {
                    "name": "Resolution",
                    "values": [ 16.0 ]
                },
                {
                    "name": "MosaicSize",
                    "values": [ 4.0 ]
                }
            ]
        }
    ]
}"#;

/// `assets/minecraft/shaders/post/spider.json` verbatim — the spider-vision
/// chain (four blurred octaves composited by rotated `spider` passes).
pub const VANILLA_SPIDER_POST_JSON: &str = r#"{
    "targets": [
        "largeBlur",
        "smallBlur",
        "temp",
        "swap"
    ],
    "passes": [
        {
            "name": "box_blur",
            "intarget": "minecraft:main",
            "outtarget": "temp",
            "use_linear_filter": true,
            "uniforms": [
                {
                    "name": "BlurDir",
                    "values": [ 1.0, 0.0 ]
                },
                {
                    "name": "Radius",
                    "values": [ 15.0 ]
                }
            ]
        },
        {
            "name": "box_blur",
            "intarget": "temp",
            "outtarget": "largeBlur",
            "use_linear_filter": true,
            "uniforms": [
                {
                    "name": "BlurDir",
                    "values": [ 0.0, 1.0 ]
                },
                {
                    "name": "Radius",
                    "values": [ 15.0 ]
                }
            ]
        },
        {
            "name": "box_blur",
            "intarget": "minecraft:main",
            "outtarget": "temp",
            "use_linear_filter": true,
            "uniforms": [
                {
                    "name": "BlurDir",
                    "values": [ 1.0, 0.0 ]
                },
                {
                    "name": "Radius",
                    "values": [ 7.0 ]
                }
            ]
        },
        {
            "name": "box_blur",
            "intarget": "temp",
            "outtarget": "smallBlur",
            "use_linear_filter": true,
            "uniforms": [
                {
                    "name": "BlurDir",
                    "values": [ 0.0, 1.0 ]
                },
                {
                    "name": "Radius",
                    "values": [ 7.0 ]
                }
            ]
        },
        {
            "name": "spider",
            "intarget": "minecraft:main",
            "outtarget": "temp",
            "auxtargets": [
                {
                    "name": "BlurSampler",
                    "id": "largeBlur"
                }
            ],
            "uniforms": [
                {
                    "name": "InScale",
                    "values": [ 1.25, 2.0 ]
                },
                {
                    "name": "InOffset",
                    "values": [ -0.125, -0.1 ]
                },
                {
                    "name": "Scissor",
                    "values": [ 0.0, 0.0, 1.0, 1.0 ]
                },
                {
                    "name": "Vignette",
                    "values": [ 0.1, 0.1, 0.9, 0.9 ]
                }
            ]
        },
        {
            "name": "spider",
            "intarget": "smallBlur",
            "outtarget": "swap",
            "auxtargets": [
                {
                    "name": "BlurSampler",
                    "id": "temp"
                }
            ],
            "uniforms": [
                {
                    "name": "InScale",
                    "values": [ 2.35, 4.2 ]
                },
                {
                    "name": "InOffset",
                    "values": [ -1.1, -1.5 ]
                },
                {
                    "name": "InRotation",
                    "values": [ -45.0 ]
                },
                {
                    "name": "Scissor",
                    "values": [ 0.21, 0.0, 0.79, 1.0 ]
                },
                {
                    "name": "Vignette",
                    "values": [ 0.31, 0.1, 0.69, 0.9 ]
                }
            ]
        },
        {
            "name": "spider",
            "intarget": "smallBlur",
            "outtarget": "temp",
            "auxtargets": [
                {
                    "name": "BlurSampler",
                    "id": "swap"
                }
            ],
            "uniforms": [
                {
                    "name": "InScale",
                    "values": [ 2.35, 4.2 ]
                },
                {
                    "name": "InOffset",
                    "values": [ 0.45, -4.45 ]
                },
                {
                    "name": "InRotation",
                    "values": [ 45.0 ]
                },
                {
                    "name": "Scissor",
                    "values": [ 0.21, 0.0, 0.79, 1.0 ]
                },
                {
                    "name": "Vignette",
                    "values": [ 0.31, 0.1, 0.69, 0.9 ]
                }
            ]
        },
        {
            "name": "spider",
            "intarget": "smallBlur",
            "outtarget": "swap",
            "auxtargets": [
                {
                    "name": "BlurSampler",
                    "id": "temp"
                }
            ],
            "uniforms": [
                {
                    "name": "InScale",
                    "values": [ 2.35, 2.35 ]
                },
                {
                    "name": "InOffset",
                    "values": [ -0.385, -1.29 ]
                },
                {
                    "name": "InRotation",
                    "values": [ 0.0 ]
                },
                {
                    "name": "Vignette",
                    "values": [ 0.31, 0.1, 0.69, 0.9 ]
                }
            ]
        },
        {
            "name": "spider",
            "intarget": "smallBlur",
            "outtarget": "temp",
            "auxtargets": [
                {
                    "name": "BlurSampler",
                    "id": "swap"
                }
            ],
            "uniforms": [
                {
                    "name": "InScale",
                    "values": [ 2.35, 2.35 ]
                },
                {
                    "name": "InOffset",
                    "values": [ -0.965, -1.29 ]
                },
                {
                    "name": "Vignette",
                    "values": [ 0.31, 0.1, 0.69, 0.9 ]
                }
            ]
        },
        {
            "name": "blit",
            "intarget": "temp",
            "outtarget": "minecraft:main",
            "uniforms": [
                {
                    "name": "ColorModulate",
                    "values": [ 1.0, 0.8, 0.8, 1.0 ]
                }
            ]
        }
    ]
}"#;

/// `(name, json)` pairs for every `shaders/program/*.json` the runtime can
/// consume, verbatim from the 1.21.1 client JAR.
pub const VANILLA_PROGRAM_JSON: &[(&str, &str)] = &[
    (
        "box_blur",
        r#"{
    "blend": {
        "func": "add",
        "srcrgb": "one",
        "dstrgb": "zero"
    },
    "vertex": "blur",
    "fragment": "box_blur",
    "attributes": [ "Position" ],
    "samplers": [
        { "name": "DiffuseSampler" }
    ],
    "uniforms": [
        { "name": "ProjMat",          "type": "matrix4x4", "count": 16, "values": [ 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0 ] },
        { "name": "InSize",           "type": "float",     "count": 2,  "values": [ 1.0, 1.0 ] },
        { "name": "OutSize",          "type": "float",     "count": 2,  "values": [ 1.0, 1.0 ] },
        { "name": "BlurDir",          "type": "float",     "count": 2,  "values": [ 1.0, 1.0 ] },
        { "name": "Radius",           "type": "float",     "count": 1,  "values": [ 5.0 ] },
        { "name": "RadiusMultiplier", "type": "float",     "count": 1,  "values": [ 1.0 ] }
    ]
}"#,
    ),
    (
        "entity_outline_box_blur",
        r#"{
    "blend": {
        "func": "add",
        "srcrgb": "one",
        "dstrgb": "zero"
    },
    "vertex": "blur",
    "fragment": "entity_outline_box_blur",
    "attributes": [ "Position" ],
    "samplers": [
        { "name": "DiffuseSampler" }
    ],
    "uniforms": [
        { "name": "ProjMat",          "type": "matrix4x4", "count": 16, "values": [ 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0 ] },
        { "name": "InSize",           "type": "float",     "count": 2,  "values": [ 1.0, 1.0 ] },
        { "name": "OutSize",          "type": "float",     "count": 2,  "values": [ 1.0, 1.0 ] },
        { "name": "BlurDir",          "type": "float",     "count": 2,  "values": [ 1.0, 1.0 ] }
    ]
}"#,
    ),
    (
        "blit",
        r#"{
    "blend": {
        "func": "add",
        "srcrgb": "srcalpha",
        "dstrgb": "1-srcalpha"
    },
    "vertex": "blit",
    "fragment": "blit",
    "attributes": [ "Position" ],
    "samplers": [
        { "name": "DiffuseSampler" }
    ],
    "uniforms": [
        { "name": "ProjMat",       "type": "matrix4x4", "count": 16, "values": [ 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0 ] },
        { "name": "OutSize",       "type": "float",     "count": 2,  "values": [ 1.0, 1.0 ] },
        { "name": "ColorModulate", "type": "float",     "count": 4,  "values": [ 1.0, 1.0, 1.0, 1.0 ] }
    ]
}"#,
    ),
    (
        "invert",
        r#"{
    "blend": {
        "func": "add",
        "srcrgb": "one",
        "dstrgb": "zero"
    },
    "vertex": "blit",
    "fragment": "invert",
    "attributes": [ "Position" ],
    "samplers": [
        { "name": "DiffuseSampler" }
    ],
    "uniforms": [
        { "name": "ProjMat",       "type": "matrix4x4", "count": 16, "values": [ 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0 ] },
        { "name": "InSize",        "type": "float",     "count": 2,  "values": [ 1.0, 1.0 ] },
        { "name": "OutSize",       "type": "float",     "count": 2,  "values": [ 1.0, 1.0 ] },
        { "name": "InverseAmount", "type": "float",     "count": 1,  "values": [ 0.0 ] }
    ]
}"#,
    ),
    (
        "color_convolve",
        r#"{
    "blend": {
        "func": "add",
        "srcrgb": "one",
        "dstrgb": "zero"
    },
    "vertex": "sobel",
    "fragment": "color_convolve",
    "attributes": [ "Position" ],
    "samplers": [
        { "name": "DiffuseSampler" }
    ],
    "uniforms": [
        { "name": "ProjMat",     "type": "matrix4x4", "count": 16, "values": [ 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0 ] },
        { "name": "InSize",      "type": "float",     "count": 2,  "values": [ 1.0, 1.0 ] },
        { "name": "OutSize",     "type": "float",     "count": 2,  "values": [ 1.0, 1.0 ] },
        { "name": "Gray",        "type": "float",     "count": 3,  "values": [ 0.3, 0.59, 0.11 ] },
        { "name": "RedMatrix",   "type": "float",     "count": 3,  "values": [ 1.0, 0.0, 0.0 ] },
        { "name": "GreenMatrix", "type": "float",     "count": 3,  "values": [ 0.0, 1.0, 0.0 ] },
        { "name": "BlueMatrix",  "type": "float",     "count": 3,  "values": [ 0.0, 0.0, 1.0 ] },
        { "name": "Offset",      "type": "float",     "count": 3,  "values": [ 0.0, 0.0, 0.0 ] },
        { "name": "ColorScale",  "type": "float",     "count": 3,  "values": [ 1.0, 1.0, 1.0 ] },
        { "name": "Saturation",  "type": "float",     "count": 1,  "values": [ 1.8 ] }
    ]
}"#,
    ),
    (
        "entity_outline",
        r#"{
    "blend": {
        "func": "add",
        "srcrgb": "srcalpha",
        "dstrgb": "1-srcalpha"
    },
    "vertex": "sobel",
    "fragment": "entity_sobel",
    "attributes": [ "Position" ],
    "samplers": [
        { "name": "DiffuseSampler" }
    ],
    "uniforms": [
        { "name": "ProjMat", "type": "matrix4x4", "count": 16, "values": [ 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0 ] },
        { "name": "InSize",  "type": "float",     "count": 2,  "values": [ 1.0, 1.0 ] },
        { "name": "OutSize", "type": "float",     "count": 2,  "values": [ 1.0, 1.0 ] }
    ]
}"#,
    ),
    (
        "spider",
        r#"{
    "blend": {
        "func": "add",
        "srcrgb": "one",
        "dstrgb": "zero"
    },
    "vertex": "rotscale",
    "fragment": "spiderclip",
    "attributes": [ "Position" ],
    "samplers": [
        { "name": "DiffuseSampler" },
        { "name": "BlurSampler" }
    ],
    "uniforms": [
        { "name": "ProjMat",    "type": "matrix4x4", "count": 16, "values": [ 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0 ] },
        { "name": "InSize",     "type": "float",     "count": 2,  "values": [ 1.0, 1.0 ] },
        { "name": "InScale",    "type": "float",     "count": 2,  "values": [ 1.0, 1.0 ] },
        { "name": "InOffset",   "type": "float",     "count": 2,  "values": [ 0.0, 0.0 ] },
        { "name": "InRotation", "type": "float",     "count": 1,  "values": [ 0.0 ] },
        { "name": "Time",       "type": "float",     "count": 1,  "values": [ 0.0 ] },
        { "name": "Scissor",    "type": "float",     "count": 4,  "values": [ 0.0, 0.0, 1.0, 1.0 ] },
        { "name": "Vignette",   "type": "float",     "count": 4,  "values": [ 0.0, 0.0, 1.0, 1.0 ] },
        { "name": "OutSize",    "type": "float",     "count": 2,  "values": [ 1.0, 1.0 ] }
    ]
}"#,
    ),
    (
        "bits",
        r#"{
    "blend": {
        "func": "add",
        "srcrgb": "srcalpha",
        "dstrgb": "1-srcalpha"
    },
    "vertex": "sobel",
    "fragment": "bits",
    "attributes": [ "Position" ],
    "samplers": [
        { "name": "DiffuseSampler" }
    ],
    "uniforms": [
        { "name": "ProjMat",          "type": "matrix4x4", "count": 16, "values": [ 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0 ] },
        { "name": "InSize",           "type": "float",     "count": 2,  "values": [ 1.0, 1.0 ] },
        { "name": "OutSize",          "type": "float",     "count": 2,  "values": [ 1.0, 1.0 ] },
        { "name": "Resolution",       "type": "float",     "count": 1,  "values": [ 4.0 ] },
        { "name": "Saturation",       "type": "float",     "count": 1,  "values": [ 1.5 ] },
        { "name": "MosaicSize",       "type": "float",     "count": 1,  "values": [ 8.0 ] }
    ]
}"#,
    ),
];
