// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure datapack JSON accessors, `DPC1` wire primitives, dynamic-registry entry
//! parsers, and worldgen pack directory/ZIP entry walkers extracted from
//! `src/gameplay/datapack.rs`.

use megu_server_files::datapack_parsers::{
    dp_bare_id, ChatDecoration, DatapackBannerPattern, DatapackChatType, DatapackDamageType,
    DatapackEnchantment, DatapackInstrument, DatapackJukeboxSong, DatapackPaintingVariant,
    DatapackTrimMaterial, DatapackTrimPattern, DatapackWolfVariant,
};
use megu_worldgen::json::J;
use megu_worldgen::pack_source::{zip_datapack_entries, ZIP_MAX_BYTES};
use std::io::Read;

/// `key` as a string, or `default` when absent/non-string.
pub fn dpj_str_or(j: &J, key: &str, default: &str) -> String {
    j.get(key)
        .map_or_else(|| default.to_owned(), |v| v.str().to_owned())
}

/// `key` as a string (`""` when absent/non-string).
pub fn dpj_str(j: &J, key: &str) -> String {
    dpj_str_or(j, key, "")
}

/// `key` as a namespace-stripped id string (`""` when absent).
pub fn dpj_ns_id(j: &J, key: &str) -> String {
    dp_bare_id(&dpj_str(j, key)).to_owned()
}

/// Numeric `key` (`0.0` when absent/non-numeric, matching `J::num`).
pub fn dpj_f64(j: &J, key: &str) -> f64 {
    j.get(key).map_or(0.0, J::num)
}

/// Integral `key`.
pub fn dpj_i64(j: &J, key: &str) -> i64 {
    dpj_f64(j, key) as i64
}

/// 32-bit integral `key`.
pub fn dpj_i32(j: &J, key: &str) -> i32 {
    dpj_f64(j, key) as i32
}

/// The array at `key` mapped through `f` (`[]` when absent or not an array).
pub fn dpj_map<T>(j: &J, key: &str, f: impl FnMut(&J) -> T) -> Vec<T> {
    j.get(key)
        .and_then(J::as_arr)
        .map_or(&[][..], |a| a.as_slice())
        .iter()
        .map(f)
        .collect()
}

/// The optional node as an array (`[]` when absent or not an array).
pub fn dpj_opt_arr(j: Option<&J>) -> &[J] {
    j.and_then(J::as_arr).map_or(&[], |a| a.as_slice())
}

pub const DPC1_MAGIC: &[u8; 4] = b"DPC1";
// v3: the cached registry stores only pack-resolved tags; the built-in tag
// fallback is applied after the snapshot loads, so a v2 snapshot (which baked
// the built-ins into pack-defined tags) must not be reused.
pub const DPC1_VERSION: u32 = 3;
pub const DPC1_HEADER_LEN: usize = 4 + 4 + 32 + 8 + 4;
pub const DPC1_MAX_PAYLOAD: usize = 64 * 1024 * 1024;
pub const DPC1_MAX_ENTRIES: usize = 1_000_000;
pub const DPC1_MAX_STRING: usize = 8 * 1024 * 1024;

pub struct Dpc1Reader<'a> {
    pub bytes: &'a [u8],
    pub offset: usize,
}

impl<'a> Dpc1Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }
    pub fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.offset.checked_add(len)?;
        let data = self.bytes.get(self.offset..end)?;
        self.offset = end;
        Some(data)
    }
    pub fn byte(&mut self) -> Option<u8> {
        Some(*self.take(1)?.first()?)
    }
    pub fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    pub fn i64(&mut self) -> Option<i64> {
        Some(i64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    pub fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    pub fn len(&mut self) -> Option<usize> {
        let n = self.u32()? as usize;
        (n <= DPC1_MAX_ENTRIES).then_some(n)
    }
    pub fn is_empty(&mut self) -> bool {
        self.offset >= self.bytes.len()
    }
    pub fn string(&mut self) -> Option<String> {
        let n = self.u32()? as usize;
        if n > DPC1_MAX_STRING {
            return None;
        }
        Some(std::str::from_utf8(self.take(n)?).ok()?.to_owned())
    }
    pub fn strings(&mut self) -> Option<Vec<String>> {
        let n = self.len()?;
        (0..n).map(|_| self.string()).collect()
    }
    pub fn map(&mut self) -> Option<std::collections::BTreeMap<String, String>> {
        let n = self.len()?;
        let mut map = std::collections::BTreeMap::new();
        for _ in 0..n {
            if map.insert(self.string()?, self.string()?).is_some() {
                return None;
            }
        }
        Some(map)
    }
}

pub fn dpc1_u32_into(out: &mut Vec<u8>, v: usize) {
    out.extend_from_slice(&(v as u32).to_le_bytes());
}

pub fn dpc1_string_into(out: &mut Vec<u8>, value: &str) {
    dpc1_u32_into(out, value.len());
    out.extend_from_slice(value.as_bytes());
}

pub fn dpc1_strings_into(out: &mut Vec<u8>, list: &[String]) {
    dpc1_u32_into(out, list.len());
    for entry in list {
        dpc1_string_into(out, entry);
    }
}

pub fn dpc1_map_into(out: &mut Vec<u8>, map: &std::collections::BTreeMap<String, String>) {
    dpc1_u32_into(out, map.len());
    for (k, v) in map {
        dpc1_string_into(out, k);
        dpc1_string_into(out, v);
    }
}

pub fn dpc1_cache_path(cache_dir: &std::path::Path) -> std::path::PathBuf {
    cache_dir.join("datapacks.dpc1")
}

pub fn dpc1_configured_cache_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("MEGU_DATAPACK_CACHE_DIR")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
}

/// A text component: `{text}` / `{translate}` object or a bare string.
pub fn dyn_jtext(j: &J, key: &str) -> String {
    match j.get(key) {
        Some(d @ J::Obj(_)) => {
            d.get("text")
                .or_else(|| d.get("translate"))
                .map_or_else(String::new, |v| v.str().to_owned())
        }
        Some(v) => v.str().to_owned(),
        None => String::new(),
    }
}

/// A field that is a bare string or a list of strings (objects contribute
/// their `id`, the tag-entry `required:false` form datapacks reuse here).
pub fn dyn_jstr_list(j: &J, key: &str) -> Vec<String> {
    match j.get(key) {
        Some(J::Str(s)) => vec![s.clone()],
        Some(J::Arr(a)) => a
            .iter()
            .map(|v| match v {
                J::Obj(_) => dpj_str(v, "id"),
                other => other.str().to_owned(),
            })
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}


/// zero/empty defaults the inline reader used.
pub fn dyn_enchantment(body: &str, j: &J) -> DatapackEnchantment {
    let level_cost = |key: &str| {
        j.get(key).map_or((0, 0), |cost| {
            (dpj_i32(cost, "base"), dpj_i32(cost, "per_level_above_first"))
        })
    };
    DatapackEnchantment {
        raw: body.to_owned(),
        description: dyn_jtext(j, "description"),
        supported_items: dyn_jstr_list(j, "supported_items"),
        primary_items: j
            .get("primary_items")
            .map(|_| dyn_jstr_list(j, "primary_items")),
        exclusive_set: dyn_jstr_list(j, "exclusive_set"),
        weight: dpj_i64(j, "weight"),
        max_level: dpj_i64(j, "max_level"),
        min_cost: level_cost("min_cost"),
        max_cost: level_cost("max_cost"),
        anvil_cost: dpj_i64(j, "anvil_cost"),
        slots: dyn_jstr_list(j, "slots"),
    }
}

pub fn dyn_damage_type(body: &str, j: &J) -> DatapackDamageType {
    DatapackDamageType {
        raw: body.to_owned(),
        message_id: dpj_str(j, "message_id"),
        exhaustion: dpj_f64(j, "exhaustion"),
        scaling: dpj_str_or(j, "scaling", "when_caused_by_living_non_player"),
        effects: j.get("effects").map(|v| v.str().to_owned()),
    }
}

pub fn dyn_decoration(j: &J, key: &str) -> Option<ChatDecoration> {
    j.get(key).map(|d| ChatDecoration {
        translation_key: dpj_str(d, "translation_key"),
        parameters: dyn_jstr_list(d, "parameters"),
    })
}

pub fn dyn_chat_type(body: &str, j: &J) -> DatapackChatType {
    DatapackChatType {
        raw: body.to_owned(),
        chat: dyn_decoration(j, "chat"),
        narration: dyn_decoration(j, "narration"),
    }
}

pub fn dyn_wolf_variant(body: &str, j: &J) -> DatapackWolfVariant {
    DatapackWolfVariant {
        raw: body.to_owned(),
        wild_texture: dpj_str(j, "wild_texture"),
        tame_texture: dpj_str(j, "tame_texture"),
        angry_texture: dpj_str(j, "angry_texture"),
        biomes: dyn_jstr_list(j, "biomes"),
    }
}

pub fn dyn_painting_variant(body: &str, j: &J) -> DatapackPaintingVariant {
    DatapackPaintingVariant {
        raw: body.to_owned(),
        asset_id: dpj_str(j, "asset_id"),
        width: dpj_i64(j, "width"),
        height: dpj_i64(j, "height"),
    }
}

pub fn dyn_banner_pattern(body: &str, j: &J) -> DatapackBannerPattern {
    DatapackBannerPattern {
        raw: body.to_owned(),
        asset_id: dpj_str(j, "asset_id"),
        translation_key: dpj_str(j, "translation_key"),
    }
}

pub fn dyn_jukebox_song(body: &str, j: &J) -> DatapackJukeboxSong {
    DatapackJukeboxSong {
        raw: body.to_owned(),
        sound_event: dpj_str(j, "sound_event"),
        description: dyn_jtext(j, "description"),
        length_in_seconds: dpj_f64(j, "length_in_seconds"),
        comparator_output: dpj_i64(j, "comparator_output"),
    }
}

/// Codec floor for `jukebox_song`: `sound_event` is required and may be a
/// bare id or an inline sound-event object (only the string form lands in
/// the typed field), `length_in_seconds` must be positive, and
/// `comparator_output` is the codec's 0–15 redstone range.
pub fn dyn_jukebox_song_usable(entry: &DatapackJukeboxSong, j: &J) -> bool {
    let sound_ok = match j.get("sound_event") {
        Some(J::Str(_)) => !entry.sound_event.is_empty(),
        Some(J::Obj(_)) => true,
        _ => false,
    };
    sound_ok
        && entry.length_in_seconds.is_finite()
        && entry.length_in_seconds > 0.0
        && (0..=15).contains(&entry.comparator_output)
}

pub fn dyn_trim_material(body: &str, j: &J) -> DatapackTrimMaterial {
    DatapackTrimMaterial {
        raw: body.to_owned(),
        asset_name: dpj_str(j, "asset_name"),
        ingredient: dpj_str(j, "ingredient"),
    }
}

pub fn dyn_trim_pattern(body: &str, j: &J) -> DatapackTrimPattern {
    DatapackTrimPattern {
        raw: body.to_owned(),
        asset_id: dpj_str(j, "asset_id"),
        template_item: dpj_str(j, "template_item"),
        // `decal` has no consumer yet and a missing one is visually inert, so an
        // absent key reads as `false` instead of dropping the entry.
        decal: dpj_i64(j, "decal") != 0,
    }
}

pub fn dyn_instrument(body: &str, j: &J) -> DatapackInstrument {
    // `Holder<SoundEvent>` decodes either as a bare id or as `{sound_id, range}`;
    // both name the same event, so the object form is reduced to its id.
    let sound_event = match j.get("sound_event") {
        Some(event) if matches!(event, J::Obj(_)) => dpj_str(event, "sound_id"),
        _ => dpj_str(j, "sound_event"),
    };
    DatapackInstrument {
        raw: body.to_owned(),
        sound_event,
        use_duration: dpj_f64(j, "use_duration"),
        range: dpj_f64(j, "range"),
    }
}


pub fn worldgen_pack_dir_entries(pack: &std::path::Path, overlays: &[String]) -> Vec<(String, String)> {
    let mut roots = vec![pack.join("data")];
    for overlay in overlays {
        if !overlay.is_empty() && !overlay.contains("..") {
            roots.push(pack.join(overlay).join("data"));
        }
    }
    let mut files = Vec::new();
    while let Some(dir) = roots.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                roots.push(path);
            } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "json") {
                files.push(path);
            }
        }
    }
    files.sort_unstable();
    files
        .into_iter()
        .filter_map(|file| {
            let rel = file.strip_prefix(pack).ok()?.to_str()?.replace('\\', "/");
            let body = std::fs::read_to_string(&file).ok()?;
            Some((rel, body))
        })
        .collect()
}

pub fn worldgen_pack_zip_entries(path: &std::path::Path) -> Vec<(String, String)> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(ZIP_MAX_BYTES as u64 + 1).read_to_end(&mut bytes))
        .ok()
        .filter(|&len| len <= ZIP_MAX_BYTES)
        .and_then(|_| zip_datapack_entries(&bytes))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(path, body)| {
            let body = std::str::from_utf8(&body).ok()?.to_owned();
            Some((path, body))
        })
        .collect()
}
