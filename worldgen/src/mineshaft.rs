//! Procedural structure admission and decoration. Layout, placement primitives,
//! biome lookup and block writes keep their existing owners.
use crate::generation_context::FC;
use crate::generation_math::{fastutil_mix64, Lcg, Xor};
use crate::json::{jparse, J};
use crate::mineshaft_layout::{self, Piece, Variant};
use crate::structure_placement::{FrequencyReduction, RandomSpread, Spread};
use crate::worldgen::Gen;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

#[derive(Clone, Debug)]
pub struct Entry {
    pub id: String,
    pub variant: Variant,
    pub weight: i32,
    pub biomes: HashSet<String>,
    #[cfg(all(any(test, feature = "test-support"), megu_vanilla_data))]
    pub step: usize,
    #[cfg(all(any(test, feature = "test-support"), megu_vanilla_data))]
    pub slot: usize,
}
pub struct Config {
    pub spread: RandomSpread,
    pub salt: i32,
    pub frequency: f32,
    pub reducer: FrequencyReduction,
    pub entries: Vec<Entry>,
    pub blocking: HashSet<String>,
    /// `ExclusionZone.chunk_count`. The zone itself is the one admission input this
    /// module cannot evaluate alone — it asks another structure set — so it is handed
    /// to `structure_pipeline`, which owns the set graph, through
    /// [`register_exclusion_admission`].
    pub exclusion_chunk_count: Option<i32>,
}
pub struct Start {
    pub entry: usize,
    pub pieces: Vec<Piece>,
}
/// A `worldgen/structure` payload a caller cannot unwrap out of: the oracle
/// fixtures in `mineshaft_tests` read their rows through it.
#[cfg(all(any(test, feature = "test-support"), megu_vanilla_data))]
pub mod mineshaft_test_support {
    use super::*;

    /// The named member, never `None`: a missing oracle row is a fixture bug.
    pub fn field<'a>(j: &'a J, name: &str) -> &'a J {
        j.get(name)
            .unwrap_or_else(|| panic!("mineshafts: missing {name}"))
    }
}
fn ns(s: &str) -> String {
    if s.contains(':') {
        s.into()
    } else {
        format!("minecraft:{s}")
    }
}
/// A `#tag`/list/id biome holder, resolved against `worldgen/tags`.
///
/// Every failure is a `Err` the caller reports and skips, never a panic: a datapack
/// with a cyclic tag or a missing file must cost the mineshafts, not the process.
pub fn biomes(value: &J, visiting: &mut HashSet<String>) -> Result<HashSet<String>, String> {
    if let Some(values) = value.as_arr() {
        let mut out = HashSet::new();
        for v in values {
            out.extend(biomes(v, visiting)?);
        }
        return Ok(out);
    }
    let s = value.str();
    if let Some(tag) = s.strip_prefix('#') {
        let tag = ns(tag);
        if !visiting.insert(tag.clone()) {
            return Err(format!("cyclic biome tag {tag}"));
        }
        let bytes = Gen::dp_resource("tags/worldgen/biome", &tag, "json")
            .ok_or_else(|| format!("missing tag tags/worldgen/biome/{tag}"))?;
        let j = jparse(&bytes).ok_or_else(|| format!("invalid tag tags/worldgen/biome/{tag}"))?;
        let values = j
            .get("values")
            .ok_or_else(|| format!("tag tags/worldgen/biome/{tag} has no `values`"))?;
        let result = biomes(values, visiting);
        visiting.remove(&tag);
        return result;
    }
    if s.is_empty() {
        return Err("empty biome holder".into());
    }
    Ok(HashSet::from([ns(s)]))
}

/// The step ordinal a registry slot is numbered within.
///
/// This is the one table `structure_pipeline::STRUCTURE_STEPS` also carries, and it is
/// reading *that* fact here, not a content table: the numbering is pinned by the
/// oracle fixture in `mineshaft_tests` (`Entry.step`/`Entry.slot`), and
/// `evidence/foundation/module-layers/policy.json` puts `mineshaft` below `feature`, so
/// the shared constant cannot be imported without a layer violation. `None` skips the
/// structure instead of panicking on an unknown step.
pub fn step(s: &str) -> Option<usize> {
    [
        "raw_generation",
        "lakes",
        "local_modifications",
        "underground_structures",
        "surface_structures",
        "strongholds",
        "underground_ores",
        "underground_decoration",
        "fluid_springs",
        "vegetal_decoration",
        "top_layer_modification",
    ]
    .iter()
    .position(|v| *v == s)
}

/// `RegistryDataLoader` resource-location order: path first, then namespace.
fn registry_sort_key(id: &str) -> (String, String) {
    let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
    (path.to_owned(), namespace.to_owned())
}

/// `worldgen/structure_set/minecraft:mineshafts`, parsed.
///
/// `structure_files` is the enumerated `worldgen/structure` registry, so a test can
/// hand the loader a synthetic pack. Every field failure is an `Err`; every *entry*
/// failure is a logged skip, because one bad member must not cost the others.
fn parse_config(set: &J, structure_files: &[(String, Vec<u8>)]) -> Result<Config, String> {
    let p = set.get("placement").ok_or("missing `placement`")?;
    let placement_type = p.get("type").map(J::str).unwrap_or_default();
    if placement_type != "minecraft:random_spread" {
        return Err(format!("unsupported placement {placement_type:?}"));
    }
    let salt = p.get("salt").map(J::num).ok_or("missing `salt`")? as i32;
    let spread_type = match p.get("spread_type").map(J::str).unwrap_or("linear") {
        "linear" => Spread::Linear,
        "triangular" => Spread::Triangular,
        other => return Err(format!("unknown spread {other}")),
    };
    let reducer = match p
        .get("frequency_reduction_method")
        .map(J::str)
        .unwrap_or("default")
    {
        "default" => FrequencyReduction::Default,
        "legacy_type_1" => FrequencyReduction::LegacyType1,
        "legacy_type_2" => FrequencyReduction::LegacyType2,
        "legacy_type_3" => FrequencyReduction::LegacyType3,
        other => return Err(format!("unknown frequency reducer {other}")),
    };
    let frequency = p.get("frequency").map(J::num).unwrap_or(1.0) as f32;
    if !(0.0..=1.0).contains(&frequency) {
        return Err(format!("`frequency` {frequency} outside 0..=1"));
    }
    // `ExclusionZone.chunk_count` is `Codec.intRange(1, 16)`. The zone itself is
    // evaluated by `structure_pipeline`: it needs another set's admission, which this
    // layer cannot read (see `register_exclusion_admission`).
    let exclusion_chunk_count = match p.get("exclusion_zone") {
        None => None,
        Some(zone) => {
            let count = zone.get("chunk_count").map(J::num).unwrap_or(0.0) as i32;
            if !(1..=16).contains(&count) {
                return Err(format!(
                    "`exclusion_zone.chunk_count` {count} outside 1..=16"
                ));
            }
            Some(count)
        }
    };
    let spacing = p.get("spacing").map(J::num).ok_or("missing `spacing`")? as i32;
    let separation = p.get("separation").map(J::num).ok_or("missing `separation`")? as i32;
    let spread = RandomSpread::new(spacing, separation, salt, spread_type)
        .map_err(|why| format!("spread bounds: {why}"))?;
    // RegistryDataLoader enumerates resource locations before registry step
    // grouping; absent starts never renumber the slots within a step.
    let mut counts = [0usize; 11];
    let mut slots = HashMap::new();
    for (id, bytes) in structure_files {
        let Some(s) = jparse(bytes) else {
            continue;
        };
        let Some(st) = s.get("step").map(J::str).and_then(step) else {
            continue;
        };
        slots.insert(id.clone(), (st, counts[st]));
        counts[st] += 1;
    }
    let declared = set
        .get("structures")
        .and_then(|v| v.as_arr())
        .ok_or("missing or invalid `structures`")?;
    let mut entries = Vec::new();
    for declared_entry in declared {
        let Some(id) = declared_entry.get("structure").map(|v| ns(v.str())) else {
            eprintln!("MSPAWN mineshafts: entry declares no `structure`; skipping it");
            continue;
        };
        let Some(entry) = structure_files.iter().find(|entry| entry.0 == id) else {
            eprintln!("MSPAWN mineshafts: entry {id} names no loaded structure; skipping it");
            continue;
        };
        let Some(s) = jparse(&entry.1) else {
            eprintln!("MSPAWN mineshafts: {id} is not valid JSON; skipping it");
            continue;
        };
        let ty = s.get("type").map(J::str).unwrap_or_default();
        if ty != "minecraft:mineshaft" {
            eprintln!("MSPAWN mineshafts: entry {id} has structure type {ty:?}; skipping it");
            continue;
        }
        let variant = match s.get("mineshaft_type").map(J::str).unwrap_or("normal") {
            "normal" => Variant::Normal,
            "mesa" => Variant::Mesa,
            other => {
                eprintln!("MSPAWN mineshafts: {id} has mineshaft_type {other:?}; skipping it");
                continue;
            }
        };
        let weight = declared_entry.get("weight").map(J::num).unwrap_or(1.0) as i32;
        if weight <= 0 {
            eprintln!("MSPAWN mineshafts: entry {id} has weight {weight}; skipping it");
            continue;
        }
        let biomes = match s.get("biomes") {
            None => HashSet::new(),
            Some(value) => match biomes(value, &mut HashSet::new()) {
                Ok(set) => set,
                Err(why) => {
                    eprintln!("MSPAWN mineshafts: {id} biome holder: {why}; skipping it");
                    continue;
                }
            },
        };
        let Some((step, slot)) = slots.get(&id).copied() else {
            eprintln!("MSPAWN mineshafts: entry {id} has no registry step slot; skipping it");
            continue;
        };
        entries.push(Entry {
            id,
            variant,
            weight,
            #[cfg(all(any(test, feature = "test-support"), megu_vanilla_data))]
            step,
            #[cfg(all(any(test, feature = "test-support"), megu_vanilla_data))]
            slot,
            biomes,
        });
        // Keep the registry validation in release builds as well.
        let _ = (step, slot);
    }
    if entries.is_empty() {
        return Err("no usable mineshaft entries".into());
    }
    let blocking = biomes(
        &J::Str("#minecraft:mineshaft_blocking".into()),
        &mut HashSet::new(),
    )
    .map_err(|why| format!("`#minecraft:mineshaft_blocking`: {why}"))?;
    Ok(Config {
        spread,
        salt,
        frequency,
        reducer,
        entries,
        blocking,
        exclusion_chunk_count,
    })
}

pub fn config() -> Option<&'static Config> {
    static CONFIG: OnceLock<Option<Config>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let bytes =
                Gen::dp_resource("worldgen/structure_set", "minecraft:mineshafts", "json")?;
            let Some(set) = jparse(&bytes) else {
                eprintln!("MSPAWN mineshafts: structure_set is not valid JSON");
                return None;
            };
            let mut structure_files: Vec<(String, Vec<u8>)> =
                Gen::dp_files("structure").into_iter().collect();
            structure_files.sort_by_key(|(id, _)| registry_sort_key(id));
            match parse_config(&set, &structure_files) {
                Ok(config) => Some(config),
                Err(why) => {
                    eprintln!("MSPAWN mineshafts: structure_set does not load: {why}");
                    None
                }
            }
        })
        .as_ref()
}

/// `ExclusionZone.isPlacementForbidden` for the mineshafts set, answered by
/// `structure_pipeline`.
///
/// The zone is the one admission input this module cannot evaluate: it asks whether
/// *another* structure set admits a nearby chunk, and that graph belongs to the
/// pipeline. Layer order (`mineshaft` below `feature`) forbids calling up, so the
/// pipeline pushes its query down here instead. Spread, frequency and reducer stay in
/// `parse_config`/`admit`, because `/locate` (`teams_and_commands`) and the pipeline's
/// own `Kick::Mineshaft` arm both call [`admit`] and pin that half.
static EXCLUSION_ADMISSION: OnceLock<fn(&mut Gen, i32, i32) -> bool> = OnceLock::new();

pub fn register_exclusion_admission(f: fn(&mut Gen, i32, i32) -> bool) {
    let _ = EXCLUSION_ADMISSION.set(f);
}

/// `true` when the zone admits the chunk. An unregistered query cannot evaluate the
/// zone, so the chunk is refused — loudly, once — rather than placed without its zone.
fn exclusion_admits(g: &mut Gen, cx: i32, cz: i32) -> bool {
    match EXCLUSION_ADMISSION.get() {
        Some(query) => query(g, cx, cz),
        None => {
            static WARNED: OnceLock<()> = OnceLock::new();
            if WARNED.set(()).is_ok() {
                eprintln!(
                    "MSPAWN mineshafts: the set declares an `exclusion_zone` and \
                     structure_pipeline has not registered its admission; refusing the chunk"
                );
            }
            false
        }
    }
}

/// An attempt owns its fresh context RNG. The independently seeded selector is
/// advanced only by weighted selection, never by failed layout/biome attempts.
pub fn admit(g: &mut Gen, cx: i32, cz: i32) -> Option<Start> {
    admit_with_biome(g, cx, cz, |g, (x, y, z)| g.biome_name_at(x, y, z))
}

pub fn admit_with_biome(
    g: &mut Gen,
    cx: i32,
    cz: i32,
    mut noise_biome: impl FnMut(&mut Gen, (i32, i32, i32)) -> Option<String>,
) -> Option<Start> {
    let c = config()?;
    if c.spread.candidate(g.wseed(), cx, cz) != (cx, cz)
        || !c.reducer.allows(g.wseed(), c.salt, cx, cz, c.frequency)
    {
        return None;
    }
    // `StructurePlacement.isStructureChunk`'s last term, and the only one this module
    // does not own: the zone names another set, so `structure_pipeline` answers it.
    if c.exclusion_chunk_count.is_some() && !exclusion_admits(g, cx, cz) {
        return None;
    }
    let mut choices: Vec<_> = (0..c.entries.len()).collect();
    let mut random = Lcg::for_large_feature(g.wseed(), cx, cz);
    while !choices.is_empty() {
        let weight = choices.iter().map(|&i| c.entries[i].weight).sum();
        let selected = if choices.len() == 1 && c.entries.len() == 1 {
            0
        } else {
            let mut draw = random.next_bound(weight);
            choices
                .iter()
                .position(|&i| {
                    draw -= c.entries[i].weight;
                    draw < 0
                })
                .unwrap()
        };
        let entry = choices[selected];
        let e = &c.entries[entry];
        let layout = match e.variant {
            Variant::Normal => mineshaft_layout::normal_layout(g.wseed(), cx, cz, g.sea, g.min_y),
            Variant::Mesa => {
                mineshaft_layout::mesa_layout(g.wseed(), cx, cz, g.sea, g.min_y, |x, z| {
                    g.top_ws(x, z)
                })
            }
        };
        let point = (
            cx.wrapping_shl(4).wrapping_add(8),
            50 + layout.vertical_shift,
            cz.wrapping_shl(4).wrapping_add(8),
        );
        if noise_biome(g, point).is_some_and(|b| e.biomes.contains(&b)) {
            return Some(Start {
                entry,
                pieces: layout.pieces,
            });
        }
        choices.remove(selected);
    }
    None
}

/// Native LongOpenHashSet encounter order, including rehash and the zero slot.
/// Reference insertion is X-major/Z-minor across the native +/-8 chunk window.
pub fn reference_order(keys: impl IntoIterator<Item = u64>) -> Vec<u64> {
    fn insert(table: &mut [u64], key: u64) -> bool {
        let mut i = fastutil_mix64(key) as usize & (table.len() - 1);
        while table[i] != 0 {
            if table[i] == key {
                return false;
            }
            i = (i + 1) & (table.len() - 1);
        }
        table[i] = key;
        true
    }
    let mut table = vec![0; 32];
    let mut zero = false;
    let mut count = 0;
    for key in keys {
        let added = if key == 0 {
            let old = zero;
            zero = true;
            !old
        } else {
            insert(&mut table, key)
        };
        if !added {
            continue;
        }
        count += 1;
        if count > table.len() * 3 / 4 {
            let mut next = vec![0; table.len() * 2];
            for &k in table.iter().rev() {
                if k != 0 {
                    insert(&mut next, k);
                }
            }
            table = next;
        }
    }
    let mut out = Vec::new();
    if zero {
        out.push(0);
    }
    out.extend(table.into_iter().rev().filter(|&k| k != 0));
    out
}
/// ChunkAccess has a distinct LongSet for each structure, not one set whose
/// capacity is shared by NORMAL and Mesa references.
pub fn reference_order_by_type(keys: impl IntoIterator<Item = (usize, u64)>) -> Vec<(usize, u64)> {
    let mut groups = std::collections::BTreeMap::<usize, Vec<u64>>::new();
    for (entry, key) in keys {
        groups.entry(entry).or_default().push(key);
    }
    groups
        .into_iter()
        .flat_map(|(entry, keys)| {
            reference_order(keys)
                .into_iter()
                .map(move |key| (entry, key))
        })
        .collect()
}
#[cfg(all(any(test, feature = "test-support"), megu_vanilla_data))]
fn packed(x: i32, z: i32) -> u64 {
    u64::from(x as u32) | (u64::from(z as u32) << 32)
}

#[cfg(all(any(test, feature = "test-support"), megu_vanilla_data))]
pub fn decoration_entries(entries: &[Entry], step: usize) -> Vec<(usize, &Entry)> {
    let mut result: Vec<_> = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| e.step == step)
        .collect();
    result.sort_by_key(|(_, e)| e.slot);
    result
}

#[cfg(all(any(test, feature = "test-support"), megu_vanilla_data))]
pub struct References {
    pub starts: Vec<(u64, Start)>,
    pub rng_after: HashMap<(usize, usize), (u64, u64)>,
}
#[cfg(all(any(test, feature = "test-support"), megu_vanilla_data))]
impl References {
    pub fn collect(g: &mut Gen, cx: i32, cz: i32) -> Self {
        if g.preset != crate::worldgen::NoisePreset::Overworld || config().is_none() {
            return Self {
                starts: Vec::new(),
                rng_after: HashMap::new(),
            };
        }
        let mut found = HashMap::new();
        let mut keys = Vec::new();
        for x in cx - 8..=cx + 8 {
            for z in cz - 8..=cz + 8 {
                let Some(start) = admit(g, x, z) else {
                    continue;
                };
                let mut b = [i32::MAX; 6];
                b[3..].fill(i32::MIN);
                for p in &start.pieces {
                    for a in 0..3 {
                        b[a] = b[a].min(p.bounds[a]);
                        b[a + 3] = b[a + 3].max(p.bounds[a + 3]);
                    }
                }
                if b[0] <= (cx << 4) + 15
                    && b[3] >= cx << 4
                    && b[2] <= (cz << 4) + 15
                    && b[5] >= cz << 4
                {
                    let key = packed(x, z);
                    keys.push(key);
                    found.insert(key, start);
                }
            }
        }
        Self {
            starts: reference_order_by_type(keys.into_iter().map(|k| (found[&k].entry, k)))
                .into_iter()
                .map(|(_, k)| (k, found.remove(&k).unwrap()))
                .collect(),
            rng_after: HashMap::new(),
        }
    }
    pub fn place_step(
        &mut self,
        ctx: &mut FC,
        step: usize,
        population_seed: u64,
        cx: i32,
        cz: i32,
    ) {
        let Some(c) = config() else {
            return;
        };
        for (entry, e) in decoration_entries(&c.entries, step) {
            let seed = population_seed
                .wrapping_add(e.slot as u64)
                .wrapping_add(10_000u64.wrapping_mul(step as u64));
            let mut random = Xor::seed_worldgen(seed);
            if crate::trace_env::env_str!("FEATURE_CELL_TRACE").is_some()
                || crate::trace_env::env_str!("FEATURE_WRITE_TRACE").is_some()
                || crate::trace_env::env_str!("FSEED_ARM").is_some()
            {
                crate::generation_math::XTRACE_FEAT.store(
                    ((e.slot as i64) << 32) | step as i64,
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
            for (key, start) in self.starts.iter_mut().filter(|(_, s)| s.entry == entry) {
                let sx = *key as i32;
                let sz = (*key >> 32) as i32;
                if crate::trace_env::env_flag!("MINESHAFT_TRACE") {
                    eprintln!(
                        "MSTART {cx} {cz} {} {step} {} {sx} {sz} {}",
                        e.id,
                        e.slot,
                        start.pieces.len()
                    );
                }
                crate::mineshaft_piece::place(
                    ctx,
                    &mut random,
                    cx,
                    cz,
                    sx,
                    sz,
                    e.variant,
                    &mut start.pieces,
                    &c.blocking,
                );
            }
            self.rng_after.insert((step, e.slot), random.state128());
        }
    }
}

// ---------- wrappers for the unified structure pipeline ----------
//
// `feature.rs` composes the 1.21.1 structure pipeline but may not import
// `structure_placement` or `mineshaft_piece` (`tools/layers_check.sh`), so the
// placement primitives and this module's own start placement are exposed here.

/// `StructurePlacement`'s random-spread candidate generator.
#[derive(Clone, Copy, Debug)]
pub struct SpreadPlacement(RandomSpread);

pub fn spread_placement(
    spacing: i32,
    separation: i32,
    salt: i32,
    triangular: bool,
) -> Option<SpreadPlacement> {
    let spread = if triangular {
        Spread::Triangular
    } else {
        Spread::Linear
    };
    RandomSpread::new(spacing, separation, salt, spread).ok().map(SpreadPlacement)
}

impl SpreadPlacement {
    pub fn candidate(self, seed: u64, x: i32, z: i32) -> (i32, i32) {
        self.0.candidate(seed, x, z)
    }
}

/// `StructurePlacement$FrequencyReductionMethod` by the index the pipeline parses
/// (`0` default, `1` legacy_type_1, `2` legacy_type_2, `3` legacy_type_3).
pub fn frequency_allows(
    method: u8,
    seed: u64,
    salt: i32,
    x: i32,
    z: i32,
    frequency: f32,
) -> bool {
    let reducer = match method {
        0 => FrequencyReduction::Default,
        1 => FrequencyReduction::LegacyType1,
        2 => FrequencyReduction::LegacyType2,
        3 => FrequencyReduction::LegacyType3,
        other => panic!("structure pipeline: unknown frequency reducer {other}"),
    };
    reducer.allows(seed, salt, x, z, frequency)
}

/// `ExclusionZone.isPlacementForbidden`.
pub fn exclusion_forbids(
    chunk_count: i32,
    x: i32,
    z: i32,
    other_admits: impl FnMut(i32, i32) -> bool,
) -> bool {
    crate::structure_placement::ExclusionZone { chunk_count }.forbids(x, z, other_admits)
}

/// The structure id a start was admitted for.
pub fn start_id(start: &Start) -> &str {
    let c = config().expect("mineshafts: config");
    &c.entries[start.entry].id
}

/// `StructureStart.getBoundingBox`: the union of the piece boxes.
pub fn start_bbox(start: &Start) -> [i32; 6] {
    let mut b = [i32::MAX; 6];
    b[3..].fill(i32::MIN);
    for p in &start.pieces {
        for a in 0..3 {
            b[a] = b[a].min(p.bounds[a]);
            b[a + 3] = b[a + 3].max(p.bounds[a + 3]);
        }
    }
    b
}

/// Clone a start (the pipeline keeps one copy per referencing chunk, as the native
/// `StructureStart` object is shared by every chunk that references it).
pub fn clone_start(start: &Start) -> Start {
    Start {
        entry: start.entry,
        pieces: start.pieces.clone(),
    }
}

/// `StructureStart.placeInChunk` for a mineshaft start (the piece walk and its
/// blocking-biome rule already live in `mineshaft_piece`).
pub fn place_start(
    ctx: &mut FC,
    random: &mut Xor,
    cx: i32,
    cz: i32,
    key: (i32, i32),
    start: &mut Start,
) {
    let Some(c) = config() else { return };
    let variant = c.entries[start.entry].variant;
    crate::mineshaft_piece::place(
        ctx,
        random,
        cx,
        cz,
        key.0,
        key.1,
        variant,
        &mut start.pieces,
        &c.blocking,
    );
}

pub use crate::mineshaft_piece::{
    generate_fortress_pieces, generate_monument_pieces, generate_stronghold_pieces_with_rng,
    place_fortress_chunk, place_monument_chunk, place_stronghold_chunk, BuriedTreasurePiece,
    DesertPyramidPiece, DesertPyramidStructure, FortressPiece, JungleTemplePiece, LootKind,
    LootMap, MonumentLayout, SinglePieceLoot,
    StrongholdPayload, StrongholdStart, SwampHutPiece,
};
pub use crate::structure_placement::{concentric_rings, concentric_rings_target};

/// The `structure_set` loader, at the seam that used to `assert!`/`panic!` on shapes
/// `structure_pipeline` already handles: an exclusion zone, a non-default spread, a
/// frequency reducer, a member that is not a mineshaft, a biome holder that does not
/// resolve. Each of these is real datapack input, so each one must be a reported skip.
#[cfg(test)]
mod set_loader_tests {
    use super::*;

    fn mineshaft_structure(id: &str, mineshaft_type: &str) -> (String, Vec<u8>) {
        (
            id.to_owned(),
            format!(
                r#"{{"type":"minecraft:mineshaft","step":"underground_structures",
                    "mineshaft_type":"{mineshaft_type}","biomes":["minecraft:plains"]}}"#
            )
            .into_bytes(),
        )
    }

    fn structure_set(placement: &str, structures: &str) -> J {
        jparse(
            format!(r#"{{"placement":{placement},"structures":{structures}}}"#).as_bytes(),
        )
        .expect("the synthetic set parses as JSON")
    }

    /// Pre-fix, `assert!(p.get("exclusion_zone").is_none())` panicked here and the
    /// `spread_type` arm had no `triangular` case at all.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn a_zone_and_a_non_default_spread_load_instead_of_panicking() {
        let set = structure_set(
            r#"{"type":"minecraft:random_spread","spacing":32,"separation":8,"salt":3,
                "spread_type":"triangular","frequency":0.5,
                "frequency_reduction_method":"legacy_type_2",
                "exclusion_zone":{"other_set":"zzzmod:other","chunk_count":4}}"#,
            r#"[{"structure":"minecraft:mineshaft","weight":1}]"#,
        );
        let config = parse_config(&set, &[mineshaft_structure("minecraft:mineshaft", "normal")])
            .expect("a datapack shape must be carried, not panicked on");
        assert_eq!(config.exclusion_chunk_count, Some(4));
        assert_eq!(config.entries.len(), 1);
        assert_eq!(config.entries[0].id, "minecraft:mineshaft");
        assert!((config.frequency - 0.5).abs() < 1e-6);
        assert_eq!(config.salt, 3);
    }

    /// Every shape that cannot be honoured is a `Err` the caller logs and skips.
    #[test]
    fn unknown_placement_shapes_are_reported_not_panicked() {
        let entries = r#"[{"structure":"minecraft:mineshaft","weight":1}]"#;
        let cases = [
            r#"{"type":"minecraft:concentric_rings","salt":1,"distance":32,"spread":3,"count":8,
                "preferred_biomes":"minecraft:plains"}"#,
            r#"{"type":"minecraft:random_spread","spacing":32,"separation":8,"salt":1,
                "spread_type":"diagonal"}"#,
            r#"{"type":"minecraft:random_spread","spacing":32,"separation":8,"salt":1,
                "frequency_reduction_method":"legacy_type_9"}"#,
            r#"{"type":"minecraft:random_spread","spacing":32,"separation":8,"salt":1,
                "frequency":2.5}"#,
            r#"{"type":"minecraft:random_spread","spacing":32,"separation":8,"salt":1,
                "exclusion_zone":{"other_set":"zzzmod:other","chunk_count":17}}"#,
            r#"{"type":"minecraft:random_spread","spacing":8,"separation":8,"salt":1}"#,
            r#"{"type":"minecraft:random_spread","separation":8,"salt":1}"#,
        ];
        for placement in cases {
            let set = structure_set(placement, entries);
            assert!(
                parse_config(&set, &[mineshaft_structure("minecraft:mineshaft", "normal")])
                    .is_err(),
                "`{placement}` must be refused, not fatal"
            );
        }
    }

    /// One bad member must not cost the others, and a set left with no members is a
    /// refusal (there is nothing to place) rather than a panic.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn a_bad_member_is_skipped_and_the_rest_still_load() {
        let placement = r#"{"type":"minecraft:random_spread","spacing":32,"separation":8,"salt":1}"#;
        let set = structure_set(
            placement,
            r#"[{"structure":"minecraft:mineshaft","weight":1},
                {"structure":"zzzmod:tower","weight":1},
                {"structure":"minecraft:mineshaft_mesa","weight":1}]"#,
        );
        let mut structures = vec![
            mineshaft_structure("minecraft:mineshaft", "normal"),
            mineshaft_structure("minecraft:mineshaft_mesa", "mesa"),
        ];
        structures.push((
            "zzzmod:tower".to_owned(),
            br#"{"type":"minecraft:buried_treasure","step":"surface_structures"}"#.to_vec(),
        ));
        let config = parse_config(&set, &structures).expect("the good members still load");
        assert_eq!(
            config
                .entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            ["minecraft:mineshaft", "minecraft:mineshaft_mesa"]
        );
        assert_eq!(config.entries[1].variant, Variant::Mesa);
        // No usable member left: a refusal, not a panic.
        let set = structure_set(
            placement,
            r#"[{"structure":"zzzmod:tower","weight":1}]"#,
        );
        assert!(parse_config(&set, &structures).is_err());
        // A biome holder that does not resolve skips its own member only.
        let set = structure_set(
            placement,
            r#"[{"structure":"minecraft:mineshaft","weight":1}]"#,
        );
        let unresolvable = vec![(
            "minecraft:mineshaft".to_owned(),
            br##"{"type":"minecraft:mineshaft","step":"underground_structures",
                  "mineshaft_type":"normal","biomes":["#minecraft:no_such_biome_tag"]}"##
                .to_vec(),
        )];
        assert!(parse_config(&set, &unresolvable).is_err());
        // An unknown `mineshaft_type` skips its member instead of panicking.
        let unknown_variant = vec![mineshaft_structure("minecraft:mineshaft", "spiral")];
        assert!(parse_config(&set, &unknown_variant).is_err());
    }

    /// The vanilla set still loads through the same path, with both members and the
    /// weights `worldgen/structure_set/mineshafts.json` declares.
    #[cfg(megu_vanilla_data)]
    #[test]
    fn the_vanilla_set_loads_through_the_same_parser() {
        let config = config().expect("mineshafts structure_set loads");
        assert_eq!(config.exclusion_chunk_count, None);
        assert_eq!(
            config
                .entries
                .iter()
                .map(|entry| (entry.id.as_str(), entry.weight, entry.variant))
                .collect::<Vec<_>>(),
            [
                ("minecraft:mineshaft", 1, Variant::Normal),
                ("minecraft:mineshaft_mesa", 1, Variant::Mesa),
            ]
        );
        // `legacy_type_3`, frequency 0.004, salt 0: the pinned placement.
        assert!((config.frequency - 0.004).abs() < 1e-6);
        assert_eq!(config.salt, 0);
        assert!(!config.blocking.is_empty(), "`#minecraft:mineshaft_blocking`");
    }
}
