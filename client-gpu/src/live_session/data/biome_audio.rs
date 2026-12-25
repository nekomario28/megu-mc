// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla fact tables loaded from the pinned extractor output.

use super::*;

/// Generated vanilla datapack tree, relative to the repository root.
pub(in crate::live_session) const BIOME_DATAPACK_ROOT: &str = "datapacks/vanilla";

/// Per-biome document directory, relative to a pack's `data/` root.
pub(in crate::live_session) const BIOME_DOCUMENT_DIR: &str = "worldgen/biome";

/// The same documents' prefix inside the client JAR.
pub(in crate::live_session) const JAR_BIOME_DOCUMENT_PREFIX: &str =
    "data/minecraft/worldgen/biome/";

/// Tag directory, relative to a pack's `data/` root.
pub(in crate::live_session) const BIOME_TAG_DIR: &str = "tags/worldgen/biome";

/// The same tags' prefix inside the client JAR.
pub(in crate::live_session) const JAR_BIOME_TAG_PREFIX: &str =
    "data/minecraft/tags/worldgen/biome/";

/// `BiomeTags.PLAYS_UNDERWATER_MUSIC` — the one tag
/// `Minecraft.getSituationalMusic` reads off the camera biome.
pub(in crate::live_session) const PLAYS_UNDERWATER_MUSIC_TAG: &str = "plays_underwater_music";

/// `HolderSet.Named`-style nested `#tag` expansion depth guard.
pub(in crate::live_session) const MAX_BIOME_TAG_DEPTH: usize = 8;

/// Bounds for one biome document: the 1.21.1 records carry their spawner and
/// feature lists inline, so the node budget is generous while the byte cap
/// keeps a hostile datapack bounded.
pub(in crate::live_session) const BIOME_JSON_LIMITS: megu_core::json::JsonLimits =
    megu_core::json::JsonLimits {
        max_depth: 32,
        max_nodes: 400_000,
        max_bytes: 4 * 1024 * 1024,
    };

/// One biome's `effects.music` — vanilla `ddw.o`/`Biome.getBackgroundMusic`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BiomeMusicSpec {
    /// `effects.music.sound` — the `SoundEvents` id
    /// (`minecraft:music.overworld.forest`).
    pub sound: String,
    /// `effects.music.min_delay` (`avm.min_delay`).
    pub min_delay: i32,
    /// `effects.music.max_delay` (`avm.max_delay`).
    pub max_delay: i32,
    /// `effects.music.replace_current_music` (`avm.replace_current_music`).
    pub replace_current_music: bool,
}

/// One biome's `effects.mood_sound` — the dark-enclosure ambience
/// `BiomeAmbientSoundsHandler` rolls.
#[derive(Clone, Debug, PartialEq)]
pub struct BiomeMoodSpec {
    /// `effects.mood_sound.sound` (`minecraft:ambient.cave`).
    pub sound: String,
    /// `effects.mood_sound.tick_delay` — divisor of the mood ramp.
    pub tick_delay: i32,
    /// `effects.mood_sound.block_search_extent` — half-width, in blocks, of
    /// the box the darkness sample lands in.
    pub block_search_extent: i32,
    /// `effects.mood_sound.offset` — `MoodSound.offset()`.
    pub offset: f32,
}

/// Every client-side audio fact one `worldgen/biome` document carries.
#[derive(Clone, Debug, PartialEq)]
pub struct BiomeAudioSpec {
    /// `effects.music`, when the biome names a background track.
    pub music: Option<BiomeMusicSpec>,
    /// `effects.mood_sound`, when the biome names a mood ambience.
    pub mood_sound: Option<BiomeMoodSpec>,
    /// `effects.ambient_sound` — the biome's looping ambience id.
    pub ambient_sound: Option<String>,
    /// Top-level `has_precipitation` (`Biome.hasPrecipitation`).
    pub has_precipitation: bool,
}

/// The process-wide biome audio facts: every vanilla biome's music, mood and
/// ambient ids plus the expanded `plays_underwater_music` tag.
#[derive(Debug, Default)]
pub struct BiomeAudioCatalog {
    /// Canonical biome id (`minecraft:plains`) → its audio facts.
    pub(in crate::live_session) by_id: BTreeMap<String, BiomeAudioSpec>,
    /// Raw `namespace:tag` → declared members, kept for the transitive
    /// expansion below (a member may itself be a `#tag`).
    pub(in crate::live_session) tags: BTreeMap<String, Vec<String>>,
    /// `#minecraft:plays_underwater_music` expanded transitively into
    /// canonical biome ids.
    pub(in crate::live_session) plays_underwater_music: HashSet<String>,
    /// Where the documents came from: the datapack root or the client JAR.
    pub(in crate::live_session) source: Option<PathBuf>,
}

impl BiomeAudioCatalog {
    /// Read every `worldgen/biome` document and biome tag from one datapack
    /// root (`datapacks/vanilla`, any pack directory holding `data/`, or the
    /// `data` directory itself).
    pub fn from_datapack_root(root: &Path) -> Result<Self, String> {
        let data_root = if root.join("data").is_dir() {
            root.join("data")
        } else {
            root.to_path_buf()
        };
        let mut catalog = Self {
            source: Some(root.to_path_buf()),
            ..Self::default()
        };
        let namespaces = std::fs::read_dir(&data_root)
            .map_err(|error| format!("{}: {error}", data_root.display()))?;
        let mut documents = 0usize;
        for namespace in namespaces {
            let namespace =
                namespace.map_err(|error| format!("{}: {error}", data_root.display()))?;
            let Some(name) = namespace.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let document_dir = namespace.path().join(BIOME_DOCUMENT_DIR);
            if document_dir.is_dir() {
                documents += catalog.read_document_dir(&name, &document_dir)?;
            }
            let tag_dir = namespace.path().join(BIOME_TAG_DIR);
            if tag_dir.is_dir() {
                catalog.read_tag_dir(&name, &tag_dir)?;
            }
        }
        if documents == 0 {
            return Err(format!(
                "{} carries no worldgen/biome documents",
                data_root.display()
            ));
        }
        catalog.finish();
        Ok(catalog)
    }

    /// Read the same documents straight out of the loaded client JAR — the
    /// clean-room fallback when the generated datapack tree is absent.
    pub fn from_client_jar(jar: &Path) -> Result<Self, String> {
        let (entries, report) = crate::vanilla_jar::read_selected_entries(jar, |name| {
            name.starts_with(JAR_BIOME_DOCUMENT_PREFIX) || name.starts_with(JAR_BIOME_TAG_PREFIX)
        })
        .map_err(|error| format!("{}: {error}", jar.display()))?;
        let mut catalog = Self {
            source: Some(jar.to_path_buf()),
            ..Self::default()
        };
        let mut documents = 0usize;
        for entry in &entries {
            if let Some(rest) = entry.name.strip_prefix(JAR_BIOME_DOCUMENT_PREFIX) {
                let Some(id) = rest.strip_suffix(".json") else {
                    continue;
                };
                catalog.insert_document(&format!("minecraft:{id}"), &entry.bytes)?;
                documents += 1;
            } else if let Some(rest) = entry.name.strip_prefix(JAR_BIOME_TAG_PREFIX) {
                let Some(id) = rest.strip_suffix(".json") else {
                    continue;
                };
                catalog.insert_tag(&format!("minecraft:{id}"), &entry.bytes)?;
            }
        }
        if documents == 0 {
            return Err(format!(
                "{} carries no worldgen/biome documents ({} selected entries)",
                jar.display(),
                report.entries_loaded
            ));
        }
        catalog.finish();
        Ok(catalog)
    }

    /// The document tree these facts came from.
    pub fn source(&self) -> Option<&Path> {
        self.source.as_deref()
    }

    /// How many biome documents the catalog holds.
    pub fn biome_count(&self) -> usize {
        self.by_id.len()
    }

    /// Every biome id the catalog carries, in registry order.
    pub fn biome_ids(&self) -> impl Iterator<Item = &str> {
        self.by_id.keys().map(String::as_str)
    }

    /// The audio facts of one biome; a bare `plains` resolves like
    /// `minecraft:plains`.
    pub fn spec(&self, biome: &str) -> Option<&BiomeAudioSpec> {
        let key = canonical_biome_id(biome);
        self.by_id.get(&*key)
    }

    /// `BiomeTags.PLAYS_UNDERWATER_MUSIC` membership for one biome.
    pub fn plays_underwater_music(&self, biome: &str) -> bool {
        let key = canonical_biome_id(biome);
        self.plays_underwater_music.contains(&*key)
    }

    /// The expanded `#minecraft:plays_underwater_music` member set.
    pub fn underwater_music_biomes(&self) -> &HashSet<String> {
        &self.plays_underwater_music
    }

    /// Declared members of one raw `namespace:tag` (nested `#tag` entries
    /// unexpanded), for diagnostics and later lanes.
    pub fn tag_members(&self, tag: &str) -> Option<&[String]> {
        let key = canonical_biome_id(tag);
        self.tags.get(&*key).map(Vec::as_slice)
    }

    pub(in crate::live_session) fn read_document_dir(
        &mut self,
        namespace: &str,
        dir: &Path,
    ) -> Result<usize, String> {
        let entries =
            std::fs::read_dir(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        let mut count = 0usize;
        for entry in entries {
            let entry = entry.map_err(|error| format!("{}: {error}", dir.display()))?;
            let path = entry.path();
            if path.extension().and_then(std::ffi::OsStr::to_str) != Some("json") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(std::ffi::OsStr::to_str) else {
                continue;
            };
            let bytes =
                std::fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
            self.insert_document(&format!("{namespace}:{stem}"), &bytes)?;
            count += 1;
        }
        Ok(count)
    }

    pub(in crate::live_session) fn read_tag_dir(
        &mut self,
        namespace: &str,
        dir: &Path,
    ) -> Result<(), String> {
        let entries =
            std::fs::read_dir(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|error| format!("{}: {error}", dir.display()))?;
            let path = entry.path();
            if path.extension().and_then(std::ffi::OsStr::to_str) != Some("json") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(std::ffi::OsStr::to_str) else {
                continue;
            };
            let bytes =
                std::fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
            self.insert_tag(&format!("{namespace}:{stem}"), &bytes)?;
        }
        Ok(())
    }

    pub(in crate::live_session) fn insert_document(
        &mut self,
        id: &str,
        bytes: &[u8],
    ) -> Result<(), String> {
        let text = std::str::from_utf8(bytes).map_err(|error| format!("{id}: {error}"))?;
        let doc = megu_core::json::parse_json_with_limits(text, BIOME_JSON_LIMITS, true)
            .map_err(|error| format!("{id}: {error}"))?;
        let effects = doc.get("effects");
        let music = effects
            .and_then(|effects| effects.get("music"))
            .map(parse_biome_music)
            .transpose()?;
        let mood_sound = effects
            .and_then(|effects| effects.get("mood_sound"))
            .map(parse_biome_mood)
            .transpose()?;
        self.by_id.insert(
            canonical_biome_id(id).into_owned(),
            BiomeAudioSpec {
                music,
                mood_sound,
                ambient_sound: effects.and_then(parse_ambient_sound),
                has_precipitation: doc.get_bool("has_precipitation", false),
            },
        );
        Ok(())
    }

    pub(in crate::live_session) fn insert_tag(
        &mut self,
        id: &str,
        bytes: &[u8],
    ) -> Result<(), String> {
        let text = std::str::from_utf8(bytes).map_err(|error| format!("{id}: {error}"))?;
        let doc = megu_core::json::parse_json_with_limits(text, BIOME_JSON_LIMITS, true)
            .map_err(|error| format!("{id}: {error}"))?;
        // `#tag` files are either `{"values": [...]}` or the older bare array.
        let values = match doc.get("values") {
            Some(values) => values,
            None => &doc,
        };
        let Some(rows) = values.as_array() else {
            return Err(format!("{id}: values is not an array"));
        };
        let mut members = Vec::with_capacity(rows.len());
        for row in rows {
            // A member is a string, or `{"id": ..., "required": bool}`: an
            // optional member the pack tree does not carry simply resolves to
            // no biome, because only documents in `by_id` are addressable.
            let Some(member) = row.as_str().or_else(|| row.get_str("id")) else {
                return Err(format!("{id}: tag member is neither a string nor an id"));
            };
            members.push(member.to_owned());
        }
        self.tags
            .insert(canonical_biome_id(id).into_owned(), members);
        Ok(())
    }

    pub(in crate::live_session) fn finish(&mut self) {
        let mut out = HashSet::new();
        let mut visited = BTreeSet::new();
        Self::expand_tag(
            &self.tags,
            &format!("minecraft:{PLAYS_UNDERWATER_MUSIC_TAG}"),
            0,
            &mut visited,
            &mut out,
        );
        self.plays_underwater_music = out;
    }

    /// `HolderSet.Named`'s transitive resolution: `#tag` members expand in
    /// place, cycles and runaway depth stop at [`MAX_BIOME_TAG_DEPTH`].
    pub(in crate::live_session) fn expand_tag(
        tags: &BTreeMap<String, Vec<String>>,
        tag: &str,
        depth: usize,
        visited: &mut BTreeSet<String>,
        out: &mut HashSet<String>,
    ) {
        if depth > MAX_BIOME_TAG_DEPTH || !visited.insert(tag.to_owned()) {
            return;
        }
        let Some(members) = tags.get(tag) else {
            return;
        };
        for member in members {
            match member.strip_prefix('#') {
                Some(nested) => {
                    let key = canonical_biome_id(nested);
                    Self::expand_tag(tags, &key, depth + 1, visited, out);
                }
                None => {
                    out.insert(canonical_biome_id(member).into_owned());
                }
            }
        }
    }
}

/// `namespace:path` normalization: a datapack file stem and a registry id name
/// the same biome, so both resolve to the canonical `minecraft:` id.
pub(in crate::live_session) fn canonical_biome_id(name: &str) -> Cow<'_, str> {
    if name.contains(':') {
        Cow::Borrowed(name)
    } else {
        Cow::Owned(format!("minecraft:{name}"))
    }
}

pub(in crate::live_session) fn clamp_i32(value: i64) -> i32 {
    value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// `0xRRGGBB` → normalized sRGB with full alpha. `Block::tint` and the
/// `BlockColors` values `summarize_column` stores are sRGB, so the components
/// stay sRGB here and the render target applies the transfer function.
pub(in crate::live_session) fn srgb_normalized(rgb: u32) -> [f32; 4] {
    [
        ((rgb >> 16) & 0xff) as f32 / 255.0,
        ((rgb >> 8) & 0xff) as f32 / 255.0,
        (rgb & 0xff) as f32 / 255.0,
        1.0,
    ]
}

pub(in crate::live_session) fn parse_biome_music(
    node: &megu_core::json::JsonValue,
) -> Result<BiomeMusicSpec, String> {
    let sound = node
        .get_str("sound")
        .ok_or("effects.music.sound is missing")?
        .to_owned();
    Ok(BiomeMusicSpec {
        sound,
        min_delay: clamp_i32(node.get_i64("min_delay", 12_000)),
        max_delay: clamp_i32(node.get_i64("max_delay", 24_000)),
        replace_current_music: node.get_bool("replace_current_music", false),
    })
}

pub(in crate::live_session) fn parse_biome_mood(
    node: &megu_core::json::JsonValue,
) -> Result<BiomeMoodSpec, String> {
    let sound = node
        .get_str("sound")
        .ok_or("effects.mood_sound.sound is missing")?
        .to_owned();
    let offset = node
        .get("offset")
        .and_then(megu_core::json::JsonValue::as_f64)
        .unwrap_or(2.0) as f32;
    Ok(BiomeMoodSpec {
        sound,
        // A zero/negative delay would divide the mood ramp by zero; vanilla
        // documents are all >= 1, and a hostile pack clamps here instead of
        // panicking in the tick.
        tick_delay: clamp_i32(node.get_i64("tick_delay", 6_000)).max(1),
        block_search_extent: clamp_i32(node.get_i64("block_search_extent", 8)).max(0),
        offset,
    })
}

/// `effects.ambient_sound` is a plain sound-event id in the 1.21.1 datapack
/// schema; the object form is accepted so a pack that spells the older
/// `{"sound": ...}` shape still resolves.
pub(in crate::live_session) fn parse_ambient_sound(
    effects: &megu_core::json::JsonValue,
) -> Option<String> {
    let node = effects.get("ambient_sound")?;
    match node {
        megu_core::json::JsonValue::String(text) => Some(text.clone()),
        other => other.get_str("sound").map(str::to_owned),
    }
}

/// The process-wide biome audio catalog, loaded on first use from the
/// generated datapack tree or (absent that) the loaded client JAR.
pub fn biome_audio_catalog(paths: &SessionPaths) -> Option<&'static BiomeAudioCatalog> {
    static CACHE: OnceLock<Option<BiomeAudioCatalog>> = OnceLock::new();
    CACHE
        .get_or_init(|| load_biome_audio_catalog(paths))
        .as_ref()
}

/// Candidate datapack roots, mirroring the asset search order the other
/// client readers use (working directory, parent, executable ancestors).
pub(in crate::live_session) fn biome_datapack_roots() -> Vec<PathBuf> {
    let mut roots = vec![
        PathBuf::from(BIOME_DATAPACK_ROOT),
        PathBuf::from(format!("../{BIOME_DATAPACK_ROOT}")),
    ];
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(6) {
            roots.push(ancestor.join(BIOME_DATAPACK_ROOT));
        }
    }
    roots
}

pub(in crate::live_session) fn load_biome_audio_catalog(
    paths: &SessionPaths,
) -> Option<BiomeAudioCatalog> {
    let mut failures: Vec<String> = Vec::new();
    for root in biome_datapack_roots() {
        if !root.is_dir() {
            continue;
        }
        match BiomeAudioCatalog::from_datapack_root(&root) {
            Ok(catalog) => return Some(catalog),
            Err(reason) => failures.push(reason),
        }
    }
    match crate::vanilla_bootstrap::VanillaAssetResolver::for_session(paths).resolve_jar() {
        Some(jar) => match BiomeAudioCatalog::from_client_jar(&jar) {
            Ok(catalog) => return Some(catalog),
            Err(reason) => failures.push(reason),
        },
        None => failures.push(
            "no 1.21.1 client JAR resolves, so the biome audio catalog is unavailable".to_owned(),
        ),
    }
    eprintln!("megu-client-gpu: biome audio: {}", failures.join("; "));
    None
}
