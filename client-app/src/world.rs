// SPDX-License-Identifier: LGPL-3.0-or-later
//! Live Protocol 767 world cache, block-state classification, `client-port`
//! greedy meshing + vertex packing + translucent sorting, and collision lookup.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque, hash_map::Entry};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Instant;

use megu_core::coords::{CoordMap, DimIndex, SectionKey};
use megu_core::render_cs::{
    bfs_visible_sections, BfsScratch, SectionRenderMetadata, SectionVisBits,
};

use megu_client_mesh::ffi::{PackedVertex, pack_vertices_into, sort_translucent_into};
use megu_client_mesh::vanilla_block_models::{BakedBlockStateCache, VanillaBlockModelCatalog};
use megu_client_mesh::{
    ALL_FACES, BakedTerrainFace, Block, BlockShape, CUTOUT, CompactLight,
    CompressedSection, DirectionBuckets, FLUID_TINTED, FaceVisibility, LAVA, LIGHT_BYTES, Layer,
    Light, MeshCache, MissingNeighbor, NO_FLUID, OPAQUE, Quad, ReleasedMeshMeta, RenderRegions,
    SAME_STATE_CULL, SECTION_CELLS, SOLID, Section, SectionBlocks, SectionCoord, SectionGraph,
    TINTED, TRANSLUCENT, WATER, WATERLOGGED, section_index,
};
use megu_kernel::occlusion_table::{CoalescedLightQueue, QueuedLightEdit};
use megu_kernel::skeletal_anim::{
    AnimationClip, AnimationController, AnimationError, BoneMask, LoopMode, MAX_CLIPS, SkeletonRig,
    decode_animation_trigger, parse_animation_json, parse_geometry_json, parse_jem_model,
    parse_jpm_model,
};
use megu_kernel::{
    Aabb, FluidCell, FluidKind, LightEdit, LightEngine, LightFact, LightKind, LightUpdateMultiWord,
    PalettedSection, Registry, STATE_COUNT,
};

use crate::protocol::{
    ChunkBiomeData, DecodedBlockEntity, DecodedBossBarAction, DecodedChunk,
    DecodedEntityMetadataEntry, DecodedLightData, DecodedParticleOptions, DimensionMeta,
    MapItemIcon, NbtValue, PlayEvent, PlayerTeamInfo, VisualLevelEvent, WireAttribute, WireReader,
    WireTagRegistry,
    bitset_get, decode_boss_bar_action, decode_entity_metadata, decode_paletted_container,
    decode_particle_options, visual_level_event,
};
use crate::visual_facts::{self, ChunkRenderLayer, TintSource};
/// Texture-name to block-atlas sprite lookup used to certify when a baked
/// full-cube model is compatible with the existing greedy terrain stream.
pub type BlockAtlasSpriteLookup = Arc<dyn Fn(&str) -> Option<u32> + Send + Sync>;

// ---------------------------------------------------------------------------
// Vertex packing and translucent sorting
// ---------------------------------------------------------------------------
/// Pack four 16-byte vertices per quad, corner order preserved.
///
/// Delegates to the in-crate packer, which applies the same validation and the
/// same vertex layout as the C ABI entry point in a single pass. The former
/// query-call-then-fill pair validated every quad twice per section rebuild.
pub fn pack_vertices(quads: &[Quad]) -> Result<Vec<PackedVertex>, i32> {
    let mut out = Vec::with_capacity(quads.len().saturating_mul(4));
    pack_vertices_into(quads, &mut out)?;
    Ok(out)
}
/// Order translucent quad indices back-to-front from `camera`.
///
/// Same single-pass rationale as [`pack_vertices`]: one walk of `quads`
/// validates, keys and sorts, instead of a counting query followed by a fill.
pub fn sort_translucent(quads: &[Quad], camera: [f32; 3]) -> Result<Vec<u32>, i32> {
    let mut out = Vec::new();
    sort_translucent_into(quads, camera, &mut out)?;
    Ok(out)
}

/// Order-sensitive 64-bit fingerprint of one section's packed vertices.
///
/// `client-gpu` compares it to detect changed section payloads, so it must be
/// deterministic across runs, threads and replicas, and it must move when any
/// byte of the buffer moves. Folding each vertex's four `u32` lanes into two
/// `u64` words and mixing them with one rotate-multiply step per word does that
/// without hashing 16 bytes at a time through SipHash, and the length finalizer
/// keeps a buffer from colliding with a prefix of a longer one. This is a
/// change detector, not a cryptographic digest.
pub fn packed_vertices_digest(vertices: &[PackedVertex]) -> u64 {
    // `0x9E3779B97F4A7C15`: the odd 64-bit golden-ratio mix word.
    const MIX: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut digest = 0u64;
    for vertex in vertices {
        let low = (u64::from(vertex.position) << 32) | u64::from(vertex.state_id);
        let high = (u64::from(vertex.attributes) << 32) | u64::from(vertex.tint);
        digest = (digest.rotate_left(5) ^ low).wrapping_mul(MIX);
        digest = (digest.rotate_left(5) ^ high).wrapping_mul(MIX);
    }
    (digest ^ vertices.len() as u64).wrapping_mul(MIX)
}

// ---------------------------------------------------------------------------
// Block-state registry (loads assets/block_states_1211.json or uses fallback)
// ---------------------------------------------------------------------------

const FLAG_AIR: u8 = 1;
const FLAG_SOLID: u8 = 8;
/// `flag_bits.fluid`: `BlockState.getFluidState()` is non-empty — a liquid,
/// `waterlogged=true`, kelp, seagrass or the bubble column.
const FLAG_FLUID: u8 = 16;

#[derive(Clone, Copy, Debug)]
struct LocalBox {
    min: [f64; 3],
    max: [f64; 3],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DynamicBlockState {
    pub name: String,
    pub opacity: u8,
    pub luminance: u8,
    pub visual_flags: u8,
    pub occlusion_mask: u8,
    pub tint_lane: u8,
}

impl DynamicBlockState {
    fn from_facts_byte(name: String, facts_byte: u8) -> Self {
        let opacity = facts_byte & 0x0f;
        let wl = state_property(name.as_str(), "waterlogged") == Some("true");
        let opaque_full = opacity >= 15 && !wl;
        Self {
            name,
            opacity,
            luminance: facts_byte >> 4,
            visual_flags: if opaque_full { 0 } else { 1 | if wl { 1 << 2 } else { 0 } },
            occlusion_mask: if opaque_full { ALL_FACES | (1 << 6) | (1 << 7) } else { 1 << 7 },
            tint_lane: 0,
        }
    }

    fn from_v3(name: String, facts_byte: u8, visual_flags: u8, occlusion_mask: u8, tint_lane: u8) -> Self {
        Self { name, opacity: facts_byte & 0x0f, luminance: facts_byte >> 4, visual_flags, occlusion_mask, tint_lane }
    }

    fn light_fact(&self) -> LightFact {
        let solid = (self.occlusion_mask & (1 << 6)) != 0 && self.opacity >= 15;
        LightFact {
            opacity: self.opacity.min(15),
            emission: self.luminance.min(15),
            occlusion: if solid { [0x0f; 6] } else { [0; 6] },
        }
    }
}

pub struct BlockTable {
    mesh_blocks: Vec<Block>,
    shapes: Vec<LocalBox>,
    collision_shapes: Vec<Vec<u16>>,
    fluid_cells: Vec<FluidCell>,
    air_mask: Vec<bool>,
    /// Per-state registry name (`"minecraft:oak_planks"`) when the table was
    /// built from `block_states_1211.json`; empty in builtin fallback mode.
    state_names: Vec<String>,
    /// Precomputed biome tint lane per vanilla state id, derived from
    /// `state_names` and `visual_facts::active()` once at table construction.
    biome_tint_kinds: Vec<Option<BiomeTintKind>>,
    biome_tints: BiomeTintResolver,
    /// Sparse registry for modded dynamic states. Dynamic ids start at
    /// `STATE_COUNT` (`26_684`) on the mod protocol, with Create-band rows
    /// directly above vanilla and generic mod rows at `1_000_000+`; extending
    /// the dense per-state arrays to the maximum id would waste memory.
    dynamic_states: BTreeMap<u32, DynamicBlockState>,
    /// Exclusive state bound including installed dynamic ids.
    dynamic_state_limit: usize,
    /// O(1) state→material table built once alongside `state_names`
    /// (empty → StoneLike fallback in builtin mode).
    acoustic_lut: crate::spatial_audio::AcousticMaterialLut,
    /// Vanilla `Options.graphicsMode`: Fancy leaves are cutout/mipped, Fast opaque.
    fancy_leaves: bool,
    pub loaded_from_json: bool,
    pub source_path: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BiomeTintKind {
    Grass,
    Foliage,
    Water,
}

#[derive(Clone, Debug, Default)]
pub struct BiomeColormap {
    grass_rgba: Option<Vec<u8>>,
    foliage_rgba: Option<Vec<u8>>,
}

impl BiomeColormap {
    pub fn from_rgba(grass: Option<Vec<u8>>, foliage: Option<Vec<u8>>) -> Result<Self, String> {
        const RGBA_BYTES: usize = 256 * 256 * 4;
        for (name, bytes) in [("grass", &grass), ("foliage", &foliage)] {
            if bytes
                .as_ref()
                .is_some_and(|pixels| pixels.len() != RGBA_BYTES)
            {
                return Err(format!(
                    "{name} colormap must contain exactly {RGBA_BYTES} RGBA bytes"
                ));
            }
        }
        Ok(Self {
            grass_rgba: grass,
            foliage_rgba: foliage,
        })
    }

    /// Vanilla `GrassColor.get`/`FoliageColor.get` against this colormap.
    /// `None` means the kind has no decoded colormap at all, which is the
    /// only state vanilla never has.
    fn sample(&self, kind: BiomeTintKind, temperature: f32, downfall: f32) -> Option<u32> {
        let pixels = match kind {
            BiomeTintKind::Grass => self.grass_rgba.as_ref()?,
            BiomeTintKind::Foliage => self.foliage_rgba.as_ref()?,
            BiomeTintKind::Water => return None,
        };
        let (x, y) = colormap_cell(temperature, downfall);
        let index = (y << 8) | x;
        let mut at = usize::try_from(index).ok()?;
        if at >= COLORMAP_CELLS {
            // Vanilla `k >= pixels.length` fallback. Unreachable from the
            // biome path because `colormap_cell` clamps the way
            // `Biome.getGrassColor`/`getFoliageColor` clamp, but kept so a
            // non-climate caller cannot read past the map.
            return Some(colormap_overflow(kind));
        }
        at *= 4;
        Some(
            (u32::from(pixels[at]) << 16)
                | (u32::from(pixels[at + 1]) << 8)
                | u32::from(pixels[at + 2]),
        )
    }
}

/// Colormap side in cells: `textures/colormap/grass.png` is 256×256.
const COLORMAP_CELLS: usize = 256 * 256;

/// Vanilla else-branch colour when the colormap index leaves the map:
/// `GrassColor` returns the raw `-65281` magenta sentinel, `FoliageColor`
/// its default (`dcq.c()`, `#48b518`).
fn colormap_overflow(kind: BiomeTintKind) -> u32 {
    match kind {
        BiomeTintKind::Grass => 0x00ff_00ff,
        BiomeTintKind::Foliage => 0x0048_b518,
        BiomeTintKind::Water => 0x003f_76e4,
    }
}

/// Vanilla colormap cell for a biome climate: `Mth.clamp` in `f32` (as
/// `Biome.getGrassColor`/`getFoliageColor` do), then `GrassColor.get`'s `int`
/// math in `f64` — plain truncation toward zero, no rounding. Widening *after*
/// the clamp is what makes plains land on cell 50 and taiga on 203; keeping
/// the multiply in `f32` rounds both off by one cell.
fn colormap_cell(temperature: f32, downfall: f32) -> (i32, i32) {
    let temperature = f64::from(temperature.clamp(0.0, 1.0));
    let downfall = f64::from(downfall.clamp(0.0, 1.0)) * temperature;
    (
        ((1.0 - temperature) * 255.0) as i32,
        ((1.0 - downfall) * 255.0) as i32,
    )
}

/// Vanilla `grass_color_modifier` modes that affect colormap-derived grass
/// colors after the temperature/downfall lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BiomeGrassColorModifier {
    /// Dark forest: average the colormap color with `0x28340a`.
    DarkForest,
    /// Swamp family noise selects two fixed greens. The resolver has no
    /// block-position input, so it uses vanilla's dominant `0x6a7039` branch.
    Swamp,
}

/// One biome registry climate/tint record. Ids are the biome palette ids used
/// by the chunk wire format (the canonical vanilla order is alphabetical for
/// the 64 built-in 1.21.1 biomes). Colors are `0xRRGGBB`; `None` means the
/// temperature/downfall colormap lookup is authoritative.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BiomeClimateEntry {
    pub biome_id: u32,
    pub temperature: f32,
    pub downfall: f32,
    pub grass_color: Option<u32>,
    pub foliage_color: Option<u32>,
    pub water_color: Option<u32>,
    pub grass_color_modifier: Option<BiomeGrassColorModifier>,
}

const fn biome_climate(
    biome_id: u32,
    temperature: f32,
    downfall: f32,
    grass_color: Option<u32>,
    foliage_color: Option<u32>,
    water_color: u32,
) -> BiomeClimateEntry {
    BiomeClimateEntry {
        biome_id,
        temperature,
        downfall,
        grass_color,
        foliage_color,
        water_color: Some(water_color),
        grass_color_modifier: None,
    }
}

const fn biome_climate_mod(
    biome_id: u32,
    temperature: f32,
    downfall: f32,
    grass_color: Option<u32>,
    foliage_color: Option<u32>,
    water_color: u32,
    grass_color_modifier: BiomeGrassColorModifier,
) -> BiomeClimateEntry {
    BiomeClimateEntry {
        grass_color_modifier: Some(grass_color_modifier),
        ..biome_climate(
            biome_id,
            temperature,
            downfall,
            grass_color,
            foliage_color,
            water_color,
        )
    }
}

/// Canonical vanilla 1.21.1 biome climates in registry/alphabetical order.
/// Values mirror the vanilla `data/minecraft/worldgen/biome/*.json` records;
/// explicit colors are the fixed `effects.*_color` overrides. Biomes without
/// an override use the grass/foliage colormap and water color 0x3f76e4.
pub const VANILLA_BIOME_CLIMATES_1_21_1: [BiomeClimateEntry; 64] = [
    biome_climate(0, 2.0, 0.0, Some(0x90814d), Some(0x9e814d), 0x3f76e4), // badlands
    biome_climate(1, 0.95, 0.9, None, None, 0x3f76e4),                    // bamboo_jungle
    biome_climate(2, 2.0, 0.0, None, None, 0x3f76e4),                     // basalt_deltas
    biome_climate(3, 0.8, 0.4, None, None, 0x3f76e4),                     // beach
    biome_climate(4, 0.6, 0.6, None, None, 0x3f76e4),                     // birch_forest
    biome_climate(5, 0.5, 0.8, Some(0xb6db61), Some(0xb6db61), 0x5db7ef), // cherry_grove
    biome_climate(6, 0.5, 0.5, None, None, 0x3d57d6),                     // cold_ocean
    biome_climate(7, 2.0, 0.0, None, None, 0x3f76e4),                     // crimson_forest
    biome_climate_mod(
        8,
        0.7,
        0.8,
        None,
        None,
        0x3f76e4,
        BiomeGrassColorModifier::DarkForest,
    ), // dark_forest
    biome_climate(9, 0.5, 0.5, None, None, 0x3d57d6),                     // deep_cold_ocean
    biome_climate(10, 0.8, 0.4, None, None, 0x3f76e4),                    // deep_dark
    biome_climate(11, 0.5, 0.5, None, None, 0x3938c9),                    // deep_frozen_ocean
    biome_climate(12, 0.5, 0.5, None, None, 0x45adf2),                    // deep_lukewarm_ocean
    biome_climate(13, 0.5, 0.5, None, None, 0x3f76e4),                    // deep_ocean
    biome_climate(14, 2.0, 0.0, None, None, 0x3f76e4),                    // desert
    biome_climate(15, 0.8, 0.4, None, None, 0x3f76e4),                    // dripstone_caves
    biome_climate(16, 0.5, 0.5, None, None, 0x3f76e4),                    // end_barrens
    biome_climate(17, 0.5, 0.5, None, None, 0x3f76e4),                    // end_highlands
    biome_climate(18, 0.5, 0.5, None, None, 0x3f76e4),                    // end_midlands
    biome_climate(19, 2.0, 0.0, Some(0x90814d), Some(0x9e814d), 0x3f76e4), // eroded_badlands
    biome_climate(20, 0.7, 0.8, None, None, 0x3f76e4),                    // flower_forest
    biome_climate(21, 0.7, 0.8, None, None, 0x3f76e4),                    // forest
    biome_climate(22, 0.0, 0.5, None, None, 0x3938c9),                    // frozen_ocean
    biome_climate(23, -0.7, 0.9, None, None, 0x3f76e4),                   // frozen_peaks
    biome_climate(24, 0.0, 0.5, None, None, 0x3938c9),                    // frozen_river
    biome_climate(25, -0.2, 0.8, None, None, 0x3f76e4),                   // grove
    biome_climate(26, 0.0, 0.5, None, None, 0x3f76e4),                    // ice_spikes
    biome_climate(27, -0.7, 0.9, None, None, 0x3f76e4),                   // jagged_peaks
    biome_climate(28, 0.95, 0.9, None, None, 0x3f76e4),                   // jungle
    biome_climate(29, 0.5, 0.5, None, None, 0x45adf2),                    // lukewarm_ocean
    biome_climate(30, 0.5, 0.5, None, None, 0x3f76e4),                    // lush_caves
    biome_climate_mod(
        31,
        0.8,
        0.9,
        None,
        Some(0x8db127),
        0x3a7a6a,
        BiomeGrassColorModifier::Swamp,
    ), // mangrove_swamp
    biome_climate(32, 0.5, 0.8, None, None, 0x0e4ecf),                    // meadow
    biome_climate(33, 0.9, 1.0, None, None, 0x3f76e4),                    // mushroom_fields
    biome_climate(34, 2.0, 0.0, None, None, 0x3f76e4),                    // nether_wastes
    biome_climate(35, 0.5, 0.5, None, None, 0x3f76e4),                    // ocean
    biome_climate(36, 0.6, 0.6, None, None, 0x3f76e4),                    // old_growth_birch_forest
    biome_climate(37, 0.3, 0.8, None, None, 0x3f76e4),                    // old_growth_pine_taiga
    biome_climate(38, 0.25, 0.8, None, None, 0x3f76e4),                   // old_growth_spruce_taiga
    biome_climate(39, 0.8, 0.4, None, None, 0x3f76e4),                    // plains
    biome_climate(40, 0.5, 0.5, None, None, 0x3f76e4),                    // river
    biome_climate(41, 2.0, 0.0, None, None, 0x3f76e4),                    // savanna
    biome_climate(42, 2.0, 0.0, None, None, 0x3f76e4),                    // savanna_plateau
    biome_climate(43, 0.5, 0.5, None, None, 0x3f76e4),                    // small_end_islands
    biome_climate(44, 0.05, 0.3, None, None, 0x3d57d6),                   // snowy_beach
    biome_climate(45, 0.0, 0.5, None, None, 0x3f76e4),                    // snowy_plains
    biome_climate(46, -0.3, 0.9, None, None, 0x3f76e4),                   // snowy_slopes
    biome_climate(47, -0.5, 0.4, None, None, 0x3d57d6),                   // snowy_taiga
    biome_climate(48, 2.0, 0.0, None, None, 0x3f76e4),                    // soul_sand_valley
    biome_climate(49, 0.95, 0.8, None, None, 0x3f76e4),                   // sparse_jungle
    biome_climate(50, 1.0, 0.3, None, None, 0x3f76e4),                    // stony_peaks
    biome_climate(51, 0.2, 0.3, None, None, 0x3f76e4),                    // stony_shore
    biome_climate(52, 0.8, 0.4, None, None, 0x3f76e4),                    // sunflower_plains
    biome_climate_mod(
        53,
        0.8,
        0.9,
        None,
        Some(0x6a7039),
        0x617b64,
        BiomeGrassColorModifier::Swamp,
    ), // swamp
    biome_climate(54, 0.25, 0.8, None, None, 0x3f76e4),                   // taiga
    biome_climate(55, 0.5, 0.5, None, None, 0x3f76e4),                    // the_end
    biome_climate(56, 0.5, 0.5, None, None, 0x3f76e4),                    // the_void
    biome_climate(57, 0.5, 0.5, None, None, 0x43d5ee),                    // warm_ocean
    biome_climate(58, 2.0, 0.0, None, None, 0x3f76e4),                    // warped_forest
    biome_climate(59, 0.2, 0.3, None, None, 0x3f76e4),                    // windswept_forest
    biome_climate(60, 0.2, 0.3, None, None, 0x3f76e4), // windswept_gravelly_hills
    biome_climate(61, 0.2, 0.3, None, None, 0x3f76e4), // windswept_hills
    biome_climate(62, 2.0, 0.0, None, None, 0x3f76e4), // windswept_savanna
    biome_climate(63, 2.0, 0.0, Some(0x90814d), Some(0x9e814d), 0x3f76e4), // wooded_badlands
];

fn climate_fallback_tint(kind: BiomeTintKind, temperature: f32, downfall: f32) -> u32 {
    // Approximate the vanilla colormap ramp when the client JAR colormap is
    // unavailable. This keeps canonical climates visually distinct instead
    // of collapsing every biome to the historic flat green fallback.
    if (temperature, downfall) == (0.8, 0.4) {
        return match kind {
            BiomeTintKind::Grass => 0x79c05a,
            BiomeTintKind::Foliage => 0x59ae30,
            BiomeTintKind::Water => 0x3f76e4,
        };
    }
    let t = temperature.clamp(0.0, 1.0);
    let d = downfall.clamp(0.0, 1.0) * t;
    let (cold, hot, wet) = match kind {
        BiomeTintKind::Grass => ((117, 167, 91), (191, 183, 85), (70, 170, 70)),
        BiomeTintKind::Foliage => ((87, 130, 55), (174, 164, 42), (45, 145, 55)),
        BiomeTintKind::Water => return 0x3f76e4,
    };
    let mix = |a: (u8, u8, u8), b: (u8, u8, u8), f: f32| {
        [
            (f32::from(a.0) * (1.0 - f) + f32::from(b.0) * f) as u32,
            (f32::from(a.1) * (1.0 - f) + f32::from(b.1) * f) as u32,
            (f32::from(a.2) * (1.0 - f) + f32::from(b.2) * f) as u32,
        ]
    };
    let dry = mix(cold, hot, t);
    let rgb = mix((dry[0] as u8, dry[1] as u8, dry[2] as u8), wet, d);
    (rgb[0] << 16) | (rgb[1] << 8) | rgb[2]
}

const SWAMP_GRASS_MARKER: u32 = 1 << 24;
const SWAMP_NOISE_SCALE: f64 = 0.0225;
const SWAMP_NOISE_THRESHOLD: f64 = -0.1;
const SIMPLEX_GRADIENT: [[i32; 3]; 16] = [
    [1, 1, 0], [-1, 1, 0], [1, -1, 0], [-1, -1, 0],
    [1, 0, 1], [-1, 0, 1], [1, 0, -1], [-1, 0, -1],
    [0, 1, 1], [0, -1, 1], [0, 1, -1], [0, -1, -1],
    [1, 1, 0], [0, -1, 1], [-1, 1, 0], [0, -1, -1],
];

struct BiomeInfoNoise { p: [u8; 256] }

impl BiomeInfoNoise {
    fn new() -> Self {
        let mut rng = megu_core::random::LegacyRandom::new(2345);
        let _ = rng.next_double() * 256.0;
        let _ = rng.next_double() * 256.0;
        let _ = rng.next_double() * 256.0;
        let mut p = [0u8; 256];
        for (i, slot) in p.iter_mut().enumerate() {
            *slot = i as u8;
        }
        for i in 0..256 {
            let j = rng.next_int_bounded((256 - i) as i32) as usize;
            p.swap(i, i + j);
        }
        Self { p }
    }

    #[inline]
    fn p(&self, index: i32) -> i32 {
        i32::from(self.p[(index & 255) as usize])
    }

    #[inline]
    fn corner(gi: i32, x: f64, y: f64) -> f64 {
        let t = 0.5 - x * x - y * y;
        if t < 0.0 {
            return 0.0;
        }
        let t = t * t;
        let g = SIMPLEX_GRADIENT[(gi % 12) as usize];
        t * t * (f64::from(g[0]) * x + f64::from(g[1]) * y)
    }

    fn value(&self, x: f64, y: f64) -> f64 {
        let f2 = 0.5 * (3.0_f64.sqrt() - 1.0);
        let g2 = (3.0 - 3.0_f64.sqrt()) / 6.0;
        let s = (x + y) * f2;
        let i = (x + s).floor() as i32;
        let j = (y + s).floor() as i32;
        let t = f64::from(i + j) * g2;
        let x0i = f64::from(i) - t;
        let y0i = f64::from(j) - t;
        let x0 = x - x0i;
        let y0 = y - y0i;
        let (i1, j1) = if x0 > y0 { (1, 0) } else { (0, 1) };
        let x1 = x0 - f64::from(i1) + g2;
        let y1 = y0 - f64::from(j1) + g2;
        let x2 = x0 - 1.0 + 2.0 * g2;
        let y2 = y0 - 1.0 + 2.0 * g2;
        let ii = i & 255;
        let jj = j & 255;
        let gi0 = self.p(ii + self.p(jj)) % 12;
        let gi1 = self.p(ii + i1 + self.p(jj + j1)) % 12;
        let gi2 = self.p(ii + 1 + self.p(jj + 1)) % 12;
        70.0 * (Self::corner(gi0, x0, y0)
            + Self::corner(gi1, x1, y1)
            + Self::corner(gi2, x2, y2))
    }
}

fn swamp_grass_color(x: i32, z: i32) -> u32 {
    static NOISE: OnceLock<BiomeInfoNoise> = OnceLock::new();
    let noise = NOISE.get_or_init(BiomeInfoNoise::new);
    if noise.value(f64::from(x) * SWAMP_NOISE_SCALE, f64::from(z) * SWAMP_NOISE_SCALE)
        < SWAMP_NOISE_THRESHOLD
    {
        0x004c_763c
    } else {
        0x006a_7039
    }
}

/// Vanilla `options.biomeBlendRadius()` range (`0..=7`, 1×1 through 15×15
/// block box) and default (`2`, 5×5). Two quart cells of context per XZ side
/// (`-2..=5`) cover the full vanilla range without out-of-bounds sampling.
pub const MAX_BIOME_BLEND_RADIUS: i32 = 7;
pub const DEFAULT_BIOME_BLEND_RADIUS: i32 = 2;

/// Resolves optional asset colormaps using the biome's vanilla temperature
/// and downfall values. The canonical 1.21.1 climate table is installed by
/// default; registry updates can replace or extend it at runtime. Unknown
/// ids preserve the block's established fallback tint.
#[derive(Clone, Debug)]
pub struct BiomeTintResolver {
    colormap: BiomeColormap,
    climate: BTreeMap<u32, (f32, f32)>,
    grass_colors: BTreeMap<u32, u32>,
    grass_modifiers: BTreeMap<u32, BiomeGrassColorModifier>,
    foliage_colors: BTreeMap<u32, u32>,
    water_colors: BTreeMap<u32, u32>,
    blend_radius: i32,
}

impl Default for BiomeTintResolver {
    fn default() -> Self {
        let mut resolver = Self {
            colormap: BiomeColormap::default(),
            climate: BTreeMap::new(),
            grass_colors: BTreeMap::new(),
            grass_modifiers: BTreeMap::new(),
            foliage_colors: BTreeMap::new(),
            water_colors: BTreeMap::new(),
            blend_radius: DEFAULT_BIOME_BLEND_RADIUS,
        };
        resolver.update_biome_climates_from_registry(&VANILLA_BIOME_CLIMATES_1_21_1);
        resolver
    }
}

impl BiomeTintResolver {
    pub fn set_colormap(&mut self, colormap: BiomeColormap) {
        self.colormap = colormap;
    }

    pub fn set_biome_climate(&mut self, biome_id: u32, temperature: f32, downfall: f32) -> bool {
        if !temperature.is_finite() || !downfall.is_finite() {
            return false;
        }
        self.climate.insert(biome_id, (temperature, downfall));
        true
    }

    /// Replace or extend climate records from the live biome registry.
    /// Non-finite climate values are rejected; the return value is the number
    /// of accepted records. Explicit color fields replace existing overrides,
    /// while `None` clears a prior override and restores colormap lookup.
    pub fn update_biome_climates_from_registry(&mut self, entries: &[BiomeClimateEntry]) -> usize {
        let mut accepted = 0;
        for entry in entries {
            if !entry.temperature.is_finite() || !entry.downfall.is_finite() {
                continue;
            }
            self.climate
                .insert(entry.biome_id, (entry.temperature, entry.downfall));
            if let Some(color) = entry.grass_color {
                self.grass_colors
                    .insert(entry.biome_id, color & 0x00ff_ffff);
            } else {
                self.grass_colors.remove(&entry.biome_id);
            }
            if let Some(modifier) = entry.grass_color_modifier {
                self.grass_modifiers.insert(entry.biome_id, modifier);
            } else {
                self.grass_modifiers.remove(&entry.biome_id);
            }
            if let Some(color) = entry.foliage_color {
                self.foliage_colors
                    .insert(entry.biome_id, color & 0x00ff_ffff);
            } else {
                self.foliage_colors.remove(&entry.biome_id);
            }
            if let Some(color) = entry.water_color {
                self.water_colors
                    .insert(entry.biome_id, color & 0x00ff_ffff);
            } else {
                self.water_colors.remove(&entry.biome_id);
            }
            accepted += 1;
        }
        accepted
    }

    pub fn set_water_color(&mut self, biome_id: u32, color: u32) {
        self.water_colors.insert(biome_id, color & 0x00ff_ffff);
    }

    /// Vanilla `BiomeColors` resolver result for one biome at `(x, z)`.
    pub fn resolve_at(
        &self,
        biome_id: u32,
        kind: BiomeTintKind,
        fallback: u32,
        x: i32,
        z: i32,
    ) -> u32 {
        if kind == BiomeTintKind::Water {
            return self
                .water_colors
                .get(&biome_id)
                .copied()
                .unwrap_or(fallback);
        }
        let base = match self.color_override(biome_id, kind) {
            Some(color) => color,
            None => self
                .climate
                .get(&biome_id)
                .map_or(fallback, |&(temperature, downfall)| {
                    self.colormap
                        .sample(kind, temperature, downfall)
                        .unwrap_or_else(|| climate_fallback_tint(kind, temperature, downfall))
                }),
        };
        if kind != BiomeTintKind::Grass {
            return base;
        }
        match self.grass_modifiers.get(&biome_id) {
            Some(BiomeGrassColorModifier::DarkForest) => {
                ((base & 0x00fe_fefe).wrapping_add(0x0028_340a) >> 1) & 0x00ff_ffff
            }
            Some(BiomeGrassColorModifier::Swamp) => swamp_grass_color(x, z),
            None => base,
        }
    }

    /// Compatibility entry point for callers without a block position.
    pub fn resolve(&self, biome_id: u32, kind: BiomeTintKind, fallback: u32) -> u32 {
        self.resolve_at(biome_id, kind, fallback, 0, 0)
    }

    fn has_positional_grass_modifier(&self, biome_id: u32) -> bool {
        matches!(
            self.grass_modifiers.get(&biome_id),
            Some(BiomeGrassColorModifier::Swamp)
        )
    }

    fn color_override(&self, biome_id: u32, kind: BiomeTintKind) -> Option<u32> {
        match kind {
            BiomeTintKind::Grass => self.grass_colors.get(&biome_id),
            BiomeTintKind::Foliage => self.foliage_colors.get(&biome_id),
            BiomeTintKind::Water => self.water_colors.get(&biome_id),
        }
        .copied()
    }

    /// Vanilla `options.biomeBlendRadius()` in blocks; the mesher averages
    /// `(2r+1)²` XZ samples per tinted face. 2 is the vanilla default.
    pub fn blend_radius(&self) -> i32 {
        self.blend_radius
    }

    pub fn set_blend_radius(&mut self, radius: i32) {
        self.blend_radius = radius.clamp(0, MAX_BIOME_BLEND_RADIUS);
    }
}

/// Quart cells of XZ context on each side of the section's own 4×4 quart grid.
/// Two quart cells (8 blocks) cover vanilla's maximum `biomeBlendRadius` of 7.
const RING_PAD: usize = 2;
const RING_SIDE: usize = 4 + 2 * RING_PAD;
const RING_CELLS: usize = RING_SIDE * RING_SIDE;
const RING_QUART_Y: usize = 4;
/// Vanilla `ClientLevel.calculateBlockTint` neighbourhood for one section: the
/// section's own 4×4 quart cells plus one quart cell of XZ context on every
/// side, with each cell's biome colour already resolved.
///
/// Vanilla averages `(2r+1)²` *block positions* per tinted face and every
/// position reads the biome of its own quart cell, so this ring is the whole
/// neighbourhood a 16³ section can sample. The mesher then only averages — the
/// same integer per-channel division vanilla does.
#[derive(Clone, Debug)]
pub struct BiomeTintRing {
    radius: i32,
    origin_x: i32,
    origin_z: i32,
    cells: Box<[[[u32; 3]; RING_CELLS]; RING_QUART_Y]>,
    row_uniform: [Option<[u32; 3]>; RING_QUART_Y],
    uniform: Option<[u32; 3]>,
}
impl BiomeTintRing {
    /// A ring whose every cell resolves through `biome_id`, for a section with
    /// no neighbour context and for unit tests.
    pub fn uniform(resolver: &BiomeTintResolver, biome_id: u32) -> Self {
        let color = Self::resolve_cell(resolver, biome_id);
        let positional = resolver.has_positional_grass_modifier(biome_id);
        Self {
            radius: resolver.blend_radius().clamp(0, MAX_BIOME_BLEND_RADIUS),
            origin_x: 0,
            origin_z: 0,
            cells: Box::new([[color; RING_CELLS]; RING_QUART_Y]),
            row_uniform: if positional { [None; RING_QUART_Y] } else { [Some(color); RING_QUART_Y] },
            uniform: if positional { None } else { Some(color) },
        }
    }
    /// Ring built from one section's own quart cells, with out-of-section
    /// border clamped to the nearest cell — the same fail-closed fill the
    /// world uses for unloaded neighbours.
    pub fn from_section(resolver: &BiomeTintResolver, section: &StoredSection) -> Self {
        let first = section.biomes[0];
        if section.biomes[1..].iter().all(|&b| b == first) {
            return Self::uniform(resolver, first);
        }
        Self::build(resolver, 0, 0, |quart_y, qx, qz| {
            let lx = usize::try_from(qx.clamp(0, 3)).ok()?;
            let lz = usize::try_from(qz.clamp(0, 3)).ok()?;
            section.biomes.get(quart_y * 16 + lz * 4 + lx).copied()
        })
    }
    fn build(
        resolver: &BiomeTintResolver,
        origin_x: i32,
        origin_z: i32,
        biome_of: impl Fn(usize, i32, i32) -> Option<u32>,
    ) -> Self {
        let mut ring = Self::new(resolver.blend_radius(), origin_x, origin_z);
        let mut resolved_inline: [(u32, [u32; 3]); 16] = [(0, [0; 3]); 16];
        let mut inline_len = 0usize;
        let mut resolved_spill: Vec<(u32, [u32; 3])> = Vec::new();
        let pad = RING_PAD as i32;
        for quart_y in 0..RING_QUART_Y {
            let row = &mut ring.cells[quart_y];
            for qz in -pad..(4 + pad) {
                let row_off = ((qz + pad) as usize) * RING_SIDE;
                for qx in -pad..(4 + pad) {
                    let Some(biome) = biome_of(quart_y, qx, qz) else {
                        continue;
                    };
                    let color = if let Some(&(_, color)) = resolved_inline[..inline_len]
                        .iter()
                        .find(|(id, _)| *id == biome)
                    {
                        color
                    } else if let Some(&(_, color)) =
                        resolved_spill.iter().find(|(id, _)| *id == biome)
                    {
                        color
                    } else {
                        let color = Self::resolve_cell(resolver, biome);
                        if inline_len < resolved_inline.len() {
                            resolved_inline[inline_len] = (biome, color);
                            inline_len += 1;
                        } else {
                            resolved_spill.push((biome, color));
                        }
                        color
                    };
                    row[row_off + (qx + pad) as usize] = color;
                }
            }
            let first = row[0];
            let positional = first[0] & SWAMP_GRASS_MARKER != 0;
            ring.row_uniform[quart_y] = (row.iter().all(|c| *c == first) && !positional)
                .then_some(first);
        }
        ring.uniform = ring.row_uniform[0]
            .filter(|&first| ring.row_uniform[1..].iter().all(|&r| r == Some(first)));
        ring
    }
    fn new(radius: i32, origin_x: i32, origin_z: i32) -> Self {
        let default_color = [
            biome_tint_default(BiomeTintKind::Grass),
            biome_tint_default(BiomeTintKind::Foliage),
            biome_tint_default(BiomeTintKind::Water),
        ];
        Self {
            radius: radius.clamp(0, MAX_BIOME_BLEND_RADIUS),
            origin_x,
            origin_z,
            cells: Box::new([[default_color; RING_CELLS]; RING_QUART_Y]),
            row_uniform: [Some(default_color); RING_QUART_Y],
            uniform: Some(default_color),
        }
    }
    fn resolve_cell(resolver: &BiomeTintResolver, biome_id: u32) -> [u32; 3] {
        let mut colors = [
            BiomeTintKind::Grass,
            BiomeTintKind::Foliage,
            BiomeTintKind::Water,
        ]
        .map(|kind| resolver.resolve(biome_id, kind, biome_tint_default(kind)));
        if resolver.has_positional_grass_modifier(biome_id) {
            colors[0] |= SWAMP_GRASS_MARKER;
        }
        colors
    }
    /// True when every cell resolves to the same colour, i.e. the tint does
    /// not vary with position and the uniform mesh collapse stays exact.
    pub fn is_uniform(&self) -> bool {
        self.uniform.is_some()
    }
    /// Vanilla `ClientLevel.calculateBlockTint` for one block cell: sum the
    /// `(2r+1)²` XZ samples per channel, then integer-divide by the count.
    pub fn blend(&self, kind: BiomeTintKind, lx: usize, ly: usize, lz: usize) -> u32 {
        let qy = (ly >> 2).min(RING_QUART_Y - 1);
        let channel = match kind {
            BiomeTintKind::Grass => 0,
            BiomeTintKind::Foliage => 1,
            BiomeTintKind::Water => 2,
        };
        if let Some(u) = self.row_uniform[qy] {
            return u[channel] & 0x00ff_ffff;
        }
        let row = &self.cells[qy];
        if self.radius == 0 {
            let qx = (lx >> 2) + RING_PAD;
            let qz = (lz >> 2) + RING_PAD;
            let color = row[qz * RING_SIDE + qx][channel];
            if channel == 0 && color & SWAMP_GRASS_MARKER != 0 {
                return swamp_grass_color(self.origin_x + lx as i32, self.origin_z + lz as i32);
            }
            return color;
        }
        let pad = RING_PAD as i32;
        let (mut red, mut green, mut blue) = (0u32, 0u32, 0u32);
        for dz in -self.radius..=self.radius {
            for dx in -self.radius..=self.radius {
                let qx = ((lx as i32 + dx) >> 2) + pad;
                let qz = ((lz as i32 + dz) >> 2) + pad;
                let mut color = row[(qz * RING_SIDE as i32 + qx) as usize][channel];
                if channel == 0 && color & SWAMP_GRASS_MARKER != 0 {
                    color = swamp_grass_color(
                        self.origin_x + lx as i32 + dx,
                        self.origin_z + lz as i32 + dz,
                    );
                }
                red += (color >> 16) & 0xff;
                green += (color >> 8) & 0xff;
                blue += color & 0xff;
            }
        }
        let count = ((2 * self.radius + 1) * (2 * self.radius + 1)) as u32;
        (((red / count) & 0xff) << 16) | (((green / count) & 0xff) << 8) | ((blue / count) & 0xff)
    }
}
/// Vanilla per-kind colour when a biome id carries no climate and no override;
/// matches the registry-constant fallbacks the block table already uses, so an
/// unknown biome id keeps its pre-biome look.
const fn biome_tint_default(kind: BiomeTintKind) -> u32 {
    match kind {
        BiomeTintKind::Grass => 0x0079_c05a,
        BiomeTintKind::Foliage => 0x0059_ae30,
        BiomeTintKind::Water => 0x003f_76e4,
    }
}
impl BlockTable {
    pub fn set_biome_tint_resolver(&mut self, resolver: BiomeTintResolver) {
        self.biome_tints = resolver;
    }
    /// Install the asset colormaps without dropping biome climates or
    /// `effects` overrides already loaded from the registry.
    pub fn set_biome_colormap(&mut self, colormap: BiomeColormap) {
        self.biome_tints.set_colormap(colormap);
    }
    pub fn biome_tint_resolver(&self) -> &BiomeTintResolver {
        &self.biome_tints
    }
    pub fn biome_blend_radius(&self) -> u8 {
        self.biome_tints.blend_radius() as u8
    }
    pub fn set_biome_blend_radius(&mut self, radius: u8) {
        self.biome_tints.set_blend_radius(i32::from(radius));
    }
    pub fn fancy_leaves(&self) -> bool { self.fancy_leaves }
    /// Vanilla `ItemBlockRenderTypes.setFancy`: Fancy keeps cutout/mipped
    /// non-occluding leaves, Fast uses opaque `ALL_FACES` same-state culling.
    pub fn set_fancy_leaves(&mut self, fancy: bool) -> bool {
        if self.fancy_leaves == fancy { return false; }
        self.fancy_leaves = fancy;
        let leaves: Vec<bool> = (0..self.mesh_blocks.len())
            .map(|s| self.state_names.get(s).is_some_and(|n| state_name_is_leaves(n)))
            .collect();
        for (state, block) in self.mesh_blocks.iter_mut().enumerate() {
            if !leaves[state] { continue; }
            let (tint_flag, fluid_flags, solid) = (
                block.flags & TINTED,
                block.flags & (WATERLOGGED | FLUID_TINTED),
                block.occlusion & SOLID,
            );
            if fancy {
                block.flags = CUTOUT | tint_flag | fluid_flags;
                block.occlusion = solid;
            } else {
                block.flags = OPAQUE | SAME_STATE_CULL | tint_flag | fluid_flags;
                block.occlusion = ALL_FACES | solid;
            }
        }
        true
    }
}
impl BlockTable {
    pub fn load(explicit_path: Option<&Path>) -> Self {
        if let Some(path) = explicit_path {
            match Self::from_json_file(path) {
                Ok(table) => return table,
                Err(error) => {
                    eprintln!("megu-client: block states: {}: {error}", path.display());
                }
            }
        }
        let candidates = [
            PathBuf::from("assets/block_states_1211.json"),
            PathBuf::from("../assets/block_states_1211.json"),
        ];
        for candidate in &candidates {
            if candidate.is_file() {
                if let Ok(table) = Self::from_json_file(candidate) {
                    return table;
                }
            }
        }
        if let Ok(exe) = std::env::current_exe() {
            for ancestor in exe.ancestors().skip(1).take(4) {
                let candidate = ancestor.join("assets/block_states_1211.json");
                if candidate.is_file() {
                    if let Ok(table) = Self::from_json_file(&candidate) {
                        return table;
                    }
                }
            }
        }
        eprintln!(
            "megu-client: block states: assets/block_states_1211.json missing or \
             unusable; collision shapes, fluid cells, biome tints and acoustic \
             materials use the builtin approximation"
        );
        Self::builtin()
    }
    /// Load the launcher's block facts, with a coarse fallback for the
    /// zero-setup runtime that ships only the block registry. The graphics
    /// facts are installed from the same `assets/` directory first, because
    /// [`Self::load`] classifies every state's tint while it parses.
    pub fn load_for_game_dir(game_dir: &Path, blocks_json: Option<&Path>) -> Self {
        visual_facts::install_from_assets_dir(&game_dir.join("assets"));
        visual_facts::install_world_facts_from_assets_dir(&game_dir.join("assets"));
        install_map_colors_from_assets_dir(&game_dir.join("assets"));
        let table = Self::load(Some(&game_dir.join("assets/block_states_1211.json")));
        if table.loaded_from_json {
            return table;
        }
        match blocks_json.map(|path| {
            std::fs::read(path)
                .map_err(|error| format!("{}: {error}", path.display()))
                .and_then(|raw| Self::from_blocks_json(&raw))
        }) {
            Some(Ok(coarse)) => coarse,
            Some(Err(error)) => {
                eprintln!(
                    "megu-client: block states: coarse registry fallback failed \
                     ({error}); builtin approximation remains"
                );
                table
            }
            None => table,
        }
    }
    fn from_blocks_json(raw: &[u8]) -> Result<Self, String> {
        use megu_core::json::JsonValue;
        let mut table = Self::builtin();
        table
            .state_names
            .resize(table.mesh_blocks.len(), String::new());
        decode_block_registry_names(&mut table.state_names, raw, |state, base, name, entry| {
            let short = name.strip_prefix("minecraft:").unwrap_or(name);
            let air = matches!(short, "air" | "cave_air" | "void_air");
            let collides = entry.get("boundingBox").and_then(JsonValue::as_str) == Some("block");
            let solid =
                collides && entry.get("transparent").and_then(JsonValue::as_bool) == Some(false);
            let collision: &[u16] = if collides { &[0] } else { &[] };
            let flag = (if air { FLAG_AIR } else { 0 }) | (if solid { FLAG_SOLID } else { 0 });
            let full_sides = if solid { ALL_FACES } else { 0 };
            let (block, fluid) = classify_parsed_state(
                state as u32,
                base,
                name,
                flag,
                full_sides,
                if solid { 15 } else { 0 },
                collision,
                &table.shapes,
            );
            table.mesh_blocks[state] = block;
            table.fluid_cells[state] = fluid;
            table.air_mask[state] = air;
            table.collision_shapes[state] = if fluid.blocks_motion {
                collision.to_vec()
            } else {
                Vec::new()
            };
        })?;
        table.biome_tint_kinds = Self::build_biome_tint_kinds(&table.state_names);
        table.acoustic_lut =
            crate::spatial_audio::AcousticMaterialLut::from_state_names(&table.state_names);
        Ok(table)
    }

    fn build_biome_tint_kinds(state_names: &[String]) -> Vec<Option<BiomeTintKind>> {
        if state_names.is_empty() {
            return Vec::new();
        }
        let facts = visual_facts::active();
        let mut out = Vec::with_capacity(state_names.len());
        for name in state_names {
            if name.is_empty() {
                out.push(Some(BiomeTintKind::Grass));
            } else {
                let base = block_state_base_name(name).trim_start_matches("minecraft:");
                out.push(match facts.and_then(|f| f.tint_source(base)) {
                    Some(TintSource::Biome(kind)) => Some(biome_kind(kind)),
                    _ => None,
                });
            }
        }
        out
    }

    pub fn builtin() -> Self {
        let count = STATE_COUNT as usize;
        let shapes = vec![LocalBox {
            min: [0.0, 0.0, 0.0],
            max: [1.0, 1.0, 1.0],
        }];
        let mut mesh_blocks = Vec::with_capacity(count);
        let mut collision_shapes = Vec::with_capacity(count);
        let mut fluid_cells = Vec::with_capacity(count);
        let mut air_mask = Vec::with_capacity(count);

        for state in 0..count {
            let sid = state as u32;
            let (block, col, fcell, is_air) = classify_builtin(sid);
            mesh_blocks.push(block);
            collision_shapes.push(col);
            fluid_cells.push(fcell);
            air_mask.push(is_air);
        }

        Self {
            mesh_blocks,
            shapes,
            collision_shapes,
            fluid_cells,
            air_mask,
            state_names: Vec::new(),
            biome_tint_kinds: Vec::new(),
            dynamic_states: BTreeMap::new(),
            dynamic_state_limit: 0,
            biome_tints: BiomeTintResolver::default(),
            acoustic_lut: crate::spatial_audio::AcousticMaterialLut::from_state_names(&[]),
            fancy_leaves: true,
            loaded_from_json: false,
            source_path: None,
        }
    }

    pub fn from_json_file(path: &Path) -> Result<Self, String> {
        let raw =
            std::fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        // The sibling registry manifest turns every state name property
        // complete, and classification reads state properties out of that name
        // (`redstone_wire[power=…]`), so it has to be merged first.
        let blocks_raw = path
            .parent()
            .map(|dir| dir.join("blocks_1211.json"))
            .filter(|blocks_path| blocks_path.is_file())
            .map(|blocks_path| {
                std::fs::read(&blocks_path)
                    .map_err(|e| format!("failed to read {}: {e}", blocks_path.display()))
            })
            .transpose()?;
        let mut table = Self::from_json_bytes_with_registry(&raw, blocks_raw.as_deref())?;
        table.source_path = Some(path.to_path_buf());
        Ok(table)
    }

    pub fn from_json_bytes(raw: &[u8]) -> Result<Self, String> {
        Self::from_json_bytes_with_registry(raw, None)
    }

    fn from_json_bytes_with_registry(
        raw: &[u8],
        blocks_json: Option<&[u8]>,
    ) -> Result<Self, String> {
        let parsed = parse_block_states_json(raw)?;
        let count = parsed.flags.len();
        if count == 0
            || parsed.full_sides.len() != count
            || parsed.collision_shapes.len() != count
            || (!parsed.light_block.is_empty() && parsed.light_block.len() != count)
        {
            return Err("inconsistent column lengths in block_states_1211.json".to_string());
        }

        let mut owned_names: Vec<String> = vec![String::new(); count];
        let mut base_ids: Vec<u32> = vec![0; count];
        for (name, base, len) in &parsed.blocks {
            let start = *base as usize;
            let end = start.saturating_add(*len as usize).min(count);
            for idx in start..end {
                owned_names[idx] = name.clone();
                base_ids[idx] = *base;
            }
        }
        if let Some(blocks_json) = blocks_json {
            enrich_state_names_from_blocks_json(&mut owned_names, blocks_json)?;
        }

        let mut mesh_blocks = Vec::with_capacity(count);
        let mut fluid_cells = Vec::with_capacity(count);
        let mut air_mask = Vec::with_capacity(count);

        for idx in 0..count {
            let name = owned_names[idx].as_str();
            let flag = parsed.flags[idx];
            air_mask.push(flag & FLAG_AIR != 0);
            let full_sides = parsed.full_sides[idx] & ALL_FACES;
            let light_block = parsed.light_block.get(idx).copied().unwrap_or(15);
            let (block, cell) = classify_parsed_state(
                idx as u32,
                base_ids[idx],
                name,
                flag,
                full_sides,
                light_block,
                &parsed.collision_shapes[idx],
                &parsed.shapes,
            );
            mesh_blocks.push(block);
            fluid_cells.push(cell);
        }

        let biome_tint_kinds = Self::build_biome_tint_kinds(&owned_names);
        Ok(Self {
            mesh_blocks,
            shapes: parsed.shapes,
            collision_shapes: parsed.collision_shapes,
            fluid_cells,
            air_mask,
            acoustic_lut: crate::spatial_audio::AcousticMaterialLut::from_state_names(&owned_names),
            state_names: owned_names,
            biome_tint_kinds,
            dynamic_states: BTreeMap::new(),
            dynamic_state_limit: 0,
            biome_tints: BiomeTintResolver::default(),
            fancy_leaves: true,
            loaded_from_json: true,
            source_path: None,
        })
    }

    pub fn install_dynamic_mod_states(&mut self, states: &[(u32, String, u8)]) -> usize {
        let mut accepted = 0;
        for &(state_id, ref name, facts_byte) in states {
            if state_id < STATE_COUNT || name.is_empty() || name.len() > 512 { continue; }
            self.dynamic_states.insert(state_id, DynamicBlockState::from_facts_byte(name.clone(), facts_byte));
            accepted += 1;
        }
        self.bump_dynamic_limit(accepted);
        accepted
    }

    /// Install MRS1 v3 dynamic mod states carrying lossless `(facts_byte, visual_flags, occlusion_mask, tint_lane)`.
    pub fn install_dynamic_mod_states_v3(&mut self, states: &[(u32, String, u8, u8, u8, u8)]) -> usize {
        let mut accepted = 0;
        for &(state_id, ref name, fb, vf, om, tl) in states {
            if state_id < STATE_COUNT || name.is_empty() || name.len() > 512 { continue; }
            self.dynamic_states.insert(state_id, DynamicBlockState::from_v3(name.clone(), fb, vf, om, tl));
            accepted += 1;
        }
        self.bump_dynamic_limit(accepted);
        accepted
    }

    fn bump_dynamic_limit(&mut self, accepted: usize) {
        if accepted != 0 {
            self.dynamic_state_limit = self.dynamic_states.keys().next_back()
                .and_then(|&id| usize::try_from(id).ok()?.checked_add(1)).unwrap_or(usize::MAX);
        }
    }

    pub fn dynamic_light_fact(&self, state_id: u32) -> Option<LightFact> {
        if self.dynamic_states.is_empty() || state_id < STATE_COUNT { return None; }
        self.dynamic_states.get(&state_id).map(DynamicBlockState::light_fact)
    }

    pub fn mesh_block(&self, state_id: u32) -> Block {
        if !self.dynamic_states.is_empty() && state_id >= STATE_COUNT {
            if let Some(d) = self.dynamic_states.get(&state_id) {
                let layer = d.visual_flags & 0x03;
                let wl = (d.visual_flags & (1 << 2)) != 0 || state_property(d.name.as_str(), "waterlogged") == Some("true");
                let same_cull = if (d.visual_flags & (1 << 3)) != 0 { SAME_STATE_CULL } else { 0 };
                let (tint, tint_flag) = match d.tint_lane {
                    1 => (0x79c05a, TINTED),
                    2 => (0x48b518, TINTED),
                    3 => (0x3f76e4, TINTED),
                    _ => (0, 0),
                };
                let (fluid_flags, fluid_tint) = if wl { (WATERLOGGED | FLUID_TINTED, 0x3f76e4) } else { (0, 0) };
                if layer == 3 {
                    return Block { state_id, tint, flags: TRANSLUCENT | same_cull | tint_flag | fluid_flags, occlusion: 0, fluid_kind: NO_FLUID, fluid_level: 0, fluid_tint };
                }
                let occ_faces = d.occlusion_mask & ALL_FACES;
                let solid_render = (d.occlusion_mask & (1 << 6)) != 0;
                if layer != 1 && solid_render && occ_faces == ALL_FACES && !wl {
                    return Block { state_id, tint, flags: OPAQUE | tint_flag, occlusion: ALL_FACES, fluid_kind: NO_FLUID, fluid_level: 0, fluid_tint: 0 };
                }
                return Block {
                    state_id, tint, flags: CUTOUT | tint_flag | fluid_flags,
                    occlusion: if layer == 1 || wl { 0 } else { occ_faces },
                    fluid_kind: NO_FLUID, fluid_level: 0, fluid_tint,
                };
            }
        }
        self.mesh_blocks.get(state_id as usize).copied().unwrap_or_else(|| Block::opaque_cube(state_id))
    }

    pub fn biome_tint_kind(&self, state_id: u32) -> Option<BiomeTintKind> {
        if !self.dynamic_states.is_empty() && state_id >= STATE_COUNT {
            if let Some(d) = self.dynamic_states.get(&state_id) {
                match d.tint_lane {
                    1 => return Some(BiomeTintKind::Grass),
                    2 => return Some(BiomeTintKind::Foliage),
                    3 => return Some(BiomeTintKind::Water),
                    _ => {}
                }
                let base = block_state_base_name(d.name.as_str()).trim_start_matches("minecraft:");
                return match visual_facts::active().and_then(|f| f.tint_source(base)) {
                    Some(TintSource::Biome(kind)) => Some(biome_kind(kind)),
                    _ => None,
                };
            }
        }
        if let Some(&kind) = self.biome_tint_kinds.get(state_id as usize) { return kind; }
        Some(BiomeTintKind::Grass)
    }

    /// Mesh block with the tint resolved for one biome id (vanilla's
    /// `biomeBlendRadius == 0` path). The mesher uses
    /// [`mesh_block_with_tint`](Self::mesh_block_with_tint) instead.
    pub fn mesh_block_for_biome(&self, state_id: u32, biome_id: u32) -> Block {
        let mut block = self.mesh_block(state_id);
        if block.flags & TINTED != 0 {
            if let Some(kind) = self.biome_tint_kind(state_id) {
                block.tint = self.biome_tints.resolve(biome_id, kind, block.tint);
            }
        }
        if block.flags & FLUID_TINTED != 0 {
            block.fluid_tint =
                self.biome_tints
                    .resolve(biome_id, BiomeTintKind::Water, block.fluid_tint);
        }
        block
    }

    /// Mesh block with the tint resolved at this cell through `ring`: vanilla
    /// `ModelBlockRenderer` resolves the tint per face position, so two cells
    /// of the same state on a biome border carry different colours.
    pub fn mesh_block_with_tint(
        &self,
        state_id: u32,
        ring: &BiomeTintRing,
        x: usize,
        y: usize,
        z: usize,
    ) -> Block {
        let mut block = self.mesh_block(state_id);
        if block.flags & TINTED != 0 {
            if let Some(kind) = self.biome_tint_kind(state_id) {
                block.tint = ring.blend(kind, x, y, z);
            }
        }
        if block.flags & FLUID_TINTED != 0 {
            block.fluid_tint = ring.blend(BiomeTintKind::Water, x, y, z);
        }
        block
    }

    pub fn is_air(&self, state_id: u32) -> bool {
        if !self.dynamic_states.is_empty()
            && state_id >= STATE_COUNT
            && self.dynamic_states.contains_key(&state_id)
        {
            return false;
        }
        self.air_mask
            .get(state_id as usize)
            .copied()
            .unwrap_or(false)
    }

    /// Registry name for a block state (`"minecraft:oak_planks"`); `None`
    /// for out-of-range states or the builtin fallback table.
    pub fn state_name(&self, state_id: u32) -> Option<&str> {
        if !self.dynamic_states.is_empty() && state_id >= STATE_COUNT {
            if let Some(dynamic) = self.dynamic_states.get(&state_id) {
                return Some(dynamic.name.as_str());
            }
        }
        self.state_names
            .get(state_id as usize)
            .map(String::as_str)
            .filter(|n| !n.is_empty())
    }

    /// Number of global block states this table covers, including the sparse
    /// dynamic-state limit when modded states have been installed.
    pub fn state_count(&self) -> usize {
        self.mesh_blocks.len().max(self.dynamic_state_limit)
    }

    /// Replace or extend biome climate records in this table's tint resolver.
    pub fn update_biome_climates_from_registry(&mut self, entries: &[BiomeClimateEntry]) -> usize {
        self.biome_tints
            .update_biome_climates_from_registry(entries)
    }

    /// Per-state registry names indexed by state id (empty in builtin
    /// fallback mode); bulk source for acoustic/material LUT construction.
    pub fn state_names(&self) -> &[String] {
        &self.state_names
    }

    /// The O(1) acoustic LUT built once when this table loaded — every
    /// ray/snapshot query is a single indexed read, never a name scan.
    pub fn acoustic_lut(&self) -> &crate::spatial_audio::AcousticMaterialLut {
        &self.acoustic_lut
    }

    pub fn fluid_cell(&self, state_id: u32) -> FluidCell {
        if !self.dynamic_states.is_empty() && state_id >= STATE_COUNT {
            if let Some(dynamic) = self.dynamic_states.get(&state_id) {
                return FluidCell {
                    kind: None,
                    amount: 0,
                    falling: false,
                    blocks_motion: dynamic.opacity != 0,
                    is_ice: false,
                    sturdy_faces: if dynamic.opacity >= 15 { ALL_FACES } else { 0 },
                };
            }
        }
        self.fluid_cells
            .get(state_id as usize)
            .copied()
            .unwrap_or_default()
    }

    pub fn push_collision_aabbs(
        &self,
        state_id: u32,
        bx: i32,
        by: i32,
        bz: i32,
        out: &mut Vec<Aabb>,
    ) {
        if !self.dynamic_states.is_empty() && state_id >= STATE_COUNT {
            if let Some(dynamic) = self.dynamic_states.get(&state_id) {
                if dynamic.opacity != 0 {
                    let (ox, oy, oz) = (f64::from(bx), f64::from(by), f64::from(bz));
                    out.push(Aabb {
                        min: [ox, oy, oz],
                        max: [ox + 1.0, oy + 1.0, oz + 1.0],
                    });
                }
                return;
            }
        }
        let Some(indices) = self.collision_shapes.get(state_id as usize) else {
            return;
        };
        let ox = f64::from(bx);
        let oy = f64::from(by);
        let oz = f64::from(bz);
        for &idx in indices {
            if let Some(shape) = self.shapes.get(usize::from(idx)) {
                let min = [ox + shape.min[0], oy + shape.min[1], oz + shape.min[2]];
                let max = [ox + shape.max[0], oy + shape.max[1], oz + shape.max[2]];
                if min[0] < max[0] && min[1] < max[1] && min[2] < max[2] {
                    out.push(Aabb { min, max });
                }
            }
        }
    }
}

/// Vanilla `BlockStateBase.calculateSolid`, the predicate
/// `LiquidBlockRenderer.addWeightedHeight` folds into a fluid corner: a block
/// is *solid* when its shape bounds reach `ySize >= 0.7291666666666666` or
/// `maxY >= 1.0`, so a chest, stair, fence or farmland column is skipped
/// entirely while a bottom slab, carpet, snow layer or pressure plate still
/// contributes a zero-height weight. Computed from the loaded collision shape
/// bounds; the two differ only for blocks whose render shape is smaller than
/// their collision shape, which lands on the same side of both thresholds.
fn is_vanilla_solid(shapes: &[LocalBox], collision_shapes: &[u16]) -> bool {
    let (mut min_y, mut max_y) = (f64::INFINITY, f64::NEG_INFINITY);
    for &index in collision_shapes {
        let Some(shape) = shapes.get(usize::from(index)) else {
            continue;
        };
        min_y = min_y.min(shape.min[1]);
        max_y = max_y.max(shape.max[1]);
    }
    min_y.is_finite() && (max_y - min_y >= 0.7291666666666666 || max_y >= 1.0)
}

/// Discover one generated `assets/*_1211.json` table beside the checkout, the
/// installed binary or `MEGU_ASSETS_DIR`. Shared with the sibling facts
/// readers so every artifact resolves through the same search order.
pub(crate) fn world_asset_file(filename: &str) -> Option<std::path::PathBuf> {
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

fn is_cross_plant_sound_group(step: &str, break_sound: &str) -> bool {
    matches!(
        step,
        "block.grass.step"
            | "block.wet_grass.step"
            | "block.vine.step"
            | "block.bamboo.step"
            | "block.cobweb.step"
            | "block.pink_petals.step"
            | "block.nether_sprouts.step"
            | "block.spore_blossom.step"
            | "block.small_dripleaf.step"
            | "block.azalea.step"
            | "block.fungus.step"
            | "block.roots.step"
            | "block.glow_lichen.step"
    ) || matches!(
        break_sound,
        "block.crop.break" | "block.nether_wart.break" | "block.sweet_berry_bush.break"
    )
}

fn parse_cross_plant_blocks_from_sound_facts(text: &str) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    let Ok(doc) = megu_core::json::parse_json(text) else {
        return out;
    };
    let Some(groups) = doc
        .get("groups")
        .and_then(megu_core::json::JsonValue::as_array)
    else {
        return out;
    };
    let Some(blocks) = doc
        .get("blocks")
        .and_then(megu_core::json::JsonValue::as_array)
    else {
        return out;
    };
    let group_matches: Vec<bool> = groups
        .iter()
        .map(|g| {
            is_cross_plant_sound_group(
                g.get_str("step").unwrap_or(""),
                g.get_str("break").unwrap_or(""),
            )
        })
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
        if group_matches.get(group_idx).copied().unwrap_or(false) {
            out.insert(name.to_owned());
        }
    }
    out
}

fn vanilla_cross_plant_sound_blocks() -> &'static std::collections::BTreeSet<String> {
    static SET: std::sync::OnceLock<std::collections::BTreeSet<String>> =
        std::sync::OnceLock::new();
    SET.get_or_init(|| {
        let Some(path) = world_asset_file("block_sound_facts_1211.json") else {
            return std::collections::BTreeSet::new();
        };
        let Ok(text) = std::fs::read_to_string(path) else {
            return std::collections::BTreeSet::new();
        };
        parse_cross_plant_blocks_from_sound_facts(&text)
    })
}

/// The mesh shape class one block state renders as, derived from collision
/// boxes plus `assets/block_sound_facts_1211.json` plant/crop sound groups and
/// generic botanical suffixes for modded blocks.
fn classify_render_shape(name: &str, shapes: &[LocalBox], collision_shapes: &[u16]) -> BlockShape {
    if (collision_shapes.is_empty() && vanilla_cross_plant_sound_blocks().contains(name))
        || name.ends_with("_flower")
        || name.ends_with("_sapling")
        || (collision_shapes.is_empty()
            && (name.ends_with("_grass")
                || name.ends_with("_fern")
                || name.ends_with("_bush")
                || name.ends_with("_mushroom")
                || name.ends_with("_sprouts")
                || name.ends_with("_roots")
                || name.ends_with("_crop")
                || name.ends_with("_vines")))
    {
        BlockShape::CrossPlant
    } else if name.ends_with("_slab") {
        let boxes = collision_shapes
            .iter()
            .filter_map(|&shape_id| shapes.get(usize::from(shape_id)));
        if boxes
            .clone()
            .any(|shape| shape.min[1] == 0.0 && shape.max[1] == 1.0)
        {
            BlockShape::Cube
        } else if boxes
            .clone()
            .any(|shape| shape.min[1] >= 0.5 && shape.max[1] > 0.5)
        {
            BlockShape::SlabTop
        } else {
            BlockShape::SlabBottom
        }
    } else if name.ends_with("_stairs") {
        BlockShape::Stair
    } else if name.ends_with("_torch")
        || name == "torch"
        || name == "lantern"
        || name == "soul_lantern"
        || name == "candle"
        || name.ends_with("_candle")
    {
        BlockShape::Torch
    } else if name.ends_with("_fence")
        || name.ends_with("_wall")
        || name == "iron_bars"
        || name.ends_with("_pane")
    {
        BlockShape::FencePost
    } else if name.ends_with("_door") || name.ends_with("_trapdoor") {
        BlockShape::DoorPanel
    } else if name.ends_with("_carpet")
        || name == "snow"
        || name.ends_with("_pressure_plate")
        || name.ends_with("_rail")
        || name == "lily_pad"
        || name == "redstone_wire"
    {
        BlockShape::ThinLayer
    } else if name.ends_with("_bed") {
        BlockShape::BedHalf
    } else {
        BlockShape::Cube
    }
}

/// Mesh block + fluid cell for one water/lava flow level (`0..=15`; `>= 8`
/// is the falling column form). Shared by the builtin table and the JSON
/// loader so the two fluid representations cannot drift apart.
fn fluid_block_and_cell(sid: u32, level: u8, water: bool) -> (Block, FluidCell) {
    let falling = level >= 8;
    let amount = if falling { 8 } else { 8 - level };
    let cell = FluidCell {
        kind: Some(if water {
            FluidKind::Water
        } else {
            FluidKind::Lava
        }),
        amount,
        falling,
        blocks_motion: false,
        is_ice: false,
        sturdy_faces: 0,
    };
    let block = Block {
        state_id: sid,
        fluid_kind: if water { WATER } else { LAVA },
        fluid_level: level,
        flags: if water { FLUID_TINTED } else { 0 },
        fluid_tint: if water { 0x3f76e4 } else { 0 },
        ..Block::AIR
    };
    (block, cell)
}

/// RGB fallback and whether the biome colormap may override it, for one
/// `BlockColors` source. Membership and the per-block answer come from
/// `BlockColors.createDefault()` in [`crate::visual_facts`]; nothing here lists
/// a block. `biome_tint_default` stays the no-climate answer for the three
/// colormap lanes, exactly like `mesh_block_for_biome` already used.
fn tint_values(source: TintSource, state_name: &str) -> (u32, bool) {
    match source {
        TintSource::Biome(kind) => (biome_tint_default(biome_kind(kind)), true),
        TintSource::Constant(rgb) => (rgb, false),
        // `StemBlock.AGE` through the vanilla gradient. A state without the
        // property (coarse tables only) stays untinted for the same reason the
        // wire arm does: borrowing age 0 would invent a growth stage.
        TintSource::StemAge => (
            state_property(state_name, "age")
                .and_then(|value| value.parse::<u8>().ok())
                .map_or(0, visual_facts::stem_age_tint),
            false,
        ),
        TintSource::RedstonePower | TintSource::Unsupported => (0, false),
    }
}

fn biome_kind(kind: visual_facts::BiomeTint) -> BiomeTintKind {
    match kind {
        visual_facts::BiomeTint::Grass => BiomeTintKind::Grass,
        visual_facts::BiomeTint::Foliage => BiomeTintKind::Foliage,
        visual_facts::BiomeTint::Water => BiomeTintKind::Water,
    }
}

/// Value of one property in a canonical, property-complete state name
/// (`minecraft:redstone_wire[east=none,…,power=7,…]`). Property-complete
/// names only exist once `blocks_1211.json` has been merged.
fn state_property<'a>(state_name: &'a str, key: &str) -> Option<&'a str> {
    let (_, properties) = state_name.split_once('[')?;
    properties.strip_suffix(']')?.split(',').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        (name == key).then_some(value)
    })
}

/// Per-state tint plus whether the biome colormap may override it. The
/// `BlockColors` registration behind every block, and the wire power colours,
/// come from [`crate::visual_facts`]; the power gradient is the artifact's 16
/// entries rather than a second copy of `RedStoneWireBlock`'s formula, and the
/// stem gradient is [`visual_facts::stem_age_tint`] over `StemBlock.AGE`.
fn state_tint(short: &str, state_name: &str) -> (u32, bool) {
    let Some(facts) = visual_facts::active() else {
        return (0, false);
    };
    let Some(source) = facts.tint_source(short) else {
        return (0, false);
    };
    if source != TintSource::RedstonePower {
        return tint_values(source, state_name);
    }
    // A state without the property (coarse tables only) stays untinted rather
    // than borrowing another power's colour.
    let power = state_property(state_name, "power").and_then(|value| value.parse::<u8>().ok());
    (
        power.and_then(|power| facts.wire_color(power)).unwrap_or(0),
        false,
    )
}

/// Vanilla leaves family (`ItemBlockRenderTypes.setFancy(false)` -> solid).
fn state_name_is_leaves(name: &str) -> bool {
    let base = block_state_base_name(name);
    let short = base.strip_prefix("minecraft:").unwrap_or(base);
    visual_facts::active().is_some_and(|facts| facts.is_leaves_block(short))
}

/// Classify one `block_states_1211.json` row into its mesh block and fluid cell.
fn classify_parsed_state(
    sid: u32,
    base_id: u32,
    state_name: &str,
    flag: u8,
    full_sides: u8,
    light_block: u8,
    collision_shapes: &[u16],
    shapes: &[LocalBox],
) -> (Block, FluidCell) {
    if flag & FLAG_AIR != 0 {
        return (Block::AIR, FluidCell::default());
    }
    let base = block_state_base_name(state_name);
    let short = base.strip_prefix("minecraft:").unwrap_or(base);
    if short == "water" || short == "lava" {
        let level = sid.saturating_sub(base_id).min(15) as u8;
        return fluid_block_and_cell(sid, level, short == "water");
    }
    let has_collision = !collision_shapes.is_empty();
    let is_ice = short == "ice" || short == "packed_ice" || short == "blue_ice";
    // Chunk pass from Vanilla `ItemBlockRenderTypes` (`visual_facts`).
    let facts = visual_facts::active();
    let layer = facts.and_then(|facts| facts.block_render_layer(short));
    let is_leaves = state_name_is_leaves(state_name);
    let is_translucent = layer == Some(ChunkRenderLayer::Translucent);
    let (tint, _) = state_tint(short, state_name);
    let tint_flag = if tint != 0 { TINTED } else { 0 };
    // `FLAG_FLUID` = Vanilla `BlockState.getFluidState()` non-empty (waterlogged/kelp/seagrass).
    let (fluid_flags, fluid_tint) = if flag & FLAG_FLUID != 0 {
        (WATERLOGGED | FLUID_TINTED, 0x3f76e4)
    } else {
        (0, 0)
    };
    // Vanilla `BlockBehaviour.getLightBlock:282-287` & `isSolidRender:916-925`:
    // non-translucent full cubes have `isSolidRender == true` iff `light_block == 15`.
    // Full-cube `.noOcclusion()` blocks (`light_block < 15`, e.g. mangrove_roots,
    // barrier, shulker_box) must not be OPAQUE or carry ALL_FACES occlusion.
    let full_cube = full_sides == ALL_FACES && flag & FLAG_SOLID != 0;
    let non_occluding_full = full_sides == ALL_FACES && light_block < 15;
    let occludes = layer != Some(ChunkRenderLayer::Cutout) && !is_leaves && !non_occluding_full;
    let block = if is_translucent {
        Block {
            state_id: sid,
            tint,
            flags: TRANSLUCENT | SAME_STATE_CULL | tint_flag | fluid_flags,
            occlusion: 0,
            fluid_kind: NO_FLUID,
            fluid_level: 0,
            fluid_tint,
        }
    } else if full_cube && occludes {
        Block {
            state_id: sid,
            tint,
            flags: OPAQUE | tint_flag | fluid_flags,
            occlusion: ALL_FACES,
            fluid_kind: NO_FLUID,
            fluid_level: 0,
            fluid_tint,
        }
    } else {
        Block {
            state_id: sid,
            tint,
            flags: CUTOUT | tint_flag | fluid_flags,
            occlusion: if !occludes { 0 } else { full_sides },
            fluid_kind: NO_FLUID,
            fluid_level: 0,
            fluid_tint,
        }
    };
    let shape = classify_render_shape(short, shapes, collision_shapes);
    let mut block = block.with_shape(shape);
    if is_vanilla_solid(shapes, collision_shapes) {
        block.occlusion |= SOLID;
    }
    if shape == BlockShape::ThinLayer {
        let height = collision_shapes
            .iter()
            .filter_map(|&shape_id| shapes.get(usize::from(shape_id)))
            .map(|shape| shape.max[1])
            .fold(0.0f64, f64::max);
        let parameter = (height * 16.0).round().clamp(1.0, 2.0) as u8;
        block = block.with_shape_parameter(parameter);
    }
    let cell = FluidCell {
        kind: None,
        amount: 0,
        falling: false,
        blocks_motion: has_collision,
        is_ice,
        sturdy_faces: full_sides,
    };
    (block, cell)
}

fn classify_builtin(sid: u32) -> (Block, Vec<u16>, FluidCell, bool) {
    // Canonical 1.21.1 state IDs for key blocks when block_states_1211.json is absent.
    match sid {
        0 => (Block::AIR, Vec::new(), FluidCell::default(), true),
        80..=95 => {
            let (block, cell) = fluid_block_and_cell(sid, (sid - 80) as u8, true);
            (block, Vec::new(), cell, false)
        }
        96..=111 => {
            let (block, cell) = fluid_block_and_cell(sid, (sid - 96) as u8, false);
            (block, Vec::new(), cell, false)
        }
        519 => (
            Block {
                state_id: sid,
                flags: CUTOUT,
                occlusion: 0,
                ..Block::AIR
            },
            vec![0],
            FluidCell {
                blocks_motion: true,
                ..FluidCell::default()
            },
            false,
        ),
        2005 => (
            Block {
                state_id: sid,
                flags: CUTOUT | TINTED,
                tint: 0x7cbd6b,
                occlusion: 0,
                ..Block::AIR
            },
            Vec::new(),
            FluidCell::default(),
            false,
        ),
        _ => (
            Block::opaque_cube(sid),
            vec![0],
            FluidCell {
                blocks_motion: true,
                sturdy_faces: ALL_FACES,
                ..FluidCell::default()
            },
            false,
        ),
    }
}

/// Strip the trailing canonical property list from a block-state name.
///
/// Block-state ids are often compared only by their owning block type
/// (`minecraft:oak_stairs`), while enriched canonical names append vanilla
/// properties (`minecraft:oak_stairs[facing=north,...]`). Every block-type
/// classification in this module must use this base form.
pub fn block_state_base_name(name: &str) -> &str {
    name.split_once('[').map_or(name, |(base, _)| base)
}

/// Vanilla `ItemBlockRenderTypes.getChunkRenderType` answers
pub fn is_cutout_mipped_block(name: &str) -> bool {
    let path = block_state_base_name(name);
    visual_facts::active()
        .and_then(|facts| facts.block_render_layer(path))
        == Some(ChunkRenderLayer::CutoutMipped)
}

fn canonical_state_name(block_name: &str) -> String {
    if block_name.contains(':') {
        block_name.to_owned()
    } else {
        format!("minecraft:{block_name}")
    }
}

/// Expand the one-name-per-state table loaded from `block_states_1211.json`
pub fn enrich_state_names_from_blocks_json(
    state_names: &mut [String],
    blocks_json: &[u8],
) -> Result<usize, String> {
    decode_block_registry_names(state_names, blocks_json, |_, _, _, _| {})
}

fn decode_block_registry_names(
    state_names: &mut [String],
    blocks_json: &[u8],
    mut visit: impl FnMut(usize, u32, &str, &megu_core::json::JsonValue),
) -> Result<usize, String> {
    const MAX_BLOCKS_JSON_BYTES: usize = 16 * 1024 * 1024;
    if blocks_json.len() > MAX_BLOCKS_JSON_BYTES {
        return Err("blocks_1211.json exceeds the 16 MiB input bound".to_string());
    }
    let text = std::str::from_utf8(blocks_json)
        .map_err(|_| "blocks_1211.json is not valid UTF-8".to_string())?;
    let limits = megu_core::json::JsonLimits {
        max_depth: 24,
        max_nodes: 2_000_000,
        max_bytes: MAX_BLOCKS_JSON_BYTES,
    };
    let root = megu_core::json::parse_json_with_limits(text, limits, false)
        .map_err(|e| format!("blocks_1211.json: {e}"))?;
    let blocks = root
        .as_array()
        .ok_or_else(|| "blocks_1211.json: top level is not an array".to_string())?;

    let mut rewritten = 0usize;
    for (block_index, entry) in blocks.iter().enumerate() {
        let object = entry
            .as_object()
            .ok_or_else(|| format!("blocks_1211.json: entry {block_index} is not an object"))?;
        let get_field = |key: &str| {
            object
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value)
        };
        let raw_name = get_field("name")
            .and_then(megu_core::json::JsonValue::as_str)
            .ok_or_else(|| format!("blocks_1211.json: entry {block_index} has no string name"))?;
        let min_state = get_field("minStateId")
            .and_then(megu_core::json::JsonValue::as_f64)
            .filter(|n| n.fract() == 0.0 && *n >= 0.0 && *n <= u32::MAX as f64)
            .ok_or_else(|| format!("blocks_1211.json: {raw_name} has a bad minStateId"))?
            as u32;
        let max_state = get_field("maxStateId")
            .and_then(megu_core::json::JsonValue::as_f64)
            .filter(|n| n.fract() == 0.0 && *n >= 0.0 && *n <= u32::MAX as f64)
            .ok_or_else(|| format!("blocks_1211.json: {raw_name} has a bad maxStateId"))?
            as u32;
        if max_state < min_state {
            return Err(format!(
                "blocks_1211.json: {raw_name} maxStateId is below minStateId"
            ));
        }
        let state_len = u64::from(max_state) - u64::from(min_state) + 1;
        let properties = get_field("states")
            .map(|value| {
                value
                    .as_array()
                    .ok_or_else(|| format!("blocks_1211.json: {raw_name} states is not an array"))
            })
            .transpose()?
            .unwrap_or_default();
        let base_name = canonical_state_name(raw_name);
        if properties.is_empty() {
            let upper = (u64::from(max_state) + 1).min(state_names.len() as u64) as usize;
            for (state, name) in state_names[..upper]
                .iter_mut()
                .enumerate()
                .skip(min_state as usize)
            {
                if name.is_empty() {
                    name.clone_from(&base_name);
                }
                visit(state, min_state, &base_name, entry);
            }
            continue;
        }

        let mut decoded = Vec::with_capacity(properties.len());
        let mut expected_len = 1u64;
        for (property_index, property) in properties.iter().enumerate() {
            let property_object = property.as_object().ok_or_else(|| {
                format!("blocks_1211.json: {raw_name} states[{property_index}] is not an object")
            })?;
            let property_field = |key: &str| {
                property_object
                    .iter()
                    .find(|(name, _)| name == key)
                    .map(|(_, value)| value)
            };
            let property_name = property_field("name")
                .and_then(megu_core::json::JsonValue::as_str)
                .ok_or_else(|| {
                    format!("blocks_1211.json: {raw_name} states[{property_index}] has no name")
                })?
                .to_owned();
            if property_field("values").is_none()
                && property_field("type").and_then(megu_core::json::JsonValue::as_str)
                    == Some("bool")
            {
                // Vanilla BooleanProperty enumerates true before false.
                expected_len = expected_len
                    .checked_mul(2)
                    .ok_or_else(|| format!("blocks_1211.json: {raw_name} state count overflows"))?;
                decoded.push((property_name, vec!["true".into(), "false".into()]));
                continue;
            }
            let values = property_field("values")
                .and_then(megu_core::json::JsonValue::as_array)
                .ok_or_else(|| {
                    format!("blocks_1211.json: {raw_name}.{property_name} has no values array")
                })?;
            if values.is_empty() || values.len() > 4096 {
                return Err(format!(
                    "blocks_1211.json: {raw_name}.{property_name} has an unsupported value count"
                ));
            }
            if let Some(num_values) = property_field("num_values")
                .and_then(megu_core::json::JsonValue::as_f64)
                .filter(|n| n.fract() == 0.0 && *n >= 1.0)
            {
                if num_values as usize != values.len() {
                    return Err(format!(
                        "blocks_1211.json: {raw_name}.{property_name} num_values disagrees with values"
                    ));
                }
            }
            let mut names = Vec::with_capacity(values.len());
            for value in values {
                // minecraft-data writes most values as strings, but integer
                // properties may be numeric JSON values depending on export
                // lineage. Canonical state strings use bare scalar text.
                let text = match value {
                    megu_core::json::JsonValue::String(text) => text.clone(),
                    megu_core::json::JsonValue::Bool(value) => value.to_string(),
                    megu_core::json::JsonValue::Number(value) if value.is_finite() => {
                        if value.fract() == 0.0 && value.abs() <= i64::MAX as f64 {
                            (*value as i64).to_string()
                        } else {
                            value.to_string()
                        }
                    }
                    _ => {
                        return Err(format!(
                            "blocks_1211.json: {raw_name}.{property_name} value is not scalar"
                        ));
                    }
                };
                names.push(text);
            }
            expected_len = expected_len
                .checked_mul(names.len() as u64)
                .ok_or_else(|| format!("blocks_1211.json: {raw_name} state count overflows"))?;
            if expected_len > state_len.max(1) && expected_len > state_names.len() as u64 {
                return Err(format!(
                    "blocks_1211.json: {raw_name} state count exceeds its input bounds"
                ));
            }
            decoded.push((property_name, names));
        }
        if expected_len != state_len {
            return Err(format!(
                "blocks_1211.json: {raw_name} property product {expected_len} does not match state span {state_len}"
            ));
        }

        for offset in 0..state_len {
            let state = min_state.saturating_add(offset as u32) as usize;
            if state >= state_names.len() {
                break;
            }
            let mut remaining = offset;
            let mut pairs = Vec::with_capacity(decoded.len());
            for (property_name, values) in decoded.iter().rev() {
                let index = (remaining % values.len() as u64) as usize;
                remaining /= values.len() as u64;
                pairs.push((property_name.as_str(), values[index].as_str()));
            }
            pairs.sort_unstable_by_key(|(name, _)| *name);
            let mut canonical = String::with_capacity(base_name.len() + 2 + decoded.len() * 20);
            canonical.push_str(&base_name);
            canonical.push('[');
            for (index, (property, value)) in pairs.iter().enumerate() {
                if index != 0 {
                    canonical.push(',');
                }
                canonical.push_str(property);
                canonical.push('=');
                canonical.push_str(value);
            }
            canonical.push(']');
            visit(state, min_state, &base_name, entry);
            state_names[state] = canonical;
            rewritten += 1;
        }
    }
    Ok(rewritten)
}

// ---------------------------------------------------------------------------
// assets/block_states_1211.json decoding on the canonical megu_core::json
// reader (the file is machine-generated strict JSON)
// ---------------------------------------------------------------------------

struct ParsedBlockStates {
    blocks: Vec<(String, u32, u32)>,
    flags: Vec<u8>,
    full_sides: Vec<u8>,
    light_block: Vec<u8>,
    shapes: Vec<LocalBox>,
    collision_shapes: Vec<Vec<u16>>,
}

fn json_u64(value: &megu_core::json::JsonValue, what: &str) -> Result<u64, String> {
    match value {
        megu_core::json::JsonValue::Number(n)
            if n.fract() == 0.0 && *n >= 0.0 && *n <= u64::MAX as f64 =>
        {
            Ok(*n as u64)
        }
        _ => Err(format!(
            "block_states_1211.json: expected integer for {what}"
        )),
    }
}

fn json_string(value: &megu_core::json::JsonValue, what: &str) -> Result<String, String> {
    value
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("block_states_1211.json: expected string for {what}"))
}

fn json_array<'a>(
    value: &'a megu_core::json::JsonValue,
    what: &str,
) -> Result<&'a [megu_core::json::JsonValue], String> {
    value
        .as_array()
        .ok_or_else(|| format!("block_states_1211.json: expected array for {what}"))
}

fn parse_state_block_rows(
    value: &megu_core::json::JsonValue,
) -> Result<Vec<(String, u32, u32)>, String> {
    let items = json_array(value, "blocks")?;
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let row = json_array(item, "blocks row")
            .map_err(|_| format!("block_states_1211.json: malformed blocks row {i}"))?;
        if row.len() != 3 {
            return Err(format!(
                "block_states_1211.json: blocks row {i} is not a 3-tuple"
            ));
        }
        out.push((
            json_string(&row[0], "blocks row name")?,
            json_u64(&row[1], "blocks row base")? as u32,
            json_u64(&row[2], "blocks row length")? as u32,
        ));
    }
    Ok(out)
}

fn parse_u8_list(value: &megu_core::json::JsonValue, what: &str) -> Result<Vec<u8>, String> {
    json_array(value, what)?
        .iter()
        .enumerate()
        .map(|(i, v)| {
            json_u64(v, what)
                .map(|n| n as u8)
                .map_err(|_| format!("block_states_1211.json: bad {what} entry {i}"))
        })
        .collect()
}

fn parse_shape_list(value: &megu_core::json::JsonValue) -> Result<Vec<LocalBox>, String> {
    let items = json_array(value, "shapes")?;
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        if !matches!(item, megu_core::json::JsonValue::Object(_)) {
            return Err(format!(
                "block_states_1211.json: shapes entry {i} is not an object"
            ));
        }
        out.push(LocalBox {
            min: shape_axis(item, "min", i)?,
            max: shape_axis(item, "max", i)?,
        });
    }
    Ok(out)
}

fn shape_axis(
    shape: &megu_core::json::JsonValue,
    key: &str,
    index: usize,
) -> Result<[f64; 3], String> {
    let Some(axis) = shape.get(key) else {
        return Ok([0.0; 3]);
    };
    let items = json_array(axis, "shape axis").map_err(|_| {
        format!("block_states_1211.json: shapes entry {index} has a bad '{key}' axis")
    })?;
    if items.len() != 3 {
        return Err(format!(
            "block_states_1211.json: shapes entry {index} '{key}' is not a triple"
        ));
    }
    let mut out = [0.0; 3];
    for (slot, item) in out.iter_mut().zip(items.iter()) {
        *slot = item.as_f64().ok_or_else(|| {
            format!("block_states_1211.json: shapes entry {index} '{key}' is not numeric")
        })?;
    }
    Ok(out)
}

fn parse_collision_shapes(value: &megu_core::json::JsonValue) -> Result<Vec<Vec<u16>>, String> {
    let items = json_array(value, "collision_shapes")?;
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let indices = json_array(item, "collision_shapes row")
            .map_err(|_| format!("block_states_1211.json: malformed collision_shapes row {i}"))?;
        let mut list = Vec::with_capacity(indices.len());
        for (j, index) in indices.iter().enumerate() {
            list.push(
                json_u64(index, "collision_shapes index").map_err(|_| {
                    format!("block_states_1211.json: bad collision_shapes[{i}][{j}]")
                })? as u16,
            );
        }
        out.push(list);
    }
    Ok(out)
}

fn parse_block_states_json(raw: &[u8]) -> Result<ParsedBlockStates, String> {
    let text = std::str::from_utf8(raw)
        .map_err(|_| "block_states_1211.json is not valid UTF-8".to_string())?;
    // The asset holds ~26k states and ~300k values; bound depth and input but
    // leave the node budget effectively unbounded like the old scanner did.
    let limits = megu_core::json::JsonLimits {
        max_depth: 64,
        max_nodes: usize::MAX,
        max_bytes: usize::MAX,
    };
    let root = megu_core::json::parse_json_with_limits(text, limits, false)
        .map_err(|e| format!("block_states_1211.json: {e}"))?;
    let Some(entries) = root.as_object() else {
        return Err("block_states_1211.json: top level is not an object".to_string());
    };
    let mut parsed = ParsedBlockStates {
        blocks: Vec::new(),
        flags: Vec::new(),
        full_sides: Vec::new(),
        light_block: Vec::new(),
        shapes: Vec::new(),
        collision_shapes: Vec::new(),
    };
    for (key, value) in entries {
        match key.as_str() {
            "blocks" => parsed.blocks = parse_state_block_rows(value)?,
            "flags" => parsed.flags = parse_u8_list(value, "flags")?,
            "full_sides" => parsed.full_sides = parse_u8_list(value, "full_sides")?,
            "light_block" => parsed.light_block = parse_u8_list(value, "light_block")?,
            "shapes" => parsed.shapes = parse_shape_list(value)?,
            "collision_shapes" => parsed.collision_shapes = parse_collision_shapes(value)?,
            _ => {}
        }
    }
    Ok(parsed)
}

// ---------------------------------------------------------------------------
// Chunk Column + Live MeshCache World State
// ---------------------------------------------------------------------------

/// Shared empty overlay for sections without any dynamic mod states.
static EMPTY_DYNAMIC_STATES: BTreeMap<usize, u32> = BTreeMap::new();

pub struct StoredSection {
    pub palette: PalettedSection,
    pub block_light: CompactLight,
    pub sky_light: CompactLight,
    /// Biome registry ids for the section's 4×4×4 cells (y, z, x order)
    /// — patched in place by `chunks_biomes` and seeded from
    /// `level_chunk_with_light`.
    pub biomes: [u32; 64],
    pub has_non_air: bool,
}

impl StoredSection {
    fn palette_state(state: u32, bound: u32) -> (u32, Option<u32>) {
        // Every id >= STATE_COUNT is a dynamic mod state: keep air in the dense
        // vanilla palette and retain the exact id in the sparse overlay.
        if state >= STATE_COUNT { (0, Some(state)) } else { (state.min(bound), None) }
    }

    fn state_at(&self, index: usize, dynamic: &BTreeMap<usize, u32>) -> u32 {
        dynamic
            .get(&index)
            .copied()
            .or_else(|| self.palette.get(index).ok())
            .unwrap_or(0)
    }

    /// Content identity between a freshly decoded section and the stored one.
    /// Equal cells (including the sparse dynamic overlay), light and biomes
    /// mean a remesh would reproduce the resident mesh byte for byte.
    fn same_content(
        &self,
        decoded: &Self,
        self_dynamic: &BTreeMap<usize, u32>,
        decoded_dynamic: &BTreeMap<usize, u32>,
    ) -> bool {
        self.block_light == decoded.block_light
            && self.sky_light == decoded.sky_light
            && self.biomes == decoded.biomes
            && (0..SECTION_CELLS).all(|idx| {
                self.state_at(idx, self_dynamic) == decoded.state_at(idx, decoded_dynamic)
            })
    }

    fn set_state(
        &mut self,
        index: usize,
        state: u32,
        dynamic: &mut BTreeMap<usize, u32>,
    ) -> Result<(), String> {
        if state >= STATE_COUNT {
            dynamic.insert(index, state);
            self.palette
                .set(index, 0)
                .map_err(|e| format!("PalettedSection::set failed: {e:?}"))?;
        } else {
            dynamic.remove(&index);
            self.palette
                .set(index, state)
                .map_err(|e| format!("PalettedSection::set failed: {e:?}"))?;
        }
        Ok(())
    }

    fn from_states(
        states: &[u32; SECTION_CELLS],
        block_light: [u8; LIGHT_BYTES],
        sky_light: [u8; LIGHT_BYTES],
        blocks: &BlockTable,
        state_count: usize,
        dynamic_states: &mut BTreeMap<usize, u32>,
    ) -> Result<Self, String> {
        let bound = u32::try_from(state_count.saturating_sub(1)).unwrap_or(u32::MAX);
        let (first, first_dynamic) = Self::palette_state(states[0], bound);
        let mut palette = PalettedSection::new_single_bounded(first, state_count)
            .map_err(|e| format!("PalettedSection::new_single_bounded failed: {e:?}"))?;
        dynamic_states.clear();
        if let Some(state) = first_dynamic {
            dynamic_states.insert(0, state);
        }
        let first_exact = first_dynamic.unwrap_or(first);
        let mut has_non_air = !blocks.is_air(first_exact);
        for (idx, &raw_state) in states.iter().enumerate() {
            let (stored, dynamic) = Self::palette_state(raw_state, bound);
            if idx != 0 && stored != first {
                palette
                    .set(idx, stored)
                    .map_err(|e| format!("PalettedSection::set failed: {e:?}"))?;
            }
            if let Some(state) = dynamic {
                dynamic_states.insert(idx, state);
            }
            let exact = dynamic.unwrap_or(stored);
            if !blocks.is_air(exact) {
                has_non_air = true;
            }
        }
        Ok(Self {
            palette,
            block_light: CompactLight::from_array(block_light),
            sky_light: CompactLight::from_array(sky_light),
            biomes: [0; 64],
            has_non_air,
        })
    }

    fn to_mesh_section(
        &self,
        blocks: &BlockTable,
        dynamic: &BTreeMap<usize, u32>,
        tint: &BiomeTintRing,
    ) -> Section {
        let mut unpacked = [0u32; SECTION_CELLS];
        self.palette.unpack_into(&mut unpacked);
        for (&index, &state) in dynamic {
            unpacked[index] = state;
        }
        let mut mesh_blocks = Box::new([Block::AIR; SECTION_CELLS]);
        if tint.is_uniform() {
            let mut last_sid = unpacked[0];
            let mut last_block = blocks.mesh_block_with_tint(last_sid, tint, 0, 0, 0);
            mesh_blocks[0] = last_block;
            for (dst, &sid) in mesh_blocks[1..].iter_mut().zip(unpacked[1..].iter()) {
                if sid != last_sid {
                    last_sid = sid;
                    last_block = blocks.mesh_block_with_tint(sid, tint, 0, 0, 0);
                }
                *dst = last_block;
            }
        } else {
            for (index, (dst, &sid)) in mesh_blocks.iter_mut().zip(unpacked.iter()).enumerate() {
                let x = index & 15;
                let z = (index >> 4) & 15;
                let y = index >> 8;
                *dst = blocks.mesh_block_with_tint(sid, tint, x, y, z);
            }
        }
        Section {
            blocks: mesh_blocks,
            block_light: self.block_light.to_array(),
            sky_light: self.sky_light.to_array(),
        }
    }

    /// The meshing snapshot in [`CompressedSection`] form. A single-state
    fn to_compressed_mesh_section(
        &self,
        blocks: &BlockTable,
        dynamic: &BTreeMap<usize, u32>,
        tint: &BiomeTintRing,
    ) -> CompressedSection {
        if dynamic.is_empty() && tint.is_uniform() {
            if let Some(state) = self.palette.uniform_state() {
                return CompressedSection {
                    blocks: SectionBlocks::Uniform(
                        blocks.mesh_block_with_tint(state, tint, 0, 0, 0),
                    ),
                    block_light: self.block_light.clone(),
                    sky_light: self.sky_light.clone(),
                };
            }
            if let Some(compact) = self.to_compressed_palette_section(blocks, tint) {
                return compact;
            }
        }
        CompressedSection::from(self.to_mesh_section(blocks, dynamic, tint))
    }

    /// [`to_compressed_mesh_section`](Self::to_compressed_mesh_section)'s
    /// palette form for a position-independent tint: one `Block` per unique
    /// state plus the same per-cell indices the wire palette already holds.
    ///
    /// With a uniform [`BiomeTintRing`] a cell's mesher `Block` depends on its
    /// state alone, so `mesh_block_with_tint` runs once per unique state (a
    /// terrain section holds a handful) instead of once per cell, and no 64 KiB
    /// dense array is materialized. `None` when the palette form would not be
    /// smaller than that array, leaving the dense path to store it.
    fn to_compressed_palette_section(
        &self,
        blocks: &BlockTable,
        tint: &BiomeTintRing,
    ) -> Option<CompressedSection> {
        let mut states = [0u32; SECTION_CELLS];
        self.palette.unpack_into(&mut states);
        let mut lookup: megu_core::hash::FastHashMap<u32, u16> = Default::default();
        let mut palette: Vec<Block> = Vec::with_capacity(16);
        let mut indices = [0u16; SECTION_CELLS];
        for (cell, &state) in states.iter().enumerate() {
            let index = match lookup.entry(state) {
                Entry::Occupied(entry) => *entry.get(),
                Entry::Vacant(entry) => {
                    if !SectionBlocks::palette_beats_dense(palette.len() + 1) {
                        return None;
                    }
                    let index = u16::try_from(palette.len()).ok()?;
                    palette.push(blocks.mesh_block_with_tint(state, tint, 0, 0, 0));
                    entry.insert(index);
                    index
                }
            };
            indices[cell] = index;
        }
        Some(CompressedSection {
            blocks: SectionBlocks::from_palette_indices(palette.into_boxed_slice(), &indices),
            block_light: self.block_light.clone(),
            sky_light: self.sky_light.clone(),
        })
    }
}

#[inline]
fn blocks_sight_local(block: Block) -> bool {
    block.flags & OPAQUE != 0
        && block.occlusion & ALL_FACES == ALL_FACES
        && block.shape() == BlockShape::Cube
}

/// [`FaceVisibility::compute`] for a [`CompressedSection`] block array: the
/// `Uniform` and `Palette` forms resolve without materializing the dense block
/// array, classifying `blocks_sight` once per palette entry rather than once
/// per cell. `client-port` owns that classification — [`FaceVisibility::compute_blocks`]
/// reuses its `Uniform`/`Palette`/`Dense` split.
fn face_visibility_of(blocks: &SectionBlocks) -> FaceVisibility {
    FaceVisibility::compute_blocks(blocks)
}

/// Identity key for one translucent quad inside a released mesh: the bit
/// pattern of its four section-local corner positions plus its face
/// direction. The greedy mesher never emits two quads covering the same
/// face of the same cells, so the key is unique per section.
type TranslucentSlotKey = ([u32; 12], u8);

fn translucent_slot_key(quad: &Quad) -> TranslucentSlotKey {
    let mut bits = [0u32; 12];
    for (dst, pos) in bits.as_chunks_mut::<3>().0.iter_mut().zip(quad.positions) {
        *dst = pos.map(f32::to_bits);
    }
    (bits, quad.direction as u8)
}

/// `client-port`'s crate-private `is_translucent`: the quads the
/// camera-driven re-sort keeps and reorders — translucent blocks and water.
fn quad_is_translucent(quad: &Quad) -> bool {
    quad.layer == Layer::Translucent || (quad.layer == Layer::Fluid && quad.fluid_kind == WATER)
}

pub struct ChunkColumn {
    pub cx: i32,
    pub cz: i32,
    pub sections: Vec<StoredSection>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MeshMetrics {
    pub sections_rebuilt: u64,
    pub total_mesh_us: u64,
    pub total_pack_us: u64,
    pub total_sort_us: u64,
    pub total_quads: usize,
    pub packed_vertices: usize,
    pub translucent_quads: usize,
}

impl MeshMetrics {
    pub fn avg_us_per_section(&self) -> f64 {
        if self.sections_rebuilt == 0 {
            0.0
        } else {
            self.total_mesh_us as f64 / self.sections_rebuilt as f64
        }
    }
}

/// Visibility-graph node for one loaded section: the 6x6 `FaceVisibility`
/// reachability matrix plus whether the section can emit geometry for
/// `GraphCuller`.
#[derive(Clone, Copy, Debug)]
struct SectionVisibility {
    faces: FaceVisibility,
    vis_bits: SectionVisBits,
    renderable: bool,
}

/// Validated model assets and the deterministic mapping from wire clip IDs to
/// animation names. The first clip in `register_model` is wire clip ID 0.
struct RegisteredAnimationModel {
    rig: SkeletonRig,
    clips: Vec<AnimationClip>,
    clip_names: HashMap<(u16, u8), String>,
    clip_ids: HashMap<String, u16>,
}

struct EntityAnimation {
    model_id: String,
    controller: AnimationController,
}

/// Client-side skeletal animation state. ANM1 packets target entities already
/// bound to registered models; the host never creates entities from packets.
#[derive(Default)]
pub struct WorldAnimationHost {
    models: HashMap<String, RegisteredAnimationModel>,
    entities: megu_core::hash::FastHashMap<i32, EntityAnimation>,
}

/// Alternative name for the world's model and entity animation registry.
pub type EntityAnimationRegistry = WorldAnimationHost;

fn loop_mode_id(mode: LoopMode) -> u8 {
    match mode {
        LoopMode::Once => 0,
        LoopMode::Loop => 1,
        LoopMode::HoldOnLastFrame => 2,
    }
}

impl WorldAnimationHost {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register clips in their wire-ID order (0 through `clips.len() - 1`).
    pub fn register_model(
        &mut self,
        model_id: impl Into<String>,
        rig: SkeletonRig,
        clips: Vec<AnimationClip>,
    ) -> Result<(), AnimationError> {
        let numbered = clips
            .into_iter()
            .enumerate()
            .map(|(id, clip)| (id as u16, clip))
            .collect();
        self.register_model_with_clip_ids(model_id, rig, numbered)
    }

    /// Register explicit ANM1 clip IDs. Duplicate model, clip or wire IDs fail
    /// before the registry is modified.
    pub fn register_model_with_clip_ids(
        &mut self,
        model_id: impl Into<String>,
        rig: SkeletonRig,
        mut clips: Vec<(u16, AnimationClip)>,
    ) -> Result<(), AnimationError> {
        let model_id = model_id.into();
        if model_id.is_empty() || self.models.contains_key(&model_id) {
            return Err(AnimationError::InvalidRig);
        }
        if clips.len() > MAX_CLIPS {
            return Err(AnimationError::LimitExceeded);
        }
        clips.sort_by_key(|(id, _)| *id);
        let mut native = Vec::with_capacity(clips.len());
        let mut clip_names = HashMap::new();
        let mut clip_ids = HashMap::new();
        for (id, clip) in &clips {
            if *id > 4095
                || clip_ids.insert(clip.name.clone(), *id).is_some()
                || native
                    .last()
                    .is_some_and(|(previous, _): &(u16, AnimationClip)| previous == id)
            {
                return Err(AnimationError::InvalidClip);
            }
            native.push((*id, clip.clone()));
        }
        // Let the kernel validate tracks, bone names and clip contents before
        // constructing wire-facing variants.
        AnimationController::new(rig.clone(), native.iter().map(|(_, c)| c.clone()).collect())?;

        let mut controller_clips = Vec::with_capacity(MAX_CLIPS.min(clips.len() * 3));
        for (id, mut clip) in native {
            let original_mode = loop_mode_id(clip.loop_mode);
            let internal_name = format!("anm1.{id}.{original_mode}");
            clip.name = internal_name.clone();
            clip_names.insert((id, original_mode), internal_name);
            controller_clips.push(clip);
        }
        // ANM1 chooses loop mode per trigger. Populate alternate modes while
        // respecting the kernel's MAX_CLIPS bound; unavailable overrides fail
        // explicitly instead of silently playing with incorrect loop behavior.
        for (id, clip) in &clips {
            for mode in [LoopMode::Once, LoopMode::Loop, LoopMode::HoldOnLastFrame] {
                if controller_clips.len() == MAX_CLIPS {
                    break;
                }
                let mode_id = loop_mode_id(mode);
                if clip_names.contains_key(&(*id, mode_id)) {
                    continue;
                }
                let mut variant = clip.clone();
                variant.name = format!("anm1.{id}.{mode_id}");
                variant.loop_mode = mode;
                clip_names.insert((*id, mode_id), variant.name.clone());
                controller_clips.push(variant);
            }
        }
        self.models.insert(
            model_id,
            RegisteredAnimationModel {
                rig,
                clips: controller_clips,
                clip_names,
                clip_ids,
            },
        );
        Ok(())
    }

    /// Load a single Bedrock/GeckoLib geometry and animation document.
    /// Parsed clips are sorted by name for stable wire clip IDs.
    pub fn register_model_json(
        &mut self,
        model_id: impl Into<String>,
        geometry_json: &str,
        animation_json: &str,
    ) -> Result<(), AnimationError> {
        let rig = parse_geometry_json(geometry_json)?;
        let mut clips = parse_animation_json(animation_json)?;
        clips.sort_by(|a, b| a.name.cmp(&b.name));
        self.register_model(model_id, rig, clips)
    }

    /// Register an OptiFine `.jem` entity model from a resource pack's
    /// `optifine/cem/` directory. JEM files carry geometry only — the model
    /// binds with no clips and drives poses through bind/entity state.
    pub fn register_jem_model(
        &mut self,
        model_id: impl Into<String>,
        jem_json: &str,
    ) -> Result<(), AnimationError> {
        let rig = parse_jem_model(jem_json)?;
        self.register_model(model_id, rig, Vec::new())
    }

    /// Register an OptiFine `.jpm` part model the same way; the document root
    /// is the part tree itself.
    pub fn register_jpm_model(
        &mut self,
        model_id: impl Into<String>,
        jpm_json: &str,
    ) -> Result<(), AnimationError> {
        let rig = parse_jpm_model(jpm_json)?;
        self.register_model(model_id, rig, Vec::new())
    }

    /// Find the ANM1 clip ID for a model's registered animation name.
    pub fn clip_id(&self, model_id: &str, clip_name: &str) -> Option<u16> {
        self.models.get(model_id)?.clip_ids.get(clip_name).copied()
    }

    /// Bind a spawned entity to a model, with a full-body base layer.
    pub fn bind_entity(&mut self, entity_id: i32, model_id: &str) -> Result<(), AnimationError> {
        let model = self
            .models
            .get(model_id)
            .ok_or(AnimationError::InvalidRig)?;
        let mask = BoneMask::all(&model.rig);
        self.bind_entity_with_layers(entity_id, model_id, vec![(mask, 1.0)])
    }

    /// Bind an entity with ordered layers, e.g. a full-body walk layer and an
    /// upper-body-only cast layer. Binding the same entity replaces its pose.
    pub fn bind_entity_with_layers(
        &mut self,
        entity_id: i32,
        model_id: &str,
        layers: Vec<(BoneMask, f32)>,
    ) -> Result<(), AnimationError> {
        if entity_id < 0 {
            return Err(AnimationError::InvalidWire);
        }
        let model = self
            .models
            .get(model_id)
            .ok_or(AnimationError::InvalidRig)?;
        let mut controller = AnimationController::new(model.rig.clone(), model.clips.clone())?;
        for (mask, weight) in layers {
            controller.add_layer(mask, weight)?;
        }
        self.entities.insert(
            entity_id,
            EntityAnimation {
                model_id: model_id.to_owned(),
                controller,
            },
        );
        Ok(())
    }

    /// Add a masked layer without restarting any playing layers.
    pub fn add_entity_layer(
        &mut self,
        entity_id: i32,
        mask: BoneMask,
        weight: f32,
    ) -> Result<usize, AnimationError> {
        self.entities
            .get_mut(&entity_id)
            .ok_or(AnimationError::InvalidWire)?
            .controller
            .add_layer(mask, weight)
    }

    /// Ingest a complete `megu:anim_v1` (ANM1) custom-payload body.
    /// Protocol fade ticks use Minecraft's 20 ticks per second.
    pub fn ingest_anm1_payload(&mut self, bytes: &[u8]) -> Result<(), AnimationError> {
        let trigger = decode_animation_trigger(bytes)?;
        let entity = self
            .entities
            .get_mut(&trigger.entity_id)
            .ok_or(AnimationError::InvalidWire)?;
        let model = self
            .models
            .get(&entity.model_id)
            .ok_or(AnimationError::InvalidRig)?;
        let name = model
            .clip_names
            .get(&(trigger.clip_id, loop_mode_id(trigger.loop_mode)))
            .ok_or(AnimationError::UnknownClip)?;
        while entity.controller.layers().len() <= usize::from(trigger.layer) {
            entity
                .controller
                .add_layer(BoneMask::all(&model.rig), 1.0)?;
        }
        entity.controller.play(
            usize::from(trigger.layer),
            name,
            f32::from(trigger.fade_ticks) / 20.0,
            trigger.speed,
            trigger.restart,
        )
    }

    pub fn advance(&mut self, dt_sec: f32) -> Result<(), AnimationError> {
        if !dt_sec.is_finite() || dt_sec < 0.0 {
            return Err(AnimationError::InvalidTime);
        }
        for entity in self.entities.values_mut() {
            entity.controller.advance(dt_sec)?;
        }
        Ok(())
    }

    /// One column-major model-space matrix per bone, ordered as in the rig.
    /// Despawned and unbound entities return `Ok(None)`.
    pub fn evaluate_entity_pose(
        &self,
        entity_id: i32,
    ) -> Result<Option<Vec<[f32; 16]>>, AnimationError> {
        self.entities
            .get(&entity_id)
            .map(|entity| entity.controller.evaluate_world_matrices())
            .transpose()
    }

    pub fn despawn_entity(&mut self, entity_id: i32) -> bool {
        self.entities.remove(&entity_id).is_some()
    }

    pub fn clear_entities(&mut self) {
        self.entities.clear();
    }

    pub fn entity_count(&self) -> usize {
        self.entities.len()
    }
}

// ---------------------------------------------------------------------------
// Live entity / block-entity / sky / block-break tracking (Protocol 767 S2C)
// ---------------------------------------------------------------------------

/// Upper bound on simultaneously tracked live entities. Spawn packets past
/// the cap are ignored so a hostile server cannot grow the map unboundedly.
pub const MAX_TRACKED_ENTITIES: usize = 4096;
/// Upper bound on tracked block entities across every loaded column.
pub const MAX_TRACKED_BLOCK_ENTITIES: usize = 8192;
/// Upper bound on concurrent block-break crack overlays (one per breaker).
pub const MAX_BLOCK_DESTRUCTIONS: usize = 256;
/// Vanilla hurt-flash duration in ticks (`Entity#animateHurt` /
/// `hurt_animation`); `entity_event` status 2 sets the same timer.
const HURT_FLASH_TICKS: u8 = 10;
/// Vanilla `LivingEntity.getCurrentSwingDuration()` for the arm-swing
/// animations the `animate` packet carries (ids 0 and 3): six ticks. The
/// renderer divides the elapsed share of it out of
/// [`WorldState::entity_animation_ticks`] to get `getAttackAnim(partial)`.
pub const ARM_SWING_TICKS: u8 = 6;
/// `PrimedTnt.DATA_FUSE` tracked-data index (`DataParameter<Integer>`, a
/// `VarInt` on the wire). The same slot the renderer's `getFuse` reads.
const TNT_FUSE_INDEX: u8 = 8;
/// `VecDeltaCodec` scale: positions quantize to 1/4096 block on the wire.
const POS_Q_PER_BLOCK: f64 = 4096.0;
/// `game_event` ids for the weather family (vanilla `GameEvent` ordinals).
use megu_core::world_cycle::{
    GAME_EVENT_RAIN_LEVEL_CHANGE, GAME_EVENT_START_RAINING, GAME_EVENT_STOP_RAINING,
    GAME_EVENT_THUNDER_LEVEL_CHANGE,
};
/// `respawn` `data_kept` bits (`ClientboundRespawnPacket`): keep attribute
/// modifiers, keep tracked entity data, or both.
pub const RESPAWN_KEEP_ATTRIBUTES: u8 = 0x01;
pub const RESPAWN_KEEP_TRACKED_DATA: u8 = 0x02;
pub const RESPAWN_KEEP_ALL: u8 = RESPAWN_KEEP_ATTRIBUTES | RESPAWN_KEEP_TRACKED_DATA;

/// Non-finite wire floats read as `0.0` — the same sanitize convention the
/// kernel's sky/fog evaluator uses — so NaN/inf can never poison tracked
/// entity or weather state.
fn clean_f64(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

fn clean_f32(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

/// Weather levels clamp to `0.0..=1.0`; non-finite input reads as `0.0`.
fn clean_weather_level(v: f32) -> f32 {
    clean_f32(v).clamp(0.0, 1.0)
}

/// Round a block-space value (coordinate or delta) to 1/4096-block units —
/// the same round-half-up the server's `VecDeltaCodec` move encoder uses
/// (`floor(s) + (frac >= 0.5)`), so `pos_q` mirrors the wire quantization.
/// Wire move deltas arrive as `raw / 4096.0`, so `quantize_pos_4096(delta)`
/// recovers the exact i16; absolute sets quantize the coordinate itself.
pub fn quantize_pos_4096(v: f64) -> i64 {
    let scaled = v * POS_Q_PER_BLOCK;
    if !scaled.is_finite() {
        return 0;
    }
    let floor = scaled.floor();
    (floor + f64::from(scaled - floor >= 0.5)) as i64
}

/// Can `map` take `key` without exceeding `cap`? A present key always can
/// (updates replace in place), which is the one bounded-growth rule every
/// tracked-entity family shares.
fn has_capacity<K: Ord, V>(map: &BTreeMap<K, V>, key: &K, cap: usize) -> bool {
    map.contains_key(key) || map.len() < cap
}

/// Bounded upsert: replace a present key, drop a new key once `map` is full.
fn bounded_insert<K: Ord, V>(map: &mut BTreeMap<K, V>, key: K, value: V, cap: usize) {
    if has_capacity(map, &key, cap) {
        map.insert(key, value);
    }
}

/// Bounded push: keep the newest `cap` records of an arrival-ordered queue.
fn push_bounded<T>(queue: &mut VecDeque<T>, value: T, cap: usize) {
    if queue.len() >= cap {
        queue.pop_front();
    }
    queue.push_back(value);
}

pub const MAP_SIDE: usize = 128;
const MAX_TRACKED_MAPS: usize = 128;
const MAX_TRACKED_TEAMS: usize = 1024;
const MAX_TEAM_MEMBERS: usize = 16_384;

/// The 1.21.1 `MapColor` palette and `Brightness` modifiers, read from the
/// pinned `assets/map_colors_1211.json` (`tools/map_colors_from_jar.py`
/// against the 1.21.1 server jar — the same artifact the server's
/// `map_data` pipeline votes with). Map pixels are not block registry IDs:
/// the wire packs `(MapColor id << 2) | Brightness slot` into one byte.
pub(crate) struct MapColorFacts {
    /// `MapColor.MATERIAL_COLORS`: sRGB per palette id. Ids 62/63 are unused
    /// (`None`) and `NONE` (0) is transparent.
    material_rgb: Box<[Option<u32>]>,
    /// `MapColor.Brightness` modifiers in packed-slot order
    /// (`LOW`, `NORMAL`, `HIGH`, `LOWEST`).
    brightness: [u32; 4],
    /// `BlockState.getMapColor` palette id per protocol block state id
    /// (`state_colors` in `assets/map_colors_1211.json`), empty only in
    /// synthetic test fixtures that omit the section.
    state_colors: Box<[u8]>,
}

/// Provenance the reader demands before trusting a document: the generator,
/// the pinned server jar it was derived from, and the schema epoch.
const MAP_COLOR_GENERATOR: &str = "tools/map_colors_from_jar.py";
const MAP_COLOR_JAR_SHA1: &str = "59353fb40c36d304f2035d51e7d6e6baa98dc05c";
const MAP_COLOR_FORMAT: u64 = 1;
const MAP_COLOR_EXTRACTOR_VERSION: u64 = 1;
const MAP_COLOR_PALETTE_SLOTS: usize = 64;
const MAP_COLOR_ARTIFACT: &str = "map_colors_1211.json";

const MAP_COLOR_JSON_LIMITS: megu_core::json::JsonLimits = megu_core::json::JsonLimits {
    max_depth: 8,
    max_nodes: 100_000,
    max_bytes: 1024 * 1024,
};

impl MapColorFacts {
    fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        Self::parse(&text)
    }

    fn parse(text: &str) -> Result<Self, String> {
        use megu_core::json::JsonValue;
        let root = megu_core::json::parse_json_with_limits(text, MAP_COLOR_JSON_LIMITS, true)
            .map_err(|error| format!("not valid JSON: {error}"))?;
        let number = |key: &str| -> Result<u64, String> {
            root.get(key)
                .and_then(JsonValue::as_u64)
                .ok_or_else(|| format!("{key} is missing or not an integer"))
        };
        let format = number("format")?;
        if format != MAP_COLOR_FORMAT {
            return Err(format!("format {format} is not supported"));
        }
        if number("extractor_version")? != MAP_COLOR_EXTRACTOR_VERSION {
            return Err("extractor_version is not supported".into());
        }
        if number("palette_slots")? as usize != MAP_COLOR_PALETTE_SLOTS {
            return Err("palette_slots is not 64".into());
        }
        let generated_by = root
            .get("generated_by")
            .and_then(JsonValue::as_str)
            .ok_or("generated_by is missing")?;
        if generated_by != MAP_COLOR_GENERATOR {
            return Err(format!(
                "artifact was generated by {generated_by:?}, expected {MAP_COLOR_GENERATOR:?}"
            ));
        }
        let jar_sha1 = root
            .get("jar_sha1")
            .and_then(JsonValue::as_str)
            .ok_or("jar_sha1 is missing")?;
        if jar_sha1 != MAP_COLOR_JAR_SHA1 {
            return Err(format!(
                "artifact was derived from jar {jar_sha1}, this client reads {MAP_COLOR_JAR_SHA1}"
            ));
        }
        let material = root
            .get("material_rgb")
            .and_then(JsonValue::as_array)
            .ok_or("material_rgb is not an array")?;
        if material.len() != MAP_COLOR_PALETTE_SLOTS {
            return Err(format!("material_rgb has {} entries", material.len()));
        }
        let mut material_rgb = Vec::with_capacity(MAP_COLOR_PALETTE_SLOTS);
        for (id, entry) in material.iter().enumerate() {
            let rgb = match entry {
                JsonValue::Null => None,
                JsonValue::Number(n) => Some(*n as u32),
                _ => return Err(format!("material_rgb[{id}] is neither a number nor null")),
            };
            material_rgb.push(rgb);
        }
        if material_rgb[0] != Some(0)
            || material_rgb[..62].iter().any(Option::is_none)
            || material_rgb[62..].iter().any(Option::is_some)
        {
            return Err("material_rgb must be ids 0..61 with NONE == 0".into());
        }
        let brightness_rows = root
            .get("brightness")
            .and_then(JsonValue::as_array)
            .ok_or("brightness is not an array")?;
        if brightness_rows.len() != 4 {
            return Err("brightness must have four slots".into());
        }
        let mut brightness = [0u32; 4];
        for entry in brightness_rows {
            let slot = entry.get("slot").and_then(JsonValue::as_u64).unwrap_or(u64::MAX);
            let modifier = entry.get("modifier").and_then(JsonValue::as_u64).unwrap_or(0);
            match usize::try_from(slot).ok().filter(|s| *s < 4) {
                Some(slot) if (1..=255).contains(&modifier) => brightness[slot] = modifier as u32,
                _ => return Err(format!("brightness slot {slot} modifier {modifier}")),
            }
        }
        let state_colors = match root.get("state_colors") {
            None => Vec::new(),
            Some(value) => {
                let rows = value
                    .as_array()
                    .ok_or("state_colors is not an array")?;
                let mut out = Vec::with_capacity(rows.len());
                for (index, entry) in rows.iter().enumerate() {
                    let id = entry
                        .as_u64()
                        .ok_or_else(|| format!("state_colors[{index}] is not an integer"))?;
                    if id as usize >= MAP_COLOR_PALETTE_SLOTS {
                        return Err(format!("state_colors[{index}] = {id} out of range"));
                    }
                    out.push(id as u8);
                }
                out
            }
        };
        Ok(Self {
            material_rgb: material_rgb.into_boxed_slice(),
            brightness,
            state_colors: state_colors.into_boxed_slice(),
        })
    }

    fn state_rgb(&self, state_id: u32) -> Option<[f32; 3]> {
        let color_id = usize::from(*self.state_colors.get(state_id as usize)?);
        if color_id == 0 {
            return None;
        }
        let rgb = (*self.material_rgb.get(color_id)?)?;
        Some([
            ((rgb >> 16) & 0xff) as f32 / 255.0,
            ((rgb >> 8) & 0xff) as f32 / 255.0,
            (rgb & 0xff) as f32 / 255.0,
        ])
    }
}

/// A process-wide cache slot: either the validated facts or why they are absent.
enum MapColorSlot {
    Loaded(&'static MapColorFacts),
    Missing(String),
}

static MAP_COLOR_ACTIVE: OnceLock<MapColorSlot> = OnceLock::new();

/// Install the map-color facts from one host assets directory, or return the
/// ones already installed — the same contract `visual_facts` keeps for the
/// graphics artifact.
pub(crate) fn install_map_colors_from_assets_dir(
    assets_dir: &Path,
) -> Option<&'static MapColorFacts> {
    match install_map_colors(&[assets_dir.join(MAP_COLOR_ARTIFACT)]) {
        MapColorSlot::Loaded(facts) => Some(facts),
        MapColorSlot::Missing(_) => None,
    }
}

/// Install the map-color facts from one host assets directory for the
/// GPU-side asset-load seam — `true` when the artifact loaded. The loaded
/// facts stay crate-internal; [`map_colors_peek`] reports the slot state.
pub fn ensure_map_colors_from_assets_dir(assets_dir: &Path) -> bool {
    install_map_colors_from_assets_dir(assets_dir).is_some()
}

fn install_map_colors(extra: &[PathBuf]) -> &'static MapColorSlot {
    MAP_COLOR_ACTIVE.get_or_init(|| {
        let mut candidates: Vec<PathBuf> = extra.to_vec();
        candidates.extend(map_color_candidates());
        let mut searched: Vec<String> = Vec::new();
        for candidate in candidates {
            searched.push(candidate.display().to_string());
            if !candidate.is_file() {
                continue;
            }
            return match MapColorFacts::load(&candidate) {
                Ok(facts) => MapColorSlot::Loaded(Box::leak(Box::new(facts))),
                Err(error) => {
                    let reason = format!("{}: {error}", candidate.display());
                    eprintln!("megu-client: map colours: {reason}");
                    MapColorSlot::Missing(reason)
                }
            };
        }
        let reason = format!(
            "{MAP_COLOR_ARTIFACT} not found (searched {}); map pixels stay transparent \
             until it is generated",
            searched.join(", ")
        );
        eprintln!("megu-client: map colours: {reason}");
        MapColorSlot::Missing(reason)
    })
}

fn map_color_facts() -> Option<&'static MapColorFacts> {
    match install_map_colors(&[]) {
        MapColorSlot::Loaded(facts) => Some(facts),
        MapColorSlot::Missing(_) => None,
    }
}

/// Vanilla `BlockState.getMapColor` base sRGB `[r, g, b]` in `0.0..=1.0` for
/// protocol block state `state_id`, read directly from the pinned
/// `assets/map_colors_1211.json` (`state_colors` → `material_rgb`). Returns
/// `None` when the artifact is absent, `state_id` is out of range, or the
/// state's map color is `MapColor.NONE` (0).
pub fn state_map_color_rgb(state_id: u32) -> Option<[f32; 3]> {
    map_color_facts()?.state_rgb(state_id)
}

/// Why the map palette is unavailable, once it has been probed — the same
/// diagnostic contract [`visual_facts::unavailable_reason`] keeps for the
/// graphics artifact. `Some` means the artifact is absent or failed
/// validation, and map pixels stay transparent for that reason.
pub fn map_colors_unavailable_reason() -> Option<&'static str> {
    match MAP_COLOR_ACTIVE.get() {
        Some(MapColorSlot::Missing(reason)) => Some(reason.as_str()),
        _ => None,
    }
}

/// Peek at the map-color slot without installing — `Some(true)` loaded,
/// `Some(false)` missing, `None` not yet probed. The load-time health
/// report reads this so an early probe can never mask an artifact a later
/// [`install_map_colors_from_assets_dir`] would have found.
pub fn map_colors_peek() -> Option<bool> {
    match MAP_COLOR_ACTIVE.get() {
        Some(MapColorSlot::Loaded(_)) => Some(true),
        Some(MapColorSlot::Missing(_)) => Some(false),
        None => None,
    }
}

/// Candidate locations for the pinned artifact, mirroring
/// [`kernel_asset_dirs`]' search order plus the version-pack override the
/// launcher already honors for the kernel registry.
fn map_color_candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(dir) = std::env::var_os(crate::cli::VERSION_DIR_ENV) {
        if !dir.is_empty() {
            let dir = PathBuf::from(dir);
            paths.push(dir.join("map_colors.json"));
            paths.push(dir.join(MAP_COLOR_ARTIFACT));
        }
    }
    for dir in kernel_asset_dirs() {
        paths.push(dir.join(MAP_COLOR_ARTIFACT));
    }
    paths
}

/// Vanilla `MapItemSavedData.updateColor`: a `columns`-wide patch of packed
/// colour bytes written into the 128x128 pixel buffer at `(x, z)`. `facts`
/// carries the palette ([`map_color_facts`] in production) so the conversion and
/// its placement can be pinned without the process-wide cache.
fn write_map_pixels(
    pixels: &mut [[u8; 4]],
    x: usize,
    z: usize,
    width: usize,
    colors: &[u8],
    facts: Option<&MapColorFacts>,
) {
    for (row, row_colors) in colors.chunks_exact(width).enumerate() {
        let start = (z + row) * MAP_SIDE + x;
        for (pixel, &color) in pixels[start..start + width].iter_mut().zip(row_colors) {
            *pixel = map_pixel_with(facts, color);
        }
    }
}

/// `MapColor.getColorFromPackedId(packed)` for one map pixel: the palette
/// colour scaled by the brightness slot's modifier, `NONE`/unused ids and a
/// missing artifact all answering the observable transparent pixel.
fn map_pixel_with(facts: Option<&MapColorFacts>, packed: u8) -> [u8; 4] {
    let Some(facts) = facts else {
        return [0; 4];
    };
    let Some(&Some(rgb)) = facts.material_rgb.get(usize::from(packed >> 2)) else {
        return [0; 4];
    };
    if rgb == 0 {
        return [0; 4];
    }
    let shade = facts.brightness[usize::from(packed & 3)];
    let channel = |shift: u32| (((rgb >> shift) & 255) * shade / 255) as u8;
    [channel(16), channel(8), channel(0), 255]
}

#[derive(Clone, Debug)]
pub struct TrackedMap {
    pub scale: i8,
    pub locked: bool,
    pub pixels: Arc<[[u8; 4]]>,
    pub icons: Arc<[MapItemIcon]>,
}

#[derive(Clone, Debug)]
pub struct ScoreboardTeam {
    pub info: PlayerTeamInfo,
    pub members: BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CombatState {
    pub in_combat: bool,
    /// Elapsed client ticks while active, or the server duration after End.
    pub ticks: u32,
    /// Last causing entity from `damage_event`, not the victim ID from Kill.
    pub last_attacker_id: Option<i32>,
}

impl CombatState {
    pub fn advance_ticks(&mut self, elapsed: u32) {
        if self.in_combat {
            self.ticks = self.ticks.saturating_add(elapsed);
        }
    }
}

fn component_text(bytes: &[u8]) -> String {
    WireReader::new(bytes)
        .read_nbt()
        .map(|v| v.extract_text())
        .unwrap_or_default()
}

/// One live entity tracked from the Protocol 767 S2C entity packets
/// (`add_entity`, the `move_entity_*` family, `teleport_entity`,
/// `rotate_head`, `set_entity_motion`, `hurt_animation`, `entity_event`,
/// `set_equipment`, `remove_entities`). Only `add_entity` creates rows;
/// every other packet updates an already-tracked id or is ignored.
/// Live experience orb tracked from `add_experience_orb` (`0x02`,
/// `ClientboundAddExperienceOrbPacket`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackedExperienceOrb {
    pub eid: i32,
    pub pos: [f64; 3],
    /// 1/4096-block fixed-point mirror matching `TrackedEntity::pos_q` for
    /// relative-move accumulation (`MoveEntityPos`, `MoveEntityPosRot`).
    pub pos_q: [i64; 3],
    pub vel: [f64; 3],
    pub amount: i16,
    pub on_ground: bool,
}

#[derive(Clone, Debug)]
pub struct TrackedEntity {
    /// Server entity id.
    pub eid: i32,
    /// Spawn UUID exactly as received on `add_entity`.
    pub uuid: [u8; 16],
    /// Entity-type registry id from `add_entity`.
    pub entity_type: i32,
    /// Position in 1/4096-block fixed point — the client-side `VecDeltaCodec`
    /// accumulator. Absolute sets quantize the coordinate; relative moves add
    /// the decoded delta, so accumulation is exact integer arithmetic.
    pub pos_q: [i64; 3],
    /// Position in blocks — vanilla keeps full f64 precision here.
    pub pos: [f64; 3],
    /// Velocity in blocks/tick (`set_entity_motion`, wire i16 / 8000).
    pub vel: [f64; 3],
    /// Body yaw in degrees (`byte * 360 / 256` on the wire).
    pub yaw_deg: f32,
    /// Pitch in degrees.
    pub pitch_deg: f32,
    /// Head yaw in degrees (`rotate_head`, spawn, `*_pos_rot`, teleport).
    pub head_yaw_deg: f32,
    pub on_ground: bool,
    /// Remaining hurt-flash ticks; set to [`HURT_FLASH_TICKS`] by
    /// `hurt_animation`/`entity_event` status 2 and counted down by
    /// [`WorldState::tick_entities`].
    pub hurt_ticks: u8,
    /// Most recently received vanilla entity animation id (0 main hand,
    /// 3 off hand, 4 critical, 5 magic critical); consumers can animate it.
    pub last_animation: Option<u8>,
    /// Bitmask of equipment slot IDs seen in `set_equipment` (bits 0..=7).
    pub equipment_slots: u8,
    /// `add_entity` object data (`ClientboundAddEntityPacket.data`) —
    /// entity-type-specific spawn data. For `ItemFrame`/`GlowItemFrame` it is
    /// `Direction.get3DDataValue()` of the wall the frame hangs on
    /// (`ItemFrame.createSpawnPacket` →
    /// `new ClientboundAddEntityPacket(this, direction.get3DDataValue(), pos)`).
    pub spawn_data: i32,
    /// `AbstractHurtingProjectile.accelerationPower` synced by
    /// `set_projectile_power` (`0x7c`, fireballs / wither skulls / wind charges).
    pub projectile_acceleration: f64,
}

/// One decoded entry from `server_links` (`0x7b` play / `0x10` config),
/// preserving vanilla's `KnownLinkType` protocol id or custom component text
/// alongside the server-provided URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerLinkEntry {
    /// Built-in `ServerLinks.KnownLinkType` id when wire kind is `1`.
    pub known_type: Option<i32>,
    /// Plain text decoded from the custom text component NBT when wire kind is `0`.
    pub custom_label: Option<String>,
    /// Server-provided link URL.
    pub url: String,
}

/// One block entity tracked from chunk payloads and `block_entity_data`
/// updates, keyed by world `[x, y, z]` in [`WorldState::block_entities`].
#[derive(Clone, Debug)]
pub struct TrackedBlockEntity {
    /// Wire block-entity type id.
    pub kind: i32,
    /// Raw anonymous-NBT payload exactly as received on the wire (empty when
    /// the packet carried the absent-NBT marker).
    pub nbt_bytes: Vec<u8>,
}

/// Crack-overlay state for one block being mined, keyed by breaker entity id
/// in [`WorldState::block_destructions`].
#[derive(Clone, Copy, Debug)]
pub struct BlockBreakProgress {
    /// Block position being mined.
    pub pos: [i32; 3],
    /// Break stage `0..=9` — higher is more cracked. The overlay clears at
    /// stage `>= 10` or the wire `-1` sentinel (255 as `u8`).
    pub stage: u8,
}

/// One `level_particles` spawn request — the vanilla particle emitter
/// parameters (drained by the particle stage, capped at 256 records).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LevelParticleSpawn {
    /// Palette particle id.
    pub particle_id: i32,
    /// `true` = visible beyond the normal 32-block particle range.
    pub long_distance: bool,
    /// Spawn position.
    pub pos: [f64; 3],
    /// Per-axis spread (each `0..=` block radius).
    pub offset: [f32; 3],
    /// Particle velocity scale.
    pub max_speed: f32,
    /// Spawn count (`0` = the vanilla single directional burst).
    pub count: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrackedBossBar {
    pub name_nbt: Vec<u8>,
    pub progress: f32,
    pub color: i32,
    pub divisions: i32,
    pub flags: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackedMobEffect {
    pub amplifier: i32,
    pub duration: i32,
    pub flags: u8,
}

/// Vanilla 1.21.1 `PlayerModelPart` bitmask with all 7 skin layers enabled
/// (`cape | jacket | left_sleeve | right_sleeve | left_pants | right_pants | hat`).
pub const PLAYER_SKIN_ALL_LAYERS_MASK: u8 = 0x7F;

// Vanilla 1.21.1 `SynchedEntityData` indices (`aka$a.a` / `defineSynchedData`).
const ENTITY_META_FLAGS: u8 = 0;
const ENTITY_META_POSE: u8 = 6;
const LIVING_META_HEALTH: u8 = 9;
const AGEABLE_META_BABY: u8 = 16;

// Shared `Entity.DATA_SHARED_FLAGS_ID` (index 0) bit flags.
const ENTITY_FLAG_ON_FIRE: u8 = 0x01;
const ENTITY_FLAG_CROUCHING: u8 = 0x02;
const ENTITY_FLAG_SPRINTING: u8 = 0x08;
const ENTITY_FLAG_SWIMMING: u8 = 0x10;
const ENTITY_FLAG_INVISIBLE: u8 = 0x20;
const ENTITY_FLAG_GLOWING: u8 = 0x40;

// Player (`cmx`) synched data indices after `LivingEntity` (0..=14).
const PLAYER_META_MODE_CUSTOMISATION: u8 = 17;
const PLAYER_META_MAIN_HAND: u8 = 18;

// Mob & non-living entity synched data indices verified against 1.21.1 `defineSynchedData`.
const ITEM_ENTITY_META_STACK: u8 = 8;
const TNT_META_FUSE: u8 = 8;
const TNT_META_BLOCK_STATE: u8 = 9;
const ITEM_FRAME_META_ITEM: u8 = 8;
const ITEM_FRAME_META_ROTATION: u8 = 9;
const BOAT_META_TYPE: u8 = 11;
const CREEPER_META_STATE: u8 = 16;
const CREEPER_META_CHARGED: u8 = 17;
const WARDEN_META_ANGER: u8 = 16;
const ENDERMAN_META_CARRIED_BLOCK: u8 = 16;
const SHEEP_META_WOOL: u8 = 17;
const SHULKER_META_PEEK: u8 = 17;
const TAMABLE_META_FLAGS: u8 = 17;
const TAMABLE_FLAG_TAME: u8 = 0x04;
const MOB_META_VARIANT_17: u8 = 17;
const HORSE_META_VARIANT: u8 = 18;
const VILLAGER_META_DATA: u8 = 18;
const CAT_META_VARIANT: u8 = 19;
const PARROT_META_VARIANT: u8 = 19;
const WITHER_META_INVUL: u8 = 19;
const WOLF_META_COLLAR: u8 = 20;
const WOLF_META_VARIANT: u8 = 22;
const CAT_META_COLLAR: u8 = 22;

/// Typed view over one entity's sorted `set_entity_data` entry slice.
struct EntityMetadataView<'a>(Option<&'a [DecodedEntityMetadataEntry]>);

impl<'a> EntityMetadataView<'a> {
    fn get(&self, index: u8) -> Option<&'a crate::protocol::DecodedEntityMetadataValue> {
        self.0
            .and_then(|entries| entries.iter().find(|entry| entry.index == index))
            .map(|entry| &entry.value)
    }

    fn byte(&self, index: u8) -> Option<u8> {
        match self.get(index) {
            Some(crate::protocol::DecodedEntityMetadataValue::Byte(bits)) => Some(*bits as u8),
            _ => None,
        }
    }

    fn bool(&self, index: u8) -> Option<bool> {
        match self.get(index) {
            Some(crate::protocol::DecodedEntityMetadataValue::Bool(value)) => Some(*value),
            _ => None,
        }
    }

    fn varint(&self, index: u8) -> Option<i32> {
        match self.get(index) {
            Some(crate::protocol::DecodedEntityMetadataValue::VarInt(value)) => Some(*value),
            _ => None,
        }
    }

    fn finite_float(&self, index: u8) -> Option<f32> {
        match self.get(index) {
            Some(crate::protocol::DecodedEntityMetadataValue::Float(value))
                if value.is_finite() =>
            {
                Some(*value)
            }
            _ => None,
        }
    }

    fn block_state(&self, index: u8) -> Option<i32> {
        match self.get(index) {
            Some(crate::protocol::DecodedEntityMetadataValue::BlockState(state)) => Some(*state),
            Some(crate::protocol::DecodedEntityMetadataValue::OptionalBlockState(state)) => *state,
            _ => None,
        }
    }

    fn string(&self, index: u8) -> Option<String> {
        match self.get(index) {
            Some(crate::protocol::DecodedEntityMetadataValue::String(text)) => Some(text.clone()),
            _ => None,
        }
    }
}

/// Renderer-facing entity fields projected from Protocol 767 metadata and timers.
#[derive(Clone, Debug, PartialEq)]
pub struct EntityVisualState {
    pub on_fire: bool,
    pub crouching: bool,
    pub sprinting: bool,
    pub swimming: bool,
    pub invisible: bool,
    pub glowing: bool,
    pub is_baby: bool,
    pub health: Option<f32>,
    pub pose: Option<i32>,
    pub hurt_ticks: u8,
    pub swing_ticks: u8,
    /// `Player.DATA_PLAYER_MODE_CUSTOMISATION` (index 17, Byte): `PlayerModelPart`
    /// bitmask (default `0x7F` — all 7 skin layers visible). Only updated for
    /// `minecraft:player` entities.
    pub skin_layers_mask: u8,
    /// `Player.DATA_PLAYER_MAIN_HAND` (index 18, Byte: `0` = Left, `1` = Right).
    /// Defaults to `true` (Right) and is only updated for `minecraft:player`.
    pub main_hand_right: bool,
    pub sheep_color: Option<u8>,
    pub sheep_sheared: Option<bool>,
    pub creeper_state: Option<i32>,
    pub creeper_charged: Option<bool>,
    pub villager_data: Option<(i32, i32, i32)>,
    pub shulker_peek: Option<u8>,
    pub wither_invul_ticks: Option<i32>,
    pub warden_anger: Option<i32>,
    pub enderman_carried_block: Option<i32>,
    pub dropped_item_stack: Option<Vec<u8>>,
    /// `PrimedTnt` tracked data (`DATA_FUSE`, index 8): the fuse the
    /// renderer swells and flashes with. `None` until the server's first
    /// `set_entity_data`, exactly like vanilla's `SynchedEntityData` before
    /// the default is materialized.
    pub tnt_fuse: Option<i32>,
    /// `PrimedTnt` tracked data (`DATA_BLOCK_STATE`, index 9): the block
    /// whose model vanilla renders, default `minecraft:tnt`.
    pub tnt_block_state: Option<i32>,
    /// Mob variant id decoded from `set_entity_data`, normalized to the
    /// zero-based id vanilla's variant enum/registry assigns: the wolf/cat/
    /// frog registry ids (the wolf holder codec's wire `id + 1` is already
    /// removed) and the fox/rabbit/axolotl/parrot/boat enum ordinals. `None`
    /// for entities without a variant slot.
    pub mob_variant: Option<i32>,
    /// `Horse.DATA_ID_TYPE_VARIANT` (`chk.cc`): the packed coat/markings word
    /// — low byte is the `chr` color id, bits 8..=15 the `chm` marking id
    /// (`chk.a(chr, chm)` shifts the marking left by 8 and masks with
    /// `0xFF00`).
    pub horse_variant: Option<i32>,
    /// `DyeColor` ordinal from the wolf (`cgh.ci`) or cat (`cfh.cm`) collar
    /// metadata; both are `Int` slots holding the dye id.
    pub collar_color: Option<i32>,
    /// `TamableAnimal.DATA_FLAGS_ID` (`bul.cd`) tame bit `0x04` — set when the
    /// owner UUID lands (`bul.b(ZZ)`), read for wolf/cat/parrot.
    pub tame: Option<bool>,
    /// String-serialized mob variant, e.g. `MushroomCow.DATA_TYPE`
    /// (`cfr.cc`, `ajy.e` String serializer at index 17): the wire carries
    /// the `MushroomType` name (`"red"`/`"brown"`, `cfr.a.d`) verbatim.
    pub mob_variant_text: Option<String>,
    /// `TropicalFish.DATA_VARIANT` (`cge.d`, `ajy.b` Int serializer at index
    /// 17): the packed variant word — the low 16 bits are the `cge.b`
    /// pattern id (`shape.c | slot << 8`), bits 16..=23 the body `DyeColor`
    /// id (`cge.s`), bits 24..=31 the pattern `DyeColor` id (`cge.t`).
    pub tropical_fish_variant: Option<i32>,
    /// `ItemFrame`/`GlowItemFrame` held-stack projection — `None` for every
    /// other entity and for frames whose metadata never arrived.
    pub item_frame: Option<ItemFrameVisual>,
}

impl Default for EntityVisualState {
    fn default() -> Self {
        Self {
            on_fire: false,
            crouching: false,
            sprinting: false,
            swimming: false,
            invisible: false,
            glowing: false,
            is_baby: false,
            health: None,
            pose: None,
            hurt_ticks: 0,
            swing_ticks: 0,
            skin_layers_mask: PLAYER_SKIN_ALL_LAYERS_MASK,
            main_hand_right: true,
            sheep_color: None,
            sheep_sheared: None,
            creeper_state: None,
            creeper_charged: None,
            villager_data: None,
            shulker_peek: None,
            wither_invul_ticks: None,
            warden_anger: None,
            enderman_carried_block: None,
            dropped_item_stack: None,
            tnt_fuse: None,
            tnt_block_state: None,
            mob_variant: None,
            horse_variant: None,
            collar_color: None,
            tame: None,
            mob_variant_text: None,
            tropical_fish_variant: None,
            item_frame: None,
        }
    }
}

/// Renderer-facing projection of one tracked item frame's framed stack.
///
/// Vanilla owners: `cja.f` `DATA_ITEM` (`ajy.h` Slot serializer, metadata
/// index 8) carries the `cuq` stack whose `kq.B` (`minecraft:map_id`)
/// component `cja.a(cuq)` reads for the map branch, and `cja.g`
/// `DATA_ROTATION` (`ajy.b` Int serializer, index 9) is the 0..=7 spin
/// `glg` snaps to facings with (`F() % 4 * 2` while a map is held).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ItemFrameVisual {
    /// Registry id of the framed item; `0` is the empty stack (`cuq.l`).
    pub item_id: i32,
    /// `minecraft:map_id` component value, `None` when the stack carries no
    /// map — the `eqr` non-null check `ItemFrameRenderer` runs.
    pub map_id: Option<i32>,
    /// `DATA_ROTATION`, already reduced mod 8 like `cja.b(int)` stores it.
    pub rotation: i32,
}

/// Decoded visual state for a tracked block entity or its latest `0x55` event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockEntityVisualState {
    Chest {
        open_count: u8,
        trapped: bool,
        ender: bool,
    },
    ShulkerBox {
        open_count: u8,
        color: u8,
    },
    /// A bed. `color` is the dye of the sheet Vanilla renders the whole bed
    /// model with (`Sheets.BED_TEXTURES[color.getId()]`).
    Bed {
        color: u8,
    },
    Bell {
        ring_dir: u8,
        ringing_ticks: u16,
    },
    Sign {
        front_lines: [String; 4],
        back_lines: [String; 4],
        front_glowing: bool,
        back_glowing: bool,
    },
    Banner {
        base_color: u8,
        pattern_count: u8,
    },
    Beacon {
        level: i32,
        primary_effect: i32,
        secondary_effect: i32,
    },
    EnchantingTable {
        book_open: bool,
    },
    Campfire {
        item_count: u8,
    },
    TrialSpawner {
        ominous: bool,
        active: bool,
    },
    Vault {
        ominous: bool,
        state: u8,
    },
    Piston {
        extending: bool,
        facing: u8,
    },
    /// `TheEndPortalRenderer` family. An end portal persists no block-entity
    /// state, so its presence is the whole visual input.
    EndPortal,
    /// `TheEndGatewayRenderer` family. The cube needs no decoded state; the
    /// beam column is driven by the block entity's client-only `Age` clock
    /// and stays off until that tick state exists.
    EndGateway,
    /// `ConduitRenderer` family. `Active` is persisted NBT and is the one
    /// field that decides whether the conduit renders its activated eye.
    Conduit {
        active: bool,
    },
    Generic,
}

fn nbt_field<'a>(value: &'a NbtValue, key: &str) -> Option<&'a NbtValue> {
    match value {
        NbtValue::Compound(fields) => fields.get(key),
        _ => None,
    }
}

fn nbt_i32(value: &NbtValue, key: &str) -> Option<i32> {
    nbt_field(value, key).and_then(NbtValue::as_i32)
}

fn nbt_string<'a>(value: &'a NbtValue, key: &str) -> Option<&'a str> {
    match nbt_field(value, key)? {
        NbtValue::String(text) => Some(text),
        _ => None,
    }
}

fn nbt_bool(value: &NbtValue, key: &str) -> bool {
    nbt_i32(value, key).is_some_and(|value| value != 0)
}

fn nbt_u8(value: &NbtValue, key: &str) -> Option<u8> {
    nbt_i32(value, key).and_then(|value| u8::try_from(value).ok())
}

fn nbt_u16(value: &NbtValue, key: &str) -> Option<u16> {
    nbt_i32(value, key).and_then(|value| u16::try_from(value).ok())
}

/// Element count of an NBT list field, clamped to `u8`.
fn nbt_list_len(value: &NbtValue, key: &str) -> Option<u8> {
    match nbt_field(value, key)? {
        NbtValue::List(items) => u8::try_from(items.len()).ok(),
        _ => None,
    }
}

/// Dye color from a dyed block's base name (`minecraft:light_blue_shulker_box`
/// with `_shulker_box` → `3`). Beds and shulker boxes are the two dyed block
/// entities whose color is not in their NBT, so it comes from the block state.
/// The ordinal is `DyeColor`'s declaration order, from [`crate::visual_facts`].
fn dye_color_from_base_name(block_base_name: &str, suffix: &str) -> Option<u8> {
    dye_ordinal_from(visual_facts::active(), block_base_name, suffix)
}

/// [`dye_color_from_base_name`] over explicit facts, so a test can prove the
/// name → ordinal step reads the artifact rather than a table of its own.
fn dye_ordinal_from(
    facts: Option<&visual_facts::VisualFacts>,
    block_base_name: &str,
    suffix: &str,
) -> Option<u8> {
    let color = block_base_name.rsplit(':').next()?.strip_suffix(suffix)?;
    facts?.dye_ordinal(color)
}

/// Project one tracked block entity's decoded facts (visual kind tail, block
/// name, NBT, newest block event) into the typed visual enum.
fn block_entity_visual_from(
    id_tail: &str,
    block_base_name: &str,
    nbt: Option<&NbtValue>,
    action: Option<u8>,
    parameter: u8,
) -> BlockEntityVisualState {
    match id_tail {
        "chest" | "trapped_chest" | "ender_chest" => BlockEntityVisualState::Chest {
            open_count: match action {
                Some(1) => parameter,
                _ => nbt.and_then(|value| nbt_u8(value, "open")).unwrap_or(0),
            },
            trapped: id_tail == "trapped_chest" || block_base_name.ends_with("trapped_chest"),
            ender: id_tail == "ender_chest" || block_base_name.ends_with("ender_chest"),
        },
        _ if id_tail.ends_with("shulker_box") => BlockEntityVisualState::ShulkerBox {
            open_count: match action {
                Some(1) => parameter,
                _ => nbt
                    .and_then(|value| nbt_u8(value, "Peek").or_else(|| nbt_u8(value, "peek")))
                    .unwrap_or(0),
            },
            color: nbt
                .and_then(|value| nbt_u8(value, "Color"))
                .or_else(|| dye_color_from_base_name(block_base_name, "_shulker_box"))
                .unwrap_or(10),
        },
        "bed" => BlockEntityVisualState::Bed {
            color: dye_color_from_base_name(block_base_name, "_bed").unwrap_or(14),
        },
        "bell" => BlockEntityVisualState::Bell {
            ring_dir: parameter,
            ringing_ticks: match action {
                Some(1) => 50,
                _ => nbt.and_then(|value| nbt_u16(value, "ticks")).unwrap_or(0),
            },
        },
        "sign" | "hanging_sign" => BlockEntityVisualState::Sign {
            front_lines: nbt
                .map(|value| nbt_text_lines(value, "front_text"))
                .unwrap_or_default(),
            back_lines: nbt
                .map(|value| nbt_text_lines(value, "back_text"))
                .unwrap_or_default(),
            front_glowing: nbt
                .and_then(|value| nbt_field(value, "front_text"))
                .is_some_and(|side| nbt_bool(side, "has_glowing_text")),
            back_glowing: nbt
                .and_then(|value| nbt_field(value, "back_text"))
                .is_some_and(|side| nbt_bool(side, "has_glowing_text")),
        },
        "banner" | "wall_banner" => BlockEntityVisualState::Banner {
            base_color: nbt.and_then(|value| nbt_u8(value, "Base")).unwrap_or(0),
            pattern_count: nbt
                .and_then(|value| nbt_list_len(value, "Patterns"))
                .unwrap_or(0),
        },
        "beacon" => BlockEntityVisualState::Beacon {
            level: nbt.and_then(|value| nbt_i32(value, "Levels")).unwrap_or(0),
            primary_effect: nbt.and_then(|value| nbt_i32(value, "Primary")).unwrap_or(0),
            secondary_effect: nbt
                .and_then(|value| nbt_i32(value, "Secondary"))
                .unwrap_or(0),
        },
        "enchanting_table" => BlockEntityVisualState::EnchantingTable {
            book_open: nbt.is_some_and(|value| nbt_bool(value, "BookOpen")),
        },
        "campfire" | "soul_campfire" => BlockEntityVisualState::Campfire {
            item_count: nbt
                .and_then(|value| nbt_list_len(value, "Items"))
                .unwrap_or(0),
        },
        "trial_spawner" => BlockEntityVisualState::TrialSpawner {
            ominous: nbt.is_some_and(|value| nbt_bool(value, "ominous")),
            active: nbt.is_some_and(|value| {
                nbt_bool(value, "is_active")
                    || nbt_string(value, "state")
                        .is_some_and(|state| state.eq_ignore_ascii_case("active"))
            }),
        },
        "vault" => BlockEntityVisualState::Vault {
            ominous: nbt.is_some_and(|value| nbt_bool(value, "ominous")),
            state: nbt
                .and_then(|value| {
                    nbt_u8(value, "state").or_else(|| {
                        nbt_string(value, "state").and_then(|state| {
                            match state.to_ascii_uppercase().as_str() {
                                "INACTIVE" => Some(0),
                                "ACTIVE" => Some(1),
                                "UNLOCKING" => Some(2),
                                "EJECTING" => Some(3),
                                _ => None,
                            }
                        })
                    })
                })
                .unwrap_or(0),
        },
        _ if block_base_name.contains("piston") => BlockEntityVisualState::Piston {
            extending: action == Some(0),
            facing: parameter,
        },
        "conduit" => BlockEntityVisualState::Conduit {
            active: nbt.is_some_and(|value| nbt_bool(value, "Active")),
        },
        "end_portal" => BlockEntityVisualState::EndPortal,
        "end_gateway" => BlockEntityVisualState::EndGateway,
        _ => BlockEntityVisualState::Generic,
    }
}

fn nbt_text_lines(value: &NbtValue, key: &str) -> [String; 4] {
    let lines = nbt_field(value, key)
        .and_then(|field| nbt_field(field, "messages"))
        .and_then(|field| match field {
            NbtValue::List(lines) => Some(lines),
            _ => None,
        });
    std::array::from_fn(|index| {
        lines
            .and_then(|items| items.get(index))
            .map(NbtValue::extract_text)
            .unwrap_or_default()
    })
}

/// Protocol-767 `BlockEntityType` raw ids that carry client-only visual state
/// in this lane (bit `kind` set). Names are read from
/// `assets/block_entity_facts_1211.json`'s `types` registry array.
const VISUAL_BLOCK_ENTITY_ID_MASK: u64 = (1 << 1)
    | (1 << 2)
    | (1 << 3)
    | (1 << 7)
    | (1 << 8)
    | (1 << 10)
    | (1 << 12)
    | (1 << 14)
    | (1 << 15)
    | (1 << 19)
    | (1 << 23)
    | (1 << 24)
    | (1 << 30)
    | (1 << 32)
    | (1 << 42)
    | (1 << 43);

fn parse_block_entity_type_names(text: &str) -> Vec<&'static str> {
    let Ok(doc) = megu_core::json::parse_json(text) else {
        return Vec::new();
    };
    let Some(types) = doc
        .get("types")
        .and_then(megu_core::json::JsonValue::as_array)
    else {
        return Vec::new();
    };
    types
        .iter()
        .map(|entry| {
            let bare = entry
                .as_str()
                .map(|id| id.strip_prefix("minecraft:").unwrap_or(id))
                .unwrap_or("");
            // Intern once per process from the immutable 44-entry registry.
            Box::leak(bare.to_owned().into_boxed_str()) as &'static str
        })
        .collect()
}

fn protocol_767_block_entity_type_names() -> &'static [&'static str] {
    static TYPES: std::sync::OnceLock<Vec<&'static str>> = std::sync::OnceLock::new();
    TYPES.get_or_init(|| {
        let Some(path) = world_asset_file("block_entity_facts_1211.json") else {
            return Vec::new();
        };
        let Ok(text) = std::fs::read_to_string(path) else {
            return Vec::new();
        };
        parse_block_entity_type_names(&text)
    })
}

/// Visual block-entity types in vanilla 1.21.1 registry order, backed by
/// `assets/block_entity_facts_1211.json`'s `types` array.
fn protocol_767_visual_block_entity(kind: i32) -> Option<&'static str> {
    let idx = usize::try_from(kind).ok()?;
    if idx >= 64 || (VISUAL_BLOCK_ENTITY_ID_MASK & (1u64 << idx)) == 0 {
        return None;
    }
    let name = *protocol_767_block_entity_type_names().get(idx)?;
    (!name.is_empty()).then_some(name)
}

/// One block entity's block-state-backed visual summary.
///
/// [`BlockEntityVisualState`] answers the renderer families whose state is
/// client-only (chest open counts, shulker peek, bell ringing). This sibling
/// transports the rest of what a renderer needs: the *owning* block state's
/// `has_book`/`facing`/`part`/`rotation`/`lit` and the block entity's decoded
/// NBT (sign faces, campfire slots, banner layers, beacon levels). Every field
/// names the vanilla source it comes from, so a renderer never re-derives an
/// orientation, a text colour or a beam colour of its own.
#[derive(Clone, Debug, PartialEq)]
pub enum BlockEntityVisualSnapshot {
    /// `LecternBlock`: `HAS_BOOK` decides whether the book model renders and
    /// `FACING` is the horizontal direction the lectern faces, in
    /// `Direction.get2DDataValue()` order (`south` 0, `west` 1, `north` 2,
    /// `east` 3).
    Lectern {
        has_book: bool,
        facing: u8,
    },
    /// `CampfireBlock.FACING` (same `get2DDataValue` order), `LIT` — the flag
    /// `CampfireRenderer` draws the flame for — and the four `Items` slots it
    /// places over the fire.
    Campfire {
        facing: u8,
        lit: bool,
        /// Item ids by `Slot` (`0..=3`); `None` for an empty slot.
        items: [Option<String>; 4],
    },
    /// A sign or hanging sign: both text faces, each face's glowing flag and
    /// dye colour, and the orientation the block state carries.
    Sign {
        front_lines: [String; 4],
        back_lines: [String; 4],
        front_glowing: bool,
        back_glowing: bool,
        /// `front_text.color` — a `DyeColor` serialized name.
        front_color: String,
        /// `back_text.color`.
        back_color: String,
        /// A standing sign's `rotation` (`0..=15`), or a wall sign's `facing`
        /// (`0..=3`, `Direction.get2DDataValue()` order).
        facing_or_rotation: u8,
        /// `*_wall_sign` / `*_wall_hanging_sign`.
        wall: bool,
    },
    /// `BedBlock`: `FACING` (in `Direction.get2DDataValue()` order) orients the
    /// model, and only the head half carries the pillow the sheet texture is
    /// drawn on.
    Bed {
        facing: u8,
        is_head: bool,
    },
    /// `BannerBlock.ROTATION` (or a wall banner's `FACING`) plus the
    /// `BannerPatternLayers` layers.
    Banner {
        /// `ROTATION` (`0..=15`) for a standing banner, `facing` (in
        /// `Direction.get2DDataValue()` order) for a wall one.
        rotation: u8,
        /// `*_wall_banner`.
        wall: bool,
        /// `(pattern id, DyeColor ordinal)` in application order.
        patterns: Vec<(String, u8)>,
    },
    /// `BeaconBlockEntity.LEVELS` plus the beam the stained glass column above
    /// the beacon produces.
    Beacon {
        levels: i32,
        /// `(height in blocks, diffuse colour)` per contiguous dye run, in
        /// upward order; empty for the plain white beam.
        beam_sections: Vec<(i32, [f32; 3])>,
    },
    /// `SkullBlock`/`WallSkullBlock`: type token, wall flag, rotation/facing, and optional `note_block_sound`.
    Skull { skull_type: String, wall: bool, rotation: u8, note_block_sound: Option<String> },
}

/// Block-entity type ids the snapshot lane needs that the BER-family table does
/// not carry: a lectern registers a `BlockEntityRenderer` but keeps no
/// client-only visual state, so the shared table has no row for it.
fn protocol_767_snapshot_block_entity(kind: i32) -> Option<&'static str> {
    protocol_767_visual_block_entity(kind).or(match kind {
        29 => Some("lectern"),
        _ => None,
    })
}

/// Value of one boolean property in a canonical, property-complete state name.
fn state_flag(state_name: &str, key: &str) -> Option<bool> {
    match state_property(state_name, key)? {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// Value of one integer property in a canonical, property-complete state name.
fn state_u8(state_name: &str, key: &str) -> Option<u8> {
    state_property(state_name, key)?.parse().ok()
}

/// Horizontal `Direction` ordinal a `facing` property names, in
/// `Direction.get2DDataValue()` order: `south` 0, `west` 1, `north` 2, `east` 3.
///
/// That is the table `client-port`'s `VanillaBerFacing::from_two_d_data_value`
/// carries (`ji.e` in the pinned jar), so a renderer converts with that helper
/// instead of a match of its own. A state without the property answers `north`
/// (2), the default every horizontal directional block starts at.
fn horizontal_facing(state_name: &str, key: &str) -> u8 {
    match state_property(state_name, key) {
        Some("south") => 0,
        Some("west") => 1,
        Some("east") => 3,
        _ => 2,
    }
}

/// `Items` slots `0..=3` of a campfire, each entry naming its own `Slot`.
fn nbt_campfire_items(nbt: Option<&NbtValue>) -> [Option<String>; 4] {
    let mut items: [Option<String>; 4] = std::array::from_fn(|_| None);
    let Some(NbtValue::List(entries)) = nbt.and_then(|value| nbt_field(value, "Items")) else {
        return items;
    };
    for entry in entries {
        let (Some(slot), Some(id)) = (nbt_u8(entry, "Slot"), nbt_string(entry, "id")) else {
            continue;
        };
        if let Some(cell) = items.get_mut(usize::from(slot)) {
            *cell = Some(id.to_owned());
        }
    }
    items
}

/// `SignText.DEFAULT_TEXT_COLOR` is black, so a face with no `color` names it.
fn nbt_sign_color(nbt: Option<&NbtValue>, key: &str) -> String {
    nbt.and_then(|value| nbt_field(value, key))
        .and_then(|side| nbt_string(side, "color"))
        .unwrap_or("black")
        .to_owned()
}

/// `BannerPatternLayers`, in application order.
///
/// 1.20.5+ serializes the layers as `patterns: [{pattern, color}]` with the dye
/// as its serialized name; the pre-1.20.5 spelling was `Patterns: [{Pattern,
/// Color}]` with a `DyeColor` ordinal. Both are read; a dye name the active
/// graphics facts cannot resolve drops that layer rather than rendering dye 0.
fn nbt_banner_patterns(
    nbt: Option<&NbtValue>,
    facts: Option<&visual_facts::VisualFacts>,
) -> Vec<(String, u8)> {
    let list =
        nbt.and_then(|value| nbt_field(value, "patterns").or_else(|| nbt_field(value, "Patterns")));
    let Some(NbtValue::List(entries)) = list else {
        return Vec::new();
    };
    let mut patterns = Vec::with_capacity(entries.len());
    for entry in entries {
        let Some(pattern) = nbt_string(entry, "pattern").or_else(|| nbt_string(entry, "Pattern"))
        else {
            continue;
        };
        let color = match nbt_field(entry, "color").or_else(|| nbt_field(entry, "Color")) {
            Some(NbtValue::String(name)) => facts.and_then(|facts| facts.dye_ordinal(name)),
            Some(value) => value.as_i32().and_then(|raw| u8::try_from(raw).ok()),
            None => None,
        };
        let Some(color) = color else {
            continue;
        };
        patterns.push((pattern.to_owned(), color));
    }
    patterns
}

/// Whether `base_name` is a block the beacon beam passes without colouring.
fn beacon_beam_passes(base_name: &str) -> bool {
    matches!(
        base_name.rsplit(':').next().unwrap_or(base_name),
        "air" | "cave_air" | "void_air" | "glass"
    )
}

/// The dye a `*_stained_glass` block colours the beam with.
fn stained_glass_dye(base_name: &str) -> Option<&str> {
    base_name
        .rsplit(':')
        .next()?
        .strip_suffix("_stained_glass")
        .filter(|dye| !dye.is_empty())
}

/// `DyeColor.getTextureDiffuseColors()`: the dye's sRGB over 255 per channel —
/// the float triple `BeaconBeamSection` tints the beam quad with.
fn dye_diffuse(srgb: u32) -> [f32; 3] {
    [
        ((srgb >> 16) & 0xFF) as f32 / 255.0,
        ((srgb >> 8) & 0xFF) as f32 / 255.0,
        (srgb & 0xFF) as f32 / 255.0,
    ]
}

/// Collapse one upward walk into `(height, diffuse colour)` beam runs.
///
/// `state_at` answers the property-complete state name at one `y`, and `facts`
/// the active graphics facts the dye's sRGB comes from. A run of one dye grows
/// its own section, air and plain glass neither colour nor end the beam, and any
/// other block ends it: that is the column `BeaconRenderer` draws, not a second
/// opinion about where the beam stops.
fn beacon_beam_sections(
    origin_y: i32,
    top_y: i32,
    mut state_at: impl FnMut(i32) -> Option<String>,
    facts: Option<&visual_facts::VisualFacts>,
) -> Vec<(i32, [f32; 3])> {
    let mut sections: Vec<(i32, [f32; 3])> = Vec::new();
    let top = i64::from(top_y);
    let mut y = i64::from(origin_y) + 1;
    while y < top {
        let Ok(level) = i32::try_from(y) else {
            break;
        };
        let Some(name) = state_at(level) else {
            break;
        };
        let base = block_state_base_name(&name);
        if let Some(dye) = stained_glass_dye(base) {
            if let Some(rgb) = facts
                .and_then(|facts| facts.dye_srgb(dye))
                .map(dye_diffuse)
            {
                match sections.last_mut() {
                    Some((height, last)) if *last == rgb => *height += 1,
                    _ => sections.push((1, rgb)),
                }
            }
        } else if !beacon_beam_passes(base) {
            break;
        }
        y += 1;
    }
    sections
}

/// Project one block entity's owning state and decoded NBT into the typed
/// snapshot enum. `beam_sections` is only consulted for a beacon, so no other
/// family pays for the column walk.
fn block_entity_snapshot_from(
    id_tail: &str,
    state_name: &str,
    nbt: Option<&NbtValue>,
    facts: Option<&visual_facts::VisualFacts>,
    beam_sections: impl FnOnce() -> Vec<(i32, [f32; 3])>,
) -> Option<BlockEntityVisualSnapshot> {
    let base = block_state_base_name(state_name);
    Some(match id_tail {
        "lectern" => BlockEntityVisualSnapshot::Lectern {
            // The renderer reads `HAS_BOOK`, so the state wins; the NBT `Book`
            // is the fallback for a state table without the property.
            has_book: state_flag(state_name, "has_book")
                .unwrap_or_else(|| nbt.is_some_and(|value| nbt_field(value, "Book").is_some())),
            facing: horizontal_facing(state_name, "facing"),
        },
        "campfire" | "soul_campfire" => BlockEntityVisualSnapshot::Campfire {
            facing: horizontal_facing(state_name, "facing"),
            // `CampfireBlock.LIT` starts true, so a state table without the
            // property means a burning campfire.
            lit: state_flag(state_name, "lit").unwrap_or(true),
            items: nbt_campfire_items(nbt),
        },
        "sign" | "hanging_sign" => BlockEntityVisualSnapshot::Sign {
            front_lines: nbt
                .map(|value| nbt_text_lines(value, "front_text"))
                .unwrap_or_default(),
            back_lines: nbt
                .map(|value| nbt_text_lines(value, "back_text"))
                .unwrap_or_default(),
            front_glowing: nbt
                .and_then(|value| nbt_field(value, "front_text"))
                .is_some_and(|side| nbt_bool(side, "has_glowing_text")),
            back_glowing: nbt
                .and_then(|value| nbt_field(value, "back_text"))
                .is_some_and(|side| nbt_bool(side, "has_glowing_text")),
            front_color: nbt_sign_color(nbt, "front_text"),
            back_color: nbt_sign_color(nbt, "back_text"),
            facing_or_rotation: if base.ends_with("_wall_sign")
                || base.ends_with("_wall_hanging_sign")
            {
                horizontal_facing(state_name, "facing")
            } else {
                state_u8(state_name, "rotation").unwrap_or(0)
            },
            wall: base.ends_with("_wall_sign") || base.ends_with("_wall_hanging_sign"),
        },
        "bed" => BlockEntityVisualSnapshot::Bed {
            facing: horizontal_facing(state_name, "facing"),
            is_head: matches!(state_property(state_name, "part"), Some("head")),
        },
        "banner" => BlockEntityVisualSnapshot::Banner {
            rotation: state_u8(state_name, "rotation")
                .unwrap_or_else(|| horizontal_facing(state_name, "facing")),
            wall: base.ends_with("_wall_banner"),
            patterns: nbt_banner_patterns(nbt, facts),
        },
        "beacon" => BlockEntityVisualSnapshot::Beacon {
            levels: nbt.and_then(|value| nbt_i32(value, "Levels")).unwrap_or(0),
            beam_sections: beam_sections(),
        },
        "skull" => {
            let wall = base.ends_with("_wall_skull") || base.ends_with("_wall_head");
            let bare = base.rsplit(':').next().unwrap_or(base);
            let skull_type = ["_wall_skull", "_wall_head", "_skull", "_head"].iter().copied().find_map(|suffix| bare.strip_suffix(suffix)).unwrap_or(bare).to_owned();
            let note_block_sound = nbt.and_then(|v| nbt_string(v, "note_block_sound")).filter(|s| !s.is_empty()).map(str::to_owned);
            BlockEntityVisualSnapshot::Skull { skull_type, wall, rotation: if wall { horizontal_facing(state_name, "facing") } else { state_u8(state_name, "rotation").unwrap_or(0) }, note_block_sound }
        }
        _ => return None,
    })
}

/// `EntityType.getKey()` for a protocol-767 entity-type registry id, through one
/// process-wide table. `None` for an id the pinned table does not know.
pub fn protocol_767_entity_name(entity_type: i32) -> Option<&'static str> {
    static TABLE: OnceLock<megu_proto::ProtocolTable> = OnceLock::new();
    TABLE
        .get_or_init(megu_proto::ProtocolTable::v767_builtin)
        .registry_name("minecraft:entity_type", u32::try_from(entity_type).ok()?)
}

/// `minecraft:entity_type` registry entry names the server sent in the
/// configuration-phase `registry_data`, positional exactly as the play-phase
/// `add_entity` `entity_type` VarInt indexes them. `protocol_767_entity_name`
/// answers the pinned builtin ids; this table names the entries it does not
/// know — modded registry rows — so rig classification resolves real names
/// instead of `modded:unresolved`. Replaced wholesale on every `entity_type`
/// registry packet, the same replace-on-arrival contract
/// `dimension_types_by_id` keeps. Names are interned at install so the
/// per-frame draw-path lookup stays allocation-free.
static ENTITY_TYPE_REGISTRY_NAMES: RwLock<Vec<&'static str>> = RwLock::new(Vec::new());

fn entity_type_registry_slot() -> std::sync::RwLockWriteGuard<'static, Vec<&'static str>> {
    ENTITY_TYPE_REGISTRY_NAMES
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Install the `minecraft:entity_type` registry names from one
/// `registry_data` packet. Called by the configuration-phase parser; tests
/// install fixtures directly. An empty vector clears the table. Each name is
/// leaked once per install — registry sizes are bounded and installs happen
/// once per connection, so the interning cost is noise.
pub fn install_entity_type_registry_names(names: Vec<String>) {
    *entity_type_registry_slot() = names
        .into_iter()
        .map(|name| &*Box::leak(name.into_boxed_str()))
        .collect();
}

/// Registry name for a play-phase entity-type id: the server-sent registry
/// entry when the configuration phase captured one, else the pinned builtin
/// table. `None` for an id neither source knows.
pub fn entity_type_registry_name(entity_type: i32) -> Option<&'static str> {
    let index = usize::try_from(entity_type).ok()?;
    ENTITY_TYPE_REGISTRY_NAMES
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(index)
        .copied()
        .or_else(|| protocol_767_entity_name(entity_type))
}

/// Decode one item frame's `DATA_ITEM` slot value plus `DATA_ROTATION`
/// into the renderer-facing [`ItemFrameVisual`].
///
/// The slot wire is the same `Slot` payload `decode_item_stack_components`
/// walks for container packets; the `minecraft:map_id` component id comes
/// from the pinned component registry (`megu_proto::component_id_by_name`)
/// and its payload is the varint map id `src/map_data.rs` writes.
fn item_frame_visual(
    item: Option<&crate::protocol::DecodedEntityMetadataValue>,
    rotation: Option<i32>,
) -> ItemFrameVisual {
    let mut visual = ItemFrameVisual {
        rotation: rotation.unwrap_or(0).rem_euclid(8),
        ..ItemFrameVisual::default()
    };
    let Some(crate::protocol::DecodedEntityMetadataValue::ItemStack(wire)) = item else {
        return visual;
    };
    let Ok((stack, _)) = crate::protocol::decode_item_stack_components(wire) else {
        return visual;
    };
    visual.item_id = stack.item_id;
    let Some(map_id_type) = megu_proto::component_id_by_name("minecraft:map_id") else {
        return visual;
    };
    visual.map_id = stack
        .added
        .iter()
        .find(|patch| patch.type_id == map_id_type as i32)
        .and_then(|patch| {
            let mut reader = WireReader::new(&patch.data);
            reader.read_varint().ok()
        });
    visual
}

/// Vanilla entity types with a baby variant; metadata index 16 is the baby
/// flag for exactly these types, never for the rest of the registry.
const BABY_ENTITY_TYPES: &[&str] = &[
    "minecraft:armadillo",
    "minecraft:axolotl",
    "minecraft:camel",
    "minecraft:cat",
    "minecraft:chicken",
    "minecraft:cow",
    "minecraft:donkey",
    "minecraft:fox",
    "minecraft:frog",
    "minecraft:goat",
    "minecraft:hoglin",
    "minecraft:horse",
    "minecraft:llama",
    "minecraft:mooshroom",
    "minecraft:mule",
    "minecraft:ocelot",
    "minecraft:panda",
    "minecraft:pig",
    "minecraft:polar_bear",
    "minecraft:rabbit",
    "minecraft:sheep",
    "minecraft:sniffer",
    "minecraft:strider",
    "minecraft:tadpole",
    "minecraft:trader_llama",
    "minecraft:turtle",
    "minecraft:villager",
    "minecraft:wandering_trader",
    "minecraft:wolf",
    "minecraft:zoglin",
    "minecraft:zombie",
    "minecraft:zombie_horse",
    "minecraft:zombie_villager",
];

#[derive(Clone, Debug)]
pub struct MerchantPanelState {
    pub offers: Vec<crate::protocol::MerchantOfferEntry>,
    pub villager_level: i32,
    pub villager_xp: i32,
    pub show_progress: bool,
    pub can_restock: bool,
}

/// Live world-border state assembled from the six vanilla border packets.
/// Diameters are full widths in blocks; lerp is stepped once per simulated
/// client tick, matching the server's real-time millisecond duration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldBorderState {
    pub center_x: f64,
    pub center_z: f64,
    pub current_diameter: f64,
    pub target_diameter: f64,
    /// Remaining lerp time in client ticks (`lerp_ms / 50`, rounded up).
    pub lerp_ticks_remaining: u32,
    /// Total lerp duration in client ticks; zero means static.
    pub lerp_ticks_total: u32,
    /// Absolute portal boundary (`initialize_border` only).
    pub portal_boundary: i32,
    pub warning_blocks: i32,
    pub warning_time: i32,
}

impl Default for WorldBorderState {
    fn default() -> Self {
        Self {
            center_x: 0.0,
            center_z: 0.0,
            current_diameter: 60_000_000.0,
            target_diameter: 60_000_000.0,
            lerp_ticks_remaining: 0,
            lerp_ticks_total: 0,
            portal_boundary: 29_999_984,
            warning_blocks: 5,
            warning_time: 15,
        }
    }
}

impl WorldBorderState {
    fn begin_lerp(&mut self, old_diameter: f64, new_diameter: f64, lerp_ms: i64) {
        self.current_diameter = old_diameter.max(0.0);
        self.target_diameter = new_diameter.max(0.0);
        if lerp_ms > 0 && self.current_diameter != self.target_diameter {
            let ticks =
                u32::try_from(lerp_ms.saturating_add(49).div_euclid(50)).unwrap_or(u32::MAX);
            self.lerp_ticks_total = ticks;
            self.lerp_ticks_remaining = ticks;
        } else {
            self.current_diameter = self.target_diameter;
            self.lerp_ticks_total = 0;
            self.lerp_ticks_remaining = 0;
        }
    }

    /// Advance the border diameter by one client tick.
    pub fn tick(&mut self) {
        if self.lerp_ticks_remaining == 0 {
            return;
        }
        if self.lerp_ticks_remaining <= 1 {
            self.lerp_ticks_remaining = 0;
            self.current_diameter = self.target_diameter;
            return;
        }
        let step =
            (self.target_diameter - self.current_diameter) / f64::from(self.lerp_ticks_remaining);
        self.current_diameter += step;
        self.lerp_ticks_remaining -= 1;
    }

    /// Positive horizontal distance to the nearest border wall, negative inside.
    /// Outside the square this becomes negative by the penetration depth.
    pub fn horizontal_distance(&self, x: f64, z: f64) -> f64 {
        let half = (self.current_diameter * 0.5).max(0.0);
        half - (x - self.center_x).abs().max((z - self.center_z).abs())
    }

    /// `(signed distance, warning intensity)` for the HUD edge treatment.
    pub fn warning_at(&self, x: f64, z: f64) -> (f32, f32) {
        let distance = self.horizontal_distance(x, z) as f32;
        let warning = self.warning_blocks.max(0) as f32;
        let intensity = if distance < 0.0 {
            1.0
        } else if warning > 0.0 && distance < warning {
            (1.0 - distance / warning).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (distance, intensity)
    }
}

pub struct WorldState {
    pub dimension: DimensionMeta,
    pub blocks: BlockTable,
    /// Pinned Vanilla 1.21.1 block registry (luminance, opacity, fluid and
    /// occlusion facts) when `assets/block_states_1211.json` +
    /// `assets/blocks_1211.json` were available, or the `--version-dir` pack
    /// opened via `Registry::from_version_dir`; `None` in fallback mode.
    pub registry: Option<Registry>,
    /// Number of global block-state ids the active registry declares
    /// (`Registry::state_count()` or pinned `STATE_COUNT`); bounds the
    /// `PalettedSection` global palette and every incoming state id.
    pub state_count: usize,
    /// Incremental light engine fed by local block edits; only present when
    /// the registry loaded and the dimension fits the engine window.
    light_engine: Option<LightEngine>,
    /// Reusable chunk light-fact scratch buffer for [`Self::load_light_chunk`].
    light_chunk_scratch: Vec<LightFact>,
    /// Set by [`Self::respawn`] when the `0x47` spawn info named a different
    /// dimension — Vanilla `handleRespawn` computes
    /// `flag = packet.dimension() != level.dimension()` and rebuilds the
    /// level (and calls `levelRenderer.allChanged()`) only then. Consumers
    /// read it through [`Self::take_respawn_changed_dimension`].
    respawn_changed_dimension: bool,
    /// Columns whose block facts were already re-fed into `light_engine`
    /// after a light packet exposed a disagreement. One repair per column
    /// per dimension is enough — every later facts change reaches the engine
    /// through its own edit path — and it keeps a column whose derivation can
    /// never match the server (a border column lit from chunks outside the
    /// engine window) from re-lighting the whole loaded window per packet.
    /// Cleared per column on [`Self::unload_chunk`] so a reloaded column can
    /// be repaired again.
    light_engine_ingested: BTreeSet<(i32, i32)>,
    /// Tick-local, last-write-wins coalescer (`occlusion_table`) for the
    /// light edits block changes queue: a `SectionBlocksUpdate` batch
    /// drains as one `apply_edits_multi_word` call per touched chunk
    /// instead of one engine call per edit.
    light_queue: CoalescedLightQueue,
    pub columns: CoordMap<(i32, i32), ChunkColumn>,
    pub mesh_cache: MeshCache,
    /// Sparse full-resolution block states that cannot survive the kernel
    /// palette's 15-bit direct encoding, keyed by section then cell index.
    /// Mod dynamic ids are u32 and start at `STATE_COUNT`; keeping the ones
    /// that exceed the kernel palette's direct encoding in this side table
    /// prevents silent truncation while `StoredSection` retains its stable
    /// public field layout for test helpers across the workspace.
    section_dynamic_states: CoordMap<SectionCoord, BTreeMap<usize, u32>>,
    /// Official vanilla block-model catalog attached for exact shaped-block
    /// terrain meshing. `None` keeps the legacy greedy fast path untouched.
    block_model_catalog: Option<Arc<VanillaBlockModelCatalog>>,
    /// Lazy state-id baker for the synchronous meshing path. World meshing is
    /// single-threaded, so the cache lives directly in `WorldState`.
    block_model_cache: Option<BakedBlockStateCache>,
    /// Bumped on every [`Self::set_block_model_catalog`] so the mesh cache's
    /// baked content-hash key invalidates whenever the catalog, state names
    /// or sprite lookup change.
    baked_catalog_epoch: u64,
    /// Floating-point official baked terrain sidecar keyed by section. Legacy
    /// packed terrain cannot represent fractional positions/UVs, so consumers
    /// use this stream for the shaped replacement geometry. `Arc`-shared with
    /// the mesh cache's dedupe payload so identical-content rebuilds never
    /// deep-copy the sidecar.
    baked_terrain: CoordMap<SectionCoord, Arc<Vec<BakedTerrainFace>>>,
    /// Shaped non-cube terrain quads whose fractional coordinates/extents
    /// cannot be encoded by the integer-grid `PackedVertex` C ABI.
    unpacked_terrain: CoordMap<SectionCoord, Vec<Quad>>,
    /// Reusable direction-bucket regrouping buffer for
    /// [`Self::derive_section_artifacts`]: the grouped quad list is otherwise
    /// allocated and freed on every section rebuild.
    mesh_group_scratch: Vec<Quad>,
    /// Packed 16-byte terrain vertices per section, hashed through the shared
    /// deterministic coordinate hasher like the other per-section artifacts.
    packed_meshes: CoordMap<SectionCoord, Vec<PackedVertex>>,
    packed_mesh_digests: CoordMap<SectionCoord, u64>,
    /// Monotonic per-section mesh-content revision, bumped on every mesh
    /// rebuild or translucent re-sort so `client-gpu` detects changes with
    /// one `u64` compare instead of byte-comparing `Vec<PackedVertex>`
    /// slices. Entries are removed on chunk unload/evict and survive
    /// [`WorldState::release_uploaded_section_cpu_copies`] so unchanged
    /// frames keep matching the VRAM-resident copy.
    section_mesh_revisions: CoordMap<SectionCoord, u64>,
    /// Source of [`section_mesh_revisions`] values. Starts at 1 so `0`
    /// stays a usable "never uploaded" sentinel for consumers, and never
    /// resets — a later section cannot inherit a stale predecessor's
    /// revision across dimension resets.
    next_mesh_revision: u64,
    translucent_orders: CoordMap<SectionCoord, Vec<u32>>,
    /// Per-released-section map from a kept translucent quad's position key
    /// to its index in the grouped (packed) order the GPU uploaded. Lets a
    /// camera-driven re-sort of a released section re-derive a valid
    /// `translucent_order` over the VRAM-resident mesh without the deleted
    /// full CPU copy.
    released_translucent_slots: CoordMap<SectionCoord, megu_core::hash::FastHashMap<TranslucentSlotKey, u32>>,
    quad_counts: CoordMap<SectionCoord, usize>,
    /// Per-section 6x6 face-to-face visibility graph (including uniform-air
    /// sections) plus the renderable flag fed to `GraphCuller`.
    visibility: CoordMap<SectionCoord, SectionVisibility>,
    /// Bumped on every `visibility` insert/remove — the lazy-cave-meshing
    /// wanted-set recompute trigger, so a block edit that opens a sealed
    /// cave re-admits its sections without polling the whole map.
    visibility_revision: u64,
    /// Per-section direction-bucket ranges over the grouped packed mesh.
    direction_buckets: CoordMap<SectionCoord, DirectionBuckets>,
    /// Shared 8x4x8-section arena producing batched multi-draw submissions.
    render_regions: RenderRegions,
    pub chunks_decoded: u64,
    pub chunks_unloaded: u64,
    pub light_updates: u64,
    /// Columns re-fed into the local `LightEngine` because a `0x2A` light
    /// packet left its derivation disagreeing with the server's arrays.
    pub light_engine_ingests: u64,
    pub block_updates: u64,
    /// Block cells relit by the local `LightEngine` after 0x09/0x49 edits.
    pub local_light_edits: u64,
    pub metrics: MeshMetrics,
    /// Skeletal animation models and live entity controllers.
    pub animations: WorldAnimationHost,
    /// Live entities tracked from S2C entity packets, bounded by
    /// [`MAX_TRACKED_ENTITIES`].
    pub entities: BTreeMap<i32, TrackedEntity>,
    /// Live experience orbs tracked from `add_experience_orb` (`0x02`), bounded
    /// by [`MAX_TRACKED_ENTITIES`].
    pub experience_orbs: BTreeMap<i32, TrackedExperienceOrb>,
    pub local_player_entity_id: Option<i32>,
    pub camera_entity_id: Option<i32>,
    pub combat: CombatState,
    pub tab_header: String,
    pub tab_footer: String,
    pub maps: BTreeMap<i32, TrackedMap>,
    map_recency: VecDeque<i32>,
    pub teams: BTreeMap<String, ScoreboardTeam>,
    member_teams: BTreeMap<String, String>,
    /// Last decoded metadata values by entity and metadata index.
    pub entity_metadata: BTreeMap<i32, Vec<DecodedEntityMetadataEntry>>,
    /// Raw item-slot payloads keyed by (entity id, vanilla equipment slot).
    pub entity_equipment: BTreeMap<(i32, u8), Vec<u8>>,
    /// Current entity pose value from the shared metadata pose field.
    pub entity_poses: BTreeMap<i32, i32>,
    /// Remaining swing/animation ticks by entity id.
    pub entity_animation_ticks: BTreeMap<i32, u8>,
    pub entity_fx_anim: BTreeMap<i32, crate::vanilla_fx_facts::EntityFxAnim>,
    /// Active potion effects keyed by (entity id, registry effect id).
    pub mob_effects: BTreeMap<(i32, i32), TrackedMobEffect>,
    /// Last server-synced attributes per tracked entity.
    pub entity_attributes: BTreeMap<i32, Vec<WireAttribute>>,
    /// Vehicle-to-passenger relationships from `set_passengers`.
    pub passengers: BTreeMap<i32, Vec<i32>>,
    /// Leash/entity attachment target by source entity id.
    pub entity_links: BTreeMap<i32, i32>,
    /// Recent block events retained for a future block-event renderer.
    pub block_events: VecDeque<([i32; 3], u8, u8, i32)>,
    /// Recent `level_event` records `(event, pos, data, global)` — the vanilla
    /// effect channel (block-break particles 2001, sounds, ...) kept
    /// bounded for the effect renderer like [`Self::block_events`].
    pub level_events: VecDeque<(i32, [i32; 3], i32, bool)>,
    /// Sounds the vanilla `LevelRenderer` cases for those `level_event`s start,
    /// resolved through `assets/level_event_sounds_1211.json` and drained by the
    /// session's audio runtime. The visual queue above stays the effect
    /// channel; this one carries only what a mixer plays.
    pub level_event_sound_cues: VecDeque<crate::level_event_sounds::LevelEventSoundCue>,
    /// Recent `level_particles` spawn records kept bounded the
    /// same way; the particle stage drains them when it lands.
    pub level_particles: VecDeque<LevelParticleSpawn>,
    /// Parsed particle options aligned with the arrival order in
    /// `level_particles`; unknown options preserve their original bytes.
    pub level_particle_options: VecDeque<(i32, DecodedParticleOptions)>,
    /// Recent item pickup animations retained for a future entity animation system.
    pub item_pickups: VecDeque<(i32, i32, i32)>,
    /// Block entities retained from chunk payloads and `block_entity_data`
    /// updates, keyed by world `[x, y, z]`, bounded by
    /// [`MAX_TRACKED_BLOCK_ENTITIES`].
    pub block_entities: BTreeMap<[i32; 3], TrackedBlockEntity>,
    /// Parsed anonymous NBT for block entities, including sign sides, item
    /// lists, workstation properties, and trial-spawner/vault state.
    pub block_entity_visual_nbt: BTreeMap<[i32; 3], NbtValue>,
    /// Boss-bar rows keyed by server UUID.
    pub boss_bars: BTreeMap<[u8; 16], TrackedBossBar>,
    /// Workstation/container property values keyed by (window, property).
    pub container_properties: BTreeMap<(u8, i16), i16>,
    /// Merchant UI state keyed by container window id.
    pub merchant_panels: BTreeMap<u8, MerchantPanelState>,
    /// World age in game ticks (`set_time`).
    pub world_age: i64,
    /// Time of day in game ticks (`set_time`); consumers reduce mod 24000.
    pub time_of_day: i64,
    /// Rain level `0.0..=1.0` driven by weather `game_event`s.
    pub rain_level: f32,
    /// Thunder level `0.0..=1.0` driven by weather `game_event`s.
    pub thunder_level: f32,
    /// Whether the server reports rain right now: `START_RAINING` (1) sets
    /// it, `STOP_RAINING` (2) clears it. Vanilla keeps this flag beside the
    /// level, because the level itself ramps through
    /// `RAIN_LEVEL_CHANGE` (7) instead of following the flag.
    pub is_raining: bool,
    /// Current game mode from the game-state-change event, when received.
    pub game_mode: Option<u8>,
    /// Live server world border (`initialize_border` + the five update packets).
    pub world_border: WorldBorderState,
    /// Default spawn position and compass angle from `set_default_spawn_position`.
    pub default_spawn_position: Option<([i32; 3], f32)>,
    /// `(difficulty, locked)` mirrored from `change_difficulty`.
    pub difficulty: Option<(u8, bool)>,
    /// Server tick manager state (`ticking_state`).
    pub server_tick_rate: f32,
    pub server_ticks_frozen: bool,
    /// Most recent frozen-tick step grant (`ticking_step`).
    pub server_tick_steps: i32,
    /// Player statistics keyed by `(category, statistic)` protocol ids.
    pub statistics: BTreeMap<(i32, i32), i32>,
    /// Server MOTD text decoded from the server-data component payload.
    pub server_motd: Option<String>,
    /// Server favicon bytes from `server_data`, when provided.
    pub server_icon: Option<Vec<u8>>,
    /// Whether the connected server advertises secure-chat enforcement.
    /// Protocol 767 does not carry this bit on `server_data`; it stays `None` there.
    pub server_enforces_secure_chat: Option<bool>,
    /// Chunk batch lifecycle counters used by live timing telemetry.
    pub chunk_batch_active: bool,
    pub chunk_batches_started: u64,
    pub chunk_batches_finished: u64,
    pub last_chunk_batch_size: u64,
    /// Block-break crack overlays keyed by breaker entity id, bounded by
    /// [`MAX_BLOCK_DESTRUCTIONS`].
    pub block_destructions: BTreeMap<i32, BlockBreakProgress>,
    /// Server-advertised chunk view radius (`set_chunk_cache_radius`), clamped
    /// to vanilla's `2..=32` chunk range.
    pub server_chunk_cache_radius: Option<u8>,
    /// Server-advertised simulation distance (`set_simulation_distance`),
    /// clamped to vanilla's `2..=32` chunk range.
    pub server_simulation_distance: Option<u8>,
    /// Server-supplied crash/bug report key-value pairs (`custom_report_details`,
    /// capped at 32 entries).
    pub custom_report_details: Vec<(String, String)>,
    /// Server-supplied link entries (`server_links`, capped at 64 entries).
    pub server_links: Vec<ServerLinkEntry>,
    /// Decoded NBT replies from `tag_query` (`(transaction_id, decoded_nbt)`),
    /// bounded to the most recent 16 responses.
    pub tag_query_responses: VecDeque<(i32, Option<NbtValue>)>,
    /// Whether an atomic `bundle_delimiter` (`0x00`) packet group is open.
    pub in_bundle: bool,
    /// Completed atomic packet bundles (`bundle_delimiter` open/close pairs).
    pub bundle_count: u64,
    /// Server-initiated Play -> Configuration transitions (`start_configuration`).
    pub reconfiguration_count: u64,
    /// Active registry tags published by `update_tags` (`0x78`), keyed by
    /// registry id -> tag id -> member registry ids.
    pub tags: BTreeMap<String, BTreeMap<String, Vec<i32>>>,
}

/// Candidate directories holding the pinned `assets/` pair, mirroring
/// `BlockTable::load`'s search order.
fn kernel_asset_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![PathBuf::from("assets"), PathBuf::from("../assets")];
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(6) {
            dirs.push(ancestor.join("assets"));
        }
    }
    dirs
}

fn try_open_registry(states: &Path, blocks: &Path) -> Option<Registry> {
    let states_json = std::fs::read(states).ok()?;
    let blocks_json = std::fs::read(blocks).ok()?;
    Registry::open_json(&states_json, &blocks_json).ok()
}

/// Load the kernel `Registry` from the asset pair that supplied the block
/// table. Returns `None` (clean fallback) when either file is absent or the
/// pair fails validation.
fn load_kernel_registry(states_path: Option<&Path>) -> Option<Registry> {
    if let Some(states) = states_path {
        if let Some(dir) = states.parent() {
            if let Some(registry) = try_open_registry(states, &dir.join("blocks_1211.json")) {
                return Some(registry);
            }
        }
    }
    for dir in kernel_asset_dirs() {
        if let Some(registry) = try_open_registry(
            &dir.join("block_states_1211.json"),
            &dir.join("blocks_1211.json"),
        ) {
            return Some(registry);
        }
    }
    None
}

/// Cap on [`WorldState::light_engine_ingested`]: past this many repaired
/// columns the set is dropped, which at worst allows one extra re-feed.
const MAX_LIGHT_ENGINE_INGESTED: usize = 4096;

fn light_engine_for(dimension: &DimensionMeta, enabled: bool) -> Option<LightEngine> {
    if !enabled {
        return None;
    }
    let height = u32::try_from(dimension.height).ok()?;
    // Windows of <=62 payload sections keep the standard u64-mask engine;
    // taller custom dimensions (up to 128 sections, e.g. min_y=-512 with
    // height=1536) need the multi-word engine so changed-section bits past
    // 63 stay representable.
    if height / 16 <= 62 {
        LightEngine::new(dimension.min_y, height, dimension.has_skylight).ok()
    } else {
        LightEngine::new_tall(dimension.min_y, height, dimension.has_skylight).ok()
    }
}

impl WorldState {
    pub fn install_dynamic_mod_registry_states(&mut self, states: &[(u32, String, u8)]) -> usize {
        let accepted = self.blocks.install_dynamic_mod_states(states);
        if accepted != 0 { self.refresh_dynamic_mod_sections(); }
        accepted
    }

    /// Install MRS1 v3 dynamic mod states with full visual/occlusion/tint facts.
    pub fn install_dynamic_mod_registry_states_v3(&mut self, states: &[(u32, String, u8, u8, u8, u8)]) -> usize {
        let accepted = self.blocks.install_dynamic_mod_states_v3(states);
        if accepted != 0 { self.refresh_dynamic_mod_sections(); }
        accepted
    }

    fn refresh_dynamic_mod_sections(&mut self) {
        self.state_count = self.state_count.max(self.blocks.state_count());
        if self.light_engine.is_none() {
            self.light_engine = light_engine_for(&self.dimension, true);
        }

        let min_sy = self.dimension.min_section_y();
        let affected: Vec<SectionCoord> = self.section_dynamic_states.iter()
            .filter(|(_, overlay)| !overlay.is_empty()).map(|(&c, _)| c).collect();
        for coord in affected {
            let Some(section) = self.columns.get(&(coord.0, coord.2))
                .and_then(|c| c.sections.get((coord.1 - min_sy) as usize)) else { continue; };
            let mesh_sec = section.to_compressed_mesh_section(
                &self.blocks, self.dynamic_overlay(coord), &self.biome_tint_ring(coord),
            );
            self.set_section_visibility(coord, face_visibility_of(&mesh_sec.blocks), true);
            self.mesh_cache.insert_compressed(coord, mesh_sec);
        }
        for (cx, cz) in self.columns.keys().copied().collect::<Vec<_>>() {
            self.load_light_chunk(cx, cz);
        }
    }

    /// Apply live biome-registry climate updates and invalidate every loaded
    /// section whose biome cells reference one of the updated biome ids.
    /// Current biome blend radius (`0..=7`, matching vanilla `Options.biomeBlendRadius`).
    pub fn biome_blend_radius(&self) -> u8 {
        self.blocks.biome_blend_radius()
    }

    /// Update vanilla `Options.biomeBlendRadius` (`0..=7`, where `0` is an
    /// instant 1-block lookup and `1..=7` blends a `(2r+1)²` box). Re-dirties
    /// loaded non-air sections only when the clamped radius actually changes.
    pub fn set_biome_blend_radius(&mut self, radius: u8) -> bool {
        let clamped = radius.min(MAX_BIOME_BLEND_RADIUS as u8);
        if self.blocks.biome_blend_radius() == clamped {
            return false;
        }
        self.blocks.set_biome_blend_radius(clamped);
        let min_sy = self.dimension.min_section_y();
        let mut affected = Vec::new();
        for (&(cx, cz), column) in &self.columns {
            for (index, section) in column.sections.iter().enumerate() {
                if section.has_non_air {
                    affected.push(SectionCoord(cx, min_sy + index as i32, cz));
                }
            }
        }
        for coord in affected {
            let Some(column) = self.columns.get(&(coord.0, coord.2)) else {
                continue;
            };
            let Some(section) = column.sections.get((coord.1 - min_sy) as usize) else {
                continue;
            };
            let ring = self.biome_tint_ring(coord);
            let mesh_sec = section.to_compressed_mesh_section(
                &self.blocks,
                self.dynamic_overlay(coord),
                &ring,
            );
            self.mesh_cache.insert_compressed(coord, mesh_sec);
            self.mesh_cache.mark_dirty(coord);
        }
        true
    }

    pub fn fancy_leaves(&self) -> bool { self.blocks.fancy_leaves() }

    /// Toggle Fast vs Fancy leaves and re-dirty every loaded non-air section.
    pub fn set_fancy_leaves(&mut self, fancy: bool) -> bool {
        if !self.blocks.set_fancy_leaves(fancy) { return false; }
        let min_sy = self.dimension.min_section_y();
        let affected: Vec<SectionCoord> = self.columns.iter().flat_map(|(&(cx, cz), column)| {
            column.sections.iter().enumerate()
                .filter(|(_, s)| s.has_non_air)
                .map(move |(index, _)| SectionCoord(cx, min_sy + index as i32, cz))
        }).collect();
        for coord in affected { self.mesh_cache.mark_dirty(coord); }
        true
    }

    /// Future chunk inserts use the updated resolver automatically.
    pub fn update_biome_climates_from_registry(&mut self, entries: &[BiomeClimateEntry]) -> usize {
        let accepted = self.blocks.update_biome_climates_from_registry(entries);
        if accepted == 0 {
            return 0;
        }
        let ids: BTreeSet<u32> = entries
            .iter()
            .filter(|entry| entry.temperature.is_finite() && entry.downfall.is_finite())
            .map(|entry| entry.biome_id)
            .collect();
        let min_sy = self.dimension.min_section_y();
        let mut affected = Vec::new();
        for (&(cx, cz), column) in &self.columns {
            for (index, section) in column.sections.iter().enumerate() {
                if section.biomes.iter().any(|biome| ids.contains(biome)) {
                    affected.push(SectionCoord(cx, min_sy + index as i32, cz));
                }
            }
        }
        for coord in affected {
            let Some(column) = self.columns.get(&(coord.0, coord.2)) else {
                continue;
            };
            let Some(section) = column.sections.get((coord.1 - min_sy) as usize) else {
                continue;
            };
            if section.has_non_air {
                let mesh_sec = section.to_compressed_mesh_section(
                    &self.blocks,
                    self.dynamic_overlay(coord),
                    &self.biome_tint_ring(coord),
                );
                self.mesh_cache.insert_compressed(coord, mesh_sec);
                self.mesh_cache.mark_dirty(coord);
            }
        }
        accepted
    }

    /// Lighting facts for a state in either the vanilla kernel registry or
    /// the sparse dynamic mod-state registry.
    fn light_fact_for_state(&self, state_id: u32) -> Option<LightFact> {
        if let Some(fact) = self.blocks.dynamic_light_fact(state_id) {
            return Some(fact);
        }
        self.registry
            .as_ref()
            .and_then(|registry| registry.facts(state_id).ok())
            .map(|fact| LightFact {
                opacity: fact.opacity,
                emission: fact.luminance,
                occlusion: fact.face_occlusion,
            })
    }

    pub fn new(dimension: DimensionMeta, blocks: BlockTable) -> Self {
        let registry = load_kernel_registry(blocks.source_path.as_deref());
        Self::with_registry(dimension, blocks, registry)
    }

    /// Construct a `WorldState` backed only by `blocks` without probing ambient
    /// vanilla registry files on disk (for synthetic block-table tests).
    pub fn new_without_registry(dimension: DimensionMeta, blocks: BlockTable) -> Self {
        Self::with_registry(dimension, blocks, None)
    }

    /// `new` with the kernel `Registry` opened from a `--version-dir` pack
    /// (`blocks.json` + `block_state_facts.bin`, optional
    /// `block_states.json`); the pack's `state_count()` bounds every stored
    /// section's global palette.
    pub fn new_from_version_dir(
        dimension: DimensionMeta,
        blocks: BlockTable,
        dir: &std::path::Path,
    ) -> Result<Self, String> {
        let registry = Registry::from_version_dir(dir)
            .map_err(|e| format!("cannot open version pack {}: {e:?}", dir.display()))?;
        Ok(Self::with_registry(dimension, blocks, Some(registry)))
    }

    fn with_registry(
        dimension: DimensionMeta,
        blocks: BlockTable,
        registry: Option<Registry>,
    ) -> Self {
        let state_count = registry
            .as_ref()
            .map_or(STATE_COUNT as usize, Registry::state_count);
        let light_engine = light_engine_for(&dimension, registry.is_some());
        Self {
            dimension,
            blocks,
            registry,
            state_count,
            light_engine,
            light_chunk_scratch: Vec::new(),
            respawn_changed_dimension: false,
            light_engine_ingested: BTreeSet::new(),
            light_queue: CoalescedLightQueue::new(),
            columns: CoordMap::default(),
            mesh_cache: MeshCache::new(MissingNeighbor::Air),
            section_dynamic_states: CoordMap::default(),
            block_model_catalog: None,
            block_model_cache: None,
            baked_catalog_epoch: 0,
            baked_terrain: CoordMap::default(),
            unpacked_terrain: CoordMap::default(),
            mesh_group_scratch: Vec::new(),
            packed_meshes: CoordMap::default(),
            packed_mesh_digests: CoordMap::default(),
            section_mesh_revisions: CoordMap::default(),
            next_mesh_revision: 1,
            translucent_orders: CoordMap::default(),
            released_translucent_slots: CoordMap::default(),
            quad_counts: CoordMap::default(),
            visibility: CoordMap::default(),
            visibility_revision: 0,
            direction_buckets: CoordMap::default(),
            render_regions: RenderRegions::default(),
            chunks_decoded: 0,
            chunks_unloaded: 0,
            light_updates: 0,
            light_engine_ingests: 0,
            block_updates: 0,
            local_light_edits: 0,
            metrics: MeshMetrics::default(),
            animations: WorldAnimationHost::new(),
            entities: BTreeMap::new(),
            experience_orbs: BTreeMap::new(),
            local_player_entity_id: None,
            camera_entity_id: None,
            combat: CombatState::default(),
            tab_header: String::new(),
            tab_footer: String::new(),
            maps: BTreeMap::new(),
            map_recency: VecDeque::new(),
            teams: BTreeMap::new(),
            member_teams: BTreeMap::new(),
            entity_metadata: BTreeMap::new(),
            entity_equipment: BTreeMap::new(),
            entity_poses: BTreeMap::new(),
            entity_animation_ticks: BTreeMap::new(),
            entity_fx_anim: BTreeMap::new(),
            mob_effects: BTreeMap::new(),
            entity_attributes: BTreeMap::new(),
            passengers: BTreeMap::new(),
            entity_links: BTreeMap::new(),
            block_events: VecDeque::new(),
            level_events: VecDeque::new(),
            level_event_sound_cues: VecDeque::new(),
            level_particles: VecDeque::new(),
            level_particle_options: VecDeque::new(),
            item_pickups: VecDeque::new(),
            block_entities: BTreeMap::new(),
            block_entity_visual_nbt: BTreeMap::new(),
            boss_bars: BTreeMap::new(),
            container_properties: BTreeMap::new(),
            merchant_panels: BTreeMap::new(),
            world_age: 0,
            time_of_day: 0,
            rain_level: 0.0,
            thunder_level: 0.0,
            is_raining: false,
            game_mode: None,
            world_border: WorldBorderState::default(),
            default_spawn_position: None,
            difficulty: None,
            server_tick_rate: 20.0,
            server_ticks_frozen: false,
            server_tick_steps: 0,
            statistics: BTreeMap::new(),
            server_motd: None,
            server_icon: None,
            server_enforces_secure_chat: None,
            chunk_batch_active: false,
            chunk_batches_started: 0,
            chunk_batches_finished: 0,
            last_chunk_batch_size: 0,
            block_destructions: BTreeMap::new(),
            server_chunk_cache_radius: None,
            server_simulation_distance: None,
            custom_report_details: Vec::new(),
            server_links: Vec::new(),
            tag_query_responses: VecDeque::new(),
            in_bundle: false,
            bundle_count: 0,
            reconfiguration_count: 0,
            tags: BTreeMap::new(),
        }
    }

    /// Attach the official vanilla baked block-model catalog and the block
    /// atlas texture lookup. State names come from this world's `BlockTable`;
    /// `sprite_lookup` certifies which full-cube baked materials may remain on
    /// the existing greedy terrain path. Attaching a catalog invalidates all
    /// currently loaded section meshes so shaped blocks rebuild through the
    /// official JSON geometry instead of mixing old and new representations.
    pub fn set_block_model_catalog(
        &mut self,
        catalog: Arc<VanillaBlockModelCatalog>,
        sprite_lookup: BlockAtlasSpriteLookup,
    ) {
        let lookup = Arc::clone(&sprite_lookup);
        self.block_model_cache = Some(
            BakedBlockStateCache::new_shared_with_greedy_material_check(
                Arc::clone(&catalog),
                Arc::from(self.blocks.state_names()),
                move |_state_id, quad| lookup(&quad.texture).is_some(),
            ),
        );
        self.block_model_catalog = Some(catalog);
        self.baked_catalog_epoch = self.baked_catalog_epoch.wrapping_add(1);
        self.baked_terrain.clear();
        self.mesh_cache.mark_all_sections_dirty();
    }

    pub fn has_block_model_catalog(&self) -> bool {
        self.block_model_catalog.is_some()
    }

    pub fn block_model_catalog(&self) -> Option<&Arc<VanillaBlockModelCatalog>> {
        self.block_model_catalog.as_ref()
    }

    /// Official baked terrain faces emitted for one synchronously rebuilt
    /// section. Positions are section-local and preserve fractional model
    /// coordinates; `None` means the section is absent, not yet rebuilt, or
    /// had no non-full-cube baked replacement geometry.
    pub fn baked_terrain_faces(&self, coord: SectionCoord) -> Option<&[BakedTerrainFace]> {
        self.baked_terrain.get(&coord).map(|faces| faces.as_slice())
    }

    /// Non-cube shaped terrain quads whose fractional coordinates cannot be
    /// packed into the integer-grid `PackedVertex` C ABI.
    pub fn unpacked_terrain_quads(&self, coord: SectionCoord) -> Option<&[Quad]> {
        self.unpacked_terrain.get(&coord).map(Vec::as_slice)
    }

    /// Protocol 767 attribute id for a namespaced or bare Vanilla attribute name.
    pub fn vanilla_attribute_id(attr_id: &str) -> Option<i32> {
        megu_core::attributes::attribute_spec_by_id(attr_id)
            .map(|spec| spec.protocol_id as i32)
    }

    /// Evaluate a synced `WireAttribute` through the canonical Vanilla 1.21.1
    /// `AttributeInstance.calculateValue` fold shared with the server.
    pub fn evaluate_wire_attribute(attr: &WireAttribute) -> f64 {
        let modifiers: Vec<megu_core::attributes::AttributeModifier> = attr
            .modifiers
            .iter()
            .filter_map(|modifier| {
                let operation = u8::try_from(modifier.operation)
                    .ok()
                    .and_then(megu_core::attributes::AttributeModifierOp::from_id)?;
                Some(megu_core::attributes::AttributeModifier::new(
                    modifier.amount,
                    operation,
                ))
            })
            .collect();
        let spec = u32::try_from(attr.attribute)
            .ok()
            .and_then(megu_core::attributes::attribute_spec_by_protocol_id);
        match spec {
            Some(spec) => megu_core::attributes::calculate_value(attr.base, &modifiers, spec),
            None => megu_core::attributes::calculate_value_unclamped(attr.base, &modifiers),
        }
    }

    /// Effective value of `attr_id` for entity `eid` from server-synced
    /// `UpdateAttributes` snapshots.
    pub fn entity_attribute(&self, eid: i32, attr_id: &str) -> Option<f64> {
        let id = Self::vanilla_attribute_id(attr_id)?;
        self.entity_attributes
            .get(&eid)?
            .iter()
            .find(|attr| attr.attribute == id)
            .map(Self::evaluate_wire_attribute)
    }

    /// Effective value of `attr_id` for the local player entity.
    pub fn local_player_attribute(&self, attr_id: &str) -> Option<f64> {
        let eid = self.local_player_entity_id?;
        self.entity_attribute(eid, attr_id)
    }

    pub fn respawn(&mut self, dimension: DimensionMeta) {
        self.respawn_with_data_kept(dimension, RESPAWN_KEEP_ALL);
    }

    /// `handleRespawn` with the protocol `data_kept` bitset: `0x01` keeps
    /// attribute modifiers (`AttributeContainer.setFrom`), `0x02` keeps the
    /// entity's tracked data (metadata/pose), and `0x03` keeps both. Base
    /// attribute values survive either way — vanilla's `setBaseFrom` copies
    /// them even when modifiers are dropped.
    pub fn respawn_with_data_kept(&mut self, dimension: DimensionMeta, data_kept: u8) {
        self.respawn_changed_dimension = dimension != self.dimension;
        let keep_attributes = data_kept & RESPAWN_KEEP_ATTRIBUTES != 0;
        let keep_tracked_data = data_kept & RESPAWN_KEEP_TRACKED_DATA != 0;
        let local_player = self.local_player_entity_id;
        let kept_attributes = local_player.and_then(|eid| {
            self.entity_attributes
                .get(&eid)
                .cloned()
                .map(|mut attributes| {
                    if !keep_attributes {
                        for attribute in &mut attributes {
                            attribute.modifiers.clear();
                        }
                    }
                    attributes
                })
        });
        let kept_tracked_data = if keep_tracked_data {
            local_player.map(|eid| {
                (
                    self.entity_metadata.get(&eid).cloned(),
                    self.entity_poses.get(&eid).copied(),
                )
            })
        } else {
            None
        };
        if self.respawn_changed_dimension {
            self.reset_dimension(dimension);
            if let Some(eid) = local_player {
                if let Some(attributes) = kept_attributes {
                    self.entity_attributes.insert(eid, attributes);
                }
                if let Some((metadata, pose)) = kept_tracked_data {
                    if let Some(metadata) = metadata {
                        self.entity_metadata.insert(eid, metadata);
                    }
                    if let Some(pose) = pose {
                        self.entity_poses.insert(eid, pose);
                    }
                }
            }
            return;
        }
        self.reset_local_player_state(data_kept);
    }

    /// Consume "the last `0x47` named a different dimension", so the GPU-side
    /// session can tell a real level swap from a same-dimension respawn.
    pub fn take_respawn_changed_dimension(&mut self) -> bool {
        std::mem::take(&mut self.respawn_changed_dimension)
    }

    /// State a respawn re-creates without touching the level: Vanilla builds
    /// a fresh `LocalPlayer`, so attack strength and pending local combat
    /// bookkeeping start over while every world artifact survives. Health,
    /// food, effects and equipment stay server-authoritative — the server
    /// re-sends them alongside the respawn packet. `data_kept` decides which
    /// attribute modifiers and tracked metadata/pose entries carry over.
    fn reset_local_player_state(&mut self, data_kept: u8) {
        self.combat = CombatState::default();
        let Some(eid) = self.local_player_entity_id else {
            return;
        };
        if data_kept & RESPAWN_KEEP_ATTRIBUTES == 0 {
            if let Some(attributes) = self.entity_attributes.get_mut(&eid) {
                for attribute in attributes {
                    attribute.modifiers.clear();
                }
            }
        }
        if data_kept & RESPAWN_KEEP_TRACKED_DATA == 0 {
            self.entity_metadata.remove(&eid);
            self.entity_poses.remove(&eid);
        }
    }

    pub fn reset_dimension(&mut self, dimension: DimensionMeta) {
        self.dimension = dimension;
        self.animations.clear_entities();
        // Dimension changes invalidate live entity, block-entity, boss-bar,
        // weather, and block-break state; the server re-publishes destination
        // time, weather, and boss bars after the respawn packet.
        self.entities.clear();
        self.experience_orbs.clear();
        self.in_bundle = false;
        self.boss_bars.clear();
        self.is_raining = false;
        self.rain_level = 0.0;
        self.thunder_level = 0.0;
        self.camera_entity_id = None;
        self.combat = CombatState::default();
        self.entity_metadata.clear();
        self.entity_equipment.clear();
        self.entity_poses.clear();
        self.entity_animation_ticks.clear();
        self.entity_fx_anim.clear();
        self.mob_effects.clear();
        self.entity_attributes.clear();
        self.passengers.clear();
        self.entity_links.clear();
        self.block_events.clear();
        self.level_events.clear();
        self.level_event_sound_cues.clear();
        self.level_particles.clear();
        self.level_particle_options.clear();
        self.item_pickups.clear();
        self.block_entities.clear();
        self.block_entity_visual_nbt.clear();
        self.merchant_panels.clear();
        self.container_properties.clear();
        self.block_destructions.clear();
        self.tag_query_responses.clear();
        // Border state is re-published for the destination dimension by the
        // server; never let an old wall linger while chunks are empty.
        self.world_border = WorldBorderState::default();
        self.chunk_batch_active = false;
        self.light_engine = light_engine_for(&self.dimension, self.registry.is_some());
        // A fresh engine has ingested nothing, so every repair mark is void.
        self.light_engine_ingested.clear();
        // A dimension change discards any edits queued against the old
        // world — the fresh engine has no columns for them to apply to.
        self.light_queue = CoalescedLightQueue::new();
        self.columns.clear();
        self.section_dynamic_states.clear();
        self.mesh_cache = MeshCache::new(MissingNeighbor::Air);
        self.baked_terrain.clear();
        self.unpacked_terrain.clear();
        self.packed_meshes.clear();
        self.packed_mesh_digests.clear();
        self.section_mesh_revisions.clear();
        self.translucent_orders.clear();
        self.released_translucent_slots.clear();
        self.quad_counts.clear();
        self.visibility.clear();
        self.visibility_revision = self.visibility_revision.wrapping_add(1);
        self.direction_buckets.clear();
        self.render_regions = RenderRegions::default();
        self.recompute_live_totals();
    }

    pub fn ingest_anm1_payload(&mut self, bytes: &[u8]) -> Result<(), AnimationError> {
        self.animations.ingest_anm1_payload(bytes)
    }

    pub fn advance_animations(&mut self, dt_sec: f32) -> Result<(), AnimationError> {
        self.animations.advance(dt_sec)
    }

    pub fn evaluate_entity_pose(
        &self,
        entity_id: i32,
    ) -> Result<Option<Vec<[f32; 16]>>, AnimationError> {
        self.animations.evaluate_entity_pose(entity_id)
    }

    pub fn despawn_entity(&mut self, entity_id: i32) -> bool {
        self.animations.despawn_entity(entity_id)
    }

    pub fn loaded_chunks(&self) -> usize {
        self.columns.len()
    }

    pub fn pending_mesh_sections(&self) -> usize {
        self.mesh_cache.pending()
    }

    pub fn get_block_state(&self, x: i32, y: i32, z: i32) -> Option<u32> {
        let mut cached = None;
        self.get_block_state_column_cached(x, y, z, &mut cached)
    }

    /// Block state at `(x, y, z)`, reusing the last looked-up chunk column so
    /// tight 3D scans (such as entity shadow projection) avoid repeating the
    /// column `HashMap` lookup on every cell.
    pub fn get_block_state_column_cached<'a>(
        &'a self,
        x: i32,
        y: i32,
        z: i32,
        cached: &mut Option<((i32, i32), &'a ChunkColumn)>,
    ) -> Option<u32> {
        // `min_y`/`height` come from server-sent dimension_type NBT and may
        // be any i32; widen before adding so hostile values cannot overflow.
        let min_y = i64::from(self.dimension.min_y);
        let max_y = min_y + i64::from(self.dimension.height);
        let y = i64::from(y);
        if y < min_y || y >= max_y {
            return Some(0);
        }
        let cx = x.div_euclid(16);
        let cz = z.div_euclid(16);
        let col = match *cached {
            Some(((ccx, ccz), col)) if ccx == cx && ccz == cz => col,
            _ => {
                let col = self.columns.get(&(cx, cz))?;
                *cached = Some(((cx, cz), col));
                col
            }
        };
        let sec_idx = ((y - min_y) / 16) as usize;
        let sec = col.sections.get(sec_idx)?;
        let idx = section_index(
            x.rem_euclid(16) as usize,
            (y - min_y).rem_euclid(16) as usize,
            z.rem_euclid(16) as usize,
        );
        let coord = SectionCoord(cx, self.dimension.min_section_y() + sec_idx as i32, cz);
        Some(sec.state_at(idx, self.dynamic_overlay(coord)))
    }

    pub fn apply_chunk(&mut self, decoded: DecodedChunk) -> Result<(), String> {
        self.apply_chunk_borrowed(&decoded)
    }

    /// Shared chunk-ingest path behind [`Self::apply_chunk`] and the
    /// `ChunkData` arm of [`Self::apply_play_event`]; borrows the decoded
    /// column so event routing does not clone section payloads.
    fn apply_chunk_borrowed(&mut self, decoded: &DecodedChunk) -> Result<(), String> {
        let section_count = decoded.sections.len();
        let default_sky = if self.dimension.has_skylight {
            [0xffu8; LIGHT_BYTES]
        } else {
            [0u8; LIGHT_BYTES]
        };

        let min_sy = self.dimension.min_section_y();
        let mut stored_sections = Vec::with_capacity(section_count);
        let mut sky_cursor = usize::from(bitset_get(&decoded.light.sky_mask, 0));
        let mut block_cursor = usize::from(bitset_get(&decoded.light.block_mask, 0));
        for (idx, sec) in decoded.sections.iter().enumerate() {
            let (sky_update, block_update) =
                section_light_updates(&decoded.light, idx + 1, &mut sky_cursor, &mut block_cursor);
            let sky = sky_update.unwrap_or(default_sky);
            let blk = block_update.unwrap_or([0u8; LIGHT_BYTES]);
            let mut dynamic = BTreeMap::new();
            let mut stored = StoredSection::from_states(
                &sec.states,
                blk,
                sky,
                &self.blocks,
                self.state_count,
                &mut dynamic,
            )?;
            stored.biomes = sec.biomes;
            let coord = SectionCoord(decoded.cx, min_sy + idx as i32, decoded.cz);
            // Unchanged chunk section: a re-sent column whose cells, light
            // and biomes all match leaves the resident mesh valid, so skip
            // the remesh (and its revision bump) instead of rebuilding
            // byte-identical geometry.
            let unchanged = self
                .columns
                .get(&(decoded.cx, decoded.cz))
                .and_then(|col| col.sections.get(idx))
                .is_some_and(|old| {
                    old.same_content(&stored, self.dynamic_overlay(coord), &dynamic)
                });
            // A re-decoded chunk replaces the column: drop any overlay cells
            // the previous decode installed before meshing the fresh one.
            self.section_dynamic_states.remove(&coord);
            if !unchanged {
                if stored.has_non_air {
                    let mesh_sec = stored.to_compressed_mesh_section(
                        &self.blocks,
                        &dynamic,
                        &self.biome_tint_ring_with(coord, Some(&stored)),
                    );
                    self.set_section_visibility(coord, face_visibility_of(&mesh_sec.blocks), true);
                    self.mesh_cache.insert_compressed(coord, mesh_sec);
                } else {
                    self.remove_section_mesh(coord);
                    self.set_section_visibility(coord, FaceVisibility::uniform_air(), false);
                }
            }
            if !dynamic.is_empty() {
                self.section_dynamic_states.insert(coord, dynamic);
            }
            stored_sections.push(stored);
        }

        self.columns.insert(
            (decoded.cx, decoded.cz),
            ChunkColumn {
                cx: decoded.cx,
                cz: decoded.cz,
                sections: stored_sections,
            },
        );
        self.refresh_chunk_block_entities(decoded.cx, decoded.cz, &decoded.block_entities);
        self.chunks_decoded += 1;
        self.load_light_chunk(decoded.cx, decoded.cz);
        // A neighbour that meshed before this column arrived blended its
        // border strip against a clamped copy of its own edge; rebuild it now
        // that the real biomes are here.
        for idx in 0..section_count {
            self.remesh_stale_borders(SectionCoord(decoded.cx, min_sy + idx as i32, decoded.cz));
        }
        Ok(())
    }

    /// Feed one decoded column into the local `LightEngine` as `LightFact`
    /// cells ordered y, z, x from the window bottom. Skipped silently when the
    /// engine or registry is absent or the column does not cover the window.
    fn load_light_chunk(&mut self, cx: i32, cz: i32) {
        let registry = self.registry.as_ref();
        if registry.is_none() && self.blocks.dynamic_state_limit == 0 {
            return;
        }
        let (Some(engine), Some(col)) = (self.light_engine.as_mut(), self.columns.get(&(cx, cz)))
        else {
            return;
        };
        let cells_per_chunk = engine.cells_per_chunk();
        if col.sections.len() * SECTION_CELLS != cells_per_chunk {
            return;
        }
        let cells = &mut self.light_chunk_scratch;
        cells.clear();
        if cells.capacity() < cells_per_chunk {
            cells.reserve(cells_per_chunk - cells.len());
        }
        let min_sy = self.dimension.min_section_y();
        let fact_of = |state: u32| -> LightFact {
            self.blocks
                .dynamic_light_fact(state)
                .or_else(|| {
                    registry
                        .and_then(|registry| registry.facts(state).ok())
                        .map(|fact| LightFact {
                            opacity: fact.opacity,
                            emission: fact.luminance,
                            occlusion: fact.face_occlusion,
                        })
                })
                .unwrap_or_default()
        };
        let mut unpacked = [0u32; SECTION_CELLS];
        for (sy, sec) in col.sections.iter().enumerate() {
            let coord = SectionCoord(cx, min_sy + sy as i32, cz);
            let dynamic = if self.section_dynamic_states.is_empty() {
                &EMPTY_DYNAMIC_STATES
            } else {
                self.section_dynamic_states
                    .get(&coord)
                    .unwrap_or(&EMPTY_DYNAMIC_STATES)
            };
            if dynamic.is_empty() {
                if let Some(uniform_state) = sec.palette.uniform_state() {
                    cells.resize(cells.len() + SECTION_CELLS, fact_of(uniform_state));
                    continue;
                }
            }
            sec.palette.unpack_into(&mut unpacked);
            for (&index, &state) in dynamic {
                if index < SECTION_CELLS {
                    unpacked[index] = state;
                }
            }
            let mut last_state = unpacked[0];
            let mut last_fact = fact_of(last_state);
            cells.push(last_fact);
            for &state in &unpacked[1..] {
                if state != last_state {
                    last_state = state;
                    last_fact = fact_of(state);
                }
                cells.push(last_fact);
            }
        }
        let _ = engine.load_chunk(cx, cz, cells);
    }

    /// Enqueue one local block edit's light change into the tick-local
    /// [`CoalescedLightQueue`]. Unknown states are dropped here exactly as
    /// the former per-edit path dropped them; the queue drains through
    /// [`Self::flush_light_queue`] into the same engine + write-back path.
    fn queue_local_light_edit(&mut self, x: i32, y: i32, z: i32, state_id: u32) {
        if self.light_fact_for_state(state_id).is_some() {
            self.light_queue.push(QueuedLightEdit { x, y, z, state_id });
        }
    }

    /// Drain the coalesced queue into the incremental light engine and push
    /// the resulting 2048-byte sky/block arrays into the stored sections +
    /// mesh cache — one `apply_edits_multi_word` call per touched chunk via
    /// `ChunkLightBatch::to_light_edits` rather than one call per edit.
    /// No-op when the engine or registry is unavailable.
    fn flush_light_queue(&mut self) {
        // `drain` runs even without an engine so stranded edits cannot
        // accumulate across packets.
        let batches = self.light_queue.drain();
        if batches.is_empty() || self.light_engine.is_none() {
            return;
        }
        for batch in &batches {
            let edits: Vec<LightEdit> = batch
                .edits
                .iter()
                .filter_map(|edit| {
                    self.light_fact_for_state(edit.state_id)
                        .map(|fact| LightEdit {
                            x: edit.x,
                            y: edit.y,
                            z: edit.z,
                            fact,
                        })
                })
                .collect();
            if edits.is_empty() {
                continue;
            }
            let update = {
                let engine = self.light_engine.as_mut().expect("checked above");
                match engine.apply_edits_multi_word(&edits) {
                    Ok(update) => update,
                    Err(_) => continue,
                }
            };
            self.local_light_edits += edits.len() as u64;
            self.apply_local_light_update(update);
        }
    }

    /// Write engine-produced light sections back into `StoredSection`s and
    /// reinsert changed sections into the `MeshCache`. The masks are
    /// `BitSet.toLongArray`-shaped word lists: bit `i` lives at
    /// `words[i / 64] >> (i % 64)`, so tall-dimension sections past bit 63
    /// are covered by iterating every word.
    fn apply_local_light_update(&mut self, update: LightUpdateMultiWord) {
        let min_sy = self.dimension.min_section_y();
        for chunk_update in update.chunks {
            let (cx, cz) = chunk_update.chunk;
            // Merge sky/block payloads and cleared (all-zero) sections per
            // local section index. Light-section index `i` maps to stored
            // section `i - 1` (index 0 is the guard section below min_y).
            type SectionLightChange = (usize, Option<[u8; LIGHT_BYTES]>, Option<[u8; LIGHT_BYTES]>);
            let mut changes: Vec<SectionLightChange> = Vec::new();
            let mut put =
                |sy: usize, sky: Option<[u8; LIGHT_BYTES]>, block: Option<[u8; LIGHT_BYTES]>| {
                    if let Some(entry) = changes.iter_mut().find(|entry| entry.0 == sy) {
                        if sky.is_some() {
                            entry.1 = sky;
                        }
                        if block.is_some() {
                            entry.2 = block;
                        }
                    } else {
                        changes.push((sy, sky, block));
                    }
                };
            for (light_idx, array) in chunk_update.sky_sections {
                if light_idx >= 1 {
                    put(light_idx - 1, Some(array), None);
                }
            }
            for (light_idx, array) in chunk_update.block_sections {
                if light_idx >= 1 {
                    put(light_idx - 1, None, Some(array));
                }
            }
            for (word_idx, word) in chunk_update.empty_sky_mask.iter().enumerate() {
                let mut bits = *word;
                while bits != 0 {
                    let bit = word_idx * 64 + bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    if bit >= 1 {
                        put(bit - 1, Some([0u8; LIGHT_BYTES]), None);
                    }
                }
            }
            for (word_idx, word) in chunk_update.empty_block_mask.iter().enumerate() {
                let mut bits = *word;
                while bits != 0 {
                    let bit = word_idx * 64 + bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    if bit >= 1 {
                        put(bit - 1, None, Some([0u8; LIGHT_BYTES]));
                    }
                }
            }

            let mut dirty = Vec::new();
            {
                let Some(col) = self.columns.get_mut(&(cx, cz)) else {
                    continue;
                };
                for (sy, sky, block) in changes {
                    let Some(sec) = col.sections.get_mut(sy) else {
                        continue;
                    };
                    let mut changed = false;
                    if let Some(array) = sky {
                        if sec.sky_light != array {
                            sec.sky_light = CompactLight::from_array(array);
                            changed = true;
                        }
                    }
                    if let Some(array) = block {
                        if sec.block_light != array {
                            sec.block_light = CompactLight::from_array(array);
                            changed = true;
                        }
                    }
                    if changed && sec.has_non_air {
                        dirty.push(sy);
                    }
                }
            }
            for sy in dirty {
                let coord = SectionCoord(cx, min_sy + sy as i32, cz);
                let mesh_sec = match self.columns.get(&(cx, cz)) {
                    Some(col) => match col.sections.get(sy) {
                        Some(sec) => sec.to_compressed_mesh_section(
                            &self.blocks,
                            self.dynamic_overlay(coord),
                            &self.biome_tint_ring(coord),
                        ),
                        None => continue,
                    },
                    None => continue,
                };
                self.mesh_cache.insert_compressed(coord, mesh_sec);
            }
        }
    }

    /// `0x2A` / `handleLevelChunkWithLight`'s light payload: store the
    /// server's section arrays, re-mesh every section whose light moved, feed
    /// the column back into the local [`LightEngine`] so later local edits
    /// propagate the fresh light instead of the pre-packet values, and mark
    /// each updated section with its 3×3×3 border neighbors dirty for
    /// remeshing (Vanilla `readSectionList` → `setSectionDirtyWithNeighbors`).
    pub fn apply_light_update(
        &mut self,
        cx: i32,
        cz: i32,
        light: &DecodedLightData,
    ) -> Result<(), String> {
        self.light_updates += 1;
        let min_sy = self.dimension.min_section_y();
        let Some(col) = self.columns.get_mut(&(cx, cz)) else {
            return Ok(());
        };
        let mut sky_cursor = usize::from(bitset_get(&light.sky_mask, 0));
        let mut block_cursor = usize::from(bitset_get(&light.block_mask, 0));
        let mut touched: Vec<usize> = Vec::new();

        for (idx, sec) in col.sections.iter_mut().enumerate() {
            let mut changed = false;
            let (sky_update, block_update) =
                section_light_updates(light, idx + 1, &mut sky_cursor, &mut block_cursor);
            if let Some(new_sky) = sky_update {
                if sec.sky_light != new_sky {
                    sec.sky_light = CompactLight::from_array(new_sky);
                    changed = true;
                }
            }
            if let Some(new_blk) = block_update {
                if sec.block_light != new_blk {
                    sec.block_light = CompactLight::from_array(new_blk);
                    changed = true;
                }
            }
            if changed {
                touched.push(idx);
            }
        }
        if touched.is_empty() {
            return Ok(());
        }
        // Remesh after the column borrow ends: the tint ring reads the
        // neighbouring columns.
        for idx in &touched {
            let coord = SectionCoord(cx, min_sy + *idx as i32, cz);
            let tint = self.biome_tint_ring(coord);
            let Some(sec) = self.section_at(coord).filter(|sec| sec.has_non_air) else {
                continue;
            };
            let dynamic = self.dynamic_overlay(coord);
            let mesh_sec = sec.to_compressed_mesh_section(&self.blocks, dynamic, &tint);
            self.mesh_cache.insert_compressed(coord, mesh_sec);
        }
        for idx in &touched {
            self.mark_section_and_neighbors_dirty(SectionCoord(cx, min_sy + *idx as i32, cz));
        }
        self.sync_light_engine_column(cx, cz, &touched);
        Ok(())
    }

    /// Vanilla `ClientLevel.setSectionDirtyWithNeighbors`
    /// (`LevelRenderer.setSectionDirtyWithNeighbors` iterates the whole
    /// `-1..=1` cube): a light change re-lights the border faces of every
    /// touching section, so all 26 neighbors must remesh too. Sections the
    /// cache does not hold are skipped by `mark_dirty` itself.
    fn mark_section_and_neighbors_dirty(&mut self, coord: SectionCoord) {
        for dy in -1..=1 {
            for dz in -1..=1 {
                for dx in -1..=1 {
                    self.mesh_cache.mark_dirty(SectionCoord(
                        coord.0 + dx,
                        coord.1 + dy,
                        coord.2 + dz,
                    ));
                }
            }
        }
    }

    /// Feed the column's current block facts back into the local
    /// [`LightEngine`] when the server's light disagrees with what the engine
    /// derived — the engine has no "set section light" entry point, so
    /// [`Self::load_light_chunk`] (the same ingestion helper a chunk load
    /// uses) is the only way to re-derive it. Only a real disagreement costs
    /// anything, and each column is repaired at most once per dimension
    /// (`light_engine_ingested`): a full re-light is O(loaded columns), so a
    /// packet that the engine already agrees with — or a column whose
    /// derivation can never match — must not trigger one.
    fn sync_light_engine_column(&mut self, cx: i32, cz: i32, sections: &[usize]) {
        if self.light_engine_ingested.contains(&(cx, cz))
            || !self.light_engine_column_disagrees(cx, cz, sections)
        {
            return;
        }
        if self.light_engine_ingested.len() >= MAX_LIGHT_ENGINE_INGESTED {
            self.light_engine_ingested.clear();
        }
        self.light_engine_ingested.insert((cx, cz));
        self.light_engine_ingests += 1;
        self.load_light_chunk(cx, cz);
    }

    /// `true` when the engine's stored arrays for the updated column differ
    /// from the arrays the server just delivered, or the engine never took
    /// the column at all (its window or its loaded set does not cover it).
    fn light_engine_column_disagrees(&self, cx: i32, cz: i32, sections: &[usize]) -> bool {
        let (Some(engine), Some(col)) = (self.light_engine.as_ref(), self.columns.get(&(cx, cz)))
        else {
            return false;
        };
        // `load_light_chunk` bails on a column the engine window cannot hold,
        // so a mismatch here is "no repair available", not "stale engine".
        if col.sections.len() * SECTION_CELLS != engine.cells_per_chunk() {
            return false;
        }
        for &idx in sections {
            let Some(sec) = col.sections.get(idx) else {
                continue;
            };
            // Light-section index 0 is the guard section below `min_y`.
            let light_index = idx + 1;
            for (kind, stored) in [
                (LightKind::Sky, &sec.sky_light),
                (LightKind::Block, &sec.block_light),
            ] {
                match engine.section(cx, cz, kind, light_index) {
                    Ok(engine_light) if engine_light == *stored => {}
                    Ok(_) => return true,
                    Err(_) => return true,
                }
            }
        }
        false
    }

    /// Batched form of [`Self::apply_block_update`] for
    /// `SectionBlocksUpdate` packets: every edit lands in the coalesced
    /// light queue last-write-wins, then drains once — one engine call
    /// per touched chunk instead of one call per edit.
    fn apply_block_updates(&mut self, updates: &[([i32; 3], u32)]) -> Result<(), String> {
        // Idle no-op: an empty batch has nothing to queue and nothing to
        // drain, so it must not reach the light engine.
        if updates.is_empty() && self.light_queue.is_empty() {
            return Ok(());
        }
        let result = updates
            .iter()
            .try_for_each(|&(pos, state_id)| self.apply_block_update_inner(pos, state_id));
        self.flush_light_queue();
        result
    }

    pub fn apply_block_update(&mut self, pos: [i32; 3], state_id: u32) -> Result<(), String> {
        let result = self.apply_block_update_inner(pos, state_id);
        self.flush_light_queue();
        result
    }

    fn apply_block_update_inner(&mut self, pos: [i32; 3], state_id: u32) -> Result<(), String> {
        self.block_updates += 1;
        let [x, y, z] = pos;
        // Widen before adding: `min_y`/`height` are server-controlled i32s.
        let min_y = i64::from(self.dimension.min_y);
        let max_y = min_y + i64::from(self.dimension.height);
        let y64 = i64::from(y);
        if y64 < min_y || y64 >= max_y {
            return Ok(());
        }
        let cx = x.div_euclid(16);
        let cz = z.div_euclid(16);
        let sec_idx = ((y64 - min_y) / 16) as usize;
        let coord = SectionCoord(cx, self.dimension.min_section_y() + sec_idx as i32, cz);
        let lx = x.rem_euclid(16) as usize;
        let ly = (y64 - min_y).rem_euclid(16) as usize;
        let lz = z.rem_euclid(16) as usize;
        let cell_idx = section_index(lx, ly, lz);
        let clamped = if state_id >= STATE_COUNT {
            state_id
        } else {
            state_id.min(u32::try_from(self.state_count.saturating_sub(1)).unwrap_or(u32::MAX))
        };
        let Some((previous, had_non_air)) = self
            .columns
            .get(&(cx, cz))
            .and_then(|col| col.sections.get(sec_idx))
            .map(|sec| {
                (
                    sec.state_at(cell_idx, self.dynamic_overlay(coord)),
                    sec.has_non_air,
                )
            })
        else {
            return Ok(());
        };
        // Idle no-op: receiving the state the cell already holds mutates
        // nothing — no palette write, no block-entity drop, no mesh or light
        // work, and therefore no revision bump to advertise.
        if previous == clamped {
            return Ok(());
        }
        let is_air = self.blocks.is_air(clamped);
        let base_block = self.blocks.mesh_block(clamped);
        let needs_tint =
            (!had_non_air && !is_air) || (base_block.flags & (TINTED | FLUID_TINTED) != 0);
        // Resolved before the column borrow: the tint neighbourhood reads the
        // neighbouring columns and the cell's own section.
        let tint = needs_tint.then(|| self.biome_tint_ring(coord));
        let mesh_block = match &tint {
            Some(ring) if base_block.flags & (TINTED | FLUID_TINTED) != 0 => {
                self.blocks.mesh_block_with_tint(clamped, ring, lx, ly, lz)
            }
            _ => base_block,
        };
        let has_dynamic_entry =
            clamped >= STATE_COUNT || self.section_dynamic_states.contains_key(&coord);
        let Some(col) = self.columns.get_mut(&(cx, cz)) else {
            return Ok(());
        };
        let Some(sec) = col.sections.get_mut(sec_idx) else {
            return Ok(());
        };
        if has_dynamic_entry {
            let dynamic = self.section_dynamic_states.entry(coord).or_default();
            sec.set_state(cell_idx, clamped, dynamic)?;
            if dynamic.is_empty() {
                self.section_dynamic_states.remove(&coord);
            }
        } else {
            sec.palette
                .set(cell_idx, clamped)
                .map_err(|e| format!("PalettedSection::set failed: {e:?}"))?;
        }
        // A same-base swap (a `facing` flip, a fluid level) keeps the block
        // entity; any other block change invalidates its cached NBT.
        if !self.blocks.state_name(previous).is_some_and(|name| {
            self.blocks.state_name(clamped).is_some_and(|current| {
                block_state_base_name(name) == block_state_base_name(current)
            })
        }) {
            self.block_entities.remove(&pos);
            self.block_entity_visual_nbt.remove(&pos);
        }

        let light = Light::new(
            sec.block_light.nibble(cell_idx),
            sec.sky_light.nibble(cell_idx),
        );

        if !is_air && !sec.has_non_air {
            sec.has_non_air = true;
            let dynamic = if self.section_dynamic_states.is_empty() {
                &EMPTY_DYNAMIC_STATES
            } else {
                self.section_dynamic_states
                    .get(&coord)
                    .unwrap_or(&EMPTY_DYNAMIC_STATES)
            };
            if let Some(ring) = tint.as_ref() {
                let mesh_sec = sec.to_compressed_mesh_section(&self.blocks, dynamic, ring);
                self.set_section_visibility(coord, face_visibility_of(&mesh_sec.blocks), true);
                self.mesh_cache.insert_compressed(coord, mesh_sec);
            }
        } else if sec.has_non_air {
            let old_blocks_sight = self
                .mesh_cache
                .section(coord)
                .map(|s| blocks_sight_local(s.blocks.cell(cell_idx)));
            if self
                .mesh_cache
                .set_cell(coord, [lx, ly, lz], mesh_block, light)
                && old_blocks_sight != Some(blocks_sight_local(mesh_block))
            {
                if let Some(vis) = self
                    .mesh_cache
                    .section(coord)
                    .map(|mesh_sec| face_visibility_of(&mesh_sec.blocks))
                {
                    self.set_section_visibility(coord, vis, true);
                }
            }
        }
        self.queue_local_light_edit(x, y, z, clamped);
        Ok(())
    }

    pub fn unload_chunk(&mut self, cx: i32, cz: i32) {
        if let Some(col) = self.columns.remove(&(cx, cz)) {
            let min_sy = self.dimension.min_section_y();
            // `remove_section_mesh` subtracts each section's quad, vertex and
            // translucent totals as it drops the artifacts, so unloading a
            // column no longer rescans every loaded section.
            for idx in 0..col.sections.len() {
                self.remove_section_mesh(SectionCoord(cx, min_sy + idx as i32, cz));
            }
            self.chunks_unloaded += 1;
        }
        // The local light engine owns the same column set as `columns`; drop
        // the column and its ingested-repair marker here so travelling does
        // not grow light heap without bound.
        if let Some(engine) = self.light_engine.as_mut() {
            engine.unload_column(cx, cz);
        }
        self.light_engine_ingested.remove(&(cx, cz));
        self.forget_chunk(cx, cz);
    }

    /// Distance governor: unload every column whose Chebyshev distance from
    pub fn evict_far_chunks(
        &mut self,
        center_cx: i32,
        center_cz: i32,
        view_distance_chunks: i32,
    ) -> usize {
        let keep_radius = i64::from(view_distance_chunks).saturating_add(2).max(0);
        let victims: Vec<(i32, i32)> = self
            .columns
            .keys()
            .copied()
            .filter(|&(cx, cz)| {
                (i64::from(cx) - i64::from(center_cx))
                    .abs()
                    .max((i64::from(cz) - i64::from(center_cz)).abs())
                    > keep_radius
            })
            .collect();
        let evicted = victims.len();
        for (cx, cz) in victims {
            self.unload_chunk(cx, cz);
        }
        evicted
    }

    /// Drop every tracked block entity inside chunk column `(cx, cz)`. Runs on
    /// every chunk unload — even when the column itself was absent, since
    /// `block_entity_data` can anchor records to not-yet-loaded chunks — and
    /// internally before a chunk payload replaces its block-entity set, so
    /// block entities never outlive their column.
    pub fn forget_chunk(&mut self, cx: i32, cz: i32) {
        self.block_entities
            .retain(|pos, _| pos[0].div_euclid(16) != cx || pos[2].div_euclid(16) != cz);
        self.block_entity_visual_nbt
            .retain(|pos, _| pos[0].div_euclid(16) != cx || pos[2].div_euclid(16) != cz);
    }

    /// Replace the tracked block-entity set of column `(cx, cz)` with the
    /// records carried by a freshly applied chunk payload. The wire format
    /// packs chunk-local X/Z into one byte (`x = packed >> 4`,
    /// `z = packed & 0x0f`) and carries absolute world Y as `i16`.
    fn refresh_chunk_block_entities(&mut self, cx: i32, cz: i32, entities: &[DecodedBlockEntity]) {
        self.forget_chunk(cx, cz);
        for be in entities {
            if self.block_entities.len() >= MAX_TRACKED_BLOCK_ENTITIES {
                break;
            }
            // Saturating: `cx`/`cz` are server-controlled i32s, so `cx * 16`
            // can overflow for absurd coordinates; saturation keeps the
            // position deterministic instead of panicking in debug builds.
            let x = cx
                .saturating_mul(16)
                .saturating_add(i32::from(be.packed_xz >> 4));
            let z = cz
                .saturating_mul(16)
                .saturating_add(i32::from(be.packed_xz & 0x0f));
            let pos = [x, i32::from(be.y), z];
            self.apply_block_entity_data(pos, be.kind, &be.nbt_bytes);
        }
    }

    /// Sparse dynamic-state overlay for one section, or the shared empty
    /// map when the section holds only palette-representable states.
    fn dynamic_overlay(&self, coord: SectionCoord) -> &BTreeMap<usize, u32> {
        if self.section_dynamic_states.is_empty() {
            return &EMPTY_DYNAMIC_STATES;
        }
        self.section_dynamic_states
            .get(&coord)
            .unwrap_or(&EMPTY_DYNAMIC_STATES)
    }

    fn section_at(&self, coord: SectionCoord) -> Option<&StoredSection> {
        let index = usize::try_from(coord.1 - self.dimension.min_section_y()).ok()?;
        self.columns.get(&(coord.0, coord.2))?.sections.get(index)
    }

    /// Tint neighbourhood for one section: the section's own quart cells plus
    /// one quart cell of XZ context from the neighbouring columns, each cell
    /// resolved through the biome tint resolver.
    ///
    /// Neighbours that are not loaded fall back to this section's nearest
    /// cell, so an unloaded border keeps the unblended local colour instead of
    /// reading a wrong biome; the strip re-blends once the neighbour's mesh is
    /// rebuilt.
    fn biome_tint_ring(&self, coord: SectionCoord) -> BiomeTintRing {
        self.biome_tint_ring_with(coord, None)
    }

    /// [`biome_tint_ring`](Self::biome_tint_ring) for a section that is not in
    /// `columns` yet — a freshly decoded chunk meshes against its own biome
    /// cells and the already-resident neighbours.
    fn biome_tint_ring_with(
        &self,
        coord: SectionCoord,
        local: Option<&StoredSection>,
    ) -> BiomeTintRing {
        let sec_idx = usize::try_from(coord.1 - self.dimension.min_section_y()).ok();
        let mut grid: [Option<&[u32; 64]>; 9] = [None; 9];
        if let Some(idx) = sec_idx {
            for dz in -1..=1i32 {
                for dx in -1..=1i32 {
                    let slot = ((dz + 1) * 3 + (dx + 1)) as usize;
                    grid[slot] = if dx == 0 && dz == 0 {
                        local
                            .or_else(|| {
                                self.columns
                                    .get(&(coord.0, coord.2))
                                    .and_then(|c| c.sections.get(idx))
                            })
                            .map(|s| &s.biomes)
                    } else {
                        self.columns
                            .get(&(coord.0 + dx, coord.2 + dz))
                            .and_then(|c| c.sections.get(idx))
                            .map(|s| &s.biomes)
                    };
                }
            }
        } else if let Some(loc) = local {
            grid[4] = Some(&loc.biomes);
        }
        let center = grid[4];
        if let Some(c) = center {
            let b0 = c[0];
            if c[1..].iter().all(|&b| b == b0)
                && grid
                    .iter()
                    .all(|g| g.is_none_or(|b| b.iter().all(|&x| x == b0)))
                && !self.blocks.biome_tint_resolver().has_positional_grass_modifier(b0)
            {
                return BiomeTintRing::uniform(self.blocks.biome_tint_resolver(), b0);
            }
        }
        BiomeTintRing::build(self.blocks.biome_tint_resolver(), coord.0 * 16, coord.2 * 16, |quart_y, qx, qz| {
            let dx = qx >> 2;
            let dz = qz >> 2;
            let slot = ((dz + 1) * 3 + (dx + 1)) as usize;
            if let Some(biomes) = grid.get(slot).copied().flatten() {
                let lx = (qx & 3) as usize;
                let lz = (qz & 3) as usize;
                return Some(biomes[quart_y * 16 + lz * 4 + lx]);
            }
            let biomes = center?;
            let lx = qx.clamp(0, 3) as usize;
            let lz = qz.clamp(0, 3) as usize;
            Some(biomes[quart_y * 16 + lz * 4 + lx])
        })
    }

    fn remove_section_mesh(&mut self, coord: SectionCoord) {
        self.mesh_cache.remove(coord);
        self.section_dynamic_states.remove(&coord);
        self.baked_terrain.remove(&coord);
        self.unpacked_terrain.remove(&coord);
        self.drop_live_totals(coord);
        self.packed_mesh_digests.remove(&coord);
        self.section_mesh_revisions.remove(&coord);
        self.released_translucent_slots.remove(&coord);
        self.direction_buckets.remove(&coord);
        if self.visibility.remove(&coord).is_some() {
            self.visibility_revision = self.visibility_revision.wrapping_add(1);
        }
        self.render_regions.remove(coord);
    }

    /// Record the visibility-graph node for one loaded section.
    /// `renderable` mirrors `StoredSection::has_non_air`: the section can emit
    /// geometry toward `GraphCuller`'s `visible` set.
    fn set_section_visibility(
        &mut self,
        coord: SectionCoord,
        faces: FaceVisibility,
        renderable: bool,
    ) {
        let entry = SectionVisibility {
            faces,
            vis_bits: faces.to_vis_bits(),
            renderable,
        };
        // One probe: the former `get` + `insert` hashed the section key twice
        // for every loaded section.
        match self.visibility.entry(coord) {
            Entry::Occupied(mut occupied) => {
                let previous = occupied.get();
                if previous.faces == entry.faces && previous.renderable == entry.renderable {
                    return;
                }
                *occupied.get_mut() = entry;
            }
            Entry::Vacant(vacant) => {
                vacant.insert(entry);
            }
        }
        self.visibility_revision = self.visibility_revision.wrapping_add(1);
    }

    /// Revision of the `visibility` graph map — bumped on every node
    /// insert/remove. Consumers comparing it across polls detect graph
    /// changes (chunk decode, block edits, unloads) without rescanning.
    pub fn visibility_revision(&self) -> u64 {
        self.visibility_revision
    }

    /// Run a bounded greedy-meshing pass on dirty sections, then pack vertices
    /// (16 bytes/vertex, 4 vertices/quad) and sort translucent quads back-to-front.
    /// Ordering falls back to pure camera distance; see
    /// [`rebuild_dirty_bounded_ordered`](Self::rebuild_dirty_bounded_ordered).
    pub fn rebuild_dirty_bounded(
        &mut self,
        limit: usize,
        camera: [f32; 3],
    ) -> Result<usize, String> {
        self.rebuild_dirty_bounded_ordered(limit, camera, &[])
    }

    /// Same as [`rebuild_dirty_bounded`](Self::rebuild_dirty_bounded) but the
    /// dirty queue is drained in `MeshCache::rebuild_dirty_ordered` order:
    /// sections inside the camera frustum first, then nearest to farthest.
    /// `planes` are the six view planes in `box_in_frustum` form
    /// (`dot(n, p) + d >= 0` inside); an empty slice degrades to pure distance
    /// ordering. Afterwards a threshold-gated `MeshCache::resort_translucent`
    /// re-derives renderer artifacts only for sections whose translucent quad
    /// order actually changed — no full re-sort while the camera stays inside
    /// `MeshCache::resort_threshold` of the last sort origin.
    pub fn rebuild_dirty_bounded_ordered(
        &mut self,
        limit: usize,
        camera: [f32; 3],
        planes: &[[f32; 4]],
    ) -> Result<usize, String> {
        let mut refresh: BTreeSet<SectionCoord> = BTreeSet::new();
        let mut rebuilt_count = 0usize;
        if limit != 0 && self.mesh_cache.pending() != 0 {
            let t_mesh = Instant::now();
            let rebuilt = if let Some(cache) = self.block_model_cache.as_mut() {
                let (rebuilt, baked) = self.mesh_cache.rebuild_dirty_ordered_with_baked_models(
                    limit,
                    camera,
                    planes,
                    cache,
                    self.baked_catalog_epoch,
                );
                for coord in &rebuilt {
                    self.baked_terrain.remove(coord);
                }
                for (coord, faces) in baked {
                    self.baked_terrain.insert(coord, faces);
                }
                rebuilt
            } else {
                self.mesh_cache.rebuild_dirty_ordered(limit, camera, planes)
            };
            let mesh_us = t_mesh.elapsed().as_micros() as u64;
            self.metrics.total_mesh_us += mesh_us;
            rebuilt_count = rebuilt.len();
            self.metrics.sections_rebuilt += rebuilt_count as u64;
            refresh.extend(rebuilt);
        }

        // Incremental translucent re-sort, gated on camera displacement.
        // Under the resort threshold this returns an empty list and costs only
        // the distance check; dirty sections are skipped inside the cache.
        let t_sort = Instant::now();
        let resorted = self.mesh_cache.resort_translucent(camera);
        self.metrics.total_sort_us += t_sort.elapsed().as_micros() as u64;
        refresh.extend(resorted);

        if !refresh.is_empty() {
            // `derive_section_artifacts` maintains `metrics` per section, so a
            // rebuild batch needs no scan over every loaded section.
            for coord in refresh {
                self.derive_section_artifacts(coord, camera)?;
            }
        }
        Ok(rebuilt_count)
    }

    /// Refresh every renderer-facing artifact for one clean meshed section:
    /// direction-bucket ranges over the grouped quad order, the packed
    /// 16-byte vertices, the shared-arena render-region upload and the
    /// translucent sort order. Idempotent. Every call issues a new
    /// [`WorldState::section_mesh_revisions`] value — rebuilds and
    /// translucent re-sorts both change what the GPU should draw.
    fn derive_section_artifacts(
        &mut self,
        coord: SectionCoord,
        camera: [f32; 3],
    ) -> Result<(), String> {
        let revision = self.next_mesh_revision;
        self.next_mesh_revision = self.next_mesh_revision.wrapping_add(1);
        self.section_mesh_revisions.insert(coord, revision);

        if self.mesh_cache.released_mesh_meta(coord).is_some() {
            // The opaque CPU payloads are released and the VRAM copy is
            // authoritative: `mesh(coord)` now holds only the kept
            // translucent re-sort quads, so re-deriving the full artifacts
            // would resurrect a translucent-only mesh as if it were the
            // whole section. Only the translucent order may move here.
            self.refresh_released_translucent_order(coord);
            return Ok(());
        }
        self.released_translucent_slots.remove(&coord);

        // The grouped list is section-scoped, so it borrows the world's reusable
        // buffer instead of allocating and freeing a `Vec<Quad>` per rebuild.
        let mut grouped = std::mem::take(&mut self.mesh_group_scratch);
        grouped.clear();
        let mut unpacked = Vec::new();
        let buckets = {
            let quads = self.mesh_cache.mesh(coord).unwrap_or(&[]);
            if !quads.iter().any(Quad::needs_unpacked_terrain) {
                DirectionBuckets::group_into(quads, &mut grouped)
            } else {
                let mut packable = Vec::with_capacity(quads.len());
                for &quad in quads {
                    // `Quad::needs_unpacked_terrain` owns both halves of this
                    // split: shaped geometry the integer grid cannot place, and
                    // state ids past the renderer's 19-bit `CompactVoxelVertex`
                    // cap (every dynamic mod block state id >= 1_000_000), which
                    // the 12-byte stream would truncate to four zeroed invisible
                    // vertices.
                    if quad.needs_unpacked_terrain() {
                        unpacked.push(quad);
                    } else {
                        packable.push(quad);
                    }
                }
                DirectionBuckets::group_into(&packable, &mut grouped)
            }
        };
        if unpacked.is_empty() {
            self.unpacked_terrain.remove(&coord);
        } else {
            self.unpacked_terrain.insert(coord, unpacked);
        }
        self.set_quad_count(coord, grouped.len());
        self.direction_buckets.insert(coord, buckets);
        self.render_regions.upload(coord, &grouped);

        let t_pack = Instant::now();
        let mut packed = Vec::with_capacity(grouped.len().saturating_mul(4));
        pack_vertices_into(&grouped, &mut packed)
            .map_err(|code| format!("pack_vertices failed with ABI code {code}"))?;
        self.metrics.total_pack_us += t_pack.elapsed().as_micros() as u64;
        debug_assert_eq!(packed.len(), grouped.len() * 4);
        self.packed_mesh_digests
            .insert(coord, packed_vertices_digest(&packed));
        self.set_packed_mesh(coord, packed);

        let local_cam = [
            camera[0] - (coord.0 * 16) as f32,
            camera[1] - (coord.1 * 16) as f32,
            camera[2] - (coord.2 * 16) as f32,
        ];
        let t_sort = Instant::now();
        let mut order = Vec::new();
        sort_translucent_into(&grouped, local_cam, &mut order)
            .map_err(|code| format!("sort_translucent failed with ABI code {code}"))?;
        self.metrics.total_sort_us += t_sort.elapsed().as_micros() as u64;
        self.set_translucent_order(coord, order);
        self.mesh_group_scratch = grouped;
        Ok(())
    }

    /// Re-derive `translucent_orders` for a section whose opaque CPU
    /// payloads were released to VRAM. `mesh_cache.mesh(coord)` already
    /// holds the kept translucent quads in the new back-to-front order; the
    /// [`WorldState::released_translucent_slots`] map translates each kept
    /// quad back to its index in the grouped mesh the GPU uploaded, so the
    /// emitted order still indexes the VRAM-resident packed mesh. When the
    /// release bypassed [`WorldState::release_uploaded_section_cpu_copies`]
    /// no slot map exists and the previous order is kept — it still indexes
    /// real translucent quads, only its ordering is stale.
    fn refresh_released_translucent_order(&mut self, coord: SectionCoord) {
        let Some(slots) = self.released_translucent_slots.get(&coord) else {
            return;
        };
        let kept = self.mesh_cache.mesh(coord).unwrap_or(&[]);
        let order = kept
            .iter()
            .map(|quad| {
                slots
                    .get(&translucent_slot_key(quad))
                    .copied()
                    .unwrap_or(u32::MAX)
            })
            .collect();
        self.set_translucent_order(coord, order);
    }

    /// Visibility-graph nodes for `GraphCuller::search`: every loaded
    /// section — including uniform-air sections, which propagate sight but
    /// are never renderable — with its 6x6 face-reachability mask and
    /// renderable flag.
    pub fn section_graphs(&self) -> impl Iterator<Item = (SectionCoord, SectionGraph)> + '_ {
        self.visibility.iter().map(|(&coord, &entry)| {
            (
                coord,
                SectionGraph {
                    through: entry.faces.bits(),
                    renderable: entry.renderable,
                },
            )
        })
    }

    /// Lazy-cave-meshing wanted set (Megu Settings → Video → Lazy Cave
    pub fn mesh_wanted_sections(
        &self,
        camera_position: [f32; 3],
    ) -> Option<BTreeSet<SectionCoord>> {
        if self.visibility.is_empty() {
            return None;
        }
        const WANTED_PROTRUSION_SCAN_BLOCKS: u8 = 16;
        let camera_section = SectionCoord(
            (camera_position[0] / 16.0).floor() as i32,
            (camera_position[1] / 16.0).floor() as i32,
            (camera_position[2] / 16.0).floor() as i32,
        );
        // Camera outside loaded visibility grid has no occlusion evidence; admit all sections.
        if !self.visibility.contains_key(&camera_section) {
            return None;
        }
        let camera_key = SectionKey {
            dim: DimIndex::OVERWORLD,
            cx: camera_section.0,
            sy: camera_section.1,
            cz: camera_section.2,
        };
        // Node lookup mirrors the renderer's `meta` closure: cached portal bits
        // from the visibility graph plus build-measured protrusion metadata —
        // queried lazily so BFS never materializes an O(loaded_sections) map.
        let meta = |key: SectionKey| -> Option<SectionRenderMetadata> {
            let coord = SectionCoord(key.cx, key.sy, key.cz);
            if let Some(&entry) = self.visibility.get(&coord) {
                let mut m = self.mesh_cache.render_meta(coord).unwrap_or_default();
                m.vis_bits = entry.vis_bits;
                return Some(m);
            }
            if key == camera_key {
                // The camera seed expands unconditionally — open air
                // when no graph covers it, like the renderer's seed.
                return Some(SectionRenderMetadata {
                    vis_bits: SectionVisBits::ALL,
                    ..SectionRenderMetadata::default()
                });
            }
            None
        };
        let mut scratch = BfsScratch::default();
        let mut reached = Vec::new();
        bfs_visible_sections(
            camera_key,
            meta,
            WANTED_PROTRUSION_SCAN_BLOCKS,
            &mut scratch,
            &mut reached,
        );
        let mut wanted = BTreeSet::new();
        for key in reached {
            let coord = SectionCoord(key.cx, key.sy, key.cz);
            // An untracked camera seed counts as wanted — its section may
            // hold blocks the graph never recorded.
            let renderable = self
                .visibility
                .get(&coord)
                .map(|entry| entry.renderable)
                .unwrap_or(true);
            if !renderable {
                continue;
            }
            wanted.insert(coord);
            for dy in -1..=1 {
                for dz in -1..=1 {
                    for dx in -1..=1 {
                        if dx == 0 && dy == 0 && dz == 0 {
                            continue;
                        }
                        wanted.insert(SectionCoord(coord.0 + dx, coord.1 + dy, coord.2 + dz));
                    }
                }
            }
        }
        Some(wanted)
    }

    /// Direction-bucket ranges for one section, in grouped packed-vertex
    /// order. `None` until the section's first rebuild.
    pub fn direction_buckets(&self, coord: SectionCoord) -> Option<DirectionBuckets> {
        self.direction_buckets.get(&coord).copied()
    }

    /// The render descriptor the mesh build measured for one section:
    /// protrusion span and non-axis-geometry flag the renderer's cull and
    /// draw-bucket planners consume. `None` until the section's first
    /// rebuild.
    pub fn section_render_meta(&self, coord: SectionCoord) -> Option<SectionRenderMetadata> {
        self.mesh_cache.render_meta(coord)
    }

    /// Shared render-region arena for multi-draw command batching.
    pub fn render_regions(&self) -> &RenderRegions {
        &self.render_regions
    }

    /// Mesh `Section`s of one loaded chunk column, bottom to top, ready for
    /// `summarize_column` LOD ingestion. `None` when the column is not
    /// loaded.
    pub fn column_sections(&self, cx: i32, cz: i32) -> Option<Vec<Section>> {
        let column = self.columns.get(&(cx, cz))?;
        let min_sy = self.dimension.min_section_y();
        Some(
            column
                .sections
                .iter()
                .enumerate()
                .map(|(index, section)| {
                    let coord = SectionCoord(cx, min_sy + index as i32, cz);
                    section.to_mesh_section(
                        &self.blocks,
                        self.dynamic_overlay(coord),
                        &self.biome_tint_ring(coord),
                    )
                })
                .collect(),
        )
    }

    /// Packed 16-byte vertices for one section — the per-coordinate
    /// counterpart of [`packed_meshes`](Self::packed_meshes) that avoids
    /// materializing a lookup table per frame.
    pub fn packed_mesh(&self, coord: SectionCoord) -> Option<&[PackedVertex]> {
        self.packed_meshes.get(&coord).map(Vec::as_slice)
    }

    /// Digest computed at pack time for the section's packed vertex bytes.
    pub fn packed_mesh_digest(&self, coord: SectionCoord) -> Option<u64> {
        self.packed_mesh_digests.get(&coord).copied()
    }

    /// Iterate rebuilt sections as `(coord, packed 16-byte vertices)` for the
    /// software rasterizer. Four vertices per quad, corner order preserved,
    /// quads in direction-bucket grouped order.
    pub fn packed_meshes(&self) -> impl Iterator<Item = (SectionCoord, &[PackedVertex])> {
        self.packed_meshes
            .iter()
            .map(|(coord, verts)| (*coord, verts.as_slice()))
    }

    /// `sort_translucent` quad indices for one section, back-to-front over the
    /// grouped packed-vertex order.
    pub fn translucent_order(&self, coord: SectionCoord) -> Option<&[u32]> {
        self.translucent_orders.get(&coord).map(Vec::as_slice)
    }

    /// O(1) mesh-change detection for `client-gpu`: the last mesh-content
    /// revision issued for `coord`, bumped on every rebuild or translucent
    /// re-sort. `None` when the section is not loaded or was never meshed.
    /// Replaces byte-comparing `PackedVertex` slices with one `u64` compare.
    pub fn section_mesh_revision(&self, coord: SectionCoord) -> Option<u64> {
        self.section_mesh_revisions.get(&coord).copied()
    }

    /// Heap bytes held by the local `LightEngine` (0 when absent).
    /// Columns are fed on load and released on [`Self::unload_chunk`], so
    /// this tracks the loaded column working set rather than travel distance.
    pub fn light_engine_heap_bytes(&self) -> usize {
        self.light_engine.as_ref().map_or(0, LightEngine::heap_bytes)
    }

    /// Chunk columns held by the local `LightEngine` (0 when absent).
    pub fn light_engine_loaded_chunk_count(&self) -> usize {
        self.light_engine
            .as_ref()
            .map_or(0, LightEngine::loaded_chunk_count)
    }

    /// Dense block-array bytes still retained by the mesh cache.
    pub fn mesh_cache_dense_bytes(&self) -> usize {
        self.mesh_cache.mesh_cache_dense_bytes()
    }

    /// Number of sections still holding their CPU `Vec<PackedVertex>` copy.
    /// Sections released through
    /// [`release_uploaded_section_cpu_copies`](Self::release_uploaded_section_cpu_copies)
    /// and sections not yet meshed are not counted.
    pub fn packed_mesh_count(&self) -> usize {
        self.packed_meshes.len()
    }

    /// Metadata kept for a section whose opaque CPU quads were released
    /// after VRAM upload; `None` while the full CPU mesh is still held.
    /// See [`MeshCache::released_mesh_meta`].
    pub fn released_mesh_meta(&self, coord: SectionCoord) -> Option<&ReleasedMeshMeta> {
        self.mesh_cache.released_mesh_meta(coord)
    }

    /// Post-upload zero-duplication release: once `coord`'s mesh has been
    /// committed to VRAM by `GpuRenderer`, drop every CPU copy whose data the
    /// shaped/greedy GPU entries now own — opaque quads, packed vertices,
    /// baked terrain faces and unpacked shaped quads. The translucent re-sort
    /// tail, mesh revision and released meta stay intact. Callers drain
    /// `GpuRenderer::take_uploaded_section_coords` after the upload commits,
    /// so shaped geometry has already been synced into the shaped terrain bank
    /// before these CPU sidecars are dropped. Returns the freed CPU byte count.
    pub fn release_uploaded_section_cpu_copies(&mut self, coord: SectionCoord) -> usize {
        // Capture the translucent-quad -> grouped-index map only on the
        // first release, while the full mesh is still resident:
        // `mesh(coord)` shrinks to the kept translucent quads afterwards.
        if self.mesh_cache.released_mesh_meta(coord).is_none() {
            if let Some(quads) = self.mesh_cache.mesh(coord) {
                if quads.iter().any(quad_is_translucent) {
                    let (grouped, _) = DirectionBuckets::group(quads);
                    let slots: megu_core::hash::FastHashMap<TranslucentSlotKey, u32> = grouped
                        .iter()
                        .enumerate()
                        .filter(|(_, quad)| quad_is_translucent(quad))
                        .map(|(index, quad)| (translucent_slot_key(quad), index as u32))
                        .collect();
                    self.released_translucent_slots.insert(coord, slots);
                }
            }
        }
        let was_unreleased = self.mesh_cache.released_mesh_meta(coord).is_none();
        let quad_bytes = self.mesh_cache.release_uploaded_opaque_cpu_mesh(coord);
        let packed_bytes = if self.mesh_cache.released_mesh_meta(coord).is_some() {
            self.packed_mesh_digests.remove(&coord);
            self.render_regions.remove(coord);
            self.take_packed_mesh(coord)
                .map_or(0, |verts| verts.len() * std::mem::size_of::<PackedVertex>())
        } else {
            0
        };
        // Only drop the shaped sidecars when this call actually released the
        // uploaded payload — either fresh release meta or freed bytes. A second
        // drain or a re-dirty section must never delete freshly derived CPU
        // faces for an upload that has not happened yet. `release_uploaded_opaque_cpu_mesh`
        // already dropped its own `Arc<Vec<BakedTerrainFace>>` reference, so
        // removing `baked_terrain` frees the faces' allocation outright.
        let release_effective = (was_unreleased
            && self.mesh_cache.released_mesh_meta(coord).is_some())
            || quad_bytes + packed_bytes > 0;
        let shaped_bytes = if release_effective {
            let baked_bytes = self
                .baked_terrain
                .remove(&coord)
                .map_or(0, |faces| faces.len() * std::mem::size_of::<BakedTerrainFace>());
            let unpacked_bytes = self
                .unpacked_terrain
                .remove(&coord)
                .map_or(0, |quads| quads.len() * std::mem::size_of::<Quad>());
            baked_bytes + unpacked_bytes
        } else {
            0
        };
        quad_bytes + packed_bytes + shaped_bytes
    }

    /// Full rescan of the live renderer totals from the per-section maps.
    ///
    /// Every other site maintains the totals incrementally through
    /// [`Self::set_quad_count`], [`Self::set_packed_mesh`],
    /// [`Self::set_translucent_order`] and [`Self::drop_live_totals`], so this
    /// stays the reset-time authority (and the invariant the incremental paths
    /// are tested against) rather than a per-unload cost.
    fn recompute_live_totals(&mut self) {
        self.metrics.total_quads = self.quad_counts.values().sum();
        self.metrics.packed_vertices = self.packed_meshes.values().map(Vec::len).sum();
        self.metrics.translucent_quads = self.translucent_orders.values().map(Vec::len).sum();
    }

    /// Store `coord`'s grouped quad count, keeping `metrics.total_quads` exact.
    fn set_quad_count(&mut self, coord: SectionCoord, count: usize) {
        if let Some(previous) = self.quad_counts.insert(coord, count) {
            self.metrics.total_quads = self.metrics.total_quads.saturating_sub(previous);
        }
        self.metrics.total_quads += count;
    }

    /// Store `coord`'s packed vertex buffer, keeping `metrics.packed_vertices`
    /// exact.
    fn set_packed_mesh(&mut self, coord: SectionCoord, packed: Vec<PackedVertex>) {
        let vertices = packed.len();
        let metrics = &mut self.metrics;
        if let Some(previous) = self.packed_meshes.insert(coord, packed) {
            metrics.packed_vertices = metrics.packed_vertices.saturating_sub(previous.len());
        }
        metrics.packed_vertices += vertices;
    }

    /// Remove and return `coord`'s packed vertex buffer, keeping
    /// `metrics.packed_vertices` exact.
    fn take_packed_mesh(&mut self, coord: SectionCoord) -> Option<Vec<PackedVertex>> {
        let packed = self.packed_meshes.remove(&coord)?;
        self.metrics.packed_vertices = self.metrics.packed_vertices.saturating_sub(packed.len());
        Some(packed)
    }

    /// Store `coord`'s translucent draw order, keeping
    /// `metrics.translucent_quads` exact.
    fn set_translucent_order(&mut self, coord: SectionCoord, order: Vec<u32>) {
        let quads = order.len();
        let metrics = &mut self.metrics;
        if let Some(previous) = self.translucent_orders.insert(coord, order) {
            metrics.translucent_quads = metrics.translucent_quads.saturating_sub(previous.len());
        }
        metrics.translucent_quads += quads;
    }

    /// Drop every live-total contribution `coord` owns: its grouped quad count,
    /// its packed vertices and its translucent order. Used by
    /// [`Self::remove_section_mesh`], which is the single removal path for a
    /// section's artifacts.
    fn drop_live_totals(&mut self, coord: SectionCoord) {
        let metrics = &mut self.metrics;
        if let Some(quads) = self.quad_counts.remove(&coord) {
            metrics.total_quads = metrics.total_quads.saturating_sub(quads);
        }
        if let Some(packed) = self.packed_meshes.remove(&coord) {
            metrics.packed_vertices = metrics.packed_vertices.saturating_sub(packed.len());
        }
        if let Some(order) = self.translucent_orders.remove(&coord) {
            metrics.translucent_quads = metrics.translucent_quads.saturating_sub(order.len());
        }
    }

    pub fn collect_collision_aabbs(&self, sweep: Aabb) -> Vec<Aabb> {
        // `as i32` saturates at the extremes; saturating ±1 keeps the bound
        // arithmetic from overflowing (and wrapping the range empty in
        // release while panicking in debug).
        let min_x = (sweep.min[0].floor() as i32).saturating_sub(1);
        let max_x = (sweep.max[0].floor() as i32).saturating_add(1);
        let min_y = (sweep.min[1].floor() as i32).saturating_sub(1);
        let max_y = (sweep.max[1].floor() as i32).saturating_add(1);
        let min_z = (sweep.min[2].floor() as i32).saturating_sub(1);
        let max_z = (sweep.max[2].floor() as i32).saturating_add(1);

        let mut shapes = Vec::new();
        let mut cached = None;
        for bx in min_x..=max_x {
            for bz in min_z..=max_z {
                for by in min_y..=max_y {
                    if let Some(state) = self.get_block_state_column_cached(bx, by, bz, &mut cached)
                    {
                        if state != 0 {
                            self.blocks
                                .push_collision_aabbs(state, bx, by, bz, &mut shapes);
                        }
                    }
                }
            }
        }
        shapes
    }

    pub fn fluid_cell_at(&self, x: i32, y: i32, z: i32) -> FluidCell {
        self.get_block_state(x, y, z)
            .map(|s| self.blocks.fluid_cell(s))
            .unwrap_or_default()
    }

    /// Standing eye height in Protocol 767 registry order (the same vanilla
    /// dimensions as `src/entity_registry.rs`), adjusted for tracked poses.
    pub fn entity_eye_height(&self, eid: i32) -> Option<f32> {
        const EYES: [f32; 130] = [
            0.36, 0.425, 0.26, 1.7775, 0.13, 0.2751, 0.45, 0.3, 1.53, 0.0, 0.5625, 1.74, 1.3452,
            0.0, 2.275, 0.35, 0.45, 0.5625, 0.595, 0.644, 0.195, 0.595, 1.3, 1.445, 0.3, 1.425,
            0.85, 1.74, 0.2125, 0.99875, 1.7, 6.8, 0.2125, 2.55, 0.13, 1.6575, 0.68, 0.2125, 0.425,
            0.2125, 0.83300006, 0.2125, 0.4, 0.425, 0.595, 2.6, 10.44, 0.0, 0.4, 1.105, 0.425,
            1.19, 0.595, 1.52, 1.74, 1.6575, 0.0, 2.295, 0.2125, 0.0, 0.0, 0.2125, 0.85, 0.0625,
            0.0, 1.7765, 0.2125, 0.325, 0.0, 0.595, 1.3, 1.52, 0.595, 0.425, 1.0625, 0.54, 0.175,
            0.765, 1.79, 1.79, 1.6575, 1.19, 0.2125, 0.455, 0.425, 1.8700001, 0.26, 1.235, 0.5,
            0.265625, 0.13, 1.74, 1.52, 0.325, 0.265625, 1.05, 1.7, 0.2125, 0.595, 0.13, 0.65, 0.4,
            1.74, 1.445, 0.19500001, 0.0, 0.15, 0.595, 1.7765, 0.13, 0.26, 0.34, 0.51875, 1.62,
            1.6575, 1.62, 2.4650001, 0.0, 1.62, 2.9750001, 2.1, 0.265625, 0.68, 1.19, 1.74, 1.52,
            1.74, 1.79, 1.62, 0.2125,
        ];
        let entity = self.entities.get(&eid)?;
        if protocol_767_entity_name(entity.entity_type) == Some("minecraft:player") {
            use megu_core::pose_ray::PlayerPoseKind;
            let pose = match self.entity_poses.get(&eid) {
                Some(1) => PlayerPoseKind::FallFlying,
                Some(2) => PlayerPoseKind::Sleeping,
                Some(3) => PlayerPoseKind::Swimming,
                Some(4) => PlayerPoseKind::SpinAttack,
                Some(5) => PlayerPoseKind::Crouching,
                Some(7) => PlayerPoseKind::Dying,
                _ => PlayerPoseKind::Standing,
            };
            return Some(pose.dimensions().eye_height);
        }
        let height = EYES
            .get(entity.entity_type as usize)
            .copied()
            .unwrap_or(1.53);
        let scale = if self
            .entity_visual_state(eid)
            .is_some_and(|visual| visual.is_baby)
        {
            0.5
        } else {
            1.0
        };
        Some(height * scale)
    }

    /// Vanilla `Entity.isPassenger()` for one tracked entity: whether a
    /// `set_passengers` record lists it as a rider. The server owns the
    /// relationship, and [`Self::passengers`] stores it vehicle-first, so the
    /// inverse is one bounded scan of the mounts in view.
    pub fn entity_is_passenger(&self, eid: i32) -> bool {
        self.passengers
            .values()
            .any(|riders| riders.contains(&eid))
    }

    /// Return the typed visual projection of one tracked entity.
    pub fn entity_visual_state(&self, eid: i32) -> Option<EntityVisualState> {
        let entity = self.entities.get(&eid)?;
        let meta = EntityMetadataView(self.entity_metadata.get(&eid).map(Vec::as_slice));
        let flags = meta.byte(ENTITY_META_FLAGS).unwrap_or(0);
        let entity_name = protocol_767_entity_name(entity.entity_type).unwrap_or("");
        let mut visual = EntityVisualState {
            on_fire: flags & ENTITY_FLAG_ON_FIRE != 0,
            crouching: flags & ENTITY_FLAG_CROUCHING != 0,
            sprinting: flags & ENTITY_FLAG_SPRINTING != 0,
            swimming: flags & ENTITY_FLAG_SWIMMING != 0,
            invisible: flags & ENTITY_FLAG_INVISIBLE != 0,
            glowing: flags & ENTITY_FLAG_GLOWING != 0,
            is_baby: BABY_ENTITY_TYPES.contains(&entity_name)
                && meta.bool(AGEABLE_META_BABY).unwrap_or(false),
            health: meta.finite_float(LIVING_META_HEALTH),
            pose: self.entity_poses.get(&eid).copied(),
            hurt_ticks: entity.hurt_ticks,
            swing_ticks: self.entity_animation_ticks.get(&eid).copied().unwrap_or(0),
            ..EntityVisualState::default()
        };
        match entity_name {
            "minecraft:player" => {
                if let Some(mask) = meta.byte(PLAYER_META_MODE_CUSTOMISATION) {
                    visual.skin_layers_mask = mask;
                }
                if let Some(hand) = meta.byte(PLAYER_META_MAIN_HAND) {
                    visual.main_hand_right = hand != 0;
                }
            }
            "minecraft:sheep" => {
                if let Some(wool) = meta.byte(SHEEP_META_WOOL) {
                    visual.sheep_color = Some(wool & 0x0f);
                    visual.sheep_sheared = Some(wool & 0x10 != 0);
                }
            }
            "minecraft:creeper" => {
                visual.creeper_state = meta.varint(CREEPER_META_STATE);
                visual.creeper_charged = meta.bool(CREEPER_META_CHARGED);
            }
            "minecraft:villager" => {
                // `cmk`'s `DATA_VILLAGER_DATA` sits at 18: `bsl` owns the baby
                // flag at 16 and `cmf` the unhappy counter at 17.
                if let Some(crate::protocol::DecodedEntityMetadataValue::VillagerData {
                    kind,
                    profession,
                    level,
                }) = meta.get(VILLAGER_META_DATA)
                {
                    visual.villager_data = Some((*kind, *profession, *level));
                }
            }
            "minecraft:shulker" => {
                // `ckj` allocates ATTACH_FACE=16, PEEK=17, COLOR=18 in clinit
                // order; index 18 is the colour byte, not the peek amount.
                visual.shulker_peek = meta.byte(SHULKER_META_PEEK);
            }
            "minecraft:wither" => {
                // `ciu` allocates TARGET_A/B/C at 16..=18 and ID_INV last at 19.
                visual.wither_invul_ticks = meta.varint(WITHER_META_INVUL);
            }
            "minecraft:warden" => {
                visual.warden_anger = meta.varint(WARDEN_META_ANGER);
            }
            "minecraft:enderman" => {
                visual.enderman_carried_block = meta.block_state(ENDERMAN_META_CARRIED_BLOCK);
            }
            "minecraft:item" => {
                if let Some(crate::protocol::DecodedEntityMetadataValue::ItemStack(stack)) =
                    meta.get(ITEM_ENTITY_META_STACK)
                {
                    visual.dropped_item_stack = Some(stack.clone());
                }
            }
            "minecraft:tnt" => {
                visual.tnt_fuse = meta.varint(TNT_META_FUSE);
                visual.tnt_block_state = meta.block_state(TNT_META_BLOCK_STATE);
            }
            "minecraft:wolf" => {
                visual.tame = meta
                    .byte(TAMABLE_META_FLAGS)
                    .map(|bits| bits & TAMABLE_FLAG_TAME != 0);
                visual.collar_color = meta.varint(WOLF_META_COLLAR);
                if let Some(crate::protocol::DecodedEntityMetadataValue::WolfVariant(id)) =
                    meta.get(WOLF_META_VARIANT)
                {
                    visual.mob_variant = Some(*id);
                }
            }
            "minecraft:cat" => {
                visual.tame = meta
                    .byte(TAMABLE_META_FLAGS)
                    .map(|bits| bits & TAMABLE_FLAG_TAME != 0);
                visual.collar_color = meta.varint(CAT_META_COLLAR);
                if let Some(crate::protocol::DecodedEntityMetadataValue::CatVariant(id)) =
                    meta.get(CAT_META_VARIANT)
                {
                    visual.mob_variant = Some(*id);
                }
            }
            "minecraft:parrot" => {
                visual.tame = meta
                    .byte(TAMABLE_META_FLAGS)
                    .map(|bits| bits & TAMABLE_FLAG_TAME != 0);
                visual.mob_variant = meta.varint(PARROT_META_VARIANT);
            }
            "minecraft:fox" | "minecraft:rabbit" | "minecraft:axolotl" => {
                visual.mob_variant = meta.varint(MOB_META_VARIANT_17);
            }
            "minecraft:frog" => {
                if let Some(crate::protocol::DecodedEntityMetadataValue::FrogVariant(id)) =
                    meta.get(MOB_META_VARIANT_17)
                {
                    visual.mob_variant = Some(*id);
                }
            }
            "minecraft:horse" => {
                visual.horse_variant = meta.varint(HORSE_META_VARIANT);
            }
            "minecraft:mooshroom" => {
                visual.mob_variant_text = meta.string(MOB_META_VARIANT_17);
            }
            "minecraft:tropical_fish" => {
                visual.tropical_fish_variant = meta.varint(MOB_META_VARIANT_17);
            }
            "minecraft:item_frame" | "minecraft:glow_item_frame" => {
                visual.item_frame = Some(item_frame_visual(
                    meta.get(ITEM_FRAME_META_ITEM),
                    meta.varint(ITEM_FRAME_META_ROTATION),
                ));
            }
            "minecraft:boat" | "minecraft:chest_boat" => {
                visual.mob_variant = meta.varint(BOAT_META_TYPE);
            }
            _ => {}
        }
        Some(visual)
    }

    /// Return typed block-entity state, combining parsed NBT with the newest matching block event.
    pub fn block_entity_visual_state(&self, pos: [i32; 3]) -> Option<BlockEntityVisualState> {
        let tracked = self.block_entities.get(&pos);
        let nbt = self.block_entity_visual_nbt.get(&pos);
        let event = self
            .block_events
            .iter()
            .rev()
            .find(|(event_pos, _, _, _)| *event_pos == pos);
        let action = event.map(|(_, action, _, _)| *action);
        let parameter = event.map(|(_, _, parameter, _)| *parameter).unwrap_or(0);
        let block_name = self
            .get_block_state(pos[0], pos[1], pos[2])
            .and_then(|state| self.blocks.state_name(state))
            .or_else(|| {
                event
                    .and_then(|(_, _, _, block_type)| u32::try_from(*block_type).ok())
                    .and_then(|state| self.blocks.state_name(state))
            })
            .unwrap_or("");
        let block_base_name = block_state_base_name(block_name);
        let Some(tracked) = tracked else {
            return block_base_name
                .contains("piston")
                .then(|| BlockEntityVisualState::Piston {
                    extending: action == Some(0),
                    facing: parameter,
                });
        };
        let id_tail = protocol_767_visual_block_entity(tracked.kind)
            .or_else(|| nbt.and_then(|value| nbt_string(value, "id")?.rsplit(':').next()))
            .unwrap_or("");
        Some(block_entity_visual_from(
            id_tail,
            block_base_name,
            nbt,
            action,
            parameter,
        ))
    }

    /// The block-state and decoded-NBT summary for the block entity at `pos`.
    ///
    /// [`Self::block_entity_visual_state`] answers the client-only renderer
    /// families; this transports what those never carried — the owning state's
    /// `has_book`/`facing`/`part`/`rotation`, both sign faces, the campfire's
    /// four slots, the banner's pattern layers and the beacon's stained-glass
    /// beam. `None` means no block entity is tracked at `pos`, or its family has
    /// no snapshot lane.
    pub fn block_entity_visual_snapshot(&self, pos: [i32; 3]) -> Option<BlockEntityVisualSnapshot> {
        let tracked = self.block_entities.get(&pos)?;
        let nbt = self.block_entity_visual_nbt.get(&pos);
        let state_name = self
            .get_block_state(pos[0], pos[1], pos[2])
            .and_then(|state| self.blocks.state_name(state))
            .unwrap_or("");
        let nbt_id = nbt
            .and_then(|value| nbt_string(value, "id"))
            .and_then(|id| id.rsplit(':').next())
            .map(str::to_owned);
        let id_tail = protocol_767_snapshot_block_entity(tracked.kind)
            .map(str::to_owned)
            .or(nbt_id)
            .unwrap_or_default();
        block_entity_snapshot_from(&id_tail, state_name, nbt, visual_facts::active(), || {
            self.beacon_beam_snapshot(pos)
        })
    }

    /// The beacon beam's `(height, diffuse colour)` runs above `pos`, walked up
    /// the stained glass column `BeaconRenderer` reads.
    fn beacon_beam_snapshot(&self, pos: [i32; 3]) -> Vec<(i32, [f32; 3])> {
        let top = i64::from(self.dimension.min_y) + i64::from(self.dimension.height);
        let top = i32::try_from(top).unwrap_or(i32::MAX);
        beacon_beam_sections(
            pos[1],
            top,
            |y| {
                self.get_block_state(pos[0], y, pos[2])
                    .and_then(|state| self.blocks.state_name(state))
                    .map(str::to_owned)
            },
            visual_facts::active(),
        )
    }

    /// Queue the sound one `level_event` starts via `assets/level_event_sounds_1211.json`.
    fn push_level_event_sound_cue(&mut self, event: i32, pos: [i32; 3], data: i32, global: bool) {
        if let Some(cue) = crate::level_event_sounds::active().and_then(|f| f.cue(event, pos, data, global)) {
            push_bounded(&mut self.level_event_sound_cues, cue, 64);
        }
    }

    /// Project a retained `level_event` into the typed visual enum.
    pub fn visual_level_events(
        &self,
    ) -> impl Iterator<Item = (VisualLevelEvent, [i32; 3], bool)> + '_ {
        self.level_events
            .iter()
            .map(|(event, pos, data, global)| (visual_level_event(*event, *data), *pos, *global))
    }

    /// Unified ingestion for decoded Protocol 767 play events. The family
    /// handlers below route chunk/block, entity, container, environment and
    /// combat/effect payloads into the live [`WorldState`] deterministically.
    /// Player/session concerns (teleport, health, chat, HUD, settings) and
    /// unrecognized payloads are acknowledged and ignored; the caller keeps
    /// owning those.
    pub fn apply_play_event(&mut self, event: &PlayEvent) -> Result<(), String> {
        // Families are tried in order and the first owner wins, so no family
        // has to restate the whole envelope to prove it handled the event.
        let _ = self.apply_chunk_play_event(event)?
            || self.apply_entity_play_event(event)?
            || self.apply_container_play_event(event)?
            || self.apply_world_play_event(event)?
            || self.apply_combat_play_event(event)?
            || self.apply_map_and_scoreboard_event(event)?;
        Ok(())
    }

    /// [`Self::apply_play_event`] with the `respawn` `data_kept` bitset
    /// threaded through to [`Self::respawn_with_data_kept`]. Every other
    /// event keeps the ordinary path.
    pub fn apply_play_event_with_respawn_data(
        &mut self,
        event: &PlayEvent,
        respawn_data_kept: u8,
    ) -> Result<(), String> {
        if let PlayEvent::Respawn { dimension, game_mode } = event {
            self.respawn_with_data_kept(dimension.clone(), respawn_data_kept);
            self.game_mode = Some(*game_mode);
            return Ok(());
        }
        self.apply_play_event(event)
    }

    /// Chunk / block / light: column ingest, light and block edits, chunk
    /// unload, explosion removals and biome re-paints.
    fn apply_chunk_play_event(&mut self, event: &PlayEvent) -> Result<bool, String> {
        match event {
            PlayEvent::ChunkData(chunk) => self.apply_chunk_borrowed(chunk)?,
            PlayEvent::UpdateLight { cx, cz, light } => self.apply_light_update(*cx, *cz, light)?,
            PlayEvent::BlockUpdate { pos, state_id } => self.apply_block_update(*pos, *state_id)?,
            PlayEvent::SectionBlocksUpdate(updates) => self.apply_block_updates(updates)?,
            PlayEvent::UnloadChunk { cx, cz } => self.unload_chunk(*cx, *cz),
            PlayEvent::Explosion {
                x, y, z, records, ..
            } => {
                self.apply_explosion_removals(*x, *y, *z, records)?;
            }
            PlayEvent::ChunksBiomes { chunks } => self.apply_chunks_biomes(chunks),
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Live entities: spawn/despawn, movement, rotation, metadata, attributes,
    /// passengers, links and equipment.
    fn apply_entity_play_event(&mut self, event: &PlayEvent) -> Result<bool, String> {
        match event {
            PlayEvent::AddEntity {
                eid,
                uuid,
                entity_type,
                x,
                y,
                z,
                pitch,
                yaw,
                head_yaw,
                vx,
                vy,
                vz,
                data,
                ..
            } => {
                // Bounded: a full table ignores excess spawns; re-spawning a
                // tracked id replaces its row without growing the map.
                if has_capacity(&self.entities, eid, MAX_TRACKED_ENTITIES) {
                    let pos = [clean_f64(*x), clean_f64(*y), clean_f64(*z)];
                    let entity = TrackedEntity {
                        eid: *eid,
                        uuid: *uuid,
                        entity_type: *entity_type,
                        pos_q: pos.map(quantize_pos_4096),
                        pos,
                        vel: [clean_f64(*vx), clean_f64(*vy), clean_f64(*vz)],
                        yaw_deg: clean_f32(*yaw),
                        pitch_deg: clean_f32(*pitch),
                        head_yaw_deg: clean_f32(*head_yaw),
                        on_ground: false,
                        hurt_ticks: 0,
                        last_animation: None,
                        equipment_slots: 0,
                        spawn_data: *data,
                        projectile_acceleration: 0.0,
                    };
                    self.entities.insert(*eid, entity);
                }
            }
            PlayEvent::AddExperienceOrb {
                eid,
                x,
                y,
                z,
                amount,
            } => {
                if has_capacity(&self.experience_orbs, eid, MAX_TRACKED_ENTITIES) {
                    let pos = [clean_f64(*x), clean_f64(*y), clean_f64(*z)];
                    self.experience_orbs.insert(
                        *eid,
                        TrackedExperienceOrb {
                            eid: *eid,
                            pos_q: pos.map(quantize_pos_4096),
                            pos,
                            vel: [0.0; 3],
                            amount: *amount,
                            on_ground: false,
                        },
                    );
                }
            }
            PlayEvent::SetCamera { eid } => {
                self.camera_entity_id =
                    Some(*eid).filter(|id| Some(*id) != self.local_player_entity_id);
            }
            PlayEvent::RemoveEntities { eids } => {
                for &eid in eids {
                    self.forget_entity(eid);
                }
            }
            PlayEvent::MoveEntityPos {
                eid,
                dx,
                dy,
                dz,
                on_ground,
            } => {
                self.move_tracked_entity(*eid, [*dx, *dy, *dz], None, *on_ground);
            }
            PlayEvent::MoveEntityPosRot {
                eid,
                dx,
                dy,
                dz,
                yaw,
                pitch,
                on_ground,
            } => {
                self.move_tracked_entity(*eid, [*dx, *dy, *dz], Some((*yaw, *pitch)), *on_ground);
            }
            PlayEvent::MoveEntityRot {
                eid,
                yaw,
                pitch,
                on_ground,
            } => {
                self.move_tracked_entity(*eid, [0.0; 3], Some((*yaw, *pitch)), *on_ground);
            }
            PlayEvent::TeleportEntity {
                eid,
                x,
                y,
                z,
                yaw,
                pitch,
                on_ground,
            } => {
                self.teleport_tracked_entity(*eid, [*x, *y, *z], *yaw, *pitch, *on_ground);
            }
            PlayEvent::RotateHead { eid, head_yaw } => {
                if let Some(entity) = self.entities.get_mut(eid) {
                    entity.head_yaw_deg = clean_f32(*head_yaw);
                }
            }
            PlayEvent::SetEntityMotion { eid, vx, vy, vz } => {
                let vel = [clean_f64(*vx), clean_f64(*vy), clean_f64(*vz)];
                if let Some(entity) = self.entities.get_mut(eid) {
                    entity.vel = vel;
                } else if let Some(orb) = self.experience_orbs.get_mut(eid) {
                    orb.vel = vel;
                }
            }
            PlayEvent::SetProjectilePower { eid, acceleration } => {
                if let Some(entity) = self.entities.get_mut(eid) {
                    entity.projectile_acceleration = clean_f64(*acceleration);
                }
            }
            PlayEvent::SetEntityData { eid, raw_entries } => {
                self.apply_entity_metadata(*eid, raw_entries)?;
            }
            PlayEvent::UpdateAttributes { eid, attributes } => {
                if let Some(existing) = self.entity_attributes.get_mut(eid) {
                    for attr in attributes {
                        if let Some(slot) = existing.iter_mut().find(|a| a.attribute == attr.attribute) { *slot = attr.clone(); } else { existing.push(attr.clone()); }
                    }
                } else {
                    bounded_insert(&mut self.entity_attributes, *eid, attributes.clone(), MAX_TRACKED_ENTITIES);
                }
            }
            PlayEvent::SetPassengers { vehicle, passengers } => bounded_insert(&mut self.passengers, *vehicle, passengers.clone(), MAX_TRACKED_ENTITIES),
            PlayEvent::SetEntityLink {
                source,
                destination,
            } => {
                // `ClientboundSetEntityLinkPacket`: destId <= 0 detaches.
                if *destination <= 0 {
                    self.entity_links.remove(source);
                } else {
                    bounded_insert(&mut self.entity_links, *source, *destination, MAX_TRACKED_ENTITIES);
                }
            }
            PlayEvent::SetEquipment { eid, entries } => {
                if let Some(entity) = self.entities.get_mut(eid) {
                    for entry in entries {
                        if entry.slot < 8 {
                            entity.equipment_slots |= 1u8 << entry.slot;
                        }
                        if entry.slot <= 6
                            && has_capacity(&self.entity_equipment, &(*eid, entry.slot), 4096)
                        {
                            self.entity_equipment
                                .insert((*eid, entry.slot), entry.item_wire.clone());
                        }
                    }
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Containers / inventory: screen open-close, property updates and
    /// merchant offers.
    fn apply_container_play_event(&mut self, event: &PlayEvent) -> Result<bool, String> {
        match event {
            PlayEvent::OpenScreen { .. } => {
                self.merchant_panels.clear();
                self.container_properties.retain(|(id, _), _| *id == 0);
            }
            PlayEvent::HorseScreenOpen { .. } => {
                // Mount inventories share `open_screen` window cleanup.
                self.merchant_panels.clear();
                self.container_properties.retain(|(id, _), _| *id == 0);
            }
            PlayEvent::ContainerClose { window_id } => {
                self.merchant_panels.remove(window_id);
                self.container_properties
                    .retain(|(id, _), _| id != window_id);
            }
            PlayEvent::ContainerSetData {
                window_id,
                property,
                value,
            } => bounded_insert(
                &mut self.container_properties,
                (*window_id, *property),
                *value,
                1024,
            ),
            PlayEvent::MerchantOffers {
                window_id,
                offers,
                villager_level,
                villager_xp,
                show_progress,
                can_restock,
            } => {
                if let Ok(window_id) = u8::try_from(*window_id) {
                    self.merchant_panels.retain(|id, _| *id == window_id);
                    let panel = MerchantPanelState {
                        offers: offers.clone(),
                        villager_level: *villager_level,
                        villager_xp: *villager_xp,
                        show_progress: *show_progress,
                        can_restock: *can_restock,
                    };
                    self.merchant_panels.insert(window_id, panel);
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// World / environment: dimension resets, time, weather and game events,
    /// block-entity data, block events/destruction and level effects.
    fn apply_world_play_event(&mut self, event: &PlayEvent) -> Result<bool, String> {
        match event {
            PlayEvent::JoinGame { dimension, entity_id, game_mode, .. } => {
                self.reset_dimension(dimension.clone());
                self.local_player_entity_id = Some(*entity_id);
                self.game_mode = Some(*game_mode);
                self.tab_header.clear();
                self.tab_footer.clear();
                self.maps.clear();
                self.map_recency.clear();
                self.teams.clear();
                self.member_teams.clear();
            }
            PlayEvent::Respawn { dimension, game_mode } => {
                self.respawn(dimension.clone());
                self.game_mode = Some(*game_mode);
            }
            PlayEvent::SetTime {
                world_age,
                time_of_day,
            } => {
                // Idle no-op: a repeated time sync mutates nothing.
                if self.world_age != *world_age || self.time_of_day != *time_of_day {
                    self.world_age = *world_age;
                    self.time_of_day = *time_of_day;
                }
            }
            PlayEvent::GameEvent { event, value } => self.apply_game_event(*event, *value),
            PlayEvent::BlockDestruction {
                breaker_eid,
                pos,
                stage,
            } => {
                self.apply_block_destruction(*breaker_eid, *pos, *stage);
            }
            PlayEvent::BlockEvent {
                pos,
                action,
                parameter,
                block_type,
            } => push_bounded(
                &mut self.block_events,
                (*pos, *action, *parameter, *block_type),
                64,
            ),
            PlayEvent::BlockEntityData {
                pos,
                kind,
                nbt_bytes,
            } => {
                self.apply_block_entity_data(*pos, *kind, nbt_bytes);
            }
            PlayEvent::LevelEvent {
                event,
                pos,
                data,
                disable_relative_volume,
            } => {
                push_bounded(
                    &mut self.level_events,
                    (*event, *pos, *data, *disable_relative_volume),
                    64,
                );
                self.push_level_event_sound_cue(*event, *pos, *data, *disable_relative_volume);
            }
            PlayEvent::LevelParticles {
                particle_id,
                long_distance,
                x,
                y,
                z,
                offset_x,
                offset_y,
                offset_z,
                max_speed,
                count,
                particle_data,
            } => {
                let options = decode_particle_options(*particle_id, particle_data)?;
                if self.level_particles.len() == 256 {
                    self.level_particles.pop_front();
                    self.level_particle_options.pop_front();
                }
                let spawn = LevelParticleSpawn {
                    particle_id: *particle_id,
                    long_distance: *long_distance,
                    pos: [*x, *y, *z],
                    offset: [*offset_x, *offset_y, *offset_z],
                    max_speed: *max_speed,
                    count: *count,
                };
                self.level_particles.push_back(spawn);
                self.level_particle_options
                    .push_back((*particle_id, options));
            }
            PlayEvent::InitializeBorder {
                x,
                z,
                old_diameter,
                new_diameter,
                lerp_ms,
                portal_boundary,
                warning_blocks,
                warning_time,
            } => {
                self.world_border.center_x = *x;
                self.world_border.center_z = *z;
                self.world_border.portal_boundary = *portal_boundary;
                self.world_border.warning_blocks = *warning_blocks;
                self.world_border.warning_time = *warning_time;
                self.world_border
                    .begin_lerp(*old_diameter, *new_diameter, *lerp_ms);
            }
            PlayEvent::SetBorderCenter { x, z } => {
                self.world_border.center_x = *x;
                self.world_border.center_z = *z;
            }
            PlayEvent::SetBorderSize { diameter } => {
                self.world_border.current_diameter = diameter.max(0.0);
                self.world_border.target_diameter = diameter.max(0.0);
                self.world_border.lerp_ticks_remaining = 0;
                self.world_border.lerp_ticks_total = 0;
            }
            PlayEvent::SetBorderLerpSize {
                old_diameter,
                new_diameter,
                lerp_ms,
            } => self
                .world_border
                .begin_lerp(*old_diameter, *new_diameter, *lerp_ms),
            PlayEvent::SetBorderWarningDistance { warning_blocks } => {
                self.world_border.warning_blocks = *warning_blocks;
            }
            PlayEvent::SetBorderWarningDelay { warning_time } => {
                self.world_border.warning_time = *warning_time;
            }
            PlayEvent::SetDefaultSpawnPosition { pos, angle } => {
                self.default_spawn_position = Some((*pos, *angle));
            }
            PlayEvent::ChangeDifficulty { difficulty, locked } => {
                self.difficulty = Some((*difficulty, *locked));
            }
            PlayEvent::TickingState { tick_rate, frozen } => {
                self.server_tick_rate = if tick_rate.is_finite() {
                    tick_rate.clamp(0.0, 10_000.0)
                } else {
                    20.0
                };
                self.server_ticks_frozen = *frozen;
            }
            PlayEvent::TickingStep { steps } => {
                self.server_tick_steps = (*steps).max(0);
            }
            PlayEvent::AwardStats { entries } => {
                for entry in entries.iter().take(4096) {
                    if self.statistics.len() >= 8192 {
                        break;
                    }
                    self.statistics
                        .insert((entry.category, entry.statistic), entry.value);
                }
            }
            PlayEvent::ServerData { motd_nbt, icon } => {
                if motd_nbt.len() <= 64 * 1024 {
                    let text = WireReader::new(motd_nbt)
                        .read_nbt()
                        .ok()
                        .map(|nbt| nbt.extract_text())
                        .filter(|text| !text.is_empty())
                        .map(|text| text.chars().take(512).collect::<String>());
                    self.server_motd = text;
                }
                self.server_icon = icon.clone().filter(|bytes| bytes.len() <= 256 * 1024);
                self.server_enforces_secure_chat = None;
            }
            PlayEvent::ChunkBatchStart => {
                self.chunk_batch_active = true;
                self.chunk_batches_started = self.chunk_batches_started.saturating_add(1);
            }
            PlayEvent::ChunkBatchFinished(size) => {
                self.chunk_batch_active = false;
                self.chunk_batches_finished = self.chunk_batches_finished.saturating_add(1);
                self.last_chunk_batch_size = (*size).max(0) as u64;
            }
            PlayEvent::SetChunkCacheRadius(radius) => {
                self.server_chunk_cache_radius = Some((*radius).clamp(2, 32) as u8);
            }
            PlayEvent::SetSimulationDistance(distance) => {
                self.server_simulation_distance = Some((*distance).clamp(2, 32) as u8);
            }
            PlayEvent::CustomReportDetails(details) => {
                self.custom_report_details = details.iter().take(32).cloned().collect();
            }
            PlayEvent::ServerLinks(links) => {
                self.server_links = links
                    .iter()
                    .take(64)
                    .map(|link| ServerLinkEntry {
                        known_type: link.label,
                        custom_label: link
                            .custom_label_nbt
                            .as_deref()
                            .map(component_text)
                            .filter(|text| !text.is_empty()),
                        url: link.url.clone(),
                    })
                    .collect();
            }
            PlayEvent::TagQuery {
                transaction_id,
                nbt_bytes,
            } => {
                let decoded = if nbt_bytes.len() <= 256 * 1024 {
                    WireReader::new(nbt_bytes).read_nbt().ok()
                } else {
                    None
                };
                if self.tag_query_responses.len() >= 16 {
                    self.tag_query_responses.pop_front();
                }
                self.tag_query_responses
                    .push_back((*transaction_id, decoded));
            }
            PlayEvent::BundleDelimiter => {
                if self.in_bundle {
                    self.in_bundle = false;
                    self.bundle_count = self.bundle_count.saturating_add(1);
                } else {
                    self.in_bundle = true;
                }
            }
            PlayEvent::StartConfiguration => {
                self.in_bundle = false;
                self.reconfiguration_count = self.reconfiguration_count.saturating_add(1);
            }
            PlayEvent::UpdateTags { registries } => {
                self.apply_update_tags(registries);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Player / combat / effects: hurt flashes, swing animation, mob effects,
    /// boss bars and item pickups.
    fn apply_combat_play_event(&mut self, event: &PlayEvent) -> Result<bool, String> {
        match event {
            PlayEvent::EntityEvent { eid, status } if *status == 2 => self.flash_hurt(*eid),
            PlayEvent::EntityEvent { eid, status } => {
                if let Some(fx) = crate::vanilla_fx_facts::vanilla_fx_facts().and_then(|f| f.entity_event(*status)) {
                    if fx.anim_kind != "none" {
                        self.entity_fx_anim.entry(*eid).or_default().apply_anim_kind(&fx.anim_kind);
                    }
                }
            }
            // `damage_event` (1.19.4+) reports the same hurt the legacy
            // `hurt_animation` carried — flash the victim identically.
            PlayEvent::HurtAnimation { eid, .. } => self.flash_hurt(*eid),
            PlayEvent::DamageEvent {
                eid, source_cause, ..
            } => {
                self.flash_hurt(*eid);
                if Some(*eid) == self.local_player_entity_id {
                    // Protocol 767 encodes optional damage-source IDs as ID + 1, or 0.
                    self.combat.last_attacker_id = (*source_cause > 0).then(|| source_cause - 1);
                }
            }
            PlayEvent::PlayerCombatEnter => {
                self.combat.in_combat = true;
                self.combat.ticks = 0;
            }
            PlayEvent::PlayerCombatEnd { duration } => {
                self.combat.in_combat = false;
                self.combat.ticks = (*duration).max(0) as u32;
            }
            PlayEvent::PlayerCombatKill { player_id, .. }
                if Some(*player_id) == self.local_player_entity_id =>
            {
                self.combat.in_combat = false;
            }
            PlayEvent::Animate { eid, animation } => {
                if let Some(entity) = self.entities.get_mut(eid) {
                    entity.last_animation = Some(*animation);
                }
                // 0 and 3 are the arm-swing pair; the rest run 5.
                let ticks = if *animation == 0 || *animation == 3 {
                    ARM_SWING_TICKS
                } else {
                    5
                };
                bounded_insert(
                    &mut self.entity_animation_ticks,
                    *eid,
                    ticks,
                    MAX_TRACKED_ENTITIES,
                );
            }
            PlayEvent::UpdateMobEffect {
                eid,
                effect_id,
                amplifier,
                duration,
                flags,
            } => {
                let effect = TrackedMobEffect {
                    amplifier: *amplifier,
                    duration: *duration,
                    flags: *flags,
                };
                bounded_insert(&mut self.mob_effects, (*eid, *effect_id), effect, 4096);
            }
            PlayEvent::RemoveMobEffect { eid, effect_id } => {
                self.mob_effects.remove(&(*eid, *effect_id));
            }
            PlayEvent::TakeItemEntity {
                item_entity,
                player,
                amount,
            } => push_bounded(&mut self.item_pickups, (*item_entity, *player, *amount), 64),
            PlayEvent::BossEvent {
                uuid,
                action,
                raw_payload,
            } => match decode_boss_bar_action(*action, raw_payload)? {
                DecodedBossBarAction::Add {
                    name_nbt,
                    progress,
                    color,
                    divisions,
                    flags,
                } => {
                    let bar = TrackedBossBar {
                        name_nbt,
                        progress,
                        color,
                        divisions,
                        flags,
                    };
                        bounded_insert(&mut self.boss_bars, *uuid, bar, 128);
                    }
                    DecodedBossBarAction::Remove => {
                        self.boss_bars.remove(uuid);
                    }
                    DecodedBossBarAction::UpdateProgress(progress) => {
                        if let Some(bar) = self.boss_bars.get_mut(uuid) {
                            bar.progress = progress;
                        }
                    }
                    DecodedBossBarAction::UpdateName(name_nbt) => {
                        if let Some(bar) = self.boss_bars.get_mut(uuid) {
                            bar.name_nbt = name_nbt;
                        }
                    }
                    DecodedBossBarAction::UpdateStyle { color, divisions } => {
                        if let Some(bar) = self.boss_bars.get_mut(uuid) {
                            bar.color = color;
                            bar.divisions = divisions;
                        }
                    }
                    DecodedBossBarAction::UpdateFlags(flags) => {
                        if let Some(bar) = self.boss_bars.get_mut(uuid) {
                            bar.flags = flags;
                        }
                    }
            },
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn apply_map_and_scoreboard_event(&mut self, event: &PlayEvent) -> Result<bool, String> {
        match event {
            PlayEvent::TabList {
                header_nbt,
                footer_nbt,
            } => {
                self.tab_header = component_text(header_nbt);
                self.tab_footer = component_text(footer_nbt);
            }
            PlayEvent::SetPlayerTeam {
                name,
                mode,
                info,
                entities,
            } => {
                self.apply_team(name, *mode, info.as_deref(), entities);
            }
            PlayEvent::MapItemData {
                map_id,
                scale,
                locked,
                icons,
                columns,
                rows,
                x,
                y,
                colors,
            } => {
                let [width, height, x, z] = [*columns, *rows, *x, *y].map(usize::from);
                if width != 0
                    && (height == 0
                        || x + width > MAP_SIDE
                        || z + height > MAP_SIDE
                        || colors.len() != width * height)
                {
                    return Err("map patch outside 128x128 bounds".into());
                }
                self.map_recency.retain(|id| id != map_id);
                if self.map_recency.len() == MAX_TRACKED_MAPS {
                    if let Some(oldest) = self.map_recency.pop_front() {
                        self.maps.remove(&oldest);
                    }
                }
                self.map_recency.push_back(*map_id);
                let map = self.maps.entry(*map_id).or_insert_with(|| TrackedMap {
                    scale: *scale,
                    locked: *locked,
                    pixels: vec![[0; 4]; MAP_SIDE * MAP_SIDE].into(),
                    icons: Arc::default(),
                });
                map.scale = *scale;
                map.locked = *locked;
                if let Some(icons) = icons {
                    map.icons = icons.iter().take(256).cloned().collect();
                }
                if width != 0 {
                    let pixels = Arc::make_mut(&mut map.pixels);
                    write_map_pixels(pixels, x, z, width, colors, map_color_facts());
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn apply_team(
        &mut self,
        name: &str,
        mode: u8,
        info: Option<&PlayerTeamInfo>,
        members: &[String],
    ) {
        match mode {
            0 => {
                let Some(info) = info else { return };
                if !self.teams.contains_key(name) && self.teams.len() >= MAX_TRACKED_TEAMS {
                    return;
                }
                self.remove_team(name);
                self.teams.insert(
                    name.to_owned(),
                    ScoreboardTeam {
                        info: info.clone(),
                        members: BTreeSet::new(),
                    },
                );
            }
            1 => self.remove_team(name),
            2 => {
                if let (Some(team), Some(info)) = (self.teams.get_mut(name), info) {
                    team.info = info.clone();
                }
            }
            3 | 4 => {}
            _ => return,
        }
        if !self.teams.contains_key(name) {
            return;
        }
        for member in members {
            match mode {
                0 | 3 if has_capacity(&self.member_teams, member, MAX_TEAM_MEMBERS) => {
                    if let Some(old) = self.member_teams.insert(member.clone(), name.to_owned()) {
                        if let Some(team) = self.teams.get_mut(&old) {
                            team.members.remove(member);
                        }
                    }
                    self.teams
                        .get_mut(name)
                        .expect("team checked above")
                        .members
                        .insert(member.clone());
                }
                4 if self
                    .member_teams
                    .get(member)
                    .is_some_and(|team| team == name) =>
                {
                    self.member_teams.remove(member);
                    self.teams
                        .get_mut(name)
                        .expect("team checked above")
                        .members
                        .remove(member);
                }
                _ => {}
            }
        }
    }

    fn remove_team(&mut self, name: &str) {
        if let Some(team) = self.teams.remove(name) {
            for member in team.members {
                self.member_teams.remove(&member);
            }
        }
    }

    pub fn team_for_member(&self, member: &str) -> Option<&ScoreboardTeam> {
        self.teams.get(self.member_teams.get(member)?)
    }

    /// Scoreboard-only part of vanilla's pushability predicate. Physics may
    /// still reject a pair for other reasons (e.g. spectator, non-pushable mob).
    pub fn team_allows_collision(&self, member: &str, other: &str) -> bool {
        let (a, b) = (self.member_teams.get(member), self.member_teams.get(other));
        let same = a.is_some() && a == b;
        [a, b].into_iter().flatten().all(|name| {
            match self.teams[name].info.collision_rule.as_str() {
                "never" => false,
                "pushOtherTeams" | "push_other_teams" => !same,
                "pushOwnTeam" | "push_own_team" => same,
                _ => true,
            }
        })
    }

    pub fn team_allows_seeing_invisible_member(&self, member: &str, viewer: &str) -> bool {
        let (Some(team), Some(other)) =
            (self.team_for_member(member), self.team_for_member(viewer))
        else {
            return false;
        };
        std::ptr::eq(team, other) && team.info.friendly_flags & 0x02 != 0
    }

    pub fn team_shows_nametag(&self, member: &str, viewer: &str) -> bool {
        let Some(team) = self.team_for_member(member) else {
            return true;
        };
        let viewer_team = self.member_teams.get(viewer);
        let same = self.member_teams.get(member) == viewer_team;
        match team.info.nametag_visibility.as_str() {
            "never" => false,
            "hideForOtherTeams" | "hide_for_other_teams" => viewer_team.is_none() || same,
            "hideForOwnTeam" | "hide_for_own_team" => !same,
            _ => true,
        }
    }

    /// Replace per-registry tag tables from `update_tags` (`0x78`), bounded
    /// against hostile server allocations.
    fn apply_update_tags(&mut self, registries: &[WireTagRegistry]) {
        const MAX_TAG_REGISTRIES: usize = 128;
        const MAX_TAGS_PER_REGISTRY: usize = 4096;
        for reg in registries.iter().take(MAX_TAG_REGISTRIES) {
            if !self.tags.contains_key(&reg.registry) && self.tags.len() >= MAX_TAG_REGISTRIES {
                break;
            }
            let mut map = BTreeMap::new();
            for (tag_name, ids) in reg.tags.iter().take(MAX_TAGS_PER_REGISTRY) {
                map.insert(tag_name.clone(), ids.clone());
            }
            self.tags.insert(reg.registry.clone(), map);
        }
    }

    /// True when `id` belongs to `tag` in `registry` according to the latest
    /// `update_tags` snapshot.
    pub fn registry_has_tag(&self, registry: &str, tag: &str, id: i32) -> bool {
        self.tags
            .get(registry)
            .and_then(|reg| reg.get(tag))
            .is_some_and(|ids| ids.contains(&id))
    }

    /// Drop every row keyed by `eid` from the tracked-entity families.
    fn forget_entity(&mut self, eid: i32) {
        if self.camera_entity_id == Some(eid) {
            self.camera_entity_id = None;
        }
        self.entities.remove(&eid);
        self.experience_orbs.remove(&eid);
        self.entity_metadata.remove(&eid);
        self.entity_poses.remove(&eid);
        self.entity_animation_ticks.remove(&eid);
        self.entity_fx_anim.remove(&eid);
        self.entity_equipment
            .retain(|(entity, _), _| *entity != eid);
        self.mob_effects.retain(|(entity, _), _| *entity != eid);
        self.entity_attributes.remove(&eid);
        self.passengers.remove(&eid);
        self.entity_links.retain(|src, dest| *src != eid && *dest != eid);
        for passengers in self.passengers.values_mut() {
            passengers.retain(|&passenger| passenger != eid);
        }
        // A removed breaker stops cracking blocks.
        self.block_destructions.remove(&eid);
    }

    /// Set the hurt-flash timer on a tracked entity; unknown ids are ignored.
    fn flash_hurt(&mut self, eid: i32) {
        if let Some(entity) = self.entities.get_mut(&eid) {
            entity.hurt_ticks = HURT_FLASH_TICKS;
        }
    }

    /// `set_entity_data`: merge the decoded metadata entries by index and keep
    /// the shared pose field in its own map. Bounded like the rest of the
    /// entity family — a full table drops the packet whole.
    fn apply_entity_metadata(&mut self, eid: i32, raw_entries: &[u8]) -> Result<(), String> {
        let entries = decode_entity_metadata(raw_entries)?;
        if !has_capacity(&self.entity_metadata, &eid, MAX_TRACKED_ENTITIES) {
            return Ok(());
        }
        if let Some(pose) = entries
            .iter()
            .find_map(|entry| (entry.index == ENTITY_META_POSE).then_some(&entry.value))
            .and_then(|value| match value {
                crate::protocol::DecodedEntityMetadataValue::Pose(pose) => Some(*pose),
                _ => None,
            })
        {
            self.entity_poses.insert(eid, pose);
        }
        let current = self.entity_metadata.entry(eid).or_default();
        for update in entries {
            if let Some(existing) = current.iter_mut().find(|entry| entry.index == update.index) {
                *existing = update;
            } else {
                current.push(update);
            }
        }
        current.sort_by_key(|entry| entry.index);
        Ok(())
    }

    /// `chunks_biomes`: decode each column's stream of 64-cell biome
    /// paletted containers (one per stored section, bottom-up) and patch
    /// the matching `StoredSection::biomes` in place. A malformed or
    /// truncated payload stops at the last good section — the packet is
    /// a cosmetic color hint, never worth a desync.
    ///
    /// A patched section also re-meshes its XZ neighbours: the tint ring reads
    /// one quart cell of context per side, so a border strip's blended colour
    /// moves when the adjacent section's biomes do.
    fn apply_chunks_biomes(&mut self, chunks: &[ChunkBiomeData]) {
        // v767 negotiates a 64-entry vanilla biome registry; the direct
        // palette width follows the same ceil-log2 rule the chunk codec
        // uses (`decode_chunk_packet_profiled`).
        let direct_bits = (usize::BITS - 63usize.leading_zeros()) as u8;
        let min_sy = self.dimension.min_section_y();
        let mut repaint: Vec<SectionCoord> = Vec::new();
        for chunk in chunks {
            let Some(column) = self.columns.get_mut(&(chunk.cx, chunk.cz)) else {
                continue;
            };
            let mut reader = WireReader::new(&chunk.data);
            for (index, section) in column.sections.iter_mut().enumerate() {
                if reader.remaining() == 0 {
                    break;
                }
                let Ok(biomes) = decode_paletted_container(&mut reader, 64, 3, 1, direct_bits)
                else {
                    break;
                };
                if section.biomes == biomes.as_slice() {
                    continue;
                }
                section.biomes.copy_from_slice(&biomes);
                if section.has_non_air {
                    repaint.push(SectionCoord(chunk.cx, min_sy + index as i32, chunk.cz));
                }
            }
        }
        for coord in repaint {
            self.remesh_neighbourhood(coord);
        }
    }

    /// Re-mesh each XZ neighbour whose blended border strip was built while
    fn remesh_stale_borders(&mut self, coord: SectionCoord) {
        fn x_edge(biomes: &[u32; 64], quart_x: usize) -> [u32; 16] {
            let mut out = [0; 16];
            for quart_y in 0..4 {
                for quart_z in 0..4 {
                    out[quart_y * 4 + quart_z] = biomes[quart_y * 16 + quart_z * 4 + quart_x];
                }
            }
            out
        }
        fn z_edge(biomes: &[u32; 64], quart_z: usize) -> [u32; 16] {
            let mut out = [0; 16];
            for quart_y in 0..4 {
                for quart_x in 0..4 {
                    out[quart_y * 4 + quart_x] = biomes[quart_y * 16 + quart_z * 4 + quart_x];
                }
            }
            out
        }
        let Some(biomes) = self.section_at(coord).map(|sec| sec.biomes) else {
            return;
        };
        let stale = [(-1, 0), (1, 0), (0, -1), (0, 1)]
            .into_iter()
            .any(|(dx, dz)| {
                let neighbour = SectionCoord(coord.0 + dx, coord.1, coord.2 + dz);
                let Some(edge) = self.section_at(neighbour).map(|sec| sec.biomes) else {
                    return false;
                };
                // The neighbour's ring cell on our side reaches one quart cell
                // into this section, and clamped to its own facing edge while
                // this section was missing.
                match (dx, dz) {
                    (1, _) => x_edge(&biomes, 3) != x_edge(&edge, 0),
                    (-1, _) => x_edge(&biomes, 0) != x_edge(&edge, 3),
                    (_, 1) => z_edge(&biomes, 3) != z_edge(&edge, 0),
                    _ => z_edge(&biomes, 0) != z_edge(&edge, 3),
                }
            });
        if stale {
            self.remesh_neighbourhood(coord);
        }
    }

    /// Re-mesh `coord` and its XZ neighbours, whose blended tint edge reads
    /// this section.
    fn remesh_neighbourhood(&mut self, coord: SectionCoord) {
        for (dx, dz) in [
            (0, 0),
            (-1, 0),
            (1, 0),
            (0, -1),
            (0, 1),
            (-1, -1),
            (-1, 1),
            (1, -1),
            (1, 1),
        ] {
            self.remesh_section(SectionCoord(coord.0 + dx, coord.1, coord.2 + dz));
        }
    }

    /// Rebuild one resident section's mesh, keeping its cache entry.
    fn remesh_section(&mut self, coord: SectionCoord) {
        let Some(section) = self.section_at(coord).filter(|sec| sec.has_non_air) else {
            return;
        };
        let tint = self.biome_tint_ring(coord);
        let dynamic = self.dynamic_overlay(coord);
        let mesh_sec = section.to_compressed_mesh_section(&self.blocks, dynamic, &tint);
        self.mesh_cache.insert_compressed(coord, mesh_sec);
    }

    /// Relative-move family (`move_entity_pos`, `move_entity_pos_rot`,
    /// `move_entity_rot`): accumulate the decoded block delta onto the f64
    /// position and the 1/4096 fixed-point `pos_q` mirror — the client side
    /// of vanilla's `VecDeltaCodec`. Unknown ids are ignored; only
    /// `add_entity` creates rows.
    fn move_tracked_entity(
        &mut self,
        eid: i32,
        delta: [f64; 3],
        rot: Option<(f32, f32)>,
        on_ground: bool,
    ) {
        if let Some(entity) = self.entities.get_mut(&eid) {
            for ((pos, pos_q), &d) in entity
                .pos
                .iter_mut()
                .zip(entity.pos_q.iter_mut())
                .zip(delta.iter())
            {
                let d = clean_f64(d);
                *pos = clean_f64(*pos + d);
                *pos_q = pos_q.saturating_add(quantize_pos_4096(d));
            }
            if let Some((yaw, pitch)) = rot {
                entity.yaw_deg = clean_f32(yaw);
                entity.pitch_deg = clean_f32(pitch);
            }
            entity.on_ground = on_ground;
        } else if let Some(orb) = self.experience_orbs.get_mut(&eid) {
            for ((pos, pos_q), &d) in orb
                .pos
                .iter_mut()
                .zip(orb.pos_q.iter_mut())
                .zip(delta.iter())
            {
                let d = clean_f64(d);
                *pos = clean_f64(*pos + d);
                *pos_q = pos_q.saturating_add(quantize_pos_4096(d));
            }
            orb.on_ground = on_ground;
        }
    }

    /// `teleport_entity`: absolute overwrite of position (f64 + fixed-point
    /// mirror), yaw/pitch, and on-ground. Unknown ids are ignored.
    fn teleport_tracked_entity(
        &mut self,
        eid: i32,
        pos_in: [f64; 3],
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    ) {
        let pos = [
            clean_f64(pos_in[0]),
            clean_f64(pos_in[1]),
            clean_f64(pos_in[2]),
        ];
        if let Some(entity) = self.entities.get_mut(&eid) {
            entity.pos_q = pos.map(quantize_pos_4096);
            entity.pos = pos;
            entity.yaw_deg = clean_f32(yaw);
            entity.pitch_deg = clean_f32(pitch);
            entity.on_ground = on_ground;
        } else if let Some(orb) = self.experience_orbs.get_mut(&eid) {
            orb.pos_q = pos.map(quantize_pos_4096);
            orb.pos = pos;
            orb.on_ground = on_ground;
        }
    }

    /// Weather `game_event`s, mirroring vanilla `ClientPacketListener`:
    /// `START_RAINING` raises the rain flag and zeroes the level, letting
    /// `RAIN_LEVEL_CHANGE` (7) ramp it up one server tick at a time instead
    /// of snapping to `1.0`; `STOP_RAINING` only clears the flag, again
    /// leaving the ramp to event 7. Events 7/8 carry the level as a float
    /// clamped NaN-safe to `0.0..=1.0`; all other game events are ignored.
    fn apply_game_event(&mut self, event: u8, value: f32) {
        match event {
            GAME_EVENT_START_RAINING => {
                self.is_raining = true;
                self.rain_level = 0.0;
            }
            GAME_EVENT_STOP_RAINING => self.is_raining = false,
            GAME_EVENT_RAIN_LEVEL_CHANGE => self.rain_level = clean_weather_level(value),
            GAME_EVENT_THUNDER_LEVEL_CHANGE => self.thunder_level = clean_weather_level(value),
            3 if value.is_finite() && (0.0..=3.0).contains(&value) => {
                self.game_mode = Some(value as u8);
            }
            _ => {}
        }
    }

    /// `block_destruction`: stage `0..=9` records/updates the crack overlay;
    /// `>= 10` or the wire `-1` sentinel (255 as `u8`) clears it. Bounded —
    /// new breakers past [`MAX_BLOCK_DESTRUCTIONS`] are ignored while
    /// updates to already-tracked breakers always land.
    fn apply_block_destruction(&mut self, breaker_eid: i32, pos: [i32; 3], stage: i8) {
        let stage = stage as u8;
        if stage > 9 {
            self.block_destructions.remove(&breaker_eid);
            return;
        }
        if !self.block_destructions.contains_key(&breaker_eid)
            && self.block_destructions.len() >= MAX_BLOCK_DESTRUCTIONS
        {
            return;
        }
        self.block_destructions
            .insert(breaker_eid, BlockBreakProgress { pos, stage });
    }

    /// `explode`: the packet's destruction records are byte offsets from
    /// `floor(center)` — the authoritative client-side block removals,
    /// all written as air (global palette state `0`). The record list is
    /// bounded by the decoder's
    /// [`MAX_EXPLOSION_RECORDS`](crate::protocol::MAX_EXPLOSION_RECORDS)
    /// cap; every
    /// write flows through the incremental light queue like
    /// `block_update` does.
    fn apply_explosion_removals(
        &mut self,
        x: f64,
        y: f64,
        z: f64,
        records: &[[i8; 3]],
    ) -> Result<(), String> {
        if records.is_empty() {
            return Ok(());
        }
        let base = [x.floor() as i32, y.floor() as i32, z.floor() as i32];
        let updates: Vec<([i32; 3], u32)> = records
            .iter()
            .map(|r| {
                (
                    [
                        base[0] + i32::from(r[0]),
                        base[1] + i32::from(r[1]),
                        base[2] + i32::from(r[2]),
                    ],
                    0,
                )
            })
            .collect();
        self.apply_block_updates(&updates)
    }

    /// `block_entity_data`: upsert the block entity at `pos` — the live
    /// update path for signs, chests, spawners, etc., complementing the
    /// chunk-payload population in [`Self::refresh_chunk_block_entities`].
    /// Bounded by [`MAX_TRACKED_BLOCK_ENTITIES`].
    fn apply_block_entity_data(&mut self, pos: [i32; 3], kind: i32, nbt_bytes: &[u8]) {
        // Idle no-op: a repeated payload for the tracked row re-derives the
        // identical NBT projection, so skip the reparse entirely.
        if self
            .block_entities
            .get(&pos)
            .is_some_and(|entry| entry.kind == kind && entry.nbt_bytes == nbt_bytes)
        {
            return;
        }
        if self.block_entities.len() >= MAX_TRACKED_BLOCK_ENTITIES
            && !self.block_entities.contains_key(&pos)
        {
            return;
        }
        let entry = self
            .block_entities
            .entry(pos)
            .or_insert_with(|| TrackedBlockEntity {
                kind,
                nbt_bytes: Vec::new(),
            });
        entry.kind = kind;
        entry.nbt_bytes.clear();
        entry.nbt_bytes.extend_from_slice(nbt_bytes);

        // Direct event callers may supply opaque bytes. Keep them in the
        // raw record and restrict the visual projection to complete NBT.
        let mut reader = WireReader::new(nbt_bytes);
        if let Ok(nbt) = reader.read_nbt() {
            if reader.remaining() == 0 {
                self.block_entity_visual_nbt.insert(pos, nbt);
                return;
            }
        }
        self.block_entity_visual_nbt.remove(&pos);
    }

    /// Advance per-tick entity bookkeeping once per client tick: the
    /// hurt-flash timer counts down on every tracked entity, and
    /// [`Self::tick_primed_tnt`] burns each primed TNT's fuse. Returns the
    /// fuse-smoke anchors this tick wants the level to spawn.
    pub fn tick_entities(&mut self) -> Vec<[f32; 3]> {
        self.combat.advance_ticks(1);
        self.world_border.tick();
        for entity in self.entities.values_mut() {
            entity.hurt_ticks = entity.hurt_ticks.saturating_sub(1);
        }
        self.entity_animation_ticks.retain(|_, ticks| {
            *ticks = ticks.saturating_sub(1);
            *ticks != 0
        });
        self.entity_fx_anim.retain(|_, anim| anim.tick());
        self.mob_effects.retain(|_, effect| {
            if effect.duration > 0 {
                effect.duration -= 1;
            }
            effect.duration != 0
        });
        self.tick_primed_tnt()
    }

    /// `PrimedTnt.tick()`'s client-side half for every tracked TNT entity.
    fn tick_primed_tnt(&mut self) -> Vec<[f32; 3]> {
        let mut smoke = Vec::new();
        for (&eid, entity) in &self.entities {
            if protocol_767_entity_name(entity.entity_type) != Some("minecraft:tnt") {
                continue;
            }
            let pos = entity.pos;
            let entries = self.entity_metadata.entry(eid).or_default();
            let slot = entries.iter().position(|entry| entry.index == TNT_FUSE_INDEX);
            let fuse = match slot.map(|at| &entries[at].value) {
                Some(crate::protocol::DecodedEntityMetadataValue::VarInt(fuse)) => *fuse,
                _ => megu_client_mesh::entity_rig::PRIMED_TNT_DEFAULT_FUSE,
            }
            .saturating_sub(1);
            let value = crate::protocol::DecodedEntityMetadataValue::VarInt(fuse);
            match slot {
                Some(at) => entries[at].value = value,
                None => entries.push(crate::protocol::DecodedEntityMetadataEntry {
                    index: TNT_FUSE_INDEX,
                    value,
                }),
            }
            if fuse > 0 {
                smoke.push([pos[0] as f32, pos[1] as f32 + 0.5, pos[2] as f32]);
            }
        }
        smoke
    }
}

fn section_light_updates(
    light: &DecodedLightData,
    light_section: usize,
    sky_cursor: &mut usize,
    block_cursor: &mut usize,
) -> (Option<[u8; LIGHT_BYTES]>, Option<[u8; LIGHT_BYTES]>) {
    let sky_val = if bitset_get(&light.sky_mask, light_section) {
        let arr = light.sky_arrays.get(*sky_cursor).copied();
        *sky_cursor += 1;
        arr
    } else if bitset_get(&light.empty_sky_mask, light_section) {
        Some([0u8; LIGHT_BYTES])
    } else {
        None
    };

    let block_val = if bitset_get(&light.block_mask, light_section) {
        let arr = light.block_arrays.get(*block_cursor).copied();
        *block_cursor += 1;
        arr
    } else if bitset_get(&light.empty_block_mask, light_section) {
        Some([0u8; LIGHT_BYTES])
    } else {
        None
    };
    (sky_val, block_val)
}

// ---------------------------------------------------------------------------
// Vanilla 1.21.1 name-tag easter eggs (entity visuals)
// ---------------------------------------------------------------------------

/// Visual overrides a 1.21.1 client derives from an entity's exact custom
/// name: `LivingEntityRenderer.isEntityUpsideDown` flips "Dinnerbone"/"Grumm"
/// models, `Sheep` fades a "jeb_" sheep's wool through the dye palette, and a
/// "Toast" rabbit swaps to the memorial black-and-white texture.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EntityEasterEggVisual {
    /// Render the entity upside down ("Dinnerbone" or "Grumm").
    pub upside_down: bool,
    /// Per-frame wool tint for a "jeb_" sheep, `None` for normal dye color.
    pub rainbow_sheep_rgb: Option<[f32; 3]>,
    /// Use the Toast rabbit texture ("Toast" on a rabbit only).
    pub toast_rabbit: bool,
}

/// `DyeColor` texture-diffuse colors in declaration order — the exact wool
/// palette `Sheep.getFleeceColor` cycles for a jeb_ sheep (0xRRGGBB).
const SHEEP_WOOL_RGB: [[u8; 3]; 16] = [
    [0xf9, 0xff, 0xfe], // white
    [0xf9, 0x80, 0x1d], // orange
    [0xc7, 0x4e, 0xbd], // magenta
    [0x3a, 0xb3, 0xda], // light_blue
    [0xfe, 0xd8, 0x3d], // yellow
    [0x80, 0xc7, 0x1f], // lime
    [0xf3, 0x8b, 0xaa], // pink
    [0x47, 0x4f, 0x52], // gray
    [0x9d, 0x9d, 0x97], // light_gray
    [0x16, 0x9c, 0x9c], // cyan
    [0x89, 0x32, 0xb8], // purple
    [0x3c, 0x44, 0xaa], // blue
    [0x83, 0x54, 0x32], // brown
    [0x5e, 0x7c, 0x16], // green
    [0xb0, 0x2e, 0x26], // red
    [0x1d, 0x1d, 0x21], // black
];

/// One 25-tick color per palette slot, lerping into the next — the vanilla
/// `getFleeceColor` fade `(tickCount % 25 + partialTick) / 25`.
fn jeb_wool_rgb(world_tick: u64) -> [f32; 3] {
    let phase = ((world_tick / 25) % 16) as usize;
    let next = (phase + 1) % SHEEP_WOOL_RGB.len();
    let fade = (world_tick % 25) as f32 / 25.0;
    let from = SHEEP_WOOL_RGB[phase].map(f32::from);
    let to = SHEEP_WOOL_RGB[next].map(f32::from);
    [
        (from[0] * (1.0 - fade) + to[0] * fade) / 255.0,
        (from[1] * (1.0 - fade) + to[1] * fade) / 255.0,
        (from[2] * (1.0 - fade) + to[2] * fade) / 255.0,
    ]
}

/// Resolve the vanilla name-tag easter eggs for one entity. `entity_type`
/// accepts `minecraft:name` or the bare name, and `custom_name` is the exact
/// name-tag string: every vanilla comparison is case-sensitive, so
/// "dinnerbone"/"JEB_"/`None` produce no visual.
pub fn evaluate_entity_easter_egg(
    entity_type: &str,
    custom_name: Option<&str>,
    world_tick: u64,
) -> EntityEasterEggVisual {
    let mut visual = EntityEasterEggVisual::default();
    let Some(name) = custom_name else {
        return visual;
    };
    // isEntityUpsideDown ignores the entity type entirely.
    if name == "Dinnerbone" || name == "Grumm" {
        visual.upside_down = true;
    }
    match (
        entity_type
            .strip_prefix("minecraft:")
            .unwrap_or(entity_type),
        name,
    ) {
        ("sheep", "jeb_") => visual.rainbow_sheep_rgb = Some(jeb_wool_rgb(world_tick)),
        ("rabbit", "Toast") => visual.toast_rabbit = true,
        _ => {}
    }
    visual
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Audit TF-1 corrected: `getChunkRenderType` answers `cutout_mipped` from
    /// the artifact's `TYPE_BY_BLOCK` table *and* from the `LeavesBlock` rule,
    /// so the family is not the `*_leaves` name shape. A block the jar does not
    /// list answers `solid`, which is why a modded leaf id can no longer take
    /// the 0.5 alpha test by looking like vanilla's.
    #[test]
    fn cutout_mipped_follows_the_extracted_render_types() {
        let Some(facts) = graphics_facts() else {
            return;
        };
        assert!(facts.block_render_types_present());
        for leaves in [
            "minecraft:oak_leaves",
            "minecraft:birch_leaves",
            "minecraft:azalea_leaves",
            "minecraft:flowering_azalea_leaves",
            "minecraft:mangrove_leaves",
            "minecraft:oak_leaves[distance=7,persistent=false,waterlogged=false]",
        ] {
            assert!(is_cutout_mipped_block(leaves), "{leaves} is a LeavesBlock");
            assert!(facts.is_leaves_block(block_state_base_name(leaves)));
        }
        // `TYPE_BY_BLOCK` lists these under `cutoutMipped` as well; the old
        // leaves-only rule missed every one of them.
        for mipped in [
            "minecraft:grass_block",
            "minecraft:iron_bars",
            "minecraft:glass_pane",
            "minecraft:hopper",
            "minecraft:chain",
            "minecraft:mangrove_roots",
            "minecraft:tripwire_hook",
        ] {
            assert!(
                is_cutout_mipped_block(mipped),
                "{mipped} is a TYPE_BY_BLOCK cutoutMipped entry"
            );
            assert!(!facts.is_leaves_block(mipped));
        }
        for cutout in [
            "minecraft:short_grass",
            "minecraft:wheat[age=7]",
            "minecraft:torch",
            "minecraft:glass",
            "minecraft:oak_door",
            "minecraft:vine",
            "minecraft:stone",
            "biomesoplenty:maple_leaves",
        ] {
            assert!(
                !is_cutout_mipped_block(cutout),
                "{cutout} renders with vanilla cutout or solid, not cutoutMipped"
            );
        }
    }

    /// Vanilla `BlockStateBase.calculateSolid` thresholds: `ySize >= 0.7291`
    /// or `maxY >= 1.0`. A chest, stair, fence or farmland column is solid
    /// (the fluid corner skips it); a bottom slab, carpet or snow layer is
    /// not (it folds in a zero-height weight).
    #[test]
    fn vanilla_solid_follows_the_shape_bounds_not_the_cube_mask() {
        let shapes = [
            LocalBox {
                min: [0.0, 0.0, 0.0],
                max: [1.0, 0.5, 1.0],
            }, // bottom slab
            LocalBox {
                min: [0.0, 0.0, 0.0],
                max: [1.0, 1.0, 1.0],
            }, // full cube
            LocalBox {
                min: [0.0625, 0.0, 0.0625],
                max: [0.9375, 0.875, 0.9375],
            }, // chest
            LocalBox {
                min: [0.0, 0.0, 0.0],
                max: [1.0, 0.0625, 1.0],
            }, // carpet / snow layer
            LocalBox {
                min: [0.0, 0.0, 0.0],
                max: [1.0, 0.9375, 1.0],
            }, // farmland
            LocalBox {
                min: [0.125, 0.0, 0.125],
                max: [0.875, 0.375, 0.875],
            }, // flower pot
        ];
        let solid = |index: &[u16]| is_vanilla_solid(&shapes, index);
        assert!(!solid(&[0]), "bottom slab is not solid");
        assert!(solid(&[1]), "full cube is solid");
        assert!(solid(&[2]), "chest (ySize 0.875) is solid");
        assert!(!solid(&[3]), "carpet is not solid");
        assert!(solid(&[4]), "farmland is solid");
        assert!(!solid(&[5]), "flower pot is not solid");
        assert!(!solid(&[]), "empty shape is not solid");
        // Multi-box shapes take the union bounds, like `VoxelShape.bounds()`.
        assert!(solid(&[0, 4]), "slab + farmland union is solid");
    }

    /// Fixture `MapColor` facts reproducing the pinned oracle values the map
    /// patch test asserts: id 1 is the grass green `8368696`, id 4 pure red
    /// `16711680`, brightness slots `LOW/NORMAL/HIGH/LOWEST` = 180/220/255/135.
    /// Ids 62/63 stay unused (`None`) exactly like the artifact.
    fn map_color_fixture_facts() -> &'static MapColorFacts {
        let mut material_rgb = vec![Some(1u32); MAP_COLOR_PALETTE_SLOTS];
        material_rgb[0] = Some(0);
        material_rgb[1] = Some(8368696);
        material_rgb[4] = Some(16711680);
        material_rgb[62] = None;
        material_rgb[63] = None;
        Box::leak(Box::new(MapColorFacts {
            material_rgb: material_rgb.into_boxed_slice(),
            brightness: [180, 220, 255, 135],
            state_colors: Box::new([0, 1, 4]),
        }))
    }

    #[test]
    fn map_color_state_rgb_resolves_non_none_entries() {
        let facts = map_color_fixture_facts();
        assert_eq!(facts.state_rgb(0), None, "MapColor.NONE stays transparent");
        let grass = facts.state_rgb(1).expect("state 1 maps to grass rgb");
        assert!((grass[0] - 127.0 / 255.0).abs() < 1e-5);
        assert!((grass[1] - 178.0 / 255.0).abs() < 1e-5);
        assert!((grass[2] - 56.0 / 255.0).abs() < 1e-5);
        let red = facts.state_rgb(2).expect("state 2 maps to fire red");
        assert_eq!(red, [1.0, 0.0, 0.0]);
        assert_eq!(facts.state_rgb(999), None, "out-of-range state returns None");
    }

    #[test]
    fn map_patches_preserve_pixels_and_optional_decorations() {
        let mut world = WorldState::new(DimensionMeta::default(), BlockTable::load(None));
        world
            .apply_play_event(&PlayEvent::MapItemData {
                map_id: 19,
                scale: 2,
                locked: false,
                icons: Some(vec![MapItemIcon {
                    kind: 0,
                    x: -2,
                    z: 4,
                    direction: 12,
                    name_nbt: None,
                }]),
                columns: 2,
                rows: 2,
                x: 126,
                y: 126,
                colors: vec![4, 5, 6, 7],
            })
            .unwrap();
        let before = world.maps[&19].pixels.clone();
        let p = |x, z| z * MAP_SIDE + x;
        // The geometry is pinned here; the palette value each byte converts to
        // is pinned by `map_patch_pixels_carry_the_palette_brightness_slot`.
        let palette = map_color_facts();
        assert_eq!(before[p(126, 126)], map_pixel_with(palette, 4));
        assert_eq!(before[p(127, 126)], map_pixel_with(palette, 5));
        assert_eq!(before[p(126, 127)], map_pixel_with(palette, 6));
        assert_eq!(before[p(127, 127)], map_pixel_with(palette, 7));
        assert_eq!(before[0], [0; 4], "no pixel outside the patch is written");
        let patch = |columns, colors, icons| PlayEvent::MapItemData {
            map_id: 19,
            scale: 3,
            locked: true,
            icons,
            columns,
            rows: 1,
            x: 127,
            y: 126,
            colors,
        };
        assert!(
            world
            .apply_play_event(&patch(2, vec![18, 18], Some(vec![])))
                .is_err()
        );
        assert_eq!(
            world.maps[&19].icons.len(),
            1,
            "out-of-bounds patch is atomic"
        );
        world.apply_play_event(&patch(1, vec![18], None)).unwrap();
        let updated = &world.maps[&19];
        assert_eq!(updated.scale, 3);
        assert!(updated.locked);
        assert_eq!(updated.icons[0].direction, 12);
        assert_eq!(updated.pixels[p(127, 126)], map_pixel_with(palette, 18));
        assert_eq!(updated.pixels[p(126, 126)], before[p(126, 126)]);
        assert_eq!(updated.pixels[p(127, 127)], before[p(127, 127)]);
        assert_eq!(updated.pixels[0], [0; 4]);
        world
            .apply_play_event(&patch(0, vec![], Some(vec![])))
            .unwrap();
        assert!(world.maps[&19].icons.is_empty());
        assert_eq!(world.maps[&19].pixels[p(127, 126)], map_pixel_with(palette, 18));
        assert_eq!(map_pixel_with(palette, 255), [0; 4]);
    }

    /// The palette conversion and a patch's geometry together: brightness slots
    /// `LOW/NORMAL/HIGH/LOWEST` shade palette id 1, id 4 is pure red at HIGH
    /// brightness, and no byte outside the patch reaches the buffer.
    #[test]
    fn map_patch_pixels_carry_the_palette_brightness_slot() {
        let facts = Some(map_color_fixture_facts());
        let mut pixels = vec![[0u8; 4]; MAP_SIDE * MAP_SIDE];
        let p = |x, z| z * MAP_SIDE + x;
        write_map_pixels(&mut pixels, 126, 126, 2, &[4, 5, 6, 7], facts);
        assert_eq!(pixels[p(126, 126)], [89, 125, 39, 255]);
        assert_eq!(pixels[p(127, 126)], [109, 153, 48, 255]);
        assert_eq!(pixels[p(126, 127)], [127, 178, 56, 255]);
        assert_eq!(pixels[p(127, 127)], [67, 94, 29, 255]);
        write_map_pixels(&mut pixels, 127, 126, 1, &[18], facts);
        assert_eq!(pixels[p(127, 126)], [255, 0, 0, 255], "id 4 at HIGH");
        assert_eq!(pixels[0], [0; 4], "row 0 is outside the patch");
        assert_eq!(pixels[p(125, 126)], [0; 4], "column 125 is outside it");
        write_map_pixels(&mut pixels, 0, 0, 2, &[0, 4 | 3], facts);
        assert_eq!(pixels[0], [0; 4], "NONE stays transparent");
        assert_eq!(
            pixels[1],
            [67, 94, 29, 255],
            "LOWEST (135) shades the same palette id"
        );
    }

    /// The smallest document `MapColorFacts::parse` accepts, with sentinel
    /// palette entries no hand-written table could accidentally contain:
    /// id 1 is `0x123456`, ids 62/63 are the unused `null` slots.
    fn map_color_sentinel_doc() -> String {
        let mut entries: Vec<String> = (0..62)
            .map(|id| match id {
                0 => "0".to_string(),
                1 => "1193046".to_string(), // 0x123456
                _ => "1".to_string(),
            })
            .collect();
        entries.push("null".to_string());
        entries.push("null".to_string());
        let material = entries.join(",");
        format!(
            r#"{{"format":1,"extractor_version":1,
                "generated_by":"tools/map_colors_from_jar.py",
                "jar_sha1":"59353fb40c36d304f2035d51e7d6e6baa98dc05c",
                "palette_slots":64,
                "material_rgb":[{material}],
                "brightness":[
                    {{"name":"LOW","slot":0,"modifier":180}},
                    {{"name":"NORMAL","slot":1,"modifier":220}},
                    {{"name":"HIGH","slot":2,"modifier":255}},
                    {{"name":"LOWEST","slot":3,"modifier":135}}]}}"#
        )
    }
    #[test]
    fn map_pixel_colours_come_from_the_loaded_artifact() {
        // Sentinel palette: id 1 is 0x123456, so packed (1 << 2) | 1 must shade
        // that colour by NORMAL (220) — a hardcoded table cannot produce it.
        let facts = MapColorFacts::parse(&map_color_sentinel_doc()).expect("sentinel parses");
        // 0x12*220/255 = 15, 0x34*220/255 = 44, 0x56*220/255 = 74.
        assert_eq!(map_pixel_with(Some(&facts), 5), [15, 44, 74, 255]);
        assert_eq!(map_pixel_with(Some(&facts), 0), [0; 4], "NONE stays transparent");
        assert_eq!(
            map_pixel_with(Some(&facts), 4 | 3),
            [9, 27, 45, 255],
            "LOWEST (135) shades the same sentinel id"
        );
        assert_eq!(
            map_pixel_with(None, 5),
            [0; 4],
            "the observable no-fact fallback is transparent"
        );
    }
    #[test]
    fn map_color_facts_reject_foreign_provenance() {
        let doc = map_color_sentinel_doc().replace(
            "59353fb40c36d304f2035d51e7d6e6baa98dc05c",
            "0000000000000000000000000000000000000000",
        );
        assert!(MapColorFacts::parse(&doc).is_err(), "wrong jar must fail closed");
        let doc = map_color_sentinel_doc().replace(
            "\"extractor_version\":1",
            "\"extractor_version\":2",
        );
        assert!(MapColorFacts::parse(&doc).is_err(), "wrong epoch must fail closed");
    }
    #[test]
    fn map_pixel_matches_the_pinned_artifact_when_present() {
        // `assets/**` is gitignored: on a host without the generated pack this
        // skips with the reason, like the graphics-facts tests do.
        let facts = map_color_candidates()
            .iter()
            .find(|path| path.is_file())
            .and_then(|path| MapColorFacts::load(path).ok());
        let Some(facts) = facts else {
            eprintln!("skip: map_colors_1211.json absent or unusable on this host");
            return;
        };
        // Packed (1 << 2) | 0: palette id 1 at LOW brightness — the values the
        // pre-data table hardcoded, now read from the artifact.
        assert_eq!(map_pixel_with(Some(&facts), 4), [89, 125, 39, 255]);
        assert_eq!(map_pixel_with(Some(&facts), 18), [255, 0, 0, 255]);
        assert_eq!(map_pixel_with(Some(&facts), 255), [0; 4]);
    }
    #[test]
    fn scoreboard_team_modes_move_members_and_apply_both_collision_rules() {
        let mut world = WorldState::new(DimensionMeta::default(), BlockTable::load(None));
        let info = |collision: &str, visibility: &str, color| {
            Some(Box::new(PlayerTeamInfo {
                display_name_nbt: vec![8, 0, 1, b'A'],
                friendly_flags: 2,
                nametag_visibility: visibility.to_owned(),
                collision_rule: collision.to_owned(),
                color,
                prefix_nbt: vec![8, 0, 1, b'['],
                suffix_nbt: vec![8, 0, 1, b']'],
            }))
        };
        let team = |name: &str, mode, info, members: &[&str]| PlayEvent::SetPlayerTeam {
            name: name.to_owned(),
            mode,
            info,
            entities: members.iter().map(|s| (*s).to_owned()).collect(),
        };
        world
            .apply_play_event(&team(
                "red",
                0,
                info("pushOwnTeam", "hideForOtherTeams", 12),
                &["Steve", "Alex"],
            ))
            .unwrap();
        world
            .apply_play_event(&team("blue", 0, info("always", "never", 9), &["Sam"]))
            .unwrap();
        assert!(world.team_allows_collision("Steve", "Alex"));
        assert!(!world.team_allows_collision("Sam", "Alex"));
        assert!(!world.team_shows_nametag("Alex", "Sam"));
        assert!(world.team_shows_nametag("Alex", "Steve"));
        assert!(world.team_allows_seeing_invisible_member("Alex", "Steve"));
        assert!(!world.team_allows_seeing_invisible_member("Alex", "Sam"));
        assert!(world.team_shows_nametag("Alex", "NoTeam"));
        assert!(!world.team_shows_nametag("Sam", "NoTeam"));
        world
            .apply_play_event(&team(
                "red",
                2,
                info("pushOtherTeams", "hideForOwnTeam", 4),
                &[],
            ))
            .unwrap();
        assert_eq!(world.team_for_member("Alex").unwrap().info.color, 4);
        assert!(!world.team_allows_collision("Steve", "Alex"));
        assert!(world.team_allows_collision("Sam", "Alex"));
        assert!(!world.team_shows_nametag("Alex", "Steve"));
        world
            .apply_play_event(&team("blue", 3, None, &["Alex"]))
            .unwrap();
        world
            .apply_play_event(&team("red", 4, None, &["Alex"]))
            .unwrap();
        assert!(!world.teams["red"].members.contains("Alex"));
        assert!(world.teams["blue"].members.contains("Alex"));
        assert_eq!(world.team_for_member("Alex").unwrap().info.color, 9);
        world
            .apply_play_event(&team("blue", 4, None, &["Alex"]))
            .unwrap();
        assert!(world.team_for_member("Alex").is_none());
        world.apply_play_event(&team("red", 1, None, &[])).unwrap();
        assert!(world.team_for_member("Steve").is_none());
    }

    #[test]
    fn runtime_block_registry_preserves_properties_and_vanilla_tint_classes() {
        if graphics_facts().is_none() {
            return;
        }
        let raw = br#"[{
            "name":"grass_block","minStateId":8,"maxStateId":9,
            "boundingBox":"block","transparent":false,
            "states":[{"name":"snowy","type":"bool","num_values":2}]
        },{
            "name":"oak_leaves","minStateId":237,"maxStateId":237,
            "boundingBox":"block","transparent":true,"states":[]
        },{
            "name":"birch_leaves","minStateId":293,"maxStateId":293
        },{
            "name":"spruce_leaves","minStateId":265,"maxStateId":265
        },{
            "name":"cherry_leaves","minStateId":377,"maxStateId":377
        },{
            "name":"azalea_leaves","minStateId":405,"maxStateId":405
        },{
            "name":"lily_pad","minStateId":7271,"maxStateId":7271
        },{
            "name":"vine","minStateId":6837,"maxStateId":6837
        },{
            "name":"dirt","minStateId":10,"maxStateId":10
        }]"#;
        let table = BlockTable::from_blocks_json(raw).unwrap();
        assert_eq!(
            table.state_name(8),
            Some("minecraft:grass_block[snowy=true]")
        );
        assert_eq!(
            table.state_name(9),
            Some("minecraft:grass_block[snowy=false]")
        );
        assert_eq!(table.state_name(237), Some("minecraft:oak_leaves"));
        assert_ne!(table.mesh_block(9).flags & OPAQUE, 0);
        assert_ne!(table.mesh_block(237).flags & CUTOUT, 0);
        let plains_tint = |id| table.mesh_block_for_biome(id, 39).tint;
        assert_eq!(plains_tint(9), 0x79c05a);
        assert_eq!(plains_tint(237), 0x59ae30);
        assert_eq!(plains_tint(6837), 0x59ae30);
        assert_eq!(plains_tint(293), 0x80a755);
        assert_eq!(plains_tint(265), 0x619961);
        assert_eq!(plains_tint(7271), 0x208030);
        assert_eq!(plains_tint(10), 0);
        assert_eq!(plains_tint(377), 0);
        assert_eq!(plains_tint(405), 0);
        assert_eq!(table.mesh_block_for_biome(80, 39).fluid_tint, 0x3f76e4);
        assert_eq!(table.mesh_block_for_biome(80, 53).fluid_tint, 0x617b64);
    }
    /// The chunk pass decides the mesh flags, not a list in this file: a
    /// `cutout` full cube (glass) must not occlude, a `translucent` block takes
    /// the blended layer, and `grass_block` keeps occluding because its own
    /// model is opaque even though vanilla draws it through `cutoutMipped`.
    #[test]
    fn mesh_flags_follow_the_extracted_chunk_pass() {
        let Some(facts) = graphics_facts() else {
            return;
        };
        assert_eq!(
            facts.block_render_layer("minecraft:stone"),
            Some(ChunkRenderLayer::Solid)
        );
        assert_eq!(
            facts.block_render_layer("glass"),
            Some(ChunkRenderLayer::Cutout)
        );
        assert_eq!(
            facts.block_render_layer("minecraft:grass_block"),
            Some(ChunkRenderLayer::CutoutMipped)
        );
        // The row the hand-written translucent list missed entirely.
        assert_eq!(
            facts.block_render_layer("bubble_column"),
            Some(ChunkRenderLayer::Translucent)
        );
        // `stone` is in no table, so vanilla answers the extracted default.
        assert_eq!(facts.block_render_types().layer("stone"), None);
        assert_eq!(
            facts.block_render_types().default_layer(),
            ChunkRenderLayer::Solid
        );
        assert!(facts.block_render_layer("megu:not_a_block").is_some());
        let table = chunk_pass_table();
        let index = |name: &str| chunk_pass_state(&table, name);
        let mesh = |state: u32| table.mesh_block(state);
        let stone = mesh(index("minecraft:stone"));
        assert_ne!(stone.flags & OPAQUE, 0);
        assert_eq!(stone.occlusion & ALL_FACES, ALL_FACES);
        // Glass is a full cube with a cutout sheet, so it neither takes the
        // solid pass nor occludes its neighbours.
        let glass = mesh(index("minecraft:glass"));
        assert_ne!(glass.flags & CUTOUT, 0);
        assert_eq!(glass.occlusion & ALL_FACES, 0);
        let grass = mesh(index("minecraft:grass_block"));
        assert_ne!(grass.flags & OPAQUE, 0);
        assert_eq!(grass.occlusion & ALL_FACES, ALL_FACES);
        for (name, pass) in [
            ("minecraft:ice", ChunkRenderLayer::Translucent),
            ("minecraft:slime_block", ChunkRenderLayer::Translucent),
            ("minecraft:bubble_column", ChunkRenderLayer::Translucent),
        ] {
            assert_eq!(facts.block_render_layer(name), Some(pass), "{name}");
            let cell = mesh(index(name));
            assert_ne!(cell.flags & TRANSLUCENT, 0, "{name}");
            assert_eq!(cell.occlusion & ALL_FACES, 0, "{name}");
        }
        let leaves = mesh(index("minecraft:oak_leaves"));
        assert_ne!(leaves.flags & CUTOUT, 0);
        assert_eq!(leaves.occlusion & ALL_FACES, 0);
        assert!(facts.is_leaves_block("minecraft:oak_leaves"));
        let grass_plant = mesh(index("minecraft:short_grass"));
        assert_ne!(grass_plant.flags & CUTOUT, 0);
        // `tripwire` answers its own pass; this client has no separate tripwire
        // layer, and the block's own model is empty, so it stays cutout.
        assert_eq!(
            facts.block_render_layer("tripwire"),
            Some(ChunkRenderLayer::Tripwire)
        );
        assert_ne!(mesh(index("minecraft:tripwire")).flags & CUTOUT, 0);
    }
    /// The state id whose canonical name is exactly `name`, for the fixture
    /// [`chunk_pass_table`] builds. `survival_wiring_tests` has its own
    /// `state_named` over its own table, and a sibling module's items are not
    /// in scope here.
    fn chunk_pass_state(table: &BlockTable, name: &str) -> u32 {
        (0..table.state_count() as u32)
            .find(|state| table.state_name(*state) == Some(name))
            .unwrap_or_else(|| panic!("{name} is not in the chunk-pass fixture"))
    }
    /// The `block_states_1211.json` side of [`mesh_flags_follow_the_extracted_chunk_pass`]:
    /// one row per block under test, with the `flags`/`full_sides` the real table
    /// carries for it (glass and grass are full cubes; leaves and the plants are
    /// not).
    fn chunk_pass_table() -> BlockTable {
        // (name, flags, full_sides, collides) — `FLAG_AIR`, `FLAG_SOLID` and
        // `FLAG_FLUID` are this module's bits; the blocks below carry no others.
        let rows: [(&str, u8, u8, bool); 10] = [
            ("minecraft:air", FLAG_AIR, 0, false),
            ("minecraft:stone", FLAG_SOLID, ALL_FACES, true),
            ("minecraft:glass", FLAG_SOLID, ALL_FACES, true),
            ("minecraft:ice", FLAG_SOLID, ALL_FACES, true),
            ("minecraft:grass_block", FLAG_SOLID, ALL_FACES, true),
            ("minecraft:slime_block", FLAG_SOLID, ALL_FACES, true),
            ("minecraft:bubble_column", FLAG_FLUID, 0, false),
            ("minecraft:oak_leaves", FLAG_SOLID | FLAG_FLUID, 0, true),
            ("minecraft:short_grass", 0, 0, false),
            ("minecraft:tripwire", 0, 0, false),
        ];
        let mut blocks = Vec::new();
        let mut flags = Vec::new();
        let mut full_sides = Vec::new();
        let mut collision = Vec::new();
        for (state, (name, flag, sides, collides)) in rows.iter().enumerate() {
            blocks.push(format!("[\"{name}\",{state},1]"));
            flags.push(flag.to_string());
            full_sides.push(sides.to_string());
            collision.push(if *collides { "[0]" } else { "[]" }.to_owned());
        }
        let states = format!(
            "{{\"blocks\":[{}],\"flags\":[{}],\"full_sides\":[{}],\"shapes\":[{{\"min\":[0,0,0],\"max\":[1,1,1]}}],\"collision_shapes\":[{}]}}",
            blocks.join(","),
            flags.join(","),
            full_sides.join(","),
            collision.join(",")
        );
        BlockTable::from_json_bytes_with_registry(states.as_bytes(), None)
            .expect("the chunk-pass fixture must load")
    }

    #[test]
    fn biome_tint_resolver_samples_optional_rgba_colormap() {
        let mut grass = vec![0; 256 * 256 * 4];
        let mut foliage = vec![0; 256 * 256 * 4];
        // At temperature=0.5/downfall=0.5 the sample is (127,191).
        let offset = (191 * 256 + 127) * 4;
        grass[offset..offset + 4].copy_from_slice(&[0x12, 0x34, 0x56, 0xff]);
        foliage[offset..offset + 4].copy_from_slice(&[0x65, 0x43, 0x21, 0xff]);
        let cmap = BiomeColormap::from_rgba(Some(grass), Some(foliage)).unwrap();
        let mut resolver = BiomeTintResolver::default();
        resolver.set_colormap(cmap);
        assert!(resolver.set_biome_climate(7, 0.5, 0.5));
        assert_eq!(resolver.resolve(7, BiomeTintKind::Grass, 0), 0x123456);
        assert_eq!(resolver.resolve(7, BiomeTintKind::Foliage, 0), 0x654321);
        resolver.set_water_color(7, 0xabcdef);
        assert_eq!(resolver.resolve(7, BiomeTintKind::Water, 0), 0xabcdef);
        assert!(BiomeColormap::from_rgba(Some(vec![0; 4]), None).is_err());
    }

    #[test]
    fn render_shape_classifier_uses_names_and_slab_collision_bounds() {
        let boxes = [
            LocalBox {
                min: [0.0, 0.0, 0.0],
                max: [1.0, 0.5, 1.0],
            },
            LocalBox {
                min: [0.0, 0.5, 0.0],
                max: [1.0, 1.0, 1.0],
            },
            LocalBox {
                min: [0.0; 3],
                max: [1.0; 3],
            },
        ];
        assert_eq!(
            classify_render_shape("oak_slab", &boxes, &[0]),
            BlockShape::SlabBottom
        );
        assert_eq!(
            classify_render_shape("oak_slab", &boxes, &[1]),
            BlockShape::SlabTop
        );
        assert_eq!(
            classify_render_shape("oak_slab", &boxes, &[2]),
            BlockShape::Cube
        );
        assert_eq!(
            classify_render_shape("oak_sapling", &[], &[]),
            BlockShape::CrossPlant
        );
        let parsed_plants = parse_cross_plant_blocks_from_sound_facts(
            r#"{"groups":[{"step":"block.grass.step","break":"block.grass.break"}],"blocks":[{"name":"poppy","group":0}]}"#,
        );
        assert!(parsed_plants.contains("poppy"));
        if !vanilla_cross_plant_sound_blocks().is_empty() {
            assert_eq!(
                classify_render_shape("poppy", &[], &[]),
                BlockShape::CrossPlant
            );
        }
        assert_eq!(
            classify_render_shape("oak_door", &[], &[]),
            BlockShape::DoorPanel
        );
        assert_eq!(
            classify_render_shape("redstone_wire", &[], &[]),
            BlockShape::ThinLayer
        );
    }

    /// `textures/colormap/*.png` cells the audit measured out of the 1.21.1
    /// client jar (`gfx-terrain-mesh-jar-audit-20261129` TM-1): climate →
    /// `(u, v)` cell → grass colour. Taiga is cell 203, not 204 — one row of
    /// the map, which happens to be the same `#86b783`.
    const AUDIT_COLORMAP_CELLS: [((f32, f32), (i32, i32)); 5] = [
        ((0.5, 1.0), (127, 127)),
        ((0.8, 0.4), (50, 173)),
        ((0.95, 0.9), (12, 36)),
        ((0.25, 0.8), (191, 203)),
        ((-0.5, 0.5), (255, 255)),
    ];

    /// One filled colormap cell: `(u, v)` plus its grass and foliage `RGB`.
    type AuditCell = ((i32, i32), [u8; 3], [u8; 3]);

    /// Grass/foliage `RGBA` colormaps with only the audit cells filled, so a
    /// wrong index reads a black cell instead of the expected colour.
    fn audit_colormaps() -> BiomeColormap {
        let mut grass = vec![0; 256 * 256 * 4];
        let mut foliage = vec![0; 256 * 256 * 4];
        let cells: [AuditCell; 4] = [
            ((127, 127), [0x7c, 0xbd, 0x6b], [0x5b, 0xab, 0x46]),
            ((50, 173), [0x91, 0xbd, 0x59], [0x77, 0xab, 0x2f]),
            ((12, 36), [0x59, 0xc9, 0x3c], [0x30, 0xbb, 0x0b]),
            ((191, 203), [0x86, 0xb7, 0x83], [0x68, 0xa4, 0x64]),
        ];
        for ((u, v), grass_rgb, foliage_rgb) in cells {
            let offset = ((v * 256 + u) * 4) as usize;
            grass[offset..offset + 3].copy_from_slice(&grass_rgb);
            grass[offset + 3] = 0xff;
            foliage[offset..offset + 3].copy_from_slice(&foliage_rgb);
            foliage[offset + 3] = 0xff;
        }
        BiomeColormap::from_rgba(Some(grass), Some(foliage)).unwrap()
    }

    #[test]
    fn colormap_cells_match_vanilla_grass_and_foliage_index_math() {
        for ((temperature, downfall), cell) in AUDIT_COLORMAP_CELLS {
            assert_eq!(
                colormap_cell(temperature, downfall),
                cell,
                "climate {temperature}/{downfall}"
            );
        }
        // Vanilla `Biome.getGrassColor` clamps the climate to 0..=1 before the
        // lookup, which is what keeps negative-temperature biomes (snowy
        // family) on the cold corner instead of the overflow colour.
        assert_eq!(colormap_cell(2.0, 0.0), (0, 255));
        assert_eq!(colormap_cell(-0.7, 0.1), (255, 255));

        let mut resolver = BiomeTintResolver::default();
        resolver.set_colormap(audit_colormaps());
        // 39 plains, 28 jungle, 54 taiga — canonical 1.21.1 ids.
        for (biome, grass, foliage) in [
            (39u32, 0x91bd59u32, 0x77ab2fu32),
            (28, 0x59c93c, 0x30bb0b),
            (54, 0x86b783, 0x68a464),
        ] {
            assert_eq!(
                resolver.resolve(biome, BiomeTintKind::Grass, 0),
                grass,
                "grass biome {biome}"
            );
            assert_eq!(
                resolver.resolve(biome, BiomeTintKind::Foliage, 0),
                foliage,
                "foliage biome {biome}"
            );
        }
        // No canonical biome sits on vanilla's default climate, so install one.
        assert!(resolver.set_biome_climate(200, 0.5, 1.0));
        assert_eq!(resolver.resolve(200, BiomeTintKind::Grass, 0), 0x7cbd6b);
        assert_eq!(resolver.resolve(200, BiomeTintKind::Foliage, 0), 0x5bab46);

        // `dcu`/`dcq` overflow branches (magenta for grass, the foliage
        // default `dcq.c()`), unreachable through the clamped biome path.
        assert_eq!(colormap_overflow(BiomeTintKind::Grass), 0x00ff00ff);
        assert_eq!(colormap_overflow(BiomeTintKind::Foliage), 0x0048b518);
    }

    #[test]
    fn biome_override_runs_before_the_grass_modifier() {
        let mut resolver = BiomeTintResolver::default();
        resolver.set_colormap(audit_colormaps());
        // Swamp ships `effects.grass_color_modifier = swamp` and no grass
        // override; vanilla's swamp branch ignores the incoming colour and
        // picks one of two fixed greens.
        assert_eq!(resolver.resolve(53, BiomeTintKind::Grass, 0), 0x6a7039);
        let override_color = 0x40_8040;
        assert_eq!(
            resolver.update_biome_climates_from_registry(&[BiomeClimateEntry {
                biome_id: 201,
                temperature: 0.8,
                downfall: 0.4,
                grass_color: Some(override_color),
                foliage_color: None,
                water_color: None,
                grass_color_modifier: Some(BiomeGrassColorModifier::DarkForest),
            }]),
            1
        );
        // Vanilla applies the modifier to the override, so the override alone
        // is not the answer.
        let resolved = resolver.resolve(201, BiomeTintKind::Grass, 0);
        assert_ne!(resolved, override_color);
        assert_eq!(
            resolved,
            ((override_color & 0x00fe_fefe).wrapping_add(0x0028_340a) >> 1) & 0x00ff_ffff
        );
        // Foliage has no modifier in vanilla, so biome 201's foliage stays on
        // the plains colormap cell.
        assert_eq!(resolver.resolve(201, BiomeTintKind::Foliage, 0), 0x77ab2f);
    }

    #[test]
    fn biome_tint_blend_averages_twenty_five_samples_per_channel() {
        // Water carries a flat per-biome colour, so the blend is exact
        // arithmetic on the two constants instead of a colormap round trip.
        let mut blocks = BlockTable::builtin();
        blocks.mesh_blocks[1] = Block {
            flags: OPAQUE | FLUID_TINTED,
            fluid_tint: 0,
            ..Block::opaque_cube(1)
        };
        blocks.biome_tints.set_water_color(1, 0x102030);
        blocks.biome_tints.set_water_color(2, 0x607080);
        let states = [1; SECTION_CELLS];
        let mut dynamic = BTreeMap::new();
        let mut section = StoredSection::from_states(
            &states,
            [0; LIGHT_BYTES],
            [0; LIGHT_BYTES],
            &blocks,
            blocks.state_count(),
            &mut dynamic,
        )
        .unwrap();
        // Biome 1 owns the first quart cell column (x < 4), biome 2 the rest.
        for quart_y in 0..4 {
            for quart_z in 0..4 {
                for quart_x in 0..4 {
                    section.biomes[quart_y * 16 + quart_z * 4 + quart_x] =
                        if quart_x == 0 { 1 } else { 2 };
                }
            }
        }
        let ring = BiomeTintRing::from_section(&blocks.biome_tints, &section);
        assert!(!ring.is_uniform());
        // x=1 samples -1..=3, all inside the first quart cell (the -1 ring
        // cell clamps back onto it), so the border is still purely biome 1.
        assert_eq!(ring.blend(BiomeTintKind::Water, 1, 0, 0), 0x102030);
        // x=2 samples 0..=4: four cells of biome 1, one of biome 2.
        assert_eq!(ring.blend(BiomeTintKind::Water, 2, 0, 0), 0x203040);
        // x=4 samples 2..=6: two cells of biome 1, three of biome 2, averaged
        // per channel with vanilla's integer division by 25.
        assert_eq!(ring.blend(BiomeTintKind::Water, 4, 0, 0), 0x405060);
        assert_eq!(ring.blend(BiomeTintKind::Water, 4, 0, 4), 0x405060);

        // `biomeBlendRadius = 0` is vanilla's "read this cell only" path.
        blocks.biome_tints.set_blend_radius(0);
        let point = BiomeTintRing::from_section(&blocks.biome_tints, &section);
        assert_eq!(point.blend(BiomeTintKind::Water, 4, 0, 0), 0x607080);
        assert_eq!(point.blend(BiomeTintKind::Water, 3, 0, 0), 0x102030);
        assert!(BiomeTintRing::uniform(&blocks.biome_tints, 2).is_uniform());
    }

    #[test]
    fn biome_blend_radius_supports_full_vanilla_range_0_to_7() {
        let mut blocks = BlockTable::builtin();
        blocks.biome_tints.set_water_color(1, 0x00_00_00);
        blocks.biome_tints.set_water_color(2, 0xff_ff_ff);

        // Two-quart-wide border: qx < 2 is biome 1, qx >= 2 is biome 2.
        let states = [1; SECTION_CELLS];
        let mut dynamic = BTreeMap::new();
        let mut section = StoredSection::from_states(
            &states,
            [0; LIGHT_BYTES],
            [0; LIGHT_BYTES],
            &blocks,
            blocks.state_count(),
            &mut dynamic,
        )
        .unwrap();
        for qy in 0..4 {
            for qz in 0..4 {
                for qx in 0..4 {
                    section.biomes[qy * 16 + qz * 4 + qx] = if qx < 2 { 1 } else { 2 };
                }
            }
        }

        // Radius 0: instant 1-block lookup with no cross-border blend.
        blocks.set_biome_blend_radius(0);
        assert_eq!(blocks.biome_blend_radius(), 0);
        let r0 = BiomeTintRing::from_section(&blocks.biome_tints, &section);
        assert_eq!(r0.blend(BiomeTintKind::Water, 7, 0, 0), 0x00_00_00);
        assert_eq!(r0.blend(BiomeTintKind::Water, 8, 0, 0), 0xff_ff_ff);

        // Radius 7 (15x15 box): samples across both sides of the border at lx=0 and lx=15 without panicking.
        blocks.set_biome_blend_radius(99);
        assert_eq!(blocks.biome_blend_radius(), 7);
        let r7 = BiomeTintRing::from_section(&blocks.biome_tints, &section);
        let border_blend = r7.blend(BiomeTintKind::Water, 7, 0, 0);
        assert!(
            border_blend > 0x00_00_00 && border_blend < 0xff_ff_ff,
            "radius 7 must blend across the border, got {border_blend:#08x}"
        );
        // Corners (0, 0) and (15, 15) must stay in-bounds for the 8x8 quart ring.
        let _ = r7.blend(BiomeTintKind::Water, 0, 0, 0);
        let _ = r7.blend(BiomeTintKind::Water, 15, 15, 15);
    }

    #[test]
    fn biome_blend_reads_the_neighbouring_column() {
        let mut blocks = BlockTable::builtin();
        blocks.mesh_blocks[1] = Block {
            flags: OPAQUE | FLUID_TINTED,
            fluid_tint: 0,
            ..Block::opaque_cube(1)
        };
        blocks.biome_tints.set_water_color(1, 0x102030);
        blocks.biome_tints.set_water_color(2, 0x607080);
        let mut world = WorldState::new(DimensionMeta::default(), blocks);
        let min_sy = world.dimension.min_section_y();
        let states = [1; SECTION_CELLS];
        let mut dynamic = BTreeMap::new();
        let mut column = |cx: i32, cz: i32, biome: u32, world: &WorldState| {
            let mut section = StoredSection::from_states(
                &states,
                [0; LIGHT_BYTES],
                [0; LIGHT_BYTES],
                &world.blocks,
                world.state_count,
                &mut dynamic,
            )
            .unwrap();
            section.biomes.fill(biome);
            ChunkColumn {
                cx,
                cz,
                sections: vec![section],
            }
        };
        // A 3x3 column patch so every ring cell has a loaded neighbour: the
        // centre column is biome 1, all eight neighbours biome 2.
        for cz in -1..=1 {
            for cx in -1..=1 {
                let biome = if (cx, cz) == (0, 0) { 1 } else { 2 };
                world
                    .columns
                    .insert((cx, cz), column(cx, cz, biome, &world));
            }
        }
        let coord = SectionCoord(0, min_sy, 0);
        world.remesh_section(coord);
        let tint = |world: &WorldState, x: usize, z: usize| {
            world
                .mesh_cache
                .section(coord)
                .unwrap()
                .get(x, 7, z)
                .block
                .fluid_tint
        };
        // z=7 keeps the sampled rows inside this column, so an interior x
        // reads its own quart cell only.
        assert_eq!(tint(&world, 7, 7), 0x102030);
        // x=15 samples x 13..=17: three samples in this column last quart
        // cell, two in the east column first, averaged per channel; x=0
        // mirrors that on the west side.
        let border = (((3 * 0x10 + 2 * 0x60) / 5) << 16)
            | (((3 * 0x20 + 2 * 0x70) / 5) << 8)
            | ((3 * 0x30 + 2 * 0x80) / 5);
        assert_eq!(tint(&world, 15, 7), border);
        assert_eq!(tint(&world, 0, 7), border);
        // The shifted-biome packet path repaints the neighbour's border strip.
        world
            .apply_play_event(&PlayEvent::ChunksBiomes {
                chunks: vec![ChunkBiomeData {
                    cx: 1,
                    cz: 0,
                    // `0` bits = singleton palette: every cell is biome 1.
                    data: vec![0, 1, 0],
                }],
            })
            .unwrap();
        assert_eq!(tint(&world, 15, 7), 0x102030);
    }

    #[test]
    fn a_column_loaded_later_reblends_its_neighbours_border() {
        let mut blocks = BlockTable::builtin();
        blocks.mesh_blocks[1] = Block {
            flags: OPAQUE | FLUID_TINTED,
            fluid_tint: 0,
            ..Block::opaque_cube(1)
        };
        blocks.biome_tints.set_water_color(1, 0x102030);
        blocks.biome_tints.set_water_color(2, 0x607080);
        let mut world = WorldState::new(DimensionMeta::default(), blocks);
        let min_sy = world.dimension.min_section_y();
        let states = [1; SECTION_CELLS];
        let mut dynamic = BTreeMap::new();
        let mut column = |cx: i32, biome: u32, world: &WorldState| {
            let mut section = StoredSection::from_states(
                &states,
                [0; LIGHT_BYTES],
                [0; LIGHT_BYTES],
                &world.blocks,
                world.state_count,
                &mut dynamic,
            )
            .unwrap();
            section.biomes.fill(biome);
            ChunkColumn {
                cx,
                cz: 0,
                sections: vec![section],
            }
        };
        world.columns.insert((0, 0), column(0, 1, &world));
        let west = SectionCoord(0, min_sy, 0);
        world.remesh_section(west);
        let west_tint = |world: &WorldState| {
            world
                .mesh_cache
                .section(west)
                .unwrap()
                .get(15, 7, 7)
                .block
                .fluid_tint
        };
        // The east column is not loaded, so the border clamps onto the west
        // column's own edge cell and stays unblended.
        assert_eq!(west_tint(&world), 0x102030);

        let east = SectionCoord(1, min_sy, 0);
        world.columns.insert((1, 0), column(1, 2, &world));
        world.remesh_stale_borders(east);
        assert_eq!(
            west_tint(&world),
            (((3 * 0x10 + 2 * 0x60) / 5) << 16)
                | (((3 * 0x20 + 2 * 0x70) / 5) << 8)
                | ((3 * 0x30 + 2 * 0x80) / 5)
        );
        // Idempotent: matching edges rebuild nothing, so the colour holds.
        world.remesh_stale_borders(east);
        assert_eq!(
            west_tint(&world),
            (((3 * 0x10 + 2 * 0x60) / 5) << 16)
                | (((3 * 0x20 + 2 * 0x70) / 5) << 8)
                | ((3 * 0x30 + 2 * 0x80) / 5)
        );
    }

    #[test]
    fn stored_section_applies_biome_tints_per_quart_cell() {
        // `short_grass` gets its colormap lane from the `BlockColors` facts.
        if graphics_facts().is_none() {
            return;
        }
        let mut pixels = vec![0; 256 * 256 * 4];
        pixels[..4].copy_from_slice(&[0x11, 0x22, 0x33, 0xff]);
        let last = 256 * 256 * 4 - 4;
        pixels[last..].copy_from_slice(&[0xaa, 0xbb, 0xcc, 0xff]);
        let colormap = BiomeColormap::from_rgba(Some(pixels), None).unwrap();
        let mut resolver = BiomeTintResolver::default();
        resolver.set_colormap(colormap);
        // Temperature 1/downfall 1 samples colormap (0, 0); temperature
        // 0/downfall 0 samples (255, 255).
        assert!(resolver.set_biome_climate(1, 1.0, 1.0));
        assert!(resolver.set_biome_climate(2, 0.0, 0.0));
        let state_names = vec!["minecraft:short_grass".to_string()];
        let biome_tint_kinds = BlockTable::build_biome_tint_kinds(&state_names);
        let blocks = BlockTable {
            mesh_blocks: vec![Block {
                state_id: 0,
                flags: CUTOUT | TINTED,
                tint: 0x7cbd6b,
                ..Block::AIR
            }],
            shapes: vec![],
            collision_shapes: vec![vec![]],
            fluid_cells: vec![FluidCell::default()],
            air_mask: vec![false],
            state_names,
            biome_tint_kinds,
            biome_tints: resolver,
            dynamic_states: BTreeMap::new(),
            dynamic_state_limit: 0,
            acoustic_lut: crate::spatial_audio::AcousticMaterialLut::from_state_names(&[]),
            fancy_leaves: true,
            loaded_from_json: false,
            source_path: None,
        };
        let states = [0; SECTION_CELLS];
        let mut dynamic = BTreeMap::new();
        let mut stored = StoredSection::from_states(
            &states,
            [0; LIGHT_BYTES],
            [0; LIGHT_BYTES],
            &blocks,
            1,
            &mut dynamic,
        )
        .unwrap();
        stored.biomes[0] = 1;
        stored.biomes[1] = 2;
        let tint = BiomeTintRing::from_section(&blocks.biome_tints, &stored);
        let mesh = stored.to_mesh_section(&blocks, &dynamic, &tint);
        // x=0 sits inside its own quart cell; x=4 straddles the border and
        // blends ten samples of the first cell with fifteen of the second.
        assert_eq!(mesh.blocks[0].tint, 0x112233);
        assert_eq!(mesh.blocks[4].tint, 0x6c7d8e);
    }

    #[test]
    fn biome_messages_and_incremental_edits_refresh_mesh_tints() {
        let mut blocks = BlockTable::builtin();
        blocks.mesh_blocks[1] = Block {
            flags: OPAQUE | FLUID_TINTED,
            fluid_tint: 0xabcdef,
            ..Block::opaque_cube(1)
        };
        blocks.biome_tints.set_water_color(1, 0x112233);
        blocks.biome_tints.set_water_color(2, 0x445566);
        let states = [1; SECTION_CELLS];
        let mut dynamic = BTreeMap::new();
        let mut section = StoredSection::from_states(
            &states,
            [0; LIGHT_BYTES],
            [0; LIGHT_BYTES],
            &blocks,
            blocks.state_count(),
            &mut dynamic,
        )
        .unwrap();
        section.biomes.fill(1);
        let mut world = WorldState::new(DimensionMeta::default(), blocks);
        let coord = SectionCoord(0, world.dimension.min_section_y(), 0);
        world.mesh_cache.insert_compressed(
            coord,
            section.to_compressed_mesh_section(
                &world.blocks,
                &dynamic,
                &BiomeTintRing::from_section(&world.blocks.biome_tints, &section),
            ),
        );
        world.columns.insert(
            (0, 0),
            ChunkColumn {
                cx: 0,
                cz: 0,
                sections: vec![section],
            },
        );
        let pos = [1, world.dimension.min_y, 1];

        world.apply_block_update(pos, 0).unwrap();
        world.apply_block_update(pos, 1).unwrap();
        let tint = |world: &WorldState| {
            world
                .mesh_cache
                .section(coord)
                .unwrap()
                .get(1, 0, 1)
                .block
                .fluid_tint
        };
        assert_eq!(tint(&world), 0x112233);
        assert_eq!(world.mesh_cache.rebuild_dirty(1), vec![coord]);

        world
            .apply_play_event(&PlayEvent::ChunksBiomes {
                chunks: vec![ChunkBiomeData {
                    cx: 0,
                    cz: 0,
                    data: vec![0, 2, 0],
                }],
            })
            .unwrap();
        assert_eq!(tint(&world), 0x445566);
        assert_eq!(world.mesh_cache.rebuild_dirty(1), vec![coord]);
    }

    #[test]
    fn block_entity_raw_and_visual_entries_share_lifecycle() {
        let mut blocks = BlockTable::builtin();
        blocks
            .state_names
            .resize(blocks.state_count(), String::new());
        blocks.state_names[1] = "minecraft:oak_sign".into();
        blocks.state_names[2] = "minecraft:oak_sign".into();
        let mut world = WorldState::new(DimensionMeta::default(), blocks);
        let states = [1; SECTION_CELLS];
        let mut dynamic = BTreeMap::new();
        let section = StoredSection::from_states(
            &states,
            [0; LIGHT_BYTES],
            [0; LIGHT_BYTES],
            &world.blocks,
            world.state_count,
            &mut dynamic,
        )
        .unwrap();
        let coord = SectionCoord(0, world.dimension.min_section_y(), 0);
        world.mesh_cache.insert_compressed(
            coord,
            section.to_compressed_mesh_section(
                &world.blocks,
                &dynamic,
                &BiomeTintRing::from_section(&world.blocks.biome_tints, &section),
            ),
        );
        world.columns.insert(
            (0, 0),
            ChunkColumn {
                cx: 0,
                cz: 0,
                sections: vec![section],
            },
        );
        let pos = [1, world.dimension.min_y, 1];

        for n in 0..MAX_TRACKED_BLOCK_ENTITIES - 1 {
            let distant = [16 + n as i32, pos[1], 0];
            world.apply_block_entity_data(distant, 7, &[10, 0]);
        }
        world.apply_block_entity_data(pos, 7, &[10, 0]);
        world.apply_block_entity_data([0, pos[1], 0], 7, &[10, 0]);
        assert_eq!(world.block_entities.len(), MAX_TRACKED_BLOCK_ENTITIES);
        assert_eq!(
            world.block_entity_visual_nbt.len(),
            MAX_TRACKED_BLOCK_ENTITIES
        );
        assert!(!world.block_entity_visual_nbt.contains_key(&[0, pos[1], 0]));

        world.apply_block_update(pos, 2).unwrap(); // same block, different state
        assert!(world.block_entities.contains_key(&pos));
        assert!(world.block_entity_visual_nbt.contains_key(&pos));
        world.apply_block_update(pos, 0).unwrap(); // removed
        assert!(!world.block_entities.contains_key(&pos));
        assert!(!world.block_entity_visual_nbt.contains_key(&pos));
    }

    #[test]
    fn dinnerbone_and_grumm_flip_any_entity_type() {
        for name in ["Dinnerbone", "Grumm"] {
            for ty in [
                "minecraft:sheep",
                "sheep",
                "minecraft:rabbit",
                "minecraft:vindicator",
                "zombie",
                "minecraft:player",
            ] {
                let visual = evaluate_entity_easter_egg(ty, Some(name), 0);
                assert!(visual.upside_down, "{ty} named {name}");
                assert!(visual.rainbow_sheep_rgb.is_none());
                assert!(!visual.toast_rabbit);
            }
        }
    }

    #[test]
    fn jeb_sheep_fades_smoothly_through_the_wool_palette() {
        let first = evaluate_entity_easter_egg("minecraft:sheep", Some("jeb_"), 0)
            .rainbow_sheep_rgb
            .expect("jeb_ sheep tints its wool");
        let white = [
            f32::from(0xf9u8) / 255.0,
            f32::from(0xffu8) / 255.0,
            f32::from(0xfeu8) / 255.0,
        ];
        for (got, want) in first.iter().zip(white) {
            assert!((got - want).abs() < 1e-6);
        }
        // At each 25-tick boundary the fade lands exactly on a dye color.
        let orange = [
            f32::from(0xf9u8) / 255.0,
            f32::from(0x80u8) / 255.0,
            f32::from(0x1du8) / 255.0,
        ];
        let tick25 = evaluate_entity_easter_egg("sheep", Some("jeb_"), 25)
            .rainbow_sheep_rgb
            .unwrap();
        for (got, want) in tick25.iter().zip(orange) {
            assert!((got - want).abs() < 1e-6);
        }
        // Two full 16-color cycles: finite RGB inside [0, 1] at every tick.
        let mut last = first;
        let mut changed = 0u32;
        for tick in 0..800 {
            let rgb = evaluate_entity_easter_egg("minecraft:sheep", Some("jeb_"), tick)
                .rainbow_sheep_rgb
                .unwrap();
            assert!(rgb.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
            if rgb != last {
                changed += 1;
                last = rgb;
            }
        }
        assert!(changed > 0, "the jeb_ tint cycles over time");
        // Mid-cycle ticks interpolate instead of hard-switching colors.
        let mid = evaluate_entity_easter_egg("sheep", Some("jeb_"), 12)
            .rainbow_sheep_rgb
            .unwrap();
        assert_ne!(mid, first);
        assert_ne!(mid, tick25);
    }

    #[test]
    fn toast_texture_is_rabbit_only() {
        for ty in ["minecraft:rabbit", "rabbit"] {
            let visual = evaluate_entity_easter_egg(ty, Some("Toast"), 0);
            assert!(visual.toast_rabbit);
            assert!(!visual.upside_down);
            assert!(visual.rainbow_sheep_rgb.is_none());
        }
        assert!(!evaluate_entity_easter_egg("minecraft:sheep", Some("Toast"), 0).toast_rabbit);
        assert!(!evaluate_entity_easter_egg("minecraft:chicken", Some("Toast"), 0).toast_rabbit);
    }

    #[test]
    fn case_sensitive_names_and_mismatched_types_give_no_visual() {
        for (ty, name) in [
            ("minecraft:sheep", "JEB_"),
            ("minecraft:sheep", "jeb"),
            ("minecraft:sheep", "dinnerbone"),
            ("minecraft:sheep", " Dinnerbone"),
            ("minecraft:sheep", "Dinnerbone "),
            ("minecraft:rabbit", "toast"),
            ("minecraft:zombie", "jeb_"),
            ("minecraft:rabbit", "jeb_"),
            ("other:sheep", "jeb_"),
            ("minecraft:sheep", ""),
        ] {
            let visual = evaluate_entity_easter_egg(ty, Some(name), 0);
            assert!(!visual.upside_down, "{ty} named {name}");
            assert!(visual.rainbow_sheep_rgb.is_none());
            assert!(!visual.toast_rabbit);
        }
        let visual = evaluate_entity_easter_egg("minecraft:sheep", None, 0);
        assert!(!visual.upside_down);
        assert!(visual.rainbow_sheep_rgb.is_none());
        assert!(!visual.toast_rabbit);
    }

    /// `explode` destruction records are byte offsets from
    /// `floor(center)`: each resolves to an absolute position and is
    /// written as air through the same incremental path `block_update`
    /// uses — a loaded chunk really loses the blocks.
    #[test]
    fn explosion_writes_air_into_loaded_chunks() {
        use crate::protocol::DecodedSection;
        let mut world = WorldState::new(
            DimensionMeta {
                name: "minecraft:overworld".to_string(),
                min_y: 0,
                height: 64,
                has_skylight: true,
            },
            BlockTable::builtin(),
        );
        world
            .apply_chunk(DecodedChunk {
                cx: 0,
                cz: 0,
                sections: (0..4)
                    .map(|_| DecodedSection {
                        non_air: SECTION_CELLS as i16,
                        states: Box::new([1; SECTION_CELLS]),
                        biomes: [0; 64],
                    })
                    .collect(),
                block_entities: Vec::new(),
                light: DecodedLightData {
                    sky_mask: Vec::new(),
                    block_mask: Vec::new(),
                    empty_sky_mask: Vec::new(),
                    empty_block_mask: Vec::new(),
                    sky_arrays: Vec::new(),
                    block_arrays: Vec::new(),
                },
            })
            .unwrap();
        assert_eq!(world.get_block_state(3, 4, 5), Some(1));

        world
            .apply_play_event(&PlayEvent::Explosion {
                x: 4.6,
                y: 4.2,
                z: 4.8,
                power: 4.0,
                // `floor(center)` = (4, 4, 4): records land on
                // (4, 4, 4) and (3, 4, 5).
                records: vec![[0, 0, 0], [-1, 0, 1]],
                knockback: [0.0; 3],
                block_interaction: 1,
                small_particle_id: 0,
                large_particle_id: 0,
                sound_name: None,
                sound_id: None,
            })
            .unwrap();
        assert_eq!(world.get_block_state(4, 4, 4), Some(0));
        assert_eq!(world.get_block_state(3, 4, 5), Some(0));
        assert_eq!(world.get_block_state(1, 1, 1), Some(1));
        assert_eq!(world.block_updates, 2);
    }

    /// Lane M52-B: ingestion keeps the compact form. A multi-state section
    /// becomes `SectionBlocks::Palette` with one `Block` per distinct state —
    /// never a 64 KiB dense array — and holds exactly the cells
    /// `to_mesh_section` produces, so meshing it is unchanged.
    #[test]
    fn ingested_multi_state_sections_keep_the_palette_form() {
        let blocks = BlockTable::builtin();
        // States 1 and 2 are distinct builtin blocks (the test below pins
        // `mesh_block(1) != mesh_block(2)`).
        let state_palette = [1u32, 2, 1];
        let mut states = [0u32; SECTION_CELLS];
        for (cell, slot) in states.iter_mut().enumerate() {
            *slot = state_palette[cell % state_palette.len()];
        }
        let mut dynamic = BTreeMap::new();
        let mut section = StoredSection::from_states(
            &states,
            [0; LIGHT_BYTES],
            [0; LIGHT_BYTES],
            &blocks,
            blocks.state_count(),
            &mut dynamic,
        )
        .unwrap();
        section.biomes.fill(0);
        let tint = BiomeTintRing::uniform(&blocks.biome_tints, 0);

        let compact = section.to_compressed_mesh_section(&blocks, &dynamic, &tint);
        let dense = CompressedSection::from(section.to_mesh_section(&blocks, &dynamic, &tint));

        assert!(
            compact.blocks.is_compact(),
            "a position-independent tint must keep the compact form"
        );
        assert_eq!(compact.blocks.dense_bytes(), 0);
        let palette = compact.blocks.palette().expect("palette entries");
        assert_eq!(palette.len(), 2, "one Block per distinct state");
        assert_eq!(
            compact.blocks.heap_bytes(),
            SECTION_CELLS / 2 + std::mem::size_of_val(palette)
        );
        assert!(compact.blocks.heap_bytes() < SECTION_CELLS * std::mem::size_of::<Block>());
        assert_eq!(
            compact.blocks, dense.blocks,
            "the compact form must hold the same cells as the dense snapshot"
        );
        assert_eq!(
            FaceVisibility::compute_blocks(&compact.blocks),
            FaceVisibility::compute(&dense.expand().blocks)
        );
        assert_eq!(compact.block_light, dense.block_light);
        assert_eq!(compact.sky_light, dense.sky_light);
    }

    #[test]
    fn twenty_four_section_column_releases_dense_mesh_snapshots_after_meshing() {
        use crate::protocol::DecodedSection;

        let blocks = BlockTable::builtin();
        assert_ne!(blocks.mesh_block(1), blocks.mesh_block(2));
        let mut world = WorldState::new(
            DimensionMeta {
                name: "minecraft:overworld".to_string(),
                min_y: -64,
                height: 384,
                has_skylight: true,
            },
            blocks,
        );
        let sections = (0..24)
            .map(|_| {
                let mut states = Box::new([1; SECTION_CELLS]);
                states[0] = 2;
                DecodedSection {
                    non_air: SECTION_CELLS as i16,
                    states,
                    biomes: [0; 64],
                }
            })
            .collect();
        world
            .apply_chunk(DecodedChunk {
                cx: 0,
                cz: 0,
                sections,
                light: DecodedLightData {
                    sky_mask: Vec::new(),
                    block_mask: Vec::new(),
                    empty_sky_mask: Vec::new(),
                    empty_block_mask: Vec::new(),
                    sky_arrays: Vec::new(),
                    block_arrays: Vec::new(),
                },
                block_entities: Vec::new(),
            })
            .unwrap();

        // Ingestion stores the palette form directly: the snapshot never holds
        // a 64 KiB dense block array, so the post-mesh compaction releases
        // nothing and the compact size is already final before the first mesh.
        let before = world.mesh_cache_dense_bytes();
        assert_eq!(before, 0);
        let compact_bytes = 24 * (4096 / 2 + 2 * std::mem::size_of::<Block>());
        assert_eq!(world.mesh_cache.mesh_cache_blocks_heap_bytes(), compact_bytes);
        assert_eq!(world.mesh_cache.rebuild_dirty(usize::MAX).len(), 24);
        let after = world.mesh_cache.mesh_cache_blocks_heap_bytes();
        assert_eq!(world.mesh_cache_dense_bytes(), 0);
        assert_eq!(after, compact_bytes);
        assert_eq!(world.get_block_state(0, -64, 0), Some(2));
        assert_eq!(world.get_block_state(1, -64, 0), Some(1));
    }
    /// `packed_vertices_digest` is the mesh-change detector `client-gpu`
    /// compares: the same buffer must always fold to the same word, the buffer
    /// length must participate, and a single flipped bit in any lane of any
    /// vertex must move the result.
    #[test]
    fn packed_vertex_digest_is_deterministic_and_single_byte_sensitive() {
        let base: Vec<PackedVertex> = (0u32..8)
            .map(|lane| PackedVertex {
                position: 0x0102_0304_u32 ^ lane,
                state_id: 0x0506_0708_u32 ^ lane.rotate_left(7),
                attributes: 0x090a_0b0c_u32 ^ lane.rotate_left(13),
                tint: 0x0d0e_0f10_u32 ^ lane.rotate_left(19),
            })
            .collect();
        let digest = packed_vertices_digest(&base);
        assert_eq!(digest, packed_vertices_digest(&base.clone()));
        assert_ne!(
            digest,
            packed_vertices_digest(&base[..base.len() - 1]),
            "the length finalizer must separate a truncated buffer"
        );
        for index in 0..base.len() {
            for shift in [0u32, 8, 16, 24] {
                for lane in 0..4 {
                    let mut mutated = base.clone();
                    let vertex = &mut mutated[index];
                    let field = match lane {
                        0 => &mut vertex.position,
                        1 => &mut vertex.state_id,
                        2 => &mut vertex.attributes,
                        _ => &mut vertex.tint,
                    };
                    *field ^= 1 << shift;
                    assert_ne!(
                        digest,
                        packed_vertices_digest(&mutated),
                        "flipping bit {shift} of lane {lane} of vertex {index} must move the digest"
                    );
                }
            }
        }
    }

    /// The live `metrics` totals are maintained per section now, so they must
    /// agree with a full rescan after a rebuild, a released-section re-sort, a
    /// release and an unload — the paths that used to call
    /// `recompute_live_totals` for the whole world.
    #[test]
    fn mesh_metrics_match_a_full_recompute_across_rebuild_release_and_unload() {
        use crate::protocol::DecodedSection;

        fn assert_matches_recompute(world: &mut WorldState) {
            let incremental = world.metrics;
            world.recompute_live_totals();
            assert_eq!(
                incremental.total_quads, world.metrics.total_quads,
                "total_quads"
            );
            assert_eq!(
                incremental.packed_vertices, world.metrics.packed_vertices,
                "packed_vertices"
            );
            assert_eq!(
                incremental.translucent_quads, world.metrics.translucent_quads,
                "translucent_quads"
            );
        }

        fn load_column(world: &mut WorldState) {
            world
                .apply_chunk(DecodedChunk {
                    cx: 0,
                    cz: 0,
                    sections: (0..4)
                        .map(|_| {
                            let mut states = Box::new([1; SECTION_CELLS]);
                            // Water at the top of every section: hidden under
                            // the section above, so only the topmost one shows a
                            // face — enough to keep the translucent order
                            // populated without shaping the rest.
                            states[15 << 8] = 80;
                            DecodedSection {
                                non_air: SECTION_CELLS as i16,
                                states,
                                biomes: [0; 64],
                            }
                        })
                        .collect(),
                    block_entities: Vec::new(),
                    light: DecodedLightData {
                        sky_mask: Vec::new(),
                        block_mask: Vec::new(),
                        empty_sky_mask: Vec::new(),
                        empty_block_mask: Vec::new(),
                        sky_arrays: Vec::new(),
                        block_arrays: Vec::new(),
                    },
                })
                .unwrap();
        }

        let mut world = WorldState::new(
            DimensionMeta {
                name: "minecraft:overworld".to_string(),
                min_y: 0,
                height: 64,
                has_skylight: true,
            },
            BlockTable::builtin(),
        );
        let camera = [8.0, 8.0, 8.0];
        load_column(&mut world);
        world.rebuild_dirty_bounded(usize::MAX, camera).unwrap();
        assert!(world.metrics.total_quads > 0);
        assert!(world.metrics.packed_vertices > 0);
        assert!(world.metrics.translucent_quads > 0);
        assert_matches_recompute(&mut world);

        // Releasing the VRAM-uploaded section drops only its packed vertex copy.
        // The topmost section is the one whose water survives the mesh, so it
        // also owns the kept translucent quads the re-sort below rewrites.
        let released = SectionCoord(0, 3, 0);
        assert!(world.release_uploaded_section_cpu_copies(released) > 0);
        assert_matches_recompute(&mut world);

        // The released section's camera-driven re-sort replaces its stored order
        // rather than adding a second one.
        world
            .derive_section_artifacts(released, [40.0, 8.0, 8.0])
            .unwrap();
        assert_matches_recompute(&mut world);

        // Unloading the column removes every section's contribution.
        world.unload_chunk(0, 0);
        assert_eq!(world.metrics.total_quads, 0);
        assert_eq!(world.metrics.packed_vertices, 0);
        assert_eq!(world.metrics.translucent_quads, 0);
        assert_matches_recompute(&mut world);

        // A re-loaded column contributes again from zero.
        load_column(&mut world);
        world.rebuild_dirty_bounded(usize::MAX, camera).unwrap();
        assert!(world.metrics.packed_vertices > 0);
        assert_matches_recompute(&mut world);
    }

    #[test]
    fn dynamic_mod_states_keep_full_u32_identity_and_sparse_light_facts() {
        let dynamic_id = 1_000_042;
        let facts = (14u8 << 4) | 15;
        let mut blocks = BlockTable::builtin();
        assert_eq!(
            blocks.install_dynamic_mod_states(&[(
                dynamic_id,
                "examplemod:lamp".to_string(),
                facts,
            )]),
            1
        );
        assert_eq!(blocks.state_name(dynamic_id), Some("examplemod:lamp"));
        let fact = blocks.dynamic_light_fact(dynamic_id).unwrap();
        assert_eq!((fact.opacity, fact.emission), (15, 14));
        assert!(fact.occlusion.iter().all(|&face| face == 0x0f));

        // Force the kernel palette past its 256-entry indirect path. The
        // dynamic overlay must still preserve the full u32 id even though
        // the legacy direct encoding is only 15 bits wide.
        let mut states = [0u32; SECTION_CELLS];
        for (index, state) in states.iter_mut().enumerate() {
            *state = (index % 300 + 1) as u32;
        }
        states[SECTION_CELLS - 1] = dynamic_id;
        let mut dynamic = BTreeMap::new();
        let section = StoredSection::from_states(
            &states,
            [0; LIGHT_BYTES],
            [0; LIGHT_BYTES],
            &blocks,
            blocks.state_count(),
            &mut dynamic,
        )
        .unwrap();
        assert_eq!(section.state_at(SECTION_CELLS - 1, &dynamic), dynamic_id);
        assert_eq!(
            section
                .to_mesh_section(
                    &blocks,
                    &dynamic,
                    &BiomeTintRing::from_section(&blocks.biome_tints, &section),
                )
                .blocks[SECTION_CELLS - 1]
                .state_id,
            dynamic_id
        );
    }

    #[test]
    fn vanilla_biome_defaults_and_grass_modifiers_are_seeded() {
        let resolver = BiomeTintResolver::default();
        let plains = resolver.resolve(39, BiomeTintKind::Grass, 0);
        let desert = resolver.resolve(14, BiomeTintKind::Grass, 0);
        let jungle = resolver.resolve(28, BiomeTintKind::Grass, 0);
        let swamp = resolver.resolve(53, BiomeTintKind::Grass, 0);
        assert!(plains != 0 && desert != 0 && jungle != 0);
        assert_ne!(plains, desert);
        assert_ne!(plains, jungle);
        assert_ne!(desert, jungle);
        assert_eq!(swamp, 0x6a7039);
        assert_eq!(resolver.resolve(53, BiomeTintKind::Water, 0), 0x617b64);
        let dark_forest = resolver.resolve(8, BiomeTintKind::Grass, 0);
        let forest = resolver.resolve(21, BiomeTintKind::Grass, 0);
        assert_ne!(dark_forest, forest);
    }

    /// Empty light payload: no masks, no section arrays.
    fn no_light() -> DecodedLightData {
        DecodedLightData {
            sky_mask: Vec::new(),
            block_mask: Vec::new(),
            empty_sky_mask: Vec::new(),
            empty_block_mask: Vec::new(),
            sky_arrays: Vec::new(),
            block_arrays: Vec::new(),
        }
    }

    /// One-column overworld world with a single stone section and its
    /// resident mesh — the fixture both respawn tests start from.
    fn world_with_one_loaded_section() -> (WorldState, SectionCoord) {
        let mut world = WorldState::new(DimensionMeta::default(), BlockTable::builtin());
        let states = [1; SECTION_CELLS];
        let mut dynamic = BTreeMap::new();
        let section = StoredSection::from_states(
            &states,
            [0; LIGHT_BYTES],
            [0; LIGHT_BYTES],
            &world.blocks,
            world.state_count,
            &mut dynamic,
        )
        .unwrap();
        let coord = SectionCoord(0, world.dimension.min_section_y(), 0);
        world.mesh_cache.insert_compressed(
            coord,
            section.to_compressed_mesh_section(
                &world.blocks,
                &dynamic,
                &BiomeTintRing::from_section(&world.blocks.biome_tints, &section),
            ),
        );
        world.columns.insert(
            (0, 0),
            ChunkColumn {
                cx: 0,
                cz: 0,
                sections: vec![section],
            },
        );
        (world, coord)
    }

    /// Vanilla `handleRespawn` compares the packet's dimension with the
    /// current level's and only rebuilds the level when they differ. A death
    /// followed by a respawn in the same dimension must keep every loaded
    /// column and its meshes.
    #[test]
    fn same_dimension_respawn_keeps_loaded_columns_and_meshes() {
        let (mut world, coord) = world_with_one_loaded_section();
        let dimension = world.dimension.clone();
        world
            .apply_play_event(&PlayEvent::Respawn { dimension, game_mode: 0 })
            .unwrap();
        assert!(
            !world.take_respawn_changed_dimension(),
            "same-dimension respawn is not a level swap"
        );
        assert!(
            world.columns.contains_key(&(0, 0)),
            "loaded columns survive a same-dimension respawn"
        );
        assert!(
            world.mesh_cache.section(coord).is_some(),
            "resident section meshes survive a same-dimension respawn"
        );
    }

    /// …and a respawn that names another dimension is a full level swap.
    #[test]
    fn cross_dimension_respawn_wipes_loaded_columns_and_meshes() {
        let (mut world, coord) = world_with_one_loaded_section();
        let nether = DimensionMeta {
            name: "minecraft:the_nether".to_string(),
            min_y: 0,
            height: 256,
            has_skylight: false,
        };
        world
            .apply_play_event(&PlayEvent::Respawn {
                dimension: nether.clone(),
                game_mode: 0,
            })
            .unwrap();
        assert!(world.take_respawn_changed_dimension());
        assert_eq!(world.dimension, nether);
        assert!(world.columns.is_empty(), "the old dimension's columns drop");
        assert!(
            world.mesh_cache.section(coord).is_none(),
            "and so do its resident section meshes"
        );
    }

    #[test]
    fn w18_local_player_attribute_evaluates_base_and_all_three_modifier_ops() {
        use crate::protocol::{WireAttribute, WireAttributeModifier};

        let mut world = WorldState::new(DimensionMeta::default(), BlockTable::builtin());
        world.local_player_entity_id = Some(7);
        world.entity_attributes.insert(
            7,
            vec![WireAttribute {
                attribute: WorldState::vanilla_attribute_id("player.block_interaction_range")
                    .unwrap(),
                base: 4.5,
                modifiers: vec![
                    WireAttributeModifier {
                        id: "minecraft:creative_mode_block_range".into(),
                        amount: 0.5,
                        operation: 0,
                    },
                    WireAttributeModifier {
                        id: "test:mult_base".into(),
                        amount: 0.2,
                        operation: 1,
                    },
                    WireAttributeModifier {
                        id: "test:mult_total".into(),
                        amount: 0.5,
                        operation: 2,
                    },
                ],
            }],
        );
        // (4.5 + 0.5) * (1.0 + 0.2) * (1.0 + 0.5) = 5.0 * 1.2 * 1.5 = 9.0
        let val_ns = world
            .local_player_attribute("minecraft:player.block_interaction_range")
            .expect("namespaced lookup");
        let val_bare = world
            .local_player_attribute("player.block_interaction_range")
            .expect("bare lookup");
        assert!((val_ns - 9.0).abs() < 1e-9, "got {val_ns}");
        assert!((val_bare - 9.0).abs() < 1e-9, "got {val_bare}");
        assert!(world
            .local_player_attribute("minecraft:player.entity_interaction_range")
            .is_none());
    }

    #[test]
    fn w19_classify_render_shape_handles_modded_cross_plants_when_collision_empty() {
        let full_box = [LocalBox {
            min: [0.0, 0.0, 0.0],
            max: [1.0, 1.0, 1.0],
        }];
        for name in [
            "prairie_grass",
            "mystic_fern",
            "blueberry_bush",
            "glow_mushroom",
            "nether_sprouts",
            "crimson_roots",
            "tomato_crop",
            "cave_vines",
        ] {
            assert_eq!(
                classify_render_shape(name, &full_box, &[]),
                BlockShape::CrossPlant,
                "{name} with empty collision must render as CrossPlant"
            );
            assert_ne!(
                classify_render_shape(name, &full_box, &[0]),
                BlockShape::CrossPlant,
                "{name} with solid collision must not render as CrossPlant"
            );
        }
    }

    /// `data_kept` gates the local player's attribute modifiers and tracked
    /// metadata/pose across a same-dimension respawn; base attribute values
    /// survive either way like vanilla's `setBaseFrom`.
    #[test]
    fn respawn_data_kept_gates_attribute_modifiers_and_tracked_data() {
        use crate::protocol::WireAttributeModifier;
        let mut world = WorldState::new(DimensionMeta::default(), BlockTable::builtin());
        world.local_player_entity_id = Some(7);
        world.entity_attributes.insert(
            7,
            vec![WireAttribute {
                attribute: 1,
                base: 2.0,
                modifiers: vec![WireAttributeModifier {
                    id: "minecraft:test_modifier".to_string(),
                    amount: 0.5,
                    operation: 0,
                }],
            }],
        );
        world.entity_metadata.insert(7, Vec::new());
        world.entity_poses.insert(7, 2);
        let dimension = world.dimension.clone();

        world
            .apply_play_event_with_respawn_data(&PlayEvent::Respawn { dimension, game_mode: 0 }, 0)
            .unwrap();
        let attributes = world.entity_attributes.get(&7).unwrap();
        assert_eq!(attributes[0].base, 2.0, "base values survive");
        assert!(
            attributes[0].modifiers.is_empty(),
            "data_kept 0 drops attribute modifiers"
        );
        assert!(!world.entity_metadata.contains_key(&7));
        assert!(!world.entity_poses.contains_key(&7));

        world.entity_metadata.insert(7, Vec::new());
        world.entity_poses.insert(7, 2);
        world.entity_attributes.get_mut(&7).unwrap()[0]
            .modifiers
            .push(WireAttributeModifier {
                id: "minecraft:test_modifier".to_string(),
                amount: 0.5,
                operation: 0,
            });
        world
            .apply_play_event_with_respawn_data(
                &PlayEvent::Respawn { dimension: world.dimension.clone(), game_mode: 0 },
                RESPAWN_KEEP_ALL,
            )
            .unwrap();
        assert!(
            !world.entity_attributes.get(&7).unwrap()[0]
                .modifiers
                .is_empty(),
            "KEEP_ATTRIBUTES keeps modifiers"
        );
        assert!(world.entity_metadata.contains_key(&7));
        assert!(world.entity_poses.contains_key(&7));
    }

    /// `0x2A` must reach the local `LightEngine`: without the re-feed, the
    /// engine keeps deriving light from the facts it ingested at chunk load
    /// and the next local edit writes that stale light back over the server's
    /// arrays. Vanilla `readSectionList` also calls
    /// `setSectionDirtyWithNeighbors` per updated section.
    #[test]
    fn light_update_refeeds_the_light_engine_and_dirties_border_neighbours() {
        use crate::protocol::DecodedSection;
        const LAMP: u32 = 1_000_000;
        // A one-section window keeps `cells_per_chunk` equal to one stored
        // section, so the ingestion helper accepts the column.
        let dimension = DimensionMeta {
            name: "megu:test_flat".to_string(),
            min_y: 0,
            height: 16,
            has_skylight: false,
        };
        let mut world = WorldState::new(dimension, BlockTable::builtin());
        // A mod lamp state creates the engine without a version pack and
        // gives the column an emitter the engine derives light from.
        assert_eq!(
            world.install_dynamic_mod_registry_states(&[(LAMP, "megu:test_lamp".into(), 0xf0)]),
            1
        );
        let mut states = [0u32; SECTION_CELLS];
        states[section_index(8, 8, 8)] = LAMP;
        world
            .apply_chunk(DecodedChunk {
                cx: 0,
                cz: 0,
                sections: vec![DecodedSection {
                    non_air: 1,
                    states: Box::new(states),
                    biomes: [0; 64],
                }],
                block_entities: Vec::new(),
                // A saturated block-light section: the packet below zeroes it
                // while the lamp keeps the engine's own derivation non-zero.
                light: DecodedLightData {
                    sky_mask: Vec::new(),
                    block_mask: vec![0b10],
                    empty_sky_mask: Vec::new(),
                    empty_block_mask: Vec::new(),
                    sky_arrays: Vec::new(),
                    block_arrays: vec![[0xffu8; LIGHT_BYTES]],
                },
            })
            .unwrap();
        // A loaded border neighbour with a resident mesh of its own.
        let mut solid = [0u32; SECTION_CELLS];
        solid[0] = 1;
        world
            .apply_chunk(DecodedChunk {
                cx: 1,
                cz: 0,
                sections: vec![DecodedSection {
                    non_air: 1,
                    states: Box::new(solid),
                    biomes: [0; 64],
                }],
                block_entities: Vec::new(),
                light: no_light(),
            })
            .unwrap();
        assert_eq!(
            world.light_engine_ingests, 0,
            "chunk loads ingest through `load_light_chunk` without counting"
        );
        // Settle both freshly inserted columns so the dirty set below only
        // carries what the light packet adds.
        let _ = world.mesh_cache.rebuild_dirty(usize::MAX);

        // The server reports "no block light" for the lamp column — light
        // section index 1 is the column's only payload section — which the
        // engine's lamp-derived section disagrees with.
        world
            .apply_light_update(
                0,
                0,
                &DecodedLightData {
                    sky_mask: Vec::new(),
                    block_mask: vec![0b10],
                    empty_sky_mask: Vec::new(),
                    empty_block_mask: Vec::new(),
                    sky_arrays: Vec::new(),
                    block_arrays: vec![[0u8; LIGHT_BYTES]],
                },
            )
            .unwrap();

        assert_eq!(
            world.light_engine_ingests, 1,
            "the engine is re-fed through the chunk-load ingestion helper"
        );
        let engine = world.light_engine.as_ref().expect("engine present");
        let engine_light = engine
            .section(0, 0, LightKind::Block, 1)
            .expect("engine holds the column");
        let read_nibble = |bytes: &[u8; LIGHT_BYTES], idx: usize| -> u8 {
            (bytes[idx / 2] >> ((idx & 1) * 4)) & 0x0f
        };
        assert_eq!(
            read_nibble(&engine_light, section_index(8, 8, 8)),
            15,
            "the engine derives the lamp's light instead of keeping a stale section"
        );
        assert_eq!(
            world.columns.get(&(0, 0)).expect("column loaded").sections[0].block_light,
            [0u8; LIGHT_BYTES],
            "the server's arrays stay authoritative for meshing"
        );

        let rebuilt = world.mesh_cache.rebuild_dirty(usize::MAX);
        assert!(
            rebuilt.contains(&SectionCoord(0, 0, 0)),
            "the updated section remeshes"
        );
        assert!(
            rebuilt.contains(&SectionCoord(1, 0, 0)),
            "its border neighbours remesh too (`setSectionDirtyWithNeighbors`)"
        );
    }

    /// Task 1A regression: `unload_chunk` releases the column from the local
    /// `LightEngine` (and its ingested-repair marker), so light column count
    /// and heap track the loaded working set instead of growing with travel
    /// distance. A subsequent chunk load re-ingests the column cleanly.
    #[test]
    fn unload_chunk_releases_light_engine_column() {
        use crate::protocol::DecodedSection;
        const LAMP: u32 = 1_000_000;
        let dimension = DimensionMeta {
            name: "megu:test_flat".to_string(),
            min_y: 0,
            height: 16,
            has_skylight: false,
        };
        let mut world = WorldState::new(dimension, BlockTable::builtin());
        assert_eq!(
            world.install_dynamic_mod_registry_states(&[(LAMP, "megu:test_lamp".into(), 0xf0)]),
            1
        );
        let mut states = [0u32; SECTION_CELLS];
        states[section_index(8, 8, 8)] = LAMP;
        let chunk = || DecodedChunk {
            cx: 0,
            cz: 0,
            sections: vec![DecodedSection {
                non_air: 1,
                states: Box::new(states),
                biomes: [0; 64],
            }],
            block_entities: Vec::new(),
            light: no_light(),
        };
        world.apply_chunk(chunk()).unwrap();
        let heap_loaded = world.light_engine_heap_bytes();
        assert!(heap_loaded > 0, "engine holds the ingested column");
        assert_eq!(world.light_engine_loaded_chunk_count(), 1);
        world.light_engine_ingested.insert((0, 0));

        world.unload_chunk(0, 0);

        assert!(!world.columns.contains_key(&(0, 0)), "column unloaded");
        assert_eq!(
            world.light_engine_loaded_chunk_count(),
            0,
            "unload drops the engine column"
        );
        assert_eq!(
            world.light_engine_heap_bytes(),
            0,
            "unload shrinks engine heap; it no longer grows with travel distance"
        );
        assert!(
            !world.light_engine_ingested.contains(&(0, 0)),
            "ingested-repair marker is cleared with the column"
        );
        // Unloading an absent column stays idempotent, and reloading
        // re-ingests the column's light facts.
        world.unload_chunk(0, 0);
        assert_eq!(world.light_engine_loaded_chunk_count(), 0);
        world.apply_chunk(chunk()).unwrap();
        assert_eq!(world.light_engine_loaded_chunk_count(), 1);
        assert!(world.light_engine_heap_bytes() > 0);
        let engine = world.light_engine.as_ref().expect("engine present");
        let engine_light = engine
            .section(0, 0, LightKind::Block, 1)
            .expect("reloaded column in engine");
        let read_nibble = |bytes: &[u8; LIGHT_BYTES], idx: usize| -> u8 {
            (bytes[idx / 2] >> ((idx & 1) * 4)) & 0x0f
        };
        assert_eq!(
            read_nibble(&engine_light, section_index(8, 8, 8)),
            15,
            "reloaded column is re-ingested and relit"
        );
    }

    /// R-2: the families the audit found dropped must decode into a typed
    /// visual rather than `Generic`, keyed on the block-entity id the chunk
    /// payload carries.
    #[test]
    fn dropped_ber_families_decode_into_typed_visuals() {
        let conduit = NbtValue::Compound(std::collections::HashMap::from([(
            "Active".to_owned(),
            NbtValue::Byte(1),
        )]));
        assert_eq!(
            block_entity_visual_from("conduit", "minecraft:conduit", Some(&conduit), None, 0),
            BlockEntityVisualState::Conduit { active: true }
        );
        assert_eq!(
            block_entity_visual_from("conduit", "minecraft:conduit", None, None, 0),
            BlockEntityVisualState::Conduit { active: false }
        );
        assert_eq!(
            block_entity_visual_from("end_portal", "minecraft:end_portal", None, None, 0),
            BlockEntityVisualState::EndPortal
        );
        assert_eq!(
            block_entity_visual_from("end_gateway", "minecraft:end_gateway", None, None, 0),
            BlockEntityVisualState::EndGateway
        );
        // A moving piston block keeps its block-state-derived visual, and a
        // `piston_head` block dispatches through the same arm.
        for block in ["minecraft:moving_piston", "minecraft:piston_head"] {
            assert_eq!(
                block_entity_visual_from("piston", block, None, Some(0), 1),
                BlockEntityVisualState::Piston {
                    extending: true,
                    facing: 1
                },
                "{block}"
            );
        }
    }

    /// R-1 (bounded, family material): a bed's sheet is chosen by its dye and
    /// the dye only exists in the block state, so the visual must carry it —
    /// otherwise every bed renders `entity/bed/red.png`. The ordinals are
    /// `DyeColor`'s declaration order from the graphics facts.
    #[test]
    fn bed_visual_carries_the_block_state_dye() {
        // The fact path itself, over a sentinel artifact: no hand-written dye
        // table can turn `sentry3` into `3`.
        let sentinel =
            crate::visual_facts::VisualFacts::parse(
                &crate::visual_facts::test_fixture::artifact(),
                std::path::Path::new("fixture.json"),
            )
            .expect("fixture must parse");
        assert_eq!(
            dye_ordinal_from(Some(&sentinel), "minecraft:sentry3_bed", "_bed"),
            Some(3)
        );
        assert_eq!(
            dye_ordinal_from(Some(&sentinel), "minecraft:sentry3_bed", "_shulker_box"),
            None
        );
        assert_eq!(dye_ordinal_from(None, "minecraft:sentry3_bed", "_bed"), None);
        if graphics_facts().is_none() {
            return;
        }
        assert_eq!(dye_color_from_base_name("minecraft:blue_bed", "_bed"), Some(11));
        assert_eq!(
            dye_color_from_base_name("minecraft:light_blue_bed", "_bed"),
            Some(3)
        );
        assert_eq!(
            dye_color_from_base_name("minecraft:light_blue_shulker_box", "_shulker_box"),
            Some(3)
        );
        assert_eq!(dye_color_from_base_name("minecraft:oak_planks", "_bed"), None);
        assert_eq!(
            block_entity_visual_from("bed", "minecraft:blue_bed", None, None, 0),
            BlockEntityVisualState::Bed { color: 11 }
        );
        // A bed whose block state has not arrived yet falls back to red — the
        // sheet Vanilla's `Sheets.BED_TEXTURES` defaults to for the model.
        assert_eq!(
            block_entity_visual_from("bed", "", None, None, 0),
            BlockEntityVisualState::Bed { color: 14 }
        );
    }

    // -----------------------------------------------------------------------
    // NFB-2 / NFB-3: state-property tints and waterlogged fluid cells
    // -----------------------------------------------------------------------

    fn redstone_wire_rows() -> String {
        let zeros = vec!["0"; 16].join(",");
        let empty = vec!["[]"; 16].join(",");
        format!(
            r#"{{"blocks":[["minecraft:redstone_wire",0,16]],"flags":[{zeros}],
                "full_sides":[{zeros}],"shapes":[{{"min":[0,0,0],"max":[1,1,1]}}],
                "collision_shapes":[{empty}]}}"#
        )
    }
    fn redstone_wire_registry() -> String {
        r#"[{"name":"redstone_wire","minStateId":0,"maxStateId":15,
            "states":[{"name":"power","type":"integer","num_values":16,
            "values":[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15]}]}]"#
            .to_string()
    }
    /// Vanilla 1.21.1 `RedStoneWireBlock` power colours, pinned from the jar.
    /// The production path is `redstone_wire_tint.rgb` in the graphics facts;
    /// this constant only exists so the pin fails if the artifact is edited.
    /// `BlockColors` registers `redstone_wire` with `fhq.f` →
    /// `RedStoneWireBlock.getColorForPower(state.getValue(POWER))`, whose
    /// `k`-pair builds `f = power/15f`, `r = f*0.6 + (f > 0 ? 0.4 : 0.3)`,
    /// `g = clamp(f²*0.7 - 0.5, 0, 1)`, `b = clamp(f²*0.6 - 0.7, 0, 1)` and
    /// packs through `Mth.color`'s `Mth.floor(c * 255f)`.
    const REDSTONE_POWER_COLORS: [u32; 16] = [
        0x4c0000, 0x700000, 0x7a0000, 0x840000, 0x8e0000, 0x990000, 0xa30000, 0xad0000, 0xb70000,
        0xc10000, 0xcc0000, 0xd60000, 0xe00000, 0xea0600, 0xf41b00, 0xff3200,
    ];
    /// The graphics facts are a local generator output (`assets/**` is
    /// gitignored), so a checkout without them prints why the artifact-driven
    /// assertions skip instead of passing them silently.
    fn graphics_facts() -> Option<&'static crate::visual_facts::VisualFacts> {
        let facts = crate::visual_facts::active();
        if facts.is_none() {
            eprintln!(
                "skip: {}",
                crate::visual_facts::unavailable_reason().unwrap_or("graphics facts absent")
            );
        }
        facts
    }
    /// The level-event sound facts are a local generator output too, so a
    /// checkout without them prints why these assertions skip.
    fn level_event_sounds_present() -> bool {
        if crate::level_event_sounds::active().is_some() {
            return true;
        }
        eprintln!(
            "skip: {}",
            crate::level_event_sounds::missing_reason().unwrap_or("level event sound facts absent")
        );
        false
    }
    /// Applying a `level_event` keeps the visual record *and* queues the sound
    /// the vanilla `LevelRenderer` case plays at the block centre.
    #[test]
    fn level_event_queues_the_vanilla_sound_cue() {
        if !level_event_sounds_present() {
            return;
        }
        let mut world = WorldState::new(
            DimensionMeta {
                name: "megu:test_snapshot".to_string(),
                min_y: 0,
                height: 16,
                has_skylight: false,
            },
            BlockTable::builtin(),
        );
        world
            .apply_play_event(&PlayEvent::LevelEvent {
                event: 1030,
                pos: [2, 70, -3],
                data: 0,
                disable_relative_volume: false,
            })
            .expect("a level_event applies");
        // The effect channel is untouched: the renderer still sees the record.
        assert_eq!(world.level_events.len(), 1);
        assert_eq!(world.level_events.front().map(|row| row.0), Some(1030));
        let cue = world
            .level_event_sound_cues
            .front()
            .expect("the anvil case queues its sound");
        assert_eq!(cue.event, 1030);
        assert_eq!(cue.center, [2.5, 70.5, -2.5]);
        assert_eq!(cue.name.as_deref(), Some("minecraft:block.anvil.use"));
        assert_eq!(cue.source.as_deref(), Some("BLOCKS"));
        assert_eq!(cue.source_id, Some(4));
        assert_eq!(cue.volume, Some(1.0));
        assert!(cue.pitch.is_none());
        let mut mid = || 0.5;
        assert_eq!(
            cue.pitch_term
                .as_ref()
                .and_then(|term| term.eval(&mut mid, None)),
            Some(0.95)
        );
        // An id the pinned jar does not dispatch queues nothing at all.
        let before = world.level_event_sound_cues.len();
        world
            .apply_play_event(&PlayEvent::LevelEvent {
                event: 1006,
                pos: [0, 70, 0],
                data: 0,
                disable_relative_volume: false,
            })
            .expect("a retired id still applies as a visual record");
        assert_eq!(world.level_event_sound_cues.len(), before);
    }
    #[test]
    fn redstone_wire_power_gradient_matches_the_vanilla_sixteen_entries() {
        let Some(facts) = crate::visual_facts::active() else {
            return;
        };
        assert_eq!(facts.wire_colors(), &REDSTONE_POWER_COLORS);
        let table = BlockTable::from_json_bytes_with_registry(
            redstone_wire_rows().as_bytes(),
            Some(redstone_wire_registry().as_bytes()),
        )
        .expect("fixture must load");
        assert_eq!(
            table.state_name(7),
            Some("minecraft:redstone_wire[power=7]"),
            "the fixture narrows the state name to the property under test"
        );
        for (power, &expected) in REDSTONE_POWER_COLORS.iter().enumerate() {
            let block = table.mesh_block(power as u32);
            assert_eq!(block.flags & TINTED, TINTED, "power {power} must tint");
            assert_eq!(
                block.tint, expected,
                "power {power}: the artifact's colour must land on the mesh block"
            );
            // The gradient is a constant table, not a biome sample: the ring
            // must never overwrite it with colormap output.
            assert_eq!(table.biome_tint_kind(power as u32), None);
            assert_eq!(table.mesh_block_for_biome(power as u32, 39).tint, expected);
        }
        assert_eq!(table.mesh_block(0).tint, 0x4c0000, "unpowered is #4C0000");
        assert_eq!(table.mesh_block(15).tint, 0xff3200, "full power is #FF3200");
    }
    #[test]
    fn state_property_reads_only_bracketed_pairs() {
        assert_eq!(
            state_property("minecraft:redstone_wire[power=12]", "power"),
            Some("12")
        );
        assert_eq!(
            state_property("minecraft:chain[axis=y,waterlogged=true]", "waterlogged"),
            Some("true")
        );
        assert_eq!(state_property("minecraft:stone", "power"), None);
        assert_eq!(state_property("minecraft:stone[axis=y]", "power"), None);
        assert_eq!(state_property("minecraft:stone[axis=y", "axis"), None);
    }

    /// `oak_slab` rows: `flags` and `full_sides` are the real 1.21.1 values
    /// (`type` fastest-declared, `waterlogged` fastest-varying), the shape
    /// table is trimmed to the three boxes the render-shape classifier reads.
    const SLAB_ROWS: &str = r#"{"blocks":[["minecraft:oak_slab",0,6]],
        "flags":[24,8,24,8,24,8],"full_sides":[2,2,1,1,63,63],
        "shapes":[{"min":[0,0,0],"max":[1,1,1]},
            {"min":[0,0,0],"max":[1,0.5,1]},
            {"min":[0,0.5,0],"max":[1,1,1]}],
        "collision_shapes":[[1],[1],[2],[2],[0],[0]]}"#;
    const SLAB_REGISTRY: &str = r#"[{"name":"oak_slab","minStateId":0,"maxStateId":5,
        "states":[{"name":"type","values":["bottom","top","double"]},
            {"name":"waterlogged","type":"bool"}]}]"#;
    fn waterlogged_slab_table() -> BlockTable {
        BlockTable::from_json_bytes_with_registry(
            SLAB_ROWS.as_bytes(),
            Some(SLAB_REGISTRY.as_bytes()),
        )
        .expect("fixture must load")
    }
    #[test]
    fn waterlogged_states_carry_a_real_water_source() {
        let table = waterlogged_slab_table();
        assert_eq!(
            table.state_name(0),
            Some("minecraft:oak_slab[type=bottom,waterlogged=true]")
        );
        assert_eq!(
            table.state_name(1),
            Some("minecraft:oak_slab[type=bottom,waterlogged=false]")
        );
        let wet = table.mesh_block(0);
        assert_ne!(wet.flags & WATERLOGGED, 0, "FLAG_FLUID is the water bit");
        assert_ne!(wet.flags & FLUID_TINTED, 0, "water quads take the water tint");
        assert_eq!(wet.fluid_tint, 0x3f76e4, "default water colour");
        assert_eq!(
            wet.shape(),
            BlockShape::SlabBottom,
            "the slab keeps its own shape"
        );
        assert_eq!(
            table.fluid_cell(0).kind,
            None,
            "the physics fluid cell is deliberately untouched"
        );

        let dry = table.mesh_block(1);
        assert_eq!(dry.flags & WATERLOGGED, 0, "no water in a dry state");
        assert_eq!(dry.flags & FLUID_TINTED, 0);
        assert_eq!(dry.shape(), BlockShape::SlabBottom);

        // `type=double` is a full cube and still holds its source.
        assert_eq!(table.mesh_block(4).shape(), BlockShape::Cube);
        assert_ne!(table.mesh_block(4).flags & WATERLOGGED, 0);
        assert_eq!(table.mesh_block(5).flags & WATERLOGGED, 0);
    }

    #[test]
    fn waterlogged_slab_emits_water_quads_and_a_dry_slab_does_not() {
        let table = waterlogged_slab_table();
        let light = Light::new(0, 15);
        let mut section = Section::filled(Block::AIR, light);
        section.set(4, 4, 4, table.mesh_block(0), light);
        let wet = megu_client_mesh::mesh_section(&section.view());
        let water: Vec<_> = wet
            .iter()
            .filter(|quad| quad.fluid_kind == WATER && quad.layer == Layer::Fluid)
            .collect();
        assert!(
            !water.is_empty(),
            "a waterlogged bottom slab must tessellate its water"
        );
        assert!(
            water
                .iter()
                .all(|quad| quad.state_id == 0 && quad.tint == 0x3f76e4),
            "the water quotes the slab's state id and the water tint"
        );
        // The slab keeps its own cutout quads beside the water.
        assert!(wet.iter().any(|quad| quad.layer == Layer::Cutout));

        let mut dry_section = Section::filled(Block::AIR, light);
        dry_section.set(4, 4, 4, table.mesh_block(1), light);
        let dry = megu_client_mesh::mesh_section(&dry_section.view());
        assert!(
            dry.iter().all(|quad| quad.fluid_kind == NO_FLUID),
            "a dry slab must not fake water"
        );
        assert!(dry.iter().any(|quad| quad.layer == Layer::Cutout));
    }

    /// The pinned asset pair, when this checkout has it: `assets/` is
    /// generated data, so the test skips instead of failing without it. It is
    /// the only check that the real `blocks_1211.json` property order and the
    /// real `flags` column feed both fixes.
    #[test]
    fn pinned_asset_pair_feeds_waterlogging_and_the_power_gradient() {
        let Some(dir) = kernel_asset_dirs().into_iter().find(|dir| {
            dir.join("block_states_1211.json").is_file() && dir.join("blocks_1211.json").is_file()
        }) else {
            return;
        };
        let table = BlockTable::from_json_file(&dir.join("block_states_1211.json"))
            .expect("pinned asset pair must load");
        let by_name = |needle: &str| {
            (0..table.state_count() as u32)
                .find(|&id| table.state_name(id) == Some(needle))
                .unwrap_or_else(|| panic!("{needle} is missing from the pinned asset"))
        };

        let dry_slab = by_name("minecraft:oak_slab[type=bottom,waterlogged=false]");
        let wet_slab = by_name("minecraft:oak_slab[type=bottom,waterlogged=true]");
        assert_eq!(table.mesh_block(dry_slab).flags & WATERLOGGED, 0);
        assert_ne!(table.mesh_block(wet_slab).flags & WATERLOGGED, 0);
        assert_eq!(
            table.mesh_block(wet_slab).shape(),
            BlockShape::SlabBottom,
            "the waterlogged slab keeps its shape beside the water"
        );
        assert_eq!(table.mesh_block(by_name("minecraft:stone")).flags & WATERLOGGED, 0);

        let mut seen = [false; 16];
        for id in 0..table.state_count() as u32 {
            let Some(name) = table.state_name(id) else {
                continue;
            };
            if !name.starts_with("minecraft:redstone_wire[") {
                continue;
            }
            let power = state_property(name, "power")
                .expect("the power property is declared")
                .parse::<u8>()
                .expect("power is an integer property");
            assert_eq!(
                table.mesh_block(id).tint,
                REDSTONE_POWER_COLORS[power as usize],
                "{name}"
            );
            seen[power as usize] = true;
        }
        assert!(seen.iter().all(|&hit| hit), "all 16 powers classify");
    }

    /// `BlockColors` puts `potted_fern` on the grass lambda (the same one
    /// `grass_block`/`fern` use) and `pink_petals` on that same grass lambda
    /// behind a `tintIndex == 0 → -1` guard — `fhq.k` in the pinned jar.
    /// `flowerbed_*` carries `tintindex 1` only, so the stems take the biome
    /// grass colour and the petals are untinted by their model.
    #[test]
    fn flower_pot_and_pink_petals_use_the_grass_lambda() {
        let Some(facts) = crate::visual_facts::active() else {
            return;
        };
        assert_eq!(state_tint("potted_fern", ""), (0x79c05a, true));
        assert_eq!(state_tint("pink_petals", ""), (0x79c05a, true));
        let petals = facts.tint_provider("pink_petals").expect("registered");
        assert!(petals.tint_index_gated && petals.returns_missing);
        // The constants and the gated kinds are all `BlockColors` evidence, not
        // a table this tree keeps.
        assert_eq!(state_tint("lily_pad", ""), (0x208030, false));
        assert_eq!(state_tint("birch_leaves", ""), (0x80a755, false));
        assert_eq!(state_tint("spruce_leaves", ""), (0x619961, false));
        assert_eq!(
            state_tint("attached_melon_stem", ""),
            (0xe0c71c, false),
            "the jar tints both attached stem families"
        );
        assert_eq!(
            state_tint("melon_stem", ""),
            (0, false),
            "a coarse name carries no `age` property"
        );
        assert_eq!(state_tint("oak_planks", ""), (0, false));
    }

    /// `BlockColors.createDefault()`'s stem lambda reads `StemBlock.AGE` and
    /// answers the vanilla gradient. The age-7 endpoint is the same colour the
    /// jar registers for `attached_pumpkin_stem` as a constant, so the formula
    /// and the artifact have to agree.
    #[test]
    fn stem_states_take_the_vanilla_age_gradient() {
        if crate::visual_facts::active().is_none() {
            return;
        }
        assert_eq!(
            state_tint("pumpkin_stem", "minecraft:pumpkin_stem[age=0]"),
            (0x00ff00, false)
        );
        assert_eq!(
            state_tint("pumpkin_stem", "minecraft:pumpkin_stem[age=7]"),
            (0xe0c71c, false)
        );
        assert_eq!(
            state_tint("melon_stem", "minecraft:melon_stem[age=3]"),
            (0x60e70c, false)
        );
        assert_eq!(
            state_tint("attached_pumpkin_stem", ""),
            (visual_facts::stem_age_tint(7), false),
            "the attached stem constant is the gradient's endpoint"
        );
        assert_eq!(
            state_tint("pumpkin_stem", ""),
            (0, false),
            "a coarse name carries no `age` property"
        );
    }

    /// The same gradient through the pinned asset pair: every `pumpkin_stem`
    /// and `melon_stem` state carries `age` in its canonical name, classifies
    /// as tinted, and quotes the formula's colour for that age.
    #[test]
    fn pinned_asset_stem_states_take_the_age_gradient() {
        let Some(dir) = kernel_asset_dirs().into_iter().find(|dir| {
            dir.join("block_states_1211.json").is_file() && dir.join("blocks_1211.json").is_file()
        }) else {
            return;
        };
        let table = BlockTable::from_json_file(&dir.join("block_states_1211.json"))
            .expect("pinned asset pair must load");
        for family in ["minecraft:pumpkin_stem[", "minecraft:melon_stem["] {
            let mut seen = [false; 8];
            for id in 0..table.state_count() as u32 {
                let Some(name) = table.state_name(id) else {
                    continue;
                };
                if !name.starts_with(family) {
                    continue;
                }
                let age = state_property(name, "age")
                    .expect("the age property is declared")
                    .parse::<u8>()
                    .expect("age is an integer property");
                let block = table.mesh_block(id);
                assert_eq!(block.tint, visual_facts::stem_age_tint(age), "{name}");
                assert_ne!(block.flags & TINTED, 0, "{name}");
                seen[usize::from(age)] = true;
            }
            assert!(seen.iter().all(|&hit| hit), "all 8 ages of {family} classify");
        }
    }
}

#[cfg(test)]
mod survival_wiring_tests {
    use super::*;
    use crate::protocol::AwardStatEntry;

    #[test]
    fn survival_packets_update_live_world_state() {
        let mut world =
            WorldState::new_without_registry(DimensionMeta::default(), BlockTable::builtin());
        world
            .apply_play_event(&PlayEvent::InitializeBorder {
                x: 0.0,
                z: 0.0,
                old_diameter: 100.0,
                new_diameter: 200.0,
                lerp_ms: 1000,
                portal_boundary: 29_999_984,
                warning_blocks: 10,
                warning_time: 15,
            })
            .unwrap();
        assert_eq!(world.world_border.warning_blocks, 10);
        assert_eq!(world.world_border.lerp_ticks_total, 20);
        for _ in 0..10 {
            world.tick_entities();
        }
        assert!((world.world_border.current_diameter - 150.0).abs() < 0.001);
        let (distance, intensity) = world.world_border.warning_at(70.0, 0.0);
        assert!((distance - 5.0).abs() < 0.01);
        assert!((intensity - 0.5).abs() < 0.01);
        for _ in 0..10 {
            world.tick_entities();
        }
        assert_eq!(world.world_border.current_diameter, 200.0);

        world
            .apply_play_event(&PlayEvent::SetDefaultSpawnPosition {
                pos: [12, 64, -8],
                angle: 0.5,
            })
            .unwrap();
        assert_eq!(world.default_spawn_position, Some(([12, 64, -8], 0.5)));
        world
            .apply_play_event(&PlayEvent::ChangeDifficulty {
                difficulty: 3,
                locked: true,
            })
            .unwrap();
        assert_eq!(world.difficulty, Some((3, true)));
        world
            .apply_play_event(&PlayEvent::TickingState {
                tick_rate: 12.5,
                frozen: true,
            })
            .unwrap();
        world
            .apply_play_event(&PlayEvent::TickingStep { steps: 4 })
            .unwrap();
        assert_eq!(world.server_tick_rate, 12.5);
        assert!(world.server_ticks_frozen);
        assert_eq!(world.server_tick_steps, 4);
        world
            .apply_play_event(&PlayEvent::AwardStats {
                entries: vec![
                    AwardStatEntry {
                        category: 8,
                        statistic: 25,
                        value: 123,
                    },
                    AwardStatEntry {
                        category: 0,
                        statistic: 7,
                        value: 9,
                    },
                ],
            })
            .unwrap();
        assert_eq!(world.statistics.get(&(8, 25)), Some(&123));
        world.apply_play_event(&PlayEvent::ChunkBatchStart).unwrap();
        assert!(world.chunk_batch_active);
        world
            .apply_play_event(&PlayEvent::ChunkBatchFinished(12))
            .unwrap();
        assert!(!world.chunk_batch_active);
        assert_eq!(world.last_chunk_batch_size, 12);
    }

    #[test]
    fn weather_game_events_ramp_rain_and_thunder_instead_of_snapping() {
        let mut world = WorldState::new(DimensionMeta::default(), BlockTable::load(None));
        assert!(!world.is_raining);
        assert_eq!((world.rain_level, world.thunder_level), (0.0, 0.0));

        // START_RAINING raises the flag and leaves the ramp to event 7;
        // vanilla never snaps the level to 1.0 here.
        world
            .apply_play_event(&PlayEvent::GameEvent {
                event: GAME_EVENT_START_RAINING,
                value: 0.0,
            })
            .unwrap();
        assert!(world.is_raining);
        assert_eq!(world.rain_level, 0.0);

        // RAIN_LEVEL_CHANGE drives the level, clamped NaN-safe to 0.0..=1.0.
        let rain_levels = [
            (0.2, 0.2),
            (0.75, 0.75),
            (1.5, 1.0),
            (-0.4, 0.0),
            (f32::NAN, 0.0),
        ];
        for (value, expected) in rain_levels {
            world
                .apply_play_event(&PlayEvent::GameEvent {
                    event: GAME_EVENT_RAIN_LEVEL_CHANGE,
                    value,
                })
                .unwrap();
            assert_eq!(world.rain_level, expected, "RAIN_LEVEL_CHANGE({value})");
        }

        // THUNDER_LEVEL_CHANGE owns the thunder level, same clamping.
        for (value, expected) in [(0.6, 0.6), (2.0, 1.0), (f32::INFINITY, 0.0)] {
            world
                .apply_play_event(&PlayEvent::GameEvent {
                    event: GAME_EVENT_THUNDER_LEVEL_CHANGE,
                    value,
                })
                .unwrap();
            assert_eq!(world.thunder_level, expected, "THUNDER_LEVEL_CHANGE({value})");
        }

        // STOP_RAINING clears the flag only: the level stays where event 7
        // last left it and thunder keeps its own level until event 8 moves
        // it, exactly like vanilla's separate flag/level pair.
        world
            .apply_play_event(&PlayEvent::GameEvent {
                event: GAME_EVENT_RAIN_LEVEL_CHANGE,
                value: 0.4,
            })
            .unwrap();
        let thunder = world.thunder_level;
        world
            .apply_play_event(&PlayEvent::GameEvent {
                event: GAME_EVENT_STOP_RAINING,
                value: 0.0,
            })
            .unwrap();
        assert!(!world.is_raining);
        assert_eq!(world.rain_level, 0.4);
        assert_eq!(world.thunder_level, thunder);

        // A non-weather event (3 = game mode change) touches no weather.
        world
            .apply_play_event(&PlayEvent::GameEvent {
                event: GAME_EVENT_START_RAINING,
                value: 0.0,
            })
            .unwrap();
        world
            .apply_play_event(&PlayEvent::GameEvent { event: 3, value: 2.0 })
            .unwrap();
        assert_eq!(world.game_mode, Some(2));
        assert!(world.is_raining);
        assert_eq!(world.rain_level, 0.0);
        assert_eq!(world.thunder_level, thunder);
    }

    /// `entity_visual_state` must surface the vanilla variant/collar/tame
    #[test]
    fn entity_visual_state_decodes_variant_collar_tame_and_horse_metadata() {
        use crate::protocol::DecodedEntityMetadataValue as Meta;
        let mut world = WorldState::new(DimensionMeta::default(), BlockTable::builtin());
        let spawn = |world: &mut WorldState, eid: i32, entity_type: i32| {
            world.entities.insert(
                eid,
                TrackedEntity {
                    eid,
                    uuid: [0; 16],
                    entity_type,
                    pos_q: [0; 3],
                    pos: [0.0; 3],
                    vel: [0.0; 3],
                    yaw_deg: 0.0,
                    pitch_deg: 0.0,
                    head_yaw_deg: 0.0,
                    on_ground: true,
                    hurt_ticks: 0,
                    last_animation: None,
                    equipment_slots: 0,
                    spawn_data: 0,
                    projectile_acceleration: 0.0,
                },
            );
        };
        let set_meta = |world: &mut WorldState, eid: i32, entries: Vec<(u8, Meta)>| {
            world.entity_metadata.insert(
                eid,
                entries
                    .into_iter()
                    .map(|(index, value)| DecodedEntityMetadataEntry { index, value })
                    .collect(),
            );
        };

        // Wolf (entity_type 122): tame bit 0x04 in the TamableAnimal flags
        // byte, collar dye 14, decoded zero-based wolf variant registry id 1.
        spawn(&mut world, 1, 122);
        set_meta(
            &mut world,
            1,
            vec![
                (17, Meta::Byte(0x04)),
                (20, Meta::VarInt(14)),
                (22, Meta::WolfVariant(1)),
            ],
        );
        let wolf = world.entity_visual_state(1).unwrap();
        assert_eq!(wolf.tame, Some(true));
        assert_eq!(wolf.collar_color, Some(14));
        assert_eq!(wolf.mob_variant, Some(1));
        assert_eq!(wolf.horse_variant, None);

        // Cat (15): variant 6, collar dye 9.
        spawn(&mut world, 2, 15);
        set_meta(
            &mut world,
            2,
            vec![
                (17, Meta::Byte(0x04)),
                (19, Meta::CatVariant(6)),
                (22, Meta::VarInt(9)),
            ],
        );
        let cat = world.entity_visual_state(2).unwrap();
        assert_eq!(cat.tame, Some(true));
        assert_eq!(cat.mob_variant, Some(6));
        assert_eq!(cat.collar_color, Some(9));

        // Horse (53): packed variant word, marking in bits 8..=15.
        spawn(&mut world, 3, 53);
        set_meta(&mut world, 3, vec![(18, Meta::VarInt(0x0302))]);
        assert_eq!(world.entity_visual_state(3).unwrap().horse_variant, Some(0x0302));

        // Boat (10) and chest boat (17) share `cov`'s TYPE slot.
        spawn(&mut world, 4, 10);
        set_meta(&mut world, 4, vec![(11, Meta::VarInt(4))]);
        assert_eq!(world.entity_visual_state(4).unwrap().mob_variant, Some(4));
        spawn(&mut world, 5, 17);
        set_meta(&mut world, 5, vec![(11, Meta::VarInt(8))]);
        assert_eq!(world.entity_visual_state(5).unwrap().mob_variant, Some(8));

        // Parrot (75), frog (43), fox (42), rabbit (84), axolotl (5).
        spawn(&mut world, 6, 75);
        set_meta(
            &mut world,
            6,
            vec![(17, Meta::Byte(0x04)), (19, Meta::VarInt(2))],
        );
        let parrot = world.entity_visual_state(6).unwrap();
        assert_eq!(parrot.tame, Some(true));
        assert_eq!(parrot.mob_variant, Some(2));

        spawn(&mut world, 7, 43);
        set_meta(&mut world, 7, vec![(17, Meta::FrogVariant(1))]);
        assert_eq!(world.entity_visual_state(7).unwrap().mob_variant, Some(1));

        spawn(&mut world, 8, 42);
        set_meta(&mut world, 8, vec![(17, Meta::VarInt(1))]);
        assert_eq!(world.entity_visual_state(8).unwrap().mob_variant, Some(1));

        // The rabbit `EVIL` id rides the same VarInt slot at 99.
        spawn(&mut world, 9, 84);
        set_meta(&mut world, 9, vec![(17, Meta::VarInt(99))]);
        assert_eq!(world.entity_visual_state(9).unwrap().mob_variant, Some(99));

        spawn(&mut world, 10, 5);
        set_meta(&mut world, 10, vec![(17, Meta::VarInt(4))]);
        assert_eq!(world.entity_visual_state(10).unwrap().mob_variant, Some(4));

        // Donkey (25) has no variant/collar/tame slots of its own: an
        // unrelated metadata index must not leak into the visual state.
        spawn(&mut world, 11, 25);
        set_meta(&mut world, 11, vec![(18, Meta::VarInt(7))]);
        let donkey = world.entity_visual_state(11).unwrap();
        assert_eq!(donkey.mob_variant, None);
        assert_eq!(donkey.horse_variant, None);
        assert_eq!(donkey.tame, None);
        assert_eq!(donkey.collar_color, None);

        // Sheep (87): `cga` allocates one accessor, `DATA_WOOL_ID` at 17 —
        // index 16 is `AgeableMob.DATA_BABY_ID`. The byte packs
        // `(color & 0x0F) | (sheared ? 0x10 : 0)`.
        spawn(&mut world, 12, 87);
        set_meta(&mut world, 12, vec![(17, Meta::Byte(0x1e))]);
        let sheep = world.entity_visual_state(12).unwrap();
        assert_eq!(sheep.sheep_color, Some(14));
        assert_eq!(sheep.sheep_sheared, Some(true));

        // Villager (113): `cmk`'s `DATA_VILLAGER_DATA` is 18 — `bsl` owns
        // the baby flag at 16 and `cmf` the unhappy counter at 17, so a
        // VarInt at 17 must not be read as villager data.
        spawn(&mut world, 13, 113);
        set_meta(
            &mut world,
            13,
            vec![
                (17, Meta::VarInt(9)),
                (
                    18,
                    Meta::VillagerData {
                        kind: 1,
                        profession: 2,
                        level: 3,
                    },
                ),
            ],
        );
        assert_eq!(
            world.entity_visual_state(13).unwrap().villager_data,
            Some((1, 2, 3))
        );

        // Shulker (88): `ckj` allocates ATTACH_FACE=16, PEEK=17, COLOR=18 in
        // clinit order — the peek byte is 17, not 18.
        spawn(&mut world, 14, 88);
        set_meta(
            &mut world,
            14,
            vec![(17, Meta::Byte(5)), (18, Meta::Byte(9))],
        );
        assert_eq!(world.entity_visual_state(14).unwrap().shulker_peek, Some(5));

        // Wither (119): `ciu` allocates TARGET_A/B/C at 16..=18 and
        // `DATA_ID_INV` last at 19 — index 16 is a head-target id, not the
        // invulnerability counter.
        spawn(&mut world, 15, 119);
        set_meta(
            &mut world,
            15,
            vec![(16, Meta::VarInt(42)), (19, Meta::VarInt(220))],
        );
        assert_eq!(
            world.entity_visual_state(15).unwrap().wither_invul_ticks,
            Some(220)
        );

        // Mooshroom (70): `cfr.cc` `DATA_TYPE` is the `ajy.e` String slot at
        // index 17 carrying the `MushroomType` serialized name
        // (`cfr.a.d` — `"red"`/`"brown"`).
        spawn(&mut world, 16, 70);
        set_meta(&mut world, 16, vec![(17, Meta::String("brown".to_owned()))]);
        assert_eq!(
            world
                .entity_visual_state(16)
                .unwrap()
                .mob_variant_text
                .as_deref(),
            Some("brown")
        );

        // Tropical fish (110): `cge.d` `DATA_VARIANT` is the `ajy.b` Int slot
        // at index 17 carrying the packed word verbatim — e.g. the `betty`
        // combination `cge.d(cge.b.k, cti.o, cti.a)`: pattern `k` is shape
        // `b` (1) slot 4, so `r = 1 | 4 << 8 = 1025`, body dye `o` = 14, pattern
        // dye `a` = 0 → `1025 | 14 << 16`.
        spawn(&mut world, 17, 110);
        set_meta(&mut world, 17, vec![(17, Meta::VarInt(918_529))]);
        assert_eq!(
            world.entity_visual_state(17).unwrap().tropical_fish_variant,
            Some(918_529)
        );
    }

    /// `entity_visual_state` must surface the item frame's `DATA_ITEM` slot
    /// and `DATA_ROTATION`: `cja.f` is the `ajy.h` Slot serializer at index
    /// 8 and `cja.g` the `ajy.b` Int at 9. The slot wire is the same
    /// component-patch shape `decode_item_stack_components` walks, and the
    /// `minecraft:map_id` component id comes from the pinned registry.
    #[test]
    fn entity_visual_state_decodes_item_frame_stack_and_rotation() {
        use crate::protocol::DecodedEntityMetadataValue as Meta;
        fn varint(mut value: i64, out: &mut Vec<u8>) {
            loop {
                let byte = (value & 0x7f) as u8;
                value >>= 7;
                if value == 0 {
                    out.push(byte);
                    return;
                }
                out.push(byte | 0x80);
            }
        }
        let mut world = WorldState::new(DimensionMeta::default(), BlockTable::builtin());
        let map_item =
            i64::from(megu_proto::item_id_by_name("minecraft:filled_map").expect("filled_map id"));
        let map_id_type = i64::from(
            megu_proto::component_id_by_name("minecraft:map_id").expect("map_id component id"),
        );
        // Slot wire: count 1, item id, one added component (`map_id` = 42),
        // zero removed.
        let mut wire = Vec::new();
        varint(1, &mut wire);
        varint(map_item, &mut wire);
        varint(1, &mut wire);
        varint(0, &mut wire);
        varint(map_id_type, &mut wire);
        varint(42, &mut wire);
        world.entities.insert(
            1,
            TrackedEntity {
                eid: 1,
                uuid: [0; 16],
                entity_type: 60,
                pos_q: [0; 3],
                pos: [0.0; 3],
                vel: [0.0; 3],
                yaw_deg: 0.0,
                pitch_deg: 0.0,
                head_yaw_deg: 0.0,
                on_ground: true,
                hurt_ticks: 0,
                last_animation: None,
                equipment_slots: 0,
                spawn_data: 3,
                projectile_acceleration: 0.0,
            },
        );
        world.entity_metadata.insert(
            1,
            vec![
                DecodedEntityMetadataEntry {
                    index: 8,
                    value: Meta::ItemStack(wire.clone()),
                },
                DecodedEntityMetadataEntry {
                    index: 9,
                    value: Meta::VarInt(3),
                },
            ],
        );
        let frame = world
            .entity_visual_state(1)
            .and_then(|visual| visual.item_frame)
            .expect("item frame visual");
        assert_eq!(frame.item_id, map_item as i32);
        assert_eq!(frame.map_id, Some(42));
        assert_eq!(frame.rotation, 3);

        // A non-map stack keeps the item id but no map id; rotation defaults
        // to 0 until `DATA_ROTATION` arrives.
        world.entities.insert(
            2,
            TrackedEntity {
                eid: 2,
                entity_type: 47,
                ..world.entities.get(&1).unwrap().clone()
            },
        );
        let sword = i64::from(megu_proto::item_id_by_name("minecraft:iron_sword").unwrap());
        let mut plain = Vec::new();
        varint(1, &mut plain);
        varint(sword, &mut plain);
        varint(0, &mut plain);
        varint(0, &mut plain);
        world.entity_metadata.insert(
            2,
            vec![DecodedEntityMetadataEntry {
                index: 8,
                value: Meta::ItemStack(plain),
            }],
        );
        let glow = world
            .entity_visual_state(2)
            .and_then(|visual| visual.item_frame)
            .expect("glow frame visual");
        assert_eq!(glow.item_id, sword as i32);
        assert_eq!(glow.map_id, None);
        assert_eq!(glow.rotation, 0);
    }

    // -----------------------------------------------------------------------
    // W4: block-state visual snapshots
    // -----------------------------------------------------------------------

    /// The fixture state table: the properties the snapshot lane reads, spelled
    /// the way `blocks_1211.json` spells them so the production merge produces
    /// the canonical names.
    ///
    /// `(name, state count)`; the counts are the property products below
    /// (`facing` × `has_book`, `facing` × `lit`, 16 `rotation`s, ...).
    fn snapshot_blocks() -> [(&'static str, u32); 11] {
        [
            ("minecraft:air", 1),
            ("minecraft:lectern", 8),
            ("minecraft:campfire", 8),
            ("minecraft:oak_sign", 16),
            ("minecraft:red_bed", 8),
            ("minecraft:white_banner", 16),
            ("minecraft:beacon", 1),
            ("minecraft:white_stained_glass", 1),
            ("minecraft:light_blue_stained_glass", 1),
            ("minecraft:stone", 1),
            ("minecraft:oak_wall_sign", 4),
        ]
    }

    /// The `blocks_1211.json` side of the fixture: one row per block above,
    /// with the property cartesian the state span implies.
    fn snapshot_registry() -> String {
        let rotations: Vec<String> = (0..16).map(|value| value.to_string()).collect();
        format!(
            concat!(
                r#"[{{"name":"air","minStateId":0,"maxStateId":0}},"#,
                r#"{{"name":"lectern","minStateId":1,"maxStateId":8,"states":[{{"name":"facing","type":"enum","values":["north","east","south","west"]}},{{"name":"has_book","type":"bool"}}]}},"#,
                r#"{{"name":"campfire","minStateId":9,"maxStateId":16,"states":[{{"name":"facing","type":"enum","values":["north","east","south","west"]}},{{"name":"lit","type":"bool"}}]}},"#,
                r#"{{"name":"oak_sign","minStateId":17,"maxStateId":32,"states":[{{"name":"rotation","type":"integer","num_values":16,"values":[{}]}}]}},"#,
                r#"{{"name":"red_bed","minStateId":33,"maxStateId":40,"states":[{{"name":"facing","type":"enum","values":["north","east","south","west"]}},{{"name":"part","type":"enum","values":["head","foot"]}}]}},"#,
                r#"{{"name":"white_banner","minStateId":41,"maxStateId":56,"states":[{{"name":"rotation","type":"integer","num_values":16,"values":[{}]}}]}},"#,
                r#"{{"name":"beacon","minStateId":57,"maxStateId":57}},"#,
                r#"{{"name":"white_stained_glass","minStateId":58,"maxStateId":58}},"#,
                r#"{{"name":"light_blue_stained_glass","minStateId":59,"maxStateId":59}},"#,
                r#"{{"name":"stone","minStateId":60,"maxStateId":60}},"#,
                r#"{{"name":"oak_wall_sign","minStateId":61,"maxStateId":64,"states":[{{"name":"facing","type":"enum","values":["north","east","south","west"]}}]}}]"#,
            ),
            rotations.join(","),
            rotations.join(","),
        )
    }
    /// A block table whose state names are property complete, through the same
    /// `blocks_1211.json` merge production uses.
    fn snapshot_table() -> BlockTable {
        let blocks = snapshot_blocks();
        let mut rows = Vec::with_capacity(blocks.len());
        let mut base = 0u32;
        for (name, len) in blocks {
            rows.push(format!("[\"{name}\",{base},{len}]"));
            base += len;
        }
        let count = base as usize;
        let mut flags = vec!["0".to_string(); count];
        flags[0] = FLAG_AIR.to_string();
        let zeros = vec!["0".to_string(); count].join(",");
        let empty = vec!["[]".to_string(); count].join(",");
        let states = format!(
            concat!(
                r#"{{"blocks":[{}],"flags":[{}],"full_sides":[{}],"#,
                r#""shapes":[{{"min":[0,0,0],"max":[1,1,1]}}],"collision_shapes":[{}]}}"#,
            ),
            rows.join(","),
            flags.join(","),
            zeros,
            empty
        );
        let registry = snapshot_registry();
        BlockTable::from_json_bytes_with_registry(states.as_bytes(), Some(registry.as_bytes()))
            .expect("the snapshot fixture must load")
    }
    /// The state id whose canonical name is exactly `name`.
    fn state_named(table: &BlockTable, name: &str) -> u32 {
        (0..table.state_count() as u32)
            .find(|state| table.state_name(*state) == Some(name))
            .unwrap_or_else(|| panic!("{name} is not in the fixture table"))
    }
    /// A one-section world holding exactly `placements`.
    fn snapshot_world(table: BlockTable, placements: &[([i32; 3], u32)]) -> WorldState {
        let dimension = DimensionMeta {
            name: "megu:test_snapshot".to_string(),
            min_y: 0,
            height: 16,
            has_skylight: false,
        };
        let mut world = WorldState::new(dimension, table);
        let mut states = [0u32; SECTION_CELLS];
        for (pos, state) in placements {
            states[section_index(
                pos[0].rem_euclid(16) as usize,
                pos[1].rem_euclid(16) as usize,
                pos[2].rem_euclid(16) as usize,
            )] = *state;
        }
        let mut dynamic = BTreeMap::new();
        let section = StoredSection::from_states(
            &states,
            [0; LIGHT_BYTES],
            [0; LIGHT_BYTES],
            &world.blocks,
            world.state_count,
            &mut dynamic,
        )
        .expect("the fixture section must build");
        world.columns.insert(
            (0, 0),
            ChunkColumn {
                cx: 0,
                cz: 0,
                sections: vec![section],
            },
        );
        world
    }
    /// Track one block entity with already-decoded NBT. The wire decode path is
    /// covered by `protocol_visual_sync_tests`; these tests pin the projection.
    fn track_block_entity(world: &mut WorldState, pos: [i32; 3], kind: i32, nbt: NbtValue) {
        world.block_entities.insert(
            pos,
            TrackedBlockEntity {
                kind,
                nbt_bytes: Vec::new(),
            },
        );
        world.block_entity_visual_nbt.insert(pos, nbt);
    }
    /// Like [`track_block_entity`], supplying the NBT `"id"` fallback only on
    /// clean checkouts where `assets/block_entity_facts_1211.json` is absent.
    /// When the generated asset is present, `"id"` is omitted so the registry
    /// ordinal path is exercised strictly.
    fn track_snapshot_block_entity(
        world: &mut WorldState,
        pos: [i32; 3],
        kind: i32,
        fallback_id: &str,
        mut nbt: NbtValue,
    ) {
        if protocol_767_block_entity_type_names().is_empty() {
            if let NbtValue::Compound(ref mut map) = nbt {
                map.entry("id".to_string())
                    .or_insert_with(|| nbt_text(fallback_id));
            }
        }
        track_block_entity(world, pos, kind, nbt);
    }
    fn nbt_compound(fields: Vec<(&str, NbtValue)>) -> NbtValue {
        NbtValue::Compound(
            fields
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value))
                .collect::<std::collections::HashMap<_, _>>(),
        )
    }
    fn nbt_text(text: &str) -> NbtValue {
        NbtValue::String(text.to_string())
    }
    /// `LecternBlock.HAS_BOOK` plus `FACING` reach the renderer, and the state
    /// wins over the block entity's own `Book` (the renderer reads the state).
    #[test]
    fn lectern_visual_snapshot_reads_has_book_and_facing() {
        let table = snapshot_table();
        let with_book = state_named(&table, "minecraft:lectern[facing=east,has_book=true]");
        let emptied = state_named(&table, "minecraft:lectern[facing=south,has_book=false]");
        let mut world = snapshot_world(table, &[([0, 0, 0], with_book), ([1, 0, 0], emptied)]);
        track_block_entity(&mut world, [0, 0, 0], 29, nbt_compound(Vec::new()));
        track_block_entity(
            &mut world,
            [1, 0, 0],
            29,
            nbt_compound(vec![(
                "Book",
                nbt_compound(vec![("id", nbt_text("minecraft:writable_book"))]),
            )]),
        );
        assert_eq!(
            world.block_entity_visual_snapshot([0, 0, 0]),
            Some(BlockEntityVisualSnapshot::Lectern {
                has_book: true,
                facing: 3,
            })
        );
        assert_eq!(
            world.block_entity_visual_snapshot([1, 0, 0]),
            Some(BlockEntityVisualSnapshot::Lectern {
                has_book: false,
                facing: 0,
            }),
            "a lectern whose book was taken renders no book"
        );
        // The NBT `Book` is the fallback for a state table without the property.
        assert_eq!(
            block_entity_snapshot_from(
                "lectern",
                "minecraft:lectern",
                Some(&nbt_compound(vec![(
                    "Book",
                    nbt_compound(vec![("id", nbt_text("minecraft:written_book"))]),
                )])),
                None,
                Vec::<(i32, [f32; 3])>::new,
            ),
            Some(BlockEntityVisualSnapshot::Lectern {
                has_book: true,
                facing: 2,
            })
        );
    }
    /// `CampfireBlock.FACING` plus the four `Items` slots, in slot order and not
    /// in list order.
    #[test]
    fn campfire_visual_snapshot_reads_facing_and_four_items() {
        let table = snapshot_table();
        let lit = state_named(&table, "minecraft:campfire[facing=west,lit=true]");
        let unlit = state_named(&table, "minecraft:campfire[facing=north,lit=false]");
        let mut world = snapshot_world(table, &[([0, 0, 0], lit), ([1, 0, 0], unlit)]);
        track_snapshot_block_entity(
            &mut world,
            [0, 0, 0],
            32,
            "minecraft:campfire",
            nbt_compound(vec![(
                "Items",
                NbtValue::List(vec![
                    nbt_compound(vec![
                        ("Slot", NbtValue::Byte(3)),
                        ("id", nbt_text("minecraft:potato")),
                    ]),
                    nbt_compound(vec![
                        ("Slot", NbtValue::Byte(0)),
                        ("id", nbt_text("minecraft:porkchop")),
                    ]),
                    nbt_compound(vec![
                        ("Slot", NbtValue::Byte(2)),
                        ("id", nbt_text("minecraft:beef")),
                    ]),
                ]),
            )]),
        );
        assert_eq!(
            world.block_entity_visual_snapshot([0, 0, 0]),
            Some(BlockEntityVisualSnapshot::Campfire {
                facing: 1,
                lit: true,
                items: [
                    Some("minecraft:porkchop".to_string()),
                    None,
                    Some("minecraft:beef".to_string()),
                    Some("minecraft:potato".to_string()),
                ],
            })
        );
        // An extinguished campfire keeps its four slots and loses the flame.
        track_snapshot_block_entity(
            &mut world,
            [1, 0, 0],
            32,
            "minecraft:campfire",
            nbt_compound(Vec::new()),
        );
        assert_eq!(
            world.block_entity_visual_snapshot([1, 0, 0]),
            Some(BlockEntityVisualSnapshot::Campfire {
                facing: 2,
                lit: false,
                items: [None, None, None, None],
            })
        );
    }
    /// Both sign faces: four lines each, the glowing flag per face, each face's
    /// dye colour, and the orientation the state carries (a standing sign's
    /// `rotation`, a wall sign's `facing`).
    #[test]
    fn sign_visual_snapshot_reads_front_back_text_glowing_and_colour() {
        let table = snapshot_table();
        let standing = state_named(&table, "minecraft:oak_sign[rotation=8]");
        let wall = state_named(&table, "minecraft:oak_wall_sign[facing=west]");
        let mut world = snapshot_world(table, &[([0, 0, 0], standing), ([1, 0, 0], wall)]);
        let nbt = nbt_compound(vec![
            (
                "front_text",
                nbt_compound(vec![
                    (
                        "messages",
                        NbtValue::List(vec![
                            nbt_text("line one"),
                            nbt_text("line two"),
                            nbt_text(""),
                            nbt_text(""),
                        ]),
                    ),
                    ("has_glowing_text", NbtValue::Byte(1)),
                    ("color", nbt_text("red")),
                ]),
            ),
            (
                "back_text",
                nbt_compound(vec![(
                    "messages",
                    NbtValue::List(vec![
                        nbt_text("back"),
                        nbt_text(""),
                        nbt_text(""),
                        nbt_text(""),
                    ]),
                )]),
            ),
        ]);
        track_snapshot_block_entity(&mut world, [0, 0, 0], 7, "minecraft:sign", nbt.clone());
        track_snapshot_block_entity(&mut world, [1, 0, 0], 7, "minecraft:sign", nbt);
        assert_eq!(
            world.block_entity_visual_snapshot([0, 0, 0]),
            Some(BlockEntityVisualSnapshot::Sign {
                front_lines: [
                    "line one".to_string(),
                    "line two".to_string(),
                    String::new(),
                    String::new(),
                ],
                back_lines: [
                    "back".to_string(),
                    String::new(),
                    String::new(),
                    String::new(),
                ],
                front_glowing: true,
                back_glowing: false,
                front_color: "red".to_string(),
                back_color: "black".to_string(),
                facing_or_rotation: 8,
                wall: false,
            })
        );
        assert_eq!(
            world.block_entity_visual_snapshot([1, 0, 0]),
            Some(BlockEntityVisualSnapshot::Sign {
                front_lines: [
                    "line one".to_string(),
                    "line two".to_string(),
                    String::new(),
                    String::new(),
                ],
                back_lines: [
                    "back".to_string(),
                    String::new(),
                    String::new(),
                    String::new(),
                ],
                front_glowing: true,
                back_glowing: false,
                front_color: "red".to_string(),
                back_color: "black".to_string(),
                facing_or_rotation: 1,
                wall: true,
            }),
            "a wall sign turns by its facing, not by a rotation it does not have"
        );
    }

    /// `BedBlock.PART`/`FACING` and the banner's rotation plus its pattern
    /// layers, in both serializations the server may send.
    #[test]
    fn bed_and_banner_visual_snapshots_read_part_rotation_and_patterns() {
        let table = snapshot_table();
        let head = state_named(&table, "minecraft:red_bed[facing=west,part=head]");
        let foot = state_named(&table, "minecraft:red_bed[facing=west,part=foot]");
        let banner = state_named(&table, "minecraft:white_banner[rotation=12]");
        let mut world = snapshot_world(
            table,
            &[
                ([0, 0, 0], head),
                ([1, 0, 0], foot),
                ([2, 0, 0], banner),
            ],
        );
        track_snapshot_block_entity(
            &mut world,
            [0, 0, 0],
            24,
            "minecraft:bed",
            nbt_compound(Vec::new()),
        );
        track_snapshot_block_entity(
            &mut world,
            [1, 0, 0],
            24,
            "minecraft:bed",
            nbt_compound(Vec::new()),
        );
        // The pre-1.20.5 spelling: `Patterns: [{Pattern, Color: ordinal}]`.
        track_snapshot_block_entity(
            &mut world,
            [2, 0, 0],
            19,
            "minecraft:banner",
            nbt_compound(vec![(
                "Patterns",
                NbtValue::List(vec![
                    nbt_compound(vec![
                        ("Pattern", nbt_text("minecraft:stripe_center")),
                        ("Color", NbtValue::Int(4)),
                    ]),
                    nbt_compound(vec![
                        ("Pattern", nbt_text("minecraft:border")),
                        ("Color", NbtValue::Int(0)),
                    ]),
                ]),
            )]),
        );
        assert_eq!(
            world.block_entity_visual_snapshot([0, 0, 0]),
            Some(BlockEntityVisualSnapshot::Bed {
                facing: 1,
                is_head: true,
            })
        );
        assert_eq!(
            world.block_entity_visual_snapshot([1, 0, 0]),
            Some(BlockEntityVisualSnapshot::Bed {
                facing: 1,
                is_head: false,
            })
        );
        assert_eq!(
            world.block_entity_visual_snapshot([2, 0, 0]),
            Some(BlockEntityVisualSnapshot::Banner {
                rotation: 12,
                wall: false,
                patterns: vec![
                    ("minecraft:stripe_center".to_string(), 4),
                    ("minecraft:border".to_string(), 0),
                ],
            })
        );
        // 1.21.1 serializes the same layers lowercase, with the dye as its
        // serialized name: the ordinal comes from the graphics facts, so this
        // row is decoded through the dye resolver rather than a table here.
        let modern = nbt_compound(vec![(
            "patterns",
            NbtValue::List(vec![nbt_compound(vec![
                ("pattern", nbt_text("minecraft:border")),
                ("color", nbt_text("sentry3")),
            ])]),
        )]);
        // The dye name is a sentinel the shipped jar never carries: only the
        // graphics-facts path can answer `sentry3` -> ordinal 3.
        let facts = crate::visual_facts::VisualFacts::parse(
            &crate::visual_facts::test_fixture::artifact(),
            Path::new("fixture.json"),
        )
        .expect("the graphics fixture must parse");
        assert_eq!(
            block_entity_snapshot_from(
                "banner",
                "minecraft:white_banner[rotation=12]",
                Some(&modern),
                Some(&facts),
                Vec::<(i32, [f32; 3])>::new,
            ),
            Some(BlockEntityVisualSnapshot::Banner {
                rotation: 12,
                wall: false,
                patterns: vec![("minecraft:border".to_string(), 3)],
            })
        );
        // Without the facts an unresolved dye name drops the layer instead of
        // rendering it as dye 0.
        assert_eq!(
            block_entity_snapshot_from(
                "banner",
                "minecraft:white_banner[rotation=12]",
                Some(&modern),
                None,
                Vec::<(i32, [f32; 3])>::new,
            ),
            Some(BlockEntityVisualSnapshot::Banner {
                rotation: 12,
                wall: false,
                patterns: Vec::new(),
            })
        );
    }

    /// The beacon beam: `LEVELS` from the block entity, and the stained glass
    /// column above it collapsed into dye runs the renderer tints with the
    /// artifact's own `DyeColor` colours.
    #[test]
    fn beacon_visual_snapshot_walks_stained_glass_into_beam_sections() {
        let Some(facts) = crate::visual_facts::active() else {
            return;
        };
        let table = snapshot_table();
        let beacon = state_named(&table, "minecraft:beacon");
        let white = state_named(&table, "minecraft:white_stained_glass");
        let light_blue = state_named(&table, "minecraft:light_blue_stained_glass");
        let stone = state_named(&table, "minecraft:stone");
        let mut world = snapshot_world(
            table,
            &[
                ([0, 0, 0], beacon),
                ([0, 1, 0], white),
                ([0, 2, 0], white),
                ([0, 3, 0], light_blue),
                ([0, 4, 0], stone),
                ([0, 5, 0], light_blue),
            ],
        );
        track_block_entity(
            &mut world,
            [0, 0, 0],
            14,
            nbt_compound(vec![("Levels", NbtValue::Int(4))]),
        );
        let Some(BlockEntityVisualSnapshot::Beacon {
            levels,
            beam_sections,
        }) = world.block_entity_visual_snapshot([0, 0, 0])
        else {
            panic!("the beacon must project a beam snapshot");
        };
        assert_eq!(levels, 4);
        let white_rgb = dye_diffuse(facts.dye_srgb("white").expect("white is a dye"));
        let blue_rgb = dye_diffuse(facts.dye_srgb("light_blue").expect("light_blue is a dye"));
        assert_ne!(white_rgb, blue_rgb, "two dyes must not share a colour");
        // Two white layers, one light-blue layer, and the stone ends the beam —
        // the light blue above it never reaches the renderer.
        assert_eq!(beam_sections, vec![(2, white_rgb), (1, blue_rgb)]);
    }

    /// One dye's contiguous layers are one section, air and plain glass leave
    /// the run alone, and an opaque block ends the walk.
    #[test]
    fn beacon_beam_sections_merge_one_dye_into_one_run() {
        // Sentinel dyes: only the graphics-facts path resolves `sentry1` and
        // `sentry4`, so these colours cannot come from a table kept here.
        let facts = crate::visual_facts::VisualFacts::parse(
            &crate::visual_facts::test_fixture::artifact(),
            Path::new("fixture.json"),
        )
        .expect("the graphics fixture must parse");
        let layers = [
            "minecraft:beacon",
            "minecraft:sentry1_stained_glass",
            "minecraft:air",
            "minecraft:sentry1_stained_glass",
            "minecraft:glass",
            "minecraft:sentry4_stained_glass",
            "minecraft:stone",
            "minecraft:sentry1_stained_glass",
        ];
        let state_at = |y: i32| layers.get(y as usize).map(|name| (*name).to_string());
        let first = dye_diffuse(facts.dye_srgb("sentry1").expect("sentry1 is a dye"));
        let second = dye_diffuse(facts.dye_srgb("sentry4").expect("sentry4 is a dye"));
        assert_ne!(first, second, "two dyes must not share a colour");
        assert_eq!(
            beacon_beam_sections(0, 16, state_at, Some(&facts)),
            vec![(2, first), (1, second)],
            "the run continues through air and glass, and stone ends it"
        );
        // A dye the facts cannot resolve colours nothing and does not end the
        // beam, so a missing artifact cannot invent a beam colour.
        let unresolved = beacon_beam_sections(
            0,
            4,
            |_| Some("minecraft:sentry1_stained_glass".to_string()),
            None,
        );
        assert!(unresolved.is_empty());
        // Nothing above the beacon is the renderer's plain beam: an empty list,
        // never a white section.
        let plain = beacon_beam_sections(0, 4, |_| Some("minecraft:air".to_string()), Some(&facts));
        assert!(plain.is_empty());
    }

    /// [`WorldState::block_entity_visual_snapshot`] is the tracked-entity
    /// lane: no tracked row answers `None`, and a family without a snapshot
    /// lane stays `None`.
    #[test]
    fn block_entity_snapshot_is_absent_without_a_snapshotted_family() {
        let table = snapshot_table();
        let beacon = state_named(&table, "minecraft:beacon");
        let mut world = snapshot_world(table, &[([0, 0, 0], beacon)]);
        assert_eq!(world.block_entity_visual_snapshot([0, 0, 0]), None);
        // A chest is a `BlockEntityVisualState` family, not a snapshot one.
        track_block_entity(&mut world, [0, 0, 0], 1, nbt_compound(Vec::new()));
        assert_eq!(world.block_entity_visual_snapshot([0, 0, 0]), None);
        assert_eq!(world.block_entity_visual_snapshot([9, 0, 9]), None);
    }

    /// Lazy cave meshing wanted set: an open corridor meshes, a sealed
    /// pocket two sections behind a `sealed_solid` wall does not — while
    /// the wall itself and its one-ring prefetch stay admitted. This is
    /// the superset property the renderer's own portal BFS relies on:
    /// anything `bfs_visible_sections` can reach is wanted before the
    /// per-frame cull ever asks for it.
    #[test]
    fn mesh_wanted_sections_admits_reachable_and_defers_sealed_cave() {
        let mut world = WorldState::new(DimensionMeta::default(), BlockTable::builtin());
        let open = FaceVisibility::uniform_air();
        let sealed = FaceVisibility::sealed_solid();
        // Open corridor along +x at y=0, z=0: camera section plus three
        // reachable renderable sections.
        for x in 0..=3 {
            world.set_section_visibility(SectionCoord(x, 0, 0), open, true);
        }
        // A sealed wall at x=4 blocks the flood; the pocket at x=6 sits
        // one section past the wall's prefetch ring.
        world.set_section_visibility(SectionCoord(4, 0, 0), sealed, true);
        world.set_section_visibility(SectionCoord(5, 0, 0), open, true);
        world.set_section_visibility(SectionCoord(6, 0, 0), sealed, true);

        let wanted = world
            .mesh_wanted_sections([8.0, 8.0, 8.0])
            .expect("a populated graph yields a wanted set");
        for x in 0..=4 {
            assert!(
                wanted.contains(&SectionCoord(x, 0, 0)),
                "reachable corridor section x={x} must be wanted"
            );
        }
        // x=5 is inside the wall's one-ring prefetch — admitted early so
        // the pocket meshes the moment its portal opens.
        assert!(wanted.contains(&SectionCoord(5, 0, 0)));
        assert!(
            !wanted.contains(&SectionCoord(6, 0, 0)),
            "sealed pocket two sections behind the wall stays deferred"
        );
        // Diagonal neighbours of reachable sections ride the same ring.
        assert!(wanted.contains(&SectionCoord(4, 1, 1)));

        // Moving the camera into the pocket recentres the flood: the
        // pocket's own section is the unconditional seed.
        let wanted_inside = world
            .mesh_wanted_sections([6.0 * 16.0 + 8.0, 8.0, 8.0])
            .expect("a populated graph yields a wanted set");
        assert!(wanted_inside.contains(&SectionCoord(6, 0, 0)));
        assert!(wanted_inside.contains(&SectionCoord(5, 0, 0)));
        // Flying above/outside loaded visibility has no occlusion evidence -> admit all.
        assert_eq!(world.mesh_wanted_sections([8.0, 24.0 * 16.0 + 8.0, 8.0]), None);
    }

    /// A world with no visibility graphs at all must admit everything —
    /// the renderer runs no portal BFS there, so every meshed section is
    /// a draw candidate.
    #[test]
    fn mesh_wanted_sections_is_none_without_graphs() {
        let world = WorldState::new(DimensionMeta::default(), BlockTable::builtin());
        assert_eq!(world.mesh_wanted_sections([8.0, 8.0, 8.0]), None);
    }

    #[test]
    fn remote_player_metadata_17_and_18_decode_and_mobs_do_not_corrupt_them() {
        let mut world = WorldState::new(DimensionMeta::default(), BlockTable::builtin());
        let entity_id_for = |name: &str| {
            (0..256)
                .find(|&id| protocol_767_entity_name(id) == Some(name))
                .unwrap_or_else(|| panic!("missing entity type {name}"))
        };
        let spawn = |world: &mut WorldState, eid: i32, name: &str| {
            world.entities.insert(
                eid,
                TrackedEntity {
                    eid,
                    uuid: [eid as u8; 16],
                    entity_type: entity_id_for(name),
                    pos_q: [0; 3],
                    pos: [0.0; 3],
                    vel: [0.0; 3],
                    yaw_deg: 0.0,
                    pitch_deg: 0.0,
                    head_yaw_deg: 0.0,
                    on_ground: true,
                    hurt_ticks: 0,
                    last_animation: None,
                    equipment_slots: 0,
                    spawn_data: 0,
                    projectile_acceleration: 0.0,
                },
            );
        };

        // Player defaults before metadata arrives: all 7 layers visible, right hand.
        spawn(&mut world, 10, "minecraft:player");
        let default_player = world.entity_visual_state(10).expect("player visual");
        assert_eq!(default_player.skin_layers_mask, PLAYER_SKIN_ALL_LAYERS_MASK);
        assert!(default_player.main_hand_right);

        // Player metadata index 17 (cape+hat = 0x41) and index 18 (0 = Left).
        world
            .apply_entity_metadata(10, &[17, 0, 0x41, 18, 0, 0, 0xff])
            .expect("player metadata");
        let updated_player = world.entity_visual_state(10).expect("player visual");
        assert_eq!(updated_player.skin_layers_mask, 0x41);
        assert!(!updated_player.main_hand_right);

        // Switching index 18 back to 1 (Right) restores main_hand_right = true.
        world
            .apply_entity_metadata(10, &[18, 0, 1, 0xff])
            .expect("player right hand");
        let right_hand = world.entity_visual_state(10).expect("player visual");
        assert_eq!(right_hand.skin_layers_mask, 0x41);
        assert!(right_hand.main_hand_right);

        // Sheep uses index 17 (Byte: color + sheared) and must not alter player fields.
        spawn(&mut world, 20, "minecraft:sheep");
        world
            .apply_entity_metadata(20, &[17, 0, 0x15, 18, 0, 0, 0xff])
            .expect("sheep metadata");
        let sheep = world.entity_visual_state(20).expect("sheep visual");
        assert_eq!(sheep.sheep_color, Some(5));
        assert_eq!(sheep.sheep_sheared, Some(true));
        assert_eq!(sheep.skin_layers_mask, PLAYER_SKIN_ALL_LAYERS_MASK);
        assert!(sheep.main_hand_right);

        // Shulker uses index 17 (peek Byte) and 18 (color Byte) without altering player fields.
        spawn(&mut world, 21, "minecraft:shulker");
        world
            .apply_entity_metadata(21, &[17, 0, 30, 18, 0, 0, 0xff])
            .expect("shulker metadata");
        let shulker = world.entity_visual_state(21).expect("shulker visual");
        assert_eq!(shulker.shulker_peek, Some(30));
        assert_eq!(shulker.skin_layers_mask, PLAYER_SKIN_ALL_LAYERS_MASK);
        assert!(shulker.main_hand_right);
    }

    #[test]
    fn w28_play_events_update_world_state_and_projectile_power() {
        let mut world = WorldState::new(DimensionMeta::default(), BlockTable::builtin());
        world
            .apply_play_event(&PlayEvent::AddEntity {
                eid: 77,
                uuid: [7; 16],
                entity_type: 122,
                x: 1.0,
                y: 64.0,
                z: 2.0,
                pitch: 0.0,
                yaw: 0.0,
                head_yaw: 0.0,
                data: 0,
                vx: 0.1,
                vy: 0.0,
                vz: 0.0,
            })
            .expect("add entity");
        world
            .apply_play_event(&PlayEvent::SetProjectilePower {
                eid: 77,
                acceleration: 0.25,
            })
            .expect("set projectile power");
        assert!(
            (world.entities.get(&77).expect("entity").projectile_acceleration - 0.25).abs() < 1e-9
        );

        world
            .apply_play_event(&PlayEvent::SetChunkCacheRadius(64))
            .expect("chunk cache radius");
        assert_eq!(world.server_chunk_cache_radius, Some(32));

        world
            .apply_play_event(&PlayEvent::SetSimulationDistance(1))
            .expect("simulation distance");
        assert_eq!(world.server_simulation_distance, Some(2));

        world
            .apply_play_event(&PlayEvent::CustomReportDetails(vec![(
                "Mode".to_string(),
                "survival".to_string(),
            )]))
            .expect("custom report details");
        assert_eq!(
            world.custom_report_details,
            vec![("Mode".to_string(), "survival".to_string())]
        );

        world
            .apply_play_event(&PlayEvent::ServerLinks(vec![
                crate::protocol::WireServerLink {
                    label: Some(0),
                    custom_label_nbt: None,
                    url: "https://example.invalid/bugs".to_string(),
                },
            ]))
            .expect("server links");
        assert_eq!(world.server_links.len(), 1);
        assert_eq!(world.server_links[0].known_type, Some(0));
        assert_eq!(world.server_links[0].url, "https://example.invalid/bugs");

        // Anonymous NBT compound `{}` is `[0x0a, 0x00]`.
        world
            .apply_play_event(&PlayEvent::TagQuery {
                transaction_id: 9,
                nbt_bytes: vec![0x0a, 0x00],
            })
            .expect("tag query");
        assert_eq!(world.tag_query_responses.len(), 1);
        assert_eq!(world.tag_query_responses[0].0, 9);
        assert!(world.tag_query_responses[0].1.is_some());
    }

    #[test]
    fn experience_orb_bundle_reconfig_and_tags_apply_to_world_state() {
        let mut world = WorldState::new_without_registry(
            DimensionMeta {
                name: "minecraft:overworld".to_string(),
                min_y: -64,
                height: 384,
                has_skylight: true,
            },
            BlockTable::builtin(),
        );

        world
            .apply_play_event(&PlayEvent::AddExperienceOrb {
                eid: 77,
                x: 10.5,
                y: 64.0,
                z: -3.25,
                amount: 11,
            })
            .expect("spawn xp orb");
        let orb = world.experience_orbs.get(&77).expect("orb tracked");
        assert_eq!(orb.amount, 11);
        assert_eq!(orb.pos, [10.5, 64.0, -3.25]);

        world
            .apply_play_event(&PlayEvent::MoveEntityPos {
                eid: 77,
                dx: 0.5,
                dy: -1.0,
                dz: 0.25,
                on_ground: true,
            })
            .expect("move xp orb");
        let orb = world.experience_orbs.get(&77).expect("orb moved");
        assert_eq!(orb.pos, [11.0, 63.0, -3.0]);
        assert!(orb.on_ground);

        world
            .apply_play_event(&PlayEvent::SetEntityMotion {
                eid: 77,
                vx: 0.1,
                vy: 0.2,
                vz: -0.3,
            })
            .expect("xp orb motion");
        assert_eq!(world.experience_orbs[&77].vel, [0.1, 0.2, -0.3]);

        world
            .apply_play_event(&PlayEvent::TeleportEntity {
                eid: 77,
                x: 20.0,
                y: 70.0,
                z: 5.0,
                yaw: 0.0,
                pitch: 0.0,
                on_ground: false,
            })
            .expect("teleport xp orb");
        assert_eq!(world.experience_orbs[&77].pos, [20.0, 70.0, 5.0]);
        assert!(!world.experience_orbs[&77].on_ground);

        world
            .apply_play_event(&PlayEvent::RemoveEntities { eids: vec![77] })
            .expect("remove xp orb");
        assert!(!world.experience_orbs.contains_key(&77));

        world
            .apply_play_event(&PlayEvent::BundleDelimiter)
            .expect("bundle open");
        assert!(world.in_bundle);
        assert_eq!(world.bundle_count, 0);
        world
            .apply_play_event(&PlayEvent::BundleDelimiter)
            .expect("bundle close");
        assert!(!world.in_bundle);
        assert_eq!(world.bundle_count, 1);

        world
            .apply_play_event(&PlayEvent::StartConfiguration)
            .expect("start_configuration");
        assert_eq!(world.reconfiguration_count, 1);

        world
            .apply_play_event(&PlayEvent::UpdateTags {
                registries: vec![WireTagRegistry {
                    registry: "minecraft:block".to_string(),
                    tags: vec![("minecraft:logs".to_string(), vec![17, 18])],
                }],
            })
            .expect("update_tags");
        assert!(world.registry_has_tag("minecraft:block", "minecraft:logs", 17));
        assert!(!world.registry_has_tag("minecraft:block", "minecraft:logs", 99));
    }
}
