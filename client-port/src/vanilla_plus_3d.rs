// SPDX-License-Identifier: LGPL-3.0-or-later

//! Optional **Vanilla+** pixel-consistent procedural 3D mesh upgrade.
//!
//! This module is **opt-in and default OFF**: [`VanillaPlus3dConfig::default`]
//! has `enabled == false`, so nothing about the vanilla look changes unless the
//! user explicitly turns the feature on. When enabled it procedurally upgrades
//! flat 2D cross-plane blocks (crops, flowers, amethyst crystals, pointed
//! dripstone, rails, ladders, chains, iron bars, torches, lanterns) and the
//! celestial bodies (3D voxel Sun and 8-phase 3D voxel Moon) into low-quad 3D
//! meshes that keep the unmistakable Minecraft pixel-art identity: every face
//! is a flat texel-grid facet with axis-aligned or 45-degree geometry, never a
//! smooth "realistic" shape.
//!
//! Three fail-safes keep the upgrade invisible when it should be:
//!
//! * **Resource-pack priority** — when a block model hint reports a custom 3D
//!   resource-pack model and `respect_custom_resourcepack_models` is set
//!   (default), [`vanilla_plus_decision`] returns
//!   [`MeshUpgradeDecision::DeferToResourcePack`] so authored 3D packs always
//!   win with zero conflicts.
//! * **Distance LOD** — beyond `lod_cutoff_blocks` (default 24, clamped to
//!   `8.0..=64.0`) the decision is
//!   [`MeshUpgradeDecision::Use2dLodFallback`], so far-away chunks stay
//!   zero-overhead flat cross planes and FPS stays rock-solid.
//! * **Per-category toggles** — celestial, crops/flora, crystals, rails/ladders
//!   and fixtures/chains are independently selectable; a disabled category
//!   falls back to [`MeshUpgradeDecision::Use2dVanilla`].
//!
//! All geometry is emitted in block-local `0..=1` space with outward
//! counterclockwise quads (the same winding convention as
//! [`crate::model_baker::BakedModelQuad`]), unit normals and `0..=1` UVs, so
//! the output can feed the same upload path as baked resource-pack models.
//! Everything is pure `std`, deterministic, and reads no wall clock: the only
//! "randomness" is a position hash used for sub-texel crop jitter.
//!
//! No Mojang or third-party geometry or texture data is referenced anywhere in
//! this file: all shapes are generated from first principles and an optional
//! caller-supplied 16x16 alpha mask (which works identically for vanilla and
//! modded cross sprites).

use std::collections::HashMap;
use std::f32::consts::{FRAC_1_SQRT_2, PI, SQRT_2};

use crate::section::Direction;

// ---------------------------------------------------------------------------
// Limits and constants (fail-closed, shared spirit with model_baker)
// ---------------------------------------------------------------------------

/// One sprite texel in block units (`1/16`).
pub const TEXEL: f32 = 1.0 / 16.0;

/// Alpha value at or above which a sprite texel counts as solid. Matches the
/// classic alpha-test threshold so cutout sprites extrude exactly the pixels
/// the vanilla shader would draw.
pub const ALPHA_CUTOFF: u8 = 128;

/// Hard cap on quads emitted for one upgraded mesh. Natural bounds are far
/// lower (a full 16x16 extrusion is 6 quads); the cap exists so a future
/// caller cannot accidentally build an unbounded mesh.
pub const MAX_UPGRADE_QUADS: usize = 4096;

/// Default distance in blocks beyond which upgraded blocks fall back to the
/// flat 2D model.
pub const DEFAULT_LOD_CUTOFF_BLOCKS: f32 = 24.0;
/// Smallest accepted LOD cutoff.
pub const MIN_LOD_CUTOFF_BLOCKS: f32 = 8.0;
/// Largest accepted LOD cutoff.
pub const MAX_LOD_CUTOFF_BLOCKS: f32 = 64.0;

/// Maximum absolute micro-offset applied to cross blades, in block units.
const JITTER_AMP: f32 = 1.0 / 64.0;

// ---------------------------------------------------------------------------
// Configuration & decision
// ---------------------------------------------------------------------------

/// Feature category an upgraded block belongs to. Each maps to one opt-in
/// toggle on [`VanillaPlus3dConfig`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VanillaPlusCategory {
    /// 3D voxel Sun and 8-phase 3D voxel Moon.
    Celestial3d,
    /// Wheat/carrots/potatoes/beetroots/nether wart, flowers, saplings, tall
    /// grass — and any modded `is_cross_model` block generically.
    CropsAndFlora,
    /// Amethyst cluster + buds, pointed dripstone, sea pickle, and crystal-like
    /// modded sprites.
    CrystalsAndClusters,
    /// Rail, powered/detector/activator rail, ladder.
    RailsAndLadders,
    /// Chain, iron bars, torches, lanterns.
    FixturesAndChains,
    /// Subtle 0.5-texel outward relief on exposed ore vein texels for
    /// `*_ore`/`ancient_debris` blocks, driven by a caller-supplied vein mask.
    Ores3dRelief,
}

/// Per-user configuration for the Vanilla+ 3D upgrade. `Default` is fully
/// vanilla: `enabled == false`.
#[derive(Clone, Debug, PartialEq)]
pub struct VanillaPlus3dConfig {
    /// Master opt-in switch. **`false` by default** — the upgrade never
    /// changes the vanilla look unless explicitly enabled.
    pub enabled: bool,
    /// Upgrade the Sun and Moon to voxel 3D bodies.
    pub celestial_3d: bool,
    /// Upgrade cross-plane crops, flowers, saplings and grass sprites.
    pub crops_and_flora: bool,
    /// Upgrade amethyst buds/clusters, pointed dripstone, sea pickles and
    /// similar crystal sprites.
    pub crystals_and_clusters: bool,
    /// Upgrade rails and ladders.
    pub rails_and_ladders: bool,
    /// Upgrade chains, iron bars, torches and lanterns.
    pub fixtures_and_chains: bool,
    /// Raise exposed ore vein texels by half a texel for a subtle 3D
    /// mineral-fleck relief.
    pub ores_3d_relief: bool,
    /// Distance in blocks beyond which the flat 2D model is used. Clamped to
    /// `8.0..=64.0` when read via [`Self::effective_lod_cutoff`].
    pub lod_cutoff_blocks: f32,
    /// When `true` (default), blocks whose resource-pack stack already
    /// provides a custom 3D model are left alone entirely.
    pub respect_custom_resourcepack_models: bool,
}

impl Default for VanillaPlus3dConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            celestial_3d: true,
            crops_and_flora: true,
            crystals_and_clusters: true,
            rails_and_ladders: true,
            fixtures_and_chains: true,
            ores_3d_relief: true,
            lod_cutoff_blocks: DEFAULT_LOD_CUTOFF_BLOCKS,
            respect_custom_resourcepack_models: true,
        }
    }
}

impl VanillaPlus3dConfig {
    /// LOD cutoff clamped to `8.0..=64.0` blocks.
    pub fn effective_lod_cutoff(&self) -> f32 {
        self.lod_cutoff_blocks
            .clamp(MIN_LOD_CUTOFF_BLOCKS, MAX_LOD_CUTOFF_BLOCKS)
    }

    /// Whether the per-category toggle for `category` is on.
    pub fn category_enabled(&self, category: VanillaPlusCategory) -> bool {
        match category {
            VanillaPlusCategory::Celestial3d => self.celestial_3d,
            VanillaPlusCategory::CropsAndFlora => self.crops_and_flora,
            VanillaPlusCategory::CrystalsAndClusters => self.crystals_and_clusters,
            VanillaPlusCategory::RailsAndLadders => self.rails_and_ladders,
            VanillaPlusCategory::FixturesAndChains => self.fixtures_and_chains,
            VanillaPlusCategory::Ores3dRelief => self.ores_3d_relief,
        }
    }
}

/// What the mesher should do for one block occurrence.
#[derive(Clone, Debug, PartialEq)]
pub enum MeshUpgradeDecision {
    /// Keep the vanilla flat model (feature off, unclassified block, or a
    /// disabled category).
    Use2dVanilla,
    /// A custom 3D resource-pack model exists; defer to it untouched.
    DeferToResourcePack,
    /// Inside an upgrade-eligible category but beyond `lod_cutoff_blocks`:
    /// keep the cheap 2D model for this far block.
    Use2dLodFallback,
    /// Build a procedural 3D upgrade mesh for the given category.
    Upgrade3d(VanillaPlusCategory),
}

/// Caller-supplied facts about the resolved model for one block occurrence.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BlockModelHint {
    /// The active resource-pack stack bakes a custom 3D model for this block.
    pub has_custom_3d_resourcepack_model: bool,
    /// The resolved model is a flat cross ("X" or "#" planes with no
    /// thickness), i.e. the shape this upgrade knows how to thicken. Set for
    /// modded blocks with no exact id match.
    pub is_cross_model: bool,
}

/// Combines config, block identity and distance into a mesh decision.
///
/// Evaluation order: master switch -> resource-pack deference ->
/// classification -> per-category toggle -> distance LOD.
pub fn vanilla_plus_decision(
    config: &VanillaPlus3dConfig,
    block_id: &str,
    hint: &BlockModelHint,
    distance_blocks: f32,
) -> MeshUpgradeDecision {
    if !config.enabled {
        return MeshUpgradeDecision::Use2dVanilla;
    }
    if config.respect_custom_resourcepack_models && hint.has_custom_3d_resourcepack_model {
        return MeshUpgradeDecision::DeferToResourcePack;
    }
    let Some(category) = classify_vanilla_plus_block(block_id, hint.is_cross_model) else {
        return MeshUpgradeDecision::Use2dVanilla;
    };
    if !config.category_enabled(category) {
        return MeshUpgradeDecision::Use2dVanilla;
    }
    if distance_blocks > config.effective_lod_cutoff() {
        return MeshUpgradeDecision::Use2dLodFallback;
    }
    MeshUpgradeDecision::Upgrade3d(category)
}

fn flora_asset_path(filename: &str) -> Option<std::path::PathBuf> {
    if let Ok(dir) = std::env::var("MEGU_ASSETS_DIR") {
        if !dir.trim().is_empty() {
            let p = std::path::PathBuf::from(dir).join(filename);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    for base in [
        std::path::PathBuf::from("assets"),
        std::path::PathBuf::from("../assets"),
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../assets"),
    ] {
        let p = base.join(filename);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(4) {
            let p = ancestor.join("assets").join(filename);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn is_ground_flora_sound_step(step: &str) -> bool {
    matches!(
        step,
        "block.grass.step"
            | "block.pink_petals.step"
            | "block.nether_sprouts.step"
            | "block.spore_blossom.step"
            | "block.small_dripleaf.step"
            | "block.big_dripleaf.step"
    )
}

fn parse_ground_flora_from_assets(
    blocks_json: &str,
    sound_facts_json: &str,
) -> std::collections::BTreeSet<String> {
    let mut empty_bb = std::collections::BTreeSet::new();
    if let Ok(doc) = megu_core::json::parse_json(blocks_json) {
        if let Some(arr) = doc.as_array() {
            for entry in arr {
                if entry.get_str("boundingBox") == Some("empty") {
                    if let Some(name) = entry.get_str("name") {
                        empty_bb.insert(name.to_owned());
                    }
                }
            }
        }
    }
    let mut flora = std::collections::BTreeSet::new();
    let Ok(doc) = megu_core::json::parse_json(sound_facts_json) else {
        return flora;
    };
    let Some(groups) = doc.get("groups").and_then(megu_core::json::JsonValue::as_array) else {
        return flora;
    };
    let Some(blocks) = doc.get("blocks").and_then(megu_core::json::JsonValue::as_array) else {
        return flora;
    };
    let group_steps: Vec<&str> = groups
        .iter()
        .map(|g| g.get_str("step").unwrap_or(""))
        .collect();
    for entry in blocks {
        let Some(name) = entry.get_str("name") else {
            continue;
        };
        let Some(group_idx) = entry
            .get("group")
            .and_then(megu_core::json::JsonValue::as_u64)
            .and_then(|v| usize::try_from(v).ok())
        else {
            continue;
        };
        let Some(&step) = group_steps.get(group_idx) else {
            continue;
        };
        if step == "block.big_dripleaf.step"
            || (empty_bb.contains(name) && is_ground_flora_sound_step(step))
        {
            flora.insert(name.to_owned());
        }
    }
    flora
}

fn vanilla_ground_flora_set() -> &'static std::collections::BTreeSet<String> {
    static SET: std::sync::OnceLock<std::collections::BTreeSet<String>> =
        std::sync::OnceLock::new();
    SET.get_or_init(|| {
        let (Some(blocks_path), Some(sounds_path)) = (
            flora_asset_path("blocks_1211.json"),
            flora_asset_path("block_sound_facts_1211.json"),
        ) else {
            return std::collections::BTreeSet::new();
        };
        let (Ok(blocks_text), Ok(sounds_text)) = (
            std::fs::read_to_string(blocks_path),
            std::fs::read_to_string(sounds_path),
        ) else {
            return std::collections::BTreeSet::new();
        };
        parse_ground_flora_from_assets(&blocks_text, &sounds_text)
    })
}

pub(crate) fn is_vanilla_ground_flora(path: &str) -> bool {
    let id = path.rsplit(':').next().unwrap_or(path);
    if id == "grass" {
        // Legacy pre-1.20.3 alias for `short_grass`.
        return true;
    }
    let set = vanilla_ground_flora_set();
    if !set.is_empty() {
        return set.contains(id);
    }
    // Clean-room fallback when assets/ are absent: generic botanical suffixes only.
    id.ends_with("_flower")
        || id.ends_with("_tulip")
        || id.ends_with("_grass")
        || id.ends_with("_fern")
        || id.ends_with("_bush")
        || id.ends_with("_mushroom")
        || id.ends_with("_dripleaf")
        || id.ends_with("_sprouts")
        || id.ends_with("_petals")
}

#[cfg(test)]
pub(crate) mod test_helpers {
    pub(crate) fn has_vanilla_ground_flora_assets() -> bool {
        !super::vanilla_ground_flora_set().is_empty()
    }
}

/// Classifies a block id into a Vanilla+ category.
///
/// `block_id` may be namespaced (`"minecraft:wheat"` or `"mymod:foo"`); only
/// the path component is matched. Vanilla ids map to their category; a modded
/// `is_cross_model` block with no exact or pattern match falls back
/// generically to [`VanillaPlusCategory::CropsAndFlora`]. The strings `"sun"`
/// and `"moon"` classify as [`VanillaPlusCategory::Celestial3d`]. The torch and
/// lantern *families* are matched as id attributes (`is_torch_or_lantern_fixture`)
/// rather than as a list of vanilla names, so a modded `*_torch` and a modded
/// `*_lantern` take the same fixture geometry their vanilla relatives do. Any
/// id ending in `_ore` (plus `ancient_debris`) classifies as
/// [`VanillaPlusCategory::Ores3dRelief`].
pub fn classify_vanilla_plus_block(
    block_id: &str,
    is_cross_model: bool,
) -> Option<VanillaPlusCategory> {
    use VanillaPlusCategory::*;
    let id = block_id.rsplit(':').next().unwrap_or(block_id);

    match id {
        "sun" | "moon" => return Some(Celestial3d),
        "rail" | "powered_rail" | "detector_rail" | "activator_rail" | "ladder" => {
            return Some(RailsAndLadders)
        }
        "amethyst_cluster" | "small_amethyst_bud" | "medium_amethyst_bud"
        | "large_amethyst_bud" | "pointed_dripstone" | "sea_pickle" => {
            return Some(CrystalsAndClusters)
        }
        _ => {}
    }

    if is_torch_or_lantern_fixture(id) {
        return Some(FixturesAndChains);
    }

    // Crop ids whose name carries no `_stem`/`_crop` attribute: the stems and
    // the `*_crop` blocks are matched by those suffixes below and are not
    // repeated here. This residue is the one group vanilla gives no
    // name-derivable shape — `CropBlock`/`NetherWartBlock` accept any id, so
    // membership only comes from `#minecraft:crops` or a `block/crop` model
    // parent, and this signature (id + cross flag) receives neither. Retiring
    // it needs an extracted per-block crop/render-shape fact (a `tags/block`
    // membership export or a model-parent export); no current extractor emits
    // one, so the residue stays named here instead of being guessed.
    const CROPS: &[&str] = &[
        "wheat",
        "carrots",
        "potatoes",
        "beetroots",
        "nether_wart",
        "sweet_berry_bush",
    ];
    // Flowers, grass and ground cover, same problem: `dandelion`, `poppy`,
    // `fern` and friends are `BushBlock`/`FlowerBlock` instances whose ids say
    // nothing, and `#minecraft:small_flowers`/`tall_flowers`/`flowers` are the
    // only authority. The `_fungus`/`_roots`/`_sapling` families (and anything
    // the caller already resolved as a cross model) are matched by attribute
    // below; the named residue needs the same `tags/block` export CROPS needs.
    if CROPS.contains(&id)
        || is_vanilla_ground_flora(id)
        || id.ends_with("_sapling")
        || id.ends_with("_stem")
        || id.ends_with("_fungus")
        || id.ends_with("_roots")
    {
        return Some(CropsAndFlora);
    }
    if id.contains("crystal") || id.ends_with("_cluster") || id.ends_with("_bud") {
        return Some(CrystalsAndClusters);
    }
    if id.ends_with("_ore") || id == "ancient_debris" {
        return Some(Ores3dRelief);
    }
    if is_cross_model {
        return Some(CropsAndFlora);
    }
    None
}

/// Whether a bare block path is a torch or hanging-lantern fixture.
///
/// Both families are identifiable from the id alone, because every vanilla
/// torch (`torch`, `wall_torch`, `soul_torch`, `redstone_wall_torch`, ...) ends
/// in `torch` and every hanging lantern (`lantern`, `soul_lantern`) ends in
/// `lantern` — and vanilla keeps that convention for modded siblings, so the
/// rule generalises without a per-id table. Two vanilla cubes carry the
/// `lantern` suffix without being fixtures — `sea_lantern` and
/// `jack_o_lantern` — and stay flat, the same veto
/// [`crate::vanilla_plus_nature::classify_wind_sway_block`] applies to them.
fn is_torch_or_lantern_fixture(path: &str) -> bool {
    if path == "chain" || path == "iron_bars" {
        return true;
    }
    if path.ends_with("torch") {
        return true;
    }
    path.ends_with("lantern") && path != "sea_lantern" && path != "jack_o_lantern"
}

// ---------------------------------------------------------------------------
// Geometry primitives
// ---------------------------------------------------------------------------

/// One upgraded quad: four outward-counterclockwise vertex positions in
/// block-local `0..=1` space, a unit outward normal, `0..=1` UVs, and an
/// optional tint tag (`-1` = none; rails use `0`/`1` for unpowered/powered).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExtrudedQuad {
    pub positions: [[f32; 3]; 4],
    pub normal: [f32; 3],
    pub uv: [[f32; 2]; 4],
    pub tint_index: i32,
}

// ---------------------------------------------------------------------------
// Per-quad opacity (Vanilla `FastColor.ARGB32` alpha)
// ---------------------------------------------------------------------------

/// Bit position of the per-quad alpha lane inside [`ExtrudedQuad::tint_index`].
///
/// `ExtrudedQuad` has no alpha field on purpose: the struct literal is written
/// at eighty-odd sites across the workspace, so a new field would be a
/// contract-shape break for every one of them. The tint word already carries
/// two flag lanes (`BER_PACKED_RGB_FLAG` at bit 24 — the packed `0xRRGGBB`
/// albedo — and the mouth-item flag at bit 30), and bits 25..30 were unused, so
/// Vanilla's ARGB alpha rides there instead.
pub const QUAD_ALPHA_SHIFT: u32 = 25;

/// Largest value the five-bit alpha lane holds (a fully opaque quad).
pub const QUAD_ALPHA_LANE_MAX: u8 = 0x1f;

/// Mask of the alpha lane inside the tint word.
pub const QUAD_ALPHA_LANE_MASK: u32 = (QUAD_ALPHA_LANE_MAX as u32) << QUAD_ALPHA_SHIFT;

/// Vanilla `BeaconRenderer.renderBeaconBeam` writes
/// `FastColor.ARGB32.color(32, color)` into the **glow** planes' vertex colour
/// while the inner `beamRadius` planes keep the opaque colour, so a powered
/// beacon's outer sheet reaches the frame at `32/255`.
pub const VANILLA_BEACON_GLOW_ALPHA: u8 = 32;

/// Lane value reserved for vanilla's translucent render types whose vertex
/// colour is nonetheless fully opaque — `RenderType.endPortal()` and
/// `RenderType.endGateway()`. `TheEndPortalRenderer.renderCube` emits positions
/// only, so the quad's colour defaults to `(1, 1, 1, 1)` and the star sheet's
/// own alpha is what blends; the *render type*, not the vertex, is translucent.
///
/// The reservation is what makes that expressible in a word that has no free
/// bit left (bit 24 packed RGB, bits 25..30 this lane, bit 30 mouth item). It
/// costs one value: `246/255` is not reachable. Vanilla writes only `32` here
/// and `255` everywhere else on the BER lane, so nothing ported loses fidelity;
/// [`quad_alpha_byte`] returns `255` for this lane rather than the `246` the
/// naive rescale would produce.
pub const QUAD_TRANSLUCENT_OPAQUE_LANE: u8 = 0x1e;

/// Raw five-bit lane value of `tint_index` (`31` = opaque).
///
/// Negative tint words (such as the untouched `-1` = `0xFFFF_FFFF`) carry `31`
/// in bits 25..30 by sign extension; non-negative tint words (material slot
/// indices `0..N`, `ber_packed_rgb`, mouth-item bit 30) carry `0` there when
/// untouched. Treating `0` as opaque and `31` as transparent (`0`) on
/// non-negative words keeps every untouched producer opaque while preserving
/// the exact lane encoding (`4` for vanilla's `32/255` beacon glow).
pub const fn quad_alpha_lane(tint_index: i32) -> u8 {
    let raw = (((tint_index as u32) >> QUAD_ALPHA_SHIFT) & QUAD_ALPHA_LANE_MAX as u32) as u8;
    if tint_index >= 0 {
        if raw == 0 {
            QUAD_ALPHA_LANE_MAX
        } else if raw == QUAD_ALPHA_LANE_MAX {
            0
        } else {
            raw
        }
    } else {
        raw
    }
}

/// Per-quad opacity of `tint_index` as a `0..=255` byte, `255` when the lane is
/// unset (every quad authored before the lane existed).
///
/// The lane is five bits, so the byte is the lane rescaled
/// (`lane * 255 / 31`). Vanilla's beacon alpha `32` round-trips exactly:
/// `32 -> lane 4 -> 32`, so a ported `FastColor` byte is not approximated on
/// the one value the BEAM render type actually writes. Worst-case quantisation
/// is `255 / 62 ≈ 4` byte steps, which is below the `unorm8` alpha resolution
/// the blend itself has.
///
/// [`QUAD_TRANSLUCENT_OPAQUE_LANE`] is the one lane that does not rescale: it
/// means "translucent render type, opaque vertex", so it reads `255`.
pub const fn quad_alpha_byte(tint_index: i32) -> u8 {
    let lane = quad_alpha_lane(tint_index);
    if lane == QUAD_ALPHA_LANE_MAX || lane == QUAD_TRANSLUCENT_OPAQUE_LANE {
        // Opaque is the overwhelmingly common case and `255` is the one value
        // the rescale cannot produce on its own.
        255
    } else {
        ((lane as u32 * 255) / QUAD_ALPHA_LANE_MAX as u32) as u8
    }
}

/// `tint_index` with its alpha lane set to `alpha` (`255` restores the unset
/// opaque lane: `0` for non-negative words, `31` for negative words).
///
/// Rounding is to nearest, so `with_quad_alpha(word, 32)` stores lane `4` and
/// [`quad_alpha_byte`] reads `32` back.
pub const fn with_quad_alpha(tint_index: i32, alpha: u8) -> i32 {
    let cleared = (tint_index as u32) & !QUAD_ALPHA_LANE_MASK;
    let lane = if alpha == 255 {
        QUAD_ALPHA_LANE_MAX as u32
    } else {
        let raw = (alpha as u32 * QUAD_ALPHA_LANE_MAX as u32 + 127) / 255;
        if raw < QUAD_ALPHA_LANE_MAX as u32 {
            raw
        } else {
            QUAD_ALPHA_LANE_MAX as u32
        }
    };
    let stored = if tint_index >= 0 {
        if lane == QUAD_ALPHA_LANE_MAX as u32 {
            0
        } else if lane == 0 {
            QUAD_ALPHA_LANE_MAX as u32
        } else {
            lane
        }
    } else {
        lane
    };
    (cleared | (stored << QUAD_ALPHA_SHIFT)) as i32
}

/// `true` when the quad is authored translucent (alpha lane below opaque).
pub const fn quad_is_translucent(tint_index: i32) -> bool {
    quad_alpha_lane(tint_index) != QUAD_ALPHA_LANE_MAX
}

/// The glow planes' tint word for one beacon beam section:
/// `ber_packed_rgb(rgb)` plus Vanilla's `ARGB32.color(32, color)` alpha.
///
/// The producer owner is `ber_instancing::ber_beacon_beam_section`, whose
/// second (glow) plane set is the one Vanilla colours with alpha `32`; swapping
/// that set's `ber_packed_rgb(rgb)` for this word is the whole producer-side
/// change.
pub fn beacon_beam_glow_tint(rgb: [f32; 3]) -> i32 {
    with_quad_alpha(
        crate::ber_instancing::ber_packed_rgb(rgb),
        VANILLA_BEACON_GLOW_ALPHA,
    )
}

/// `true` when the quad's render type is translucent while its vertex colour
/// stays fully opaque — `RenderType.endPortal()` / `RenderType.endGateway()`.
pub const fn quad_translucent_opaque(tint_index: i32) -> bool {
    quad_alpha_lane(tint_index) == QUAD_TRANSLUCENT_OPAQUE_LANE
}

/// `tint_index` marked as a translucent render type with an opaque vertex
/// colour.
///
/// The producer owner is `ber_instancing`'s `EndPortal` / `EndGateway` arms:
/// `TheEndPortalRenderer.renderCube` and `TheEndGatewayRenderer` both emit
/// position-only quads into a `RenderType` that is translucent and
/// depth-write-free, so their vertex colour is `(1, 1, 1, 1)` and the star
/// sheet's own alpha does the blending. Wrapping the arm's material id with
/// this call is the whole producer-side change.
pub const fn with_quad_translucent_opaque(tint_index: i32) -> i32 {
    let cleared = (tint_index as u32) & !QUAD_ALPHA_LANE_MASK;
    (cleared | ((QUAD_TRANSLUCENT_OPAQUE_LANE as u32) << QUAD_ALPHA_SHIFT)) as i32
}

#[cfg(test)]
mod quad_alpha_lane_tests {
    use super::{
        beacon_beam_glow_tint, quad_alpha_byte, quad_alpha_lane, quad_is_translucent,
        quad_translucent_opaque, with_quad_alpha, with_quad_translucent_opaque, ExtrudedQuad,
        QUAD_ALPHA_SHIFT, QUAD_TRANSLUCENT_OPAQUE_LANE, VANILLA_BEACON_GLOW_ALPHA,
    };

    /// The lane must not collide with the two flag bits it sits between.
    #[test]
    fn alpha_lane_clears_the_packed_rgb_flag() {
        let word = crate::ber_instancing::ber_packed_rgb([1.0, 0.5, 0.25]);
        assert_eq!(with_quad_alpha(word, 255), word);
        // Opaque clears the lane, so `entity_quad_tint`'s packed-RGB decode and
        // `ber_material_slot`'s `u16` material resolve are untouched.
        assert_eq!(quad_alpha_byte(word), 255);
        assert!(!quad_is_translucent(word));
        let glow = with_quad_alpha(word, VANILLA_BEACON_GLOW_ALPHA);
        assert_eq!(glow & word, word);
        assert_eq!((glow as u32 >> QUAD_ALPHA_SHIFT) & 0x1f, 4);
        assert!(quad_is_translucent(glow));
    }

    /// Vanilla's beacon alpha is the one value that has to round-trip exactly.
    #[test]
    fn beacon_glow_alpha_round_trips_to_32() {
        assert_eq!(quad_alpha_byte(beacon_beam_glow_tint([1.0, 1.0, 1.0])), 32);
        assert_eq!(
            quad_alpha_lane(beacon_beam_glow_tint([1.0, 1.0, 1.0])),
            4,
            "32 -> lane 4 -> 32 is exact under the 5-bit rescale"
        );
    }

    /// Monotone across the whole byte range, opaque at both ends, and a
    /// negative (material-id-free) word still reads as opaque.
    #[test]
    fn alpha_byte_is_monotone_and_saturates() {
        let mut previous = 0u8;
        for alpha in 0..=255u8 {
            let byte = quad_alpha_byte(with_quad_alpha(-1, alpha));
            assert!(
                byte >= previous,
                "alpha {alpha} decoded to {byte} below {previous}"
            );
            previous = byte;
        }
        assert_eq!(quad_alpha_byte(with_quad_alpha(-1, 0)), 0);
        assert_eq!(quad_alpha_byte(with_quad_alpha(-1, 255)), 255);
        assert!(quad_is_translucent(with_quad_alpha(-1, 200)));
        // Unset lane (the shape every existing producer emits) is opaque.
        let plain = ExtrudedQuad {
            positions: [[0.0; 3]; 4],
            normal: [0.0, 1.0, 0.0],
            uv: [[0.0; 2]; 4],
            tint_index: -1,
        };
        assert_eq!(quad_alpha_byte(plain.tint_index), 255);
    }

    /// The reserved translucent-render-type lane: translucent for routing,
    /// opaque for blending, and it does not disturb a material identity.
    #[test]
    fn translucent_render_type_lane_routes_but_stays_opaque() {
        // End-portal / end-gateway quads carry a material id and no vertex
        // colour, so the render type is the only translucency signal.
        let material = 42;
        let translucent = with_quad_translucent_opaque(material);
        assert_eq!(translucent & 0x00ff_ffff, material, "material id preserved");
        assert_eq!(
            quad_alpha_lane(translucent),
            QUAD_TRANSLUCENT_OPAQUE_LANE
        );
        assert!(quad_translucent_opaque(translucent));
        assert!(quad_is_translucent(translucent));
        assert_eq!(
            quad_alpha_byte(translucent),
            255,
            "the star sheet's own alpha does the blending, not the vertex"
        );
        // The reservation is idempotent and clears any previous alpha.
        assert_eq!(
            with_quad_translucent_opaque(with_quad_alpha(material, 32)),
            translucent
        );
        // An opaque material id is not mistaken for the reserved lane.
        assert!(!quad_translucent_opaque(material));
        assert!(!quad_translucent_opaque(-1));
    }
}

/// Per-direction UVs for a cuboid net fitted into the unit texture rectangle.
/// The four side faces wrap in west, north, east, south order, with the
/// top and bottom faces in the row above them.
pub(crate) fn cuboid_face_uvs([width, height, depth]: [f32; 3]) -> [[[f32; 2]; 4]; 6] {
    // Calculate in f64 so a positive, thin cuboid still has a usable net
    // even when its dimensions differ greatly.
    let [w, h, d] = [width, height, depth].map(f64::from);
    let net_width = 2.0 * (w + d);
    let net_height = h + d;
    let rect = |left, top, right, bottom| {
        let u = |x: f64| (x / net_width) as f32;
        let v = |y: f64| (y / net_height) as f32;
        [
            [u(left), v(bottom)],
            [u(right), v(bottom)],
            [u(right), v(top)],
            [u(left), v(top)],
        ]
    };
    // Indexed by crate::Direction: down, up, north, south, west, east.
    [
        rect(d + w, 0.0, d + 2.0 * w, d),
        rect(d, 0.0, d + w, d),
        rect(d, d, d + w, d + h),
        rect(2.0 * d + w, d, net_width, d + h),
        rect(0.0, d, d, d + h),
        rect(d + w, d, 2.0 * d + w, d + h),
    ]
}

/// Vanilla 1.21.1 `CubeDefinition` texture mapping for one box.
///
/// `tex_off` is the pixel `texOffs(u, v)` origin on the entity sheet and
/// `tex_size` is that sheet's pixel resolution (`texWidth`, `texHeight`).
/// `mirror` reproduces Vanilla's horizontal UV mirroring, including the
/// east/west side exchange performed by `ModelPart.Cube`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BoxUv {
    pub tex_off: [u16; 2],
    pub tex_size: [u16; 2],
    pub mirror: bool,
}

impl BoxUv {
    /// Create an unmirrored Vanilla box UV mapping.
    pub const fn new(u: u16, v: u16, tex_width: u16, tex_height: u16) -> Self {
        Self {
            tex_off: [u, v],
            tex_size: [tex_width, tex_height],
            mirror: false,
        }
    }

    /// Return this mapping with Vanilla's horizontal mirror enabled.
    pub const fn mirrored(mut self) -> Self {
        self.mirror = true;
        self
    }

    /// Return this mapping with the mirror bit set to `mirror`.
    pub const fn with_mirror(mut self, mirror: bool) -> Self {
        self.mirror = mirror;
        self
    }
}

fn normalized_texel(x: f64, y: f64, tex_width: f64, tex_height: f64) -> [f32; 2] {
    [(x / tex_width) as f32, (y / tex_height) as f32]
}

fn vanilla_side_uvs(
    left: f64,
    right: f64,
    top: f64,
    bottom: f64,
    mirror: bool,
    tex_width: f64,
    tex_height: f64,
) -> [[f32; 2]; 4] {
    let uv = |x, y| normalized_texel(x, y, tex_width, tex_height);
    if mirror {
        [
            uv(right, bottom),
            uv(left, bottom),
            uv(left, top),
            uv(right, top),
        ]
    } else {
        [
            uv(left, bottom),
            uv(right, bottom),
            uv(right, top),
            uv(left, top),
        ]
    }
}

fn vanilla_down_uvs(
    left: f64,
    right: f64,
    top: f64,
    bottom: f64,
    mirror: bool,
    tex_width: f64,
    tex_height: f64,
) -> [[f32; 2]; 4] {
    let uv = |x, y| normalized_texel(x, y, tex_width, tex_height);
    if mirror {
        [
            uv(left, top),
            uv(left, bottom),
            uv(right, bottom),
            uv(right, top),
        ]
    } else {
        [
            uv(right, top),
            uv(right, bottom),
            uv(left, bottom),
            uv(left, top),
        ]
    }
}

fn vanilla_up_uvs(
    left: f64,
    right: f64,
    top: f64,
    bottom: f64,
    mirror: bool,
    tex_width: f64,
    tex_height: f64,
) -> [[f32; 2]; 4] {
    let uv = |x, y| normalized_texel(x, y, tex_width, tex_height);
    if mirror {
        [
            uv(left, bottom),
            uv(left, top),
            uv(right, top),
            uv(right, bottom),
        ]
    } else {
        [
            uv(right, bottom),
            uv(right, top),
            uv(left, top),
            uv(left, bottom),
        ]
    }
}

/// Per-direction UVs for a Vanilla 1.21.1 `ModelPart.Cube` texture net.
///
/// `size_texels` is the uninflated box size in model texels as
/// `[width, height, depth]`; Vanilla `CubeDeformation`/`inflate` grows only
/// the vertex positions and intentionally does not alter these rectangles.
/// The result is indexed by [`Direction`]'s discriminant order
/// (`Down`, `Up`, `North`, `South`, `West`, `East`). Every four-corner array
/// follows the outward-CCW order used by [`ExtrudedMesh::push_vanilla_box`]
/// and by entity-rig boxes. The coordinate system here is the renderer's
/// visual Y-up entity space. Vanilla entity models are authored with X and Y
/// reversed and are flipped back by the entity renderer, so the physical top
/// uses Vanilla's authored `DOWN` cap strip, the physical bottom uses the
/// authored `UP` strip, and the physical east/west side strips are likewise
/// exchanged before the optional mirror bit is applied.
///
/// Invalid dimensions, non-finite input, or a zero texture dimension fail
/// closed to all-zero UVs (rather than producing NaNs); the geometry path can
/// then drop or display the degenerate UVs without panicking.
pub fn vanilla_box_face_uvs(
    [width, height, depth]: [f32; 3],
    box_uv: BoxUv,
) -> [[[f32; 2]; 4]; 6] {
    const ZERO: [[[f32; 2]; 4]; 6] = [[[0.0, 0.0]; 4]; 6];
    if ![width, height, depth]
        .iter()
        .all(|v| v.is_finite() && *v > 0.0)
        || box_uv.tex_size.contains(&0)
    {
        return ZERO;
    }

    let (w, h, d) = (f64::from(width), f64::from(height), f64::from(depth));
    let u = f64::from(box_uv.tex_off[0]);
    let v = f64::from(box_uv.tex_off[1]);
    let tex_width = f64::from(box_uv.tex_size[0]);
    let tex_height = f64::from(box_uv.tex_size[1]);
    let mirror = box_uv.mirror;

    let down_left = u + d;
    let down_right = down_left + w;
    let up_left = down_right;
    let up_right = up_left + w;
    let cap_top = v;
    let cap_bottom = v + d;

    let authored_west_left = u;
    let authored_west_right = u + d;
    let north_left = authored_west_right;
    let north_right = north_left + w;
    let authored_east_left = north_right;
    let authored_east_right = authored_east_left + d;
    let south_left = authored_east_right;
    let south_right = south_left + w;
    let side_top = v + d;
    let side_bottom = side_top + h;

    // Vanilla's entity renderer applies scale(-1, -1, 1) to the authored
    // model space. Consequently an unmirrored cube's physical west face is
    // the strip Vanilla calls EAST (and vice versa). `mirror` swaps the
    // authored x endpoints first, which exchanges the two strips again.
    let (west_left, west_right, east_left, east_right) = if mirror {
        (
            authored_west_left,
            authored_west_right,
            authored_east_left,
            authored_east_right,
        )
    } else {
        (
            authored_east_left,
            authored_east_right,
            authored_west_left,
            authored_west_right,
        )
    };

    [
        vanilla_down_uvs(
            up_left, up_right, cap_top, cap_bottom, mirror, tex_width, tex_height,
        ),
        vanilla_up_uvs(
            down_left, down_right, cap_top, cap_bottom, mirror, tex_width, tex_height,
        ),
        vanilla_side_uvs(
            north_left,
            north_right,
            side_top,
            side_bottom,
            mirror,
            tex_width,
            tex_height,
        ),
        vanilla_side_uvs(
            south_left,
            south_right,
            side_top,
            side_bottom,
            mirror,
            tex_width,
            tex_height,
        ),
        vanilla_side_uvs(
            west_left,
            west_right,
            side_top,
            side_bottom,
            mirror,
            tex_width,
            tex_height,
        ),
        vanilla_side_uvs(
            east_left,
            east_right,
            side_top,
            side_bottom,
            mirror,
            tex_width,
            tex_height,
        ),
    ]
}

/// An upgraded mesh: a bounded list of [`ExtrudedQuad`]s.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExtrudedMesh {
    pub quads: Vec<ExtrudedQuad>,
}

impl ExtrudedMesh {
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of emitted quads.
    pub fn quad_count(&self) -> usize {
        self.quads.len()
    }

    /// Push one quad, computing its normal from the winding. Degenerate
    /// (zero-area) quads are dropped; emission stops at
    /// [`MAX_UPGRADE_QUADS`].
    fn push(&mut self, positions: [[f32; 3]; 4], uv: [[f32; 2]; 4], tint_index: i32) {
        if self.quads.len() >= MAX_UPGRADE_QUADS {
            return;
        }
        let Some(normal) = quad_normal(&positions) else {
            return;
        };
        self.quads.push(ExtrudedQuad {
            positions,
            normal,
            uv,
            tint_index,
        });
    }

    /// Append a copy of `other`'s quads (bounded by [`MAX_UPGRADE_QUADS`]).
    pub fn append(&mut self, other: &ExtrudedMesh) {
        for q in &other.quads {
            if self.quads.len() >= MAX_UPGRADE_QUADS {
                return;
            }
            self.quads.push(*q);
        }
    }

    /// Append one Vanilla UV-mapped axis-aligned box centered at `center`.
    ///
    /// `size` and `inflate` are in block units. Positions grow by `inflate`
    /// on every side, while the UV net uses only the uninflated size
    /// converted to model texels (`1 block = 16 texels`), matching Vanilla
    /// 1.21.1 `CubeDefinition`/`CubeDeformation`. Quads are emitted in
    /// [`Direction`] discriminant order and use the same outward-CCW corner
    /// order as the entity-rig box builder. Degenerate or non-finite geometry
    /// fails closed by emitting nothing.
    pub fn push_vanilla_box(
        &mut self,
        center: [f32; 3],
        size: [f32; 3],
        inflate: f32,
        box_uv: BoxUv,
        tint_index: i32,
    ) {
        if !center.iter().chain(size.iter()).all(|v| v.is_finite())
            || !inflate.is_finite()
            || size.iter().any(|v| *v <= 0.0)
        {
            return;
        }
        let half = size.map(|v| v * 0.5 + inflate);
        if half.iter().any(|v| !v.is_finite() || *v <= 0.0) {
            return;
        }
        let lo = [
            center[0] - half[0],
            center[1] - half[1],
            center[2] - half[2],
        ];
        let hi = [
            center[0] + half[0],
            center[1] + half[1],
            center[2] + half[2],
        ];
        let (x0, y0, z0) = (lo[0], lo[1], lo[2]);
        let (x1, y1, z1) = (hi[0], hi[1], hi[2]);
        let faces: [(Direction, [[f32; 3]; 4]); 6] = [
            (
                Direction::Down,
                [[x0, y0, z1], [x0, y0, z0], [x1, y0, z0], [x1, y0, z1]],
            ),
            (
                Direction::Up,
                [[x0, y1, z0], [x0, y1, z1], [x1, y1, z1], [x1, y1, z0]],
            ),
            (
                Direction::North,
                [[x1, y0, z0], [x0, y0, z0], [x0, y1, z0], [x1, y1, z0]],
            ),
            (
                Direction::South,
                [[x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]],
            ),
            (
                Direction::West,
                [[x0, y0, z0], [x0, y0, z1], [x0, y1, z1], [x0, y1, z0]],
            ),
            (
                Direction::East,
                [[x1, y0, z1], [x1, y0, z0], [x1, y1, z0], [x1, y1, z1]],
            ),
        ];
        let uvs = vanilla_box_face_uvs(size.map(|v| v * 16.0), box_uv);
        for (direction, positions) in faces {
            self.push(positions, uvs[direction as usize], tint_index);
        }
    }

    /// Translate the whole mesh by `off`.
    pub fn translate(&mut self, off: [f32; 3]) {
        for q in &mut self.quads {
            for p in &mut q.positions {
                p[0] += off[0];
                p[1] += off[1];
                p[2] += off[2];
            }
        }
    }

    /// Apply `p' = M * (p - pivot) + target` to positions and `n' = M * n`
    /// (renormalized) to normals. `M` should be a rotation or a
    /// rotation-times-uniform-scale product so winding and outwardness are
    /// preserved.
    pub fn affine(&mut self, m: [[f32; 3]; 3], pivot: [f32; 3], target: [f32; 3]) {
        for q in &mut self.quads {
            for p in &mut q.positions {
                let u = [p[0] - pivot[0], p[1] - pivot[1], p[2] - pivot[2]];
                *p = [
                    target[0] + m[0][0] * u[0] + m[0][1] * u[1] + m[0][2] * u[2],
                    target[1] + m[1][0] * u[0] + m[1][1] * u[1] + m[1][2] * u[2],
                    target[2] + m[2][0] * u[0] + m[2][1] * u[1] + m[2][2] * u[2],
                ];
            }
            let n = [
                m[0][0] * q.normal[0] + m[0][1] * q.normal[1] + m[0][2] * q.normal[2],
                m[1][0] * q.normal[0] + m[1][1] * q.normal[1] + m[1][2] * q.normal[2],
                m[2][0] * q.normal[0] + m[2][1] * q.normal[1] + m[2][2] * q.normal[2],
            ];
            q.normal = normalize_or(n, q.normal);
        }
    }
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add_scaled(a: [f32; 3], u: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] + u[0] * s, a[1] + u[1] * s, a[2] + u[2] * s]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn norm(a: [f32; 3]) -> f32 {
    dot(a, a).sqrt()
}

fn normalize_or(a: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let l = norm(a);
    if l > 1e-12 {
        [a[0] / l, a[1] / l, a[2] / l]
    } else {
        fallback
    }
}

/// Outward normal of a CCW-wound convex quad, or `None` when degenerate.
fn quad_normal(p: &[[f32; 3]; 4]) -> Option<[f32; 3]> {
    let n = cross(sub(p[1], p[0]), sub(p[2], p[0]));
    let l = norm(n);
    (l > 1e-12).then(|| [n[0] / l, n[1] / l, n[2] / l])
}

/// A beam/frustum between two rectangular cross-sections. `u*`/`v*` are the
/// half-extent edge vectors of each end ring; `c1 - c0` is the beam axis.
struct Frustum {
    c0: [f32; 3],
    c1: [f32; 3],
    u0: [f32; 3],
    v0: [f32; 3],
    u1: [f32; 3],
    v1: [f32; 3],
}

/// Model-projected UVs for one frustum face: each vertex's UV is its actual
/// block-local position projected onto the face's dominant axis plane and
/// clamped to `0..=1`, the same projection a block-model baker applies to
/// element faces. Side faces map `(u, v) = (horizontal tangent, 1 - y)` —
/// `u` increases toward the viewer's right and `v = 0` sits at the texture
/// top — while horizontal faces map `(u, v) = (x, z)`. A centred fixture
/// therefore samples the centre of its texture instead of anchoring every
/// face at the `(0, 0)` corner.
fn projected_face_uvs(p: &[[f32; 3]; 4]) -> [[f32; 2]; 4] {
    let n = quad_normal(p).unwrap_or([0.0, 0.0, 1.0]);
    let (ax, ay, az) = (n[0].abs(), n[1].abs(), n[2].abs());
    let uv_at = |pt: [f32; 3]| -> [f32; 2] {
        let uv = if ay >= ax && ay >= az {
            [pt[0], pt[2]]
        } else if az >= ax {
            // Normal mostly +/-z: `u` along x, mirrored on the north (-z)
            // side so the texture is never seen backwards.
            [
                if n[2] < 0.0 { 1.0 - pt[0] } else { pt[0] },
                1.0 - pt[1],
            ]
        } else {
            // Normal mostly +/-x: `u` along z, mirrored on the east (+x)
            // side so the texture is never seen backwards.
            [
                if n[0] > 0.0 { 1.0 - pt[2] } else { pt[2] },
                1.0 - pt[1],
            ]
        };
        [uv[0].clamp(0.0, 1.0), uv[1].clamp(0.0, 1.0)]
    };
    let mut uv = [[0.0; 2]; 4];
    for (i, pt) in p.iter().enumerate() {
        uv[i] = uv_at(*pt);
    }
    uv
}

/// Emits one frustum: 4 side quads + 2 end caps, all outward-CCW. Equal end
/// widths produce an ordinary (possibly sloped) box; shrunken ends produce a
/// tapered pixel-art facet.
fn emit_frustum(mesh: &mut ExtrudedMesh, f: &Frustum, tint_index: i32) {
    const SIGNS: [(f32, f32); 4] = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
    let axis = sub(f.c1, f.c0);
    // Keep (u, v, axis) right-handed so the ring order below faces outward.
    let flip = dot(cross(f.u0, f.v0), axis) < 0.0;
    let neg = |v: [f32; 3]| [-v[0], -v[1], -v[2]];
    let (u0, u1) = if flip { (neg(f.u0), neg(f.u1)) } else { (f.u0, f.u1) };

    let ring = |c: [f32; 3], u: [f32; 3], v: [f32; 3]| -> [[f32; 3]; 4] {
        let mut r = [[0.0; 3]; 4];
        for (i, &(a, b)) in SIGNS.iter().enumerate() {
            r[i] = add_scaled(add_scaled(c, u, a), v, b);
        }
        r
    };
    let r0 = ring(f.c0, u0, f.v0);
    let r1 = ring(f.c1, u1, f.v1);

    for i in 0..4 {
        let j = (i + 1) % 4;
        let positions = [r0[i], r0[j], r1[j], r1[i]];
        mesh.push(positions, projected_face_uvs(&positions), tint_index);
    }
    let cap1 = [r1[0], r1[1], r1[2], r1[3]];
    mesh.push(cap1, projected_face_uvs(&cap1), tint_index);
    let cap0 = [r0[3], r0[2], r0[1], r0[0]];
    mesh.push(cap0, projected_face_uvs(&cap0), tint_index);
}

/// Emits an axis-aligned box (`from`/`to` corners), all six faces outward.
/// Every face's UVs are projected from its actual `[from, to]` coordinates
/// (clamped to `0..=1`) via [`projected_face_uvs`], so a small centred box
/// samples the centre of its texture rather than the `(0, 0)` corner.
fn push_box(mesh: &mut ExtrudedMesh, from: [f32; 3], to: [f32; 3], tint_index: i32) {
    let cx = (from[0] + to[0]) * 0.5;
    let cz = (from[2] + to[2]) * 0.5;
    let (y0, y1) = (from[1].min(to[1]), from[1].max(to[1]));
    let hx = (to[0] - from[0]).abs() * 0.5;
    let hz = (to[2] - from[2]).abs() * 0.5;
    emit_frustum(
        mesh,
        &Frustum {
            c0: [cx, y0, cz],
            c1: [cx, y1, cz],
            u0: [hx, 0.0, 0.0],
            v0: [0.0, 0.0, -hz],
            u1: [hx, 0.0, 0.0],
            v1: [0.0, 0.0, -hz],
        },
        tint_index,
    );
}

/// Emits a tapered "pixel crystal" spike: a frustum from `base` along `dir`
/// for `len` blocks, shrinking from width `w0` to `w1`.
fn emit_spike(
    mesh: &mut ExtrudedMesh,
    base: [f32; 3],
    dir: [f32; 3],
    len: f32,
    w0: f32,
    w1: f32,
    tint_index: i32,
) {
    let d = normalize_or(dir, [0.0, 1.0, 0.0]);
    let seed = if d[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
    let u = normalize_or(cross(d, seed), [1.0, 0.0, 0.0]);
    // u x v = d holds exactly for v = d x u with unit u perpendicular to d.
    let v = normalize_or(cross(d, u), [0.0, 0.0, 1.0]);
    // Tilted spikes have base rings that are not flush with the floor; lift
    // the base just enough that no ring vertex dips below y = 0.
    let lift = w0 * 0.5 * (u[1].abs() + v[1].abs());
    let base = [base[0], base[1].max(lift), base[2]];
    let s = |v: [f32; 3], k: f32| [v[0] * k, v[1] * k, v[2] * k];
    emit_frustum(
        mesh,
        &Frustum {
            c0: base,
            c1: add_scaled(base, d, len),
            u0: s(u, w0 * 0.5),
            v0: s(v, w0 * 0.5),
            u1: s(u, w1 * 0.5),
            v1: s(v, w1 * 0.5),
        },
        tint_index,
    );
}

/// Emits a horizontal beam with a rectangular cross-section (`w` across the
/// track plane, `h` tall) between two points — used for rail bars and ties.
fn emit_beam(
    mesh: &mut ExtrudedMesh,
    c0: [f32; 3],
    c1: [f32; 3],
    w: f32,
    h: f32,
    tint_index: i32,
) {
    let d = sub(c1, c0);
    let perp = normalize_or(cross(d, [0.0, 1.0, 0.0]), [0.0, 0.0, 1.0]);
    let s = |v: [f32; 3], k: f32| [v[0] * k, v[1] * k, v[2] * k];
    emit_frustum(
        mesh,
        &Frustum {
            c0,
            c1,
            u0: s(perp, w * 0.5),
            v0: [0.0, h * 0.5, 0.0],
            u1: s(perp, w * 0.5),
            v1: [0.0, h * 0.5, 0.0],
        },
        tint_index,
    );
}

/// `M * v` for `M = R_y(k * 90 degrees)` about the block centre column.
fn yaw_matrix(quarter_turns: i32) -> [[f32; 3]; 3] {
    match quarter_turns.rem_euclid(4) {
        0 => [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        1 => [[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]],
        2 => [[-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]],
        _ => [[0.0, 0.0, -1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]],
    }
}

/// Rotate a mesh by `k` quarter turns about the block-centre vertical axis.
fn yaw(mesh: &mut ExtrudedMesh, quarter_turns: i32) {
    if quarter_turns.rem_euclid(4) == 0 {
        return;
    }
    mesh.affine(
        yaw_matrix(quarter_turns),
        [0.5, 0.0, 0.5],
        [0.5, 0.0, 0.5],
    );
}

/// Rotation matrix mapping local up-space (`+Y` = growth direction, base at
/// the `y = 0` face) onto the attachment direction of a wall/floor/ceiling
/// fixture. Only 90-degree rotations, so facets stay axis-aligned.
fn direction_rotation(dir: Direction) -> [[f32; 3]; 3] {
    match dir {
        Direction::Up => [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        Direction::Down => [[1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, -1.0]],
        Direction::North => [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]],
        Direction::South => [[1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]],
        Direction::East => [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
        Direction::West => [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
    }
}

/// Deterministic per-block micro-offset (in `+/- JITTER_AMP`) from an integer
/// position hash — no RNG, no clock, stable across rebuilds.
fn block_jitter(block: [i32; 3]) -> [f32; 2] {
    let mut h = (block[0] as u32).wrapping_mul(0x8da6_b343)
        ^ (block[1] as u32).wrapping_mul(0xd816_3841)
        ^ (block[2] as u32).wrapping_mul(0xcb1a_b31f);
    h ^= h >> 15;
    h = h.wrapping_mul(0x9e37_79b9);
    h ^= h >> 13;
    let jx = ((h & 0xff) as f32 / 255.0 - 0.5) * 2.0 * JITTER_AMP;
    let jz = (((h >> 8) & 0xff) as f32 / 255.0 - 0.5) * 2.0 * JITTER_AMP;
    [jx, jz]
}

// ---------------------------------------------------------------------------
// Generic texel-grid sprite extruder
// ---------------------------------------------------------------------------

/// Largest sprite dimension [`extrude_alpha_mask`] accepts: covers the
/// classic 16x16 packs and 32/64-texel HD packs while staying bounded.
pub const MAX_MASK_DIMENSION: usize = 128;

/// Extrudes a `width x height` alpha/opacity mask (`alpha[y * width + x]`,
/// row 0 = sprite top) into a plate `t` blocks thick lying in `z in [0, t]`.
///
/// Front and back faces are greedy-merged over the opaque mask; side rim
/// quads are emitted only along opaque->transparent boundaries and merged
/// into runs, so hidden interior faces never exist. A single opaque texel
/// yields exactly 6 quads; a solid sprite yields exactly 6 quads. Works for
/// any vanilla or modded sprite mask — no hand-authored JSON needed.
///
/// `width`/`height` must each be in `1..=128` and `alpha.len()` must equal
/// `width * height`; anything else fails closed to an empty mesh. `t` is
/// clamped to `0..=1`; `TEXEL`-scale thickness remains the caller's choice.
pub fn extrude_alpha_mask(width: usize, height: usize, alpha: &[u8], t: f32) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0
        || width == 0
        || height == 0
        || width > MAX_MASK_DIMENSION
        || height > MAX_MASK_DIMENSION
        || alpha.len() != width * height
    {
        return mesh;
    }
    let texel_w = 1.0 / width as f32;
    let texel_h = 1.0 / height as f32;
    let opaque = |x: usize, y: usize| alpha[y * width + x] >= ALPHA_CUTOFF;

    // Greedy-merge opaque rectangles; emit front + back faces per rectangle.
    let mut done = vec![false; width * height];
    for ty in 0..height {
        for tx in 0..width {
            if !opaque(tx, ty) || done[ty * width + tx] {
                continue;
            }
            let mut w = 1usize;
            while tx + w < width && opaque(tx + w, ty) && !done[ty * width + tx + w] {
                w += 1;
            }
            let mut h = 1usize;
            'grow: while ty + h < height {
                for xx in tx..tx + w {
                    if !opaque(xx, ty + h) || done[(ty + h) * width + xx] {
                        break 'grow;
                    }
                }
                h += 1;
            }
            for yy in ty..ty + h {
                for xx in tx..tx + w {
                    done[yy * width + xx] = true;
                }
            }
            let x0 = tx as f32 * texel_w;
            let x1 = (tx + w) as f32 * texel_w;
            let y_hi = 1.0 - ty as f32 * texel_h;
            let y_lo = 1.0 - (ty + h) as f32 * texel_h;
            let (u0, u1) = (x0, x1);
            let (v0, v1) = (ty as f32 * texel_h, (ty + h) as f32 * texel_h);
            // Front (z = 0, normal -Z); UVs mirrored like vanilla's far side.
            mesh.push(
                [
                    [x0, y_lo, 0.0],
                    [x0, y_hi, 0.0],
                    [x1, y_hi, 0.0],
                    [x1, y_lo, 0.0],
                ],
                [[u0, v1], [u0, v0], [u1, v0], [u1, v1]],
                -1,
            );
            // Back (z = t, normal +Z).
            mesh.push(
                [
                    [x0, y_lo, t],
                    [x1, y_lo, t],
                    [x1, y_hi, t],
                    [x0, y_hi, t],
                ],
                [[u0, v1], [u1, v1], [u1, v0], [u0, v0]],
                -1,
            );
        }
    }

    // Vertical rims: per column, runs of cells whose left/right neighbour is
    // transparent merge into one quad each. UVs sample inside column `tx`
    // (`tx * texel_w .. (tx + 1) * texel_w`) so the rim shows the texels it
    // bounds instead of the sprite's transparent left margin.
    for tx in 0..width {
        for &left_side in &[true, false] {
            let mut run: Option<usize> = None;
            for ty in 0..=height {
                let edge = ty < height
                    && opaque(tx, ty)
                    && if left_side {
                        tx == 0 || !opaque(tx - 1, ty)
                    } else {
                        tx == width - 1 || !opaque(tx + 1, ty)
                    };
                match (edge, run) {
                    (true, None) => run = Some(ty),
                    (false, Some(start)) => {
                        let x_e = if left_side {
                            tx as f32 * texel_w
                        } else {
                            (tx + 1) as f32 * texel_w
                        };
                        let y_hi = 1.0 - start as f32 * texel_h;
                        let y_lo = 1.0 - ty as f32 * texel_h;
                        let (v0, v1) = (start as f32 * texel_h, ty as f32 * texel_h);
                        let (u0, u1) = ((tx as f32 + 0.25) * texel_w, (tx as f32 + 0.75) * texel_w);
                        let quad = if left_side {
                            [
                                [x_e, y_lo, t],
                                [x_e, y_hi, t],
                                [x_e, y_hi, 0.0],
                                [x_e, y_lo, 0.0],
                            ]
                        } else {
                            [
                                [x_e, y_lo, 0.0],
                                [x_e, y_hi, 0.0],
                                [x_e, y_hi, t],
                                [x_e, y_lo, t],
                            ]
                        };
                        mesh.push(quad, [[u0, v1], [u0, v0], [u1, v0], [u1, v1]], -1);
                        run = None;
                    }
                    _ => {}
                }
            }
        }
    }

    // Horizontal rims: per row, runs of cells whose top/bottom neighbour is
    // transparent merge into one quad each. UVs sample inside row `ty`
    // (`ty * texel_h .. (ty + 1) * texel_h`) so the rim shows the texels it
    // bounds instead of the sprite's transparent top margin.
    for ty in 0..height {
        for &top_side in &[true, false] {
            let mut run: Option<usize> = None;
            for tx in 0..=width {
                let edge = tx < width
                    && opaque(tx, ty)
                    && if top_side {
                        ty == 0 || !opaque(tx, ty - 1)
                    } else {
                        ty == height - 1 || !opaque(tx, ty + 1)
                    };
                match (edge, run) {
                    (true, None) => run = Some(tx),
                    (false, Some(start)) => {
                        let y_e = if top_side {
                            1.0 - ty as f32 * texel_h
                        } else {
                            1.0 - (ty + 1) as f32 * texel_h
                        };
                        let x0 = start as f32 * texel_w;
                        let x1 = tx as f32 * texel_w;
                        let (v0, v1) = ((ty as f32 + 0.25) * texel_h, (ty as f32 + 0.75) * texel_h);
                        let (quad, uvs) = if top_side {
                            (
                                [
                                    [x0, y_e, 0.0],
                                    [x0, y_e, t],
                                    [x1, y_e, t],
                                    [x1, y_e, 0.0],
                                ],
                                [[x0, v0], [x0, v1], [x1, v1], [x1, v0]],
                            )
                        } else {
                            (
                                [
                                    [x0, y_e, 0.0],
                                    [x1, y_e, 0.0],
                                    [x1, y_e, t],
                                    [x0, y_e, t],
                                ],
                                [[x0, v0], [x1, v0], [x1, v1], [x0, v1]],
                            )
                        };
                        mesh.push(quad, uvs, -1);
                        run = None;
                    }
                    _ => {}
                }
            }
        }
    }

    mesh
}

/// Extrudes a `16x16` alpha/opacity mask (`alpha[y * 16 + x]`, row 0 =
/// sprite top) into a plate `t` blocks thick lying in `z in [0, t]`.
///
/// Dedicated bitboard implementation of [`extrude_alpha_mask`]'s contract
/// for the classic sprite size: occupancy, visited state and all four rim
/// edge sets are `[u16; 16]` stack arrays (`row & !(row << 1)` for left
/// edges, `row & !(row >> 1)` for right, `row[y] & !row[y - 1]` for top),
/// so the whole extrusion runs with zero heap allocation beyond the output
/// quad list itself. Quad output is bit-identical to the generic path.
pub fn extrude_alpha_mask_16x16(alpha: &[u8; 256], t: f32) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 {
        return mesh;
    }
    // Bit x of row y is the texel at alpha[y * 16 + x].
    let mut rows = [0u16; 16];
    for (y, row) in rows.iter_mut().enumerate() {
        let mut bits = 0u16;
        for (x, &a) in alpha[y * 16..y * 16 + 16].iter().enumerate() {
            if a >= ALPHA_CUTOFF {
                bits |= 1 << x;
            }
        }
        *row = bits;
    }
    let opaque = |x: usize, y: usize| (rows[y] >> x) & 1 != 0;

    // Greedy-merge opaque rectangles; emit front + back faces per rectangle.
    let mut done = [0u16; 16];
    for ty in 0..16 {
        for tx in 0..16 {
            if !opaque(tx, ty) || done[ty] & (1 << tx) != 0 {
                continue;
            }
            let mut w = 1usize;
            while tx + w < 16 && opaque(tx + w, ty) && done[ty] & (1 << (tx + w)) == 0 {
                w += 1;
            }
            let mut h = 1usize;
            'grow: while ty + h < 16 {
                for xx in tx..tx + w {
                    if !opaque(xx, ty + h) || done[ty + h] & (1 << xx) != 0 {
                        break 'grow;
                    }
                }
                h += 1;
            }
            let span = (((1u32 << w) - 1) << tx) as u16;
            for row in done.iter_mut().take(ty + h).skip(ty) {
                *row |= span;
            }
            let x0 = tx as f32 * TEXEL;
            let x1 = (tx + w) as f32 * TEXEL;
            let y_hi = 1.0 - ty as f32 * TEXEL;
            let y_lo = 1.0 - (ty + h) as f32 * TEXEL;
            let (u0, u1) = (x0, x1);
            let (v0, v1) = (ty as f32 * TEXEL, (ty + h) as f32 * TEXEL);
            // Front (z = 0, normal -Z); UVs mirrored like vanilla's far side.
            mesh.push(
                [
                    [x0, y_lo, 0.0],
                    [x0, y_hi, 0.0],
                    [x1, y_hi, 0.0],
                    [x1, y_lo, 0.0],
                ],
                [[u0, v1], [u0, v0], [u1, v0], [u1, v1]],
                -1,
            );
            // Back (z = t, normal +Z).
            mesh.push(
                [
                    [x0, y_lo, t],
                    [x1, y_lo, t],
                    [x1, y_hi, t],
                    [x0, y_hi, t],
                ],
                [[u0, v1], [u1, v1], [u1, v0], [u0, v0]],
                -1,
            );
        }
    }

    // Rim edge sets as bitboards: a bit is set where the texel is opaque
    // and the neighbour in that direction is transparent or absent.
    let mut left_edge = [0u16; 16];
    let mut right_edge = [0u16; 16];
    let mut top_edge = [0u16; 16];
    let mut bottom_edge = [0u16; 16];
    for y in 0..16 {
        left_edge[y] = rows[y] & !(rows[y] << 1);
        right_edge[y] = rows[y] & !(rows[y] >> 1);
        top_edge[y] = rows[y] & !(if y == 0 { 0 } else { rows[y - 1] });
        bottom_edge[y] = rows[y] & !(if y == 15 { 0 } else { rows[y + 1] });
    }

    // Vertical rims: per column, runs of edge cells merge into one quad
    // each. UVs sample inside column `tx` so the rim shows the texels it
    // bounds instead of the sprite's transparent left margin.
    for tx in 0..16 {
        let bit = 1u16 << tx;
        for &left_side in &[true, false] {
            let edges = if left_side { &left_edge } else { &right_edge };
            let mut run: Option<usize> = None;
            for (ty, edge_bits) in edges
                .iter()
                .copied()
                .chain(std::iter::once(0u16))
                .enumerate()
            {
                let edge = edge_bits & bit != 0;
                match (edge, run) {
                    (true, None) => run = Some(ty),
                    (false, Some(start)) => {
                        let x_e = if left_side {
                            tx as f32 * TEXEL
                        } else {
                            (tx + 1) as f32 * TEXEL
                        };
                        let y_hi = 1.0 - start as f32 * TEXEL;
                        let y_lo = 1.0 - ty as f32 * TEXEL;
                        let (v0, v1) = (start as f32 * TEXEL, ty as f32 * TEXEL);
                        let (u0, u1) = ((tx as f32 + 0.25) * TEXEL, (tx as f32 + 0.75) * TEXEL);
                        let quad = if left_side {
                            [
                                [x_e, y_lo, t],
                                [x_e, y_hi, t],
                                [x_e, y_hi, 0.0],
                                [x_e, y_lo, 0.0],
                            ]
                        } else {
                            [
                                [x_e, y_lo, 0.0],
                                [x_e, y_hi, 0.0],
                                [x_e, y_hi, t],
                                [x_e, y_lo, t],
                            ]
                        };
                        mesh.push(quad, [[u0, v1], [u0, v0], [u1, v0], [u1, v1]], -1);
                        run = None;
                    }
                    _ => {}
                }
            }
        }
    }

    // Horizontal rims: per row, runs of edge cells merge into one quad
    // each. UVs sample inside row `ty`.
    for (ty, (&top_row, &bottom_row)) in top_edge.iter().zip(bottom_edge.iter()).enumerate() {
        for &top_side in &[true, false] {
            let row = if top_side { top_row } else { bottom_row };
            let mut run: Option<usize> = None;
            for tx in 0..=16 {
                let edge = tx < 16 && row & (1 << tx) != 0;
                match (edge, run) {
                    (true, None) => run = Some(tx),
                    (false, Some(start)) => {
                        let y_e = if top_side {
                            1.0 - ty as f32 * TEXEL
                        } else {
                            1.0 - (ty + 1) as f32 * TEXEL
                        };
                        let x0 = start as f32 * TEXEL;
                        let x1 = tx as f32 * TEXEL;
                        let (v0, v1) = ((ty as f32 + 0.25) * TEXEL, (ty as f32 + 0.75) * TEXEL);
                        let (quad, uvs) = if top_side {
                            (
                                [
                                    [x0, y_e, 0.0],
                                    [x0, y_e, t],
                                    [x1, y_e, t],
                                    [x1, y_e, 0.0],
                                ],
                                [[x0, v0], [x0, v1], [x1, v1], [x1, v0]],
                            )
                        } else {
                            (
                                [
                                    [x0, y_e, 0.0],
                                    [x1, y_e, 0.0],
                                    [x1, y_e, t],
                                    [x0, y_e, t],
                                ],
                                [[x0, v0], [x1, v0], [x1, v1], [x0, v1]],
                            )
                        };
                        mesh.push(quad, uvs, -1);
                        run = None;
                    }
                    _ => {}
                }
            }
        }
    }

    mesh
}

// ---------------------------------------------------------------------------
// Cross-plane crops / flora
// ---------------------------------------------------------------------------

/// Blade arrangement for a cross-plane plant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CrossLayout {
    /// Two intersecting diagonal blades (45 degrees / 135 degrees), the
    /// classic flower/grass cross.
    Diagonal,
    /// Four axis-parallel blades in a `#` grid, the classic wheat/carrot
    /// crop field layout.
    HashGrid,
}

/// Builds a 3D cross mesh from any `16x16` sprite alpha mask: the mask is
/// extruded one texel thick and arranged into blades per `layout`, with a
/// deterministic sub-texel offset derived from `block` so neighbouring plants
/// do not z-fight identically. All geometry stays strictly inside `0..=1`.
pub fn build_3d_cross_mesh(
    alpha: &[u8; 256],
    layout: CrossLayout,
    block: [i32; 3],
) -> ExtrudedMesh {
    let sprite = extrude_alpha_mask_16x16(alpha, TEXEL);
    let mut mesh = ExtrudedMesh::new();
    let [jx, jz] = block_jitter(block);
    match layout {
        CrossLayout::Diagonal => {
            let c = FRAC_1_SQRT_2;
            // Blade length chosen so rotated corners plus the jitter margin
            // still land strictly inside the block.
            let s = 2.0 * SQRT_2 * (0.5 - JITTER_AMP - 0.01) - TEXEL;
            for (bi, &sgn) in [1.0f32, -1.0].iter().enumerate() {
                // The two diagonal blades intersect at the block centre;
                // lift the second one by `+0.0005` and shrink its height by
                // `0.001` (y -> 0.0005 + 0.999 * y) so their faces never sit
                // coplanar while every vertex stays inside `0..=1`.
                let (y_row, y_target) = if bi == 1 {
                    ([0.0, 0.999, 0.0], 0.0005)
                } else {
                    ([0.0, 1.0, 0.0], 0.0)
                };
                let m = [
                    [s * c, 0.0, sgn * c],
                    y_row,
                    [-sgn * s * c, 0.0, c],
                ];
                let mut blade = sprite.clone();
                blade.affine(m, [0.5, 0.0, TEXEL * 0.5], [0.5 + jx, y_target, 0.5 + jz]);
                mesh.append(&blade);
            }
        }
        CrossLayout::HashGrid => {
            let d = 1.0 / 6.0;
            // Blades span slightly less than the full block so the jitter
            // shift can never push a vertex outside `0..=1`.
            let s = 1.0 - 2.0 * JITTER_AMP - 0.02;
            // The perpendicular `#` blades intersect at four crossings; lift
            // the Z-spanning pair by `+0.0005` and shrink their height by
            // `0.001` (`y -> 0.0005 + 0.999 * y`) so their horizontal rim faces
            // never sit coplanar while every vertex stays inside `0..=1`.
            let rot90_scaled = [[0.0, 0.0, 1.0], [0.0, 0.999, 0.0], [-s, 0.0, 0.0]];
            for &sgn in &[1.0f32, -1.0] {
                let mut a = sprite.clone();
                a.affine(
                    [[s, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                    [0.5, 0.0, TEXEL * 0.5],
                    [0.5 + jx, 0.0, 0.5 + sgn * d + jz],
                );
                mesh.append(&a);
                let mut b = sprite.clone();
                b.affine(
                    rot90_scaled,
                    [0.5, 0.0, TEXEL * 0.5],
                    [0.5 + sgn * d + jx, 0.0005, 0.5 + jz],
                );
                mesh.append(&b);
            }
        }
    }
    mesh
}

// ---------------------------------------------------------------------------
// Crystals: amethyst buds / clusters, dripstone, sea pickles
// ---------------------------------------------------------------------------

/// Growth stage of a crystal formation; scales height, width and spike count.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CrystalStage {
    SmallBud,
    MediumBud,
    LargeBud,
    Cluster,
}

/// Builds a stepped pixel-art crystal prism cluster whose base sits on the
/// face opposite `facing` and points along `facing` (matching the attachment
/// convention of buds/dripstone). Facets are flat, axis-aligned or 45-ish
/// degree surfaces — blocky, never smooth.
pub fn build_3d_crystal_mesh(stage: CrystalStage, facing: Direction) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    let centre = [0.5, 0.0, 0.5];
    match stage {
        CrystalStage::SmallBud => emit_spike(&mut mesh, centre, [0.0, 1.0, 0.0], 0.22, 0.20, 0.06, -1),
        CrystalStage::MediumBud => {
            emit_spike(&mut mesh, centre, [0.0, 1.0, 0.0], 0.34, 0.26, 0.08, -1)
        }
        CrystalStage::LargeBud => {
            emit_spike(&mut mesh, centre, [0.0, 1.0, 0.0], 0.48, 0.34, 0.10, -1)
        }
        CrystalStage::Cluster => {
            emit_spike(&mut mesh, centre, [0.0, 1.0, 0.0], 0.80, 0.42, 0.14, -1);
            // Four shorter tilted side spikes — the iconic cluster silhouette.
            for &(sx, sz) in &[(1.0f32, 0.0f32), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                emit_spike(
                    &mut mesh,
                    [0.5 + sx * 0.13, 0.0, 0.5 + sz * 0.13],
                    [sx * 0.55, 1.0, sz * 0.55],
                    0.40,
                    0.18,
                    0.05,
                    -1,
                );
            }
        }
    }
    if facing != Direction::Up {
        mesh.affine(direction_rotation(facing), [0.5, 0.5, 0.5], [0.5, 0.5, 0.5]);
    }
    mesh
}

// ---------------------------------------------------------------------------
// Rails & ladders
// ---------------------------------------------------------------------------

/// Vanilla rail shapes the 3D upgrade knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RailShape {
    NorthSouth,
    EastWest,
    AscendingNorth,
    AscendingSouth,
    AscendingEast,
    AscendingWest,
    CurveSouthEast,
    CurveSouthWest,
    CurveNorthWest,
    CurveNorthEast,
}

const RAIL_GAUGE: f32 = 0.21875;
const RAIL_BAR_W: f32 = 0.125;
const RAIL_BAR_H: f32 = 0.125;
const RAIL_BAR_Y: f32 = 0.10;
const RAIL_TIE_W: f32 = 0.15;
const RAIL_TIE_H: f32 = 0.07;
const RAIL_TIE_Y: f32 = 0.035;
/// Tiny lift applied to curved-rail chord beams so their horizontal faces
/// never share a plane with the straight segments they join.
const RAIL_CHORD_LIFT: f32 = 0.0005;

/// Straight east-west track: two raised bars plus five sleepers.
fn rail_straight_ew(mesh: &mut ExtrudedMesh, tint: i32) {
    for &sgn in &[1.0f32, -1.0] {
        let z = 0.5 + sgn * RAIL_GAUGE;
        emit_beam(mesh, [0.01, RAIL_BAR_Y, z], [0.99, RAIL_BAR_Y, z], RAIL_BAR_W, RAIL_BAR_H, tint);
    }
    for i in 0..5 {
        let x = 0.10 + i as f32 * 0.20;
        emit_beam(
            mesh,
            [x, RAIL_TIE_Y, 0.06],
            [x, RAIL_TIE_Y, 0.94],
            RAIL_TIE_W,
            RAIL_TIE_H,
            -1,
        );
    }
}

/// Ascending track rising toward +X; stepped sleepers keep it pixel-art.
fn rail_ascending_east(mesh: &mut ExtrudedMesh, tint: i32) {
    for &sgn in &[1.0f32, -1.0] {
        let z = 0.5 + sgn * RAIL_GAUGE;
        emit_beam(mesh, [0.01, 0.12, z], [0.99, 0.92, z], RAIL_BAR_W, RAIL_BAR_H, tint);
    }
    for i in 0..6 {
        let x = 0.08 + i as f32 * 0.164;
        let y = RAIL_TIE_Y + x * 0.82;
        emit_beam(mesh, [x, y, 0.10], [x, y, 0.90], RAIL_TIE_W, RAIL_TIE_H, -1);
    }
}

/// 90-degree bend joining the south edge midpoint to the east edge midpoint:
/// each rail is a straight segment, a 45-degree chord, then another straight.
fn rail_curve_se(mesh: &mut ExtrudedMesh, tint: i32) {
    let (inner, outer) = (0.5 - RAIL_GAUGE, 0.5 + RAIL_GAUGE);
    // The chord beams cross the straight segments' end caps; lift them by
    // `RAIL_CHORD_LIFT` so their top/bottom faces never share a plane with
    // the straights' (coplanar overlap would z-fight).
    let chord_y = RAIL_BAR_Y + RAIL_CHORD_LIFT;
    // Inner rail hugs the block centre.
    emit_beam(mesh, [inner, RAIL_BAR_Y, 0.99], [inner, RAIL_BAR_Y, 0.60], RAIL_BAR_W, RAIL_BAR_H, tint);
    emit_beam(mesh, [inner, chord_y, 0.60], [0.60, chord_y, inner], RAIL_BAR_W, RAIL_BAR_H, tint);
    emit_beam(mesh, [0.60, RAIL_BAR_Y, inner], [0.99, RAIL_BAR_Y, inner], RAIL_BAR_W, RAIL_BAR_H, tint);
    // Outer rail bends tighter, hugging the block corner: short legs plus a
    // small chord. The previous wide chord forced both legs to span the
    // `(outer, outer)` corner square, where they overlapped volumetrically
    // and shared coplanar top/bottom faces (z-fighting).
    emit_beam(mesh, [outer, RAIL_BAR_Y, 0.99], [outer, RAIL_BAR_Y, 0.80], RAIL_BAR_W, RAIL_BAR_H, tint);
    emit_beam(mesh, [outer, chord_y, 0.80], [0.80, chord_y, outer], RAIL_BAR_W, RAIL_BAR_H, tint);
    emit_beam(mesh, [0.80, RAIL_BAR_Y, outer], [0.99, RAIL_BAR_Y, outer], RAIL_BAR_W, RAIL_BAR_H, tint);
    // Ties: one per straight leg plus a diagonal tie under the bend. Both
    // straight ties stop at `0.86 - RAIL_TIE_W` so their half-widths never
    // overlap near the `(0.86, 0.86)` corner — overlapping sleepers would
    // share coplanar top/bottom faces and z-fight.
    let tie_end = 0.86 - RAIL_TIE_W;
    emit_beam(mesh, [0.15, RAIL_TIE_Y, 0.86], [tie_end, RAIL_TIE_Y, 0.86], RAIL_TIE_W, RAIL_TIE_H, -1);
    emit_beam(mesh, [0.86, RAIL_TIE_Y, 0.15], [0.86, RAIL_TIE_Y, tie_end], RAIL_TIE_W, RAIL_TIE_H, -1);
    emit_beam(mesh, [0.30, RAIL_TIE_Y, 0.30], [0.70, RAIL_TIE_Y, 0.70], RAIL_TIE_W, RAIL_TIE_H, -1);
}

/// Builds a raised-bar 3D rail (metal bars tinted `1` when `powered`,
/// wooden sleepers untinted) for `shape`.
pub fn build_3d_rail_mesh(shape: RailShape, powered: bool) -> ExtrudedMesh {
    let tint = i32::from(powered);
    let mut mesh = ExtrudedMesh::new();
    let turns = match shape {
        RailShape::EastWest => {
            rail_straight_ew(&mut mesh, tint);
            0
        }
        RailShape::NorthSouth => {
            rail_straight_ew(&mut mesh, tint);
            1
        }
        RailShape::AscendingEast => {
            rail_ascending_east(&mut mesh, tint);
            0
        }
        RailShape::AscendingNorth => {
            rail_ascending_east(&mut mesh, tint);
            1
        }
        RailShape::AscendingWest => {
            rail_ascending_east(&mut mesh, tint);
            2
        }
        RailShape::AscendingSouth => {
            rail_ascending_east(&mut mesh, tint);
            3
        }
        RailShape::CurveSouthEast => {
            rail_curve_se(&mut mesh, tint);
            0
        }
        RailShape::CurveNorthEast => {
            rail_curve_se(&mut mesh, tint);
            1
        }
        RailShape::CurveNorthWest => {
            rail_curve_se(&mut mesh, tint);
            2
        }
        RailShape::CurveSouthWest => {
            rail_curve_se(&mut mesh, tint);
            3
        }
    };
    yaw(&mut mesh, turns);
    mesh
}

/// Builds a 3D ladder: two stiles plus four rungs as a thin plate against
/// the wall *opposite* `facing` — vanilla `facing` names the direction the
/// ladder faces (and the direction a player faces while climbing), so
/// `North` attaches to the south wall (`z = 1.0 - depth .. 1.0`) and fronts
/// north, `South` attaches to the north wall, and so on. `Up`/`Down` are
/// not valid wall facings and fall back to `North`/`South`.
pub fn build_3d_ladder_mesh(facing: Direction) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    let depth = TEXEL;
    // Stiles: plate hugging the z = 1 (south) wall in local space.
    push_box(&mut mesh, [0.09, 0.0, 1.0 - depth], [0.19, 1.0, 1.0], -1);
    push_box(&mut mesh, [0.81, 0.0, 1.0 - depth], [0.91, 1.0, 1.0], -1);
    // Rungs: recessed behind the front face exactly like the stiles' depth.
    for i in 0..4 {
        let y0 = 0.11 + i as f32 * 0.25;
        push_box(
            &mut mesh,
            [0.19, y0, 1.0 - depth * 0.8],
            [0.81, y0 + 0.07, 1.0],
            -1,
        );
    }
    // Quarter turns about the block centre swing the south-wall plate onto
    // the wall opposite each facing: `North` keeps it on the south wall,
    // `South` flips it to the north wall, `West` swings it onto the east
    // wall and `East` onto the west wall.
    let turns = match facing {
        Direction::East => 3,
        Direction::South => 2,
        Direction::West => 1,
        _ => 0,
    };
    yaw(&mut mesh, turns);
    mesh
}

// ---------------------------------------------------------------------------
// Fixtures: chains, iron bars, torches, lanterns
// ---------------------------------------------------------------------------

/// Fixture shapes covered by the `fixtures_and_chains` toggle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FixtureKind {
    Chain,
    IronBars,
    Torch,
    Lantern,
}

/// Small overlap inset (block units) applied wherever two fixture boxes
/// cross or stack: intersecting boxes keep a volumetric joint but their
/// faces never share a plane, so no coplanar pair can z-fight. `0.001` is
/// far below one texel (`1/16`) — invisible at any watchable distance.
const FIXTURE_JOINT_INSET: f32 = 0.001;

/// Builds a generic 3D fixture centred in the block. Wall-mounted variants
/// are produced by the caller yawing/orienting the returned mesh.
pub fn build_3d_fixture_mesh(kind: FixtureKind) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    let i = FIXTURE_JOINT_INSET;
    match kind {
        FixtureKind::Chain => {
            // Central link column plus three alternating cross plates. Each
            // plate's thin dimension is inset by `i` on both sides so its
            // faces stay strictly inside the column — the joint is volumetric
            // but no two faces are ever coplanar.
            push_box(&mut mesh, [0.44, 0.0, 0.44], [0.56, 1.0, 0.56], -1);
            for (k, &along_x) in [true, false, true].iter().enumerate() {
                let y0 = 0.17 + k as f32 * 0.33;
                if along_x {
                    push_box(
                        &mut mesh,
                        [0.31, y0, 0.44 + i],
                        [0.69, y0 + 0.07, 0.56 - i],
                        -1,
                    );
                } else {
                    push_box(
                        &mut mesh,
                        [0.44 + i, y0, 0.31],
                        [0.56 - i, y0 + 0.07, 0.69],
                        -1,
                    );
                }
            }
        }
        FixtureKind::IronBars => {
            // Pane: two horizontal cross bars plus four vertical posts. The
            // vertical bars' height and the posts' cross-section are inset
            // by `i` so crossing boxes never share a face plane.
            push_box(&mut mesh, [0.0, 0.30, 0.47], [1.0, 0.40, 0.53], -1);
            push_box(&mut mesh, [0.0, 0.70, 0.47], [1.0, 0.80, 0.53], -1);
            push_box(&mut mesh, [0.47, 0.30 + i, 0.0], [0.53, 0.40 - i, 1.0], -1);
            push_box(&mut mesh, [0.47, 0.70 + i, 0.0], [0.53, 0.80 - i, 1.0], -1);
            for &(px, pz) in &[(0.22f32, 0.5f32), (0.78, 0.5), (0.5, 0.22), (0.5, 0.78)] {
                push_box(
                    &mut mesh,
                    [px - 0.03 + i, 0.0, pz - 0.03 + i],
                    [px + 0.03 - i, 1.0, pz + 0.03 - i],
                    -1,
                );
            }
        }
        FixtureKind::Torch => {
            // Handle plus a slightly wider flame head; the head's base dips
            // `i` into the handle so the joint faces never coincide.
            push_box(&mut mesh, [0.44, 0.0, 0.44], [0.56, 0.62, 0.56], -1);
            push_box(&mut mesh, [0.37, 0.62 - i, 0.37], [0.63, 0.76, 0.63], 0);
        }
        FixtureKind::Lantern => {
            // Each stacked section overlaps the one below by `i`, and the
            // hanging ring's bars are inset the same way, so no two boxes
            // share a face plane anywhere in the fixture.
            push_box(&mut mesh, [0.34, 0.0, 0.34], [0.66, 0.09, 0.66], -1);
            push_box(&mut mesh, [0.37, 0.09 - i, 0.37], [0.63, 0.50 + i, 0.63], -1);
            push_box(&mut mesh, [0.34, 0.50, 0.34], [0.66, 0.60, 0.66], -1);
            // Hanging ring: two side bars and a top bar.
            push_box(&mut mesh, [0.41, 0.60 - i, 0.47], [0.47, 0.78, 0.53], -1);
            push_box(&mut mesh, [0.53, 0.60 - i, 0.47], [0.59, 0.78, 0.53], -1);
            push_box(
                &mut mesh,
                [0.41 + i, 0.78 - i, 0.47 + i],
                [0.59 - i, 0.84, 0.53 - i],
                -1,
            );
        }
    }
    mesh
}

// ---------------------------------------------------------------------------
// Celestial: 3D voxel Sun and 8-phase Moon
// ---------------------------------------------------------------------------

/// Builds the voxel Sun in a `0..=1` sky-space cube centred on `(0.5, 0.5,
/// 0.5)`: a cubic core plus stepped square corona plates on all six axes.
/// Deliberately square and layered — unmistakably Minecraft, never a smooth
/// sphere.
pub fn build_3d_sun_mesh() -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    push_box(&mut mesh, [0.24, 0.24, 0.24], [0.76, 0.76, 0.76], -1);
    // (centre offset from block centre, plate size, plate thickness)
    const CORONA: [(f32, f32, f32); 3] = [
        (0.28, 0.62, 0.09),
        (0.38, 0.40, 0.09),
        (0.455, 0.20, 0.07),
    ];
    for dir in Direction::ALL {
        let axis = match dir {
            Direction::Down => [0.0, -1.0, 0.0],
            Direction::Up => [0.0, 1.0, 0.0],
            Direction::North => [0.0, 0.0, -1.0],
            Direction::South => [0.0, 0.0, 1.0],
            Direction::West => [-1.0, 0.0, 0.0],
            Direction::East => [1.0, 0.0, 0.0],
        };
        for &(off, size, thick) in &CORONA {
            let c = [
                0.5 + axis[0] * off,
                0.5 + axis[1] * off,
                0.5 + axis[2] * off,
            ];
            let (hx, hy, hz) = (
                if axis[0] != 0.0 { thick } else { size } * 0.5,
                if axis[1] != 0.0 { thick } else { size } * 0.5,
                if axis[2] != 0.0 { thick } else { size } * 0.5,
            );
            push_box(
                &mut mesh,
                [c[0] - hx, c[1] - hy, c[2] - hz],
                [c[0] + hx, c[1] + hy, c[2] + hz],
                -1,
            );
        }
    }
    mesh
}

/// The `16x16` alpha mask of the Moon's disc (radius 7.5 texels), shared by
/// every phase so the silhouette never wobbles.
pub fn moon_disc_mask() -> [u8; 256] {
    let mut mask = [0u8; 256];
    for y in 0..16 {
        for x in 0..16 {
            let nx = (x as f32 + 0.5 - 8.0) / 7.5;
            let ny = (y as f32 + 0.5 - 8.0) / 7.5;
            if nx * nx + ny * ny <= 1.0 {
                mask[y * 16 + x] = 255;
            }
        }
    }
    mask
}

/// The `16x16` lit mask for lunar `phase` (`0..=7`: full, waning gibbous,
/// third quarter, waning crescent, new, waxing crescent, first quarter,
/// waxing gibbous — the vanilla order). The terminator follows an elliptical
/// arc, so gibbous and crescent silhouettes read correctly.
pub fn moon_lit_mask(phase: u8) -> [u8; 256] {
    let mut mask = [0u8; 256];
    let p = phase & 7;
    let c = (PI * p as f32 / 4.0).cos();
    for y in 0..16 {
        for x in 0..16 {
            let nx = (x as f32 + 0.5 - 8.0) / 7.5;
            let ny = (y as f32 + 0.5 - 8.0) / 7.5;
            if nx * nx + ny * ny > 1.0 {
                continue;
            }
            let s = (1.0 - ny * ny).max(0.0).sqrt();
            let lit = match p {
                0 => true,
                4 => false,
                1..=3 => nx <= c * s - 0.001,
                _ => nx >= -c * s + 0.001,
            };
            if lit {
                mask[y * 16 + x] = 255;
            }
        }
    }
    mask
}

/// Fraction of the lunar disc lit in `phase`, in `0.0..=1.0`.
pub fn moon_lit_fraction(phase: u8) -> f32 {
    let lit = moon_lit_mask(phase).iter().filter(|&&a| a >= ALPHA_CUTOFF).count();
    let disc = moon_disc_mask().iter().filter(|&&a| a >= ALPHA_CUTOFF).count();
    if disc == 0 {
        0.0
    } else {
        lit as f32 / disc as f32
    }
}

/// Builds the 3D voxel Moon for `phase` (`0..=7`, vanilla order): a thin
/// extruded disc whose sunlit texels stand in raised relief over the
/// shadowed base — the phases read as real geometry, not a texture swap.
pub fn build_3d_moon_mesh(phase: u8) -> ExtrudedMesh {
    let mut mesh = extrude_alpha_mask_16x16(&moon_disc_mask(), TEXEL);
    let mut lit = extrude_alpha_mask_16x16(&moon_lit_mask(phase), TEXEL * 0.5);
    lit.translate([0.0, 0.0, TEXEL]);
    mesh.append(&lit);
    mesh
}

// ---------------------------------------------------------------------------
// Procedural 3D botanical crops & flora: clean-room archetype families
// ---------------------------------------------------------------------------

/// Broad botanical silhouette families for the procedural 3D crop upgrade.
///
/// The archetype is a *shape grammar*, not a texture lookup: every vanilla
/// and modded crop maps onto exactly one family, so no hand-authored
/// per-block geometry is ever needed. The first three variants are the
/// original sheaf/bulb/vine families kept for pipeline compatibility; the
/// second set are the craft-grade botanical archetypes — distinct natural
/// voxel forms built from tapered beams, angled leaf blades and faceted
/// crowns, never thick flat cross-walls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Crop3dArchetype {
    /// Wheat/rice/corn style: a cluster of tapered stalks that lean
    /// outward, each topped by a grain head once growth passes the
    /// halfway point.
    SheafStalk,
    /// Carrot/potato/beetroot/onion/cabbage style: a ground-level bulb or
    /// root mass plus a rosette of angled leaf blades.
    BulbLeaf,
    /// Tomato/berry/pepper style: a supporting vine stem with foliage and
    /// distinct 3D fruit pods that emerge in the upper growth stages.
    VineFruit,
    /// Grain-crop style: slender stalks bent in two segments so the upper
    /// third leans naturally, each capped by an awned spike grain head.
    GrainSheaf,
    /// Root-vegetable style: a partially-buried tapered root bulb with
    /// soil-line rootlets and a rosette of thin angled leaf blades.
    RootBulb,
    /// Trellised fruit-vine style: a slim stake with perpendicular tie
    /// bars and clustered voxel fruit pods emerging in the upper stages.
    TrellisFruit,
    /// Leafy-head style: stacked faceted drum layers forming a compact
    /// central head wrapped by outward-opening outer leaves.
    LayeredHead,
}

/// Facts the procedural crop builder needs for one block occurrence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Crop3dSpec {
    /// Which silhouette family to build.
    pub archetype: Crop3dArchetype,
    /// Current growth stage (`0` = freshly planted).
    pub stage: u8,
    /// Maximum growth stage. `0` fails closed to the smallest silhouette.
    pub max_stage: u8,
    /// Extra caller seed mixed into the deterministic lean/jitter so two
    /// adjacent identical crops still vary their pose.
    pub seed: u64,
    /// World-space block position, hashed into the pose jitter.
    pub block_pos: [i32; 3],
}

/// Growth fraction in `0.0..=1.0`; `max_stage == 0` fails closed to `0.0`.
fn growth_fraction(spec: &Crop3dSpec) -> f32 {
    stage_fraction(spec.stage, spec.max_stage)
}

/// Stage/max-stage fraction in `0.0..=1.0`; `max_stage == 0` fails closed
/// to `0.0` and `stage` is clamped into `0..=max_stage` first.
fn stage_fraction(stage: u8, max_stage: u8) -> f32 {
    let max = max_stage.max(1) as f32;
    (stage.min(max_stage) as f32) / max
}

/// Deterministic `0.0..1.0` value from a caller seed mixed with a salt and
/// a block position — pure integer mixing, identical on every rebuild.
fn pose_jitter(seed: u64, block_pos: [i32; 3], salt: u64) -> f32 {
    let mut h = seed ^ salt.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h ^= (block_pos[0] as u32 as u64).wrapping_mul(0x8da6_b343);
    h ^= (block_pos[1] as u32 as u64).wrapping_mul(0xd816_3841);
    h ^= (block_pos[2] as u32 as u64).wrapping_mul(0xcb1a_b31f);
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^= h >> 31;
    // Top 24 bits -> [0, 1); exact and monotone in the integer hash.
    ((h >> 40) & 0x00ff_ffff) as f32 / 16_777_216.0
}

/// Deterministic `0.0..1.0` value from the spec seed mixed with a salt and
/// the block position — pure integer mixing, identical on every rebuild.
fn spec_jitter(spec: &Crop3dSpec, salt: u64) -> f32 {
    pose_jitter(spec.seed, spec.block_pos, salt)
}

/// `(lean_x, lean_z)` unit-ish direction scaled to `amount` blocks.
fn lean_dir(spec: &Crop3dSpec, salt: u64, amount: f32) -> [f32; 3] {
    lean_dir_pose(spec.seed, spec.block_pos, salt, amount)
}

/// [`lean_dir`] for callers that carry a bare `(seed, block_pos)` pose
/// instead of a [`Crop3dSpec`] (flowers and smart botanical meshes).
fn lean_dir_pose(seed: u64, block_pos: [i32; 3], salt: u64, amount: f32) -> [f32; 3] {
    // Angle snapped to eighth-turns so lean stays pixel-art friendly.
    let a = pose_jitter(seed, block_pos, salt) * 8.0;
    let eighth = (a as u32 & 7) as f32 * (PI * 0.25);
    [eighth.cos() * amount, 0.0, eighth.sin() * amount]
}

/// Builds a deterministic procedural 3D crop for `spec`.
///
/// All geometry lives in block-local `0..=1` space, grows monotonically with
/// `stage / max_stage`, and depends only on `spec` — no clock, no RNG, no
/// external assets. Degenerate specs (`max_stage == 0`) fail closed to the
/// stage-0 silhouette rather than dividing by zero. Every botanical quad's
/// stored normal is upward-blended via [`foliage_upward_normal`] so the
/// mesh picks up natural sunlight, shadowing and foliage translucency
/// instead of harsh black vertical creases.
pub fn build_3d_crop_mesh(spec: &Crop3dSpec) -> ExtrudedMesh {
    build_crop_mesh(spec, None)
}

/// [`build_3d_crop_mesh`] with live sprite analysis: `rgba` is a resolved
/// `16x16` RGBA cross sprite (1024 bytes, row 0 = top). Its silhouette
/// steers the botanical proportions — crown size follows the sprite's head
/// band, leaf spread follows its widest row — so modded crops keep their
/// own silhouette instead of collapsing onto a vanilla-only shape. An
/// invalid or empty sprite fails open to the archetype defaults.
pub fn build_3d_crop_mesh_with_sprite(spec: &Crop3dSpec, rgba: &[u8]) -> ExtrudedMesh {
    build_crop_mesh(spec, analyze_sprite_silhouette(rgba))
}

fn build_crop_mesh(spec: &Crop3dSpec, guide: Option<SpriteSilhouette>) -> ExtrudedMesh {
    let mut mesh = match spec.archetype {
        Crop3dArchetype::SheafStalk => build_sheaf_stalk(spec),
        Crop3dArchetype::BulbLeaf => build_bulb_leaf(spec),
        Crop3dArchetype::VineFruit => build_vine_fruit(spec),
        Crop3dArchetype::GrainSheaf => build_grain_sheaf(spec, guide),
        Crop3dArchetype::RootBulb => build_root_bulb(spec, guide),
        Crop3dArchetype::TrellisFruit => build_trellis_fruit(spec, guide),
        Crop3dArchetype::LayeredHead => build_layered_head(spec, guide),
    };
    apply_foliage_normals(&mut mesh);
    mesh
}

/// Wheat/rice/corn: `N` tapered stalks leaning outward from the block
/// centre; a grain head box crowns each stalk once `t >= 0.5`.
fn build_sheaf_stalk(spec: &Crop3dSpec) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    let t = growth_fraction(spec);
    // Cluster positions snapped to the texel grid (4/16 and 12/16 lanes).
    const LANES: [(f32, f32); 5] = [
        (0.50, 0.50),
        (0.25, 0.31),
        (0.75, 0.31),
        (0.31, 0.75),
        (0.69, 0.69),
    ];
    for (i, &(px, pz)) in LANES.iter().enumerate() {
        let jx = spec_jitter(spec, 0x100 + i as u64);
        let lean = lean_dir(spec, 0x200 + i as u64, 0.02 + 0.06 * jx);
        // Stalk height grows monotonically: 3.5..13 texels.
        let h = 0.22 + 0.60 * t;
        // `emit_beam` centres its cross-section on the endpoint; seat the
        // base ring half a width up so the stalk bottom lands on y = 0.
        let w = 0.055 - 0.020 * t; // stalks slim as they stretch.
        let base = [px, w * 0.5, pz];
        let top = [px + lean[0], h, pz + lean[2]];
        emit_beam(&mut mesh, base, top, w, w, -1);
        // Grain head: appears at t >= 0.5, swells with growth.
        if t >= 0.5 {
            let hs = 0.06 + 0.10 * (t - 0.5);
            push_box(
                &mut mesh,
                [top[0] - hs, top[1] - hs * 0.5, top[2] - hs],
                [top[0] + hs, (top[1] + hs).min(0.98), top[2] + hs],
                0,
            );
        }
    }
    mesh
}

/// Carrot/onion/cabbage: a ground bulb plus a rosette of leaf blades angled
/// outward; both grow monotonically with `t`.
fn build_bulb_leaf(spec: &Crop3dSpec) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    let t = growth_fraction(spec);
    // Bulb: half-buried root mass, 1..4.5 texels wide, peeking above soil.
    let r = 0.06 + 0.16 * t;
    let crown = 0.04 + 0.10 * t;
    push_box(
        &mut mesh,
        [0.5 - r, 0.0, 0.5 - r],
        [0.5 + r, crown, 0.5 + r],
        0,
    );
    // Six blades ring the bulb; lean and length grow with `t`.
    for i in 0..6u32 {
        let a = (i as f32 + spec_jitter(spec, 0x300) * 0.5) * (PI / 3.0);
        let (ca, sa) = (a.cos(), a.sin());
        let inner = r * 0.6;
        let reach = (r + 0.10 + 0.10 * t).min(0.46);
        let lift = crown + 0.05 + 0.30 * t;
        // Two-segment blade: up from the bulb, then tipped outward.
        let elbow = [0.5 + ca * inner, lift * 0.55, 0.5 + sa * inner];
        let tip = [0.5 + ca * reach, lift, 0.5 + sa * reach];
        let w = 0.045 - 0.015 * t;
        let root = [0.5 + ca * inner * 0.3, w * 0.5, 0.5 + sa * inner * 0.3];
        emit_beam(&mut mesh, root, elbow, w, w, -1);
        emit_beam(&mut mesh, elbow, tip, w, w * 0.6, -1);
    }
    mesh
}

/// Tomato/berry/pepper: a wiry vine stem, two foliage blades, and fruit
/// pods that pop in above `t = 0.55` (a discrete monotonic step).
fn build_vine_fruit(spec: &Crop3dSpec) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    let t = growth_fraction(spec);
    let lean = lean_dir(spec, 0x400, 0.05);
    let h = 0.30 + 0.55 * t;
    let stem_top = [0.5 + lean[0], h, 0.5 + lean[2]];
    // Wiry stem: slight S-curve via a mid-joint; the base ring sits half a
    // width up so the stem bottom lands on y = 0.
    let mid = [0.5 - lean[2] * 0.5, h * 0.5, 0.5 + lean[0] * 0.5];
    emit_beam(&mut mesh, [0.5, 0.02, 0.5], mid, 0.04, 0.04, -1);
    emit_beam(&mut mesh, mid, stem_top, 0.04, 0.04, -1);
    // Two foliage blades at the mid joint and crown.
    for (i, at) in [mid, stem_top].iter().enumerate() {
        let a = spec_jitter(spec, 0x500 + i as u64) * 8.0;
        let eighth = (a as u32 & 7) as f32 * (PI * 0.25);
        let tip = [
            at[0] + eighth.cos() * 0.16,
            at[1] + 0.06 + 0.08 * t,
            at[2] + eighth.sin() * 0.16,
        ];
        emit_beam(&mut mesh, *at, tip, 0.06, 0.02, -1);
    }
    // Fruit pods: three distinct berries emerge in the upper stages.
    if t > 0.55 {
        for i in 0..3u64 {
            let a = spec_jitter(spec, 0x600 + i) * 8.0;
            let eighth = (a as u32 & 7) as f32 * (PI * 0.25);
            let pod_r = 0.05 + 0.04 * (t - 0.55);
            let cy = h * (0.55 + 0.15 * i as f32) - pod_r;
            let cx = stem_top[0] + eighth.cos() * 0.14;
            let cz = stem_top[2] + eighth.sin() * 0.14;
            push_box(
                &mut mesh,
                [cx - pod_r, cy.max(0.02), cz - pod_r],
                [
                    (cx + pod_r).min(0.98),
                    (cy + pod_r * 2.0).min(0.98),
                    (cz + pod_r).min(0.98),
                ],
                1,
            );
        }
    }
    mesh
}

// ---------------------------------------------------------------------------
// Foliage lighting normals
// ---------------------------------------------------------------------------

/// Minimum `y` component of a foliage-shaded normal. `0.45` keeps every
/// botanical facet clearly sky-lit (the Backlit Foliage SSS path keys off
/// the upward component) while preserving enough horizontal facing for the
/// facet to still read as a side surface.
pub const FOLIAGE_MIN_UP_NORMAL_Y: f32 = 0.45;

/// Upward bias mixed into geometric normals before the floor is enforced.
/// `0.75` lifts vertical faces to roughly 45 degrees of skylight response —
/// enough to kill harsh black creases on dense foliage without flattening
/// the lighting into a uniform wash.
const FOLIAGE_UP_BIAS: f32 = 0.75;

/// Upward-blended foliage normal for one botanical quad.
///
/// Takes the geometric face normal, biases it toward `+Y` by
/// [`FOLIAGE_UP_BIAS`], then enforces [`FOLIAGE_MIN_UP_NORMAL_Y`] by
/// tilting the result toward the zenith until the floor holds. The output
/// is always finite and unit length; non-finite input fails closed to
/// `[0, 1, 0]`. Geometry and winding are untouched — this only retunes the
/// stored lighting normal.
pub fn foliage_upward_normal(normal: [f32; 3]) -> [f32; 3] {
    const UP: [f32; 3] = [0.0, 1.0, 0.0];
    let n = if normal.iter().all(|c| c.is_finite()) {
        normalize_or(normal, UP)
    } else {
        UP
    };
    let biased = normalize_or(add_scaled(n, UP, FOLIAGE_UP_BIAS), UP);
    if biased[1] >= FOLIAGE_MIN_UP_NORMAL_Y {
        return biased;
    }
    // Rebuild at exactly the floor: keep the biased azimuth and scale the
    // horizontal components so the result is unit length with `y` pinned
    // to the threshold. A purely vertical result has no azimuth to keep
    // and fails closed to straight up.
    let horiz = (biased[0] * biased[0] + biased[2] * biased[2]).sqrt();
    if horiz <= 1e-6 {
        return UP;
    }
    let s = (1.0 - FOLIAGE_MIN_UP_NORMAL_Y * FOLIAGE_MIN_UP_NORMAL_Y).sqrt() / horiz;
    [
        biased[0] * s,
        FOLIAGE_MIN_UP_NORMAL_Y,
        biased[2] * s,
    ]
}

/// Rewrites every stored normal in `mesh` through
/// [`foliage_upward_normal`]. Positions, UVs, winding and tint indices are
/// preserved exactly, so the geometry audit surface is unchanged.
fn apply_foliage_normals(mesh: &mut ExtrudedMesh) {
    for q in &mut mesh.quads {
        q.normal = foliage_upward_normal(q.normal);
    }
}

// ---------------------------------------------------------------------------
// Tier 2: generic sprite-silhouette analysis (SmartBotanicalExtrude)
// ---------------------------------------------------------------------------

/// Sprite edge length analysed by [`analyze_sprite_silhouette`]: the
/// classic 16x16 cross-sprite resolution.
pub const BOTANICAL_SPRITE_DIM: usize = 16;
/// Byte length of one `16x16` RGBA sprite (`dim * dim * 4`).
pub const BOTANICAL_SPRITE_BYTES: usize = BOTANICAL_SPRITE_DIM * BOTANICAL_SPRITE_DIM * 4;

/// Structural analysis of one resolved `16x16` RGBA cross sprite.
///
/// The sprite is split into three horizontal bands — top (blossom/fruit
/// cluster zone), middle (foliage zone) and bottom (stem/soil zone, sprite
/// row `y` grows downward so the bottom band is the ground end). Every
/// field is derived from the alpha channel plus mean band colours, so any
/// vanilla or modded sprite produces a guide with zero hardcoded ids.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SpriteSilhouette {
    /// Opaque texel count (`alpha >= ALPHA_CUTOFF`). `0` means degenerate.
    pub opaque_texels: usize,
    /// Opaque texels in the top band.
    pub top_opaque: usize,
    /// Opaque texels in the middle band.
    pub mid_opaque: usize,
    /// Opaque texels in the bottom band.
    pub bottom_opaque: usize,
    /// Occupancy centroid `[u, v]` in `0..=1`; `v` grows downward like the
    /// sprite rows.
    pub centroid: [f32; 2],
    /// Centroid `[u, v]` of the blossom zone — the top band when it holds
    /// texels, else the middle band, else the whole sprite. Used as the UV
    /// sample point for top-facing bloom caps so the cap picks up the real
    /// atlas colour of the flower/fruit head.
    pub blossom_center: [f32; 2],
    /// Widest single-row opaque run inside the blossom zone, in texels
    /// (`0..=16`). Steers crown radius.
    pub blossom_width: f32,
    /// Narrowest non-empty bottom-band row width, in texels — the stem
    /// thinness signature (`0` when the bottom band is empty).
    pub stem_width: f32,
    /// Widest row width anywhere in the sprite as a fraction of the sprite
    /// width (`0..=1`) — the canopy spread signature.
    pub spread: f32,
    /// Mean RGB of opaque texels in the top band (`[0,0,0]` when empty).
    pub top_color: [u8; 3],
    /// Mean RGB of opaque texels in the middle band.
    pub mid_color: [u8; 3],
    /// Mean RGB of opaque texels in the bottom band.
    pub bottom_color: [u8; 3],
}

/// Analyses a resolved `16x16` RGBA sprite (`rgba[y * 16 * 4 + x * 4 + c]`,
/// row 0 = sprite top, alpha at byte `+3`) into a [`SpriteSilhouette`].
///
/// Returns `None` for any length other than [`BOTANICAL_SPRITE_BYTES`] or
/// for a fully transparent sprite — the fail-closed contract that lets
/// callers keep the flat 2D path when no usable texture resolved.
pub fn analyze_sprite_silhouette(rgba: &[u8]) -> Option<SpriteSilhouette> {
    if rgba.len() != BOTANICAL_SPRITE_BYTES {
        return None;
    }
    let dim = BOTANICAL_SPRITE_DIM;
    let at = |x: usize, y: usize| y * dim * 4 + x * 4;
    let opaque = |x: usize, y: usize| rgba[at(x, y) + 3] >= ALPHA_CUTOFF;

    // Per-row opaque run extents.
    let mut row_min = [BOTANICAL_SPRITE_DIM; BOTANICAL_SPRITE_DIM];
    let mut row_max = [0usize; BOTANICAL_SPRITE_DIM];
    let mut row_count = [0usize; BOTANICAL_SPRITE_DIM];
    for y in 0..dim {
        for x in 0..dim {
            if opaque(x, y) {
                row_min[y] = row_min[y].min(x);
                row_max[y] = row_max[y].max(x);
                row_count[y] += 1;
            }
        }
    }
    let row_width = |y: usize| -> usize {
        if row_count[y] == 0 {
            0
        } else {
            row_max[y] - row_min[y] + 1
        }
    };

    let third = dim / 3;
    let band_of = |y: usize| -> usize {
        if y < third {
            0
        } else if y < 2 * third {
            1
        } else {
            2
        }
    };
    let mut band_opaque = [0usize; 3];
    let mut band_sum = [[0u64; 2]; 3]; // per-band sums of x / y texel indices
    let mut band_rgb = [[0u64; 3]; 3];
    let mut centroid_sum = [0f64; 2];
    let mut total = 0usize;
    let mut widest = 0usize;
    for y in 0..dim {
        for x in 0..dim {
            if !opaque(x, y) {
                continue;
            }
            total += 1;
            let b = band_of(y);
            band_opaque[b] += 1;
            band_sum[b][0] += x as u64;
            band_sum[b][1] += y as u64;
            band_rgb[b][0] += rgba[at(x, y)] as u64;
            band_rgb[b][1] += rgba[at(x, y) + 1] as u64;
            band_rgb[b][2] += rgba[at(x, y) + 2] as u64;
            centroid_sum[0] += x as f64 + 0.5;
            centroid_sum[1] += y as f64 + 0.5;
        }
        widest = widest.max(row_width(y));
    }
    if total == 0 {
        return None;
    }

    let mean_color = |b: usize| -> [u8; 3] {
        if band_opaque[b] == 0 {
            return [0, 0, 0];
        }
        let n = band_opaque[b] as u64;
        [
            (band_rgb[b][0] / n).min(255) as u8,
            (band_rgb[b][1] / n).min(255) as u8,
            (band_rgb[b][2] / n).min(255) as u8,
        ]
    };
    let band_centroid = |b: usize| -> Option<[f32; 2]> {
        (band_opaque[b] > 0).then(|| {
            [
                (band_sum[b][0] as f32 / band_opaque[b] as f32 + 0.5) / dim as f32,
                (band_sum[b][1] as f32 / band_opaque[b] as f32 + 0.5) / dim as f32,
            ]
        })
    };

    // Blossom zone: prefer the top band, fall back to the middle band, then
    // the whole sprite — whichever band actually carries the head mass.
    let (blossom_band, blossom_center) = if let Some(c) = band_centroid(0) {
        (0usize, c)
    } else if let Some(c) = band_centroid(1) {
        (1, c)
    } else {
        (
            2,
            [
                (centroid_sum[0] / total as f64) as f32 / dim as f32,
                (centroid_sum[1] / total as f64) as f32 / dim as f32,
            ],
        )
    };
    let blossom_rows: Vec<usize> = (0..dim).filter(|&y| band_of(y) == blossom_band).collect();
    let blossom_width = blossom_rows
        .iter()
        .map(|&y| row_width(y))
        .max()
        .unwrap_or(0) as f32;
    let stem_width = (2 * third..dim)
        .filter(|&y| row_count[y] > 0)
        .map(row_width)
        .min()
        .unwrap_or(0) as f32;

    Some(SpriteSilhouette {
        opaque_texels: total,
        top_opaque: band_opaque[0],
        mid_opaque: band_opaque[1],
        bottom_opaque: band_opaque[2],
        centroid: [
            (centroid_sum[0] / total as f64) as f32 / dim as f32,
            (centroid_sum[1] / total as f64) as f32 / dim as f32,
        ],
        blossom_center,
        blossom_width,
        stem_width,
        spread: widest as f32 / dim as f32,
        top_color: mean_color(0),
        mid_color: mean_color(1),
        bottom_color: mean_color(2),
    })
}

/// Head-size multiplier derived from a sprite guide: the blossom band width
/// in texels maps to `0.55..=1.6`. No guide means `1.0` (archetype default).
fn guide_head_scale(guide: Option<SpriteSilhouette>) -> f32 {
    guide
        .map(|g| (g.blossom_width / 10.0).clamp(0.55, 1.6))
        .unwrap_or(1.0)
}

/// Leaf/canopy spread multiplier derived from a sprite guide.
fn guide_spread_scale(guide: Option<SpriteSilhouette>) -> f32 {
    guide
        .map(|g| (0.65 + g.spread * 0.7).clamp(0.65, 1.45))
        .unwrap_or(1.0)
}

// ---------------------------------------------------------------------------
// Shared botanical emitters
// ---------------------------------------------------------------------------

/// Emits `count` petal blades ringing `center` at height `base_y`: each petal
/// is a flat beam from a point `radius * 0.30` out from the axis to a
/// tip at `radius` and `tip_lift` above the base, angled outward and upward.
/// `phase` (in turns, `0..1`) rotates the whole ring so clustered blooms do
/// not align. Winding stays outward-CCW through [`emit_beam`].
#[allow(clippy::too_many_arguments)]
fn emit_petal_ring(
    mesh: &mut ExtrudedMesh,
    center: [f32; 2],
    base_y: f32,
    radius: f32,
    tip_lift: f32,
    count: usize,
    petal_w: f32,
    petal_h: f32,
    phase: f32,
    seed: u64,
    block_pos: [i32; 3],
    tint: i32,
) {
    let count = count.max(3);
    // Keep petal tips far enough inside the block that the beam's horizontal
    // half-width (`petal_w / 2`) can never push a vertex past `0..=1`.
    let hi = (0.995 - petal_w * 0.5).min(0.96);
    let lo = 1.0 - hi;
    for i in 0..count {
        // Per-petal angle jitter keeps the ring organic but deterministic.
        let jitter = pose_jitter(seed, block_pos, 0x710 + i as u64) - 0.5;
        let a = (phase + i as f32 / count as f32) * PI * 2.0 + jitter * 0.35;
        let (ca, sa) = (a.cos(), a.sin());
        let root = [
            (center[0] + ca * radius * 0.30).clamp(lo, hi),
            base_y + 0.005,
            (center[1] + sa * radius * 0.30).clamp(lo, hi),
        ];
        let tip = [
            (center[0] + ca * radius).clamp(lo, hi),
            (base_y + tip_lift).min(0.96),
            (center[1] + sa * radius).clamp(lo, hi),
        ];
        emit_beam(mesh, root, tip, petal_w, petal_h, tint);
    }
}

/// Emits a horizontal sampled cap quad at `y` centred on `(cx, cz)` with
/// half-extent `half`, UV-pinned to `uv` so the cap picks up one real atlas
/// texel of blossom colour — the top-down "flower face" that removes the
/// ugly `+` slit of a pure cross model. Winding matches the `Up` face order
/// used by [`ExtrudedMesh::push_vanilla_box`], so the geometric normal is
/// `+Y` before foliage blending.
fn push_sampled_cap(
    mesh: &mut ExtrudedMesh,
    cx: f32,
    y: f32,
    cz: f32,
    half: f32,
    uv: [f32; 2],
    tint: i32,
) {
    let x0 = (cx - half).clamp(0.0, 1.0);
    let x1 = (cx + half).clamp(0.0, 1.0);
    let z0 = (cz - half).clamp(0.0, 1.0);
    let z1 = (cz + half).clamp(0.0, 1.0);
    if x1 - x0 <= 1e-6 || z1 - z0 <= 1e-6 {
        return;
    }
    let uv4 = [uv; 4];
    mesh.push(
        [[x0, y, z0], [x0, y, z1], [x1, y, z1], [x1, y, z0]],
        uv4,
        tint,
    );
}

/// Emits one complete voxel bloom: an outward-angled petal ring, a central
/// tapered bud spike, and a top-facing sampled cap. `base_y` is the height
/// the bloom grows from; `radius`/`height` are block units. Everything is
/// clamped inside `0..=1`.
#[allow(clippy::too_many_arguments)]
fn emit_bloom(
    mesh: &mut ExtrudedMesh,
    center: [f32; 2],
    base_y: f32,
    radius: f32,
    height: f32,
    petals: usize,
    phase: f32,
    cap_uv: [f32; 2],
    seed: u64,
    block_pos: [i32; 3],
    tint: i32,
) {
    let base_y = base_y.clamp(0.0, 0.9);
    let radius = radius.clamp(0.04, 0.26);
    let height = height.clamp(0.05, 0.3);
    emit_petal_ring(
        mesh,
        center,
        base_y,
        radius,
        height * 0.55,
        petals,
        radius * 0.55,
        0.018,
        phase,
        seed,
        block_pos,
        tint,
    );
    // Central bud: a short spike whose tip carries the sampled cap. The
    // spike base sits `0.01` above `base_y`, so its top face lands at
    // `base_y + 0.01 + bud_len`; the cap rides `0.002` above that — close
    // enough to read as one surface, far enough to never z-fight.
    let bud_base_y = base_y + 0.01;
    // Cap the bud length so the spike tip can never crest the block top
    // even at the clamped extremes of `base_y`/`height`.
    let bud_len = (height * 0.8).min((0.985 - bud_base_y).max(0.01));
    emit_spike(
        mesh,
        [center[0], bud_base_y, center[1]],
        [0.0, 1.0, 0.0],
        bud_len,
        radius * 0.85,
        radius * 0.18,
        tint,
    );
    push_sampled_cap(
        mesh,
        center[0],
        (bud_base_y + bud_len + 0.002).min(0.995),
        center[1],
        radius * 0.30,
        cap_uv,
        tint,
    );
}

/// Emits one faceted square/diamond "drum" segment — a frustum whose
/// bottom and top rings share the same half-extent, used for the layered
/// leafy head. `diamond` rotates the ring 45 degrees so stacked layers
/// alternate facet orientation like real cabbage/lettuce leaves.
fn emit_square_drum(
    mesh: &mut ExtrudedMesh,
    center: [f32; 2],
    y0: f32,
    y1: f32,
    half: f32,
    diamond: bool,
    tint: i32,
) {
    let (cx, cz) = (center[0], center[1]);
    let (u, v) = if diamond {
        let a = half * 0.7;
        ([a, 0.0, a], [a, 0.0, -a])
    } else {
        ([half, 0.0, 0.0], [0.0, 0.0, -half])
    };
    emit_frustum(
        mesh,
        &Frustum {
            c0: [cx, y0, cz],
            c1: [cx, y1, cz],
            u0: u,
            v0: v,
            u1: u,
            v1: v,
        },
        tint,
    );
}

// ---------------------------------------------------------------------------
// Tier 1: craft-grade botanical crop archetypes
// ---------------------------------------------------------------------------

/// Grain crops (wheat/rice/tall cereals): slender stalks bent in two
/// segments — a straight lower third and a leaning upper third — each
/// crowned by an awned spike grain head once growth passes the midpoint.
fn build_grain_sheaf(spec: &Crop3dSpec, guide: Option<SpriteSilhouette>) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    let t = growth_fraction(spec);
    let head_scale = guide_head_scale(guide) * (0.7 + 0.3 * t);
    // Stalk bases on a loose ring plus the centre stalk; positions snapped
    // to roughly texel lanes so the cluster reads intentional.
    const STALKS: [(f32, f32); 7] = [
        (0.50, 0.50),
        (0.30, 0.33),
        (0.70, 0.33),
        (0.33, 0.68),
        (0.67, 0.68),
        (0.30, 0.62),
        (0.70, 0.60),
    ];
    for (i, &(px, pz)) in STALKS.iter().enumerate() {
        let jx = spec_jitter(spec, 0x100 + i as u64);
        let lean = lean_dir(spec, 0x800 + i as u64, 0.03 + 0.07 * jx);
        // Two-segment bend: lower third vertical, upper two-thirds lean.
        let h = 0.30 + 0.48 * t;
        let elbow_y = h * 0.38;
        let elbow = [
            px + lean[0] * 0.30,
            elbow_y,
            pz + lean[2] * 0.30,
        ];
        let top = [
            (px + lean[0]).clamp(0.05, 0.95),
            h,
            (pz + lean[2]).clamp(0.05, 0.95),
        ];
        let w = 0.050 - 0.018 * t;
        // Seat the base ring so the stalk bottom lands exactly on y = 0
        // (the beam's vertical half-extent is `w * 0.8 / 2`).
        emit_beam(&mut mesh, [px, w * 0.4, pz], elbow, w, w * 0.8, -1);
        emit_beam(&mut mesh, elbow, top, w * 0.8, w * 0.6, -1);
        // Awned grain head: a tapered spike continuing the lean, plus a
        // shorter counter-awn so the head reads as a bristled ear.
        if t >= 0.45 {
            let grow = (t - 0.45) / 0.55;
            // Capped so the spike tip can never crest the block top even
            // at maximum sprite-guide scale.
            let head_len = ((0.10 + 0.08 * grow) * head_scale).min(0.16);
            let dir = [lean[0] * 0.6, 1.0, lean[2] * 0.6];
            emit_spike(
                &mut mesh,
                top,
                dir,
                head_len,
                0.075 * head_scale,
                0.015,
                0,
            );
            emit_spike(
                &mut mesh,
                top,
                [-lean[0] * 0.5, 1.0, -lean[2] * 0.5],
                head_len * 0.55,
                0.045 * head_scale,
                0.012,
                0,
            );
        }
    }
    mesh
}

/// Root vegetables (carrots/potatoes/beetroots/onions): a tapered bulb
/// half-buried in the soil plane with soil-line rootlets, wrapped by a
/// rosette of thin two-segment leaf blades that open outward with growth.
fn build_root_bulb(spec: &Crop3dSpec, guide: Option<SpriteSilhouette>) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    let t = growth_fraction(spec);
    let spread = guide_spread_scale(guide);
    // Bulb: wide at the soil line, tapering to a narrow crown — the
    // "peeking out of the ground" silhouette. Bottom cap sits flush at
    // y = 0 like the buried part of the root.
    let bulb_w = (0.34 + 0.10 * t).min(0.46);
    emit_spike(
        &mut mesh,
        [0.5, 0.0, 0.5],
        [0.0, 1.0, 0.0],
        0.15 + 0.10 * t,
        bulb_w,
        0.10,
        0,
    );
    // Soil-line rootlets: short spikes angled down-and-out from the bulb
    // flank. The base sits at y = 0.05 — high enough that even the lowest
    // rootlet tip (down-tilt plus its own ring half-height) stays above
    // the floor plane.
    for i in 0..5u32 {
        let a = (i as f32 + spec_jitter(spec, 0x310) * 0.6) * (PI / 5.0 * 2.0);
        let (ca, sa) = (a.cos(), a.sin());
        let r = bulb_w * 0.34;
        emit_spike(
            &mut mesh,
            [0.5 + ca * r, 0.05, 0.5 + sa * r],
            [ca * 0.85, -0.22, sa * 0.85],
            0.07 + 0.03 * t,
            0.045,
            0.012,
            -1,
        );
    }
    // Leaf rosette: thin flat blades, each a root->elbow->tip pair that
    // opens outward as the plant grows.
    for i in 0..7u32 {
        let a = (i as f32 + spec_jitter(spec, 0x320) * 0.5) * (PI / 3.5);
        let (ca, sa) = (a.cos(), a.sin());
        let crown_y = 0.10 + 0.10 * t;
        let inner = bulb_w * 0.28;
        let reach = ((0.24 + 0.20 * t) * spread).min(0.46);
        let lift = crown_y + 0.10 + 0.38 * t;
        let root = [0.5 + ca * inner * 0.4, crown_y * 0.5, 0.5 + sa * inner * 0.4];
        let elbow = [0.5 + ca * inner, crown_y + (lift - crown_y) * 0.45, 0.5 + sa * inner];
        let tip = [
            (0.5 + ca * reach).clamp(0.04, 0.96),
            lift.min(0.92),
            (0.5 + sa * reach).clamp(0.04, 0.96),
        ];
        emit_beam(&mut mesh, root, elbow, 0.058, 0.02, -1);
        emit_beam(&mut mesh, elbow, tip, 0.042, 0.014, -1);
    }
    mesh
}

/// Trellised fruit vines (tomatoes/berries trained on a stake): a slim
/// leaning stake with two perpendicular tie bars, short vine runs, and
/// clustered voxel fruit pods that pop in node-by-node in the upper stages.
fn build_trellis_fruit(spec: &Crop3dSpec, guide: Option<SpriteSilhouette>) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    let t = growth_fraction(spec);
    let spread = guide_spread_scale(guide);
    let lean = lean_dir(spec, 0x400, 0.045);
    let h = 0.48 + 0.38 * t;
    // Stake position at height y along its lean.
    let stake_at = |y: f32| -> [f32; 2] {
        let f = (y / h).clamp(0.0, 1.0);
        [0.5 + lean[0] * f, 0.5 + lean[2] * f]
    };
    let w = 0.048 - 0.012 * t;
    emit_beam(
        &mut mesh,
        [0.5, w * 0.5, 0.5],
        [0.5 + lean[0], h, 0.5 + lean[2]],
        w,
        w,
        -1,
    );
    // Two perpendicular tie bars at staggered heights — the trellis cage.
    for (k, &ty) in [0.34 + 0.18 * t, 0.62 + 0.20 * t].iter().enumerate() {
        let ty = ty.min(0.9);
        let [sx, sz] = stake_at(ty);
        let arm = (0.24 + 0.08 * spread) * (if k == 0 { 1.0 } else { 0.8 });
        emit_beam(
            &mut mesh,
            [(sx - arm).clamp(0.03, 0.97), ty, sz],
            [(sx + arm).clamp(0.03, 0.97), ty, sz],
            0.022,
            0.022,
            -1,
        );
        emit_beam(
            &mut mesh,
            [sx, ty, (sz - arm * 0.8).clamp(0.03, 0.97)],
            [sx, ty, (sz + arm * 0.8).clamp(0.03, 0.97)],
            0.022,
            0.022,
            -1,
        );
    }
    // Two vine runs angling off the stake mid-height.
    for i in 0..2u64 {
        let a = spec_jitter(spec, 0x810 + i) * 8.0;
        let eighth = (a as u32 & 7) as f32 * (PI * 0.25);
        let (ca, sa) = (eighth.cos(), eighth.sin());
        let vy = h * (0.45 + 0.15 * i as f32);
        let [sx, sz] = stake_at(vy);
        emit_beam(
            &mut mesh,
            [sx, vy, sz],
            [
                (sx + ca * 0.16).clamp(0.05, 0.95),
                (vy + 0.05 + 0.06 * t).min(0.95),
                (sz + sa * 0.16).clamp(0.05, 0.95),
            ],
            0.035,
            0.035,
            -1,
        );
    }
    // Fruit clusters: three node heights; each node holds 1..=3 berries,
    // more as the vine matures. Pods are small voxel boxes, tint 1.
    if t > 0.35 {
        let ripe = t - 0.35;
        for node in 0..3u64 {
            let ny = h * (0.55 + 0.13 * node as f32) + spec_jitter(spec, 0x820 + node) * 0.04;
            let [sx, sz] = stake_at(ny);
            let berries = 1 + usize::from(ripe > 0.25) + usize::from(ripe > 0.5);
            for b in 0..berries {
                let a = spec_jitter(spec, 0x830 + node * 4 + b as u64) * 8.0;
                let eighth = (a as u32 & 7) as f32 * (PI * 0.25);
                let pod = 0.045 + 0.03 * ripe;
                let cx = (sx + eighth.cos() * (0.09 + 0.05 * spread)).clamp(0.10, 0.90);
                let cz = (sz + eighth.sin() * (0.09 + 0.05 * spread)).clamp(0.10, 0.90);
                let cy = (ny - pod + spec_jitter(spec, 0x840 + node * 4 + b as u64) * 0.05)
                    .clamp(0.06, 0.9);
                push_box(
                    &mut mesh,
                    [
                        (cx - pod).max(0.01),
                        cy,
                        (cz - pod).max(0.01),
                    ],
                    [
                        (cx + pod).min(0.98),
                        (cy + pod * 2.0).min(0.98),
                        (cz + pod).min(0.98),
                    ],
                    1,
                );
            }
        }
    }
    mesh
}

/// Leafy head vegetables (cabbage/lettuce): a compact central head built
/// from stacked faceted drum layers whose facet orientation alternates, so
/// the silhouette reads as overlapping leaves rather than a box; a skirt of
/// outward-opening wrapper leaves completes the rosette.
fn build_layered_head(spec: &Crop3dSpec, guide: Option<SpriteSilhouette>) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    let t = growth_fraction(spec);
    let spread = guide_spread_scale(guide);
    let head_scale = guide_head_scale(guide);
    // Three overlapping drum layers: each successive layer is narrower and
    // offset upward, and the facet orientation alternates square/diamond.
    // Overlapping y-ranges keep the joints volumetric — no coplanar caps.
    let layers = [
        (0.00, 0.17 + 0.05 * t, 0.215 + 0.035 * t * head_scale, false),
        (0.14, 0.33 + 0.07 * t, 0.180 + 0.030 * t * head_scale, true),
        (0.29, 0.48 + 0.09 * t, 0.135 + 0.025 * t * head_scale, false),
    ];
    for &(y0, y1, half, diamond) in &layers {
        emit_square_drum(
            &mut mesh,
            [0.5, 0.5],
            y0,
            y1.min(0.9),
            (half * spread).min(0.30),
            diamond,
            0,
        );
    }
    // Wrapper leaves: thin flat blades angling down-and-out from the head
    // mid-band, opening like a cabbage skirt.
    for i in 0..6u32 {
        let a = (i as f32 + spec_jitter(spec, 0x330) * 0.5) * (PI / 3.0);
        let (ca, sa) = (a.cos(), a.sin());
        let y_root = 0.16 + 0.10 * t;
        let root_r = 0.13 + 0.05 * t;
        let root = [0.5 + ca * root_r, y_root, 0.5 + sa * root_r];
        let tip = [
            (0.5 + ca * (0.34 + 0.10 * t) * spread).clamp(0.05, 0.95),
            (y_root - 0.06 - 0.04 * t).max(0.03),
            (0.5 + sa * (0.34 + 0.10 * t) * spread).clamp(0.05, 0.95),
        ];
        emit_beam(&mut mesh, root, tip, 0.075, 0.02, -1);
    }
    // Heart nub on top for the later growth stages — its base rides just
    // above the tallest drum layer so the spike actually shows.
    if t > 0.55 {
        emit_spike(
            &mut mesh,
            [0.5, 0.47 + 0.09 * t, 0.5],
            [0.0, 1.0, 0.0],
            0.05 + 0.08 * (t - 0.55),
            0.10,
            0.03,
            0,
        );
    }
    mesh
}

// ---------------------------------------------------------------------------
// Tier 1: flower archetypes (cupped / rosette / clustered blossoms)
// ---------------------------------------------------------------------------

/// Flower silhouette families for the procedural 3D flora upgrade.
///
/// Every variant shares the same grammar — a slender stem, angled mid
/// leaves, and a 3D outward-angled petal crown with a top-facing sampled
/// cap — so a top-down view reads as a real voxel flower instead of the
/// flat `+` slit a pure cross model produces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flower3dArchetype {
    /// Single showy bloom on a slender stem (poppy/daisy style): one cupped
    /// petal crown with a sampled top cap.
    CuppedFlower,
    /// Low rosette of outward leaves with a small blossom on a short stem
    /// (aster/blanket-flower style).
    RosetteFlower,
    /// Several small blooms clustered on a branched crown
    /// (allium/lilac/spire style).
    ClusterBlossom,
}

/// Facts the procedural flower builder needs for one block occurrence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flower3dSpec {
    /// Which flower family to build.
    pub archetype: Flower3dArchetype,
    /// Current growth stage (`0` = freshly planted).
    pub stage: u8,
    /// Maximum growth stage. `0` fails closed to the smallest silhouette.
    pub max_stage: u8,
    /// Extra caller seed mixed into the deterministic lean/jitter so two
    /// adjacent identical flowers still vary their pose.
    pub seed: u64,
    /// World-space block position, hashed into the pose jitter.
    pub block_pos: [i32; 3],
}

/// Default cap UV when no sprite guide is available: samples the upper
/// middle of the sprite, where cross-flower art concentrates its bloom.
const FLOWER_DEFAULT_CAP_UV: [f32; 2] = [0.5, 0.22];

/// Builds a deterministic procedural 3D flower for `spec`.
///
/// Same contract as [`build_3d_crop_mesh`]: block-local `0..=1` space,
/// monotonic growth, deterministic pose, and upward-blended foliage
/// normals on every quad.
pub fn build_3d_flower_mesh(spec: &Flower3dSpec) -> ExtrudedMesh {
    build_flower_mesh(spec, None)
}

/// [`build_3d_flower_mesh`] with live sprite analysis: `rgba` is a resolved
/// `16x16` RGBA cross sprite. Its blossom band steers the crown radius and
/// supplies the sampled cap UV, so the flower's top face picks up the real
/// atlas colour of its own head instead of a generic centre sample.
pub fn build_3d_flower_mesh_with_sprite(spec: &Flower3dSpec, rgba: &[u8]) -> ExtrudedMesh {
    build_flower_mesh(spec, analyze_sprite_silhouette(rgba))
}

fn build_flower_mesh(spec: &Flower3dSpec, guide: Option<SpriteSilhouette>) -> ExtrudedMesh {
    let t = stage_fraction(spec.stage, spec.max_stage);
    let head_scale = guide_head_scale(guide);
    let spread = guide_spread_scale(guide);
    let cap_uv = guide
        .map(|g| g.blossom_center)
        .unwrap_or(FLOWER_DEFAULT_CAP_UV);
    let mut mesh = match spec.archetype {
        Flower3dArchetype::CuppedFlower => build_cupped_flower(spec, t, head_scale, spread, cap_uv),
        Flower3dArchetype::RosetteFlower => {
            build_rosette_flower(spec, t, head_scale, spread, cap_uv)
        }
        Flower3dArchetype::ClusterBlossom => {
            build_cluster_blossom(spec, t, head_scale, spread, cap_uv)
        }
    };
    apply_foliage_normals(&mut mesh);
    mesh
}

/// Slender stem proportions: the beam width plus the two mid-leaf extents.
#[derive(Clone, Copy)]
struct StemShape {
    width: f32,
    leaf_reach: f32,
    leaf_lift: f32,
}

/// Stem helper shared by the flower families: a slightly leaning slender
/// beam from the soil line to `top`, plus two angled mid-leaves.
fn emit_flower_stem(
    mesh: &mut ExtrudedMesh,
    spec_seed: u64,
    block_pos: [i32; 3],
    salt: u64,
    top: [f32; 3],
    shape: StemShape,
) {
    let stem_w = shape.width;
    let (leaf_reach, leaf_lift) = (shape.leaf_reach, shape.leaf_lift);
    let lean = lean_dir_pose(spec_seed, block_pos, salt, 0.05);
    let top = [
        (top[0] + lean[0]).clamp(0.05, 0.95),
        top[1],
        (top[2] + lean[2]).clamp(0.05, 0.95),
    ];
    emit_beam(
        mesh,
        [0.5, stem_w * 0.5, 0.5],
        top,
        stem_w,
        stem_w,
        -1,
    );
    // Two mid-stem leaves at staggered heights, angled off the stem.
    for i in 0..2u64 {
        let ly = top[1] * (0.35 + 0.18 * i as f32);
        let f = ly / top[1].max(1e-6);
        let at = [0.5 + lean[0] * f, ly, 0.5 + lean[2] * f];
        let a = pose_jitter(spec_seed, block_pos, salt + 0x40 + i) * 8.0;
        let eighth = (a as u32 & 7) as f32 * (PI * 0.25);
        let (ca, sa) = (eighth.cos(), eighth.sin());
        emit_beam(
            mesh,
            at,
            [
                (at[0] + ca * leaf_reach).clamp(0.05, 0.95),
                (at[1] + leaf_lift).min(0.95),
                (at[2] + sa * leaf_reach).clamp(0.05, 0.95),
            ],
            0.045,
            0.016,
            -1,
        );
    }
}

/// Single showy bloom: slender stem, two mid leaves, one cupped petal
/// crown whose top cap samples the sprite's blossom texel.
fn build_cupped_flower(
    spec: &Flower3dSpec,
    t: f32,
    head_scale: f32,
    spread: f32,
    cap_uv: [f32; 2],
) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    let stem_h = 0.34 + 0.40 * t;
    let stem_top = [0.5, stem_h, 0.5];
    emit_flower_stem(
        &mut mesh,
        spec.seed,
        spec.block_pos,
        0x900,
        stem_top,
        StemShape {
            width: 0.065,
            leaf_reach: 0.13 * spread,
            leaf_lift: 0.07,
        },
    );
    // Bloom emerges once the stem is established, swelling with growth.
    let bloom_t = ((t - 0.30) / 0.70).clamp(0.0, 1.0);
    if bloom_t > 0.0 {
        let phase = pose_jitter(spec.seed, spec.block_pos, 0x950);
        emit_bloom(
            &mut mesh,
            [0.5, 0.5],
            stem_h + 0.01,
            (0.11 + 0.09 * bloom_t) * head_scale * spread,
            0.13 + 0.09 * bloom_t,
            6,
            phase,
            cap_uv,
            spec.seed,
            spec.block_pos,
            0,
        );
    }
    mesh
}

/// Low rosette flower: a flat fan of outward leaves around the soil line
/// plus a short stem carrying one modest bloom.
fn build_rosette_flower(
    spec: &Flower3dSpec,
    t: f32,
    head_scale: f32,
    spread: f32,
    cap_uv: [f32; 2],
) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    // Rosette fan: six low leaves radiating from the base, tips just above
    // the soil — the ground-hugging foliage signature.
    for i in 0..6u32 {
        let a = (i as f32 + pose_jitter(spec.seed, spec.block_pos, 0x960) * 0.5) * (PI / 3.0);
        let (ca, sa) = (a.cos(), a.sin());
        let reach = (0.26 + 0.10 * t) * spread;
        let tip_y =
            0.10 + 0.10 * t + pose_jitter(spec.seed, spec.block_pos, 0x961 + i as u64) * 0.05;
        emit_beam(
            &mut mesh,
            [0.5, 0.03, 0.5],
            [
                (0.5 + ca * reach).clamp(0.04, 0.96),
                tip_y.min(0.4),
                (0.5 + sa * reach).clamp(0.04, 0.96),
            ],
            0.06,
            0.018,
            -1,
        );
    }
    let stem_h = 0.26 + 0.30 * t;
    emit_flower_stem(
        &mut mesh,
        spec.seed,
        spec.block_pos,
        0x970,
        [0.5, stem_h, 0.5],
        StemShape {
            width: 0.055,
            leaf_reach: 0.10 * spread,
            leaf_lift: 0.06,
        },
    );
    let bloom_t = ((t - 0.35) / 0.65).clamp(0.0, 1.0);
    if bloom_t > 0.0 {
        emit_bloom(
            &mut mesh,
            [0.5, 0.5],
            stem_h + 0.01,
            (0.085 + 0.055 * bloom_t) * head_scale,
            0.11 + 0.07 * bloom_t,
            5,
            pose_jitter(spec.seed, spec.block_pos, 0x980),
            cap_uv,
            spec.seed,
            spec.block_pos,
            0,
        );
    }
    mesh
}

/// Clustered blossom: one main stem splitting into a whorl of small blooms
/// at staggered heights — the allium/lilac silhouette.
fn build_cluster_blossom(
    spec: &Flower3dSpec,
    t: f32,
    head_scale: f32,
    spread: f32,
    cap_uv: [f32; 2],
) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    let stem_h = 0.40 + 0.38 * t;
    emit_flower_stem(
        &mut mesh,
        spec.seed,
        spec.block_pos,
        0x990,
        [0.5, stem_h, 0.5],
        StemShape {
            width: 0.06,
            leaf_reach: 0.11 * spread,
            leaf_lift: 0.06,
        },
    );
    let bloom_t = ((t - 0.30) / 0.70).clamp(0.0, 1.0);
    if bloom_t <= 0.0 {
        return mesh;
    }
    // Central bloom crowns the stem.
    emit_bloom(
        &mut mesh,
        [0.5, 0.5],
        stem_h + 0.01,
        (0.09 + 0.06 * bloom_t) * head_scale,
        0.11 + 0.07 * bloom_t,
        5,
        pose_jitter(spec.seed, spec.block_pos, 0x9a0),
        cap_uv,
        spec.seed,
        spec.block_pos,
        0,
    );
    // Whorl of smaller satellite blooms on thin branches around the top.
    let satellites = 1 + usize::from(bloom_t > 0.45) + usize::from(bloom_t > 0.7);
    for i in 0..satellites {
        let a = (i as f32 / satellites.max(1) as f32
            + pose_jitter(spec.seed, spec.block_pos, 0x9b0) * 0.4)
            * PI
            * 2.0;
        let (ca, sa) = (a.cos(), a.sin());
        let ring_r = (0.09 + 0.05 * bloom_t) * spread;
        let bx = (0.5 + ca * ring_r).clamp(0.08, 0.92);
        let bz = (0.5 + sa * ring_r).clamp(0.08, 0.92);
        let by = stem_h * (0.82 + 0.10 * pose_jitter(spec.seed, spec.block_pos, 0x9c0 + i as u64));
        // Thin branch from the stem to the satellite.
        emit_beam(
            &mut mesh,
            [0.5 + ca * 0.02, by - 0.05, 0.5 + sa * 0.02],
            [bx, by, bz],
            0.025,
            0.025,
            -1,
        );
        emit_bloom(
            &mut mesh,
            [bx, bz],
            by,
            (0.055 + 0.035 * bloom_t) * head_scale,
            0.08 + 0.05 * bloom_t,
            5,
            pose_jitter(spec.seed, spec.block_pos, 0x9d0 + i as u64),
            cap_uv,
            spec.seed,
            spec.block_pos,
            0,
        );
    }
    mesh
}

// ---------------------------------------------------------------------------
// Tier 2: SmartBotanicalExtrude — generic modded flora/crops
// ---------------------------------------------------------------------------

/// Facts the smart botanical builder needs for one modded cross sprite.
/// Construct via [`analyze_sprite_silhouette`] so every field carries real
/// measured texture data — there is intentionally no per-mod lookup.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SmartBotanicalSpec {
    /// Measured sprite silhouette.
    pub silhouette: SpriteSilhouette,
    /// Growth fraction in `0.0..=1.0` (clamped; `0` = newly planted).
    pub growth: f32,
    /// Caller seed mixed into the deterministic pose jitter.
    pub seed: u64,
    /// World-space block position, hashed into the pose jitter.
    pub block_pos: [i32; 3],
}

/// Builds a 3D botanical mesh for an arbitrary modded cross sprite purely
/// from its measured [`SpriteSilhouette`]:
///
/// * **lower stem zone** (sprite bottom band) -> a slender central stalk
///   whose width follows the narrowest bottom-band row;
/// * **mid foliage zone** -> a fan of thin angled leaf cards whose count
///   and reach follow the sprite's canopy spread;
/// * **upper blossom/fruit zone** (sprite top band, falling back to the
///   middle band) -> a 3D cupped crown whose radius follows the band width
///   and whose top cap samples the band's real atlas UV.
///
/// No block ids, tags or namespaces are consulted — a Quark bloom, a
/// Farmer's-Delight-style produce sprite and a homebrew addon all flow
/// through the same measured path. Degenerate silhouettes (zero opaque
/// texels) fail closed to an empty mesh.
pub fn build_smart_botanical_mesh(spec: &SmartBotanicalSpec) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    let sil = &spec.silhouette;
    if sil.opaque_texels == 0 {
        return mesh;
    }
    let growth = spec.growth.clamp(0.0, 1.0);
    let jitter = |salt: u64| pose_jitter(spec.seed, spec.block_pos, salt);

    // --- Lower stem zone: slender central stalk -------------------------
    let sx = (0.5 + (sil.centroid[0] - 0.5) * 0.5).clamp(0.32, 0.68);
    let lean = lean_dir_pose(spec.seed, spec.block_pos, 0xB00, 0.05);
    let stem_w = (sil.stem_width / BOTANICAL_SPRITE_DIM as f32 * 0.9)
        .clamp(0.03, 0.10)
        .max(0.03);
    let stem_h = 0.30 + 0.36 * growth;
    emit_beam(
        &mut mesh,
        [sx, stem_w * 0.5, 0.5],
        [
            (sx + lean[0]).clamp(0.05, 0.95),
            stem_h,
            (0.5 + lean[2]).clamp(0.05, 0.95),
        ],
        stem_w,
        stem_w,
        -1,
    );

    // --- Mid foliage zone: angled thin leaf cards -----------------------
    let leaf_count = 3 + (sil.spread * 4.0) as usize;
    let leaf_reach = (0.15 + 0.24 * sil.spread).clamp(0.15, 0.42);
    for i in 0..leaf_count {
        let a = (i as f32 / leaf_count as f32 + jitter(0xB10 + i as u64) * 0.5) * PI * 2.0;
        let (ca, sa) = (a.cos(), a.sin());
        let ly = stem_h * (0.45 + 0.25 * jitter(0xB20 + i as u64));
        let f = (ly / stem_h.max(1e-6)).clamp(0.0, 1.0);
        let at = [sx + lean[0] * f, ly, 0.5 + lean[2] * f];
        let lift = 0.06 + 0.14 * growth;
        emit_beam(
            &mut mesh,
            at,
            [
                (at[0] + ca * leaf_reach).clamp(0.04, 0.96),
                (at[1] + lift).min(0.95),
                (at[2] + sa * leaf_reach).clamp(0.04, 0.96),
            ],
            0.05,
            0.016,
            -1,
        );
    }

    // --- Upper blossom/fruit zone: 3D cupped crown ----------------------
    // The crown only exists once the sprite actually has an upper mass;
    // its size, petal count and cap UV all come from the measurement.
    let crown_base = (stem_h * 0.75 + 0.28).clamp(stem_h + 0.06, 0.82);
    let crown_t = ((growth - 0.25) / 0.75).clamp(0.0, 1.0);
    if crown_t > 0.0 {
        let radius = (sil.blossom_width / BOTANICAL_SPRITE_DIM as f32 * 0.85)
            .clamp(0.06, 0.24)
            * (0.45 + 0.55 * crown_t);
        let petals = 5 + (sil.spread * 3.0) as usize;
        emit_bloom(
            &mut mesh,
            [sx, 0.5 + (sil.centroid[1] - 0.5) * 0.1],
            crown_base,
            radius,
            0.10 + 0.09 * crown_t,
            petals,
            jitter(0xB30),
            sil.blossom_center,
            spec.seed,
            spec.block_pos,
            0,
        );
    }
    apply_foliage_normals(&mut mesh);
    mesh
}

// ---------------------------------------------------------------------------
// 0.5-texel outward ore vein relief
// ---------------------------------------------------------------------------

/// Outward relief depth for ore vein texels: half a sprite texel
/// (`0.5 / 16`), subtle enough to keep the vanilla silhouette while making
/// the mineral flecks read as real geometry.
pub const ORE_RELIEF_DEPTH: f32 = 0.5 / 16.0;

/// Maps a face-local relief plate (`x = u`, `y = 1 - v`, `z` outward from
/// the block surface) onto block space for `dir`, returning the
/// `(rotation, translation)` pair for [`ExtrudedMesh::affine`]. Every
/// rotation is a proper 90-degree grid rotation (determinant `+1`), so
/// winding and outwardness survive untouched.
fn ore_relief_transform(dir: Direction) -> ([[f32; 3]; 3], [f32; 3]) {
    match dir {
        // Face y=1: u -> +x, v -> +z, outward +y.
        Direction::Up => (
            [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]],
            [0.0, 1.0, 1.0],
        ),
        // Face y=0: u -> 1-x, v -> +z, outward -y.
        Direction::Down => (
            [[-1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, -1.0, 0.0]],
            [1.0, 0.0, 1.0],
        ),
        // Face z=0: u -> 1-x, v -> 1-y, outward -z.
        Direction::North => (
            [[-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]],
            [1.0, 0.0, 0.0],
        ),
        // Face z=1: u -> +x, v -> 1-y, outward +z.
        Direction::South => (
            [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            [0.0, 0.0, 1.0],
        ),
        // Face x=0: u -> +z, v -> 1-y, outward -x.
        Direction::West => (
            [[0.0, 0.0, -1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]],
            [0.0; 3],
        ),
        // Face x=1: u -> 1-z, v -> 1-y, outward +x.
        Direction::East => (
            [[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]],
            [1.0, 0.0, 1.0],
        ),
    }
}

/// Builds the 0.5-texel outward relief mesh for an ore block.
///
/// `vein_mask` is a `16x16` face-space occupancy grid (`vein_mask[v * 16 +
/// u]`, row 0 = texture top) describing which texels carry mineral vein art.
/// Every non-zero texel is extruded outward by [`ORE_RELIEF_DEPTH`] on each
/// face whose bit is set in `exposed_faces` (a [`Direction::bit`] mask, so
/// `Down = 1 << 0 .. East = 1 << 5`). Faces not set emit zero quads — strict
/// hidden-face culling. An empty mask or an `exposed_faces` of `0` fails
/// closed to an empty mesh.
///
/// Per face the plate is greedy-merged exactly like the sprite extruder:
/// one front quad per merged vein span, one rim quad per boundary run, and
/// no inner face (the base cube already owns that plane, so nothing
/// z-fights). UVs stay in sprite space so the raised pixels keep their
/// exact texture footprint.
pub fn build_3d_ore_relief(vein_mask: &[u8; 256], exposed_faces: u8) -> ExtrudedMesh {
    let mut mesh = ExtrudedMesh::new();
    if exposed_faces & 0x3f == 0 {
        return mesh;
    }
    // Occupancy follows the caller's non-zero convention, not the sprite
    // alpha cutoff: any vein intensity raises a fleck.
    let mut mask = [0u8; 256];
    for i in 0..256 {
        mask[i] = u8::from(vein_mask[i] != 0) * 255;
    }
    if !mask.iter().any(|&a| a != 0) {
        return mesh;
    }
    for dir in Direction::ALL {
        if exposed_faces & dir.bit() == 0 {
            continue;
        }
        let mut plate = extrude_alpha_mask_16x16(&mask, ORE_RELIEF_DEPTH);
        // Drop the inner face quads: they sit coplanar with the base cube
        // face and only cause depth fighting.
        plate.quads.retain(|q| q.normal[2] > -0.5);
        let (m, t) = ore_relief_transform(dir);
        plate.affine(m, [0.0; 3], t);
        mesh.append(&plate);
    }
    mesh
}

// ---------------------------------------------------------------------------
// Prototype atlas cache (bake once, emit translated instances)
// ---------------------------------------------------------------------------

/// Hashable identity of a baked prototype mesh. The block position is never
/// part of the key: per-block effects like the deterministic crop jitter
/// are pure translations applied at emission time, so every block sharing
/// a sprite and shape reuses one extrusion.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum VanillaPlus3dKey {
    /// A `16x16` alpha sprite extruded into a cross/`#` blade mesh.
    CrossSprite { alpha: [u8; 256], layout: CrossLayout },
    /// Amethyst/dripstone/pickle spike cluster.
    Crystal { stage: CrystalStage, facing: Direction },
    /// Rail layout + powered tint.
    Rail { shape: RailShape, powered: bool },
    /// Ladder plate facing.
    Ladder { facing: Direction },
    /// Chain/iron-bars/torch/lantern fixture.
    Fixture { kind: FixtureKind },
    /// Voxel sun (`None`) or one of the 8 voxel moon phases.
    Celestial { moon_phase: Option<u8> },
    /// Ore vein relief plates for a vein mask + exposed-face bitmask.
    OreRelief { vein_mask: [u8; 256], exposed_faces: u8 },
    /// Caller-namespaced identity for anything else (e.g. a spec hash).
    Custom(u64),
}

/// Pre-bakes Vanilla+ 3D prototype meshes once per sprite/block key (e.g.
/// at resource-pack load) so the mesher can emit translated instances with
/// zero re-extrusion and zero per-block mask allocations. Meshing a
/// thousand identical wheat blocks costs one extrusion plus a thousand
/// quad copies instead of a thousand extrusions.
///
/// Not thread-safe by itself — wrap it at the layer that owns meshing.
#[derive(Default)]
pub struct VanillaPlus3dAtlasCache {
    prototypes: HashMap<VanillaPlus3dKey, ExtrudedMesh>,
    bakes: u64,
    cache_hits: u64,
    cache_misses: u64,
}

impl VanillaPlus3dAtlasCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of baked prototypes held.
    pub fn len(&self) -> usize {
        self.prototypes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.prototypes.is_empty()
    }

    /// Total prototype bakes performed (a bake happens exactly once per new
    /// key; re-emission never re-extrudes).
    pub fn bakes(&self) -> u64 {
        self.bakes
    }

    /// Successful [`emit_translated_into`](Self::emit_translated_into)
    /// calls — each one reuses a baked prototype with no extrusion.
    pub fn cache_hits(&self) -> u64 {
        self.cache_hits
    }

    /// [`emit_translated_into`](Self::emit_translated_into) calls that
    /// found no prototype (caller should have baked first).
    pub fn cache_misses(&self) -> u64 {
        self.cache_misses
    }

    /// Insert a pre-baked prototype (the resource-pack-load path). Replaces
    /// any existing prototype under the same key.
    pub fn bake(&mut self, key: VanillaPlus3dKey, mesh: ExtrudedMesh) {
        self.bakes += 1;
        self.prototypes.insert(key, mesh);
    }

    /// Fetch the prototype for `key`, baking it via `bake` on a miss.
    pub fn prototype_or_bake(
        &mut self,
        key: VanillaPlus3dKey,
        bake: impl FnOnce() -> ExtrudedMesh,
    ) -> &ExtrudedMesh {
        if !self.prototypes.contains_key(&key) {
            self.bake(key.clone(), bake());
        }
        self.prototypes.get(&key).expect("just baked")
    }

    /// Emit the cached prototype's quads translated by `offset` into
    /// `out_quads` — the instancing fast path: a plain quad copy plus an
    /// add per vertex, no mask, no edge detection, no extrusion.
    ///
    /// Returns the number of quads emitted (bounded by
    /// [`MAX_UPGRADE_QUADS`]); `0` and a counted `cache_miss` when `key`
    /// has no baked prototype.
    pub fn emit_translated_into(
        &mut self,
        key: &VanillaPlus3dKey,
        offset: [f32; 3],
        out_quads: &mut Vec<ExtrudedQuad>,
    ) -> usize {
        let Some(proto) = self.prototypes.get(key) else {
            self.cache_misses += 1;
            return 0;
        };
        self.cache_hits += 1;
        let mut emitted = 0;
        for q in &proto.quads {
            if out_quads.len() >= MAX_UPGRADE_QUADS {
                break;
            }
            let mut q = *q;
            for p in &mut q.positions {
                p[0] += offset[0];
                p[1] += offset[1];
                p[2] += offset[2];
            }
            out_quads.push(q);
            emitted += 1;
        }
        emitted
    }

    /// Emit one cross-sprite block (crops/flora): bakes the blade mesh once
    /// per `(alpha, layout)`, then emits it translated so the result equals
    /// [`build_3d_cross_mesh`]`(alpha, layout, block)` shifted by `block`.
    /// The bake uses block `[0, 0, 0]`, so the emission offset subtracts
    /// that bake's jitter and adds this block's — the per-block jitter
    /// semantics are preserved exactly.
    pub fn emit_cross_sprite_into(
        &mut self,
        alpha: &[u8; 256],
        layout: CrossLayout,
        block: [i32; 3],
        out_quads: &mut Vec<ExtrudedQuad>,
    ) -> usize {
        let key = VanillaPlus3dKey::CrossSprite {
            alpha: *alpha,
            layout,
        };
        self.prototype_or_bake(key.clone(), || {
            build_3d_cross_mesh(alpha, layout, [0, 0, 0])
        });
        let [b0x, b0z] = block_jitter([0, 0, 0]);
        let [jx, jz] = block_jitter(block);
        self.emit_translated_into(
            &key,
            [
                block[0] as f32 + jx - b0x,
                block[1] as f32,
                block[2] as f32 + jz - b0z,
            ],
            out_quads,
        )
    }
}

// ---------------------------------------------------------------------------
// Mesh fingerprinting
// ---------------------------------------------------------------------------

/// Deterministic FNV-1a fingerprint over every quad's positions, UVs and
/// `tint_index` — the stable pin used by golden-hash tests to detect any
/// drift in generated crop or relief geometry.
pub fn mesh_fingerprint(mesh: &ExtrudedMesh) -> u64 {
    let mut buf = Vec::with_capacity(mesh.quads.len() * 100);
    for q in &mesh.quads {
        for p in &q.positions {
            for &c in p {
                buf.extend_from_slice(&c.to_bits().to_ne_bytes());
            }
        }
        for uv in &q.uv {
            for &c in uv {
                buf.extend_from_slice(&c.to_bits().to_ne_bytes());
            }
        }
        buf.extend_from_slice(&q.tint_index.to_ne_bytes());
    }
    megu_core::perf_kit::fnv1a64(&buf)
}

// ---------------------------------------------------------------------------
// Fixture-family classification
// ---------------------------------------------------------------------------

#[cfg(test)]
mod fixture_family_tests {
    use super::*;

    /// The torch and lantern families the classifier used to spell out as a
    /// table. The attribute rule must keep every one of them a fixture.
    #[test]
    fn every_vanilla_torch_and_lantern_stays_a_fixture() {
        for id in [
            "torch",
            "wall_torch",
            "soul_torch",
            "soul_wall_torch",
            "redstone_torch",
            "redstone_wall_torch",
            "lantern",
            "soul_lantern",
            "chain",
            "iron_bars",
        ] {
            assert_eq!(
                classify_vanilla_plus_block(id, false),
                Some(VanillaPlusCategory::FixturesAndChains),
                "{id} must classify as a fixture"
            );
        }
    }

    /// The same families in any namespace, which is what the attribute rule
    /// buys: a modded torch takes the fixture geometry instead of the generic
    /// cross-plane fallback.
    #[test]
    fn modded_torch_and_lantern_siblings_join_the_family() {
        for id in ["mymod:glow_torch", "mymod:wall_glow_torch", "mymod:spirit_lantern"] {
            assert_eq!(
                classify_vanilla_plus_block(id, false),
                Some(VanillaPlusCategory::FixturesAndChains),
                "{id} must join the fixture family its suffix names"
            );
        }
        // `lamp` is not the fixture suffix, so a non-cross id still stays flat.
        assert_eq!(classify_vanilla_plus_block("mymod:spirit_lamp", false), None);
    }

    /// The two full cubes whose ids merely end in `lantern` keep the vanilla
    /// cube, so the attribute rule cannot swallow a pumpkin or a sea lantern.
    #[test]
    fn lantern_suffixed_cubes_stay_flat() {
        for id in ["sea_lantern", "jack_o_lantern"] {
            assert_eq!(
                classify_vanilla_plus_block(id, false),
                None,
                "{id} is a cube, not a hanging fixture"
            );
        }
    }
}

#[cfg(test)]
mod rim_uv_and_hash_grid_tests {
    use super::*;

    #[test]
    fn hash_grid_cross_offsets_perpendicular_blade_vertically() {
        let mesh = build_3d_cross_mesh(&[255u8; 256], CrossLayout::HashGrid, [3, 64, -7]);
        assert_eq!(mesh.quad_count(), 24, "four 6-quad blades");
        let mut saw_base_y = false;
        let mut saw_lifted_y = false;
        for q in &mesh.quads {
            for p in &q.positions {
                assert!(
                    (0.0..=1.0).contains(&p[1]),
                    "HashGrid vertex y={} escaped 0..=1",
                    p[1]
                );
            }
            if q.normal[1].abs() > 0.5 {
                let y = q.positions[0][1];
                if y.abs() < 1e-6 || (y - 1.0).abs() < 1e-6 {
                    saw_base_y = true;
                } else if (y - 0.0005).abs() < 1e-5 || (y - 0.9995).abs() < 1e-5 {
                    saw_lifted_y = true;
                }
            }
        }
        assert!(saw_base_y && saw_lifted_y, "expected both unshifted and anti-z-fight shifted blades");
    }

    #[test]
    fn extrude_alpha_mask_insets_rim_uvs_inside_opaque_texel() {
        let mut mask = [0u8; 256];
        let (tx, ty) = (6usize, 9usize);
        mask[ty * 16 + tx] = 255;

        let generic = extrude_alpha_mask(16, 16, &mask, TEXEL);
        let fast = extrude_alpha_mask_16x16(&mask, TEXEL);
        assert_eq!(generic, fast, "16x16 bitboard path must match generic path");

        let (u_lo, u_hi) = (tx as f32 * TEXEL, (tx + 1) as f32 * TEXEL);
        let (v_lo, v_hi) = (ty as f32 * TEXEL, (ty + 1) as f32 * TEXEL);
        let mut rims = 0usize;
        for q in &generic.quads {
            if q.normal[2].abs() > 0.5 {
                continue;
            }
            rims += 1;
            if q.normal[0].abs() > 0.5 {
                for uv in &q.uv {
                    assert!(
                        uv[0] > u_lo && uv[0] < u_hi,
                        "vertical rim u={} touched transparent border [{u_lo}, {u_hi}]",
                        uv[0]
                    );
                }
            } else {
                for uv in &q.uv {
                    assert!(
                        uv[1] > v_lo && uv[1] < v_hi,
                        "horizontal rim v={} touched transparent border [{v_lo}, {v_hi}]",
                        uv[1]
                    );
                }
            }
        }
        assert_eq!(rims, 4);
    }
}
