// SPDX-License-Identifier: LGPL-3.0-or-later
//! Bounded, client-side mod translations, item icons, and dynamic registry IDs.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_ARCHIVES: usize = 256;
const MAX_LANG_BYTES: usize = 1024 * 1024;
const MAX_ICON_BYTES: usize = 16 * 1024 * 1024;
const MAX_INDEXED_ASSETS: usize = 65_535;

/// Play S2C custom-payload channel carrying the `MRS1` dynamic registry frame.
pub const CHANNEL_MOD_REGISTRY_SYNC: &str = megu_proto::mod_wire::MOD_REGISTRY_SYNC_CHANNEL;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModMetaReport {
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ModTranslationTable {
    locale: String,
    translated: BTreeMap<String, String>,
    english: BTreeMap<String, String>,
}

impl ModTranslationTable {
    pub fn load(game_dir: &Path, locale: &str, report: &mut ModMetaReport) -> Self {
        let locale = normalize_locale(locale);
        let mut table = Self {
            locale: locale.clone(),
            ..Self::default()
        };
        let jars = sorted_jars(game_dir, report);
        for jar in jars {
            let archive = match crate::zip_entries::ZipArchive::open(&jar) {
                Ok(archive) => archive,
                Err(error) => {
                    report.warnings.push(error);
                    continue;
                }
            };
            for name in archive
                .entry_names()
                .filter(|name| is_lang_path(name, &locale))
                .map(str::to_owned)
            {
                let bytes = match archive.read_entry(&name, MAX_LANG_BYTES) {
                    Ok(Some(bytes)) => bytes,
                    Ok(None) => continue,
                    Err(error) => {
                        report.warnings.push(format!("{}: {error}", jar.display()));
                        continue;
                    }
                };
                let parsed = match parse_flat_json(&bytes) {
                    Ok(parsed) => parsed,
                    Err(error) => {
                        report
                            .warnings
                            .push(format!("{}:{name}: {error}", jar.display()));
                        continue;
                    }
                };
                let target = if name.ends_with("/en_us.json") {
                    &mut table.english
                } else {
                    &mut table.translated
                };
                for (key, value) in parsed {
                    target.entry(key).or_insert(value);
                }
            }
        }
        table
    }

    pub fn translate_block(&self, namespaced_id: &str) -> String {
        self.translate("block", namespaced_id)
    }

    pub fn translate_item(&self, namespaced_id: &str) -> String {
        self.translate("item", namespaced_id)
    }

    fn translate(&self, kind: &str, id: &str) -> String {
        let key = format!("{kind}.{}", id.replace(':', "."));
        self.translated
            .get(&key)
            .or_else(|| self.english.get(&key))
            .cloned()
            .unwrap_or_else(|| humanize_id(id))
    }

    pub fn locale(&self) -> &str {
        &self.locale
    }
}

fn normalize_locale(locale: &str) -> String {
    locale.trim().replace('-', "_").to_ascii_lowercase()
}

fn is_lang_path(name: &str, locale: &str) -> bool {
    let parts: Vec<_> = name.split('/').collect();
    parts.len() == 4
        && parts[0] == "assets"
        && parts[1].len() <= 64
        && parts[1]
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
        && parts[2] == "lang"
        && (parts[3] == "en_us.json" || parts[3] == format!("{locale}.json"))
}

fn sorted_jars(game_dir: &Path, report: &mut ModMetaReport) -> Vec<PathBuf> {
    let dir = game_dir.join("mods");
    let mut jars = match fs::read_dir(&dir) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("jar")))
            .collect::<Vec<_>>(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => {
            report.warnings.push(format!("{}: {error}", dir.display()));
            Vec::new()
        }
    };
    jars.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    if jars.len() > MAX_ARCHIVES {
        report.warnings.push(format!(
            "mod archive count exceeds {MAX_ARCHIVES}; excess archives ignored"
        ));
        jars.truncate(MAX_ARCHIVES);
    }
    jars
}

fn humanize_id(id: &str) -> String {
    let tail = id.split_once(':').map_or(id, |(_, tail)| tail);
    let words = tail.replace(['_', '-'], " ");
    let mut out = String::new();
    let mut start = true;
    for ch in words.chars() {
        if ch.is_whitespace() {
            start = true;
            out.push(ch);
        } else if start {
            out.extend(ch.to_uppercase());
            start = false;
        } else {
            out.push(ch);
        }
    }
    out
}

#[derive(Clone, Debug, Default)]
pub struct ModItemIconIndex {
    icons: BTreeMap<String, (PathBuf, String)>,
}

impl ModItemIconIndex {
    pub fn load(game_dir: &Path, report: &mut ModMetaReport) -> Self {
        let mut index = Self::default();
        for jar in sorted_jars(game_dir, report) {
            let archive = match crate::zip_entries::ZipArchive::open(&jar) {
                Ok(a) => a,
                Err(e) => {
                    report.warnings.push(e);
                    continue;
                }
            };
            for entry in archive.entry_names() {
                if let Some(id) = icon_id(entry) {
                    if index.icons.len() >= MAX_INDEXED_ASSETS {
                        report
                            .warnings
                            .push("mod icon index entry budget exceeded".into());
                        return index;
                    }
                    index
                        .icons
                        .entry(id)
                        .or_insert_with(|| (jar.clone(), entry.to_owned()));
                }
            }
        }
        index
    }
    pub fn icon_bytes(&self, namespaced_id: &str) -> Result<Option<Vec<u8>>, String> {
        let Some((jar, entry)) = self.icons.get(namespaced_id) else {
            return Ok(None);
        };
        crate::zip_entries::ZipArchive::open(jar)?.read_entry(entry, MAX_ICON_BYTES)
    }
    pub fn len(&self) -> usize {
        self.icons.len()
    }
    pub fn is_empty(&self) -> bool {
        self.icons.is_empty()
    }
}

fn icon_id(path: &str) -> Option<String> {
    let parts: Vec<_> = path.split('/').collect();
    if parts.len() >= 5
        && parts[0] == "assets"
        && parts[2] == "textures"
        && parts[3] == "item"
        && parts.last()?.ends_with(".png")
    {
        let id = parts[4..].join("/");
        Some(format!("{}:{}", parts[1], id.trim_end_matches(".png")))
    } else {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModBlockState {
    pub name: String,
    pub properties: BTreeMap<String, String>,
    /// Packed `(luminance << 4) | opacity` lighting facts carried by MRS1 v2/v3,
    /// or derived through the server-compatible generic rules for MRS1 v1.
    pub facts_byte: u8,
    /// Structured visual/occlusion/tint metadata carried by MRS1 v3 (or derived
    /// losslessly from legacy v1/v2 frames).
    pub visual_facts: megu_proto::mod_wire::Mrs1VisualFacts,
}

pub fn derive_block_facts_byte(block_id: &str, properties: &BTreeMap<String, String>) -> u8 {
    let properties: Vec<_> = properties
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    megu_proto::mod_wire::derive_mrs1_facts_byte(block_id, &properties)
}

#[derive(Clone, Debug, Default)]
pub struct ClientModRegistry {
    pub base_block_state_id: u32,
    pub base_item_id: u32,
    blocks: BTreeMap<u32, ModBlockState>,
    items: BTreeMap<u32, String>,
}

impl ClientModRegistry {
    /// Decode MRS1 through the canonical shared wire codec:
    /// magic (`MRS1`), version `u16` (1 or 2), `base_block_state_id` (`u32`),
    /// `base_item_id` (`u32`), block count (`u32`), then each block as monotonic
    /// `state_id` (`u32`), UTF-8 `block_id`, `u16` property count and UTF-8
    /// key/value pairs. Version 2 appends one lighting-facts byte per block
    /// state; version 1 derives the same byte client-side. Item count (`u32`)
    /// is followed by monotonic `item_id` (`u32`) and UTF-8 item name, then a
    /// trailing IEEE CRC32 (`u32`, big-endian). All integers are big-endian and
    /// strings use `u16` byte lengths.
    pub fn decode_mrs1_frame(frame: &[u8]) -> Result<Self, String> {
        let decoded = megu_proto::mod_wire::decode_mrs1_frame(frame)?;
        let megu_proto::mod_wire::DecodedMrs1Registry {
            base_block_state_id,
            base_item_id,
            block_states: entries,
            facts_bytes,
            visual_facts,
            items,
            ..
        } = decoded;
        let blocks = entries
            .into_iter()
            .zip(facts_bytes)
            .zip(visual_facts)
            .map(|((entry, facts_byte), visual_facts)| {
                (
                    entry.state_id,
                    ModBlockState {
                        name: entry.block_id,
                        properties: entry.properties.into_iter().collect(),
                        facts_byte,
                        visual_facts,
                    },
                )
            })
            .collect();
        Ok(Self {
            base_block_state_id,
            base_item_id,
            blocks,
            items,
        })
    }
    pub fn block_state_name(&self, id: u32) -> Option<&str> {
        self.blocks.get(&id).map(|b| b.name.as_str())
    }
    pub fn block_state(&self, id: u32) -> Option<&ModBlockState> {
        self.blocks.get(&id)
    }
    /// Iterate every decoded sparse block-state row in ascending global state-id
    /// order. The rows are already fully sparse: callers must consume this
    /// iterator directly rather than probing a dense span derived from
    /// `base_block_state_id`, since one MRS1 frame may contain both the Create
    /// band (`26_684..`) and the generic mod band (`1_000_000..`).
    pub fn block_states(&self) -> impl Iterator<Item = (u32, &ModBlockState)> {
        self.blocks.iter().map(|(&id, state)| (id, state))
    }
    pub fn item_name(&self, id: u32) -> Option<&str> {
        self.items.get(&id).map(String::as_str)
    }
}

pub fn decode_mrs1_frame(frame: &[u8]) -> Result<ClientModRegistry, String> {
    ClientModRegistry::decode_mrs1_frame(frame)
}

fn parse_flat_json(bytes: &[u8]) -> Result<BTreeMap<String, String>, &'static str> {
    let s = std::str::from_utf8(bytes).map_err(|_| "invalid UTF-8")?;
    let value = megu_core::json::parse_json(s).map_err(|_| "invalid JSON syntax")?;
    let megu_core::json::JsonValue::Object(entries) = value else {
        return Err("invalid JSON syntax");
    };
    let mut map = BTreeMap::new();
    for (key, value) in entries {
        let megu_core::json::JsonValue::String(value) = value else {
            return Err("invalid JSON syntax");
        };
        if key.is_empty() || value.is_empty() || map.insert(key, value).is_some() {
            return Err("invalid or duplicate translation");
        };
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    fn temporary_game_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "megu-mod-meta-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(dir.join("mods")).expect("create temp mod dir");
        dir
    }

    fn write_jar(path: &Path, entries: &[(&str, &[u8])]) {
        let mut file = fs::File::create(path).expect("create jar");
        let mut central = Vec::new();
        for (name, data) in entries {
            let offset = file.stream_position().expect("position") as u32;
            let name_bytes = name.as_bytes();
            let crc = megu_core::hash::crc32_ieee(data);
            let mut local = Vec::new();
            local.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            local.extend_from_slice(&20u16.to_le_bytes());
            local.extend_from_slice(&0u16.to_le_bytes());
            local.extend_from_slice(&0u16.to_le_bytes());
            local.extend_from_slice(&[0; 4]);
            local.extend_from_slice(&crc.to_le_bytes());
            local.extend_from_slice(&(data.len() as u32).to_le_bytes());
            local.extend_from_slice(&(data.len() as u32).to_le_bytes());
            local.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            local.extend_from_slice(&0u16.to_le_bytes());
            local.extend_from_slice(name_bytes);
            local.extend_from_slice(data);
            file.write_all(&local).expect("write entry");
            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&[0; 4]);
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }
        let cd_offset = file.stream_position().expect("position") as u32;
        file.write_all(&central).expect("write directory");
        let cd_size = central.len() as u32;
        let count = entries.len() as u16;
        let mut end = Vec::new();
        end.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        end.extend_from_slice(&0u16.to_le_bytes());
        end.extend_from_slice(&0u16.to_le_bytes());
        end.extend_from_slice(&count.to_le_bytes());
        end.extend_from_slice(&count.to_le_bytes());
        end.extend_from_slice(&cd_size.to_le_bytes());
        end.extend_from_slice(&cd_offset.to_le_bytes());
        end.extend_from_slice(&0u16.to_le_bytes());
        file.write_all(&end).expect("write end record");
    }

    #[test]
    fn loads_locale_english_fallback_icons_and_skips_bad_sibling() {
        let dir = temporary_game_dir();
        write_jar(&dir.join("mods/01-create.jar"), &[
            ("assets/create/lang/ja_jp.json", r#"{"block.create.water_wheel":"水車","item.create.wrench":"レンチ"}"#.as_bytes()),
            ("assets/create/lang/en_us.json", br#"{"block.create.water_wheel":"Water Wheel","item.create.wrench":"Wrench","item.create.goggles":"Goggles"}"#),
            ("assets/create/textures/item/wrench.png", b"png-bytes"),
            ("../assets/create/lang/ja_jp.json", br#"{"item.create.bad":"Bad"}"#),
        ]);
        fs::write(dir.join("mods/02-broken.jar"), b"not a zip").expect("write broken sibling");
        let mut report = ModMetaReport::default();
        let translations = ModTranslationTable::load(&dir, "ja-JP", &mut report);
        assert_eq!(translations.translate_block("create:water_wheel"), "水車");
        assert_eq!(translations.translate_item("create:goggles"), "Goggles");
        assert_eq!(
            translations.translate_item("create:brass_ingot"),
            "Brass Ingot"
        );
        let icons = ModItemIconIndex::load(&dir, &mut report);
        assert_eq!(
            icons.icon_bytes("create:wrench").expect("icon read"),
            Some(b"png-bytes".to_vec())
        );
        assert!(!report.warnings.is_empty());
        fs::remove_dir_all(dir).expect("remove temp dir");
    }

    #[test]
    fn decodes_mrs1_and_rejects_bad_frames() {
        let mut frame = b"MRS1".to_vec();
        frame.extend_from_slice(&1u16.to_be_bytes());
        frame.extend_from_slice(&40u32.to_be_bytes());
        frame.extend_from_slice(&70u32.to_be_bytes());
        frame.extend_from_slice(&1u32.to_be_bytes());
        frame.extend_from_slice(&40u32.to_be_bytes());
        let block_name = "create:wheel";
        frame.extend_from_slice(&(block_name.len() as u16).to_be_bytes());
        frame.extend_from_slice(block_name.as_bytes());
        frame.extend_from_slice(&1u16.to_be_bytes());
        for s in ["axis", "y"] {
            frame.extend_from_slice(&(s.len() as u16).to_be_bytes());
            frame.extend_from_slice(s.as_bytes());
        }
        frame.extend_from_slice(&1u32.to_be_bytes());
        frame.extend_from_slice(&70u32.to_be_bytes());
        let item = "create:wrench";
        frame.extend_from_slice(&(item.len() as u16).to_be_bytes());
        frame.extend_from_slice(item.as_bytes());
        let crc = megu_core::hash::crc32_ieee(&frame);
        frame.extend_from_slice(&crc.to_be_bytes());
        let registry = decode_mrs1_frame(&frame).expect("valid frame");
        assert_eq!(registry.block_state_name(40), Some("create:wheel"));
        assert_eq!(
            registry
                .block_state(40)
                .and_then(|b| b.properties.get("axis"))
                .map(String::as_str),
            Some("y")
        );
        assert_eq!(registry.item_name(70), Some("create:wrench"));
        assert_eq!(registry.block_state(40).map(|b| b.facts_byte), Some(0x00));
        for bad in [&b"NOPE"[..], &frame[..frame.len() - 1]] {
            assert!(decode_mrs1_frame(bad).is_err());
        }
        let mut wrong_version = frame[..frame.len() - 4].to_vec();
        wrong_version[4] = 0;
        wrong_version[5] = 3;
        let bad_ver_crc = megu_core::hash::crc32_ieee(&wrong_version);
        wrong_version.extend_from_slice(&bad_ver_crc.to_be_bytes());
        assert!(decode_mrs1_frame(&wrong_version).is_err());
        // Corrupt CRC must fail closed.
        let mut bad_crc = frame;
        let last = bad_crc.len() - 1;
        bad_crc[last] ^= 0xFF;
        assert!(decode_mrs1_frame(&bad_crc).is_err());
    }

    #[test]
    fn decodes_mrs1_v2_lighting_facts_without_dropping_entries() {
        let mut frame = b"MRS1".to_vec();
        frame.extend_from_slice(&2u16.to_be_bytes());
        frame.extend_from_slice(&40u32.to_be_bytes());
        frame.extend_from_slice(&70u32.to_be_bytes());
        frame.extend_from_slice(&2u32.to_be_bytes());

        frame.extend_from_slice(&40u32.to_be_bytes());
        let block = "create:arc_lamp";
        frame.extend_from_slice(&(block.len() as u16).to_be_bytes());
        frame.extend_from_slice(block.as_bytes());
        frame.extend_from_slice(&1u16.to_be_bytes());
        for s in ["lit", "true"] {
            frame.extend_from_slice(&(s.len() as u16).to_be_bytes());
            frame.extend_from_slice(s.as_bytes());
        }
        frame.push(0xff);

        frame.extend_from_slice(&41u32.to_be_bytes());
        let block = "create:framed_glass";
        frame.extend_from_slice(&(block.len() as u16).to_be_bytes());
        frame.extend_from_slice(block.as_bytes());
        frame.extend_from_slice(&0u16.to_be_bytes());
        frame.push(0x00);

        frame.extend_from_slice(&1u32.to_be_bytes());
        frame.extend_from_slice(&70u32.to_be_bytes());
        let item = "create:wrench";
        frame.extend_from_slice(&(item.len() as u16).to_be_bytes());
        frame.extend_from_slice(item.as_bytes());
        let crc = megu_core::hash::crc32_ieee(&frame);
        frame.extend_from_slice(&crc.to_be_bytes());

        let registry = decode_mrs1_frame(&frame).expect("valid v2 frame");
        assert_eq!(registry.block_state_name(40), Some("create:arc_lamp"));
        assert_eq!(registry.block_state_name(41), Some("create:framed_glass"));
        assert_eq!(registry.item_name(70), Some("create:wrench"));
        assert_eq!(registry.block_state(40).map(|b| b.facts_byte), Some(0xff));
        assert_eq!(registry.block_state(41).map(|b| b.facts_byte), Some(0x00));
    }
}
