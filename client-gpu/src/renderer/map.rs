// SPDX-License-Identifier: LGPL-3.0-or-later
//! Map item rendering: parchment surfaces, decoration poses, the world
//! border, and the map stage pipelines.

use super::*;

pub(super) const MAP_EDGE: usize = megu_client::world::MAP_SIDE;

pub(super) fn compose_map_pixels(map: &HudMap, assets: Option<&VanillaAtlasExtras>) -> Vec<[u8; 4]> {
    let mut rgba = vec![[213, 187, 135, 255]; MAP_EDGE * MAP_EDGE];
    let background = assets.and_then(VanillaAtlasExtras::map_background);
    for (i, pixel) in rgba.iter_mut().enumerate() {
        if let Some(color) = map.pixels.get(i).filter(|color| color[3] != 0) {
            *pixel = *color;
        } else if let Some(bg) = background {
            let x = (i % MAP_EDGE) * bg.width as usize / MAP_EDGE;
            let y = (i / MAP_EDGE) * bg.height as usize / MAP_EDGE;
            blend_map_pixel(pixel, image_pixel(bg, x, y));
        }
    }
    for icon in &map.icons {
        paint_map_icon(&mut rgba, icon, assets);
    }
    rgba
}

pub(super) fn image_pixel(image: &crate::title_branding::RgbaImage, x: usize, y: usize) -> [u8; 4] {
    let start = (y * image.width as usize + x) * 4;
    image.rgba[start..start + 4]
        .try_into()
        .expect("RGBA image pixel")
}

pub(super) fn blend_map_pixel(dst: &mut [u8; 4], src: [u8; 4]) {
    let alpha = u16::from(src[3]);
    for i in 0..3 {
        dst[i] = ((u16::from(src[i]) * alpha + u16::from(dst[i]) * (255 - alpha)) / 255) as u8;
    }
}

pub(super) fn paint_map_icon(rgba: &mut [[u8; 4]], icon: &HudMapIcon, assets: Option<&VanillaAtlasExtras>) {
    // `HudMapIcon.kind` is the `map_decorations` registry ordinal from the
    // pinned world-facts artifact — the sprite name is data, not a literal.
    let sprite = map_decoration_facts()
        .and_then(|facts| facts.sprite(icon.kind))
        .and_then(|name| assets?.map_decoration(name));
    let cx = f32::from(icon.x) / 2.0 + 64.0;
    let cy = f32::from(icon.z) / 2.0 + 64.0;
    let (sin, cos) = (f32::from(icon.direction & 15) * std::f32::consts::TAU / 16.0).sin_cos();
    // Inverse rotate and nearest-sample an 8×8 marker. Clip at the map
    // edge instead of wrapping (off-map markers sit right on that edge).
    for y in (cy as i32 - 6).max(0)..(cy as i32 + 7).min(MAP_EDGE as i32) {
        for x in (cx as i32 - 6).max(0)..(cx as i32 + 7).min(MAP_EDGE as i32) {
            let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
            let u = (cos * dx + sin * dy + 4.0) / 8.0;
            let v = (-sin * dx + cos * dy + 4.0) / 8.0;
            if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                continue;
            }
            let marker = sprite.map_or_else(
                || fallback_map_icon(icon.kind, (u * 8.0) as i32, (v * 8.0) as i32),
                |image| {
                    image_pixel(
                        image,
                        (u * image.width as f32) as usize,
                        (v * image.height as f32) as usize,
                    )
                },
            );
            blend_map_pixel(&mut rgba[y as usize * MAP_EDGE + x as usize], marker);
        }
    }
}

pub(super) fn fallback_map_icon(kind: i32, x: i32, y: i32) -> [u8; 4] {
    let dx = (x - 3).abs();
    let dy = (y - 3).abs();
    let fill = match kind {
        0 => y <= 5 && dx <= (y / 2).min(2),
        4 | 26 => dx == dy,
        _ => dx + dy <= 3,
    };
    if !fill {
        return [0; 4];
    }
    match kind {
        0 | 6 | 7 => [252, 251, 233, 255],
        2 | 4 | 26 => [171, 33, 24, 255],
        3 | 9 => [22, 72, 159, 255],
        _ => [47, 75, 40, 255],
    }
}

/// One `map_decorations` row of `assets/vanilla_world_facts_1211.json`
/// (`tools/vanilla_world_facts.py` disassembles `MapDecorationTypes.<clinit>`
/// of the pinned client jar). Registry order is the `kind` ordinal that
/// `HudMapIcon.kind` carries.
#[derive(Clone, Debug)]
pub struct MapDecorationFact {
    /// Registry id, e.g. `minecraft:player`.
    pub id: String,
    /// `map/decorations/<sprite>.png` member name, e.g. `player`.
    pub sprite: String,
    /// `MapDecorationType.showOnItemFrame` — the only per-type gate
    /// `MapInstance.render` applies when the caller passes `frame_only`.
    pub show_on_item_frame: bool,
    /// `MapDecorationType.mapColor` packed id (`-1` = none).
    pub map_color: i64,
    /// `MapDecorationType.explorationMapElement`.
    pub exploration_map_element: bool,
    /// `MapDecorationType.trackCount` (the artifact stores it as a bool:
    /// whether the type tracks banner counts at all).
    pub track_count: bool,
}

/// The validated `map_decorations` table, in registry order.
#[derive(Debug)]
pub struct MapDecorationFacts {
    pub(super) rows: Vec<MapDecorationFact>,
}

impl MapDecorationFacts {
    /// Number of registry entries (35 for the 1.21.1 artifact).
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Registry entry at `kind` (`HudMapIcon.kind`), or `None` when the
    /// ordinal is outside the table.
    pub fn get(&self, kind: i32) -> Option<&MapDecorationFact> {
        usize::try_from(kind).ok().and_then(|i| self.rows.get(i))
    }

    /// `map/decorations` sprite name for `kind`, consumed by
    /// [`VanillaAtlasExtras::map_decoration`].
    pub fn sprite(&self, kind: i32) -> Option<&str> {
        self.get(kind).map(|row| row.sprite.as_str())
    }

    /// `MapDecorationType.showOnItemFrame` for `kind`.
    pub fn show_on_item_frame(&self, kind: i32) -> bool {
        self.get(kind).is_some_and(|row| row.show_on_item_frame)
    }

    /// Decoration ordinals `MapInstance.render` emits when the caller's
    /// `frame_only` flag is set (`glg` item frames, `fpc` cartography
    /// preview): every kind whose type has `show_on_item_frame`, in
    /// registry order. Held maps pass `frame_only = false` and draw all.
    pub fn frame_visible_kinds(&self) -> Vec<i32> {
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.show_on_item_frame)
            .map(|(i, _)| i as i32)
            .collect()
    }
}

pub(super) const WORLD_FACTS_ARTIFACT: &str = "vanilla_world_facts_1211.json";

pub(super) const WORLD_FACTS_GENERATOR: &str = "tools/vanilla_world_facts.py";

pub(super) const WORLD_FACTS_FORMAT: u64 = 1;

pub(super) const WORLD_FACTS_EXTRACTOR_VERSION: u64 = 1;

pub(super) const WORLD_FACTS_JAR_SHA1: &str = "30c73b1c5da787909b2f73340419fdf13b9def88";

pub(super) const WORLD_FACTS_MINECRAFT: &str = "1.21.1";

pub(super) const WORLD_FACTS_DECORATIONS: usize = 35;

pub(super) const WORLD_FACTS_JSON_LIMITS: megu_core::json::JsonLimits = megu_core::json::JsonLimits {
    max_depth: 16,
    max_nodes: 100_000,
    max_bytes: 1024 * 1024,
};

pub(super) enum WorldFactsSlot {
    Loaded(&'static MapDecorationFacts),
    // The reason is logged at install time and kept so
    // `map_decoration_facts_unavailable_reason` can name the missing
    // artifact in the load-time health summary.
    Missing(String),
}

pub(super) static WORLD_FACTS_ACTIVE: OnceLock<WorldFactsSlot> = OnceLock::new();

/// Candidate locations for the pinned artifact, mirroring the
/// `kernel_asset_dirs`/`map_color_candidates` search order: the
/// `MEGU_VERSION_DIR` override first, then `assets/` beside the working
/// directory, `../assets`, and the executable's ancestors.
pub(super) fn world_facts_candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(dir) = std::env::var_os(megu_client::cli::VERSION_DIR_ENV) {
        if !dir.is_empty() {
            paths.push(PathBuf::from(dir).join(WORLD_FACTS_ARTIFACT));
        }
    }
    let mut dirs = vec![PathBuf::from("assets"), PathBuf::from("../assets")];
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(6) {
            dirs.push(ancestor.join("assets"));
        }
    }
    for dir in dirs {
        paths.push(dir.join(WORLD_FACTS_ARTIFACT));
    }
    paths
}

pub(super) fn install_world_facts() -> &'static WorldFactsSlot {
    WORLD_FACTS_ACTIVE.get_or_init(|| {
        let mut searched = Vec::new();
        for candidate in world_facts_candidates() {
            searched.push(candidate.display().to_string());
            if !candidate.is_file() {
                continue;
            }
            return match MapDecorationFacts::load(&candidate) {
                Ok(facts) => WorldFactsSlot::Loaded(Box::leak(Box::new(facts))),
                Err(error) => {
                    let reason = format!("{}: {error}", candidate.display());
                    eprintln!("megu-client-gpu: map decorations: {reason}");
                    WorldFactsSlot::Missing(reason)
                }
            };
        }
        let reason = format!(
            "{WORLD_FACTS_ARTIFACT} not found (searched {}); map decorations fall \
             back to procedural markers",
            searched.join(", ")
        );
        eprintln!("megu-client-gpu: map decorations: {reason}");
        WorldFactsSlot::Missing(reason)
    })
}

/// Process-wide `map_decorations` facts, or `None` (already logged) when the
/// artifact is absent or fails provenance — callers degrade to
/// [`fallback_map_icon`], never to a silent different table.
pub fn map_decoration_facts() -> Option<&'static MapDecorationFacts> {
    match install_world_facts() {
        WorldFactsSlot::Loaded(facts) => Some(facts),
        WorldFactsSlot::Missing(_) => None,
    }
}

/// Why the map-decoration facts are unavailable, once the artifact has been
/// probed — the diagnostic contract `world_facts::unavailable_reason` keeps
/// for the world-facts artifact. `Some` means held maps, item frames and
/// explorer maps render procedural marker icons instead of the jar's
/// `map/decorations` sprites.
pub fn map_decoration_facts_unavailable_reason() -> Option<&'static str> {
    match install_world_facts() {
        WorldFactsSlot::Missing(reason) => Some(reason.as_str()),
        WorldFactsSlot::Loaded(_) => None,
    }
}

impl MapDecorationFacts {
    fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        Self::parse(&text)
    }

    pub(in crate::renderer) fn parse(text: &str) -> Result<Self, String> {
        use megu_core::json::JsonValue;
        let root = megu_core::json::parse_json_with_limits(text, WORLD_FACTS_JSON_LIMITS, true)
            .map_err(|error| format!("not valid JSON: {error}"))?;
        let number = |key: &str| -> Result<u64, String> {
            root.get(key)
                .and_then(JsonValue::as_u64)
                .ok_or_else(|| format!("{key} is missing or not an integer"))
        };
        if number("format")? != WORLD_FACTS_FORMAT {
            return Err("format is not supported".into());
        }
        if !(WORLD_FACTS_EXTRACTOR_VERSION..=4).contains(&number("extractor_version")?) {
            return Err("extractor_version is not supported".into());
        }
        let generated_by = root
            .get("generated_by")
            .and_then(JsonValue::as_str)
            .ok_or("generated_by is missing")?;
        if generated_by != WORLD_FACTS_GENERATOR {
            return Err(format!(
                "artifact was generated by {generated_by:?}, expected {WORLD_FACTS_GENERATOR:?}"
            ));
        }
        let jar_sha1 = root
            .get("jar_sha1")
            .and_then(JsonValue::as_str)
            .ok_or("jar_sha1 is missing")?;
        if jar_sha1 != WORLD_FACTS_JAR_SHA1 {
            return Err(format!(
                "artifact was derived from jar {jar_sha1}, this renderer reads \
                 {WORLD_FACTS_JAR_SHA1}"
            ));
        }
        let minecraft = root
            .get("minecraft")
            .and_then(JsonValue::as_str)
            .ok_or("minecraft is missing")?;
        if minecraft != WORLD_FACTS_MINECRAFT {
            return Err(format!("artifact is for {minecraft:?}, expected 1.21.1"));
        }
        let decorations = root
            .get("map_decorations")
            .and_then(JsonValue::as_array)
            .ok_or("map_decorations is not an array")?;
        if decorations.len() != WORLD_FACTS_DECORATIONS {
            return Err(format!(
                "map_decorations has {} entries, expected {WORLD_FACTS_DECORATIONS}",
                decorations.len()
            ));
        }
        let mut rows = Vec::with_capacity(decorations.len());
        let mut sprites = std::collections::HashSet::new();
        for (index, entry) in decorations.iter().enumerate() {
            let text = |key: &str| -> Result<String, String> {
                entry
                    .get(key)
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| format!("map_decorations[{index}].{key} is missing"))
            };
            let id = text("id")?;
            let sprite = text("sprite")?;
            if !sprites.insert(sprite.clone()) {
                return Err(format!(
                    "map_decorations[{index}] duplicates sprite {sprite:?}"
                ));
            }
            rows.push(MapDecorationFact {
                id,
                sprite,
                show_on_item_frame: entry
                    .get("show_on_item_frame")
                    .and_then(JsonValue::as_bool)
                    .ok_or_else(|| {
                        format!("map_decorations[{index}].show_on_item_frame is missing")
                    })?,
                map_color: entry
                    .get("map_color")
                    .and_then(JsonValue::as_i64)
                    .ok_or_else(|| format!("map_decorations[{index}].map_color is missing"))?,
                exploration_map_element: entry
                    .get("exploration_map_element")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false),
                track_count: entry
                    .get("track_count")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false),
            });
        }
        Ok(Self { rows })
    }
}

/// Map pixel grid edge shared by `MapItemSavedData` and the map texture.
pub const MAP_SURFACE_EDGE: f32 = 128.0;

/// `MapInstance.render` emits the map surface at `z = -0.01`.
pub const MAP_SURFACE_Z: f32 = -0.01;

/// `MapInstance.render` decoration quad depth step:
/// `rendered_index as f32 * -0.001`.
pub const MAP_DECORATION_Z_STEP: f32 = -0.001;

/// `ItemInHandRenderer.renderMap` scales the map item model by `0.38`,
/// recentres by `(-0.5, -0.5, 0)`, then maps one map pixel to
/// `1/128 = 0.0078125` world units.
pub const HELD_MAP_ITEM_SCALE: f32 = 0.38;

pub const HELD_MAP_PIXEL_SCALE: f32 = 0.0078125;

/// Parchment quad bounds in map-pixel units: vanilla draws the quad on the
/// inclusive `[-7, 135]` square so the 128×128 canvas sits inset inside it.
pub const HELD_MAP_PARCHMENT_MIN: f32 = -7.0;

pub const HELD_MAP_PARCHMENT_MAX: f32 = 135.0;

/// Parchment quad `(x, y, z, u, v)` emission order from
/// `ItemInHandRenderer.renderMap` (`gev` offsets 117–260).
pub const HELD_MAP_PARCHMENT_VERTS: [(f32, f32, f32, f32, f32); 4] = [
    (-7.0, 135.0, 0.0, 0.0, 1.0),
    (135.0, 135.0, 0.0, 1.0, 1.0),
    (135.0, -7.0, 0.0, 1.0, 0.0),
    (-7.0, -7.0, 0.0, 0.0, 0.0),
];

/// `MapInstance.render` map-surface quad `(x, y, u, v)` emission order at
/// `z = MAP_SURFACE_Z` (`fic$a` offsets 46–185).
pub const MAP_SURFACE_VERTS: [(f32, f32, f32, f32); 4] = [
    (0.0, 128.0, 0.0, 1.0),
    (128.0, 128.0, 1.0, 1.0),
    (128.0, 0.0, 1.0, 0.0),
    (0.0, 0.0, 0.0, 0.0),
];

/// `MapInstance.render` decoration sprite-quad template `(x, y)`:
/// `(-1,1)`, `(1,1)`, `(1,-1)`, `(-1,-1)` with the decoration texture's UV
/// rect, every vertex at [`map_decoration_depth`].
pub const MAP_DECORATION_QUAD_XY: [(f32, f32); 4] =
    [(-1.0, 1.0), (1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)];

/// Glow item frames force `LightTexture.FULL_BRIGHT`-class map light
/// (`glg` offset 388: `15728850`); every other frame passes packed light.
pub const ITEM_FRAME_GLOW_MAP_LIGHT: i32 = 15_728_850;

/// Cartography previews and GUI map blits use fullbright `15728880`
/// (`fpc` offset 371, `fic.a` call sites).
pub const MAP_GUI_FULLBRIGHT_LIGHT: i32 = 15_728_880;

/// One `PoseStack` operation in vanilla call order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MapPoseOp {
    /// `mulPose(Axis.XP.rotationDegrees(degrees))`.
    RotateX(f32),
    /// `mulPose(Axis.YP.rotationDegrees(degrees))`.
    RotateY(f32),
    /// `mulPose(Axis.ZP.rotationDegrees(degrees))`.
    RotateZ(f32),
    Translate(f32, f32, f32),
    Scale(f32, f32, f32),
    PushPose,
    PopPose,
}

/// Depth of decoration quad `rendered_index` below the decoration plane:
/// `rendered_index as f32 * MAP_DECORATION_Z_STEP`. Only decorations that
/// pass the `frame_only`/`renderOnFrame` gate consume an index — filtered
/// decorations do not advance the layering counter (`fic$a` offset 237
/// skips the `iinc`).
pub fn map_decoration_depth(rendered_index: u32) -> f32 {
    rendered_index as f32 * MAP_DECORATION_Z_STEP
}

/// `MapInstance.render` per-decoration pose (`fic$a.a` offsets 240–317):
/// push → translate `(x/2+64, y/2+64, -0.02)` → ZP `rot * 360 / 16`
/// (= `rot * 22.5°`; the `& 15` mirrors the `MapDecoration` record's
/// 4-bit rotation invariant) → scale `(4,4,3)` → translate
/// `(-0.125, 0.125, 0)` → emit the sprite quad (`MAP_DECORATION_QUAD_XY` +
/// sprite UVs) at [`map_decoration_depth`] → pop. `x`/`y` are the
/// `MapDecoration` bytes (`HudMapIcon.x`/`z`); `rot` is
/// `HudMapIcon.direction`. The depth is a vertex attribute, not a pose
/// op, so it is queried separately.
pub fn map_decoration_pose(x: i8, y: i8, rot: u8) -> [MapPoseOp; 6] {
    [
        MapPoseOp::PushPose,
        MapPoseOp::Translate(f32::from(x) / 2.0 + 64.0, f32::from(y) / 2.0 + 64.0, -0.02),
        MapPoseOp::RotateZ(f32::from(rot & 15) * 22.5),
        MapPoseOp::Scale(4.0, 4.0, 3.0),
        MapPoseOp::Translate(-0.125, 0.125, 0.0),
        MapPoseOp::PopPose,
    ]
}

/// `ItemInHandRenderer.renderMap` fixed pose (`gev.a(fbi,gez,int,cuq)`
/// offsets 0–56): YP 180°, ZP 180°, item scale `0.38`, centre
/// `(-0.5,-0.5,0)`, then map-pixel scale `1/128`.
pub fn held_map_item_pose() -> [MapPoseOp; 5] {
    [
        MapPoseOp::RotateY(180.0),
        MapPoseOp::RotateZ(180.0),
        MapPoseOp::Scale(
            HELD_MAP_ITEM_SCALE,
            HELD_MAP_ITEM_SCALE,
            HELD_MAP_ITEM_SCALE,
        ),
        MapPoseOp::Translate(-0.5, -0.5, 0.0),
        MapPoseOp::Scale(
            HELD_MAP_PIXEL_SCALE,
            HELD_MAP_PIXEL_SCALE,
            HELD_MAP_PIXEL_SCALE,
        ),
    ]
}

/// `ItemInHandRenderer.calculateMapTilt` (`gev.a(F)F` offsets 0–38):
/// `clamp(1.1 - progress / 45, 0, 1)` fed through `-cos(f * π) / 2 + 0.5`.
pub fn held_map_tilt(progress: f32) -> f32 {
    let f = (1.0 - progress / 45.0 + 0.1).clamp(0.0, 1.0);
    0.5 - 0.5 * (f * std::f32::consts::PI).cos()
}

/// `ItemInHandRenderer.renderOneHandedMap`
/// (`gev.a(fbi,gez,int,float,btg,float,cuq)` offsets 0–228): the
/// map-pose half of the sequence — `translate(sign*0.125, -0.125, 0)`, an
/// optional `renderPlayerArm` sub-draw (push → ZP `sign*10°` → arm model →
/// pop, omitted here because arm geometry belongs to the viewmodel pass and
/// never touches the map pose), then the map quad transform ending in
/// [`held_map_item_pose`]. `sign` is `+1` for the right hand, `-1` for the
/// left.
pub fn one_handed_map_pose(
    arm_right: bool,
    equipped_progress: f32,
    swing_progress: f32,
) -> Vec<MapPoseOp> {
    let sign = if arm_right { 1.0 } else { -1.0 };
    let mut ops = Vec::with_capacity(16);
    ops.push(MapPoseOp::Translate(sign * 0.125, -0.125, 0.0));
    ops.push(MapPoseOp::PushPose);
    ops.push(MapPoseOp::Translate(
        sign * 0.51,
        -0.08 + equipped_progress * -1.2,
        -0.75,
    ));
    let g = swing_progress.sqrt();
    let h = (g * std::f32::consts::PI).sin();
    let i = -0.5 * h;
    let j = 0.4 * (g * std::f32::consts::TAU).sin();
    let k = -0.3 * (swing_progress * std::f32::consts::PI).sin();
    ops.push(MapPoseOp::Translate(sign * i, j - 0.3 * h, k));
    ops.push(MapPoseOp::RotateX(h * -45.0));
    ops.push(MapPoseOp::RotateY(sign * h * -30.0));
    ops.extend(held_map_item_pose());
    ops.push(MapPoseOp::PopPose);
    ops
}

/// `ItemInHandRenderer.renderTwoHandedMap`
/// (`gev.a(fbi,gez,int,float,float,float)` offsets 0–191): both
/// `renderMapHand` arm sub-renders inside one push/pop + YP 90° (omitted —
/// arm geometry belongs to the viewmodel pass and never touches the map
/// pose) sit between the tilt rotation and the final `scale(2,2,2)` +
/// [`held_map_item_pose`].
///
/// Argument roles follow the bytecode locals: `tilt_progress` feeds
/// [`held_map_tilt`], `bob_progress` scales the `-1.2` dip term, and
/// `swing_progress` feeds the `sqrt`/`sin` envelope (`fload 4/5/6`).
pub fn two_handed_map_pose(
    tilt_progress: f32,
    bob_progress: f32,
    swing_progress: f32,
) -> Vec<MapPoseOp> {
    let g = swing_progress.sqrt();
    let f8 = -0.2 * (swing_progress * std::f32::consts::PI).sin();
    let f9 = -0.4 * (g * std::f32::consts::PI).sin();
    let tilt = held_map_tilt(tilt_progress);
    let mut ops = vec![
        MapPoseOp::Translate(0.0, -f8 / 2.0, f9),
        MapPoseOp::Translate(0.0, 0.04 + bob_progress * -1.2 + tilt * -0.5, -0.72),
        MapPoseOp::RotateX(tilt * -85.0),
    ];
    let f11 = (g * std::f32::consts::PI).sin();
    ops.push(MapPoseOp::RotateX(f11 * 20.0));
    ops.push(MapPoseOp::Scale(2.0, 2.0, 2.0));
    ops.extend(held_map_item_pose());
    ops
}

/// `ItemFrameRenderer.render` map-branch pose ops (`glg.a` offsets
/// 248–419), starting after the entity-level orientation (negated render
/// offset + XP `xRot` + YP `180 - yRot`, owned by the entity renderer):
/// `translate(0, 0, if entity_invisible {0.5} else {0.4375})`, then ZP
/// `yaw * 360 / 8` (= `yaw * 45°`) where `yaw = holds_map ?
/// (rotation % 4) * 2 : rotation` snaps map frames to the four
/// map-legal facings. When the frame holds a map (`holds_map`, the
/// `eqr` map-item check at offset 274), the map canvas continues with ZP
/// 180°, scale `1/128`, `translate(-64,-64,0)`, `translate(0,0,-1)` — the
/// map render itself is emitted by the caller with
/// [`ITEM_FRAME_GLOW_MAP_LIGHT`] or packed light.
pub fn item_frame_map_pose(
    entity_invisible: bool,
    rotation: i32,
    holds_map: bool,
) -> Vec<MapPoseOp> {
    let yaw = if holds_map {
        (rotation % 4) * 2
    } else {
        rotation
    };
    let mut ops = vec![
        MapPoseOp::Translate(0.0, 0.0, if entity_invisible { 0.5 } else { 0.4375 }),
        MapPoseOp::RotateZ(yaw as f32 * 45.0),
    ];
    if holds_map {
        ops.push(MapPoseOp::RotateZ(180.0));
        ops.push(MapPoseOp::Scale(
            HELD_MAP_PIXEL_SCALE,
            HELD_MAP_PIXEL_SCALE,
            HELD_MAP_PIXEL_SCALE,
        ));
        ops.push(MapPoseOp::Translate(-64.0, -64.0, 0.0));
        ops.push(MapPoseOp::Translate(0.0, 0.0, -1.0));
    }
    ops
}

/// `ItemFrameRenderer` map light (`glg.a` offsets 388–397 + helper at
/// 280–289): glow item frames force `15728850`, everything else keeps the
/// packed entity light.
pub fn item_frame_map_light(glow_item_frame: bool, packed_light: i32) -> i32 {
    if glow_item_frame {
        ITEM_FRAME_GLOW_MAP_LIGHT
    } else {
        packed_light
    }
}

/// Label-caption z offset under the decoration plane (`fic$a.a` offset
/// 665: `-0.025`).
pub const MAP_DECORATION_LABEL_Z: f32 = -0.025;

/// Extra lift applied to the caption text itself (`fic$a.a` offset 683:
/// `translate(0,0,-0.1)` after the uniform scale).
pub const MAP_DECORATION_LABEL_TEXT_LIFT: f32 = -0.1;

/// Caption scale ceiling: `ayo.a(FFF)` is `Mth.clamp`, so
/// `scale = clamp(25 / text_width, 0, 6/9)` (`fic$a.a` offsets 597–618).
pub const MAP_DECORATION_LABEL_SCALE_MAX: f32 = 6.0 / 9.0;

/// `MapInstance.render` caption scale (`fic$a.a` offsets 597–618):
/// `Mth.clamp(25.0 / text_width, 0.0, 6.0/9.0)` where `text_width` is
/// `Font.width(label)` (`fhx.a(Lxe;)I` at offset 593).
pub fn map_decoration_label_scale(text_width: f32) -> f32 {
    (25.0 / text_width).clamp(0.0, MAP_DECORATION_LABEL_SCALE_MAX)
}

/// `MapInstance.render` label-caption pose ops (`fic$a.a` offsets
/// 623–717), emitted only when `MapDecoration.label` (`eqn.g()`) is
/// present — after the sprite quad's pop, before the loop's `iinc`:
/// push → translate `(x/2+64 - text_width*scale/2, y/2+64 + 4,
/// -0.025)` → scale `(scale, scale, 1)` → translate `(0,0,-0.1)` → the
/// `Font.drawInBatch` call itself (component at `(0,0)`, color `-1`,
/// `DisplayMode.NORMAL`, packed light, background `0x80000000`) → pop.
/// The draw is not a pose op; apply [`map_decoration_label_scale`] for
/// `scale` and emit text between the last translate and the pop.
pub fn map_decoration_label_pose(x: i8, y: i8, text_width: f32) -> Vec<MapPoseOp> {
    let scale = map_decoration_label_scale(text_width);
    vec![
        MapPoseOp::PushPose,
        MapPoseOp::Translate(
            f32::from(x) / 2.0 + 64.0 - text_width * scale / 2.0,
            f32::from(y) / 2.0 + 64.0 + 4.0,
            MAP_DECORATION_LABEL_Z,
        ),
        MapPoseOp::Scale(scale, scale, 1.0),
        MapPoseOp::Translate(0.0, 0.0, MAP_DECORATION_LABEL_TEXT_LIFT),
        MapPoseOp::PopPose,
    ]
}

/// `MapInstance.render`'s decoration gate (`fic$a.a` offset 225): a
/// decoration emits when `!frame_only || decoration.renderOnFrame()`.
/// `frame_only` is the caller's boolean — `false` for held maps (`gev`
/// offset 642), `true` for item frames (`glg` offset 416) and the
/// cartography preview (`fpc` offset 62). `render_on_frame` is
/// `MapDecorationType.showOnItemFrame` from the world-facts artifact.
pub fn map_decoration_renders(frame_only: bool, render_on_frame: bool) -> bool {
    !frame_only || render_on_frame
}

/// CPU vertex for the live map pass: stage-space position, map UV and a
/// linear light tint (`rgb`) with alpha kept at `1.0` — the pass multiplies
/// the sampled texel by `color`, so callers fold packed light / viewmodel
/// light into `color.rgb`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct MapStageVertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    pub color: [f32; 4],
}

/// `mat4x4` MVP + padding to the 128-byte uniform block the WGSL declares.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(super) struct MapStageUniforms {
    pub(super) mvp: [[f32; 4]; 4],
    pub(super) _pad: [[f32; 4]; 3],
}

pub(super) const MAP_STAGE_WGSL: &str = r#"
struct MapStageUniforms {
    mvp: mat4x4<f32>,
    pad0: vec4<f32>,
    pad1: vec4<f32>,
    pad2: vec4<f32>,
};
struct MapVertex {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
};
struct MapOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};
@group(0) @binding(0) var<uniform> u: MapStageUniforms;
@group(1) @binding(0) var map_tex: texture_2d<f32>;
@group(1) @binding(1) var map_samp: sampler;
@vertex fn vs_main(in: MapVertex) -> MapOut {
    var o: MapOut;
    o.pos = u.mvp * vec4<f32>(in.position, 1.0);
    o.uv = in.uv;
    o.color = in.color;
    return o;
}
@fragment fn fs_main(in: MapOut) -> @location(0) vec4<f32> {
    let s = textureSample(map_tex, map_samp, in.uv) * in.color;
    if s.a < 0.1 {
        discard;
    }
    return s;
}
"#;

pub(super) const MAP_STAGE_VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<MapStageVertex>() as wgpu::BufferAddress,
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

const MAP_STAGE_UNIFORM_STRIDE: u64 = 256;

/// GPU state for [`MAP_STAGE_WGSL`]: one grow-only vertex buffer packed
/// sequentially across all stages in a pass, one dynamic-offset uniform buffer
/// (256 B per stage), and a `{texture, sampler}` group per staged batch.
pub(super) struct MapStageGpu {
    /// One pipeline per color-target format seen so far — the composed
    /// world pass renders into `target_format` on the surface path but
    /// `OFFSCREEN_FORMAT` when a post stage owns the frame.
    pub(super) pipelines: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
    pub(super) pipeline_layout: wgpu::PipelineLayout,
    pub(super) module: wgpu::ShaderModule,
    pub(super) uniform_layout: wgpu::BindGroupLayout,
    pub(super) uniform: wgpu::Buffer,
    pub(super) uniform_bg: wgpu::BindGroup,
    pub(super) uniform_capacity: usize,
    pub(super) tex_layout: wgpu::BindGroupLayout,
    pub(super) sampler: wgpu::Sampler,
    /// `Repeat`-addressed twin of `sampler`, for stages whose sheet tiles.
    pub(super) tile_sampler: wgpu::Sampler,
    pub(super) vertices: wgpu::Buffer,
    pub(super) vertex_capacity: usize,
    /// Negotiated driver pipeline cache — cloned handle so lazily built
    /// pipelines in [`Self::pipeline_for`] share it.
    pub(super) pipeline_cache: Option<wgpu::PipelineCache>,
}

impl MapStageGpu {
    pub(in crate::renderer) fn new(device: &wgpu::Device, pipeline_cache: Option<&wgpu::PipelineCache>) -> Self {
        let uniform_size = std::num::NonZeroU64::new(std::mem::size_of::<MapStageUniforms>() as u64);
        let uniform_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("map-stage-uniform-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: uniform_size,
                },
                count: None,
            }],
        });
        let tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("map-stage-tex-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("map-stage-pipeline-layout"),
            bind_group_layouts: &[Some(&uniform_layout), Some(&tex_layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("map-stage"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(MAP_STAGE_WGSL)),
        });
        let uniform_capacity = 8usize;
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("map-stage-uniform"),
            size: MAP_STAGE_UNIFORM_STRIDE * uniform_capacity as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let uniform_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("map-stage-uniform-bg"),
            layout: &uniform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &uniform,
                    offset: 0,
                    size: uniform_size,
                }),
            }],
        });
        let sampler = device.create_sampler(&linear_color_sampler(wgpu::AddressMode::ClampToEdge));
        // Tiling counterpart, used by stages whose sheet repeats past 0..1 —
        // the world-border forcefield's diagonal stripes scroll across a wall
        // many screens wide, so `ClampToEdge` would smear the last texel row
        // instead of continuing the pattern.
        let tile_sampler = device.create_sampler(&linear_color_sampler(wgpu::AddressMode::Repeat));
        let vertices = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("map-stage-vertices"),
            size: 4096,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            pipelines: Vec::new(),
            pipeline_layout,
            module,
            uniform_layout,
            uniform,
            uniform_bg,
            uniform_capacity,
            tex_layout,
            sampler,
            tile_sampler,
            vertices,
            vertex_capacity: 4096 / std::mem::size_of::<MapStageVertex>(),
            pipeline_cache: pipeline_cache.cloned(),
        }
    }

    /// Pipeline for `format`, compiled on first use (at most one extra
    /// compile when the frame alternates surface/offscreen targets).
    fn pipeline_for(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
    ) -> wgpu::RenderPipeline {
        if let Some((_, pipeline)) = self.pipelines.iter().find(|(f, _)| *f == format) {
            return pipeline.clone();
        }
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("map-stage"),
            layout: Some(&self.pipeline_layout),
            vertex: wgpu::VertexState {
                module: &self.module,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[Some(MAP_STAGE_VERTEX_LAYOUT)],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..wgpu::PrimitiveState::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &self.module,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    // Paper is opaque; decorations already carry their
                    // own alpha in the composed map texture.
                    blend: Some(ALPHA_BLEND),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: self.pipeline_cache.as_ref(),
        });
        self.pipelines.push((format, pipeline.clone()));
        pipeline
    }

    /// Pre-pass preparation for [`Self::record_stages`]: compile/cache the
    /// pipeline for `target_format` and grow the vertex buffer to the
    /// largest staged batch. Runs while `&mut self` is still available —
    /// an open `RenderPass` only holds shared borrows of the renderer.
    pub(in crate::renderer) fn prepare_stages(
        &mut self,
        device: &wgpu::Device,
        target_format: wgpu::TextureFormat,
        stages: &[LiveMapStage],
    ) {
        if stages.is_empty() {
            return;
        }
        self.pipeline_for(device, target_format);
        let needed_bytes: usize = stages
            .iter()
            .map(|stage| stage.vertices.len() * std::mem::size_of::<MapStageVertex>())
            .sum();
        if needed_bytes as u64 > self.vertices.size() {
            let capacity = needed_bytes.next_power_of_two().max(4096);
            self.vertices = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("map-stage-vertices"),
                size: capacity as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.vertex_capacity = capacity / std::mem::size_of::<MapStageVertex>();
        }
        if stages.len() > self.uniform_capacity {
            let new_cap = stages.len().next_power_of_two();
            let uniform_size = std::num::NonZeroU64::new(std::mem::size_of::<MapStageUniforms>() as u64);
            self.uniform = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("map-stage-uniform"),
                size: MAP_STAGE_UNIFORM_STRIDE * new_cap as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.uniform_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("map-stage-uniform-bg"),
                layout: &self.uniform_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.uniform,
                        offset: 0,
                        size: uniform_size,
                    }),
                }],
            });
            self.uniform_capacity = new_cap;
        }
    }

    /// Record every staged batch into an already-open `pass` (the
    /// composed world pass or a viewmodel-space pass). Each stage gets its own
    /// non-overlapping vertex range and dynamic uniform slot so multiple
    /// batches in one submission never overwrite one another on the queue.
    pub(in crate::renderer) fn record_stages(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::RenderPass<'_>,
        stages: &[LiveMapStage],
        proj: &Mat4,
        target_format: wgpu::TextureFormat,
    ) {
        if stages.is_empty() {
            return;
        }
        let pipeline = self
            .pipelines
            .iter()
            .find(|(format, _)| *format == target_format)
            .map(|(_, pipeline)| pipeline.clone())
            .expect("map-stage pipeline prepared before the pass");
        pass.set_pipeline(&pipeline);
        let mut vert_offset: u64 = 0;
        for (stage_idx, stage) in stages.iter().enumerate() {
            if stage.vertices.is_empty() {
                continue;
            }
            let bytes = bytemuck::cast_slice(&stage.vertices);
            let byte_len = bytes.len() as u64;
            assert!(
                vert_offset + byte_len <= self.vertices.size(),
                "map-stage vertex capacity prepared before the pass"
            );
            queue.write_buffer(&self.vertices, vert_offset, bytes);
            let mvp = mat4_mul(proj, &stage.model);
            let uniforms = MapStageUniforms {
                mvp,
                _pad: [[0.0; 4]; 3],
            };
            let uniform_offset = stage_idx as u64 * MAP_STAGE_UNIFORM_STRIDE;
            queue.write_buffer(&self.uniform, uniform_offset, bytemuck::bytes_of(&uniforms));
            pass.set_bind_group(0, &self.uniform_bg, &[uniform_offset as u32]);
            let tex_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("map-stage-tex-bg"),
                layout: &self.tex_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&stage.view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(if stage.tile {
                            &self.tile_sampler
                        } else {
                            &self.sampler
                        }),
                    },
                ],
            });
            pass.set_bind_group(1, &tex_bg, &[]);
            pass.set_vertex_buffer(0, self.vertices.slice(vert_offset..vert_offset + byte_len));
            pass.draw(0..stage.vertices.len() as u32, 0..1);
            vert_offset += byte_len;
        }
    }
}

/// One staged live-map batch drained by the next world or viewmodel pass:
/// CPU quad soup in map-local space, the stage->world/viewmodel model
/// matrix the pass's projection multiplies, and the composed map texture
/// view to sample.
pub(super) struct LiveMapStage {
    pub(super) vertices: Vec<MapStageVertex>,
    /// `parent * map_pose_matrix(pose_ops)` — maps stage-local map
    /// coordinates into the pass's pre-projection space.
    pub(super) model: Mat4,
    pub(super) view: wgpu::TextureView,
    /// `true` drains inside `encode_viewmodels` against the dedicated
    /// viewmodel depth; `false` drains in the composed world pass.
    pub(super) viewmodel_space: bool,
    /// `true` samples through the `Repeat`-addressed sampler, so the sheet
    /// tiles past `0..1` instead of clamping (world-border forcefield walls).
    pub(super) tile: bool,
}

/// Vanilla `WorldBorder` bounds resolved for the wall lane: a square centred on
/// `(center_x, center_z)` with a *half* extent, spanning the dimension's build
/// height.
///
/// The fields stay `f64` because vanilla's `WorldBorder` does: a 60M-block
/// border is `3.0e7`, where an `f32` step is already two blocks, so the
/// subtraction `center - half` that produces the wall plane has to happen in
/// double precision and only the camera-relative corner offsets are narrowed to
/// `f32` for the vertex stream.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldBorderBounds {
    pub center_x: f64,
    pub center_z: f64,
    /// Vanilla `WorldBorder.getSize() / 2`.
    pub half_extent: f64,
    pub min_y: f64,
    pub max_y: f64,
}

impl WorldBorderBounds {
    /// `WorldBorder.getMinX()`.
    pub fn min_x(&self) -> f64 {
        self.center_x - self.half_extent
    }

    /// `WorldBorder.getMaxX()`.
    pub fn max_x(&self) -> f64 {
        self.center_x + self.half_extent
    }

    /// `WorldBorder.getMinZ()`.
    pub fn min_z(&self) -> f64 {
        self.center_z - self.half_extent
    }

    /// `WorldBorder.getMaxZ()`.
    pub fn max_z(&self) -> f64 {
        self.center_z + self.half_extent
    }

    /// `true` when the bounds are drawable at all: finite, a non-zero extent
    /// and a positive height. A degenerate border draws nothing rather than a
    /// zero-area sheet.
    pub fn is_drawable(&self) -> bool {
        [
            self.center_x,
            self.center_z,
            self.half_extent,
            self.min_y,
            self.max_y,
        ]
        .iter()
        .all(|value| value.is_finite())
            && self.half_extent > 0.0
            && self.max_y > self.min_y
    }
}

/// One texture-tiled world-border wall quad.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldBorderQuad {
    /// Corners **relative to the camera** (vanilla renders the border
    /// camera-relative too; `set_world_border` puts the eye transform back into
    /// the draw's model matrix), ordered counter-clockwise seen from inside the
    /// border. The lane does not cull, so the walls read from either side.
    pub corners: [[f32; 3]; 4],
    pub uvs: [[f32; 2]; 4],
    /// Vanilla's per-status tint with the distance fade folded into alpha.
    pub color: [f32; 4],
    /// Perpendicular camera distance to this wall's plane, in blocks.
    pub distance: f32,
}

/// `LevelRenderer.renderWorldBorder` tints the wall by
/// `WorldBorder.getStatus()`: green while growing, red while shrinking and blue
/// while stationary.
pub const WORLD_BORDER_GROWING_RGB: [f32; 3] = [0.0, 1.0, 0.0];

pub const WORLD_BORDER_SHRINKING_RGB: [f32; 3] = [1.0, 0.0, 0.0];

pub const WORLD_BORDER_STATIONARY_RGB: [f32; 3] = [0.0, 0.0, 1.0];

/// Period of the forcefield scroll, in milliseconds — vanilla advances the
/// texture offset from `Util.getMillis() % 3000`.
///
/// The period, the fade exponent and the per-status colours below are the
/// vanilla `LevelRenderer.renderWorldBorder` values, each pinned as one named
/// constant so a future jar re-read moves a single line instead of scattering
/// literals through the wall builder.
pub const VANILLA_BORDER_SCROLL_PERIOD_MS: u64 = 3000;

/// Texture scroll offset for one frame, in block (= tile) units.
pub fn forcefield_scroll(now_ms: u64) -> f32 {
    ((now_ms % VANILLA_BORDER_SCROLL_PERIOD_MS) as f32) / (VANILLA_BORDER_SCROLL_PERIOD_MS as f32)
}

/// Block span the wall's horizontal UV wraps over. The forcefield sheet tiles
/// once per block, so any whole number of blocks is visually identical to the
/// unwrapped coordinate while keeping the UV inside `f32` precision.
pub const WORLD_BORDER_UV_WRAP_BLOCKS: f32 = 64.0;

/// Distance fade: `clamp(1 - (d / margin)^4, 0, 1)`.
///
/// Vanilla fades the wall with the fourth power of the distance to the
/// render-distance margin, so it is fully opaque at the plane and reaches `0`
/// exactly at the margin — the same point the cull test drops it, which is why
/// a wall can never pop out while still visible.
pub fn world_border_wall_alpha(distance: f32, margin_blocks: f32) -> f32 {
    if !distance.is_finite() || !margin_blocks.is_finite() || margin_blocks <= 0.0 {
        return 0.0;
    }
    let ratio = (distance / margin_blocks).clamp(0.0, 1.0);
    (1.0 - ratio.powi(4)).clamp(0.0, 1.0)
}

/// Margin the wall lane culls and fades over: vanilla's
/// `renderDistance * 16` blocks, floored at one chunk so a zero render distance
/// still draws the wall the player is standing against.
pub fn world_border_margin_blocks(render_distance_chunks: u32) -> f32 {
    (render_distance_chunks.max(1) as f32) * 16.0
}

/// Build the four `renderWorldBorder` walls that pass the margin cull.
///
/// Each wall is one textured quad spanning its full border edge and the
/// dimension's build height, with UVs in block units (the lane samples through
/// a `Repeat` sampler, so the forcefield tiles across the whole wall) offset by
/// `scroll` for vanilla's diagonal-stripe scroll. A wall whose perpendicular
/// distance from `camera` exceeds `margin_blocks` is dropped, so a camera in the
/// middle of a 60M-block border stages nothing.
pub fn world_border_walls(
    bounds: &WorldBorderBounds,
    tint: [f32; 3],
    camera: [f64; 3],
    margin_blocks: f32,
    scroll: f32,
) -> Vec<WorldBorderQuad> {
    if !bounds.is_drawable()
        || !camera.iter().all(|value| value.is_finite())
        || !tint.iter().all(|value| value.is_finite())
        || !scroll.is_finite()
    {
        return Vec::new();
    }
    let (min_x, max_x) = (bounds.min_x(), bounds.max_x());
    let (min_z, max_z) = (bounds.min_z(), bounds.max_z());
    let (min_y, max_y) = (bounds.min_y, bounds.max_y);
    // (wall plane coordinate, the wall runs along z?, camera distance).
    let mut walls = Vec::with_capacity(4);
    // Distance from camera to each wall segment (clamped to the wall's
    // perpendicular span so a camera far outside the border culls all 4 walls).
    let clamped_x = camera[0].clamp(min_x, max_x);
    let clamped_z = camera[2].clamp(min_z, max_z);
    let seg_dist = |dx: f64, dz: f64| dx.hypot(dz) as f32;
    let candidates = [
        (min_x, true, seg_dist(camera[0] - min_x, camera[2] - clamped_z)),
        (max_x, true, seg_dist(camera[0] - max_x, camera[2] - clamped_z)),
        (min_z, false, seg_dist(camera[0] - clamped_x, camera[2] - min_z)),
        (max_z, false, seg_dist(camera[0] - clamped_x, camera[2] - max_z)),
    ];
    for (plane, runs_along_z, distance) in candidates {
        let alpha = world_border_wall_alpha(distance, margin_blocks);
        if alpha <= 0.0 {
            continue;
        }
        let (u_start, u_end) = if runs_along_z { (min_z, max_z) } else { (min_x, max_x) };
        let corner = |u: f64, v: f64| -> [f32; 3] {
            let (x, z) = if runs_along_z { (plane, u) } else { (u, plane) };
            [
                (x - camera[0]) as f32,
                (v - camera[1]) as f32,
                (z - camera[2]) as f32,
            ]
        };
        // UVs are in block units with the wall's own start as the origin, the
        // horizontal one wrapped: a 60M-block edge cannot keep a usable `f32`
        // UV (its 4-block step is wider than a stripe), and the wrap is a whole
        // number of tile periods, so the pattern stays continuous across it.
        let uv = |u: f64, v: f64| -> [f32; 2] {
            let along = ((u - u_start) as f32).rem_euclid(WORLD_BORDER_UV_WRAP_BLOCKS);
            [along + scroll, (v - min_y) as f32 + scroll]
        };
        walls.push(WorldBorderQuad {
            corners: [
                corner(u_start, min_y),
                corner(u_end, min_y),
                corner(u_end, max_y),
                corner(u_start, max_y),
            ],
            uvs: [
                uv(u_start, min_y),
                uv(u_end, min_y),
                uv(u_end, max_y),
                uv(u_start, max_y),
            ],
            color: [tint[0], tint[1], tint[2], alpha],
            distance,
        });
    }
    walls
}

/// Composed map texture cached by [`GpuRenderer::stage_live_maps`]: the
/// same `compose_map_pixels` product the HUD held-map overlay uploads,
/// minus the UI bind group (the map-stage pass binds `{texture,
/// sampler}` itself).
pub(super) struct MapStageTexture {
    // `view` keeps the composed map texture alive — no separate
    // `wgpu::Texture` handle is retained.
    pub(super) view: wgpu::TextureView,
    pub(super) source: Arc<HudMap>,
    pub(super) with_assets: bool,
}

/// One uploaded `megu:media_v1` canvas texture, cached by content address and
/// tier. [`MapStageTexture`] caches by `Arc` identity because a held map is a
/// live, mutating buffer; a wall painting is immutable content, so the content
/// address is its identity and an unchanged canvas is uploaded exactly once.
pub(super) struct CanvasStageTexture {
    pub(super) key: megu_client_mesh::media_canvas_cache::MediaCacheKey,
    pub(super) view: wgpu::TextureView,
}

/// One live map surface the session asks the renderer to stage for the
/// next frame: which [`HudMap`] to sample, the vanilla pose ops placing
/// it, the parent transform those ops are relative to, and which pass
/// space it draws in.
pub struct LiveMapStageRequest<'a> {
    /// The map whose composed texture is sampled (128×128 RGBA).
    pub map: &'a Arc<HudMap>,
    /// Atlas extras for `compose_map_pixels` (map background + icon
    /// sprites); `None` keeps the parchment fill and baked icons only.
    pub assets: Option<&'a VanillaAtlasExtras>,
    /// Vanilla `PoseStack` ops placing the map surface — e.g.
    /// [`one_handed_map_pose`]/[`two_handed_map_pose`] for the held map
    /// or [`item_frame_map_pose`] for a framed map. The surface quad
    /// ([`MAP_SURFACE_VERTS`]) is transformed by these ops.
    pub pose_ops: &'a [MapPoseOp],
    /// Parent model matrix the pose ops are relative to: the viewmodel
    /// hand transform for first-person maps, the item frame's entity
    /// model for world maps, identity when `pose_ops` already carry the
    /// full placement.
    pub parent: Mat4,
    /// `true` draws in the viewmodel pass (first-person held map,
    /// dedicated viewmodel depth + projection); `false` draws in the
    /// composed world pass against scene depth.
    pub viewmodel_space: bool,
    /// Which vanilla surface composer builds the quads — see
    /// [`LiveMapSurfaceKind`].
    pub kind: LiveMapSurfaceKind,
    /// Linear light tint folded into `vertex.color.rgb` (packed-light
    /// decode or the viewmodel light for the hand).
    pub light_rgb: [f32; 3],
}

/// The map surface quad every staged map emits: [`MAP_SURFACE_VERTS`]
/// in map-pixel space at [`MAP_SURFACE_Z`], transformed by
/// `map_pose_matrix(ops)` then `parent`, UVs spanning the composed
/// 128×128 texture, alpha `1.0` (decorations are already baked into the
/// composed pixels by [`compose_map_pixels`]). Shared by
/// [`first_person_map_quads`] and [`item_frame_map_quads`].
pub(super) fn map_surface_quads(
    ops: &[MapPoseOp],
    parent: &Mat4,
    light_rgb: [f32; 3],
) -> (Vec<MapStageVertex>, Mat4) {
    let pose = map_pose_matrix(ops);
    // `model` is uploaded to the GPU (`proj * model` MVP); vertex
    // positions stay in map-local space so the transform is applied
    // exactly once, in the shader.
    let model = mat4_mul(parent, &pose);
    let light = light_rgb.map(|channel| {
        if channel.is_finite() {
            channel.clamp(0.0, 4.0)
        } else {
            1.0
        }
    });
    let mut vertices = Vec::with_capacity(6);
    for index in [0usize, 1, 2, 0, 2, 3] {
        let (x, y, u, v) = MAP_SURFACE_VERTS[index];
        vertices.push(MapStageVertex {
            position: [x, y, MAP_SURFACE_Z],
            uv: [u, v],
            color: [light[0], light[1], light[2], 1.0],
        });
    }
    (vertices, model)
}

/// Which vanilla owner a staged map surface belongs to — selects the
/// [`first_person_map_quads`]/[`item_frame_map_quads`] composer inside
/// [`GpuRenderer::stage_live_maps`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveMapSurfaceKind {
    /// `ItemInHandRenderer.renderMap` — first-person held map.
    FirstPerson,
    /// `ItemFrameRenderer.render` map branch — framed map.
    ItemFrame,
}

/// First-person held-map surface quads (`ItemInHandRenderer.renderMap`):
/// the caller passes the [`one_handed_map_pose`]/[`two_handed_map_pose`]
/// op chain relative to the viewmodel hand transform (`parent`), and the
/// batch drains inside the viewmodel pass. Returns the quad soup plus
/// the composed `parent * pose` model matrix the pass's projection
/// multiplies.
pub fn first_person_map_quads(
    ops: &[MapPoseOp],
    parent: &Mat4,
    light_rgb: [f32; 3],
) -> (Vec<MapStageVertex>, Mat4) {
    map_surface_quads(ops, parent, light_rgb)
}

/// Item-frame map surface quads (`ItemFrameRenderer.render` map branch):
/// the caller passes [`item_frame_map_pose`] op chain relative to the
/// frame entity's model matrix (`parent`), and the batch drains in the
/// composed world pass. Map light follows
/// [`item_frame_map_light`] — glow frames pass fullbright in `light_rgb`.
pub fn item_frame_map_quads(
    ops: &[MapPoseOp],
    parent: &Mat4,
    light_rgb: [f32; 3],
) -> (Vec<MapStageVertex>, Mat4) {
    map_surface_quads(ops, parent, light_rgb)
}

/// Compose a [`MapPoseOp`] list into a column-major [`Mat4`] with vanilla
/// `PoseStack` semantics: ops apply in call order, each post-multiplied
/// onto the current pose, and `PushPose`/`PopPose` save/restore it.
pub(super) fn map_pose_matrix(ops: &[MapPoseOp]) -> Mat4 {
    const IDENTITY: Mat4 = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    fn op_matrix(op: MapPoseOp) -> Mat4 {
        let sin_cos = |deg: f32| {
            let r = deg.to_radians();
            (r.sin(), r.cos())
        };
        match op {
            MapPoseOp::Translate(x, y, z) => {
                let mut m = IDENTITY;
                m[3] = [x, y, z, 1.0];
                m
            }
            MapPoseOp::Scale(x, y, z) => {
                let mut m = [[0.0; 4]; 4];
                m[0][0] = x;
                m[1][1] = y;
                m[2][2] = z;
                m[3][3] = 1.0;
                m
            }
            // Column-major `m[col][row]`; rows match the right-handed
            // rotations `viewmodel_pass::HandTransform::then` composes
            // (`RotateX`: y' = c·y − s·z, z' = s·y + c·z, etc.).
            MapPoseOp::RotateX(deg) => {
                let (s, c) = sin_cos(deg);
                [
                    [1.0, 0.0, 0.0, 0.0],
                    [0.0, c, s, 0.0],
                    [0.0, -s, c, 0.0],
                    [0.0, 0.0, 0.0, 1.0],
                ]
            }
            MapPoseOp::RotateY(deg) => {
                let (s, c) = sin_cos(deg);
                [
                    [c, 0.0, -s, 0.0],
                    [0.0, 1.0, 0.0, 0.0],
                    [s, 0.0, c, 0.0],
                    [0.0, 0.0, 0.0, 1.0],
                ]
            }
            MapPoseOp::RotateZ(deg) => {
                let (s, c) = sin_cos(deg);
                [
                    [c, s, 0.0, 0.0],
                    [-s, c, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                    [0.0, 0.0, 0.0, 1.0],
                ]
            }
            // Push/Pop are handled by the stack below, never reach here.
            MapPoseOp::PushPose | MapPoseOp::PopPose => IDENTITY,
        }
    }
    let mut current = IDENTITY;
    let mut stack: Vec<Mat4> = Vec::new();
    for &op in ops {
        match op {
            MapPoseOp::PushPose => stack.push(current),
            MapPoseOp::PopPose => {
                if let Some(saved) = stack.pop() {
                    current = saved;
                }
            }
            _ => current = mat4_mul(&current, &op_matrix(op)),
        }
    }
    current
}

/// The viewmodel hand-space -> clip projection, mirrored from
/// `viewmodel_pass::viewmodel_projection` (private there): 35° vertical
/// FOV, `0.05..=4.0` depth, `mat4` column-major for [`MapStageUniforms`].
pub(super) fn viewmodel_map_projection(aspect: f32) -> Mat4 {
    let aspect = if aspect.is_finite() {
        aspect.clamp(0.25, 8.0)
    } else {
        16.0 / 9.0
    };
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
