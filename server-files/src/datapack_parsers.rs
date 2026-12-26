// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure, self-contained datapack JSON parsers, data models and loaders.
//!
//! Everything here depends only on `std` and `megu_core`: the bounded JSON
//! reader, tag-path normalization and `#ref` expansion, dynamic-registry entry
//! models and their codec-floor predicates, the DPC1 content-hash primitives,
//! the sixteen worldgen registry validators and the custom-biome parser. Live
//! registry publication and pack.mcmeta rule evaluation remain in the root
//! server crate, which implements the rules through a small extension over
//! [`DatapackWorldgenRegistries::apply_pack_layers`].

use std::collections::{HashMap, HashSet};
use std::io::Read;

// ---------------------------------------------------------------------------
// Bounded JSON reader — the same document shape and `megu_core` limits the
// root crate's shared `crate::json` lowers into (`J`), kept local to this
// standalone crate so the parsers below need no root globals.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum J {
    Null,
    Num(f64),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

impl J {
    fn num(&self) -> f64 {
        match self {
            J::Num(n) => *n,
            _ => 0.0,
        }
    }

    fn str(&self) -> &str {
        match self {
            J::Str(s) => s,
            _ => "",
        }
    }

    fn get(&self, k: &str) -> Option<&J> {
        match self {
            J::Obj(m) => m.iter().find(|(kk, _)| kk == k).map(|(_, v)| v),
            _ => None,
        }
    }
}

const MAX_JSON_DEPTH: usize = 128;

const JSON_LIMITS: megu_core::json::JsonLimits = megu_core::json::JsonLimits {
    max_depth: MAX_JSON_DEPTH,
    max_nodes: usize::MAX,
    max_bytes: usize::MAX,
};

fn lower_json(value: megu_core::json::JsonValue) -> J {
    use megu_core::json::JsonValue as Core;
    match value {
        Core::Null => J::Null,
        Core::Bool(b) => J::Num(if b { 1.0 } else { 0.0 }),
        Core::Number(n) => J::Num(n),
        Core::String(s) => J::Str(s),
        Core::Array(items) => J::Arr(items.into_iter().map(lower_json).collect()),
        Core::Object(pairs) => J::Obj(
            pairs
                .into_iter()
                .map(|(k, v)| (k, lower_json(v)))
                .collect(),
        ),
    }
}

fn jparse(b: &[u8]) -> Option<J> {
    let text = std::str::from_utf8(b).ok()?;
    megu_core::json::parse_json_with_limits(text, JSON_LIMITS, false)
        .ok()
        .map(lower_json)
}

/// `key` as a string, or `default` when absent/non-string.
fn dpj_str_or(j: &J, key: &str, default: &str) -> String {
    j.get(key)
        .map_or_else(|| default.to_owned(), |v| v.str().to_owned())
}

/// `key` as a string (`""` when absent/non-string).
fn dpj_str(j: &J, key: &str) -> String {
    dpj_str_or(j, key, "")
}

/// Numeric `key` (`0.0` when absent/non-numeric, matching `J::num`).
fn dpj_f64(j: &J, key: &str) -> f64 {
    j.get(key).map_or(0.0, J::num)
}

/// 32-bit integral `key`.
fn dpj_i32(j: &J, key: &str) -> i32 {
    dpj_f64(j, key) as i32
}

// ---------------------------------------------------------------------------
// Tag paths and query helpers.
// ---------------------------------------------------------------------------

/// Canonical tag directory name. Vanilla plural directories (`tags/blocks`)
/// are legacy aliases for the singular registry dirs; `worldgen/<registry>`
/// keeps both path components.
pub fn tag_category(dir: &str) -> &str {
    match dir {
        "blocks" => "block",
        "items" => "item",
        "entity_types" => "entity_type",
        "fluids" => "fluid",
        "game_events" => "game_event",
        "functions" => "function",
        other => other,
    }
}

/// Split `tags/<rest>` into (`category`, `tag-name`). One path component for
/// the registry, except `worldgen/*` which takes two (`worldgen/biome`,
/// `worldgen/structure`, `worldgen/world_preset`, ...).
pub fn split_tag_path(rest: &str) -> Option<(String, &str)> {
    let first = rest.find('/')?;
    let (category, name) = if &rest[..first] == "worldgen" {
        let second = rest[first + 1..].find('/')?;
        (&rest[..first + 1 + second], &rest[first + 1 + second + 1..])
    } else {
        (tag_category(&rest[..first]), &rest[first + 1..])
    };
    if category.is_empty() || name.is_empty() {
        return None;
    }
    Some((category.to_owned(), name))
}

/// Top-level `,` split of a JSON array's inner text, ignoring commas inside
/// nested `{}`/`[]`/`""`. Escaped quotes never occur inside tag member ids.
pub fn jelems(arr: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut st, mut in_str) = (0i32, 0usize, false);
    for (i, ch) in arr.char_indices() {
        match ch {
            '"' => in_str = !in_str,
            '{' | '[' if !in_str => depth += 1,
            '}' | ']' if !in_str => depth -= 1,
            ',' if !in_str && depth == 0 => {
                out.push(&arr[st..i]);
                st = i + 1;
            }
            _ => {}
        }
    }
    out.push(&arr[st..]);
    out.into_iter().map(str::trim).filter(|e| !e.is_empty()).collect()
}


/// `ns:path` normalization: a bare path reads as `minecraft:<path>`.
pub fn dp_norm_id(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

/// An id with its `minecraft:` namespace stripped; other namespaces stay.
pub fn dp_bare_id(id: &str) -> &str {
    id.strip_prefix("minecraft:").unwrap_or(id)
}


pub fn tag_expand_into(
    map: &HashMap<String, Vec<String>>,
    id: &str,
    visiting: &mut HashSet<String>,
    seen: &mut HashSet<String>,
    out: &mut Vec<String>,
) {
    // Already on the DFS stack: `#a -> #b -> #a` stops here instead of looping.
    if !visiting.insert(id.to_owned()) {
        return;
    }
    if let Some(members) = map.get(id) {
        for member in members {
            match member.strip_prefix('#') {
                Some(reference) => tag_expand_into(map, reference, visiting, seen, out),
                None => {
                    if seen.insert(member.clone()) {
                        out.push(member.clone());
                    }
                }
            }
        }
    }
    visiting.remove(id);
}


pub fn tag_contains_rec(
    map: &HashMap<String, Vec<String>>,
    id: &str,
    member: &str,
    visiting: &mut HashSet<String>,
) -> bool {
    if !visiting.insert(id.to_owned()) {
        return false;
    }
    let found = map.get(id).is_some_and(|members| {
        members.iter().any(|m| match m.strip_prefix('#') {
            Some(reference) => tag_contains_rec(map, reference, member, visiting),
            None => m == member,
        })
    });
    visiting.remove(id);
    found
}


/// The `damage_type` tags `damage_type_flags` resolves, in slot order. The
/// order is the contract between this resolver and the flag construction.
pub const DAMAGE_TYPE_TAG_ORDER: [&str; 8] = [
    "bypasses_armor",
    "bypasses_invulnerability",
    "is_fire",
    "is_explosion",
    "is_projectile",
    "is_fall",
    "witch_resistant_to",
    "bypasses_shield",
];


// ---------------------------------------------------------------------------
// DPC1 content hashing (SHA-256 + framed file digest).
// ---------------------------------------------------------------------------

// SHA-256 (FIPS 180-4), streaming to avoid retaining a second copy of
// every datapack file while hashing. No additional dependency is needed.
pub struct Dpc1Sha256 {
    state: [u32; 8],
    block: [u8; 64],
    buffered: usize,
    bits: u64,
}

impl Dpc1Sha256 {
    pub fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            block: [0; 64],
            buffered: 0,
            bits: 0,
        }
    }

    fn compress(&mut self) {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
            0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
            0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
            0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
            0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
            0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
            0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
            0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
            0xc67178f2,
        ];
        let mut words = [0u32; 64];
        for (i, chunk) in self.block.as_chunks::<4>().0.iter().enumerate() {
            words[i] = u32::from_be_bytes(*chunk);
        }
        for i in 16..64 {
            let s0 = words[i - 15].rotate_right(7)
                ^ words[i - 15].rotate_right(18)
                ^ (words[i - 15] >> 3);
            let s1 = words[i - 2].rotate_right(17)
                ^ words[i - 2].rotate_right(19)
                ^ (words[i - 2] >> 10);
            words[i] = words[i - 16]
                .wrapping_add(s0)
                .wrapping_add(words[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choice = (e & f) ^ (!e & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(choice)
                .wrapping_add(K[i])
                .wrapping_add(words[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(majority);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (state, add) in self.state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *state = state.wrapping_add(add);
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.bits = self.bits.wrapping_add((data.len() as u64).wrapping_mul(8));
        while !data.is_empty() {
            let n = (64 - self.buffered).min(data.len());
            self.block[self.buffered..self.buffered + n].copy_from_slice(&data[..n]);
            self.buffered += n;
            data = &data[n..];
            if self.buffered == 64 {
                self.compress();
                self.buffered = 0;
            }
        }
    }

    pub fn finish(mut self) -> [u8; 32] {
        let bits = self.bits;
        self.update(&[0x80]);
        while self.buffered != 56 {
            self.update(&[0]);
        }
        // update() above adds padding to the length counter, but the
        // encoded length must be that of the original message.
        self.block[56..64].copy_from_slice(&bits.to_be_bytes());
        self.compress();
        let mut digest = [0; 32];
        for (out, word) in digest.as_chunks_mut::<4>().0.iter_mut().zip(self.state) {
            out.copy_from_slice(&word.to_be_bytes());
        }
        digest
    }
}

pub fn dpc1_frame(hash: &mut Dpc1Sha256, bytes: &[u8]) {
    hash.update(&(bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}


pub fn dpc1_hash_file(hash: &mut Dpc1Sha256, path: &std::path::Path) -> Result<(), String> {
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err(format!("not a regular datapack file: {}", path.display()));
    }
    hash.update(&meta.len().to_le_bytes());
    let mut buf = [0u8; 32 * 1024];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        total = total
            .checked_add(n as u64)
            .ok_or("datapack file too large")?;
        hash.update(&buf[..n]);
    }
    if total != meta.len() {
        return Err(format!(
            "datapack changed while hashing: {}",
            path.display()
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Dynamic registry entry models + codec-floor predicates.
// ---------------------------------------------------------------------------

/// `data/<ns>/<dir>` → the registry name, accepting both singular and the
/// pre-1.21 plural spellings datapacks carry.
pub fn dyn_registry_kind(dir: &str) -> Option<&'static str> {
    Some(match dir {
        "enchantment" | "enchantments" => "enchantment",
        "damage_type" | "damage_types" => "damage_type",
        "chat_type" | "chat_types" => "chat_type",
        "wolf_variant" | "wolf_variants" => "wolf_variant",
        "painting_variant" | "painting_variants" => "painting_variant",
        "banner_pattern" | "banner_patterns" => "banner_pattern",
        "jukebox_song" | "jukebox_songs" => "jukebox_song",
        "trim_material" | "trim_materials" => "trim_material",
        "trim_pattern" | "trim_patterns" => "trim_pattern",
        "instrument" | "instruments" => "instrument",
        _ => return None,
    })
}

/// `data/<ns>/<registry>/<path>.json` → (`registry`, `ns:path`) for a file the
/// dynamic-registry reader owns; `None` for anything else (fail closed).
pub fn dyn_entry_id(path: &str) -> Option<(&'static str, String)> {
    let (ns, rest) = path.strip_prefix("data/")?.split_once('/')?;
    let (dir, rel) = rest.split_once('/')?;
    let rel = rel.strip_suffix(".json")?;
    if rel.is_empty() {
        return None;
    }
    Some((dyn_registry_kind(dir)?, format!("{ns}:{rel}")))
}


/// A `chat_type` decoration object (`{translation_key, parameters}`).
#[derive(Clone, Debug)]
pub struct ChatDecoration {
    pub translation_key: String,
    pub parameters: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct DatapackEnchantment {
    pub raw: String,
    pub description: String,
    pub supported_items: Vec<String>,
    pub primary_items: Option<Vec<String>>,
    pub exclusive_set: Vec<String>,
    pub weight: i64,
    pub max_level: i64,
    pub min_cost: (i32, i32),
    pub max_cost: (i32, i32),
    pub anvil_cost: i64,
    pub slots: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct DatapackDamageType {
    pub raw: String,
    pub message_id: String,
    pub exhaustion: f64,
    pub scaling: String,
    pub effects: Option<String>,
}

/// Vanilla `DamageType.DamageScaling` — the three registry spellings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DamageScaling {
    Never,
    WhenCausedByLivingNonPlayer,
    Always,
}

impl DamageScaling {
    /// The `scaling` field. Vanilla's codec rejects anything else, so an
    /// unknown spelling keeps the documented default instead of guessing.
    pub fn parse(value: &str) -> Self {
        match value {
            "never" => Self::Never,
            "always" => Self::Always,
            _ => Self::WhenCausedByLivingNonPlayer,
        }
    }

    /// `DamageSource.scalesWithDifficulty`: `never` and `always` ignore the
    /// cause, the middle spelling needs a living non-player cause.
    pub fn scales_with_difficulty(self, caused_by_living_non_player: bool) -> bool {
        match self {
            Self::Never => false,
            Self::WhenCausedByLivingNonPlayer => caused_by_living_non_player,
            Self::Always => true,
        }
    }
}

/// The runtime view of one loaded `damage_type` registry entry. `/damage`
/// reads difficulty scaling, food exhaustion, the hurt-sound family and the
/// `death.attack.*` message key from the same parsed entry instead of a second
/// hand-maintained table.
#[derive(Clone, Debug)]
pub struct DamageTypeProfile {
    pub scaling: DamageScaling,
    pub exhaustion: f64,
    /// `DamageEffects` member (`burning`, `drowning`, `freezing`, `poking`,
    /// `thorns`); absent means the plain `hurt` family.
    pub effects: Option<String>,
    /// Vanilla `message_id`, the `death.attack.<id>` translation key suffix.
    pub message_id: String,
}

/// The loot/enchanting view of one loaded `enchantment` entry. `HolderSet`
/// members stay unexpanded so the consumer chooses the registry tag category.
#[derive(Clone, Debug)]
pub struct EnchantmentFacts {
    pub weight: i32,
    pub max_level: i32,
    pub min_cost: (i32, i32),
    pub max_cost: (i32, i32),
    pub supported_items: Vec<String>,
    pub primary_items: Option<Vec<String>>,
    pub exclusive_set: Vec<String>,
}


#[derive(Clone, Debug)]
pub struct DatapackChatType {
    pub raw: String,
    pub chat: Option<ChatDecoration>,
    pub narration: Option<ChatDecoration>,
}

#[derive(Clone, Debug)]
pub struct DatapackWolfVariant {
    pub raw: String,
    pub wild_texture: String,
    pub tame_texture: String,
    pub angry_texture: String,
    pub biomes: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct DatapackPaintingVariant {
    pub raw: String,
    pub asset_id: String,
    pub width: i64,
    pub height: i64,
}

#[derive(Clone, Debug)]
pub struct DatapackBannerPattern {
    pub raw: String,
    pub asset_id: String,
    pub translation_key: String,
}

#[derive(Clone, Debug)]
pub struct DatapackJukeboxSong {
    pub raw: String,
    pub sound_event: String,
    pub description: String,
    pub length_in_seconds: f64,
    pub comparator_output: i64,
}

/// `data/<ns>/trim_material/*.json` — vanilla `TrimMaterial` (`cwy`). The codec
/// requires `asset_name`, `ingredient`, `item_model_index` and `description`,
/// and defaults `override_armor_materials` to an empty map; only the facts a
/// consumer can act on are kept, plus the body for a byte-faithful sync.
#[derive(Clone, Debug)]
pub struct DatapackTrimMaterial {
    pub raw: String,
    pub asset_name: String,
    pub ingredient: String,
}

/// `data/<ns>/trim_pattern/*.json` — vanilla `TrimPattern` (`cxa`):
/// `asset_id`, `template_item`, `description`, `decal`.
#[derive(Clone, Debug)]
pub struct DatapackTrimPattern {
    pub raw: String,
    pub asset_id: String,
    pub template_item: String,
    /// No consumer exists yet; the codec floor test pins that an explicit
    /// `false` is preserved rather than dropped.
    pub decal: bool,
}

/// `data/<ns>/instrument/*.json` — vanilla `Instrument` (`cui`): `sound_event`,
/// `use_duration`, `range`. Vanilla registers the goat horns in code, so these
/// files only appear when a pack adds or overrides one.
#[derive(Clone, Debug)]
pub struct DatapackInstrument {
    pub raw: String,
    pub sound_event: String,
    pub use_duration: f64,
    pub range: f64,
}


/// Codec floor for a `damage_type` entry, mirroring the enum/string fields
/// the vanilla `DamageType` codec requires: `message_id` and `exhaustion`
/// are mandatory, `scaling` only accepts the three `DamageScaling` values,
/// and `effects` — when present — must be a `DamageEffects` member. Entries
/// the codec would reject are dropped here like the other fail-closed
/// readers.
pub fn dyn_damage_type_usable(entry: &DatapackDamageType) -> bool {
    const SCALING: &[&str] = &["never", "always", "when_caused_by_living_non_player"];
    const EFFECTS: &[&str] = &["hurt", "thorns", "drowning", "burning", "poking", "freezing"];
    !entry.message_id.is_empty()
        && entry.exhaustion.is_finite()
        && SCALING.contains(&entry.scaling.as_str())
        && entry
            .effects
            .as_deref()
            .is_none_or(|effect| EFFECTS.contains(&effect))
}


/// Codec floor for `chat_type`: every decoration present must carry its
/// required `translation_key`, and parameter names stay nonempty.
pub fn dyn_chat_type_usable(entry: &DatapackChatType) -> bool {
    entry
        .chat
        .iter()
        .chain(entry.narration.iter())
        .all(|d| !d.translation_key.is_empty() && d.parameters.iter().all(|p| !p.is_empty()))
}


/// Codec floor for `wolf_variant`: the three texture ids are required
/// resource locations and every biome selector stays a nonempty id/tag.
pub fn dyn_wolf_variant_usable(entry: &DatapackWolfVariant) -> bool {
    !entry.wild_texture.is_empty()
        && !entry.tame_texture.is_empty()
        && !entry.angry_texture.is_empty()
        && entry.biomes.iter().all(|b| !b.is_empty())
}


/// Codec floor for `painting_variant`: `asset_id` is a required resource
/// location and the canvas must have a positive extent to place at all.
pub fn dyn_painting_variant_usable(entry: &DatapackPaintingVariant) -> bool {
    !entry.asset_id.is_empty() && entry.width > 0 && entry.height > 0
}


/// Codec floor for `trim_material`: `asset_name` and `ingredient` are the two
/// mandatory fields a consumer reads (the `ingredient` also has to be an
/// `Item` reference). `description` and `item_model_index` are carried in `raw`
/// for the sync; nothing here reserializes them.
pub fn dyn_trim_material_usable(entry: &DatapackTrimMaterial) -> bool {
    !entry.asset_name.is_empty() && !entry.ingredient.is_empty()
}


/// Codec floor for `trim_pattern`: `asset_id` and `template_item` are the
/// mandatory `fieldOf`s the codec names, and both must be non-empty ids.
pub fn dyn_trim_pattern_usable(entry: &DatapackTrimPattern) -> bool {
    !entry.asset_id.is_empty() && !entry.template_item.is_empty()
}


/// Codec floor for `instrument`: `sound_event` is the mandatory
/// `Holder<SoundEvent>` every consumer needs — a bare id string or the
/// `{sound_id, range}` object form — and both floats have to be finite.
pub fn dyn_instrument_usable(entry: &DatapackInstrument) -> bool {
    !entry.sound_event.is_empty()
        && entry.use_duration.is_finite()
        && entry.range.is_finite()
}


// ---------------------------------------------------------------------------
// Custom biome parser.
// ---------------------------------------------------------------------------

/// Climate + visual-effects view of one pack-provided `worldgen/biome` entry.
/// The canonical `namespace:path` id is the map key that carries this value, so
/// it is not duplicated as a field.
#[derive(Clone, Debug)]
pub struct DatapackCustomBiome {
    /// The winning file body verbatim — a `0x07` sync emits pack bytes, not a
    /// reserialization.
    pub raw: String,
    pub temperature: f64,
    pub downfall: f64,
    /// `none` | `rain` | `snow` (`""` when the file omits it).
    pub precipitation: String,
    /// `none` | `frozen`.
    pub temperature_modifier: String,
    pub has_precipitation: bool,
    pub sky_color: Option<u32>,
    pub fog_color: Option<u32>,
    pub water_color: Option<u32>,
    pub water_fog_color: Option<u32>,
    pub grass_color: Option<u32>,
    pub foliage_color: Option<u32>,
    /// `none` | `dark_forest` | `swamp`.
    pub grass_color_modifier: String,
}


/// Parse one `worldgen/biome` JSON body down to the climate + effects facts a
/// `0x07` RegistryData consumer or a biome-region overlay needs. Non-object
/// bodies and malformed JSON fail closed (`None`).
pub fn parse_datapack_custom_biome(body: &str) -> Option<DatapackCustomBiome> {
    fn dpj_color(j: &J, key: &str) -> Option<u32> {
        match j.get(key) {
            Some(J::Num(n)) if n.is_finite() && *n >= 0.0 && *n <= u32::MAX as f64 => {
                Some(*n as u32)
            }
            Some(J::Str(s)) => u32::from_str_radix(s.trim_start_matches('#'), 16).ok(),
            _ => None,
        }
    }

    let j = jparse(body.as_bytes())?;
    if !matches!(j, J::Obj(_)) {
        return None;
    }
    let effects = j.get("effects");
    let color = |key: &str| effects.and_then(|e| dpj_color(e, key));
    Some(DatapackCustomBiome {
        raw: body.to_owned(),
        temperature: dpj_f64(&j, "temperature"),
        downfall: dpj_f64(&j, "downfall"),
        precipitation: dpj_str(&j, "precipitation"),
        temperature_modifier: dpj_str(&j, "temperature_modifier"),
        has_precipitation: match j.get("has_precipitation") {
            Some(J::Num(n)) => *n != 0.0,
            Some(J::Str(s)) => s == "true",
            _ => false,
        },
        sky_color: color("sky_color"),
        fog_color: color("fog_color"),
        water_color: color("water_color"),
        water_fog_color: color("water_fog_color"),
        grass_color: color("grass_color"),
        foliage_color: color("foliage_color"),
        grass_color_modifier: effects
            .map_or_else(String::new, |e| dpj_str(e, "grass_color_modifier")),
    })
}

// ---------------------------------------------------------------------------
// Unified datapack worldgen registries (Vanilla 1.21.1).
// ---------------------------------------------------------------------------

/// Canonical Minecraft 1.21.1 datapack worldgen & dimension registries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WorldgenRegistryKind {
    Biome,
    Noise,
    DensityFunction,
    NoiseSettings,
    ConfiguredFeature,
    PlacedFeature,
    ConfiguredCarver,
    Structure,
    StructureSet,
    TemplatePool,
    ProcessorList,
    WorldPreset,
    FlatLevelGeneratorPreset,
    MultiNoiseBiomeSourceParameterList,
    DimensionType,
    Dimension,
}

impl WorldgenRegistryKind {
    pub const ALL: [Self; 16] = [
        Self::Biome,
        Self::Noise,
        Self::DensityFunction,
        Self::NoiseSettings,
        Self::ConfiguredFeature,
        Self::PlacedFeature,
        Self::ConfiguredCarver,
        Self::Structure,
        Self::StructureSet,
        Self::TemplatePool,
        Self::ProcessorList,
        Self::WorldPreset,
        Self::FlatLevelGeneratorPreset,
        Self::MultiNoiseBiomeSourceParameterList,
        Self::DimensionType,
        Self::Dimension,
    ];

    /// Canonical pack-relative directory under `data/<ns>/`.
    pub fn dir_name(self) -> &'static str {
        match self {
            Self::Biome => "worldgen/biome",
            Self::Noise => "worldgen/noise",
            Self::DensityFunction => "worldgen/density_function",
            Self::NoiseSettings => "worldgen/noise_settings",
            Self::ConfiguredFeature => "worldgen/configured_feature",
            Self::PlacedFeature => "worldgen/placed_feature",
            Self::ConfiguredCarver => "worldgen/configured_carver",
            Self::Structure => "worldgen/structure",
            Self::StructureSet => "worldgen/structure_set",
            Self::TemplatePool => "worldgen/template_pool",
            Self::ProcessorList => "worldgen/processor_list",
            Self::WorldPreset => "worldgen/world_preset",
            Self::FlatLevelGeneratorPreset => "worldgen/flat_level_generator_preset",
            Self::MultiNoiseBiomeSourceParameterList => {
                "worldgen/multi_noise_biome_source_parameter_list"
            }
            Self::DimensionType => "dimension_type",
            Self::Dimension => "dimension",
        }
    }

    fn parse_data_path(path: &str) -> Option<(Self, String)> {
        let (ns, rest) = path.strip_prefix("data/")?.split_once('/')?;
        let rel_no_ext = rest.strip_suffix(".json")?;
        if ns.is_empty() || rel_no_ext.is_empty() {
            return None;
        }
        let (kind, sub) = if let Some(after_wg) = rel_no_ext.strip_prefix("worldgen/") {
            let (dir, sub) = after_wg.split_once('/')?;
            let kind = match dir {
                "biome" => Self::Biome,
                "noise" => Self::Noise,
                "density_function" => Self::DensityFunction,
                "noise_settings" => Self::NoiseSettings,
                "configured_feature" | "feature" => Self::ConfiguredFeature,
                "placed_feature" => Self::PlacedFeature,
                "configured_carver" => Self::ConfiguredCarver,
                "structure" => Self::Structure,
                "structure_set" => Self::StructureSet,
                "template_pool" => Self::TemplatePool,
                "processor_list" => Self::ProcessorList,
                "world_preset" => Self::WorldPreset,
                "flat_level_generator_preset" => Self::FlatLevelGeneratorPreset,
                "multi_noise_biome_source_parameter_list" => {
                    Self::MultiNoiseBiomeSourceParameterList
                }
                _ => return None,
            };
            (kind, sub)
        } else if let Some(sub) = rel_no_ext.strip_prefix("dimension_type/") {
            (Self::DimensionType, sub)
        } else {
            (Self::Dimension, rel_no_ext.strip_prefix("dimension/")?)
        };
        if sub.is_empty() {
            return None;
        }
        Some((kind, format!("{ns}:{sub}")))
    }

    /// Fail-closed structural codec floor mirroring Vanilla 1.21.1 codecs.
    fn validate_json(self, j: &J) -> bool {
        match self {
            Self::Biome => {
                matches!(j, J::Obj(_))
                    && dpj_f64(j, "temperature").is_finite()
                    && dpj_f64(j, "downfall").is_finite()
                    && matches!(j.get("effects"), Some(J::Obj(_)))
            }
            Self::Noise => {
                matches!(j, J::Obj(_))
                    && matches!(j.get("firstOctave"), Some(J::Num(n)) if n.is_finite())
                    && matches!(
                        j.get("amplitudes"),
                        Some(J::Arr(a)) if !a.is_empty() && a.iter().all(|v| matches!(v, J::Num(n) if n.is_finite()))
                    )
            }
            Self::DensityFunction => match j {
                J::Num(n) => n.is_finite(),
                J::Str(s) => !s.is_empty(),
                J::Obj(_) => !dpj_str(j, "type").is_empty(),
                _ => false,
            },
            Self::NoiseSettings => {
                let noise_ok = j.get("noise").is_some_and(|n| {
                    matches!(n, J::Obj(_))
                        && dpj_i32(n, "height") > 0
                        && dpj_i32(n, "size_horizontal") > 0
                        && dpj_i32(n, "size_vertical") > 0
                });
                matches!(j, J::Obj(_))
                    && noise_ok
                    && matches!(j.get("default_block"), Some(J::Obj(_)))
                    && matches!(j.get("default_fluid"), Some(J::Obj(_)))
                    && matches!(j.get("noise_router"), Some(J::Obj(_)))
            }
            Self::ConfiguredFeature | Self::ConfiguredCarver => {
                matches!(j, J::Obj(_))
                    && !dpj_str(j, "type").is_empty()
                    && matches!(j.get("config"), Some(J::Obj(_)))
            }
            Self::PlacedFeature => {
                let feature_ok = matches!(
                    j.get("feature"),
                    Some(J::Str(s)) if !s.is_empty()
                ) || matches!(j.get("feature"), Some(J::Obj(_)));
                matches!(j, J::Obj(_)) && feature_ok && matches!(j.get("placement"), Some(J::Arr(_)))
            }
            Self::Structure => {
                let biomes_ok = matches!(j.get("biomes"), Some(J::Str(s)) if !s.is_empty())
                    || matches!(j.get("biomes"), Some(J::Arr(_)));
                matches!(j, J::Obj(_))
                    && !dpj_str(j, "type").is_empty()
                    && biomes_ok
                    && !dpj_str(j, "step").is_empty()
            }
            Self::StructureSet => {
                matches!(j, J::Obj(_))
                    && matches!(j.get("structures"), Some(J::Arr(a)) if !a.is_empty())
                    && matches!(j.get("placement"), Some(J::Obj(_)))
            }
            Self::TemplatePool => {
                matches!(j, J::Obj(_))
                    && !dpj_str(j, "fallback").is_empty()
                    && matches!(j.get("elements"), Some(J::Arr(_)))
            }
            Self::ProcessorList => {
                matches!(j, J::Arr(_))
                    || (matches!(j, J::Obj(_)) && matches!(j.get("processors"), Some(J::Arr(_))))
            }
            Self::WorldPreset => {
                matches!(j, J::Obj(_)) && matches!(j.get("dimensions"), Some(J::Obj(_)))
            }
            Self::FlatLevelGeneratorPreset => {
                matches!(j, J::Obj(_))
                    && !dpj_str(j, "display").is_empty()
                    && matches!(j.get("settings"), Some(J::Obj(_)))
            }
            Self::MultiNoiseBiomeSourceParameterList => {
                matches!(j, J::Obj(_)) && !dpj_str(j, "preset").is_empty()
            }
            Self::DimensionType => {
                let min_y = dpj_i32(j, "min_y");
                let height = dpj_i32(j, "height");
                let logical_height = dpj_i32(j, "logical_height");
                let scale = match j.get("coordinate_scale") {
                    Some(J::Num(n)) => *n,
                    _ => 1.0,
                };
                matches!(j, J::Obj(_))
                    && min_y % 16 == 0
                    && height > 0
                    && height % 16 == 0
                    && logical_height >= 0
                    && logical_height <= height
                    && scale.is_finite()
                    && scale > 0.0
            }
            Self::Dimension => {
                let dim_type_ok = matches!(j.get("type"), Some(J::Str(s)) if !s.is_empty())
                    || matches!(j.get("type"), Some(J::Obj(_)));
                let gen_ok = j
                    .get("generator")
                    .is_some_and(|g| matches!(g, J::Obj(_)) && !dpj_str(g, "type").is_empty());
                matches!(j, J::Obj(_)) && dim_type_ok && gen_ok
            }
        }
    }
}


/// One winning merged worldgen datapack entry (verbatim JSON + source pack).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatapackWorldgenEntry {
    pub raw: String,
    pub source_pack: String,
}

/// Merged overlay-aware table of all 16 Minecraft 1.21.1 datapack worldgen &
/// dimension registries.
#[derive(Clone, Debug, Default)]
pub struct DatapackWorldgenRegistries {
    tables: std::collections::BTreeMap<
        WorldgenRegistryKind,
        std::collections::BTreeMap<String, DatapackWorldgenEntry>,
    >,
}

impl DatapackWorldgenRegistries {
    pub fn read_entry(&mut self, pack_name: &str, path: &str, body: &str) -> bool {
        let Some((kind, id)) = WorldgenRegistryKind::parse_data_path(path) else {
            return false;
        };
        let Some(j) = jparse(body.as_bytes()) else {
            return false;
        };
        if !kind.validate_json(&j) {
            return false;
        }
        self.tables.entry(kind).or_default().insert(
            id,
            DatapackWorldgenEntry {
                raw: body.to_owned(),
                source_pack: pack_name.to_owned(),
            },
        );
        true
    }

    /// Fold one pack's `(pack-relative path, body)` entries into the worldgen
    /// registries with the caller-supplied `pack.mcmeta` rules: a higher pack's
    /// `filter.block` hides matching resources from all lower packs, and
    /// applicable `overlays` sit above the pack's own `data/` tree in declaration
    /// order (last declared wins).
    pub fn apply_pack_layers(
        &mut self,
        pack_name: &str,
        overlays: &[String],
        entries: &[(String, String)],
        hides_data_path: impl Fn(&str) -> bool,
    ) {
        // Vanilla `MultiPackResourceManager`: a higher pack's `filter.block`
        // hides matching resources from all lower packs.
        for (&kind, map) in &mut self.tables {
            let dir = kind.dir_name();
            map.retain(|id, _| {
                let (ns, sub) = id.split_once(':').unwrap_or(("minecraft", id.as_str()));
                let canonical = format!("data/{ns}/{dir}/{sub}.json");
                !hides_data_path(&canonical)
            });
        }
        let layers = std::iter::once(String::new()).chain(overlays.iter().cloned());
        for layer in layers {
            let prefix = (!layer.is_empty()).then(|| format!("{layer}/"));
            for (path, body) in entries {
                let rel = match &prefix {
                    Some(prefix) => match path.strip_prefix(prefix.as_str()) {
                        Some(rel) => rel,
                        None => continue,
                    },
                    None => path.as_str(),
                };
                if !rel.starts_with("data/") || hides_data_path(rel) {
                    continue;
                }
                let _ = self.read_entry(pack_name, rel, body);
            }
        }
    }

    pub fn get(&self, kind: WorldgenRegistryKind, id: &str) -> Option<&str> {
        let norm = dp_norm_id(id);
        self.tables
            .get(&kind)
            .and_then(|m| m.get(&norm))
            .map(|entry| entry.raw.as_str())
    }

    pub fn entries_raw(
        &self,
        kind: WorldgenRegistryKind,
    ) -> std::collections::BTreeMap<String, String> {
        self.tables
            .get(&kind)
            .map(|m| {
                m.iter()
                    .map(|(k, v)| (k.clone(), v.raw.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn total_entries(&self) -> usize {
        self.tables.values().map(std::collections::BTreeMap::len).sum()
    }

    pub fn summary(&self) -> Vec<(&'static str, usize)> {
        WorldgenRegistryKind::ALL
            .iter()
            .map(|&kind| {
                let count = self
                    .tables
                    .get(&kind)
                    .map_or(0, std::collections::BTreeMap::len);
                (kind.dir_name(), count)
            })
            .collect()
    }
}

