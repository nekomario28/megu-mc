// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure vanilla POI (`poi/r.<rx>.<rz>.mca`) chunk NBT codec over `megu_core::nbt`.
//! Region I/O and live village registration stay in the server crate.

use super::nbt::{
    codec_nbt_i32, codec_nbt_list, codec_nbt_obj, codec_nbt_s, codec_nbt_str_of,
    CodecNbt,
};

#[derive(Clone, Debug, PartialEq)]
pub struct AnvilPoiRecord {
    pub pos: (i32, i32, i32),
    /// The `type` resource location, kept verbatim: a modded POI type has no
    /// entry in this build's registry and must round-trip unchanged.
    pub poi_type: String,
    /// `free_tickets`: the tickets nobody holds. Vanilla defaults a missing
    /// field to 0, so a record without it decodes as fully claimed.
    pub free_tickets: i32,
    /// `Records` keys this codec does not model, written back beside the rest.
    pub extra: Vec<(String, CodecNbt)>,
}

/// One `Sections["<sectionY>"]` entry: vanilla's `PoiSection`.
#[derive(Clone, Debug, PartialEq)]
pub struct AnvilPoiSection {
    /// `Valid`: whether this section holds the complete POI set for its chunk.
    pub valid: bool,
    pub records: Vec<AnvilPoiRecord>,
    /// The section tag as it read when any field of it did not decode. A
    /// partially decoded section would re-encode as the surviving subset —
    /// silently dropping records — so it is written back verbatim instead and
    /// never offered to the village registry.
    pub raw: Option<CodecNbt>,
}

/// One `poi` region chunk slot.
#[derive(Clone, Debug, PartialEq)]
pub struct AnvilPoiChunk {
    pub data_version: i32,
    /// `Sections`, keyed exactly as the file keys it (`"<sectionY>"`, or a key
    /// that does not parse as an integer, preserved as written).
    pub sections: std::collections::BTreeMap<String, AnvilPoiSection>,
    /// Root keys beyond `DataVersion`/`Sections`, preserved verbatim.
    pub extra: Vec<(String, CodecNbt)>,
    /// Whether any part of the slot failed to decode. A degraded slot is copied
    /// through on the next save instead of being rewritten from a partial read.
    pub degraded: bool,
}

impl AnvilPoiChunk {
    /// Every `(sectionY, record)` the village registry should be given.
    pub fn records(&self) -> Vec<(i32, AnvilPoiRecord)> {
        let mut out = Vec::new();
        for (key, section) in &self.sections {
            let Some(section_y) = key.parse::<i32>().ok() else {
                continue;
            };
            for record in &section.records {
                out.push((section_y, record.clone()));
            }
        }
        out
    }

    /// `Sections` entries whose key is not a section index. Vanilla parses the
    /// key with `Integer.toString(y)` in reverse (`Integer.parseInt`), so a
    /// non-numeric key is a section no chunk section owns; it stays verbatim.
    pub fn unparsed_section_keys(&self) -> Vec<&str> {
        self.sections
            .keys()
            .filter(|key| key.parse::<i32>().is_err())
            .map(String::as_str)
            .collect()
    }
}

/// `BlockPos.CODEC`: an int stream, which `NbtOps` writes as an `IntArray` and
/// accepts from a `ByteArray`/`LongArray` too (its int-stream cast). Extra
/// entries past the third are ignored, as the codec's consumer only reads x/y/z.
pub fn anvil_poi_pos_core(tag: &CodecNbt) -> Option<(i32, i32, i32)> {
    match tag {
        CodecNbt::IntArray(values) if values.len() >= 3 => {
            Some((values[0], values[1], values[2]))
        }
        CodecNbt::ByteArray(values) if values.len() >= 3 => Some((
            i32::from(values[0]),
            i32::from(values[1]),
            i32::from(values[2]),
        )),
        CodecNbt::LongArray(values) if values.len() >= 3 => {
            let at = |index: usize| i32::try_from(values[index]).ok();
            Some((at(0)?, at(1)?, at(2)?))
        }
        _ => None,
    }
}

/// Decode one `PoiRecord` compound. `Ok` keeps the keys this codec does not
/// model so a re-encode is lossless for them.
pub fn anvil_poi_record_from_nbt_core(tag: &CodecNbt) -> Result<AnvilPoiRecord, String> {
    let CodecNbt::Compound(fields) = tag else {
        return Err("record is not a compound".to_owned());
    };
    let pos = tag
        .get("pos")
        .and_then(anvil_poi_pos_core)
        .ok_or_else(|| "record carries no usable `pos` int array".to_owned())?;
    let poi_type = tag
        .get("type")
        .and_then(codec_nbt_str_of)
        .ok_or_else(|| "record carries no `type` string".to_owned())?;
    // `PoiRecord.CODEC` defaults a missing `free_tickets` to 0.
    let free_tickets = match tag.get("free_tickets") {
        Some(CodecNbt::Int(value)) => *value,
        Some(other) => return Err(format!("`free_tickets` is not an Int: {other:?}")),
        None => 0,
    };
    let mut extra = Vec::new();
    for (key, value) in fields {
        let key = key.to_utf8().unwrap_or_default();
        if matches!(key.as_str(), "pos" | "type" | "free_tickets") {
            continue;
        }
        extra.push((key, value.clone()));
    }
    Ok(AnvilPoiRecord {
        pos,
        poi_type,
        free_tickets,
        extra,
    })
}

/// Decode one `PoiSection` compound. Any unreadable field turns the whole
/// section into its verbatim tag: a section is one unit, and half of one is not
/// a section.
pub fn anvil_poi_section_from_nbt_core(tag: &CodecNbt) -> AnvilPoiSection {
    let torn = || AnvilPoiSection {
        valid: false,
        records: Vec::new(),
        raw: Some(tag.clone()),
    };
    let CodecNbt::Compound(_) = tag else {
        return torn();
    };
    // `lenientOptionalFieldOf("Valid", false)`: absent means invalid.
    let valid = match tag.get("Valid") {
        None => false,
        Some(CodecNbt::Byte(value)) => *value != 0,
        Some(CodecNbt::Int(value)) => *value != 0,
        Some(_) => return torn(),
    };
    let Some(records_tag) = tag.get("Records") else {
        // `Records` is a required `fieldOf`, so a section without it is not a
        // section vanilla could have written.
        return torn();
    };
    let CodecNbt::List(_, entries) = records_tag else {
        return torn();
    };
    let mut records = Vec::with_capacity(entries.len());
    for entry in entries {
        match anvil_poi_record_from_nbt_core(entry) {
            Ok(record) => records.push(record),
            Err(_) => return torn(),
        }
    }
    AnvilPoiSection {
        valid,
        records,
        raw: None,
    }
}

/// Decode one `poi` chunk slot. Problems are collected rather than returned:
/// a world import keeps every record it can read and reports the rest, and the
/// `degraded` flag keeps a partially read slot from being rewritten.
pub fn anvil_poi_chunk_from_nbt_core(nbt: &CodecNbt, errors: &mut Vec<String>) -> AnvilPoiChunk {
    let mut chunk = AnvilPoiChunk {
        data_version: codec_nbt_i32(nbt, "DataVersion").unwrap_or(0),
        sections: std::collections::BTreeMap::new(),
        extra: Vec::new(),
        degraded: false,
    };
    if codec_nbt_i32(nbt, "DataVersion").is_none() {
        chunk.degraded = true;
        errors.push("poi chunk carries no `DataVersion` int".to_owned());
    }
    if let CodecNbt::Compound(root) = nbt {
        for (key, value) in root {
            let key = key.to_utf8().unwrap_or_default();
            if matches!(key.as_str(), "DataVersion" | "Sections") {
                continue;
            }
            chunk.extra.push((key, value.clone()));
        }
    }
    let Some(CodecNbt::Compound(fields)) = nbt.get("Sections") else {
        chunk.degraded = true;
        errors.push("poi chunk carries no `Sections` compound".to_owned());
        return chunk;
    };
    for (key, value) in fields {
        let key = key.to_utf8().unwrap_or_default();
        let section = anvil_poi_section_from_nbt_core(value);
        if section.raw.is_some() {
            chunk.degraded = true;
            errors.push(format!("poi section {key:?} did not decode; kept verbatim"));
        }
        chunk.sections.insert(key, section);
    }
    chunk
}

/// Encode one `PoiRecord`, the exact key set the codec writes.
pub fn anvil_poi_record_nbt_core(record: &AnvilPoiRecord) -> CodecNbt {
    let mut pairs: Vec<(&str, CodecNbt)> = vec![
        (
            "pos",
            CodecNbt::IntArray(vec![record.pos.0, record.pos.1, record.pos.2]),
        ),
        ("type", codec_nbt_s(&record.poi_type)),
        ("free_tickets", CodecNbt::Int(record.free_tickets)),
    ];
    for (key, value) in &record.extra {
        pairs.push((key.as_str(), value.clone()));
    }
    codec_nbt_obj(&pairs)
}

/// Encode one `PoiSection`: `{Valid: 1b, Records: [...]}` with any unmodeled
/// section keys beside them.
pub fn anvil_poi_section_nbt_core(section: &AnvilPoiSection) -> CodecNbt {
    if let Some(raw) = &section.raw {
        return raw.clone();
    }
    let records = section
        .records
        .iter()
        .map(anvil_poi_record_nbt_core)
        .collect::<Vec<_>>();
    codec_nbt_obj(&[
        ("Valid", CodecNbt::Byte(i8::from(section.valid))),
        ("Records", codec_nbt_list(records)),
    ])
}

/// Encode one `poi` chunk slot: `{DataVersion: Int, Sections: {...}}` plus any
/// root keys this codec does not model.
pub fn anvil_poi_chunk_nbt_core(chunk: &AnvilPoiChunk) -> CodecNbt {
    let sections = chunk
        .sections
        .iter()
        .map(|(key, section)| (key.as_str(), anvil_poi_section_nbt_core(section)))
        .collect::<Vec<_>>();
    let mut pairs: Vec<(&str, CodecNbt)> = vec![
        ("DataVersion", CodecNbt::Int(chunk.data_version)),
        ("Sections", codec_nbt_obj(&sections)),
    ];
    for (key, value) in &chunk.extra {
        pairs.push((key.as_str(), value.clone()));
    }
    codec_nbt_obj(&pairs)
}


use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

/// One village-registry POI record exported into a `poi` region file.
pub struct PoiExportRecord {
    pub pos: (i32, i32, i32),
    pub poi_type: String,
    pub free_tickets: i32,
}

/// One `poi` region directory import: diagnostics, read slots and decoded chunks.
pub struct PoiImportSummary {
    pub errors: Vec<String>,
    pub poi_files: usize,
    pub poi_chunks: Vec<(i32, i32)>,
    pub poi_records: usize,
    pub poi: Vec<(i32, i32, AnvilPoiChunk)>,
}

/// Import every `.mca` chunk of one vanilla `poi` directory through `read_region`.
pub fn anvil_import_poi_dir_core<F>(
    dir: &Path,
    mut read_region: F,
) -> Result<PoiImportSummary, String>
where
    F: FnMut(&Path) -> Result<(Vec<((i32, i32), CodecNbt)>, Vec<String>), String>,
{
    let mut summary = PoiImportSummary {
        errors: Vec::new(),
        poi_files: 0,
        poi_chunks: Vec::new(),
        poi_records: 0,
        poi: Vec::new(),
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(summary);
    };
    let mut files: Vec<std::path::PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "mca"))
        .collect();
    files.sort();
    for file in files {
        let (records, slot_errors) =
            read_region(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        summary.errors.extend(
            slot_errors
                .iter()
                .map(|e| format!("{}: {e}", file.display())),
        );
        summary.poi_files += 1;
        for (slot, nbt) in records {
            let mut errors = Vec::new();
            let chunk = anvil_poi_chunk_from_nbt_core(&nbt, &mut errors);
            for key in chunk.unparsed_section_keys() {
                errors.push(format!(
                    "poi section key {key:?} is not a section index; kept verbatim"
                ));
            }
            summary.errors.extend(
                errors
                    .into_iter()
                    .map(|e| format!("{} ({},{}): {e}", file.display(), slot.0, slot.1)),
            );
            summary.poi_chunks.push(slot);
            summary.poi_records += chunk
                .sections
                .values()
                .map(|section| section.records.len())
                .sum::<usize>();
            summary.poi.push((slot.0, slot.1, chunk));
        }
    }
    Ok(summary)
}

/// Merge the live POI export into `poi/r.<rx>.<rz>.mca` files and return
/// `(files_written, records_written, stored_keys)`.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn anvil_write_poi_regions_core<D, R, C, M>(
    out_dir: &Path,
    data_version: i32,
    timestamp: u32,
    export: Vec<(D, i32, i32, i32, Vec<PoiExportRecord>)>,
    known: Vec<(D, i32, i32)>,
    dim_dir: impl Fn(D) -> Option<String>,
    read_selected: &mut R,
    clears_disk_slot: &mut C,
    merge_region: &mut M,
) -> Result<(usize, usize, Vec<(D, i32, i32)>), String>
where
    D: Copy + Eq + Ord + std::hash::Hash,
    R: FnMut(&Path, &HashSet<(i32, i32)>) -> Result<(Option<Vec<u8>>, HashMap<(i32, i32), CodecNbt>), String>,
    C: FnMut(Option<&[u8]>, &HashSet<(i32, i32)>, &Path) -> Result<bool, String>,
    M: FnMut(
        &Path,
        &HashMap<(i32, i32), CodecNbt>,
        &HashSet<(i32, i32)>,
        u32,
        Option<&[u8]>,
    ) -> Result<(), String>,
{
    let mut by_region: BTreeMap<(D, i32, i32), BTreeMap<(i32, i32), BTreeMap<i32, Vec<AnvilPoiRecord>>>> =
        Default::default();
    let mut records = 0usize;
    for (dim, cx, cz, section_y, section) in export {
        if dim_dir(dim).is_none() || section.is_empty() {
            continue;
        }
        let mut entries = Vec::with_capacity(section.len());
        for record in section {
            if record.pos.0 >> 4 != cx || record.pos.2 >> 4 != cz {
                eprintln!(
                    "anvil: poi record ({}, {}, {}) is not in chunk ({cx}, _, {cz}); skipped",
                    record.pos.0, record.pos.1, record.pos.2
                );
                continue;
            }
            records += 1;
            entries.push(AnvilPoiRecord {
                pos: record.pos,
                poi_type: record.poi_type,
                free_tickets: record.free_tickets,
                extra: Vec::new(),
            });
        }
        if entries.is_empty() {
            continue;
        }
        by_region
            .entry((dim, cx.div_euclid(32), cz.div_euclid(32)))
            .or_default()
            .entry((cx, cz))
            .or_default()
            .insert(section_y, entries);
    }
    let mut known_by_region: BTreeMap<(D, i32, i32), HashSet<(i32, i32)>> = Default::default();
    for (dim, cx, cz) in known {
        if dim_dir(dim).is_none() {
            continue;
        }
        by_region
            .entry((dim, cx.div_euclid(32), cz.div_euclid(32)))
            .or_default();
        known_by_region
            .entry((dim, cx.div_euclid(32), cz.div_euclid(32)))
            .or_default()
            .insert((cx, cz));
    }
    let mut files = 0usize;
    let mut stored: HashSet<(D, i32, i32)> = HashSet::new();
    for ((dim, rx, rz), chunks) in by_region {
        let Some(rel) = dim_dir(dim) else {
            continue;
        };
        let dir = out_dir.join(rel);
        let path = dir.join(format!("r.{rx}.{rz}.mca"));
        let wanted: HashSet<(i32, i32)> = chunks.keys().copied().collect();
        let (existing, decoded) = read_selected(&path, &wanted)?;
        let mut updates: HashMap<(i32, i32), CodecNbt> = HashMap::new();
        let mut present: HashSet<(i32, i32)> = HashSet::new();
        for ((cx, cz), sections) in chunks {
            present.insert((cx, cz));
            stored.insert((dim, cx, cz));
            let mut chunk = decoded
                .get(&(cx, cz))
                .map(|nbt| anvil_poi_chunk_from_nbt_core(nbt, &mut Vec::new()))
                .unwrap_or(AnvilPoiChunk {
                    data_version,
                    sections: BTreeMap::new(),
                    extra: Vec::new(),
                    degraded: false,
                });
            if chunk.degraded {
                eprintln!(
                    "anvil: poi chunk ({}, {}) did not decode; leaving its slot untouched",
                    cx, cz
                );
                continue;
            }
            chunk.data_version = data_version;
            for (section_y, section_records) in sections {
                chunk.sections.insert(
                    section_y.to_string(),
                    AnvilPoiSection {
                        valid: true,
                        records: section_records,
                        raw: None,
                    },
                );
            }
            updates.insert((cx, cz), anvil_poi_chunk_nbt_core(&chunk));
        }
        let cleared: HashSet<(i32, i32)> = known_by_region
            .get(&(dim, rx, rz))
            .map(|known| known.difference(&present).copied().collect())
            .unwrap_or_default();
        if updates.is_empty()
            && !clears_disk_slot(existing.as_deref(), &cleared, &path)?
        {
            continue;
        }
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        merge_region(&path, &updates, &cleared, timestamp, existing.as_deref())?;
        files += 1;
    }
    Ok((files, records, stored.into_iter().collect()))
}
