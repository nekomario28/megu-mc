// SPDX-License-Identifier: LGPL-3.0-or-later
//! Provenance-checked reader for `assets/vanilla_world_facts_1211.json` — the
//! jar-derived world facts the vanilla render path consumes.
//!
//! `tools/vanilla_world_facts.py` derives the artifact from the player's own
//! 1.21.1 client jar (the resource tier for biome JSON, the pinned official
//! mappings for the bytecode tier). This module is the **only** production
//! reader of that document: no other file opens the JSON.
//!
//! Sections read here:
//!
//! - `biome_visuals` — `SpecialEffects` sky/fog/water-fog colours in datapack
//!   path order (the chunk biome palette order)
//! - `mob_variants` — the variant registries (`wolf`, `cat`, `frog`, ...) in
//!   registration order with the wire id each entry serializes
//! - `entity_shadow_radii` — every registered renderer's
//!   `EntityRenderer.shadowRadius`, followed up the constructor chain to the
//!   store that fixes it (never a guess)
//! - `entity_default_textures` — each renderer's `getTextureLocation`: the one
//!   atlas member it returns, the ordered candidates it selects between, or
//!   `state` when the answer is entity state the bytecode carries no constant
//!   for, plus `blocks_atlas` when it returns `TextureAtlas.LOCATION_BLOCKS`
//! - `trim_patterns` — `data/minecraft/trim_pattern/*.json` asset ids in
//!   datapack path order
//! - `particle_definitions` — `assets/minecraft/particles/*.json` sprite
//!   sequences in definition name order
//!
//! Two rules keep this reader honest:
//!
//! - A section that is present must be complete. A malformed row (missing
//!   `renderer`, a `constant` row with no `texture`, a `choice` row with fewer
//!   than two candidates, a negative/NaN shadow radius) refuses the whole
//!   document, so a hand-edited artifact cannot smuggle a partial fact in.
//! - Two sections must agree. A renderer cannot have both a single fixed
//!   texture and a variant registry the entity carries, so a `constant` row
//!   for an entity that appears in `mob_variants` is reported and downgraded to
//!   `state`. The pinned 1.21.1 artifact trips this exactly once (`rabbit`,
//!   whose `getTextureLocation` branches on `Rabbit.Variant.EVIL` but whose
//!   single inline sheet the extractor labels `constant`); the alternative is
//!   painting every rabbit with the killer-bunny sheet.
//!
//! A consumer that cannot read a fact renders the documented no-fact path
//! (default atmosphere, unnamed variant, no shadow, convention texture). There
//! is no approximate stand-in: the whole artifact is either parsed and
//! validated, or [`active`] answers `None` and [`report`] says why.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use megu_core::json::{parse_json_with_limits, JsonLimits, JsonValue};

/// Artifact file name, inside the host's `assets/` directory.
pub const ARTIFACT: &str = "vanilla_world_facts_1211.json";
const ARTIFACT_RELATIVE: &str = "assets/vanilla_world_facts_1211.json";
const FORMAT: u64 = 1;
/// First extractor epoch. Epoch 1 predates the two entity sections; epoch 2
/// carries them, and an epoch-2 document missing either is refused.
const EXTRACTOR_VERSION: u64 = 1;
const EXTRACTOR_VERSION_WITH_ENTITY_FACTS: u64 = 2;
const EXTRACTOR_VERSION_WITH_STAGE3B_FACTS: u64 = 5;
const EXTRACTOR_VERSION_MAX: u64 = 6;
const MINECRAFT: &str = "1.21.1";
/// The pinned 1.21.1 client jar `tools/vanilla_world_facts.py` and
/// `tools/vanilla_graphics_facts.py` both extract from.
const JAR_SHA1: &str = "30c73b1c5da787909b2f73340419fdf13b9def88";
const MAX_BYTES: usize = 16 * 1024 * 1024;

/// `biome_visuals` colour triple for one biome registry id: the
/// `SpecialEffects` sky/fog/water-fog colours `ClientLevel.getSkyColor`
/// and `FogRenderer.setupColor` read, as `0xRRGGBB`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BiomeSkyFog {
    pub sky: u32,
    pub fog: u32,
    pub water_fog: u32,
}

#[derive(Clone, Debug)]
struct BiomeVisual {
    sky: u32,
    fog: u32,
    water_fog: u32,
}

#[derive(Clone, Debug)]
struct MobVariantEntry {
    /// The id the wire carries: the `ordinal` for enum kinds and the
    /// array index for `kind: registry` entries (which carry no
    /// `ordinal` field). Rabbit's `EVIL` constant is the one exception —
    /// `cfy$g` serializes it as `bipush 99` outside the `0..=6` run.
    wire_id: i32,
    /// `minecraft:`-stripped asset id, e.g. `pale`, `british_shorthair`.
    name: String,
}

/// What one renderer's `getTextureLocation` returns, as the extractor
/// resolved it from the pinned bytecode.
///
/// The distinction matters to production: only [`Constant`] is a texture a
/// caller without entity state can bind. [`Candidates`] is the ordered set a
/// stateful renderer selects from — the artifact records the order the method
/// reaches them in, not which one a default entity gets — and [`StateDriven`]
/// means the method answered from entity state and left no constant at all.
///
/// [`Constant`]: EntityDefaultTexture::Constant
/// [`Candidates`]: EntityDefaultTexture::Candidates
/// [`StateDriven`]: EntityDefaultTexture::StateDriven
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityDefaultTexture<'a> {
    /// Atlas member (`textures/`-relative, no extension), e.g.
    /// `entity/armorstand/wood`.
    Constant(&'a str),
    /// Ordered atlas members the renderer chooses between by entity state.
    Candidates(&'a [String]),
    /// `getTextureLocation` reads entity state (or inherits such an answer);
    /// the artifact carries no constant and no candidate list.
    StateDriven,
}

#[derive(Clone, Debug)]
enum EntityTextureSource {
    Constant(String),
    Candidates(Vec<String>),
    State,
}

#[derive(Clone, Debug)]
struct EntityTextureRow {
    /// Official renderer class the row was extracted from.
    renderer: String,
    source: EntityTextureSource,
    /// True when `getTextureLocation` returns `TextureAtlas.LOCATION_BLOCKS`.
    blocks_atlas: bool,
}

#[derive(Debug)]
pub struct WorldFacts {
    biome_visuals: Vec<BiomeVisual>,
    mob_variants: BTreeMap<String, Vec<MobVariantEntry>>,
    entity_textures: BTreeMap<String, EntityTextureRow>,
    entity_shadow_radii: BTreeMap<String, (f32, f32)>,
    trim_patterns: Vec<String>,
    particle_definitions: BTreeMap<String, Vec<String>>,
    /// Both entity sections were present in the document. An epoch-1 artifact
    /// predates them, so this is false rather than a load failure.
    entity_sections: bool,
}

impl WorldFacts {
    /// Parse and validate one artifact file. Exposed for tests; runtime
    /// consumers go through [`active`]/[`install_from_assets_dir`].
    pub(crate) fn load(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
        if bytes.len() > MAX_BYTES {
            return Err(format!(
                "{}: artifact exceeds {MAX_BYTES} bytes",
                path.display()
            ));
        }
        let text =
            std::str::from_utf8(&bytes).map_err(|error| format!("{}: {error}", path.display()))?;
        let doc = parse_json_with_limits(text, JsonLimits::default(), true)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        Self::from_json(&doc).map_err(|error| format!("{}: {error}", path.display()))
    }

    fn from_json(doc: &JsonValue) -> Result<Self, String> {
        let format = doc.get("format").and_then(JsonValue::as_u64).unwrap_or(0);
        if format != FORMAT {
            return Err(format!("unsupported format {format}"));
        }
        let extractor = doc
            .get("extractor_version")
            .and_then(JsonValue::as_u64)
            .unwrap_or(0);
        if !(EXTRACTOR_VERSION..=EXTRACTOR_VERSION_MAX).contains(&extractor) {
            return Err(format!("unsupported extractor_version {extractor}"));
        }
        if doc.get_str("minecraft") != Some(MINECRAFT) {
            return Err("artifact is not for minecraft 1.21.1".to_owned());
        }
        if doc.get_str("jar_sha1") != Some(JAR_SHA1) {
            return Err("artifact was not extracted from the pinned 1.21.1 jar".to_owned());
        }
        let mut biome_visuals = Vec::new();
        let entries = doc
            .get("biome_visuals")
            .and_then(|section| section.get("entries"))
            .and_then(JsonValue::as_object)
            .ok_or("biome_visuals.entries is not an object")?;
        for (_name, value) in entries {
            let color = |key: &str| -> Result<u32, String> {
                let raw = value
                    .get(key)
                    .and_then(JsonValue::as_i64)
                    .ok_or_else(|| format!("biome entry missing {key}"))?;
                u32::try_from(raw).map_err(|_| format!("biome {key} out of range"))
            };
            biome_visuals.push(BiomeVisual {
                sky: color("sky_color")?,
                fog: color("fog_color")?,
                water_fog: color("water_fog_color")?,
            });
        }
        let mut mob_variants = BTreeMap::new();
        let variants = doc
            .get("mob_variants")
            .and_then(JsonValue::as_object)
            .ok_or("mob_variants is not an object")?;
        for (kind, section) in variants {
            let Some(list) = section.get("entries").and_then(JsonValue::as_array) else {
                continue;
            };
            let entries = list
                .iter()
                .enumerate()
                .filter_map(|(index, entry)| {
                    let name = entry
                        .get_str("id")?
                        .trim_start_matches("minecraft:")
                        .to_owned();
                    let constant = entry.get_str("constant").unwrap_or("").to_owned();
                    // `cfy$g.EVIL` serializes as wire id 99
                    // (`bipush 99`), outside its `0..=6` ordinal run —
                    // the one variant whose wire id is not its ordinal.
                    let ordinal = if kind.as_str() == "rabbit" && constant == "EVIL" {
                        99
                    } else {
                        entry
                            .get("ordinal")
                            .and_then(JsonValue::as_i64)
                            .unwrap_or(index as i64)
                            .clamp(i32::MIN as i64, i32::MAX as i64) as i32
                    };
                    Some(MobVariantEntry {
                        wire_id: ordinal,
                        name,
                    })
                })
                .collect::<Vec<_>>();
            mob_variants.insert(kind.clone(), entries);
        }
        let entity_sections_present = doc.get("entity_default_textures").is_some()
            && doc.get("entity_shadow_radii").is_some();
        if extractor >= EXTRACTOR_VERSION_WITH_ENTITY_FACTS && !entity_sections_present {
            return Err(format!(
                "extractor_version {extractor} artifact is missing \
                 entity_default_textures/entity_shadow_radii"
            ));
        }
        let mut entity_textures = BTreeMap::new();
        if entity_sections_present {
            parse_entity_default_textures(doc, &mut entity_textures)?;
            // Cross-section agreement: an entity that carries a variant
            // registry selects its sheet from that registry, so a `constant`
            // row for it means the extractor saw one inline sheet and missed
            // the variant branch (see the module doc: `rabbit`).
            for (name, row) in entity_textures.iter_mut() {
                if !matches!(row.source, EntityTextureSource::Constant(_)) {
                    continue;
                }
                let variants = mob_variants.get(name.as_str()).map_or(0, Vec::len);
                if variants > 1 {
                    let renderer = row.renderer.as_str();
                    report(&format!(
                        "entity_default_textures.{name} (renderer {renderer}) is a single fixed \
                         texture but mob_variants.{name} has {variants} variants; treating the \
                         row as state-driven until the extractor models the variant branch"
                    ));
                    row.source = EntityTextureSource::State;
                }
            }
        }
        let entity_shadow_radii = if entity_sections_present {
            parse_entity_shadow_radii(doc)?
        } else {
            BTreeMap::new()
        };
        let stage3b_required = extractor >= EXTRACTOR_VERSION_WITH_STAGE3B_FACTS;
        let trim_patterns = if stage3b_required || doc.get("trim_patterns").is_some() {
            parse_trim_patterns(doc)?
        } else {
            Vec::new()
        };
        let particle_definitions = if stage3b_required || doc.get("particle_definitions").is_some()
        {
            parse_particle_definitions(doc)?
        } else {
            BTreeMap::new()
        };
        Ok(Self {
            biome_visuals,
            mob_variants,
            entity_textures,
            entity_shadow_radii,
            trim_patterns,
            particle_definitions,
            entity_sections: entity_sections_present,
        })
    }

    /// `biome_visuals` colours for one biome registry id. The extractor
    /// emits `entries` in datapack path order, which for the 64 built-in
    /// 1.21.1 biomes is the alphabetical registry order the chunk biome
    /// palette ids index — verified against `VANILLA_BIOME_CLIMATES`'s
    /// pinned positions (`end_midlands` = 18, `the_void` = 56).
    pub fn biome_sky_fog(&self, biome_id: u32) -> Option<BiomeSkyFog> {
        let entry = self.biome_visuals.get(usize::try_from(biome_id).ok()?)?;
        Some(BiomeSkyFog {
            sky: entry.sky,
            fog: entry.fog,
            water_fog: entry.water_fog,
        })
    }

    /// Serialized mob-variant name for one wire id, from the artifact's
    /// `mob_variants` registration order. `kind` is the registry key
    /// (`wolf`, `cat`, `frog`, `fox`, `rabbit`, `axolotl`, `parrot`,
    /// `horse`, `boat`). Enum kinds wire their ordinal; `kind: registry`
    /// kinds (wolf, cat, frog) wire the registry id, which is the same
    /// index here. Rabbit's `EVIL` constant carries wire id `99`
    /// (`cfy$g` `bipush 99`) — outside the `0..=6` ordinal run — which
    /// the loader records as that entry's `wire_id`.
    pub fn mob_variant_name(&self, kind: &str, wire_id: i32) -> Option<&str> {
        let entries = self.mob_variants.get(kind)?;
        entries
            .iter()
            .find(|entry| entry.wire_id == wire_id)
            .map(|entry| entry.name.as_str())
    }

    /// Whether the artifact carried the two entity sections at all
    /// (`extractor_version` 2).
    pub fn has_entity_facts(&self) -> bool {
        self.entity_sections
    }

    /// One `entity_default_textures` row, by entity id or registry name
    /// (`minecraft:allay` and `allay` are the same key). `None` when the row
    /// or the section is absent — callers must render the no-fact path rather
    /// than invent a sheet.
    pub fn entity_default_texture(&self, entity: &str) -> Option<EntityDefaultTexture<'_>> {
        let row = self.entity_textures.get(entity_key(entity))?;
        Some(match &row.source {
            EntityTextureSource::Constant(member) => EntityDefaultTexture::Constant(member),
            EntityTextureSource::Candidates(members) => EntityDefaultTexture::Candidates(members),
            EntityTextureSource::State => EntityDefaultTexture::StateDriven,
        })
    }

    /// `EntityRenderer.shadowRadius` for one entity id or registry name, the
    /// float the constructor chain stores. `None` without an entity section or
    /// row; a `0.0` radius is a fact, not an absence.
    pub fn entity_shadow_radius(&self, entity: &str) -> Option<f32> {
        self.entity_shadow_radii.get(entity_key(entity)).map(|&(r, _)| r)
    }

    /// `EntityRenderer.shadowStrength` (opacity) for one entity id or registry
    /// name (`0.75` for dropped items & XP orbs, `1.0` default).
    pub fn entity_shadow_opacity(&self, entity: &str) -> Option<f32> {
        self.entity_shadow_radii.get(entity_key(entity)).map(|&(_, o)| o)
    }

    /// The official renderer class one `entity_default_textures` row was
    /// extracted from (`net.minecraft.client.renderer.entity.*`), e.g.
    /// `…entity.NoopRenderer` for the entities vanilla draws nothing for.
    /// `None` without the entity sections or for an id the artifact does not
    /// carry — callers keep their drawable path rather than invent a skip.
    pub fn entity_renderer_class(&self, entity: &str) -> Option<&str> {
        self.entity_textures
            .get(entity_key(entity))
            .map(|row| row.renderer.as_str())
    }

    /// True when the entity renderer's `getTextureLocation` returns
    /// `TextureAtlas.LOCATION_BLOCKS` instead of an entity texture sheet.
    pub fn entity_returns_blocks_atlas(&self, entity: &str) -> Option<bool> {
        self.entity_textures
            .get(entity_key(entity))
            .map(|row| row.blocks_atlas)
    }

    /// Bare `asset_id`s from `data/minecraft/trim_pattern/*.json` in datapack
    /// path order.
    pub fn trim_patterns(&self) -> &[String] {
        self.trim_patterns.as_slice()
    }

    /// Ordered bare sprite names from `assets/minecraft/particles/<name>.json`.
    pub fn particle_definition_sprites(&self, name: &str) -> Option<&[String]> {
        self.particle_definitions
            .get(entity_key(name))
            .map(Vec::as_slice)
    }
}

/// `minecraft:allay` -> `allay`; a bare name is already a key.
fn entity_key(entity: &str) -> &str {
    entity.strip_prefix("minecraft:").unwrap_or(entity)
}

fn parse_entity_default_textures(
    doc: &JsonValue,
    out: &mut BTreeMap<String, EntityTextureRow>,
) -> Result<(), String> {
    let rows = doc
        .get("entity_default_textures")
        .and_then(JsonValue::as_array)
        .ok_or("entity_default_textures is not an array")?;
    if rows.is_empty() {
        return Err("entity_default_textures is empty".to_owned());
    }
    for row in rows {
        let id = row
            .get_str("id")
            .ok_or("entity_default_textures row has no id")?;
        let name = entity_key(id);
        if name.is_empty() {
            return Err("entity_default_textures row has an empty id".to_owned());
        }
        let renderer = row
            .get_str("renderer")
            .filter(|renderer| !renderer.is_empty())
            .ok_or_else(|| format!("entity_default_textures.{name} has no renderer"))?;
        let source = row
            .get_str("source")
            .ok_or_else(|| format!("entity_default_textures.{name} has no source"))?;
        let texture = row.get_str("texture");
        let candidates: Vec<String> = row
            .get("candidates")
            .and_then(JsonValue::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(JsonValue::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let source = match source {
            "constant" => {
                let member = texture.filter(|member| !member.is_empty()).ok_or_else(|| {
                    format!("entity_default_textures.{name} is constant with no texture")
                })?;
                EntityTextureSource::Constant(member.to_owned())
            }
            "choice" => {
                if candidates.len() < 2 {
                    return Err(format!(
                        "entity_default_textures.{name} is a choice with {} candidate(s)",
                        candidates.len()
                    ));
                }
                if texture.is_some() {
                    return Err(format!(
                        "entity_default_textures.{name} is a choice that also carries a texture"
                    ));
                }
                EntityTextureSource::Candidates(candidates)
            }
            "state" => {
                if texture.is_some() || !candidates.is_empty() {
                    return Err(format!(
                        "entity_default_textures.{name} is state-driven but carries a texture \
                         or candidates"
                    ));
                }
                EntityTextureSource::State
            }
            other => {
                return Err(format!(
                    "entity_default_textures.{name} has unknown source {other}"
                ));
            }
        };
        let blocks_atlas = match row.get("blocks_atlas") {
            Some(value) => value.as_bool().ok_or_else(|| {
                format!("entity_default_textures.{name}.blocks_atlas is not bool")
            })?,
            None => false,
        };
        if blocks_atlas && !matches!(source, EntityTextureSource::State) {
            return Err(format!(
                "entity_default_textures.{name} returns LOCATION_BLOCKS but is not state-driven"
            ));
        }
        if out
            .insert(
                name.to_owned(),
                EntityTextureRow {
                    renderer: renderer.to_owned(),
                    source,
                    blocks_atlas,
                },
            )
            .is_some()
        {
            return Err(format!("entity_default_textures lists {name} twice"));
        }
    }
    Ok(())
}

fn parse_trim_patterns(doc: &JsonValue) -> Result<Vec<String>, String> {
    let entries = doc
        .get("trim_patterns")
        .and_then(|section| section.get("entries"))
        .and_then(JsonValue::as_array)
        .ok_or("trim_patterns.entries is not an array")?;
    if entries.is_empty() {
        return Err("trim_patterns.entries is empty".to_owned());
    }
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let asset_id = entry
            .get_str("asset_id")
            .filter(|id| !id.is_empty() && !id.contains(':') && !id.contains('/'))
            .ok_or("trim_patterns entry has no bare asset_id")?;
        out.push(asset_id.to_owned());
    }
    Ok(out)
}

fn parse_particle_definitions(doc: &JsonValue) -> Result<BTreeMap<String, Vec<String>>, String> {
    let entries = doc
        .get("particle_definitions")
        .and_then(|section| section.get("entries"))
        .and_then(JsonValue::as_object)
        .ok_or("particle_definitions.entries is not an object")?;
    if entries.is_empty() {
        return Err("particle_definitions.entries is empty".to_owned());
    }
    let mut out = BTreeMap::new();
    for (name, value) in entries {
        let list = value
            .as_array()
            .ok_or_else(|| format!("particle_definitions.{name} is not an array"))?;
        if list.is_empty() {
            return Err(format!("particle_definitions.{name} is empty"));
        }
        let mut sprites = Vec::with_capacity(list.len());
        for item in list {
            let sprite = item
                .as_str()
                .filter(|s| !s.is_empty() && !s.contains(':'))
                .ok_or_else(|| format!("particle_definitions.{name} has invalid sprite"))?;
            sprites.push(sprite.to_owned());
        }
        out.insert(name.clone(), sprites);
    }
    Ok(out)
}

fn parse_entity_shadow_radii(doc: &JsonValue) -> Result<BTreeMap<String, (f32, f32)>, String> {
    let rows = doc
        .get("entity_shadow_radii")
        .and_then(JsonValue::as_array)
        .ok_or("entity_shadow_radii is not an array")?;
    if rows.is_empty() {
        return Err("entity_shadow_radii is empty".to_owned());
    }
    let mut out = BTreeMap::new();
    for row in rows {
        let id = row
            .get_str("id")
            .ok_or("entity_shadow_radii row has no id")?;
        let name = entity_key(id);
        if name.is_empty() {
            return Err("entity_shadow_radii row has an empty id".to_owned());
        }
        let radius = row
            .get("radius")
            .and_then(JsonValue::as_f64)
            .ok_or_else(|| format!("entity_shadow_radii.{name} has no radius"))?;
        let radius = radius as f32;
        if !radius.is_finite() || radius < 0.0 {
            return Err(format!(
                "entity_shadow_radii.{name} has an unusable radius {radius}"
            ));
        }
        let opacity = row
            .get("opacity")
            .and_then(JsonValue::as_f64)
            .map(|v| v as f32)
            .unwrap_or(1.0);
        if !opacity.is_finite() || opacity <= 0.0 || opacity > 1.0 {
            return Err(format!(
                "entity_shadow_radii.{name} has an unusable opacity {opacity}"
            ));
        }
        if out.insert(name.to_owned(), (radius, opacity)).is_some() {
            return Err(format!("entity_shadow_radii lists {name} twice"));
        }
    }
    Ok(out)
}

/// A process-wide cache slot: either the validated facts or the
/// already-reported reason the artifact is absent. The reason is kept so
/// [`unavailable_reason`] can name the missing artifact in the load-time
/// health summary, not only in the one-shot [`report`] line.
enum Slot {
    Loaded(&'static WorldFacts),
    Missing(String),
}

static ACTIVE: OnceLock<Slot> = OnceLock::new();

/// Install the facts from one host assets directory, or return the ones
/// already installed. `assets_dir` holds the artifact (the repository
/// `assets/`, `<game dir>/assets`, or a test fixture directory).
pub fn install_from_assets_dir(assets_dir: &Path) -> Option<&'static WorldFacts> {
    match install(&[assets_dir.join(ARTIFACT)]) {
        Slot::Loaded(facts) => Some(facts),
        Slot::Missing(_) => None,
    }
}

/// Why the world-facts artifact is unavailable, once it has been probed —
/// the same diagnostic contract `visual_facts::unavailable_reason` keeps
/// for the graphics artifact. `Some` means the artifact is absent or failed
/// validation; biome sky/fog, mob variants, entity default textures and
/// entity shadow radii all render their documented no-fact path for that
/// reason.
pub fn unavailable_reason() -> Option<&'static str> {
    match install(&[]) {
        Slot::Missing(reason) => Some(reason.as_str()),
        Slot::Loaded(_) => None,
    }
}

/// `textures/`-relative members of one vanilla atlas, from the pinned
/// `assets/vanilla_graphics_facts_1211.json` (`atlas_sources`).
///
/// The atlas catalogue lives in the graphics artifact, not in this module's
/// world document, but `client-gpu` resolves every extracted jar fact through
/// this module — so this is the crate's one bridge to it, and no crate file
/// opens the graphics JSON beside `megu_client::visual_facts`.
///
/// Empty means "this artifact resolved no such atlas" (an artifact generated
/// before `atlas_sources` existed, or an atlas the jar does not declare). A
/// caller must render its documented no-fact path then, not an invented
/// catalogue.
pub fn atlas_texture_members(atlas: &str) -> &'static [String] {
    static EMPTY: &[String] = &[];
    match megu_client::visual_facts::active() {
        Some(facts) => facts.atlas_texture_members(atlas),
        None => EMPTY,
    }
}

/// Bare `asset_id`s from `trim_patterns` in the active world-facts artifact;
/// empty when the artifact is absent or predates `extractor_version` 5.
pub fn trim_patterns() -> &'static [String] {
    static EMPTY: &[String] = &[];
    match active() {
        Some(facts) => facts.trim_patterns(),
        None => EMPTY,
    }
}

/// Ordered bare sprite names from `particle_definitions` for one particle
/// definition id (`minecraft:` prefix optional).
pub fn particle_definition_sprites(name: &str) -> Option<&'static [String]> {
    active()?.particle_definition_sprites(name)
}

/// `paletted_permutations` suffixes of one atlas — the armor-trim material
/// list for `armor_trims`; empty when the atlas carries none.
pub fn atlas_permutations(atlas: &str) -> &'static [String] {
    static EMPTY: &[String] = &[];
    match megu_client::visual_facts::active() {
        Some(facts) => facts.atlas_permutations(atlas),
        None => EMPTY,
    }
}

/// Every atlas the graphics artifact resolved, in name order, each paired with
/// its `textures/`-relative members.
pub fn atlases() -> impl Iterator<Item = (&'static str, &'static [String])> {
    megu_client::visual_facts::active()
        .into_iter()
        .flat_map(|facts| {
            facts
                .atlases()
                .map(|(name, atlas)| (name, atlas.texture_members()))
        })
}

/// The process-wide facts, loaded from the standard asset roots on first
/// use. One of those roots is the directory the graphics-facts artifact
/// resolved from, so a `<game dir>/assets` install found by
/// `visual_facts::install_from_assets_dir` is searched here too.
pub fn active() -> Option<&'static WorldFacts> {
    match install(&[]) {
        Slot::Loaded(facts) => Some(facts),
        Slot::Missing(_) => None,
    }
}

fn install(extra: &[PathBuf]) -> &'static Slot {
    ACTIVE.get_or_init(|| {
        let mut candidates: Vec<PathBuf> = extra.to_vec();
        candidates.extend(default_candidates());
        let mut searched: Vec<String> = Vec::new();
        for candidate in candidates {
            searched.push(candidate.display().to_string());
            if !candidate.is_file() {
                continue;
            }
            return match WorldFacts::load(&candidate) {
                Ok(facts) => {
                    if !facts.entity_sections {
                        report(
                            "artifact predates entity_default_textures/entity_shadow_radii; \
                             entity textures fall back to convention resolution and no entity \
                             shadow is emitted until it is regenerated",
                        );
                    }
                    Slot::Loaded(Box::leak(Box::new(facts)))
                }
                Err(error) => {
                    let reason = format!("{}: {error}", candidate.display());
                    report(&reason);
                    Slot::Missing(reason)
                }
            };
        }
        let reason = format!(
            "{ARTIFACT_RELATIVE} not found (searched {}); biome sky/fog, mob-variant, \
             entity-texture and entity-shadow facts are unavailable until it is generated",
            searched.join(", ")
        );
        report(&reason);
        Slot::Missing(reason)
    })
}

fn default_candidates() -> Vec<PathBuf> {
    let mut paths = vec![
        PathBuf::from(ARTIFACT_RELATIVE),
        PathBuf::from(format!("../{ARTIFACT_RELATIVE}")),
    ];
    // The graphics-facts artifact and this one are generated into the
    // same assets directory; when `visual_facts` already resolved its
    // path (typically `<game dir>/assets`), look beside it.
    if let Some(source) = megu_client::visual_facts::active_source() {
        if let Some(dir) = source.path.parent() {
            paths.push(dir.join(ARTIFACT));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(4) {
            paths.push(ancestor.join(ARTIFACT_RELATIVE));
        }
    }
    paths
}

/// One line, once per process: a missing artifact is a defect, not a
/// variant.
fn report(reason: &str) {
    eprintln!("megu-client: world facts: {reason}");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One artifact shape, small enough to read: every section the reader
    /// validates, with the two entity sections the lane added.
    fn fixture(texture_rows: &str, shadow_rows: &str, variants: &str) -> String {
        format!(
            r#"{{
  "format": 1,
  "extractor_version": 2,
  "minecraft": "1.21.1",
  "jar_sha1": "30c73b1c5da787909b2f73340419fdf13b9def88",
  "biome_visuals": {{"entries": {{"plains": {{"sky_color": 7907327,
    "fog_color": 12638463, "water_fog_color": 329011}}}}}},
  "mob_variants": {variants},
  "entity_default_textures": [{texture_rows}],
  "entity_shadow_radii": [{shadow_rows}]
}}"#
        )
    }

    fn parse(text: &str) -> Result<WorldFacts, String> {
        let doc = parse_json_with_limits(text, JsonLimits::default(), true)
            .expect("fixture is valid JSON");
        WorldFacts::from_json(&doc)
    }

    const ALLAY: &str = r#"{"id": "minecraft:allay",
      "renderer": "net.minecraft.client.renderer.entity.AllayRenderer",
      "constant": "net.minecraft.client.renderer.entity.AllayRenderer",
      "source": "constant", "texture": "entity/allay/allay"}"#;
    const ARROW: &str = r#"{"id": "minecraft:arrow",
      "renderer": "net.minecraft.client.renderer.entity.TippableArrowRenderer",
      "constant": "net.minecraft.client.renderer.entity.TippableArrowRenderer",
      "source": "choice", "texture": null,
      "candidates": ["entity/projectiles/tipped_arrow", "entity/projectiles/arrow"]}"#;
    const PLAYER: &str = r#"{"id": "minecraft:player",
      "renderer": "net.minecraft.client.renderer.entity.player.PlayerRenderer",
      "constant": "net.minecraft.client.renderer.entity.PlayerRenderer",
      "source": "state", "texture": null}"#;
    const ALLAY_SHADOW: &str = r#"{"id": "minecraft:allay",
      "origin": "LivingEntityRenderer", "radius": 0.4,
      "renderer": "net.minecraft.client.renderer.entity.AllayRenderer"}"#;
    const ZOMBIE_SHADOW: &str = r#"{"id": "minecraft:zombie",
      "origin": "LivingEntityRenderer", "radius": 0.5,
      "renderer": "net.minecraft.client.renderer.entity.ZombieRenderer"}"#;

    fn three_rows() -> Result<WorldFacts, String> {
        parse(&fixture(
            &format!("{ALLAY},{ARROW},{PLAYER}"),
            &format!("{ALLAY_SHADOW},{ZOMBIE_SHADOW}"),
            "{}",
        ))
    }

    /// The three `getTextureLocation` shapes stay distinguishable, and the
    /// candidate order is the artifact's, untouched.
    #[test]
    fn entity_texture_sources_survive_the_load() {
        let facts = three_rows().expect("fixture loads");
        assert!(facts.has_entity_facts());
        assert_eq!(
            facts.entity_default_texture("minecraft:allay"),
            Some(EntityDefaultTexture::Constant("entity/allay/allay"))
        );
        assert_eq!(
            facts.entity_default_texture("allay"),
            Some(EntityDefaultTexture::Constant("entity/allay/allay")),
            "a bare registry name is the same key"
        );
        let Some(EntityDefaultTexture::Candidates(arrow)) =
            facts.entity_default_texture("minecraft:arrow")
        else {
            panic!("arrow must keep its ordered candidates");
        };
        assert_eq!(
            arrow.iter().map(String::as_str).collect::<Vec<_>>(),
            [
                "entity/projectiles/tipped_arrow",
                "entity/projectiles/arrow"
            ]
        );
        assert_eq!(
            facts.entity_default_texture("minecraft:player"),
            Some(EntityDefaultTexture::StateDriven)
        );
        assert_eq!(facts.entity_default_texture("minecraft:zombie"), None);
        assert_eq!(facts.entity_shadow_radius("minecraft:allay"), Some(0.4));
        assert_eq!(facts.entity_shadow_radius("zombie"), Some(0.5));
        assert_eq!(facts.entity_shadow_radius("minecraft:giant"), None);
    }

    /// A variant registry and a single fixed sheet cannot both be true: the
    /// fixed-sheet row is downgraded (and reported) so a rabbit is never
    /// painted with the killer-bunny sheet. An unrelated `choice` row keeps
    /// its candidates.
    #[test]
    fn constant_row_contradicted_by_a_variant_registry_is_downgraded() {
        let facts = parse(&fixture(
            &format!(
                "{ALLAY},{{\"id\": \"minecraft:rabbit\", \"renderer\": \
                 \"net.minecraft.client.renderer.entity.RabbitRenderer\", \"constant\": \
                 \"net.minecraft.client.renderer.entity.RabbitRenderer\", \"source\": \
                 \"constant\", \"texture\": \"entity/rabbit/toast\"}}"
            ),
            ALLAY_SHADOW,
            r#"{"rabbit": {"entries": [
                {"id": "minecraft:brown", "ordinal": 0},
                {"id": "minecraft:white", "ordinal": 1}]}}"#,
        ))
        .expect("fixture loads");
        assert_eq!(
            facts.entity_default_texture("rabbit"),
            Some(EntityDefaultTexture::StateDriven)
        );
        assert_eq!(
            facts.entity_default_texture("allay"),
            Some(EntityDefaultTexture::Constant("entity/allay/allay")),
            "an entity without a variant registry keeps its constant"
        );
    }

    /// A malformed row refuses the document instead of yielding a partial
    /// fact: a constant with no texture, a one-candidate choice, a state row
    /// that carries a texture, an unusable radius, a duplicate id.
    #[test]
    fn malformed_entity_rows_refuse_the_document() {
        let cases = [
            (
                r#"{"id": "minecraft:allay", "renderer": "r", "source": "constant", "texture": null}"#,
                "constant with no texture",
            ),
            (
                r#"{"id": "minecraft:arrow", "renderer": "r", "source": "choice", "texture": null, "candidates": ["entity/projectiles/arrow"]}"#,
                "one-candidate choice",
            ),
            (
                r#"{"id": "minecraft:player", "renderer": "r", "source": "state", "texture": "entity/player/wide/steve"}"#,
                "state row with a texture",
            ),
            (
                r#"{"id": "minecraft:allay", "renderer": "r", "source": "guess", "texture": null}"#,
                "unknown source",
            ),
            (
                r#"{"id": "minecraft:allay", "source": "state", "texture": null}"#,
                "missing renderer",
            ),
        ];
        for (row, label) in cases {
            assert!(
                parse(&fixture(row, ALLAY_SHADOW, "{}")).is_err(),
                "texture row must be refused: {label}"
            );
        }
        for (row, label) in [
            (
                r#"{"id": "minecraft:allay", "radius": -0.5}"#,
                "negative radius",
            ),
            (
                r#"{"id": "minecraft:allay", "origin": "x"}"#,
                "missing radius",
            ),
        ] {
            assert!(
                parse(&fixture(ALLAY, row, "{}")).is_err(),
                "shadow row must be refused: {label}"
            );
        }
        assert!(parse(&fixture(&format!("{ALLAY},{ALLAY}"), ALLAY_SHADOW, "{}")).is_err());
    }

    /// An epoch-1 artifact predates the entity sections: it still loads (biome
    /// and variant facts are usable) but answers no entity fact, which the
    /// installer reports. An epoch-2 artifact missing them is corrupt.
    #[test]
    fn entity_sections_are_optional_only_before_epoch_two() {
        let epoch_one = parse(
            r#"{"format": 1, "extractor_version": 1, "minecraft": "1.21.1",
                "jar_sha1": "30c73b1c5da787909b2f73340419fdf13b9def88",
                "biome_visuals": {"entries": {}},
                "mob_variants": {}}"#,
        )
        .expect("epoch-1 document loads");
        assert!(!epoch_one.has_entity_facts());
        assert_eq!(epoch_one.entity_default_texture("allay"), None);
        assert_eq!(epoch_one.entity_shadow_radius("allay"), None);

        let epoch_two_without_sections = parse(
            r#"{"format": 1, "extractor_version": 2, "minecraft": "1.21.1",
                "jar_sha1": "30c73b1c5da787909b2f73340419fdf13b9def88",
                "biome_visuals": {"entries": {}},
                "mob_variants": {}}"#,
        );
        assert!(epoch_two_without_sections.is_err());
    }

    #[test]
    fn stage3b_sections_and_blocks_atlas_load_and_validate() {
        let doc = r#"{
  "format": 1,
  "extractor_version": 5,
  "minecraft": "1.21.1",
  "jar_sha1": "30c73b1c5da787909b2f73340419fdf13b9def88",
  "biome_visuals": {"entries": {"plains": {"sky_color": 7907327,
    "fog_color": 12638463, "water_fog_color": 329011}}},
  "mob_variants": {},
  "trim_patterns": {"count": 2, "entries": [
    {"id": "minecraft:bolt", "asset_id": "bolt", "template_item": "minecraft:bolt_armor_trim_smithing_template", "decal": false},
    {"id": "minecraft:flow", "asset_id": "flow", "template_item": "minecraft:flow_armor_trim_smithing_template", "decal": false}
  ]},
  "particle_definitions": {"count": 1, "entries": {
    "firework": ["spark_7", "spark_0"]
  }},
  "entity_default_textures": [
    {"id": "minecraft:item", "renderer": "net.minecraft.client.renderer.entity.ItemEntityRenderer",
     "source": "state", "texture": null, "blocks_atlas": true},
    {"id": "minecraft:allay", "renderer": "net.minecraft.client.renderer.entity.AllayRenderer",
     "source": "constant", "texture": "entity/allay/allay", "blocks_atlas": false}
  ],
  "entity_shadow_radii": [
    {"id": "minecraft:item", "origin": "ItemEntityRenderer", "radius": 0.15, "opacity": 0.75},
    {"id": "minecraft:allay", "origin": "LivingEntityRenderer", "radius": 0.4, "opacity": 1.0}
  ]
}"#;
        let facts = parse(doc).expect("epoch-5 fixture loads");
        assert_eq!(facts.trim_patterns(), ["bolt", "flow"]);
        assert_eq!(
            facts.particle_definition_sprites("firework"),
            Some(["spark_7".to_owned(), "spark_0".to_owned()].as_slice())
        );
        assert_eq!(facts.particle_definition_sprites("missing"), None);
        assert_eq!(facts.entity_returns_blocks_atlas("item"), Some(true));
        assert_eq!(facts.entity_returns_blocks_atlas("allay"), Some(false));
        assert_eq!(facts.entity_returns_blocks_atlas("zombie"), None);

        let epoch_five_missing_stage3b = parse(
            r#"{"format": 1, "extractor_version": 5, "minecraft": "1.21.1",
                "jar_sha1": "30c73b1c5da787909b2f73340419fdf13b9def88",
                "biome_visuals": {"entries": {}},
                "mob_variants": {},
                "entity_default_textures": [
                  {"id": "minecraft:allay", "renderer": "r", "source": "constant",
                   "texture": "entity/allay/allay", "blocks_atlas": false}],
                "entity_shadow_radii": [
                  {"id": "minecraft:allay", "origin": "r", "radius": 0.4}]}"#,
        );
        assert!(epoch_five_missing_stage3b.is_err());

        let bad_blocks_atlas = parse(
            r#"{"format": 1, "extractor_version": 4, "minecraft": "1.21.1",
                "jar_sha1": "30c73b1c5da787909b2f73340419fdf13b9def88",
                "biome_visuals": {"entries": {}},
                "mob_variants": {},
                "entity_default_textures": [
                  {"id": "minecraft:allay", "renderer": "r", "source": "constant",
                   "texture": "entity/allay/allay", "blocks_atlas": true}],
                "entity_shadow_radii": [
                  {"id": "minecraft:allay", "origin": "r", "radius": 0.4}]}"#,
        );
        assert!(bad_blocks_atlas.is_err());
    }
}
