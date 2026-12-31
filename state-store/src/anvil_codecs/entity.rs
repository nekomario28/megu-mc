// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure entity-region (`entities/r.<rx>.<rz>.mca`) chunk payload codec and
//! region-merge orchestration over `megu_core::nbt`. Live mob projection stays
//! in the server crate via callbacks.

use super::nbt::{
    anvil_entity_chunk_core, anvil_entity_chunk_position_core, codec_nbt_list, codec_nbt_obj,
    CodecNbt,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

/// One decoded entity record alongside its verbatim source compound.
pub struct EntityImportEntry<E> {
    pub slot: (i32, i32),
    pub decoded: E,
    pub raw: CodecNbt,
}

/// One `entities/` directory import summary.
pub struct EntityImportSummary<E> {
    pub errors: Vec<String>,
    pub entity_chunks: Vec<(i32, i32)>,
    pub entities: Vec<EntityImportEntry<E>>,
}

/// Import every `.mca` chunk of one vanilla `entities` region directory.
pub fn anvil_import_entity_dir_core<E, F, G>(
    dir: &Path,
    mut read_region: F,
    mut decode: G,
) -> Result<EntityImportSummary<E>, String>
where
    F: FnMut(&Path) -> Result<(Vec<((i32, i32), CodecNbt)>, Vec<String>), String>,
    G: FnMut(&CodecNbt) -> Result<E, String>,
{
    let mut summary = EntityImportSummary {
        errors: Vec::new(),
        entity_chunks: Vec::new(),
        entities: Vec::new(),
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
        for (slot, nbt) in records {
            summary.entity_chunks.push(slot);
            match anvil_entity_chunk_position_core(&nbt) {
                Some(pos) if pos == slot => {}
                Some(pos) => summary.errors.push(format!(
                    "{} ({},{}): entity chunk is in the wrong location: slot holds ({},{}), Position says ({},{})",
                    file.display(),
                    slot.0,
                    slot.1,
                    slot.0,
                    slot.1,
                    pos.0,
                    pos.1
                )),
                None => summary.errors.push(format!(
                    "{} ({},{}): entity chunk carries no usable Position int array",
                    file.display(),
                    slot.0,
                    slot.1
                )),
            }
            let Some(CodecNbt::List(_, entities)) = nbt.get("Entities") else {
                continue;
            };
            for entity in entities {
                match decode(entity) {
                    Ok(decoded) => summary.entities.push(EntityImportEntry {
                        slot,
                        decoded,
                        raw: entity.clone(),
                    }),
                    Err(e) => summary.errors.push(format!(
                        "{} ({},{}): entity NBT did not decode: {e}",
                        file.display(),
                        slot.0,
                        slot.1
                    )),
                }
            }
        }
    }
    Ok(summary)
}

/// Merge exported entity records into `entities/r.<rx>.<rz>.mca` files.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn anvil_write_entity_regions_core<D, R, C, M>(
    out_dir: &Path,
    data_version: i32,
    timestamp: u32,
    exported: Vec<(D, CodecNbt)>,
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
    let mut by_region: BTreeMap<(D, i32, i32), BTreeMap<(i32, i32), Vec<CodecNbt>>> =
        Default::default();
    for (dim, tag) in exported {
        if dim_dir(dim).is_none() {
            continue;
        }
        let Some((cx, cz)) = anvil_entity_chunk_core(&tag) else {
            continue;
        };
        by_region
            .entry((dim, cx.div_euclid(32), cz.div_euclid(32)))
            .or_default()
            .entry((cx, cz))
            .or_default()
            .push(tag);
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
    let mut records = 0usize;
    let mut stored: HashSet<(D, i32, i32)> = HashSet::new();
    for ((dim, rx, rz), chunks) in by_region {
        let Some(rel) = dim_dir(dim) else {
            continue;
        };
        let dir = out_dir.join(rel);
        let mut updates: HashMap<(i32, i32), CodecNbt> = HashMap::new();
        let mut present: HashSet<(i32, i32)> = HashSet::new();
        for ((cx, cz), entities) in chunks {
            present.insert((cx, cz));
            records += entities.len();
            stored.insert((dim, cx, cz));
            updates.insert(
                (cx, cz),
                codec_nbt_obj(&[
                    ("DataVersion", CodecNbt::Int(data_version)),
                    ("Entities", codec_nbt_list(entities)),
                    ("Position", CodecNbt::IntArray(vec![cx, cz])),
                ]),
            );
        }
        let cleared: HashSet<(i32, i32)> = known_by_region
            .get(&(dim, rx, rz))
            .map(|known| known.difference(&present).copied().collect())
            .unwrap_or_default();
        let path = dir.join(format!("r.{rx}.{rz}.mca"));
        let (existing, _on_disk) = read_selected(&path, &HashSet::new())?;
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
