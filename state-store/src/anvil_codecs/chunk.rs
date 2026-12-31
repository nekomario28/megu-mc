// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure chunk-section palette/biome/heightmap codecs over `megu_core::nbt`.
//! Block-registry lookups stay in the server crate via callbacks.

use super::nbt::{
    anvil_bits_for, anvil_pack_longs, anvil_unpack_longs, codec_nbt_i8,
    codec_nbt_list, codec_nbt_obj, codec_nbt_s, codec_nbt_str_of, CodecNbt,
};
use std::collections::HashMap;


/// One 16x16x16 section decoded to this registry's state ids. `biomes` keeps the
/// canonical names (import does not apply them; `anvil_remember_chunk` files them
/// in `codec_nbt_section_biomes` and an export re-emits them for the same section).
/// `tombstones` maps a cell index whose palette entry the block registry could
/// not resolve (a mod block like `mekanism:metallurgic_infuser`) to that entry's
/// verbatim compound — decoding mapped the cell to air, but the original
/// `{Name, Properties}` is kept so a re-encode restores it instead of erasing
/// the block.
#[derive(Clone, Debug, PartialEq)]
pub struct AnvilSection {
    pub y: i8,
    pub blocks: Box<[u32; 4096]>,
    /// Cell index -> original palette-entry compound for cells the registry
    /// does not know. Empty for sections whose palette fully resolved.
    pub tombstones: HashMap<u16, CodecNbt>,
    pub biomes: Option<Box<[String; 64]>>,
    pub block_light: Option<Box<[u8; 2048]>>,
    pub sky_light: Option<Box<[u8; 2048]>>,
}

pub fn anvil_light(sec: &CodecNbt, key: &str) -> Option<Box<[u8; 2048]>> {
    match sec.get(key) {
        Some(CodecNbt::ByteArray(v)) if v.len() == 2048 => {
            let mut light = Box::new([0u8; 2048]);
            light.copy_from_slice(v);
            Some(light)
        }
        _ => None,
    }
}

/// One section entry -> `Some(section)`, or `None` when the entry carries no
/// section index (`Y` — or the lowercase `y` spelling some 1.21.2+ toolchains
/// emit) and so cannot be placed. An unplaceable entry is dropped and counted,
/// not a chunk-wide decode failure; the fields below stay optional exactly as
/// they are on the wire (`block_states`, `biomes`, both light arrays), and any
/// real structural error inside them still fails the chunk.
pub fn codec_nbt_section_from_nbt<F>(
    sec: &CodecNbt,
    state_id: &mut F,
    unknown: &mut usize,
) -> Result<Option<AnvilSection>, String>
where
    F: FnMut(&CodecNbt) -> Option<u32>,
{
    let Some(y) = codec_nbt_i8(sec, "Y").or_else(|| codec_nbt_i8(sec, "y")) else {
        return Ok(None);
    };
    let mut blocks = Box::new([0u32; 4096]);
    let mut tombstones: HashMap<u16, CodecNbt> = HashMap::new();
    if let Some(bs) = sec.get("block_states") {
        let palette_tag = bs
            .get("palette")
            .and_then(CodecNbt::list)
            .ok_or("block_states palette missing")?;
        let mut palette = Vec::with_capacity(palette_tag.len());
        // Palette positions whose entry resolved to no known state: those
        // decode as air but keep their original compound so a re-encode can
        // restore them instead of writing air over a mod block.
        let mut unresolved: HashMap<usize, CodecNbt> = HashMap::new();
        for (pi, entry) in palette_tag.iter().enumerate() {
            match state_id(entry) {
                Some(st) => palette.push(st),
                None => {
                    *unknown += 1;
                    palette.push(0);
                    unresolved.insert(pi, entry.clone());
                }
            }
        }
        match bs.get("data") {
            Some(CodecNbt::LongArray(data)) => {
                let bits = anvil_bits_for(palette.len(), 4);
                for (i, p) in anvil_unpack_longs(data, bits, 4096)?.iter().enumerate() {
                    let pi = *p as usize;
                    blocks[i] = *palette
                        .get(pi)
                        .ok_or("block_states palette index out of range")?;
                    if let Some(entry) = unresolved.get(&pi) {
                        tombstones.insert(i as u16, entry.clone());
                    }
                }
            }
            Some(_) => return Err("block_states data is not a long array".to_string()),
            None => {
                if palette.len() != 1 {
                    return Err("block_states data missing".to_string());
                }
                blocks.fill(palette[0]);
                if let Some(entry) = unresolved.get(&0) {
                    for i in 0..4096u16 {
                        tombstones.insert(i, entry.clone());
                    }
                }
            }
        }
    }
    let mut biomes = None;
    if let Some(bi) = sec.get("biomes") {
        let palette_tag = bi
            .get("palette")
            .and_then(CodecNbt::list)
            .ok_or("biomes palette missing")?;
        let mut names = Vec::with_capacity(palette_tag.len());
        for entry in palette_tag {
            names.push(codec_nbt_str_of(entry).ok_or("biome palette entry is not a string")?);
        }
        let mut cells = Box::new(std::array::from_fn::<String, 64, _>(|_| String::new()));
        match bi.get("data") {
            Some(CodecNbt::LongArray(data)) => {
                let bits = anvil_bits_for(names.len(), 1);
                for (i, p) in anvil_unpack_longs(data, bits, 64)?.iter().enumerate() {
                    cells[i] = names
                        .get(*p as usize)
                        .ok_or("biomes palette index out of range")?
                        .clone();
                }
            }
            Some(_) => return Err("biomes data is not a long array".to_string()),
            None => {
                if names.len() != 1 {
                    return Err("biomes data missing".to_string());
                }
                cells.fill(names[0].clone());
            }
        }
        biomes = Some(cells);
    }
    Ok(Some(AnvilSection {
        y,
        blocks,
        tombstones,
        biomes,
        block_light: anvil_light(sec, "BlockLight"),
        sky_light: anvil_light(sec, "SkyLight"),
    }))
}

// Decode one chunk record's root compound. `fallback` supplies the position
// when the (optional) `xPos`/`zPos` fields are absent.

/// plus one palette index per cell. Biome cells are data — the live world never
/// edits them (`anvil_chunk_edits` applies blocks only), so a section an import
/// decoded still holds exactly the source's cells when that chunk saves. The
/// palette form costs one name plus 64 bytes for the common single-biome
/// section, instead of 64 owned strings per section for every imported chunk.
#[derive(Clone, Debug, PartialEq)]
pub struct AnvilSectionBiomes {
    pub palette: Vec<String>,
    pub cells: [u8; 64],
}

impl AnvilSectionBiomes {
    /// A decoded section's 64 cell names as a palette. `None` when the section
    /// carries a name the encoder could not place — an empty string, which
    /// vanilla never writes, so the section falls back to the generator answer
    /// instead of inheriting a broken palette.
    pub fn from_names(names: &[String; 64]) -> Option<AnvilSectionBiomes> {
        if names.iter().any(|name| name.is_empty()) {
            return None;
        }
        let mut palette: Vec<String> = Vec::new();
        let mut cells = [0u8; 64];
        for (cell, name) in names.iter().enumerate() {
            cells[cell] = match palette.iter().position(|kept| kept == name) {
                Some(index) => index as u8,
                None => {
                    palette.push(name.clone());
                    (palette.len() - 1) as u8
                }
            };
        }
        Some(AnvilSectionBiomes { palette, cells })
    }

    /// The section's 64 cell names, the shape `codec_nbt_section_to_nbt` writes.
    pub fn to_names(&self) -> Box<[String; 64]> {
        Box::new(std::array::from_fn(|cell| {
            self.palette[self.cells[cell] as usize].clone()
        }))
    }
}

/// Bound on the sections one chunk's source biomes are retained for: vanilla's
/// tallest dimension has 24, and a 1.21.1 section list is otherwise bounded only
/// by the chunk NBT budget, so the cap only trims hostile input.
pub const ANVIL_SOURCE_SECTIONS_PER_CHUNK: usize = 64;

// The imported biome overlay: `(dim, cx, cz)` -> section `Y` -> the source's
// cells. Captured at decode; an export re-emits them for the same section, so a
// Vanilla world's biome map survives Megu's save. Without it every section of
// every written chunk is answered by `anvil_export_biomes` — this build's
// generator, or `minecraft:plains` where no generator covers the dimension — and
// the source's biome cells are silently rewritten on the first save.

pub fn anvil_pack_section(cells: &[u32; 4096], palette: &mut Vec<u32>) -> Option<Vec<i64>> {
    let mut index_of = HashMap::with_capacity(64);
    let mut indices = Vec::with_capacity(4096);
    for &st in cells {
        let next = palette.len();
        let idx = *index_of.entry(st).or_insert_with(|| {
            palette.push(st);
            next
        });
        indices.push(idx as u64);
    }
    if palette.len() == 1 {
        return None;
    }
    Some(anvil_pack_longs(&indices, anvil_bits_for(palette.len(), 4)))
}

/// One cell's encode-time value: a live registry state id, or the verbatim
/// palette-entry compound a mod block kept in the source file.
#[derive(Clone, Debug, PartialEq)]
enum AnvilSectionCell {
    State(u32),
    Tombstone(CodecNbt),
}

/// Assemble one chunk's `sections` list entry: `Y`, `block_states`, `biomes`,
/// and the two light arrays when they exist. Cells whose tombstone marks an
/// unresolved mod-block palette entry contribute that entry verbatim — a
/// cell that still decodes to air (its tombstone state) restores the mod
/// block; a cell gameplay overwrote with a real state keeps the new state.
pub fn codec_nbt_section_to_nbt<F>(sec: &AnvilSection, state_entry: &F) -> CodecNbt
where
    F: Fn(u32) -> CodecNbt,
{
    let mut palette: Vec<AnvilSectionCell> = Vec::new();
    let data = if sec.tombstones.is_empty() {
        let mut ids = Vec::new();
        let data = anvil_pack_section(&sec.blocks, &mut ids);
        palette = ids.into_iter().map(AnvilSectionCell::State).collect();
        data
    } else {
        // Tombstone-aware packing: palette entries are full compounds, so a
        // mod block's `Properties` ride along byte-for-byte. A cell still at
        // state 0 (the id a mod block decoded as) rewrites its tombstone;
        // any other state wins over the tombstone.
        let mut indices = Vec::with_capacity(4096);
        for (i, &st) in sec.blocks.iter().enumerate() {
            let cell = match (st == 0, sec.tombstones.get(&(i as u16))) {
                (true, Some(entry)) => AnvilSectionCell::Tombstone(entry.clone()),
                _ => AnvilSectionCell::State(st),
            };
            let idx = match palette.iter().position(|p| *p == cell) {
                Some(p) => p,
                None => {
                    palette.push(cell);
                    palette.len() - 1
                }
            };
            indices.push(idx as u64);
        }
        if palette.len() <= 1 {
            None
        } else {
            Some(anvil_pack_longs(&indices, anvil_bits_for(palette.len(), 4)))
        }
    };
    let mut block_states = vec![(
        "palette",
        codec_nbt_list(
            palette
                .iter()
                .map(|cell| match cell {
                    AnvilSectionCell::State(st) => state_entry(*st),
                    AnvilSectionCell::Tombstone(entry) => entry.clone(),
                })
                .collect(),
        ),
    )];
    if let Some(data) = data {
        block_states.push(("data", CodecNbt::LongArray(data)));
    }
    let mut fields = vec![
        ("Y", CodecNbt::Byte(sec.y)),
        ("block_states", codec_nbt_obj(&block_states)),
    ];
    let names: &[String] = sec.biomes.as_deref().map(|b| b.as_slice()).unwrap_or(&[]);
    let mut bpal: Vec<&str> = Vec::new();
    let mut bindices = Vec::with_capacity(64);
    for name in names.iter().map(String::as_str) {
        let idx = match bpal.iter().position(|&n| n == name) {
            Some(i) => i,
            None => {
                bpal.push(name);
                bpal.len() - 1
            }
        };
        bindices.push(idx as u64);
    }
    if bpal.is_empty() {
        bpal.push("minecraft:plains");
        bindices = vec![0; 64];
    }
    let mut biomes = vec![(
        "palette",
        codec_nbt_list(bpal.iter().map(|n| codec_nbt_s(n)).collect()),
    )];
    if bpal.len() != 1 {
        biomes.push((
            "data",
            CodecNbt::LongArray(anvil_pack_longs(&bindices, anvil_bits_for(bpal.len(), 1))),
        ));
    }
    fields.push(("biomes", codec_nbt_obj(&biomes)));
    if let Some(light) = &sec.block_light {
        fields.push(("BlockLight", CodecNbt::ByteArray(light.to_vec())));
    }
    if let Some(light) = &sec.sky_light {
        fields.push(("SkyLight", CodecNbt::ByteArray(light.to_vec())));
    }
    codec_nbt_obj(&fields)
}

// ---------- Heightmaps recomputed from the cells being written ----------
//
// Vanilla recomputes a chunk's `Heightmaps` on every `setBlock`
// (`Heightmap.update`), and `ChunkSerializer` persists the four types
// `Heightmap.Types.isAfter(ChunkStatus.FEATURES)` tracks, one packed LongArray
// each. This codec preserved the source chunk's arrays verbatim, which is right
// for an untouched chunk and wrong for every edited one: a shaft a player dug, or
// a structure the generator placed, left the saved skyline at the pre-edit
// height. The predicates are the registry's pinned `Heightmap.Types` bits
// (`heightmap_counts`), the same question vanilla's `Types.isOpaque` and
// `Types.isOpaqueAfterLeaves` answer.

// The four persisted heightmap types, keyed by vanilla's compound entry name.
// `WORLD_SURFACE_WG`/`OCEAN_FLOOR_WG` are generation scratch and never saved.

/// Each array is indexed `(z << 4) | x` and holds the first free `y` *relative to
/// the dimension floor*: vanilla's `Heightmap.getFirstAvailable` adds `minY`
/// back, which is what makes nine bits enough for a 384-block world
/// (`tools/heightmap_diff.py` decodes a real chunk the same way). A column whose
/// cells match no predicate keeps `0` — floor-relative `minY`, the answer
/// `GenerationContext::heightmap_above` gives for an empty column.
pub fn anvil_heightmaps_core<F>(
    min_y: i32,
    height: i32,
    sections: &[AnvilSection],
    counts: &mut F,
) -> Option<CodecNbt>
where
    F: FnMut(u32, u8) -> bool,
{
    const HEIGHTMAP_NAMES: [&str; 4] = [
        "WORLD_SURFACE",
        "OCEAN_FLOOR",
        "MOTION_BLOCKING",
        "MOTION_BLOCKING_NO_LEAVES",
    ];
    let bits = anvil_bits_for(height as usize + 1, 4);
    // Sections are encoded in ascending `y` order by every caller, but a decoded
    // record need not be: sort before scanning so "the highest matching cell"
    // really is the first one the reverse walk meets.
    let mut by_y: Vec<&AnvilSection> = sections.iter().collect();
    by_y.sort_by_key(|sec| sec.y);
    let mut types: Vec<(&str, CodecNbt)> = Vec::with_capacity(HEIGHTMAP_NAMES.len());
    for (kind_index, name) in HEIGHTMAP_NAMES.iter().enumerate() {
        let mut values = vec![0u64; 256];
        for lz in 0..16i32 {
            for lx in 0..16i32 {
                let mut first_free = None;
                for sec in by_y.iter().rev() {
                    let base = i32::from(sec.y) * 16;
                    for ly in (0..16i32).rev() {
                        let y = base + ly;
                        if y < min_y || y >= min_y + height {
                            continue;
                        }
                        let cell = ((ly << 8) | (lz << 4) | lx) as usize;
                        let state = sec.blocks[cell];
                        // A tombstoned cell re-encodes the mod block it was only
                        // while it still holds the air state the decode left in it
                        // (`codec_nbt_section_to_nbt` applies the same rule). No
                        // predicate can be asked about that block, so count it for
                        // the three maps every block satisfies and never for the
                        // leaf variant: that reading cannot hide terrain from the
                        // client's skylight. A cell gameplay overwrote keeps its
                        // real state and is asked the real predicate.
                        let counts = if state == 0 && sec.tombstones.contains_key(&(cell as u16)) {
                            kind_index != 3
                        } else {
                            counts(state, kind_index as u8)
                        };
                        if counts {
                            first_free = Some((y + 1 - min_y) as u64);
                            break;
                        }
                    }
                    if first_free.is_some() {
                        break;
                    }
                }
                values[((lz << 4) | lx) as usize] = first_free.unwrap_or(0);
            }
        }
        types.push((name, CodecNbt::LongArray(anvil_pack_longs(&values, bits))));
    }
    Some(codec_nbt_obj(&types))
}

/// Assemble one chunk's generated/imported sections with overlay edits applied.
#[allow(clippy::too_many_arguments)]
pub fn anvil_export_sections_core(
    base: Vec<(i32, Option<Box<[u32; 4096]>>)>,
    overlay: &HashMap<u32, u32>,
    cx: i32,
    cz: i32,
    tombstones: &HashMap<i8, HashMap<u16, CodecNbt>>,
    source_biomes: &HashMap<i8, AnvilSectionBiomes>,
    mut local_idx: impl FnMut(i32, i32, i32) -> u32,
    mut export_biomes: impl FnMut(i32) -> Option<Box<[String; 64]>>,
) -> Vec<AnvilSection> {
    let mut sections = Vec::new();
    for (sy, base) in base {
        let mut cells = base.unwrap_or_else(|| Box::new([0u32; 4096]));
        for ly in 0..16i32 {
            for lz in 0..16i32 {
                for lx in 0..16i32 {
                    let idx = local_idx(cx * 16 + lx, sy + ly, cz * 16 + lz);
                    if let Some(&st) = overlay.get(&idx) {
                        cells[((ly << 8) | (lz << 4) | lx) as usize] = st;
                    }
                }
            }
        }
        sections.push(AnvilSection {
            y: (sy >> 4) as i8,
            blocks: cells,
            tombstones: tombstones
                .get(&((sy >> 4) as i8))
                .cloned()
                .unwrap_or_default(),
            biomes: source_biomes
                .get(&((sy >> 4) as i8))
                .map(AnvilSectionBiomes::to_names)
                .or_else(|| export_biomes(sy)),
            block_light: None,
            sky_light: None,
        });
    }
    sections
}

/// A decoded chunk's blocks as world overlay edits for one dimension window.
pub fn anvil_chunk_edits_core(
    min_y: i32,
    top_y: i32,
    cx: i32,
    cz: i32,
    sections: &[AnvilSection],
    local_idx: impl Fn(i32, i32, i32) -> u32,
) -> HashMap<u32, u32> {
    let mut edits = HashMap::new();
    for sec in sections {
        let sy = i32::from(sec.y) * 16;
        if sy + 16 <= min_y || sy >= top_y {
            continue;
        }
        for lz in 0..16i32 {
            for ly in 0..16i32 {
                for lx in 0..16i32 {
                    let y = sy + ly;
                    if y < min_y || y >= top_y {
                        continue;
                    }
                    let st = sec.blocks[((ly << 8) | (lz << 4) | lx) as usize];
                    edits.insert(local_idx(cx * 16 + lx, y, cz * 16 + lz), st);
                }
            }
        }
    }
    edits
}
