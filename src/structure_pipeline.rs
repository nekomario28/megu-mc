// structure_pipeline.rs — the unified 1.21.1 StructureSet / StructureStart pipeline.
//
// Included from `feature.rs`, which is the only layer that may see both
// `structure_template` and `mineshaft` (`tools/layers_check.sh`). `worldgen` (terrain)
// cannot import this module, so it reaches the beardifier input through the
// `BeardResolver` function pointer registered at the bottom of this file.
//
// Vanilla bytecode that fixes the order and the RNG (pinned jar):
//   `ChunkGenerator.createStructures` + its set lambda
//       - an existing valid start for any member of the set short-circuits the set
//       - `StructurePlacement.isStructureChunk` = placement chunk AND
//         `applyAdditionalChunkRestrictions` (frequency reducer) AND
//         `applyInteractionsWithOtherStructures` (exclusion zone), in that order
//       - one entry: generate directly (no selection draw)
//       - several entries: `WorldgenRandom(LegacyRandomSource(0))` +
//         `setLargeFeatureSeed(seed, x, z)`, then `nextInt(totalWeight)` selection,
//         retried with the weight removed until a start or no candidates remain
//   `StructureManager.createReferences` / `ChunkGenerator.createReferences`
//       - +/-8 chunk window, `start.getBoundingBox().intersects(chunk)` filter,
//         insertion order per structure, then the fastutil LongOpenHashSet order
//   `ChunkGenerator.applyBiomeDecoration`
//       - per `GenerationStep.Decoration`, for every structure of that step in
//         registry order: `setFeatureSeed(pop, index, step)` then
//         `startsForStructure` in reference order, `StructureStart.placeInChunk`
//   `Beardifier.forStructuresInChunk`
//       - only structures whose `terrain_adaptation != none`, pieces
//         `isCloseToChunk(chunk, 12)`, `Rigid(box, adjustment, groundLevelDelta)`
//         for RIGID-projection pool pieces and every non-pool piece; junctions
//         within the block window of the chunk
use crate::mineshaft;
use crate::structure_template::{self, BB, Piece, Templates};
use crate::worldgen::{self, BeardAdjustment, BeardChunkData, BeardRigid, Gen};

/// `GenerationStep.Decoration` names in ordinal order.
pub(crate) const STRUCTURE_STEPS: [&str; 11] = [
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
];

fn ns(s: &str) -> String {
    if s.contains(':') {
        s.into()
    } else {
        format!("minecraft:{s}")
    }
}

/// A structure id sorted the way `RegistryDataLoader` enumerates resource
/// locations (path first, then namespace) — the order that fixes each
/// structure's in-step index, i.e. its decoration RNG seed.
fn registry_sort_key(id: &str) -> (String, String) {
    let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
    (path.to_owned(), namespace.to_owned())
}

fn resource(kind: &str, id: &str) -> Option<crate::json::J> {
    let bytes = Gen::dp_resource(kind, id, "json")?;
    crate::json::jparse(&bytes)
}

/// `#minecraft:is_overworld` style biome holder → the explicit set.
fn biome_set(value: &crate::json::J, visiting: &mut HashSet<String>) -> HashSet<String> {
    if let Some(values) = value.as_arr() {
        return values.iter().flat_map(|v| biome_set(v, visiting)).collect();
    }
    let s = value.str();
    if let Some(tag) = s.strip_prefix('#') {
        let tag = ns(tag);
        if !visiting.insert(tag.clone()) {
            return HashSet::new();
        }
        let result = resource("tags/worldgen/biome", &tag)
            .map(|j| {
                j.get("values")
                    .map(|v| biome_set(v, visiting))
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        visiting.remove(&tag);
        result
    } else if s.is_empty() {
        HashSet::new()
    } else {
        HashSet::from([ns(s)])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SinglePieceKind {
    BuriedTreasure,
    SwampHut,
    DesertPyramid,
    JungleTemple,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wave3aKind {
    EndCity,
    Mansion,
    Fortress,
    Monument,
    Stronghold,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kick {
    /// `minecraft:mineshaft` / `minecraft:mineshaft_mesa`: the existing, verified
    /// procedural-piece owner in `mineshaft.rs`.
    Mineshaft,
    /// `structure_template::find_generation_point` + `place_structure`.
    Template,
    /// `SinglePieceStructure` (`buried_treasure`, `swamp_hut`, `desert_pyramid`, `jungle_temple`).
    SinglePiece(SinglePieceKind),
    /// `JigsawStructure` (`village_*`, `pillager_outpost`, `ancient_city`, `trail_ruins`, `trial_chambers`, ...).
    Jigsaw,
    /// Wave 3A (`end_city`, `mansion`, `fortress`, `monument`, `stronghold`).
    Wave3a(Wave3aKind),
}

/// `StructureSpawnOverride.BoundingBoxType` (`ejy$a`): which of the structure's
/// boxes the override's position predicate tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OverrideBoundingBox {
    /// `("full")`: `StructureStart.getBoundingBox()`, the union of every piece.
    Full,
    /// `("piece")`: one of the start's own piece boxes.
    Piece,
}

/// `StructureSpawnOverride` (`ejy`): the box type and the `WeightedList` that
/// **replaces** the biome's spawn table for its category.
///
/// An empty `spawns` list is legal and means "this structure suppresses the
/// category" — the mechanism `trial_chambers` (piece boxes) and `ancient_city`
/// (full box) use to keep natural spawns out of their interiors.
#[derive(Clone, Debug, PartialEq)]
struct SpawnOverride {
    bounding_box: OverrideBoundingBox,
    spawns: Vec<SpawnerData>,
}

struct StructureDef {
    idx: usize,
    kick: Kick,
    template: Option<structure_template::StructureKind>,
    step: usize,
    slot: usize,
    adjustment: BeardAdjustment,
    biomes: HashSet<String>,
    /// `Structure.spawnOverrides()`: `MobCategory` serialized name →
    /// `StructureSpawnOverride`. Empty for the 27 structures that declare none.
    spawn_overrides: HashMap<String, SpawnOverride>,
}

struct SetMeta {
    all_mineshaft: bool,
    /// `base().exclusion`'s `other_set`, resolved to a `Defs.sets` index. `None` when the
    /// set declares no zone; a set whose zone did not resolve is dropped at load, so this
    /// never records a dangling reference.
    exclusion_idx: Option<usize>,
    /// Loaded entries as `(structure_idx, weight)` in set order.
    resolved_entries: Vec<(usize, i32)>,
    total_weight: i32,
}

struct PresetMasks {
    /// Per `StructureDef.idx`: `None` if `biomes` is empty (matches all) or any
    /// leaf id >= 128; `Some(mask)` otherwise (`Some(0)` means impossible in this preset).
    struct_masks: Vec<Option<u128>>,
    /// Per set index: true iff at least one loaded entry can match a biome in this preset.
    set_has_any_valid: Vec<bool>,
    /// All sets with `set_has_any_valid[i]`.
    all_valid_sets: Vec<usize>,
    /// Adapting sets with `set_has_any_valid[i]`.
    adapting_valid_sets: Vec<usize>,
    /// Pre-resolved `#minecraft:required_ocean_monument_surrounding` leaf mask.
    monument_surrounding_mask: Option<u128>,
    /// Per set index: pre-resolved `PlacementDef::Rings::preferred_biomes` leaf mask.
    ring_preferred_masks: Vec<Option<u128>>,
}

fn build_biome_mask(g: &Gen, names: &HashSet<String>) -> Option<u128> {
    if names.is_empty() {
        return None;
    }
    let mut mask = 0u128;
    for name in names {
        if let Some(leaf) = g.biome_leaf_of_name(name) {
            if !g.biome_leaf_reachable(leaf) {
                continue;
            }
            if usize::from(leaf) >= 128 {
                return None;
            }
            mask |= 1u128 << leaf;
        }
    }
    Some(mask)
}

fn preset_masks<'a>(d: &'a Defs, g: &Gen) -> Option<&'a PresetMasks> {
    if !g.has_vanilla_preset_biomes() {
        return None;
    }
    g.biome_name_of_leaf(0)?;
    let slot = &d.preset_masks[preset_tag(g.preset) as usize];
    Some(slot.get_or_init(|| {
        let mut struct_masks = vec![None; d.struct_ids.len()];
        for def in d.structures.values() {
            struct_masks[def.idx] = build_biome_mask(g, &def.biomes);
        }
        let mut set_has_any_valid = Vec::with_capacity(d.sets.len());
        let mut all_valid_sets = Vec::with_capacity(d.sets.len());
        let mut ring_preferred_masks = Vec::with_capacity(d.sets.len());
        for (i, meta) in d.set_meta.iter().enumerate() {
            let valid = meta
                .resolved_entries
                .iter()
                .any(|&(sidx, _)| struct_masks[sidx] != Some(0));
            set_has_any_valid.push(valid);
            if valid {
                all_valid_sets.push(i);
            }
            let rmask = match &d.sets[i].placement {
                PlacementDef::Rings {
                    preferred_biomes, ..
                } => build_biome_mask(g, preferred_biomes),
                _ => None,
            };
            ring_preferred_masks.push(rmask);
        }
        let adapting_valid_sets: Vec<usize> = d
            .adapting_sets
            .iter()
            .copied()
            .filter(|&i| set_has_any_valid[i])
            .collect();
        let monument_surrounding_mask = build_biome_mask(g, &d.monument_surrounding);
        PresetMasks {
            struct_masks,
            set_has_any_valid,
            all_valid_sets,
            adapting_valid_sets,
            monument_surrounding_mask,
            ring_preferred_masks,
        }
    }))
}

/// `StructurePlacement`'s base codec record, which **every** placement type composes:
/// `locate_offset`, `frequency_reduction_method`, `frequency`, `salt`, `exclusion_zone`.
/// `StructurePlacement.placementCodec` builds that group once and
/// `RandomSpreadStructurePlacement` / `ConcentricRingsStructurePlacement` each `.and` it
/// with their own fields.
///
/// The two restrictions it carries are the base class's, not the subclass's:
/// `eko.b` (`isStructureChunk`) calls `isPlacementChunk` (the only method either
/// subclass overrides) and then `applyAdditionalChunkRestrictions` /
/// `applyInteractionsWithOtherStructures`, which neither overrides. So a
/// `concentric_rings` set's `frequency` and `exclusion_zone` apply exactly like a
/// `random_spread` one's — which is why they live here instead of on the spread arm.
///
/// `locate_offset` is the `/locate` display offset (`eko.a(dcd)`), not an admission
/// input; it is deliberately not carried until a caller needs it.
struct PlacementBase {
    salt: i32,
    frequency: f32,
    /// `FrequencyReductionMethod` ordinal (`0` default, `1` legacy_type_1,
    /// `2` legacy_type_2, `3` legacy_type_3).
    reducer: u8,
    /// `ExclusionZone`: (other set registry id, chunk count).
    exclusion: Option<(String, i32)>,
}

enum PlacementDef {
    Spread {
        base: PlacementBase,
        spacing: i32,
        separation: i32,
        triangular: bool,
    },
    /// `ConcentricRingsStructurePlacement`: strongholds.
    Rings {
        base: PlacementBase,
        distance: i32,
        spread: i32,
        count: i32,
        preferred_biomes: HashSet<String>,
    },
}

impl PlacementDef {
    /// The base record, the single read path for salt, frequency, reducer and zone.
    fn base(&self) -> &PlacementBase {
        match self {
            PlacementDef::Spread { base, .. } | PlacementDef::Rings { base, .. } => base,
        }
    }
}

struct SetDef {
    placement: PlacementDef,
    entries: Vec<(String, i32)>,
}

struct Defs {
    sets: Vec<SetDef>,
    set_meta: Vec<SetMeta>,
    #[cfg(all(test, megu_vanilla_data))]
    by_id: HashMap<String, usize>,
    structures: HashMap<String, StructureDef>,
    struct_ids: Vec<String>,
    /// Structures of each step, in registry (slot) order.
    by_step: Vec<Vec<String>>,
    /// All set indices `0..sets.len()`.
    all_sets: Vec<usize>,
    /// Sets containing `minecraft:fortress`.
    fortress_sets: Vec<usize>,
    /// Sets with at least one member carrying a `spawn_overrides` entry. Only these
    /// can place a start that changes `getMobsAt`, so a chunk whose window admits
    /// none of them needs no spawn-override index at all.
    override_sets: Vec<usize>,
    /// Every category key some loaded structure overrides. A category absent here
    /// has no override anywhere, which is the cheap answer `getMobsAt` needs before
    /// it touches a chunk index.
    spawn_override_categories: HashSet<String>,
    /// Sets with at least one structure whose `terrain_adaptation` is not `none`.
    /// Only these can contribute a beardifier box, so a chunk whose neighbourhood
    /// admits none of them needs no beardifier at all.
    adapting_sets: Vec<usize>,
    /// The complement of `adapting_sets`, in the same (ascending) set-index order.
    /// Beard resolution must never generate these; the decoration path still needs
    /// them, so the two halves are evaluated separately and merged by set index.
    non_adapting_sets: Vec<usize>,
    /// `#minecraft:required_ocean_monument_surrounding` biome set.
    monument_surrounding: HashSet<String>,
    /// Lazily resolved biome-leaf bitmasks per `NoisePreset` (0=Overworld, 1=Nether, 2=End).
    preset_masks: [std::sync::OnceLock<PresetMasks>; 3],
}

fn step_index(name: &str) -> Option<usize> {
    STRUCTURE_STEPS.iter().position(|v| *v == name)
}

/// The set whose members are all `Kick::Mineshaft` — `minecraft:mineshafts`.
///
/// `mineshaft.rs` reads the same file for its own admission, so this is what makes the
/// exclusion half of that set answerable at all (see `mineshaft_exclusion_admits`).
fn mineshaft_set(d: &Defs) -> Option<usize> {
    d.set_meta.iter().position(|meta| meta.all_mineshaft)
}

/// `StructurePlacement.isStructureChunk`'s exclusion term for the mineshafts set,
/// pushed down into `mineshaft.rs` because `mineshaft` sits below `feature` in
/// `evidence/foundation/module-layers/policy.json`.
///
/// The spread and frequency terms stay in `mineshaft.rs`, which owns them for its own
/// two callers, so this answers the zone alone.
fn mineshaft_exclusion_admits(g: &mut Gen, x: i32, z: i32) -> bool {
    let Some(d) = defs() else {
        return false;
    };
    let Some(set) = mineshaft_set(d) else {
        return false;
    };
    let Some((_, count)) = d.sets[set].placement.base().exclusion.as_ref() else {
        return true;
    };
    let count = *count;
    let Some(other) = d.set_meta[set].exclusion_idx else {
        // The loader drops a set whose zone names no loaded set, so this arm is the
        // fail-closed reading of a load that should not have happened.
        return false;
    };
    let seed = g.wseed();
    !mineshaft::exclusion_forbids(count, x, z, |ox, oz| {
        set_admits(d, g, other, seed, ox, oz, 1)
    })
}

fn defs() -> Option<&'static Defs> {
    static DEFS: std::sync::OnceLock<Option<Defs>> = std::sync::OnceLock::new();
    DEFS.get_or_init(load_defs).as_ref()
}

fn load_defs() -> Option<Defs> {
    let loaded = load_defs_inner();
    if loaded.is_none() {
        // A structure pipeline with no definitions admits nothing, which looks exactly
        // like "no structures in this seed". Say so.
        eprintln!("SPIPE structure definitions did not load");
    }
    loaded
}

fn load_defs_inner() -> Option<Defs> {
    // Structures first: the slot of a structure inside its step is its index in the
    // registry enumeration, which is what `setFeatureSeed(pop, index, step)` uses.
    let mut structure_files: Vec<(String, Vec<u8>)> = Gen::dp_files("structure").into_iter().collect();
    structure_files.sort_by_key(|a| registry_sort_key(&a.0));
    let mut set_files: Vec<(String, Vec<u8>)> = Gen::dp_files("structure_set").into_iter().collect();
    set_files.sort_by_key(|a| registry_sort_key(&a.0));
    load_defs_from_files(&structure_files, &set_files)
}

/// Parse one `worldgen/structure_set` JSON into a `SetDef`.
///
/// Kept separate from the file loop so a single malformed set can be skipped: the
/// old loader's `?` on `placement`/`structures` returned `None` from the whole
/// registry load, which silently disabled every structure in the seed.
fn parse_set(bytes: &[u8]) -> Result<SetDef, String> {
    let j = crate::json::jparse(bytes).ok_or("not valid JSON")?;
    let p = j.get("placement").ok_or("missing `placement`")?;
    let placement_type = p.get("type").map(|v| v.str()).unwrap_or_default();
    // The base record is read once, before the type arm, because both placement types
    // compose it. Each bound is the codec's own (`Codec.floatRange`/`Codec.intRange` in
    // `eko.a`, `ekm.b` and `ekl.b`). A value outside its bound fails
    // `RegistryDataLoader` for the whole structure_set, so it has to fail the parse here
    // rather than load into a set that silently never places.
    let number = |k: &str| p.get(k).map(|v| v.num());
    let ranged = |k: &str, lo: i32, hi: i32| -> Result<i32, String> {
        let v = number(k).ok_or_else(|| format!("missing `{k}`"))? as i32;
        if !(lo..=hi).contains(&v) {
            return Err(format!("`{k}` {v} outside {lo}..={hi}"));
        }
        Ok(v)
    };
    let salt = number("salt").ok_or("missing `salt`")? as i32;
    let frequency = match number("frequency") {
        None => 1.0_f32,
        Some(v) => {
            let value = v as f32;
            if !(0.0..=1.0).contains(&value) {
                return Err(format!("`frequency` {value} outside 0..=1"));
            }
            value
        }
    };
    let reducer = match p
        .get("frequency_reduction_method")
        .map(|v| v.str())
        .unwrap_or("default")
    {
        "default" => 0,
        "legacy_type_1" => 1,
        "legacy_type_2" => 2,
        "legacy_type_3" => 3,
        other => return Err(format!("unknown frequency reducer {other}")),
    };
    // The zone names another set by id; the index is resolved in a second pass, because
    // the sets are enumerated in registry order and the referenced set may not have been
    // parsed yet. `ExclusionZone.chunk_count` is `Codec.intRange(1, 16)`.
    let exclusion = match p.get("exclusion_zone") {
        None => None,
        Some(z) => {
            let other = z.get("other_set").map(|v| v.str()).unwrap_or_default();
            if other.is_empty() {
                return Err("`exclusion_zone` has no `other_set`".into());
            }
            let count = z.get("chunk_count").map(|v| v.num()).unwrap_or(0.0) as i32;
            if !(1..=16).contains(&count) {
                return Err(format!("`chunk_count` {count} outside 1..=16"));
            }
            Some((ns(other), count))
        }
    };
    let base = PlacementBase {
        salt,
        frequency,
        reducer,
        exclusion,
    };
    let placement = match placement_type {
        "minecraft:random_spread" => {
            let spacing = ranged("spacing", 0, 4096)?;
            let separation = ranged("separation", 0, 4096)?;
            // `RandomSpreadStructurePlacement.validate`: "Spacing has to be larger than
            // separation".
            if spacing <= separation {
                return Err("`spacing` has to be larger than `separation`".into());
            }
            PlacementDef::Spread {
                base,
                spacing,
                separation,
                triangular: match p.get("spread_type").map(|v| v.str()).unwrap_or("linear") {
                    "linear" => false,
                    "triangular" => true,
                    other => return Err(format!("unknown spread_type {other}")),
                },
            }
        }
        "minecraft:concentric_rings" => PlacementDef::Rings {
            base,
            distance: ranged("distance", 0, 1023)?,
            spread: ranged("spread", 0, 1023)?,
            count: ranged("count", 1, 4095)?,
            preferred_biomes: p
                .get("preferred_biomes")
                .ok_or("missing `preferred_biomes`")
                .map(|v| biome_set(v, &mut HashSet::new()))?,
        },
        other => return Err(format!("unknown placement {other}")),
    };
    let entries: Vec<(String, i32)> = j
        .get("structures")
        .and_then(|v| v.as_arr())
        .ok_or("missing or invalid `structures`")?
        .iter()
        .filter_map(|e| {
            let structure = ns(e.get("structure")?.str());
            let weight = e.get("weight").map(|v| v.num()).unwrap_or(1.0) as i32;
            Some((structure, weight))
        })
        .collect();
    if entries.is_empty() {
        return Err("`structures` has no usable entries".into());
    }
    Ok(SetDef { placement, entries })
}

/// `Structure.spawn_overrides` (`ejr$c`): `MobCategory` name → `StructureSpawnOverride`.
///
/// The list is `WeightedList<SpawnerData>` and each entry goes through the same
/// `SpawnerData` parser the biome tables use (`p_spawner_data`), so a structure
/// override and a biome table cannot drift apart. A key the codec cannot read fails
/// the *structure*, exactly as `RegistryDataLoader` reports the resource it cannot
/// deserialize; a structure that declares none is an empty map.
fn parse_spawn_overrides(
    structure: &crate::json::J,
) -> Result<HashMap<String, SpawnOverride>, String> {
    let Some(value) = structure.get("spawn_overrides") else {
        return Ok(HashMap::new());
    };
    let crate::json::J::Obj(entries) = value else {
        return Err("`spawn_overrides` is not an object".into());
    };
    let mut out = HashMap::new();
    for (category, entry) in entries {
        let bounding_box = match jstr(entry, "bounding_box").unwrap_or_default().as_str() {
            "full" => OverrideBoundingBox::Full,
            "piece" => OverrideBoundingBox::Piece,
            other => {
                return Err(format!(
                    "`spawn_overrides.{category}.bounding_box` {other:?} is neither full nor piece"
                ))
            }
        };
        let spawns: Vec<SpawnerData> = entry
            .get("spawns")
            .and_then(|v| v.as_arr())
            .ok_or_else(|| format!("`spawn_overrides.{category}.spawns` is not a list"))?
            .iter()
            .filter_map(p_spawner_data)
            .collect();
        out.insert(
            category.clone(),
            SpawnOverride {
                bounding_box,
                spawns,
            },
        );
    }
    Ok(out)
}

/// The loader proper, over already-enumerated `(id, bytes)` pairs so a test can hand
/// it a pack with one broken entry in it.
///
/// Every per-entry failure is a **skip**, never a `None`: native's
/// `RegistryDataLoader` reports the resource it cannot deserialize and keeps the
/// rest of the registry, and this port has to do the same. Before, one malformed
/// structure or structure_set JSON returned `None` from here, which disabled the
/// whole pipeline and was indistinguishable from "this seed has no structures".
///
/// A skipped structure also takes no **slot**: `counts[step]` only advances for an
/// entry that reached `by_step`, so `setFeatureSeed(pop, slot, step)` still numbers
/// the survivors exactly the way the registry enumerates them. With no malformed
/// file the result is bit-identical to the pre-skip loader (pinned by the
/// `vanilla_defs_load_identically` fingerprint test).
fn load_defs_from_files(
    structure_files: &[(String, Vec<u8>)],
    set_files: &[(String, Vec<u8>)],
) -> Option<Defs> {
    let mut counts = [0usize; STRUCTURE_STEPS.len()];
    let mut structures = HashMap::new();
    let mut struct_ids = Vec::new();
    let mut by_step: Vec<Vec<String>> = vec![Vec::new(); STRUCTURE_STEPS.len()];
    for (id, bytes) in structure_files {
        let Some(j) = crate::json::jparse(bytes) else {
            eprintln!("SPIPE skipping malformed structure {id}: not valid JSON");
            continue;
        };
        // 1.21.1 writes `step` on every structure; a missing or unknown one is a
        // parse failure rather than a default step.
        let Some(step) = j.get("step").map(|v| v.str()).and_then(step_index) else {
            eprintln!("SPIPE skipping malformed structure {id}: missing or unknown `step`");
            continue;
        };
        let ty = j.get("type").map(|v| v.str().to_owned()).unwrap_or_default();
        let adjustment = j
            .get("terrain_adaptation")
            .and_then(|v| BeardAdjustment::parse(v.str()))
            .unwrap_or(BeardAdjustment::None);
        let biomes = j
            .get("biomes")
            .map(|v| biome_set(v, &mut HashSet::new()))
            .unwrap_or_default();
        let spawn_overrides = match parse_spawn_overrides(&j) {
            Ok(map) => map,
            Err(why) => {
                eprintln!("SPIPE skipping malformed structure {id}: {why}");
                continue;
            }
        };
        let (kick, template) = match ty.as_str() {
            "minecraft:mineshaft" => (Kick::Mineshaft, None),
            "minecraft:igloo"
            | "minecraft:nether_fossil"
            | "minecraft:shipwreck"
            | "minecraft:ocean_ruin"
            | "minecraft:ruined_portal" => match structure_template::parse_structure(&j) {
                Ok(kind) => (Kick::Template, Some(kind)),
                Err(why) => {
                    eprintln!("SPIPE skipping malformed structure {id}: template payload {why}");
                    continue;
                }
            },
            "minecraft:buried_treasure" => {
                (Kick::SinglePiece(SinglePieceKind::BuriedTreasure), None)
            }
            "minecraft:swamp_hut" => (Kick::SinglePiece(SinglePieceKind::SwampHut), None),
            "minecraft:desert_pyramid" => {
                (Kick::SinglePiece(SinglePieceKind::DesertPyramid), None)
            }
            "minecraft:jungle_temple" => (Kick::SinglePiece(SinglePieceKind::JungleTemple), None),
            "minecraft:jigsaw" => (Kick::Jigsaw, None),
            "minecraft:end_city" => (Kick::Wave3a(Wave3aKind::EndCity), None),
            "minecraft:woodland_mansion" => (Kick::Wave3a(Wave3aKind::Mansion), None),
            "minecraft:fortress" => (Kick::Wave3a(Wave3aKind::Fortress), None),
            "minecraft:ocean_monument" => (Kick::Wave3a(Wave3aKind::Monument), None),
            "minecraft:stronghold" => (Kick::Wave3a(Wave3aKind::Stronghold), None),
            other => {
                eprintln!("SPIPE skipping malformed structure {id}: unknown type {other}");
                continue;
            }
        };
        // The slot is taken last, so an entry that never made it into `by_step`
        // cannot shift the numbering of the ones after it.
        let slot = counts[step];
        counts[step] += 1;
        let idx = struct_ids.len();
        struct_ids.push(id.clone());
        by_step[step].push(id.clone());
        structures.insert(
            id.clone(),
            StructureDef {
                idx,
                kick,
                template,
                step,
                slot,
                adjustment,
                biomes,
                spawn_overrides,
            },
        );
    }
    // Structure sets, in the same registry enumeration order.
    let mut parsed: Vec<(String, SetDef)> = Vec::new();
    for (id, bytes) in set_files {
        match parse_set(bytes) {
            Ok(set) => parsed.push((id.clone(), set)),
            Err(why) => eprintln!("SPIPE skipping malformed structure_set {id}: {why}"),
        }
    }
    // `ExclusionZone.otherSet` is a `ResourceKey<StructureSet>` the registry resolves
    // while loading, so a set naming a set the registry does not hold never joins it.
    // Dropping one set can orphan another, so this resolves to a fixpoint instead of
    // once — and each drop is reported, because the alternative is an exclusion zone
    // that silently forbids every chunk the referring set could ever place.
    loop {
        let known: HashSet<String> = parsed.iter().map(|(id, _)| id.clone()).collect();
        let mut orphaned = false;
        parsed.retain(|(id, set)| {
            let unresolved = set
                .placement
                .base()
                .exclusion
                .as_ref()
                .is_some_and(|(other, _)| !known.contains(other));
            if unresolved {
                eprintln!(
                    "SPIPE skipping structure_set {id}: `exclusion_zone` names no loaded set"
                );
                orphaned = true;
            }
            !unresolved
        });
        if !orphaned {
            break;
        }
    }
    let mut sets = Vec::new();
    let mut by_id = HashMap::new();
    for (id, set) in parsed {
        by_id.insert(id, sets.len());
        sets.push(set);
    }
    if crate::trace_env::env_flag!("SPIPE_TRACE") {
        eprintln!(
            "SPIPE defs: {} sets, {} structures, by_step {:?}",
            sets.len(),
            structures.len(),
            by_step.iter().map(|v| v.len()).collect::<Vec<_>>()
        );
    }
    let is_adapting: Vec<bool> = sets
        .iter()
        .map(|set| {
            set.entries.iter().any(|(id, _)| {
                structures
                    .get(id)
                    .is_some_and(|def| def.adjustment != BeardAdjustment::None)
            })
        })
        .collect();
    let adapting_sets: Vec<usize> = is_adapting
        .iter()
        .enumerate()
        .filter_map(|(i, &yes)| yes.then_some(i))
        .collect();
    let non_adapting_sets: Vec<usize> = is_adapting
        .iter()
        .enumerate()
        .filter_map(|(i, &yes)| (!yes).then_some(i))
        .collect();
    let monument_surrounding =
        resource("tags/worldgen/biome", "minecraft:required_ocean_monument_surrounding")
            .and_then(|j| j.get("values").map(|v| biome_set(v, &mut HashSet::new())))
            .unwrap_or_default();
    let set_meta: Vec<SetMeta> = sets
        .iter()
        .map(|set| {
            let all_mineshaft = set.entries.iter().all(|(id, _)| {
                structures
                    .get(id)
                    .is_some_and(|def| def.kick == Kick::Mineshaft)
            });
            let exclusion_idx = set
                .placement
                .base()
                .exclusion
                .as_ref()
                .and_then(|(other, _)| by_id.get(other).copied());
            let resolved_entries: Vec<(usize, i32)> = set
                .entries
                .iter()
                .filter_map(|(id, w)| structures.get(id).map(|def| (def.idx, *w)))
                .collect();
            let total_weight = resolved_entries.iter().map(|(_, w)| *w).sum();
            SetMeta {
                all_mineshaft,
                exclusion_idx,
                resolved_entries,
                total_weight,
            }
        })
        .collect();
    let all_sets: Vec<usize> = (0..sets.len()).collect();
    let fortress_sets: Vec<usize> = sets
        .iter()
        .enumerate()
        .filter_map(|(index, set)| {
            set.entries
                .iter()
                .any(|(id, _)| id == "minecraft:fortress")
                .then_some(index)
        })
        .collect();
    // A start can only change `getMobsAt` when its structure declares an override, so
    // the position query scans the sets that can place one of those and short-circuits
    // on the category being overridden at all. Both are read off the loaded data, never
    // a structure list.
    let override_sets: Vec<usize> = sets
        .iter()
        .enumerate()
        .filter_map(|(index, set)| {
            set.entries
                .iter()
                .any(|(id, _)| {
                    structures
                        .get(id)
                        .is_some_and(|def| !def.spawn_overrides.is_empty())
                })
                .then_some(index)
        })
        .collect();
    let spawn_override_categories: HashSet<String> = structures
        .values()
        .flat_map(|def| def.spawn_overrides.keys().cloned())
        .collect();
    // `mineshaft.rs` owns the spread/frequency half of its own admission (`/locate`
    // and `Kick::Mineshaft` both call `mineshaft::admit`), but it cannot evaluate an
    // `exclusion_zone`: that names another structure set. Hand it the query instead of
    // letting it keep a panicking `assert!(exclusion_zone.is_none())`.
    mineshaft::register_exclusion_admission(mineshaft_exclusion_admits);
    Some(Defs {
        sets,
        set_meta,
        #[cfg(all(test, megu_vanilla_data))]
        by_id,
        structures,
        struct_ids,
        by_step,
        all_sets,
        fortress_sets,
        override_sets,
        spawn_override_categories,
        adapting_sets,
        non_adapting_sets,
        monument_surrounding,
        preset_masks: [
            std::sync::OnceLock::new(),
            std::sync::OnceLock::new(),
            std::sync::OnceLock::new(),
        ],
    })
}

// ---------------------------------------------------------------- admission

fn preset_tag(preset: worldgen::NoisePreset) -> u8 {
    match preset {
        worldgen::NoisePreset::Overworld => 0,
        worldgen::NoisePreset::Nether => 1,
        worldgen::NoisePreset::End => 2,
    }
}

#[cfg(all(test, megu_vanilla_data))]
type RingSetMap = HashMap<(u64, u8, usize), std::sync::Arc<HashSet<(i32, i32)>>>;
type RingCandidateMap = HashMap<(u64, u8, usize), std::sync::Arc<Vec<((i32, i32), u64)>>>;

thread_local! {
    /// Cached relocated stronghold chunks per `(seed, preset_tag, set_index)` — the eager,
    /// all-128 view. Tests and any caller that must enumerate every ring use this; admission
    /// checks use the lazy per-index path below instead.
    #[cfg(all(test, megu_vanilla_data))]
    static RING_CACHE: std::cell::RefCell<RingSetMap> =
        std::cell::RefCell::new(HashMap::new());
    /// The cheap, pure candidate list `(candidate chunk, child RNG state)` per ring set.
    /// Building it costs a few LCG draws and **no** biome lookups.
    static RING_CANDIDATES: std::cell::RefCell<RingCandidateMap> =
        std::cell::RefCell::new(HashMap::new());
}

/// The ring placement parameters, or `None` outside an Overworld concentric-ring set.
fn ring_params<'a>(d: &'a Defs, g: &Gen, set: usize) -> Option<(i32, i32, i32, &'a HashSet<String>)> {
    if g.preset != worldgen::NoisePreset::Overworld {
        return None;
    }
    match &d.sets[set].placement {
        PlacementDef::Rings {
            distance,
            spread,
            count,
            preferred_biomes,
            ..
        } => Some((*distance, *spread, *count, preferred_biomes)),
        _ => None,
    }
}

/// The cheap candidate list for one ring set, cached by its pure key.
fn ring_candidates_cached(
    d: &Defs,
    g: &Gen,
    set: usize,
) -> std::sync::Arc<Vec<((i32, i32), u64)>> {
    let key = (g.wseed(), preset_tag(g.preset), set);
    if let Some(v) = RING_CANDIDATES.with(|c| c.borrow().get(&key).cloned()) {
        return v;
    }
    // `concentric_rings` delegates to `concentric_ring_candidates`; recording the child
    // state in its callback recovers the exact candidate list without a biome lookup.
    // Routing through `mineshaft`'s re-export keeps `feature`'s source-edge ratchet intact.
    let mut candidates = Vec::new();
    if let Some((distance, spread, count, _)) = ring_params(d, g, set) {
        let _ = mineshaft::concentric_rings(g.wseed(), distance, spread, count, |candidate, rng| {
            candidates.push((candidate, rng.state48()));
            None
        });
    }
    let arc = std::sync::Arc::new(candidates);
    RING_CANDIDATES.with(|c| {
        let mut map = c.borrow_mut();
        if map.len() > 16 {
            map.clear();
        }
        map.insert(key, arc.clone());
    });
    arc
}

/// Resolve one ring index's biome relocation, without the eager all-128 scan.
///
/// The biome search is seeded with `last = None` for this index alone; the unit test
/// `lazy_ring_indices_match_eager_concentric_rings` checks all 128 against the eager
/// path (which threads one `last` across the whole loop).
fn ring_chunk_i_uncached(d: &Defs, g: &mut Gen, set: usize, i: i32) -> (i32, i32) {
    let Some((_, _, _, preferred_biomes)) = ring_params(d, g, set) else {
        return (i32::MIN, i32::MIN);
    };
    let Some(&(candidate, child_state)) = ring_candidates_cached(d, g, set).get(i as usize) else {
        return (i32::MIN, i32::MIN);
    };
    let mut child = crate::generation_math::Lcg::from_raw_state(child_state);
    if let Some(mask) = preset_masks(d, g).and_then(|pm| pm.ring_preferred_masks[set]) {
        return mineshaft::concentric_rings_target(
            candidate,
            &mut child,
            112,
            |qx, qy, qz| g.biome_quart(qx, qy, qz, None),
            |b| b.is_some_and(|(_, leaf)| usize::from(leaf) < 128 && (mask & (1u128 << leaf)) != 0),
        )
        .unwrap_or(candidate);
    }
    let preferred: HashSet<u16> = preferred_biomes
        .iter()
        .filter_map(|name| g.biome_leaf_of_name(name))
        .collect();
    mineshaft::concentric_rings_target(
        candidate,
        &mut child,
        112,
        |qx, qy, qz| g.biome_quart(qx, qy, qz, None),
        |b| b.is_some_and(|(_, leaf)| preferred.contains(&leaf)),
    )
    .unwrap_or(candidate)
}

/// One resolved ring index, single-flight inside a round and shared bounded-flight otherwise.
fn ring_chunk_i(d: &Defs, g: &mut Gen, set: usize, i: i32) -> (i32, i32) {
    let key = (g.wseed(), preset_tag(g.preset), set, i);
    if let Some(cache) = g.starts_round.and_then(round_cache) {
        let token = crate::worldgen::flight_token(RING_I_FLIGHT_DOMAIN, &key);
        return cache.ring_i.get_or_build(key, token, || ring_chunk_i_uncached(d, g, set, i));
    }
    let fkey = (std::sync::Arc::as_ptr(&g.data) as usize, key.0, key.1, key.2, key.3);
    let token = crate::worldgen::flight_token(RING_I_FLIGHT_DOMAIN, &fkey);
    fallback_ring_i().get_or_build(fkey, token, || ring_chunk_i_uncached(d, g, set, i))
}

/// `ConcentricRingsStructurePlacement`'s candidate-to-relocation bound, in chunks: the
/// preferred-biome search covers a 112-block radius on each axis, and
/// `concentric_rings_target` floors `±112` blocks into `±7` chunks.
const RING_RELOCATE_CHUNKS: i32 = 7;

/// The ring indices that can relocate onto a chunk within `radius` of `(x, z)`.
///
/// A candidate farther than `radius + RING_RELOCATE_CHUNKS` cannot reach the window, so
/// admission and `/locate` resolve the handful of rings near the query and leave the
/// other ~120 of the 128 candidates unresolved — those never touch a biome.
fn ring_candidate_indices(
    candidates: &[((i32, i32), u64)],
    x: i32,
    z: i32,
    radius: i32,
) -> impl Iterator<Item = i32> + '_ {
    let reach = radius.saturating_add(RING_RELOCATE_CHUNKS);
    candidates
        .iter()
        .enumerate()
        .filter_map(move |(i, &((cx, cz), _))| {
            ((cx - x).abs() <= reach && (cz - z).abs() <= reach).then_some(i as i32)
        })
}

/// Does any ring of `set` relocate to `(x, z)`? Only the candidate list is consulted: a
/// ring is admitted by the chunk its biome relocation lands on, never by the candidate
/// itself, so an eager candidate-only set would miss every relocated stronghold.
fn ring_admit(d: &Defs, g: &mut Gen, set: usize, x: i32, z: i32) -> bool {
    let candidates = ring_candidates_cached(d, g, set);
    for i in ring_candidate_indices(candidates.as_slice(), x, z, 0) {
        if ring_chunk_i(d, g, set, i) == (x, z) {
            return true;
        }
    }
    false
}

#[cfg(all(test, megu_vanilla_data))]
fn ring_chunks(d: &Defs, g: &mut Gen, set: usize) -> std::sync::Arc<HashSet<(i32, i32)>> {
    let seed = g.wseed();
    let tag = preset_tag(g.preset);
    let key = (seed, tag, set);
    if let Some(cache) = g.starts_round.and_then(round_cache) {
        let token = crate::worldgen::flight_token(RINGS_FLIGHT_DOMAIN, &key);
        return cache
            .rings
            .get_or_build(key, token, || std::sync::Arc::new(ring_chunks_uncached(d, g, set)));
    }
    if let Some(cached) = RING_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return cached;
    }
    let arc = std::sync::Arc::new(ring_chunks_uncached(d, g, set));
    RING_CACHE.with(|c| {
        let mut map = c.borrow_mut();
        if map.len() > 64 {
            map.clear();
        }
        map.insert(key, arc.clone());
    });
    arc
}

/// [`ring_chunks`]'s computation, without the caches: the eager concentric-ring scan,
/// which reads the biome quart sweep for all 128 candidates and threads one `last`
/// hint across them. Kept as the reference the lazy path is tested against.
#[cfg(all(test, megu_vanilla_data))]
fn ring_chunks_uncached(d: &Defs, g: &mut Gen, set: usize) -> HashSet<(i32, i32)> {
    let seed = g.wseed();
    if g.preset != worldgen::NoisePreset::Overworld {
        HashSet::new()
    } else if let PlacementDef::Rings {
        distance,
        spread,
        count,
        preferred_biomes,
        ..
    } = &d.sets[set].placement
    {
        let preferred: HashSet<u16> = preferred_biomes
            .iter()
            .filter_map(|name| g.biome_leaf_of_name(name))
            .collect();
        let mut last: Option<u16> = None;
        mineshaft::concentric_rings(seed, *distance, *spread, *count, |candidate, rng| {
            mineshaft::concentric_rings_target(
                candidate,
                rng,
                112,
                |qx, qy, qz| {
                    let res = g.biome_quart(qx, qy, qz, last);
                    if let Some((_, leaf)) = res {
                        last = Some(leaf);
                    }
                    res
                },
                |b| b.is_some_and(|(_, leaf)| preferred.contains(&leaf)),
            )
        })
        .unwrap_or_default()
        .into_iter()
        .collect()
    } else {
        HashSet::new()
    }
}

/// A `random_spread` region cell: `Math.floorDiv(chunk, spacing)`.
///
/// A cell and the chunk it can place are different coordinate spaces that both read as
/// `(i32, i32)`, and dividing a cell a second time is silently plausible — it just lands
/// in another cell, so every candidate misses. Chunk→cell goes through
/// [`RegionCell::of_chunk`] and cell→chunk through [`potential_chunk_from_cell`]; those
/// two are the only edges between the spaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RegionCell {
    x: i32,
    z: i32,
}

impl RegionCell {
    /// The cell that owns chunk `(x, z)`. `Math.floorDiv` is `div_euclid`, so negative
    /// chunks land in the same cell the native code puts them in. `spacing` must be
    /// positive: [`mineshaft::spread_placement`] is what rejects the others.
    fn of_chunk(spacing: i32, x: i32, z: i32) -> Self {
        Self {
            x: x.div_euclid(spacing),
            z: z.div_euclid(spacing),
        }
    }
}

/// `RandomSpreadStructurePlacement.getPotentialStructureChunk`: the single chunk the cell
/// `(cell_x, cell_z)` can place, from the placement's own seeded draw.
///
/// The candidate generator takes a *chunk* and floors it back into its cell, so the cell
/// reaches it as `cell * spacing` (its chunk-space origin). Handing a cell straight to
/// the generator divides twice — `cell / spacing` is a real, plausible cell — which is
/// exactly how `/locate` came to miss every `random_spread` set.
fn potential_chunk_from_cell(
    cell_x: i32,
    cell_z: i32,
    spacing: i32,
    spread: mineshaft::SpreadPlacement,
    seed: u64,
) -> (i32, i32) {
    spread.candidate(
        seed,
        cell_x.wrapping_mul(spacing),
        cell_z.wrapping_mul(spacing),
    )
}

/// `RandomSpreadStructurePlacement.isPlacementChunk`: is this chunk the set's own
/// candidate chunk? No frequency, no exclusion.
fn candidate_admits(d: &Defs, set: usize, seed: u64, x: i32, z: i32) -> bool {
    let PlacementDef::Spread {
        spacing,
        separation,
        triangular,
        ..
    } = &d.sets[set].placement
    else {
        return false;
    };
    let salt = d.sets[set].placement.base().salt;
    let Some(spread) = mineshaft::spread_placement(*spacing, *separation, salt, *triangular) else {
        return false;
    };
    // Native `isPlacementChunk`: floor the chunk into its cell, recompute that cell's one
    // candidate, and require it to be this chunk.
    let cell = RegionCell::of_chunk(*spacing, x, z);
    potential_chunk_from_cell(cell.x, cell.z, *spacing, spread, seed) == (x, z)
}

/// `isPlacementChunk` for either placement type: the candidate test of a spread set, the
/// ring candidate list of a concentric-rings set.
///
/// Only the ring arm reads the generator — its chunks are the biome-relocated candidates.
fn placement_chunk_admits(d: &Defs, g: &mut Gen, set: usize, seed: u64, x: i32, z: i32) -> bool {
    match &d.sets[set].placement {
        PlacementDef::Spread { .. } => candidate_admits(d, set, seed, x, z),
        PlacementDef::Rings { .. } => ring_admit(d, g, set, x, z),
    }
}

/// Remainder of [`set_admits`] once `placement_chunk_admits(d, g, set, seed, x, z)` is
/// already known to hold: checks the frequency reducer and any exclusion zone.
fn set_admits_after_candidate(
    d: &Defs,
    g: &mut Gen,
    set: usize,
    seed: u64,
    x: i32,
    z: i32,
    depth: u32,
) -> bool {
    let base = d.sets[set].placement.base();
    if !mineshaft::frequency_allows(base.reducer, seed, base.salt, x, z, base.frequency) {
        return false;
    }
    let Some((_, count)) = base.exclusion.as_ref() else {
        return true;
    };
    let count = *count;
    let Some(other) = d.set_meta[set].exclusion_idx else {
        // A zone naming an unloaded set is dropped at load (`load_defs_from_files`), so
        // this arm is the fail-closed reading of a load that should not have happened.
        return false;
    };
    if depth + 1 > 2 {
        return true;
    }
    // When the excluded set is a `random_spread` placement (e.g. `villages` for
    // `pillager_outposts`), only the 1..=4 grid cells overlapping `[x-count..=x+count,
    // z-count..=z+count]` can possibly pass `candidate_admits`, avoiding a `(2*count+1)^2`
    // (441-chunk) scan.
    if let PlacementDef::Spread {
        spacing,
        separation,
        triangular,
        ..
    } = &d.sets[other].placement
    {
        if *spacing <= 0 {
            return true;
        }
        let other_salt = d.sets[other].placement.base().salt;
        let Some(spread) =
            mineshaft::spread_placement(*spacing, *separation, other_salt, *triangular)
        else {
            return true;
        };
        let gx0 = (x - count).div_euclid(*spacing);
        let gx1 = (x + count).div_euclid(*spacing);
        let gz0 = (z - count).div_euclid(*spacing);
        let gz1 = (z + count).div_euclid(*spacing);
        for gx in gx0..=gx1 {
            for gz in gz0..=gz1 {
                let (ox, oz) = potential_chunk_from_cell(gx, gz, *spacing, spread, seed);
                if (ox - x).abs() <= count
                    && (oz - z).abs() <= count
                    && set_admits_after_candidate(d, g, other, seed, ox, oz, depth + 1)
                {
                    return false;
                }
            }
        }
        return true;
    }
    !mineshaft::exclusion_forbids(count, x, z, |ox, oz| {
        set_admits(d, g, other, seed, ox, oz, depth + 1)
    })
}

/// `StructurePlacement.isStructureChunk` for one set, including the exclusion zone.
///
/// This is the **only** admission function: decoration, beard resolution and the tests
/// all read it, so a test cannot exercise an admission the chunk generator never uses.
fn set_admits(d: &Defs, g: &mut Gen, set: usize, seed: u64, x: i32, z: i32, depth: u32) -> bool {
    if depth > 2 {
        // The exclusion graph is shallow in 1.21.1 (one set points at another); a longer
        // chain is a data cycle, and refusing the level is the fail-closed read.
        return false;
    }
    if !placement_chunk_admits(d, g, set, seed, x, z) {
        return false;
    }
    set_admits_after_candidate(d, g, set, seed, x, z, depth)
}

/// The chunks in the ±8 window of `(cx, cz)` admitted by any of `sets`, as a (possibly
/// duplicated, unsorted) list. Callers must `sort_unstable(); dedup();` — sorting
/// `(x, z)` tuples recovers the exact row-major encounter order of the old
/// `for x { for z { .. } }` scan, which fixes floating-point summation order in
/// `compute_beardifier` and the reference insertion order in `References::collect`.
fn window_admitted_chunks(
    d: &Defs,
    g: &mut Gen,
    sets: &[usize],
    cx: i32,
    cz: i32,
) -> Vec<(i32, i32)> {
    let mut out = Vec::new();
    let seed = g.wseed();
    for &set in sets {
        let salt = d.sets[set].placement.base().salt;
        match &d.sets[set].placement {
            PlacementDef::Spread {
                spacing,
                separation,
                triangular,
                ..
            } => {
                if *spacing <= 0 {
                    continue;
                }
                let Some(spread) =
                    mineshaft::spread_placement(*spacing, *separation, salt, *triangular)
                else {
                    continue;
                };
                // A spread candidate of cell (gx, gz) lies in
                // [gx*spacing, gx*spacing + spacing - 1]; div_euclid is Math.floorDiv,
                // so this is exactly the set of cells whose range meets the window.
                let gx0 = (cx - 8).div_euclid(*spacing);
                let gx1 = (cx + 8).div_euclid(*spacing);
                let gz0 = (cz - 8).div_euclid(*spacing);
                let gz1 = (cz + 8).div_euclid(*spacing);
                for gx in gx0..=gx1 {
                    for gz in gz0..=gz1 {
                        let (x, z) = potential_chunk_from_cell(gx, gz, *spacing, spread, seed);
                        if (x - cx).abs() > 8 || (z - cz).abs() > 8 {
                            continue;
                        }
                        if set_admits_after_candidate(d, g, set, seed, x, z, 0) {
                            out.push((x, z));
                        }
                    }
                }
            }
            PlacementDef::Rings { .. } => {
                let candidates = ring_candidates_cached(d, g, set);
                for i in ring_candidate_indices(candidates.as_slice(), cx, cz, 8) {
                    let (rx, rz) = ring_chunk_i(d, g, set, i);
                    // `set_admits`, not the bare ring chunk: a `concentric_rings` set can
                    // carry a base frequency reducer or exclusion zone too, and this list
                    // is read as "the chunks this set admits".
                    if (rx - cx).abs() <= 8
                        && (rz - cz).abs() <= 8
                        && set_admits(d, g, set, seed, rx, rz, 0)
                    {
                        out.push((rx, rz));
                    }
                }
            }
        }
    }
    out
}

/// Union of `window_admitted_chunks` over a bounding box `[x0..=x1] x [z0..=z1]`,
/// scanning each placement grid cell and ring candidate once instead of once per
/// chunk in the batch.
fn window_admitted_chunks_box(
    d: &Defs,
    g: &mut Gen,
    sets: &[usize],
    x0: i32,
    x1: i32,
    z0: i32,
    z1: i32,
) -> Vec<(i32, i32)> {
    let mut out = Vec::new();
    let seed = g.wseed();
    let bx0 = x0 - 8;
    let bx1 = x1 + 8;
    let bz0 = z0 - 8;
    let bz1 = z1 + 8;
    let reach = 8i32.saturating_add(RING_RELOCATE_CHUNKS);
    for &set in sets {
        let salt = d.sets[set].placement.base().salt;
        match &d.sets[set].placement {
            PlacementDef::Spread {
                spacing,
                separation,
                triangular,
                ..
            } => {
                if *spacing <= 0 {
                    continue;
                }
                let Some(spread) =
                    mineshaft::spread_placement(*spacing, *separation, salt, *triangular)
                else {
                    continue;
                };
                let gx0 = bx0.div_euclid(*spacing);
                let gx1 = bx1.div_euclid(*spacing);
                let gz0 = bz0.div_euclid(*spacing);
                let gz1 = bz1.div_euclid(*spacing);
                for gx in gx0..=gx1 {
                    for gz in gz0..=gz1 {
                        let (x, z) = potential_chunk_from_cell(gx, gz, *spacing, spread, seed);
                        if x < bx0 || x > bx1 || z < bz0 || z > bz1 {
                            continue;
                        }
                        if set_admits_after_candidate(d, g, set, seed, x, z, 0) {
                            out.push((x, z));
                        }
                    }
                }
            }
            PlacementDef::Rings { .. } => {
                let candidates = ring_candidates_cached(d, g, set);
                for (i, &((cx, cz), _)) in candidates.iter().enumerate() {
                    if cx < x0 - reach || cx > x1 + reach || cz < z0 - reach || cz > z1 + reach {
                        continue;
                    }
                    let (rx, rz) = ring_chunk_i(d, g, set, i as i32);
                    if rx >= bx0
                        && rx <= bx1
                        && rz >= bz0
                        && rz <= bz1
                        && set_admits(d, g, set, seed, rx, rz, 0)
                    {
                        out.push((rx, rz));
                    }
                }
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

// ---------------------------------------------------------------- starts

pub(crate) enum StartPieces {
    Mineshaft(Box<mineshaft::Start>),
    Template { pieces: Vec<Piece> },
    BuriedTreasure(mineshaft::BuriedTreasurePiece),
    SwampHut(mineshaft::SwampHutPiece),
    DesertPyramid(mineshaft::DesertPyramidPiece),
    JungleTemple(mineshaft::JungleTemplePiece),
    Fortress {
        pieces: Vec<mineshaft::FortressPiece>,
        loots: mineshaft::LootMap,
    },
    Monument {
        layout: Box<mineshaft::MonumentLayout>,
        loots: mineshaft::LootMap,
    },
    Stronghold(Box<mineshaft::StrongholdStart>),
    EndCity {
        pieces: Vec<structure_template::TemplatePiece>,
    },
    Mansion {
        pieces: Vec<structure_template::TemplatePiece>,
    },
    Jigsaw {
        pieces: Vec<JigsawPiece>,
    },
}

pub(crate) struct Start {
    pub(crate) structure: String,
    /// The chunk the start belongs to (`ChunkPos` of `StructureStart`).
    pub(crate) key: (i32, i32),
    pub(crate) bbox: BB,
    /// `Structure.GenerationStub.position()`: the piece placement anchor.
    pub(crate) stub: (i32, i32, i32),
    pub(crate) pieces: StartPieces,
}

impl Start {
    fn intersects_chunk(&self, cx: i32, cz: i32) -> bool {
        let (x0, z0) = (cx << 4, cz << 4);
        bb_intersects(&self.bbox, &[x0, i32::MIN / 2, z0, x0 + 15, i32::MAX / 2, z0 + 15])
    }

    /// `ScatteredFeaturePiece.heightPosition` (`ejp.d`) with the box its resolution moved, or
    /// `None` for the piece families that carry no such state.
    ///
    /// 1.21.1 has exactly three `ScatteredFeaturePiece` subclasses — `SwampHutPiece`,
    /// `DesertPyramidPiece`, `JungleTemplePiece` — and the port owns all three. Vanilla resolves
    /// their ground height inside `postProcess` and keeps it for the piece's whole lifetime;
    /// `BuriedTreasurePiece` (also `SinglePieceStructure`) extends `StructurePiece` directly and
    /// carries nothing of the sort.
    fn scattered_resolution(&self) -> Option<ScatteredResolution> {
        match &self.pieces {
            StartPieces::SwampHut(piece) => Some(ScatteredResolution {
                h_pos: piece.height_state.h_pos,
                bounds: piece.bounds,
            }),
            StartPieces::DesertPyramid(piece) => Some(ScatteredResolution {
                h_pos: piece.height_state.h_pos,
                bounds: piece.bounds,
            }),
            StartPieces::JungleTemple(piece) => Some(ScatteredResolution {
                h_pos: piece.height_state.h_pos,
                bounds: piece.bounds,
            }),
            _ => None,
        }
    }

    /// Restore the resolution an earlier chunk claimed for this piece: `heightPosition` plus the
    /// box `BoundingBox.move` produced. `StructureStart.getBoundingBox()` is
    /// `PiecesContainer.calculateBoundingBox()`, the live union of the pieces, so a single-piece
    /// scattered start's cached union follows its piece.
    fn set_scattered_resolution(&mut self, resolution: ScatteredResolution) {
        match &mut self.pieces {
            StartPieces::SwampHut(piece) => {
                piece.height_state.h_pos = resolution.h_pos;
                piece.bounds = resolution.bounds;
            }
            StartPieces::DesertPyramid(piece) => {
                piece.height_state.h_pos = resolution.h_pos;
                piece.bounds = resolution.bounds;
            }
            StartPieces::JungleTemple(piece) => {
                piece.height_state.h_pos = resolution.h_pos;
                piece.bounds = resolution.bounds;
            }
            _ => return,
        }
        self.bbox = resolution.bounds;
    }
}

/// A `ScatteredFeaturePiece`'s resolved ground height together with the `BoundingBox` that one
/// resolution moved.
///
/// Vanilla resolves it in the first `postProcess` the piece runs and early-returns on it
/// afterwards: `ejp.a(LevelAccessor,int)` (`updateHeightPositionToLowestGroundHeight`) @0-8 and
/// `ejp.a(LevelAccessor,BoundingBox,int)` (`updateAverageGroundHeight`) @0-8 both open with
/// `if (this.heightPosition >= 0) return true`, and `ejp.a(StructurePieceSerializationContext,
/// CompoundTag)` @30-37 persists the field as NBT `HPos`. Both writers store the height and then
/// move the box by `heightPosition - boundingBox.minY() + yOffset` (@122-151 / @128-162), so the
/// moved box is part of the same once-per-lifetime fact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ScatteredResolution {
    h_pos: i32,
    bounds: BB,
}

fn bb_intersects(a: &BB, b: &BB) -> bool {
    a[0] <= b[3] && a[3] >= b[0] && a[1] <= b[4] && a[4] >= b[1] && a[2] <= b[5] && a[5] >= b[2]
}

/// `StructurePiece.isCloseToChunk`: the box reaches within `distance` of the chunk.
fn bb_close_to_chunk(bb: &BB, cx: i32, cz: i32, distance: i32) -> bool {
    let (x0, z0) = (cx << 4, cz << 4);
    bb_intersects(
        bb,
        &[
            x0 - distance,
            i32::MIN / 2,
            z0 - distance,
            x0 + 15 + distance,
            i32::MAX / 2,
            z0 + 15 + distance,
        ],
    )
}

fn bb_encapsulate(a: &mut BB, b: &BB) {
    for i in 0..3 {
        a[i] = a[i].min(b[i]);
        a[i + 3] = a[i + 3].max(b[i + 3]);
    }
}

fn union_bb(boxes: impl IntoIterator<Item = BB>) -> Option<BB> {
    let mut out = [i32::MAX; 6];
    out[3..].fill(i32::MIN);
    let mut any = false;
    for b in boxes {
        bb_encapsulate(&mut out, &b);
        any = true;
    }
    any.then_some(out)
}

thread_local! {
    /// `StructureTemplateManager.getOrCreate`: the native manager caches templates
    /// per world; this is the same cache, kept off the generator (whose layer may
    /// not name `Templates`). Held behind `Rc` so a nested generation reads the
    /// same cache: a structure's world query can resolve the beardifier, which
    /// generates the neighbouring chunks' starts and reaches this cache again
    /// (see the `Templates` note on the nether-decoration panic).
    static TEMPLATES: std::cell::RefCell<Option<std::rc::Rc<Templates>>> = const { std::cell::RefCell::new(None) };
}

fn with_templates<R>(f: impl FnOnce(&Templates) -> R) -> R {
    let templates = TEMPLATES.with(|slot| {
        let mut held = slot.borrow_mut();
        std::rc::Rc::clone(held.get_or_insert_with(|| {
            std::rc::Rc::new(Templates::new(|id| Gen::dp_resource("structure", id, "nbt")))
        }))
        // the cell borrow ends here, so a nested `with_templates` can take it
    });
    f(&templates)
}

#[cfg(all(test, megu_vanilla_data))]
fn valid_biome(g: &mut Gen, allowed: &HashSet<String>, pos: (i32, i32, i32)) -> bool {
    valid_biome_fast(g, allowed, None, pos)
}

fn valid_biome_fast(
    g: &mut Gen,
    allowed: &HashSet<String>,
    mask: Option<u128>,
    pos: (i32, i32, i32),
) -> bool {
    if allowed.is_empty() {
        return true;
    }
    if mask == Some(0) {
        return false;
    }
    // Structure.isValidBiome samples the noise source at QuartPos.fromBlock,
    // without the Voronoi zoom used by LevelReader.getBiome.
    if let Some((_, leaf)) = g.biome_quart(pos.0 >> 2, pos.1 >> 2, pos.2 >> 2, None) {
        if let Some(m) = mask {
            if usize::from(leaf) < 128 {
                return (m & (1u128 << leaf)) != 0;
            }
        }
        return g
            .biome_name_of_leaf(leaf)
            .is_some_and(|name| allowed.contains(&name));
    }
    // Synthetic generators may have no noise-biome source.
    let Some(biome) = FC::new(g).biome(pos.0, pos.1, pos.2) else {
        return false;
    };
    allowed.contains(&biome)
}

fn min_corner_occupied_y(g: &mut Gen, x: i32, z: i32, dx: i32, dz: i32) -> i32 {
    let h0 = g.top_ws(x, z) - 1;
    let h1 = g.top_ws(x, z + dz) - 1;
    let h2 = g.top_ws(x + dx, z) - 1;
    let h3 = g.top_ws(x + dx, z + dz) - 1;
    h0.min(h1).min(h2).min(h3)
}

fn monument_surrounding_ok(
    g: &mut Gen,
    surrounding: &HashSet<String>,
    mask: Option<u128>,
    cx: i32,
    cz: i32,
) -> bool {
    if surrounding.is_empty() {
        return true;
    }
    if mask == Some(0) {
        return false;
    }
    let (x, y, z) = (cx * 16 + 9, g.sea, cz * 16 + 9);
    let Some((_, center_leaf)) = g.biome_quart(x >> 2, y >> 2, z >> 2, None) else {
        return false;
    };
    let (qx0, qx1) = ((x - 29) >> 2, (x + 29) >> 2);
    let (qy0, qy1) = ((y - 29) >> 2, (y + 29) >> 2);
    let (qz0, qz1) = ((z - 29) >> 2, (z + 29) >> 2);
    if let Some(m) = mask {
        if usize::from(center_leaf) >= 128 || (m & (1u128 << center_leaf)) == 0 {
            return false;
        }
        let mut last = Some(center_leaf);
        for qx in qx0..=qx1 {
            for qy in qy0..=qy1 {
                for qz in qz0..=qz1 {
                    let Some((_, leaf)) = g.biome_quart(qx, qy, qz, last) else {
                        return false;
                    };
                    last = Some(leaf);
                    if usize::from(leaf) >= 128 || (m & (1u128 << leaf)) == 0 {
                        return false;
                    }
                }
            }
        }
        return true;
    }
    let allowed: HashSet<u16> = surrounding
        .iter()
        .filter_map(|name| g.biome_leaf_of_name(name))
        .collect();
    if !allowed.contains(&center_leaf) {
        return false;
    }
    let mut last = Some(center_leaf);
    for qx in qx0..=qx1 {
        for qy in qy0..=qy1 {
            for qz in qz0..=qz1 {
                let Some((_, leaf)) = g.biome_quart(qx, qy, qz, last) else {
                    return false;
                };
                last = Some(leaf);
                if !allowed.contains(&leaf) {
                    return false;
                }
            }
        }
    }
    true
}

/// Generate the structure this set entry names, or `None` when it refuses.
#[expect(clippy::too_many_arguments)]
fn try_generate(
    d: &Defs,
    g: &mut Gen,
    id: &str,
    def: &StructureDef,
    pm: Option<&PresetMasks>,
    seed: u64,
    cx: i32,
    cz: i32,
) -> Option<Start> {
    let biome_mask = pm.and_then(|p| p.struct_masks[def.idx]);
    if biome_mask == Some(0) {
        return None;
    }
    match def.kick {
        Kick::Mineshaft => {
            let start = mineshaft::admit(g, cx, cz)?;
            let bbox = mineshaft::start_bbox(&start);
            let (x0, z0) = (cx << 4, cz << 4);
            Some(Start {
                structure: mineshaft::start_id(&start).to_owned(),
                key: (cx, cz),
                bbox,
                stub: (x0 + 8, bbox[1], z0 + 8),
                pieces: StartPieces::Mineshaft(Box::new(start)),
            })
        }
        Kick::Template => {
            let kind = def.template.as_ref()?;
            let reg = crate::block_registry::breg()?;
            let mut fc = FC::new(g);
            let cold_biome = fc.biome_leaf(cx * 16 + 8, 64, cz * 16 + 8)
                .is_some_and(|leaf| fc.cold_enough_to_snow(leaf, cx * 16 + 8, 64, cz * 16 + 8));
            let mut gen = crate::generation_math::Lcg::for_large_feature(seed, cx, cz);
            let found = with_templates(|templates| {
                let mut find = structure_template::FindCtx {
                    cx,
                    cz,
                    cold_biome,
                    rng: &mut gen,
                };
                structure_template::find_generation_point(&mut fc, templates, kind, &mut find, reg)
                    .ok()
                    .flatten()
            });
            let (stub, build) = found?;
            // The gate is `Structure.findValidGenerationPoint`, which filters on the
            // stub the structure's own `findGenerationPoint` returned - not on the
            // chunk centre. Reading the centre's biome at a fixed y=64 asks a different
            // question, and in the Nether it answers a *different biome*: seed 4242
            // chunk (-24,22) scans to (-382,88,367), whose noise biome is
            // `basalt_deltas` (native quart(-96,22,91) = basalt_deltas), while the
            // centre (-376,64,360) is `soul_sand_valley`. `#has_structure/nether_fossil`
            // holds only soul_sand_valley, so vanilla refuses the start and the port
            // used to place it (spurious beard at bb=[-384,88,366,-382,91,367]).
            if !valid_biome_fast(fc.g, &def.biomes, biome_mask, stub) {
                return None;
            }
            let pieces = with_templates(|templates| build(&mut fc, templates, &mut gen, reg).ok())?;
            let bbox = union_bb(pieces.iter().map(|p| p.bb))?;
            Some(Start {
                structure: id.to_owned(),
                key: (cx, cz),
                bbox,
                stub,
                pieces: StartPieces::Template { pieces },
            })
        }
        Kick::SinglePiece(kind) => match kind {
            SinglePieceKind::BuriedTreasure => {
                let stub = (cx * 16 + 8, g.top_oc(cx * 16 + 8, cz * 16 + 8) - 1, cz * 16 + 8);
                if !valid_biome_fast(g, &def.biomes, biome_mask, stub) {
                    return None;
                }
                let piece = mineshaft::BuriedTreasurePiece::new(cx, cz);
                let bbox = piece.bounds;
                Some(Start {
                    structure: id.to_owned(),
                    key: (cx, cz),
                    bbox,
                    stub,
                    pieces: StartPieces::BuriedTreasure(piece),
                })
            }
            SinglePieceKind::SwampHut => {
                let stub = (cx * 16 + 8, g.top_ws(cx * 16 + 8, cz * 16 + 8) - 1, cz * 16 + 8);
                if !valid_biome_fast(g, &def.biomes, biome_mask, stub) {
                    return None;
                }
                let mut rng = crate::generation_math::Lcg::for_large_feature(seed, cx, cz);
                let piece = mineshaft::SwampHutPiece::new(&mut rng, cx * 16, cz * 16);
                let bbox = piece.bounds;
                Some(Start {
                    structure: id.to_owned(),
                    key: (cx, cz),
                    bbox,
                    stub,
                    pieces: StartPieces::SwampHut(piece),
                })
            }
            SinglePieceKind::DesertPyramid => {
                let stub = (cx * 16 + 8, g.top_ws(cx * 16 + 8, cz * 16 + 8) - 1, cz * 16 + 8);
                if !valid_biome_fast(g, &def.biomes, biome_mask, stub) {
                    return None;
                }
                if min_corner_occupied_y(g, cx * 16, cz * 16, 21, 21) < g.sea {
                    return None;
                }
                let mut rng = crate::generation_math::Lcg::for_large_feature(seed, cx, cz);
                let piece = mineshaft::DesertPyramidPiece::new(&mut rng, cx * 16, cz * 16);
                let bbox = piece.bounds;
                Some(Start {
                    structure: id.to_owned(),
                    key: (cx, cz),
                    bbox,
                    stub,
                    pieces: StartPieces::DesertPyramid(piece),
                })
            }
            SinglePieceKind::JungleTemple => {
                let stub = (cx * 16 + 8, g.top_ws(cx * 16 + 8, cz * 16 + 8) - 1, cz * 16 + 8);
                if !valid_biome_fast(g, &def.biomes, biome_mask, stub) {
                    return None;
                }
                if min_corner_occupied_y(g, cx * 16, cz * 16, 12, 15) < g.sea {
                    return None;
                }
                let mut rng = crate::generation_math::Lcg::for_large_feature(seed, cx, cz);
                let piece = mineshaft::JungleTemplePiece::new(&mut rng, cx * 16, cz * 16);
                let bbox = piece.bounds;
                Some(Start {
                    structure: id.to_owned(),
                    key: (cx, cz),
                    bbox,
                    stub,
                    pieces: StartPieces::JungleTemple(piece),
                })
            }
        },
        Kick::Jigsaw => {
            let reg = crate::block_registry::breg()?;
            let (stub, pieces) =
                generate_jigsaw_pieces_live(g, id, &def.biomes, seed, cx, cz, reg)?;
            let bbox = union_bb(pieces.iter().map(|p| p.bb))?;
            Some(Start {
                structure: id.to_owned(),
                key: (cx, cz),
                bbox,
                stub,
                pieces: StartPieces::Jigsaw { pieces },
            })
        }
        Kick::Wave3a(kind) => match kind {
            Wave3aKind::Fortress => {
                let stub = (cx * 16, 64, cz * 16);
                if !valid_biome_fast(g, &def.biomes, biome_mask, stub) {
                    return None;
                }
                let mut rng = crate::generation_math::Lcg::for_large_feature(seed, cx, cz);
                let layout = mineshaft::generate_fortress_pieces(&mut rng, cx, cz);
                if layout.pieces.is_empty() {
                    return None;
                }
                let bbox = layout.bounds;
                Some(Start {
                    structure: id.to_owned(),
                    key: (cx, cz),
                    bbox,
                    stub,
                    pieces: StartPieces::Fortress {
                        pieces: layout.pieces,
                        loots: std::collections::BTreeMap::new(),
                    },
                })
            }
            Wave3aKind::Monument => {
                let mono_mask = pm.and_then(|p| p.monument_surrounding_mask);
                if !monument_surrounding_ok(g, &d.monument_surrounding, mono_mask, cx, cz) {
                    return None;
                }
                let stub = (cx * 16 + 8, g.top_oc(cx * 16 + 8, cz * 16 + 8) - 1, cz * 16 + 8);
                if !valid_biome_fast(g, &def.biomes, biome_mask, stub) {
                    return None;
                }
                let mut rng = crate::generation_math::Lcg::for_large_feature(seed, cx, cz);
                let layout = mineshaft::generate_monument_pieces(&mut rng, cx, cz);
                let bbox = union_bb(layout.pieces.iter().map(|p| p.bounds))?;
                Some(Start {
                    structure: id.to_owned(),
                    key: (cx, cz),
                    bbox,
                    stub,
                    pieces: StartPieces::Monument {
                        layout: Box::new(layout),
                        loots: std::collections::BTreeMap::new(),
                    },
                })
            }
            Wave3aKind::Stronghold => {
                let stub = (cx * 16, 0, cz * 16);
                if !valid_biome_fast(g, &def.biomes, biome_mask, stub) {
                    return None;
                }
                let (start, _rng) =
                    mineshaft::generate_stronghold_pieces_with_rng(seed, cx, cz, g.min_y, g.sea);
                let bbox = union_bb(start.pieces.iter().map(|p| p.bounds))?;
                Some(Start {
                    structure: id.to_owned(),
                    key: (cx, cz),
                    bbox,
                    stub,
                    pieces: StartPieces::Stronghold(Box::new(start)),
                })
            }
            Wave3aKind::EndCity => {
                let reg = crate::block_registry::breg()?;
                let stub_probe =
                    (cx * 16 + 8, g.top_ws(cx * 16 + 8, cz * 16 + 8) - 1, cz * 16 + 8);
                if !valid_biome_fast(g, &def.biomes, biome_mask, stub_probe) {
                    return None;
                }
                let mut gen = crate::generation_math::Lcg::for_large_feature(seed, cx, cz);
                let mut fc = FC::new(g);
                let (stub, build) =
                    structure_template::find_end_city_pieces(&mut fc, cx, cz, &mut gen)?;
                let pieces = with_templates(|templates| build(&mut fc, templates, &mut gen, reg));
                let bbox = union_bb(pieces.iter().map(|p| p.bb))?;
                Some(Start {
                    structure: id.to_owned(),
                    key: (cx, cz),
                    bbox,
                    stub,
                    pieces: StartPieces::EndCity { pieces },
                })
            }
            Wave3aKind::Mansion => {
                let reg = crate::block_registry::breg()?;
                let mut gen = crate::generation_math::Lcg::for_large_feature(seed, cx, cz);
                let mut fc = FC::new(g);
                let (stub, build) =
                    structure_template::find_mansion_pieces(&mut fc, cx, cz, &mut gen)?;
                if !valid_biome_fast(fc.g, &def.biomes, biome_mask, stub) {
                    return None;
                }
                let pieces = with_templates(|templates| build(&mut fc, templates, &mut gen, reg));
                let bbox = union_bb(pieces.iter().map(|p| p.bb))?;
                Some(Start {
                    structure: id.to_owned(),
                    key: (cx, cz),
                    bbox,
                    stub,
                    pieces: StartPieces::Mansion { pieces },
                })
            }
        },
    }
}

/// The starts a set places in one chunk, in vanilla's admission order.
///
/// `createStructures` walks each set once: an existing valid start for a member
/// short-circuits the set (the port recomputes starts per chunk, so nothing is
/// stored yet), the placement has to admit the chunk, and a multi-entry set picks
/// by weight with the set's own seeded random, dropping a refused entry and
/// re-drawing.
fn set_starts(
    d: &Defs,
    g: &mut Gen,
    set_idx: usize,
    pm: Option<&PresetMasks>,
    cx: i32,
    cz: i32,
) -> Vec<Start> {
    let set = &d.sets[set_idx];
    let meta = &d.set_meta[set_idx];
    // The mineshaft set owns its weighted selection (and its variant-specific biome
    // check) inside `mineshaft::admit`; re-drawing here would consume the selector
    // twice and admit a different entry.
    if meta.all_mineshaft {
        let id = &set.entries[0].0;
        return match d.structures.get(id) {
            Some(def) => try_generate(d, g, id, def, pm, g.wseed(), cx, cz)
                .into_iter()
                .collect(),
            None => Vec::new(),
        };
    }
    if set.entries.len() == 1 {
        let id = &set.entries[0].0;
        let Some(def) = d.structures.get(id) else {
            return Vec::new();
        };
        return try_generate(d, g, id, def, pm, g.wseed(), cx, cz)
            .into_iter()
            .collect();
    }
    // Multi-entry set: weighted selection over the candidates that are loaded.
    let mut candidates: Vec<(usize, i32)> = meta.resolved_entries.clone();
    let mut total: i32 = meta.total_weight;
    let seed = g.wseed();
    let mut random = crate::generation_math::Lcg::for_large_feature(seed, cx, cz);
    while !candidates.is_empty() && total > 0 {
        let mut draw = random.next_bound(total);
        let mut index = 0usize;
        for (i, (_, weight)) in candidates.iter().enumerate() {
            draw -= *weight;
            index = i;
            if draw < 0 {
                break;
            }
        }
        let (sidx, weight) = candidates[index];
        let id = &d.struct_ids[sidx];
        if let Some(def) = d.structures.get(id) {
            if let Some(start) = try_generate(d, g, id, def, pm, seed, cx, cz) {
                return vec![start];
            }
        }
        candidates.remove(index);
        total -= weight;
    }
    Vec::new()
}

/// Generate starts for a subset of sets, tagged with their `d.sets` index.
///
/// Sets are independent (each builds its own seeded RNG), so evaluating the adapting
/// and non-adapting halves separately produces the same starts, in the same order, as
/// one pass over all 20 sets.
fn starts_for_sets(
    d: &Defs,
    g: &mut Gen,
    sets: &[usize],
    cx: i32,
    cz: i32,
) -> Vec<(usize, Start)> {
    // M3 P1a M1: one admission scan per (chunk, cache). The owner/worker split is the point:
    // the round's cache is shared, so a scan here is duplicated work whenever two threads
    // compute the same key. P1b made that impossible for the round's own cache (the slot is a
    // single-flight claim, so the second asker waits instead of scanning), and this counter is
    // how that is measured: the count must not grow with the worker count any more.
    crate::worldgen::m3_inc_split(
        crate::worldgen::M3_CHUNK_STARTS_OWNER,
        crate::worldgen::M3_CHUNK_STARTS_WORKER,
    );
    let pm = preset_masks(d, g);
    let seed = g.wseed();
    let mut out = Vec::new();
    for &i in sets {
        let meta = &d.set_meta[i];
        if meta.resolved_entries.is_empty() {
            continue;
        }
        if pm.is_some_and(|p| !p.set_has_any_valid[i]) {
            continue;
        }
        // The mineshaft set owns its own admission (`mineshaft::admit`): the same
        // placement/frequency chain, plus the exclusion zone it asks this module for
        // through `register_exclusion_admission`. Re-deriving the placement half here
        // would evaluate the same draw twice.
        if !meta.all_mineshaft && !set_admits(d, g, i, seed, cx, cz, 0) {
            continue;
        }
        out.extend(
            set_starts(d, g, i, pm, cx, cz)
                .into_iter()
                .map(|s| (i, s)),
        );
    }
    out
}

/// Merge set-tagged starts by their original `d.sets` index. `sort_by_key` is stable,
/// so starts from one set keep vanilla's within-set order.
fn merge_starts(mut parts: Vec<(usize, Start)>) -> Vec<Start> {
    parts.sort_by_key(|(i, _)| *i);
    parts.into_iter().map(|(_, s)| s).collect()
}

fn adapting_starts_uncached(d: &Defs, g: &mut Gen, cx: i32, cz: i32) -> Vec<(usize, Start)> {
    let active_adapting = preset_masks(d, g)
        .map(|p| p.adapting_valid_sets.as_slice())
        .unwrap_or(&d.adapting_sets);
    starts_for_sets(d, g, active_adapting, cx, cz)
}

fn non_adapting_starts_uncached(d: &Defs, g: &mut Gen, cx: i32, cz: i32) -> Vec<(usize, Start)> {
    starts_for_sets(d, g, &d.non_adapting_sets, cx, cz)
}

type StartsFlight =
    crate::worldgen::FlightCache<(u64, u8, i32, i32), std::sync::Arc<Vec<Start>>>;
type AdaptingStartsFlight =
    crate::worldgen::FlightCache<(u64, u8, i32, i32), std::sync::Arc<Vec<(usize, Start)>>>;
#[cfg(all(test, megu_vanilla_data))]
type RingsFlight =
    crate::worldgen::FlightCache<(u64, u8, usize), std::sync::Arc<HashSet<(i32, i32)>>>;
type RingIFlight = crate::worldgen::FlightCache<(u64, u8, usize, i32), (i32, i32)>;

/// One parallel terrain round's structure-start cache, shared by that round's workers
/// **and nobody else**.
///
/// The workers of one round scan overlapping 17x17 windows, so a per-thread cache makes
/// them recompute the same starts: measured on the 64-chunk full dump, `chunk_starts` ran
/// 610 times at 8 per-thread caches against 281 serial and the run cost 19.96 s instead of
/// 7.42 s. A process-wide cache fixes the duplication but also changes what unrelated work
/// sees (in the parallel suite it moved
/// `tick_tests::wall_clock_boundaries_are_gated_on_elapsed_time_not_tick_count` over its
/// wall-clock assertion), so the sharing is scoped to the round: created before the workers
/// spawn, dropped after they join, and every other caller keeps the thread-local cache.
static STARTS_ROUNDS: std::sync::OnceLock<std::sync::Mutex<HashMap<u64, std::sync::Arc<RoundCache>>>> =
    std::sync::OnceLock::new();

/// What one terrain round shares between its workers: the structure starts and the stronghold
/// ring sets, both pure in their keys. Both matter — with the ring set per thread, a round
/// that spawns fresh worker threads recomputed the whole concentric-ring scan once per
/// thread per round, and that alone accounted for most of the 22.8 s the 64-chunk full dump
/// cost at 5 workers (against 8.19 s serial).
///
/// Each map is a single-flight cache rather than a plain map because the old shape - look up,
/// drop the lock, compute, re-lock, insert - is what M3 P1a measured as duplicated work: two
/// workers that miss the same key at once both compute it, and the later insert loses. Measured
/// on the 64-chunk `full` dump, `chunk_starts` per round went from 281 serial to 454-462 at five
/// workers and 376-571 at eight, varying run to run because the count was a race, not a
/// difference in what was generated.
struct RoundCache {
    starts: StartsFlight,
    /// Adapting-only starts: beard resolution asks for these without ever generating a
    /// non-adapting structure. `starts_cached` takes its adapting half from this cache.
    adapting_starts: AdaptingStartsFlight,
    #[cfg(all(test, megu_vanilla_data))]
    rings: RingsFlight,
    /// One lazily relocated chunk per `(seed, preset, set, ring index)`.
    ring_i: RingIFlight,
    /// Test probe: `chunk_starts` scans this round actually ran. The M1 counters aggregate the
    /// whole process (a worker flushes into them on its way out), so a test that wants *this
    /// round's* duplicate count reads it here instead of subtracting two aggregates that other
    /// tests are also writing to.
    #[cfg(all(test, megu_vanilla_data))]
    scans: std::sync::atomic::AtomicU64,
}

impl Default for RoundCache {
    fn default() -> Self {
        RoundCache {
            // The round's lifetime is the retention: it is created before the workers spawn and
            // dropped after they join, so a bound would only evict work the round itself is
            // still asking for.
            starts: crate::worldgen::FlightCache::new(None),
            adapting_starts: crate::worldgen::FlightCache::new(None),
            #[cfg(all(test, megu_vanilla_data))]
            rings: crate::worldgen::FlightCache::new(None),
            ring_i: crate::worldgen::FlightCache::new(None),
            #[cfg(all(test, megu_vanilla_data))]
            scans: std::sync::atomic::AtomicU64::new(0),
        }
    }
}

/// Flight domains for this module's four caches (see `worldgen::flight_token`).
const STARTS_FLIGHT_DOMAIN: u64 = 0x3_0000_0001;
#[cfg(all(test, megu_vanilla_data))]
const RINGS_FLIGHT_DOMAIN: u64 = 0x3_0000_0002;
const ADAPTING_STARTS_FLIGHT_DOMAIN: u64 = 0x3_0000_0003;
const RING_I_FLIGHT_DOMAIN: u64 = 0x3_0000_0004;

static STARTS_NEXT_ROUND: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

type StartsRoundMap = HashMap<u64, std::sync::Arc<RoundCache>>;

fn starts_rounds() -> &'static std::sync::Mutex<StartsRoundMap> {
    STARTS_ROUNDS.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

/// Test probe: how many `chunk_starts` scans this round has run (see [`RoundCache::scans`]).
#[cfg(all(test, megu_vanilla_data))]
pub(crate) fn round_start_scans(round: u64) -> Option<u64> {
    round_cache(round).map(|c| c.scans.load(std::sync::atomic::Ordering::Relaxed))
}

/// Test probe: `(built, shared)` for the round's adapting-starts flight cache — the number
/// of distinct keys computed against the number of asks served from a flight or a slot.
#[cfg(all(test, megu_vanilla_data))]
pub(crate) fn round_adapting_flight_counts(round: u64) -> Option<(u64, u64)> {
    round_cache(round).map(|c| c.adapting_starts.flight_counts())
}

type FallbackRingIFlight =
    crate::worldgen::FlightCache<(usize, u64, u8, usize, i32), (i32, i32)>;
type FallbackAdaptingStartsFlight = crate::worldgen::FlightCache<
    (usize, u64, u8, i32, i32),
    std::sync::Arc<Vec<(usize, Start)>>,
>;
type FallbackStartsFlight =
    crate::worldgen::FlightCache<(usize, u64, u8, i32, i32), std::sync::Arc<Vec<Start>>>;

fn fallback_ring_i() -> &'static FallbackRingIFlight {
    static CACHE: std::sync::OnceLock<FallbackRingIFlight> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| crate::worldgen::FlightCache::new(Some(4096)))
}

fn fallback_adapting_starts() -> &'static FallbackAdaptingStartsFlight {
    static CACHE: std::sync::OnceLock<FallbackAdaptingStartsFlight> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| crate::worldgen::FlightCache::new(Some(4096)))
}

fn fallback_starts() -> &'static FallbackStartsFlight {
    static CACHE: std::sync::OnceLock<FallbackStartsFlight> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| crate::worldgen::FlightCache::new(Some(4096)))
}

thread_local! {
    static TLS_ROUND_CACHE: std::cell::RefCell<Option<(u64, std::sync::Arc<RoundCache>)>> =
        const { std::cell::RefCell::new(None) };
}

/// The round's cache, cloned out of the map so a caller never holds the map's mutex while it
/// waits for (or builds) a value. Memoized per-thread by round id to avoid mutex contention.
fn round_cache(round: u64) -> Option<std::sync::Arc<RoundCache>> {
    if let Some(hit) = TLS_ROUND_CACHE.with(|cell| {
        let borrow = cell.borrow();
        match &*borrow {
            Some((id, arc)) if *id == round => Some(arc.clone()),
            _ => None,
        }
    }) {
        return Some(hit);
    }
    let arc = starts_rounds()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&round)
        .cloned()?;
    TLS_ROUND_CACHE.with(|cell| {
        *cell.borrow_mut() = Some((round, arc.clone()));
    });
    Some(arc)
}

/// Open a round-scoped start cache and return its id (`Gen::starts_round` selects it).
///
/// The same round also opens `worldgen`'s shared terrain caches: a round is the unit of both
/// the structure-start sharing and the column/beardifier sharing, so the two are opened and
/// dropped together and neither can outlive the generators that key on them.
pub(crate) fn starts_round_begin() -> u64 {
    let id = STARTS_NEXT_ROUND.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    starts_rounds()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, std::sync::Arc::new(RoundCache::default()));
    crate::worldgen::terrain_share_begin(id);
    id
}

/// Drop a round-scoped start cache; called after the round's workers have joined.
pub(crate) fn starts_round_end(id: u64) {
    TLS_ROUND_CACHE.with(|cell| {
        let mut borrow = cell.borrow_mut();
        if matches!(&*borrow, Some((r, _)) if *r == id) {
            *borrow = None;
        }
    });
    starts_rounds()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id);
    crate::worldgen::terrain_share_end(id);
}

/// The adapting-only starts for one chunk, tagged by `d.sets` index and in set order.
/// This is the beardifier's sole start source: a beard read never generates a
/// mineshaft, monument, shipwreck, ocean ruin, buried treasure or ruined portal.
fn adapting_starts_cached(g: &mut Gen, cx: i32, cz: i32) -> std::sync::Arc<Vec<(usize, Start)>> {
    let seed = g.wseed();
    let preset = preset_tag(g.preset);
    let build = |g: &mut Gen| {
        let Some(d) = defs() else {
            return std::sync::Arc::new(Vec::new());
        };
        let saved_pop = g.pop_active.take();
        // Vanilla `ChunkStatus.STRUCTURE_STARTS` builds adapting starts against
        // unbearded `ChunkGenerator.getBaseHeight`, never bearded `cols`. Enforcing
        // `with_beard_scope` at this owning boundary guarantees every caller
        // (`resolve_beard`, `warm_adapting_start`, and `ColdStartsWorker::warm` ->
        // `starts_cached`) builds the exact same unbearded start and cannot close an
        // `adapting_starts_cached <-> cols` cross-thread cycle.
        let starts = g.with_beard_scope(|g| {
            std::sync::Arc::new(adapting_starts_uncached(d, g, cx, cz))
        });
        g.pop_active = saved_pop;
        starts
    };
    if let Some(cache) = g.starts_round.and_then(round_cache) {
        let key = (seed, preset, cx, cz);
        let token = crate::worldgen::flight_token(ADAPTING_STARTS_FLIGHT_DOMAIN, &key);
        // Build outside any cache lock: start generation reads neighbour columns and can
        // resolve the nested beardifier rule, which is itself an adapting-starts ask.
        return cache.adapting_starts.get_or_build(key, token, || {
            #[cfg(all(test, megu_vanilla_data))]
            cache
                .scans
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            build(g)
        });
    }
    let fkey = (std::sync::Arc::as_ptr(&g.data) as usize, seed, preset, cx, cz);
    let token = crate::worldgen::flight_token(ADAPTING_STARTS_FLIGHT_DOMAIN, &fkey);
    fallback_adapting_starts().get_or_build(fkey, token, || build(g))
}

/// The full start list: reuse the already-cached adapting half and evaluate only the
/// non-adapting sets, then merge by original set index so the result is byte-for-byte the
/// `chunk_starts` order. The adapting starts are cloned out of the shared `Arc`; a chunk's
/// start count is small, and this avoids generating any adapting structure twice.
fn starts_uncached_reusing(g: &mut Gen, cx: i32, cz: i32) -> Vec<Start> {
    let Some(d) = defs() else {
        return Vec::new();
    };
    let saved_pop = g.pop_active.take();
    let adapting = adapting_starts_cached(g, cx, cz);
    let mut parts: Vec<(usize, Start)> = adapting
        .iter()
        .map(|(i, s)| (*i, clone_start(s)))
        .collect();
    parts.extend(non_adapting_starts_uncached(d, g, cx, cz));
    g.pop_active = saved_pop;
    merge_starts(parts)
}

fn starts_cached(g: &mut Gen, cx: i32, cz: i32) -> std::sync::Arc<Vec<Start>> {
    let seed = g.wseed();
    let preset = preset_tag(g.preset);
    if let Some(cache) = g.starts_round.and_then(round_cache) {
        let key = (seed, preset, cx, cz);
        let token = crate::worldgen::flight_token(STARTS_FLIGHT_DOMAIN, &key);
        // The leader computes *outside* any cache lock: start generation reads neighbour
        // columns and can resolve the nested beardifier rule, so holding a lock across it
        // would serialise the round's workers. Waiters block on the flight's own condvar, so
        // what they wait for is one publication, not the whole structure layer.
        return cache.starts.get_or_build(key, token, || {
            #[cfg(all(test, megu_vanilla_data))]
            cache
                .scans
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            std::sync::Arc::new(starts_uncached_reusing(g, cx, cz))
        });
    }
    let fkey = (std::sync::Arc::as_ptr(&g.data) as usize, seed, preset, cx, cz);
    let token = crate::worldgen::flight_token(STARTS_FLIGHT_DOMAIN, &fkey);
    fallback_starts().get_or_build(fkey, token, || std::sync::Arc::new(starts_uncached_reusing(g, cx, cz)))
}

/// Collect the uncached adapting structure-start chunk coordinates in the ±8 reference
/// window of `keys` (expanded by 1 chunk to cover `precarve_order`'s outer halo).
///
/// Returned coordinates are warmed concurrently with terrain generation inside
/// `worldgen::prefetch_terrain_with_cols` without a barrier, so a single slow adapting
/// start (e.g. a Trial Chamber or Village) overlaps with parallel terrain workers.
pub(crate) fn cold_adapting_starts(
    data: &std::sync::Arc<crate::worldgen::GenData>,
    resolver: Option<crate::worldgen::BeardResolver>,
    keys: &[(i32, i32)],
    starts_round: Option<u64>,
) -> Vec<(i32, i32)> {
    if keys.is_empty() {
        return Vec::new();
    }
    let Some(d) = defs() else {
        return Vec::new();
    };
    let mut x0 = i32::MAX;
    let mut x1 = i32::MIN;
    let mut z0 = i32::MAX;
    let mut z1 = i32::MIN;
    for &(cx, cz) in keys {
        x0 = x0.min(cx);
        x1 = x1.max(cx);
        z0 = z0.min(cz);
        z1 = z1.max(cz);
    }
    let mut probe = Gen::fresh_scratch(data.clone());
    probe.starts_round = starts_round;
    if let Some(resolver) = resolver {
        probe.set_beard_resolver(resolver);
    }
    let active_adapting = preset_masks(d, &probe)
        .map(|p| p.adapting_valid_sets.as_slice())
        .unwrap_or(&d.adapting_sets);
    // Expand by 1 chunk around `keys` so `precarve_order`'s 1-chunk outer ring
    // also hits warm `adapting_starts_cached` without worker condvar stalls.
    let mut coords = window_admitted_chunks_box(
        d,
        &mut probe,
        active_adapting,
        x0.saturating_sub(1),
        x1.saturating_add(1),
        z0.saturating_sub(1),
        z1.saturating_add(1),
    );
    coords.sort_unstable();
    coords.dedup();
    if coords.is_empty() {
        return coords;
    }
    let seed = probe.wseed();
    let preset = preset_tag(probe.preset);
    let round = starts_round.and_then(round_cache);
    let data_ptr = std::sync::Arc::as_ptr(data) as usize;
    coords.retain(|&(cx, cz)| {
        if let Some(ref cache) = round {
            cache.adapting_starts.peek(&(seed, preset, cx, cz)).is_none()
        } else {
            fallback_adapting_starts()
                .peek(&(data_ptr, seed, preset, cx, cz))
                .is_none()
        }
    });
    // Launch the adapting starts whose ±8 reference windows overlap the most chunks in
    // `keys` first so the highest-impact starts begin at t=0 and maximize overlap.
    rank_cold_starts_by_overlap(&mut coords, keys);
    coords
}

/// Order cold starts by how many chunks of `keys` their ±8 reference window covers, most first,
/// ties broken by `(x, z)` ascending — the order `prefetch_terrain_with_cols` runs after its
/// unblocked schedule, so the highest-impact start is claimed first.
///
/// The count is computed once per coordinate. Ranking it inside the comparator re-ran two
/// O(|keys|) scans for every one of the O(C log C) comparisons, i.e. O(C log C * |keys|) on a
/// call whose box is already 324 chunks wide against 256 keys.
fn rank_cold_starts_by_overlap(coords: &mut [(i32, i32)], keys: &[(i32, i32)]) {
    if coords.len() < 2 {
        return;
    }
    let mut scored: Vec<(usize, (i32, i32))> = coords
        .iter()
        .map(|&(ax, az)| {
            let hits = keys
                .iter()
                .filter(|&&(kx, kz)| (kx - ax).abs() <= 8 && (kz - az).abs() <= 8)
                .count();
            (hits, (ax, az))
        })
        .collect();
    // `(x, z)` is unique after the dedupe above, so this total order is the same one the
    // descending-count/ascending-coordinate comparator produced, comparison for comparison.
    scored.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    for (slot, (_, coord)) in coords.iter_mut().zip(scored) {
        *slot = coord;
    }
}

/// Populate `adapting_starts_cached` for one chunk on a terrain prefetch worker.
/// Runs inside `with_beard_scope` (`beard_depth > 0`) to match `resolve_beard_uncached`
/// and Vanilla `getBaseHeight`, using lazy single-column heightmaps instead of building
/// full 256-column `ChunkCols` or recursively resolving nested beards.
pub(crate) fn warm_adapting_start(g: &mut Gen, cx: i32, cz: i32) {
    g.with_beard_scope(|g| {
        let _ = adapting_starts_cached(g, cx, cz);
    });
}

/// The cold structure starts one populate batch has to warm, and everything a worker needs to
/// compute them: the batch's generator data, its round token, and the owner's beard resolver.
///
/// The vanilla owner is `ChunkGenerator.createStructures` asking `StructureSet` placement for
/// every nearby chunk; the port's owner is [`starts_cached`], and a start it has not answered
/// yet is what a feature pass would otherwise compute *inside* the serial placement loop, one
/// 70–95 ms Trial Chamber or Village at a time. Collecting the coordinates on the owner first
/// lets [`crate::feature::precarve_order`] claim them in the same work queue as its carver
/// tasks, so a slow start runs at `t = 0` on a worker while every other worker carves.
pub(crate) struct ColdStarts {
    coords: Vec<(i32, i32)>,
    data: std::sync::Arc<crate::worldgen::GenData>,
    starts_round: Option<u64>,
    resolver: Option<crate::worldgen::BeardResolver>,
}

impl ColdStarts {
    /// No cold work: the shape a batch below the wave threshold or a serial run hands to
    /// [`crate::feature::carve_batch`]. The `Arc` clone is the only cost.
    pub(crate) fn empty(data: &std::sync::Arc<crate::worldgen::GenData>) -> Self {
        ColdStarts {
            coords: Vec::new(),
            data: data.clone(),
            starts_round: None,
            resolver: None,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.coords.is_empty()
    }

    pub(crate) fn len(&self) -> usize {
        self.coords.len()
    }

    pub(crate) fn coord(&self, idx: usize) -> (i32, i32) {
        self.coords[idx]
    }
}

/// The owning generator's cold structure starts for `pending`, ordered so the highest-impact
/// start is claimed first, with everything a worker needs to warm one.
///
/// Runs on the owner before any worker is spawned: `window_admitted_chunks_box` resolves the
/// placement grids, which is owner-side state (round caches, scratch scratch) and cheap
/// compared with the starts themselves.
pub(crate) fn collect_cold_starts(g: &mut Gen, pending: &[(i32, i32)]) -> ColdStarts {
    let Some(d) = defs() else {
        return ColdStarts::empty(&g.data);
    };
    let active_sets = preset_masks(d, g)
        .map(|p| p.all_valid_sets.as_slice())
        .unwrap_or(&d.all_sets);
    let mut x0 = i32::MAX;
    let mut x1 = i32::MIN;
    let mut z0 = i32::MAX;
    let mut z1 = i32::MIN;
    for &(sx, sz) in pending {
        x0 = x0.min(sx);
        x1 = x1.max(sx);
        z0 = z0.min(sz);
        z1 = z1.max(sz);
    }
    let mut coords = window_admitted_chunks_box(d, g, active_sets, x0, x1, z0, z1);
    if coords.is_empty() {
        return ColdStarts::empty(&g.data);
    }
    let seed = g.wseed();
    let preset = preset_tag(g.preset);
    let round = g.starts_round.and_then(round_cache);
    let data_ptr = std::sync::Arc::as_ptr(&g.data) as usize;
    coords.retain(|&(cx, cz)| {
        if let Some(ref cache) = round {
            cache.starts.peek(&(seed, preset, cx, cz)).is_none()
        } else {
            fallback_starts()
                .peek(&(data_ptr, seed, preset, cx, cz))
                .is_none()
        }
    });
    rank_cold_starts_by_overlap(&mut coords, pending);
    ColdStarts {
        coords,
        data: g.data.clone(),
        starts_round: g.starts_round,
        resolver: g.beard_resolver(),
    }
}

/// One worker thread's parked scratch generator for [`ColdStarts`] warming.
///
/// The generator is the same thread-local slot the standalone starts pass used, so a worker
/// that warms starts in one batch keeps its caches for the next; it is only reused when the
/// data pointer and generation sequence still match, or a stale scratch would answer from
/// another level's caches.
pub(crate) struct ColdStartsWorker {
    gen: Gen,
    data_ptr: usize,
    gen_seq: u64,
}

thread_local! {
    static STARTS_WORKER_GEN: std::cell::RefCell<Option<(usize, u64, Gen)>> =
        const { std::cell::RefCell::new(None) };
}

impl ColdStartsWorker {
    pub(crate) fn begin(starts: &ColdStarts) -> Self {
        let data_ptr = std::sync::Arc::as_ptr(&starts.data) as usize;
        let gen_seq = crate::worldgen::generation_seq();
        let mut scratch = STARTS_WORKER_GEN.with(|cell| {
            let mut slot = cell.borrow_mut();
            match slot.take() {
                Some((ptr, seq, g)) if ptr == data_ptr && seq == gen_seq => g,
                _ => Gen::fresh_scratch(starts.data.clone()),
            }
        });
        scratch.starts_round = starts.starts_round;
        if let Some(resolver) = starts.resolver {
            scratch.set_beard_resolver(resolver);
        }
        ColdStartsWorker {
            gen: scratch,
            data_ptr,
            gen_seq,
        }
    }

    /// Warm one claimed coordinate: `createStructures` for that chunk, off the owner's thread.
    pub(crate) fn warm(&mut self, starts: &ColdStarts, idx: usize) {
        let (cx, cz) = starts.coord(idx);
        let _ = starts_cached(&mut self.gen, cx, cz);
    }

    /// Hand the scratch generator back to this thread's slot.
    pub(crate) fn end(self) {
        STARTS_WORKER_GEN.with(|cell| {
            *cell.borrow_mut() = Some((self.data_ptr, self.gen_seq, self.gen));
        });
    }
}

/// `(seed, preset, structure idx, start chunk)` — the vanilla slot a start's mutated piece
/// lives in, spelled the way the start cache keys on it.
///
/// The vanilla owner of this state is the `StructureStart` *instance* the origin chunk holds:
/// `StructureManager.getStartForStructure` (@0-7) is a plain `StructureAccess.getStartForStructure`
/// read, so every chunk a piece reaches post-processes the same object and therefore the same
/// `StructurePiece` fields. The port's owner is the start cache, but that entry is `Arc`-shared and
/// immutable, so the mutation placement performs is carried beside it under the same key.
type ScatteredKey = (u64, u8, usize, u64);

/// Retained resolutions — the port's slot for `ejp.d`.
///
/// A piece is resolved once and then read by every chunk it spans, so the working set is "the
/// scattered starts near the generation front"; the FIFO bound only keeps a long-running level
/// from growing it without limit. An evicted piece re-resolves in the next chunk that places it,
/// which is the same answer until a chunk of that piece has placed blocks the heightmap read sees
/// — the retention is therefore sized generously rather than tightly.
const SCATTERED_CAP: usize = 4096;

/// Chunks that resolved a scattered piece a sibling chunk had already frozen to a *different*
/// value. Vanilla cannot produce this — one `StructureStart` instance, one `HPos` — so a non-zero
/// count is a race in the port, never a vanilla difference, and it is the observable signal that
/// a `ScatteredCache` entry did not reach the chunk that needed it.
static SCATTERED_RE_RESOLUTIONS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

#[derive(Default)]
struct ScatteredCache {
    map: HashMap<ScatteredKey, ScatteredResolution>,
    ord: std::collections::VecDeque<ScatteredKey>,
}

impl ScatteredCache {
    fn get(&self, key: &ScatteredKey) -> Option<ScatteredResolution> {
        self.map.get(key).copied()
    }

    /// First claim wins: vanilla resolves once per piece lifetime and every later `postProcess`
    /// returns early, so a *different* value can only come from a chunk that placed the same
    /// piece before this claim landed. Returns whether that happened.
    fn record(&mut self, key: ScatteredKey, resolution: ScatteredResolution) -> bool {
        match self.map.get(&key) {
            Some(existing) => {
                let diverged = *existing != resolution;
                if diverged {
                    SCATTERED_RE_RESOLUTIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                diverged
            }
            None => {
                self.map.insert(key, resolution);
                self.ord.push_back(key);
                while self.ord.len() > SCATTERED_CAP {
                    if let Some(old) = self.ord.pop_front() {
                        self.map.remove(&old);
                    }
                }
                false
            }
        }
    }

    /// Return the already-claimed resolution for `key`, or insert and return `resolution`.
    /// Used when a sibling chunk pre-resolves an unresolved scattered piece against its origin
    /// chunk so concurrent placements converge on one canonical `HPos` and box.
    fn resolve_or_record(
        &mut self,
        key: ScatteredKey,
        resolution: ScatteredResolution,
    ) -> ScatteredResolution {
        if let Some(&existing) = self.map.get(&key) {
            return existing;
        }
        self.map.insert(key, resolution);
        self.ord.push_back(key);
        while self.ord.len() > SCATTERED_CAP {
            if let Some(old) = self.ord.pop_front() {
                self.map.remove(&old);
            }
        }
        resolution
    }
}

/// Shared scattered-piece height resolutions across all threads and rounds, keyed by
/// `(seed, preset, structure_idx, origin_chunk)`.
///
/// Vanilla keeps `ScatteredFeaturePiece.heightPosition` (`HPos`) and the moved `BoundingBox` on
/// the single `StructureStart` owned by the origin chunk for the world's lifetime. Keeping this
/// store shared rather than thread-local or per-`RoundCache` ensures that sibling chunks decorated
/// on another worker thread in a round-less `populate_parallel` wave (or in a later
/// `starts_round`) inherit the exact resolution the first chunk froze instead of re-scanning
/// `MotionBlockingNoLeaves` after an earlier chunk has already placed the pyramid floor/cutout.
static SCATTERED: std::sync::OnceLock<std::sync::Mutex<ScatteredCache>> =
    std::sync::OnceLock::new();

fn shared_scattered() -> &'static std::sync::Mutex<ScatteredCache> {
    SCATTERED.get_or_init(|| std::sync::Mutex::new(ScatteredCache::default()))
}

/// One placement pass' view of the shared scattered-resolution store: the level tag every key
/// carries.
///
/// Taken once per `References::collect` / `place_step` so the generator borrow those two hold
/// stops mattering here.
struct ScatteredStore {
    seed: u64,
    preset: u8,
}

impl ScatteredStore {
    fn of(g: &Gen) -> Self {
        Self {
            seed: g.wseed(),
            preset: preset_tag(g.preset),
        }
    }

    fn key(&self, structure: usize, key: (i32, i32)) -> ScatteredKey {
        (self.seed, self.preset, structure, packed(key.0, key.1))
    }

    /// The resolution this piece already claimed, if any.
    ///
    /// This is what `StructureManager.getStartForStructure` (@0-7) hands back in vanilla: not a
    /// fresh `StructureStart`, but the instance the chunk that generated it holds — whose piece an
    /// earlier chunk has already post-processed, `HPos` and moved box included.
    fn get(&self, structure: usize, key: (i32, i32)) -> Option<ScatteredResolution> {
        let key = self.key(structure, key);
        shared_scattered()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
    }

    /// Publish the resolution a placement just made, so this piece's other chunks inherit it
    /// instead of re-scanning the heightmap. Returns whether another chunk had already claimed a
    /// different one — the only way two chunks of one piece can place at different heights.
    fn record(&self, structure: usize, key: (i32, i32), resolution: ScatteredResolution) -> bool {
        let key = self.key(structure, key);
        shared_scattered()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record(key, resolution)
    }

    /// Record `resolution` if no claim exists yet for `(structure, key)` and return the canonical
    /// resolution for that key.
    fn resolve_or_record(
        &self,
        structure: usize,
        key: (i32, i32),
        resolution: ScatteredResolution,
    ) -> ScatteredResolution {
        let key = self.key(structure, key);
        shared_scattered()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .resolve_or_record(key, resolution)
    }
}

/// Drop the cached starts. The cache keys on the level seed, so a new world already
/// starts cold; this exists for a caller that reuses a seed with different structure data.
#[cfg(all(test, megu_vanilla_data))]
pub(crate) fn reset_cache() {
    fallback_starts().clear();
    fallback_adapting_starts().clear();
    fallback_ring_i().clear();
    RING_CACHE.with(|c| c.borrow_mut().clear());
    RING_CANDIDATES.with(|c| c.borrow_mut().clear());
    *shared_scattered()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = ScatteredCache::default();
    SPAWN_OVERRIDES.with(|slot| {
        let mut cache = slot.borrow_mut();
        cache.seed = 0;
        cache.preset = 0;
        cache.map.clear();
        cache.ord.clear();
    });
    TLS_ROUND_CACHE.with(|cell| {
        *cell.borrow_mut() = None;
    });
    starts_rounds()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

// ---------------------------------------------------------------- references

/// `ChunkGenerator.createReferences` + `StructureManager.startsForStructure`.
///
/// The reference set of a structure is the starts whose bounding box intersects
/// this chunk, among the 17x17 chunk window vanilla scans, kept in the insertion
/// order the native `LongOpenHashSet` iterates.
pub(crate) struct References {
    /// (step, structure id, starts in reference order)
    items: ReferenceItems,
    step_count: usize,
    #[cfg(test)]
    rng_after: HashMap<(usize, usize), (u64, u64)>,
}

type ReferenceItems = Vec<(usize, String, Vec<(u64, Start)>)>;
type FoundStarts = HashMap<String, (usize, Vec<u64>, HashMap<u64, Start>)>;
type OrderedStarts = Vec<(usize, usize, String, Vec<(u64, Start)>)>;

/// The structure and piece boxes of each fortress referenced by this chunk.
pub(crate) fn fortress_spawn_bounds(g: &mut Gen, cx: i32, cz: i32) -> Vec<(BB, Vec<BB>)> {
    let Some(d) = defs() else {
        return Vec::new();
    };
    let mut bounds = Vec::new();
    for (x, z) in window_admitted_chunks(d, g, &d.fortress_sets, cx, cz) {
        for start in starts_cached(g, x, z).iter() {
            if let StartPieces::Fortress { pieces, .. } = &start.pieces {
                if start.intersects_chunk(cx, cz) {
                    bounds.push((
                        start.bbox,
                        pieces.iter().map(|piece| piece.bounds).collect(),
                    ));
                }
            }
        }
    }
    bounds
}

/// `StructureManager.getStructureWithPieceAt(pos, tag)`: whether a start whose
/// `structure` id is a member of the `worldgen/structure` datapack tag has a
/// bounding box containing the block position — the query `Cat.finalizeSpawn`
/// runs against `cats_spawn_as_black`. Vanilla registers a start in every
/// chunk its box intersects, so the pos chunk alone answers; Megu anchors a
/// start in one chunk, so the same admitted-chunk window `createReferences`
/// scans stands in for that index.
pub(crate) fn structure_tag_contains_pos(
    g: &mut Gen,
    wanted: &std::collections::HashSet<String>,
    pos: (i32, i32, i32),
) -> bool {
    let Some(d) = defs() else {
        return false;
    };
    if wanted.is_empty() {
        return false;
    }
    let (cx, cz) = (pos.0.div_euclid(16), pos.2.div_euclid(16));
    let active_sets = preset_masks(d, g)
        .map(|p| p.all_valid_sets.as_slice())
        .unwrap_or(&d.all_sets);
    let (x, y, z) = pos;
    for (ax, az) in window_admitted_chunks(d, g, active_sets, cx, cz) {
        for start in starts_cached(g, ax, az).iter() {
            if wanted.contains(&start.structure)
                && (start.bbox[0]..=start.bbox[3]).contains(&x)
                && (start.bbox[1]..=start.bbox[4]).contains(&y)
                && (start.bbox[2]..=start.bbox[5]).contains(&z)
            {
                return true;
            }
        }
    }
    false
}

// ------------------------------------------------------- structure spawn overrides

// `ChunkGenerator.getMobsAt(Holder<Biome>, StructureManager, MobCategory, BlockPos)`
// (`duz.a`, 415-439): the structures whose box holds the position decide, and a
// matching `StructureSpawnOverride` **replaces** the biome table — an empty one
// suppresses the category. Everything below is one owner for that decision: the
// datapack parse (`parse_spawn_overrides`), the box test, and the two readers
// (`natural_spawner::mobs_at` and, in `nether_spawn_rules.rs`, `spawners_at`).

/// One start that can hold a position in a chunk, restricted to the structures that
/// declare an override — the port's stand-in for the native chunk-keyed
/// `StructureManager.getAllStructuresAt(pos)` index.
#[derive(Clone, Debug)]
struct SpawnOverrideEntry {
    /// `StructureDef.idx`, i.e. registry enumeration order. Two structures that both
    /// cover a position resolve to the lower index, which is the order
    /// `getAllStructuresAt` builds its map in.
    idx: usize,
    /// `StructureStart.getBoundingBox()`: every piece's union.
    bbox: BB,
    /// The start's own piece boxes, in creation order. Only the `piece` bounding-box
    /// type reads them.
    pieces: Vec<BB>,
}

fn bb_contains(b: &BB, pos: (i32, i32, i32)) -> bool {
    (b[0]..=b[3]).contains(&pos.0)
        && (b[1]..=b[4]).contains(&pos.1)
        && (b[2]..=b[5]).contains(&pos.2)
}

/// `StructurePiece`'s boxes for one start, in creation order.
fn start_piece_boxes(start: &Start) -> Vec<BB> {
    match &start.pieces {
        StartPieces::Mineshaft(m) => m.pieces.iter().map(|piece| piece.bounds).collect(),
        StartPieces::Template { pieces } => pieces.iter().map(|piece| piece.bb).collect(),
        StartPieces::BuriedTreasure(piece) => vec![piece.bounds],
        StartPieces::SwampHut(piece) => vec![piece.bounds],
        StartPieces::DesertPyramid(piece) => vec![piece.bounds],
        StartPieces::JungleTemple(piece) => vec![piece.bounds],
        StartPieces::Fortress { pieces, .. } => pieces.iter().map(|piece| piece.bounds).collect(),
        StartPieces::Monument { layout, .. } => {
            layout.pieces.iter().map(|piece| piece.bounds).collect()
        }
        StartPieces::Stronghold(start) => {
            start.pieces.iter().map(|piece| piece.bounds).collect()
        }
        StartPieces::EndCity { pieces } | StartPieces::Mansion { pieces } => {
            pieces.iter().map(|piece| piece.bb).collect()
        }
        StartPieces::Jigsaw { pieces } => pieces.iter().map(|piece| piece.bb).collect(),
    }
}

/// The index row for one start, or `None` when its structure declares no override.
fn spawn_override_entry(d: &Defs, start: &Start) -> Option<SpawnOverrideEntry> {
    let def = d.structures.get(&start.structure)?;
    if def.spawn_overrides.is_empty() {
        return None;
    }
    Some(SpawnOverrideEntry {
        idx: def.idx,
        bbox: start.bbox,
        pieces: start_piece_boxes(start),
    })
}

/// The `getMobsAt` answer over an already-collected index: the override of the
/// lowest-registry-order structure whose box holds `pos`.
///
/// `Some(&[])` is a real answer — the structure suppresses the category — and is
/// deliberately distinct from `None`, which means "no override, use the biome".
fn spawn_override_from_index<'a>(
    d: &'a Defs,
    index: &[SpawnOverrideEntry],
    pos: (i32, i32, i32),
    category: &str,
) -> Option<&'a [SpawnerData]> {
    for entry in index {
        let Some(id) = d.struct_ids.get(entry.idx) else {
            continue;
        };
        let Some(def) = d.structures.get(id) else {
            continue;
        };
        let Some(over) = def.spawn_overrides.get(category) else {
            continue;
        };
        let inside = match over.bounding_box {
            OverrideBoundingBox::Full => bb_contains(&entry.bbox, pos),
            OverrideBoundingBox::Piece => entry.pieces.iter().any(|b| bb_contains(b, pos)),
        };
        if inside {
            return Some(over.spawns.as_slice());
        }
    }
    None
}

thread_local! {
    /// Per-chunk spawn-override index. `getMobsAt` runs once per spawn candidate, and
    /// the window scan that builds the index costs far more than the box tests it
    /// answers, so it is built once per `(seed, preset, chunk)`. Pure in that key.
    static SPAWN_OVERRIDES: std::cell::RefCell<SpawnOverrideCache> =
        std::cell::RefCell::new(SpawnOverrideCache {
            seed: 0,
            preset: 0,
            map: HashMap::new(),
            ord: std::collections::VecDeque::new(),
        });
}

struct SpawnOverrideCache {
    seed: u64,
    preset: u8,
    map: HashMap<(i32, i32), std::sync::Arc<Vec<SpawnOverrideEntry>>>,
    ord: std::collections::VecDeque<(i32, i32)>,
}

fn spawn_override_index_uncached(
    d: &Defs,
    g: &mut Gen,
    cx: i32,
    cz: i32,
) -> Vec<SpawnOverrideEntry> {
    let mut entries = Vec::new();
    if d.override_sets.is_empty() {
        return entries;
    }
    // Only the sets this preset can place: `starts_cached` is keyed by
    // `(seed, preset, chunk)`, so asking it about a set another dimension owns would
    // generate that dimension's starts and then store them under this one.
    let sets: Vec<usize> = match preset_masks(d, g) {
        Some(pm) => d
            .override_sets
            .iter()
            .copied()
            .filter(|set| pm.set_has_any_valid[*set])
            .collect(),
        None => d.override_sets.clone(),
    };
    if sets.is_empty() {
        return entries;
    }
    for (ax, az) in window_admitted_chunks(d, g, &sets, cx, cz) {
        for start in starts_cached(g, ax, az).iter() {
            if let Some(entry) = spawn_override_entry(d, start) {
                entries.push(entry);
            }
        }
    }
    // Registry order, so the box tests resolve a tie the way `getAllStructuresAt`
    // builds its map; two chunks listing the same start stay harmless.
    entries.sort_by_key(|entry| entry.idx);
    entries
}

fn spawn_override_index(g: &mut Gen, cx: i32, cz: i32) -> std::sync::Arc<Vec<SpawnOverrideEntry>> {
    let seed = g.wseed();
    let preset = preset_tag(g.preset);
    if let Some(hit) = SPAWN_OVERRIDES.with(|slot| {
        let mut cache = slot.borrow_mut();
        if cache.seed != seed || cache.preset != preset {
            cache.seed = seed;
            cache.preset = preset;
            cache.map.clear();
            cache.ord.clear();
        }
        cache.map.get(&(cx, cz)).cloned()
    }) {
        return hit;
    }
    let Some(d) = defs() else {
        return std::sync::Arc::new(Vec::new());
    };
    let built = std::sync::Arc::new(spawn_override_index_uncached(d, g, cx, cz));
    SPAWN_OVERRIDES.with(|slot| {
        let mut cache = slot.borrow_mut();
        if cache.seed != seed || cache.preset != preset {
            cache.seed = seed;
            cache.preset = preset;
            cache.map.clear();
            cache.ord.clear();
        }
        if let Some(existing) = cache.map.get(&(cx, cz)) {
            return existing.clone();
        }
        cache.ord.push_back((cx, cz));
        if cache.ord.len() > 256 {
            if let Some(old) = cache.ord.pop_front() {
                cache.map.remove(&old);
            }
        }
        cache.map.insert((cx, cz), built.clone());
        built
    })
}

/// `Structure.spawnOverrides().get(category)` for one structure id, read straight
/// from the datapack. The Fortress's monster table lives only here
/// (`worldgen/structure/fortress.json`), so `nether_spawn_rules` no longer carries a
/// copy of it.
pub(crate) fn structure_spawn_override(id: &str, category: &str) -> Option<&'static [SpawnerData]> {
    let d: &'static Defs = defs()?;
    let over = d.structures.get(id)?.spawn_overrides.get(category)?;
    Some(over.spawns.as_slice())
}

/// `ChunkGenerator.getMobsAt`: the spawn list that replaces the biome's table at
/// `pos` for `category`, or `None` when no structure overrides it.
///
/// `Some(&[])` means the position is inside a structure that suppresses the category
/// (`trial_chambers`, `ancient_city`); the caller must treat that as "no spawns",
/// never as "fall back to the biome".
pub(crate) fn structure_spawn_override_at(
    g: &mut Gen,
    pos: (i32, i32, i32),
    category: &str,
) -> Option<&'static [SpawnerData]> {
    let d: &'static Defs = defs()?;
    // A category no loaded structure overrides is answered without touching a chunk:
    // this is the hot-path guard for every `creature`/`ambient`/water candidate.
    if !d.spawn_override_categories.contains(category) {
        return None;
    }
    let (cx, cz) = (pos.0.div_euclid(16), pos.2.div_euclid(16));
    let index = spawn_override_index(g, cx, cz);
    spawn_override_from_index(d, &index, pos, category)
}

impl References {
    pub(crate) fn collect(g: &mut Gen, cx: i32, cz: i32) -> Self {
        let Some(d) = defs() else {
            return Self {
                items: Vec::new(),
                step_count: 0,
                #[cfg(test)]
                rng_after: HashMap::new(),
            };
        };
        // Only chunks admitted by some set can hold a start. Enumerate the grid cells that
        // can land in the window instead of scanning all 17x17 chunks; sort+dedup recovers
        // the exact row-major encounter order of the old full-window scan.
        let active_sets = preset_masks(d, g)
            .map(|p| p.all_valid_sets.as_slice())
            .unwrap_or(&d.all_sets);
        let mut interesting = window_admitted_chunks(d, g, active_sets, cx, cz);
        interesting.sort_unstable();
        interesting.dedup();
        if interesting.is_empty() {
            return Self {
                items: Vec::new(),
                step_count: 0,
                #[cfg(test)]
                rng_after: HashMap::new(),
            };
        }
        // The frozen scattered piece heights this chunk's placements start from (see
        // `ScatteredStore`), resolved before the window scan below borrows the generator.
        let scattered = ScatteredStore::of(g);
        // key -> starts, per structure id, in the encounter order of the window.
        let mut found: FoundStarts = HashMap::new();
        for (x, z) in interesting {
            for start in starts_cached(g, x, z).iter() {
                if !start.intersects_chunk(cx, cz) {
                    continue;
                }
                let Some(def) = d.structures.get(&start.structure) else {
                    continue;
                };
                let key = packed(start.key.0, start.key.1);
                // The clone is the placement-time start, and vanilla's placement-time start is
                // the *same* instance every chunk sees: `StructureStart.placeInChunk` runs on
                // the object the origin chunk holds, so a piece an earlier chunk already froze
                // keeps that height and that box. Only the pristine cache entry is per chunk.
                // (The y-only move does not reach `intersects_chunk`, which ignores y, so the
                // filter above and this overlay cannot disagree about which chunks the start
                // reaches.)
                let mut cloned = clone_start(start);
                // Only the `ScatteredFeaturePiece` families carry a frozen height; every other
                // piece family is rebuilt per chunk by vanilla too.
                if cloned.scattered_resolution().is_some() {
                    if let Some(resolution) = scattered.get(def.idx, start.key) {
                        cloned.set_scattered_resolution(resolution);
                    }
                }
                let entry = found
                    .entry(start.structure.clone())
                    .or_insert_with(|| (def.step, Vec::new(), HashMap::new()));
                entry.1.push(key);
                entry.2.insert(key, cloned);
            }
        }
        if found.is_empty() {
            return Self {
                items: Vec::new(),
                step_count: 0,
                #[cfg(test)]
                rng_after: HashMap::new(),
            };
        }
        let mut ordered: OrderedStarts = found
            .into_iter()
            .map(|(id, (step, keys, starts))| {
                let slot = d.structures.get(&id).map(|s| s.slot).unwrap_or(0);
                (step, slot, id, keys, starts)
            })
            .map(|(step, slot, id, keys, mut starts)| {
                let ordered = mineshaft::reference_order_by_type(
                    keys.into_iter()
                        .map(|k| (0usize, k)),
                )
                .into_iter()
                .map(|(_, k)| (k, starts.remove(&k).expect("start")))
                .collect::<Vec<_>>();
                (step, slot, id, ordered)
            })
            .collect();
        ordered.sort_by_key(|(step, slot, _, _)| (*step, *slot));
        let step_count = ordered.iter().map(|(step, ..)| step + 1).max().unwrap_or(0);
        Self {
            items: ordered
                .into_iter()
                .map(|(step, _, id, starts)| (step, id, starts))
                .collect(),
            step_count,
            #[cfg(test)]
            rng_after: HashMap::new(),
        }
    }

    pub(crate) fn step_count(&self) -> usize {
        self.step_count
    }

    /// `ChunkGenerator.applyBiomeDecoration`'s structure half for one step:
    /// `setFeatureSeed(populationSeed, index, step)` for every structure of the
    /// step in registry order, then `StructureStart.placeInChunk` for each start
    /// of this chunk in reference order.
    pub(crate) fn place_step(
        &mut self,
        ctx: &mut FC,
        step: usize,
        population_seed: u64,
        cx: i32,
        cz: i32,
    ) {
        #[cfg(not(test))]
        if !self.items.iter().any(|(item_step, _, _)| *item_step == step) {
            return;
        }
        let Some(d) = defs() else { return };
        let Some(step_ids) = d.by_step.get(step) else {
            return;
        };
        // The store this chunk's placements publish their scattered resolutions into.
        let scattered = ScatteredStore::of(ctx.g);
        for (index, id) in step_ids.iter().enumerate() {
            // The registry slot the scattered pieces below key their claimed height on.
            let structure_idx = d.structures.get(id).map(|def| def.idx);
            let seed = population_seed
                .wrapping_add(index as u64)
                .wrapping_add(10_000u64.wrapping_mul(step as u64));
            let mut random = crate::generation_math::Xor::seed_worldgen(seed);
            if crate::trace_env::env_str!("FEATURE_CELL_TRACE").is_some()
                || crate::trace_env::env_str!("FEATURE_WRITE_TRACE").is_some()
                || crate::trace_env::env_str!("FSEED_ARM").is_some()
            {
                crate::generation_math::XTRACE_FEAT.store(
                    ((index as i64) << 32) | step as i64,
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
            let mut mined = false;
            for (item_step, item_id, starts) in self.items.iter_mut() {
                if *item_step != step || item_id != id {
                    continue;
                }
                for (key, start) in starts.iter_mut() {
                    let (sx, sz) = (*key as i32, (*key >> 32) as i32);
                    if crate::trace_env::env_flag!("MINESHAFT_TRACE")
                        && start.structure.starts_with("minecraft:mineshaft")
                    {
                        eprintln!(
                            "MSTART {cx} {cz} {} {step} {index} {sx} {sz} {}",
                            start.structure,
                            match &start.pieces {
                                StartPieces::Mineshaft(m) => m.pieces.len(),
                                _ => 0,
                            }
                        );
                    }
                    mined = true;
                    // If a `ScatteredFeaturePiece` reaches `place_step` still unresolved
                    // (`h_pos < 0`), first re-check the shared store in case a parallel worker
                    // recorded it after `References::collect`. If a sibling chunk `(cx, cz) !=
                    // start.key` still arrives before the origin chunk, resolve `HPos`/`bounds`
                    // deterministically against the origin chunk `start.key` and publish it before
                    // placing so sibling-first or parallel waves match origin-first placement.
                    if let (Some(structure_idx), Some(resolution)) =
                        (structure_idx, start.scattered_resolution())
                    {
                        if resolution.h_pos < 0 {
                            if let Some(cached) = scattered.get(structure_idx, start.key) {
                                start.set_scattered_resolution(cached);
                            } else if (cx, cz) != start.key {
                                if let Some(origin_res) =
                                    resolve_scattered_for_origin(ctx, start, step, index)
                                {
                                    let canonical = scattered.resolve_or_record(
                                        structure_idx,
                                        start.key,
                                        origin_res,
                                    );
                                    start.set_scattered_resolution(canonical);
                                }
                            }
                        }
                    }
                    place_start(ctx, start, &mut random, cx, cz);
                    // A `ScatteredFeaturePiece` resolves its ground height once per piece
                    // lifetime and reads it back on every later chunk, so publish the resolution
                    // this placement just made: the piece's other chunks then place against the
                    // same `HPos` and the same box instead of re-deriving both from their own
                    // `postProcess` random (`elm.a` @4-10 draws `-random.nextInt(3)` before
                    // `ejp.a` early-returns, so a re-derivation moves the whole piece).
                    if let (Some(structure_idx), Some(resolution)) =
                        (structure_idx, start.scattered_resolution())
                    {
                        if resolution.h_pos >= 0
                            && scattered.record(structure_idx, start.key, resolution)
                        {
                            eprintln!(
                                "SPIPE_SCATTER {} placed into chunk ({cx},{cz}) with {resolution:?}, \
                                 which its own chunk ({},{}) had already resolved",
                                start.structure, start.key.0, start.key.1
                            );
                        }
                    }
                }
            }
            let _ = mined;
            #[cfg(test)]
            self.rng_after.insert((step, index), random.state128());
        }
    }
}

/// Deterministically resolve an unresolved `ScatteredFeaturePiece` (`h_pos < 0`) against its
/// origin chunk `start.key = (sx, sz)` when a sibling chunk `(cx, cz) != start.key` runs
/// `place_step` before the origin chunk has recorded its resolution.
///
/// Vanilla's `StructureStart.placeInChunk` mutates one shared `StructurePiece` instance owned by
/// the origin chunk, so the origin chunk's `postProcess` RNG (`DesertPyramidPiece`) or clip box
/// (`SwampHutPiece` / `JungleTemplePiece`) fixes `HPos` and the moved `BoundingBox` for all
/// sibling chunks. Pre-resolving `DesertPyramidPiece` against `start.key` before `place_start`
/// also prevents two parallel workers decorating the origin and a sibling chunk simultaneously
/// from each resolving a different `-random.nextInt(3)` Y offset before either records into
/// `ScatteredCache`.
fn resolve_scattered_for_origin(
    ctx: &mut FC,
    start: &Start,
    step: usize,
    index: usize,
) -> Option<ScatteredResolution> {
    let (sx, sz) = start.key;
    match &start.pieces {
        StartPieces::DesertPyramid(piece) => {
            if piece.height_state.h_pos >= 0 {
                return Some(ScatteredResolution {
                    h_pos: piece.height_state.h_pos,
                    bounds: piece.bounds,
                });
            }
            let origin_pop = pop_seed(ctx.g.wseed(), sx.wrapping_mul(16), sz.wrapping_mul(16));
            let origin_seed = origin_pop
                .wrapping_add(index as u64)
                .wrapping_add(10_000u64.wrapping_mul(step as u64));
            let mut origin_rng = crate::generation_math::Xor::seed_worldgen(origin_seed);
            let y_offset = -origin_rng.next_bound(3);
            let mut min_y = ctx.g.min_y + ctx.g.height;
            let mut any = false;
            for wz in piece.bounds[2]..=piece.bounds[5] {
                for wx in piece.bounds[0]..=piece.bounds[3] {
                    min_y = min_y.min(ctx.heightmap(
                        HeightmapKind::MotionBlockingNoLeaves,
                        wx,
                        wz,
                    ));
                    any = true;
                }
            }
            if !any {
                return None;
            }
            let h_pos = min_y;
            let dy = h_pos - piece.bounds[1] + y_offset;
            let mut bounds = piece.bounds;
            bounds[1] = bounds[1].wrapping_add(dy);
            bounds[4] = bounds[4].wrapping_add(dy);
            Some(ScatteredResolution { h_pos, bounds })
        }
        StartPieces::SwampHut(piece) => resolve_average_scattered_for_origin(
            ctx,
            piece.height_state.h_pos,
            piece.bounds,
            sx,
            sz,
        ),
        StartPieces::JungleTemple(piece) => resolve_average_scattered_for_origin(
            ctx,
            piece.height_state.h_pos,
            piece.bounds,
            sx,
            sz,
        ),
        _ => None,
    }
}

fn resolve_average_scattered_for_origin(
    ctx: &mut FC,
    h_pos: i32,
    mut bounds: BB,
    sx: i32,
    sz: i32,
) -> Option<ScatteredResolution> {
    if h_pos >= 0 {
        return Some(ScatteredResolution { h_pos, bounds });
    }
    let (ox0, oz0) = (sx << 4, sz << 4);
    let origin_min_y = ctx.g.world_min_y;
    let origin_max_y = ctx.g.world_min_y + ctx.g.world_height - 1;
    if !(origin_min_y..=origin_max_y).contains(&64) {
        return None;
    }
    let mut sum = 0i32;
    let mut count = 0i32;
    for wz in bounds[2].max(oz0)..=bounds[5].min(oz0 + 15) {
        for wx in bounds[0].max(ox0)..=bounds[3].min(ox0 + 15) {
            sum += ctx.heightmap(HeightmapKind::MotionBlockingNoLeaves, wx, wz);
            count += 1;
        }
    }
    if count == 0 {
        return None;
    }
    let resolved_h_pos = sum / count;
    let dy = resolved_h_pos - bounds[1];
    bounds[1] = bounds[1].wrapping_add(dy);
    bounds[4] = bounds[4].wrapping_add(dy);
    Some(ScatteredResolution {
        h_pos: resolved_h_pos,
        bounds,
    })
}

fn clone_start(start: &Start) -> Start {
    Start {
        structure: start.structure.clone(),
        key: start.key,
        bbox: start.bbox,
        stub: start.stub,
        pieces: match &start.pieces {
            StartPieces::Mineshaft(m) => {
                StartPieces::Mineshaft(Box::new(mineshaft::clone_start(m)))
            }
            StartPieces::Template { pieces } => StartPieces::Template {
                pieces: pieces.clone(),
            },
            StartPieces::BuriedTreasure(p) => StartPieces::BuriedTreasure(p.clone()),
            StartPieces::SwampHut(p) => StartPieces::SwampHut(p.clone()),
            StartPieces::DesertPyramid(p) => StartPieces::DesertPyramid(p.clone()),
            StartPieces::JungleTemple(p) => StartPieces::JungleTemple(p.clone()),
            StartPieces::Fortress { pieces, loots } => StartPieces::Fortress {
                pieces: pieces.clone(),
                loots: loots.clone(),
            },
            StartPieces::Monument { layout, loots } => StartPieces::Monument {
                layout: layout.clone(),
                loots: loots.clone(),
            },
            StartPieces::Stronghold(s) => StartPieces::Stronghold(s.clone()),
            StartPieces::EndCity { pieces } => StartPieces::EndCity {
                pieces: pieces.clone(),
            },
            StartPieces::Mansion { pieces } => StartPieces::Mansion {
                pieces: pieces.clone(),
            },
            StartPieces::Jigsaw { pieces } => StartPieces::Jigsaw {
                pieces: pieces.clone(),
            },
        },
    }
}

fn log_single_piece_loots(label: &str, loots: &[mineshaft::SinglePieceLoot]) {
    if !crate::trace_env::env_flag!("SPIPE_PAYLOAD") {
        return;
    }
    for loot in loots {
        if loot.kind != mineshaft::LootKind::Chest {
            eprintln!(
                "SPIPE_PAYLOAD {label} {:?} @ {:?} table={} seed={}",
                loot.kind, loot.pos, loot.table, loot.seed
            );
        }
    }
}

/// `StructureStart.placeInChunk`: the pieces whose boxes meet the chunk, then the
/// structure's `afterPlace`.
fn place_start(ctx: &mut FC, start: &mut Start, random: &mut crate::generation_math::Xor, cx: i32, cz: i32) {
    let (x0, z0) = (cx << 4, cz << 4);
    // Vanilla's clip is `new BoundingBox(chunkPos.getMinBlockX(), level.getMinBuildHeight(),
    // ..., level.getMaxBuildHeight(), ...)`, i.e. the **world** window. Keeping the
    // generator window here would drop every piece cell above y=127 even when the
    // storage layer accepts it (the End City tower: 273 cells at 128..143).
    let mut chunk_bb: BB = [
        x0,
        ctx.g.world_min_y,
        z0,
        x0 + 15,
        ctx.g.world_min_y + ctx.g.world_height - 1,
        z0 + 15,
    ];
    match &mut start.pieces {
        StartPieces::Mineshaft(m) => {
            mineshaft::place_start(ctx, random, cx, cz, start.key, m);
        }
        StartPieces::Template { pieces } => {
            let Some(reg) = crate::block_registry::breg() else {
                return;
            };
            let seed = ctx.g.wseed();
            let out = with_templates(|templates| {
                structure_template::place_structure(
                    ctx,
                    templates,
                    pieces,
                    random,
                    seed,
                    &mut chunk_bb,
                    start.stub,
                    reg,
                )
            });
            if let Ok(out) = out {
                crate::structure_template::stage_payloads(ctx, out);
            }
        }
        StartPieces::BuriedTreasure(p) => {
            let res = p.post_process(ctx, random, chunk_bb);
            log_single_piece_loots("buried_treasure", &res.loots);
        }
        StartPieces::SwampHut(p) => {
            let res = p.post_process(ctx, chunk_bb);
            log_single_piece_loots("swamp_hut", &res.loots);
        }
        StartPieces::DesertPyramid(p) => {
            let seed = ctx.g.wseed();
            let mut level_rng = crate::generation_math::Xor::seed(seed)
                .splitter()
                .of_str("minecraft:worldgen_region_random")
                .splitter()
                .pos(cx << 4, 0, cz << 4);
            let mut res = p.post_process(ctx, random, &mut level_rng, seed as i64, chunk_bb);
            mineshaft::DesertPyramidStructure::after_place(
                std::slice::from_ref(p),
                ctx,
                seed as i64,
                chunk_bb,
                &mut res,
            );
            log_single_piece_loots("desert_pyramid", &res.loots);
        }
        StartPieces::JungleTemple(p) => {
            let res = p.post_process(ctx, random, chunk_bb);
            log_single_piece_loots("jungle_temple", &res.loots);
        }
        StartPieces::Fortress { pieces, loots } => {
            let Some(reg) = crate::block_registry::breg() else {
                return;
            };
            mineshaft::place_fortress_chunk(ctx, reg, pieces, random, chunk_bb, loots);
        }
        StartPieces::Monument { layout, loots } => {
            let Some(reg) = crate::block_registry::breg() else {
                return;
            };
            let sea = ctx.g.sea;
            let mut elders = Vec::new();
            mineshaft::place_monument_chunk(
                ctx,
                reg,
                layout,
                random,
                chunk_bb,
                sea,
                loots,
                &mut elders,
            );
            for ((x, y, z), id) in &elders {
                ctx.push_entity(id, [*x as f64 + 0.5, *y as f64, *z as f64 + 0.5], 0.0);
            }
            if crate::trace_env::env_flag!("SPIPE_PAYLOAD") && !elders.is_empty() {
                eprintln!("SPIPE_PAYLOAD monument elders={elders:?}");
            }
        }
        StartPieces::Stronghold(s) => {
            let out = mineshaft::place_stronghold_chunk(ctx, s, chunk_bb, random);
            for payload in &out.payloads {
                if let mineshaft::StrongholdPayload::SilverfishSpawner { pos } = payload {
                    ctx.push_spawner(*pos, "minecraft:silverfish");
                    if crate::trace_env::env_flag!("SPIPE_PAYLOAD") {
                        eprintln!("SPIPE_PAYLOAD stronghold silverfish_spawner @ {pos:?}");
                    }
                }
            }
        }
        StartPieces::EndCity { pieces } => {
            let Some(reg) = crate::block_registry::breg() else {
                return;
            };
            let seed = ctx.g.wseed();
            let out = with_templates(|templates| {
                structure_template::place_end_city_chunk(
                    ctx,
                    templates,
                    pieces,
                    random,
                    &chunk_bb,
                    seed,
                    reg,
                )
            });
            if let Ok(out) = out {
                crate::structure_template::stage_payloads(ctx, out);
            }
        }
        StartPieces::Mansion { pieces } => {
            let Some(reg) = crate::block_registry::breg() else {
                return;
            };
            let seed = ctx.g.wseed();
            let out = with_templates(|templates| {
                structure_template::place_mansion_chunk(
                    ctx,
                    templates,
                    pieces,
                    random,
                    &chunk_bb,
                    seed,
                    reg,
                )
            });
            if let Ok(out) = out {
                crate::structure_template::stage_payloads(ctx, out);
            }
        }
        StartPieces::Jigsaw { pieces } => {
            let Some(reg) = crate::block_registry::breg() else {
                return;
            };
            let seed = ctx.g.wseed() as i64;
            let _ = place_jigsaw_chunk_live(ctx, pieces, seed, random, chunk_bb, reg);
        }
    }
}

fn packed(x: i32, z: i32) -> u64 {
    u64::from(x as u32) | (u64::from(z as u32) << 32)
}

// ---------------------------------------------------------------- beardifier

/// Collect one start's beardifier contribution, verbatim from the original
/// `beard_chunk_data` loop. Extracted so the adapting-only path and the tests' full-start
/// reference share one implementation of the piece filtering and summation order.
fn beard_push_start(data: &mut BeardChunkData, d: &Defs, cx: i32, cz: i32, start: &Start) {
    let Some(def) = d.structures.get(&start.structure) else {
        return;
    };
    if def.adjustment == BeardAdjustment::None {
        return;
    }
    if !bb_close_to_chunk(&start.bbox, cx, cz, 12) {
        return;
    }
    let trace_here = crate::trace_env::env_str!("BEARD_TRACE")
        .is_some_and(|want| want == "all" || want == format!("{cx},{cz}"));
    let (x0, z0) = (cx << 4, cz << 4);
    // Vanilla filters per *piece* (`StructurePiece.isCloseToChunk(chunk, 12)`),
    // not per start: a start's union box may reach this chunk through a piece
    // that does not.
    let mut push = |b: &BB| {
        if !bb_close_to_chunk(b, cx, cz, 12) {
            return;
        }
        // The ids are only needed by `BEARD_TRACE`: a rigid box that the saved
        // reference chunk does not justify has to name the start that produced it.
        if trace_here {
            eprintln!(
                "BEARDPIECE {cx},{cz} {} start={},{} bb={:?}",
                start.structure, start.key.0, start.key.1, b
            );
        }
        data.rigids.push(BeardRigid {
            min: [b[0], b[1], b[2]],
            max: [b[3], b[4], b[5]],
            adjustment: def.adjustment,
            ground_level_delta: 0,
        });
    };
    match &start.pieces {
        StartPieces::Mineshaft(m) => {
            for piece in &m.pieces {
                push(&piece.bounds);
            }
        }
        StartPieces::Template { pieces } => {
            for piece in pieces {
                push(&piece.bb);
            }
        }
        StartPieces::BuriedTreasure(p) => push(&p.bounds),
        StartPieces::SwampHut(p) => push(&p.bounds),
        StartPieces::DesertPyramid(p) => push(&p.bounds),
        StartPieces::JungleTemple(p) => push(&p.bounds),
        StartPieces::Fortress { pieces, .. } => {
            for piece in pieces {
                push(&piece.bounds);
            }
        }
        StartPieces::Monument { layout, .. } => {
            for piece in &layout.pieces {
                push(&piece.bounds);
            }
        }
        StartPieces::Stronghold(s) => {
            for piece in &s.pieces {
                push(&piece.bounds);
            }
        }
        StartPieces::EndCity { pieces } | StartPieces::Mansion { pieces } => {
            for piece in pieces {
                push(&piece.bb);
            }
        }
        StartPieces::Jigsaw { pieces } => {
            for piece in pieces {
                if !bb_close_to_chunk(&piece.bb, cx, cz, 12) {
                    continue;
                }
                if piece.is_rigid() {
                    data.rigids.push(BeardRigid {
                        min: [piece.bb[0], piece.bb[1], piece.bb[2]],
                        max: [piece.bb[3], piece.bb[4], piece.bb[5]],
                        adjustment: def.adjustment,
                        ground_level_delta: piece.ground_level_delta(),
                    });
                }
                for j in &piece.junctions {
                    if j.source_x > x0 - 12
                        && j.source_z > z0 - 12
                        && j.source_x < x0 + 27
                        && j.source_z < z0 + 27
                    {
                        data.junctions.push(*j);
                    }
                }
            }
        }
    }
}

/// `Beardifier.forStructuresInChunk`: every start whose structure adapts terrain,
/// with each piece close to this chunk turned into a rigid box, plus the jigsaw
/// junctions whose source lies within 12 blocks of the chunk.
fn beard_chunk_data(g: &mut Gen, cx: i32, cz: i32) -> BeardChunkData {
    let Some(d) = defs() else {
        return BeardChunkData::default();
    };
    let mut data = BeardChunkData::default();
    // Generating a start is expensive (a template structure reads neighbour columns for
    // its heightmaps), so first ask the cheap question: does any terrain-adapting set
    // admit a chunk in the ±8 window? Enumerate only the spread grid cells and the nearby
    // stronghold indices that can land there, then sort+dedup to keep the row-major order.
    let active_adapting = preset_masks(d, g)
        .map(|p| p.adapting_valid_sets.as_slice())
        .unwrap_or(&d.adapting_sets);
    let mut interesting = window_admitted_chunks(d, g, active_adapting, cx, cz);
    interesting.sort_unstable();
    interesting.dedup();
    if interesting.is_empty() {
        return data;
    }
    let interesting_len = interesting.len();
    for (x, z) in interesting {
        // Adapting-only: a beard read never generates a mineshaft, monument, shipwreck,
        // ocean ruin, buried treasure or ruined portal.
        for (_, start) in adapting_starts_cached(g, x, z).iter() {
            beard_push_start(&mut data, d, cx, cz, start);
        }
    }
    // `BEARD_TRACE=<cx>,<cz>`: the beardifier input for one chunk, after every start in the
    // +/-8 window has been asked. This is the answer `NoiseChunk.fillFromNoise` shapes the
    // terrain with, so a feature-time column read that disagrees with the same chunk's
    // un-beardified dump is attributed here instead of inferred from a four-block height
    // difference (measured 2026-11-16 on the Nether `(-25,22)` delta: the port's beard was
    // non-empty while the saved reference chunk carries no structure start at all).
    if crate::trace_env::env_str!("BEARD_TRACE").is_some_and(|want| {
        want == "all" || want == format!("{cx},{cz}")
    }) {
        eprintln!(
            "BEARD {cx},{cz} rigids={} junctions={} interesting={}",
            data.rigids.len(),
            data.junctions.len(),
            interesting_len
        );
    }
    data
}

/// The resolver `worldgen` calls for a chunk's columns.
pub(crate) fn beard_resolver(g: &mut Gen, cx: i32, cz: i32) -> BeardChunkData {
    beard_chunk_data(g, cx, cz)
}

/// Register the pipeline's beardifier resolver with the terrain layer.
pub(crate) fn register_beard_resolver() {
    worldgen::register_beard_resolver(beard_resolver);
}

// ---------------------------------------------------------------- tests

/// The synthetic pack the placement, window and defs-loader fixtures share: one
/// `worldgen/structure` payload and the production loader admission path.
#[cfg(test)]
mod pipeline_test_support {
    /// A `worldgen/structure` payload the placement tests hang a synthetic set off.
    pub(super) const SYNTHETIC_STRUCTURE: &str =
        r#"{"type":"minecraft:buried_treasure","step":"surface_structures","biomes":["minecraft:plains"]}"#;

    /// A synthetic pack loaded through the production loader, so a placement test
    /// exercises the same parse and admission path a datapack does.
    #[cfg(megu_vanilla_data)]
    pub(super) fn synthetic_defs(structures: &[(&str, &str)], sets: &[(&str, &str)]) -> super::Defs {
        let structures: Vec<(String, Vec<u8>)> = structures
            .iter()
            .map(|(id, json)| ((*id).to_owned(), json.as_bytes().to_vec()))
            .collect();
        let sets: Vec<(String, Vec<u8>)> = sets
            .iter()
            .map(|(id, json)| ((*id).to_owned(), json.as_bytes().to_vec()))
            .collect();
        super::load_defs_from_files(&structures, &sets).expect("synthetic defs load")
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod pipeline_tests {
    use super::pipeline_test_support::{synthetic_defs, SYNTHETIC_STRUCTURE};
    use super::*;

    #[test]
    fn valid_biome_samples_noise_quarts_without_voronoi_zoom() {
        // Touches process-global generator/registry state; serialized on the world guard.
        let _guard = crate::world_guard();
        let mut g = Gen::load_preset(4242, crate::name_to_state, worldgen::NoisePreset::Nether)
            .expect("nether gen");
        // A biome boundary distinguishes the structure's quart lookup from the
        // LevelReader lookup. Include negative coordinates to exercise >> 2.
        let (pos, noise, blended) = (-392..=-360)
            .find_map(|x| {
                (340..=380).find_map(|z| {
                    let pos = (x, 88, z);
                    let (_, leaf) = g.biome_quart(x >> 2, 88 >> 2, z >> 2, None)?;
                    let noise = g.biome_name_of_leaf(leaf)?;
                    let blended = FC::new(&mut g).biome(x, 88, z)?;
                    (noise != blended).then_some((pos, noise, blended))
                })
            })
            .expect("nether boundary with differing quart and blended biomes");
        assert!(valid_biome(&mut g, &HashSet::from([noise]), pos));
        assert!(!valid_biome(&mut g, &HashSet::from([blended]), pos));
    }

    /// One generator per seed, built on first use: admission is a pure function of
    /// `(seed, set, chunk)`, and the concentric-ring arm is the only one that reads the
    /// generator, so a fixture of spread rows never pays for one.
    fn gen_for(gens: &mut HashMap<u64, Gen>, seed: u64) -> &mut Gen {
        gens.entry(seed).or_insert_with(|| {
            Gen::load(seed, crate::name_to_state).expect("overworld generator for admission")
        })
    }

    /// `isStructureChunk` for a set id (null when the set did not load).
    fn admits(
        gens: &mut HashMap<u64, Gen>,
        set_id: &str,
        seed: u64,
        x: i32,
        z: i32,
    ) -> Option<bool> {
        let d = defs()?;
        let &set = d.by_id.get(set_id)?;
        Some(set_admits(d, gen_for(gens, seed), set, seed, x, z, 0))
    }

    /// `isPlacementChunk` alone: the column the exclusion fixture records separately from
    /// the frequency reducer and the zone.
    fn candidate_only(set_id: &str, seed: u64, x: i32, z: i32) -> Option<bool> {
        let d = defs()?;
        let &set = d.by_id.get(set_id)?;
        Some(candidate_admits(d, set, seed, x, z))
    }

    /// `(spacing, separation, salt, triangular)` of a spread set, read back from its
    /// loaded placement.
    ///
    /// The exclusion tests measure a zone against the *other* set's candidate chunks, and
    /// those chunks have to come from the same placement data the pipeline uses rather
    /// than a restatement of it in the test.
    fn spread_params(d: &Defs, set: usize) -> (i32, i32, i32, bool) {
        let PlacementDef::Spread {
            spacing,
            separation,
            triangular,
            ..
        } = &d.sets[set].placement
        else {
            panic!("set {set} is not a random_spread set");
        };
        (
            *spacing,
            *separation,
            d.sets[set].placement.base().salt,
            *triangular,
        )
    }

    /// Every candidate chunk of a spread set within `radius` cells of the origin.
    fn candidate_chunks(d: &Defs, set: usize, seed: u64, radius: i32) -> HashSet<(i32, i32)> {
        let (spacing, separation, salt, triangular) = spread_params(d, set);
        let spread = mineshaft::spread_placement(spacing, separation, salt, triangular)
            .expect("spread parameters");
        let mut out = HashSet::new();
        for cell_x in -radius..=radius {
            for cell_z in -radius..=radius {
                out.insert(potential_chunk_from_cell(
                    cell_x, cell_z, spacing, spread, seed,
                ));
            }
        }
        out
    }

    /// The lazy per-index path and the eager all-128 path must pick the exact same
    /// relocated chunk for every stronghold index on seed 0 (the benchmark seed). The
    /// eager path threads one `biome_quart` `last` hint across all 128; the lazy path
    /// resolves each index with `last = None`. On this seed they agree for all 128.
    #[test]
    fn lazy_ring_indices_match_eager_concentric_rings() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        reset_cache();
        let d = defs().expect("structure definitions load");
        let &set = d.by_id.get("minecraft:strongholds").expect("strongholds set");
        let mut g = Gen::load(0, crate::name_to_state).expect("overworld gen");
        let seed = g.wseed();
        let (distance, spread, count, preferred_biomes) =
            ring_params(d, &g, set).expect("stronghold set is concentric rings");
        let preferred: HashSet<u16> = preferred_biomes
            .iter()
            .filter_map(|name| g.biome_leaf_of_name(name))
            .collect();
        let mut last: Option<u16> = None;
        let eager = mineshaft::concentric_rings(seed, distance, spread, count, |candidate, rng| {
            mineshaft::concentric_rings_target(
                candidate,
                rng,
                112,
                |qx, qy, qz| {
                    let res = g.biome_quart(qx, qy, qz, last);
                    if let Some((_, leaf)) = res {
                        last = Some(leaf);
                    }
                    res
                },
                |b| b.is_some_and(|(_, leaf)| preferred.contains(&leaf)),
            )
        })
        .expect("rings resolve");
        assert_eq!(eager.len(), 128);
        let candidates = ring_candidates_cached(d, &g, set);
        assert_eq!(candidates.len(), 128, "the candidate list is pure in (seed, set)");
        let lazy: Vec<(i32, i32)> = (0..count).map(|i| ring_chunk_i(d, &mut g, set, i)).collect();
        assert_eq!(
            lazy, eager,
            "lazy per-index resolution must match the eager path index for index"
        );
        // Membership via the admission helper agrees with the eager set too.
        let mut eager_set = eager;
        eager_set.sort_unstable();
        eager_set.dedup();
        for &(cx, cz) in &eager_set {
            assert!(
                ring_admit(d, &mut g, set, cx, cz),
                "eager ring chunk ({cx},{cz}) was not admitted lazily"
            );
        }
    }

    /// The grid-cell enumeration must be exactly the brute-force 17x17 scan, in the same
    /// row-major order, for every set and for the adapting subset, including negative
    /// coordinates and a real stronghold chunk (which exercises the Rings branch).
    #[test]
    fn window_admitted_chunks_matches_full_window_scan() {
        // Touches process-global generator/registry state; serialized on the world guard.
        let _guard = crate::world_guard();
        let d = defs().expect("structure definitions load");
        let mut g = Gen::load(0, crate::name_to_state).expect("overworld gen");
        let seed = g.wseed();
        let all_sets: Vec<usize> = (0..d.sets.len()).collect();
        let adapting = d.adapting_sets.clone();
        let sh_set = *d.by_id.get("minecraft:strongholds").expect("strongholds set");
        let sh: Vec<(i32, i32)> = ring_chunks(d, &mut g, sh_set).iter().copied().collect();
        let sh_pos = sh[0];
        for (cx, cz) in [
            (0, 0),
            (-37, -19),
            (64, -8),
            (-5, 80),
            sh_pos,
            (sh_pos.0 + 1, sh_pos.1 - 1),
        ] {
            for sets in [&all_sets, &adapting] {
                let mut got = window_admitted_chunks(d, &mut g, sets, cx, cz);
                got.sort_unstable();
                got.dedup();
                // The brute-force scan is already in row-major (x outer, z inner) order.
                let mut want: Vec<(i32, i32)> = Vec::new();
                for x in cx - 8..=cx + 8 {
                    for z in cz - 8..=cz + 8 {
                        if sets
                            .iter()
                            .any(|&s| set_admits(d, &mut g, s, seed, x, z, 0))
                        {
                            want.push((x, z));
                        }
                    }
                }
                assert_eq!(got, want, "window ({cx},{cz}), {} sets", sets.len());
            }
        }
    }

    /// Beard resolution must produce exactly the same rigids/junctions as the original
    /// full-start path, while never generating a start from a non-adapting set.
    #[test]
    fn beard_chunk_data_matches_full_start_reference_without_non_adapting() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        reset_cache();
        let d = defs().expect("structure definitions load");
        let mut g = Gen::load(4242, crate::name_to_state).expect("overworld gen");
        let sh_set = *d.by_id.get("minecraft:strongholds").expect("strongholds set");
        let mut sh: Vec<(i32, i32)> = ring_chunks(d, &mut g, sh_set).iter().copied().collect();
        sh.sort_unstable();
        let (cx, cz) = sh
            .into_iter()
            .find(|&(cx, cz)| {
                starts_cached(&mut g, cx, cz)
                    .iter()
                    .any(|s| s.structure == "minecraft:stronghold")
            })
            .expect("a stronghold chunk that generates a start");

        let got = beard_chunk_data(&mut g, cx, cz);
        assert!(!got.is_empty(), "the stronghold chunk must contribute a beard");

        // Reference: the original algorithm — 289-chunk candidate scan over adapting
        // sets, full start list, then the shared per-start beard collection.
        let seed = g.wseed();
        let mut reference = BeardChunkData::default();
        for x in cx - 8..=cx + 8 {
            for z in cz - 8..=cz + 8 {
                if d.adapting_sets
                    .iter()
                    .any(|&s| placement_chunk_admits(d, &mut g, s, seed, x, z))
                {
                    for start in starts_cached(&mut g, x, z).iter() {
                        beard_push_start(&mut reference, d, cx, cz, start);
                    }
                }
            }
        }
        assert_eq!(got, reference, "beard data changed with the adapting-only path");

        // No start from a non-adapting set may appear on the beard path.
        let mut non_adapting_structures: HashSet<&str> = HashSet::new();
        for &s in &d.non_adapting_sets {
            for (id, _) in &d.sets[s].entries {
                non_adapting_structures.insert(id.as_str());
            }
        }
        let adapting = adapting_starts_cached(&mut g, cx, cz);
        assert!(!adapting.is_empty());
        for (_, start) in adapting.iter() {
            assert!(
                !non_adapting_structures.contains(start.structure.as_str()),
                "beard path generated non-adapting structure {}",
                start.structure
            );
        }
    }

    /// The native fixture: `SCENE`/`RIGID`/`JUNC`/`SAMPLE` (Beardifier densities),
    /// `ADMIT` (per-set admission), `EXCL` (the exclusion zone changing an answer) and
    /// `RING` (the concentric-ring chunks native admits).
    #[test]
    fn beardifier_density_and_structure_admission_match_1211_native() {
        const TSV: &str = include_str!("../tests/data/beardifier_pipeline_1211.tsv");
        let mut scenes: HashMap<String, BeardChunkData> = HashMap::new();
        let mut expected: HashMap<(String, i32, i32, i32), u64> = HashMap::new();
        let mut gens: HashMap<u64, Gen> = HashMap::new();
        let mut admits_rows = 0usize;
        let mut excl_rows = 0usize;
        let mut ring_rows = 0usize;
        let mut checked_admits = 0usize;
        let mut checked_excl = 0usize;
        let mut checked_density = 0usize;
        for line in TSV.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            let number = |i: usize| f[i].parse::<i64>().unwrap();
            match f[0] {
                "SCENE" => {
                    scenes.insert(f[1].to_owned(), BeardChunkData::default());
                }
                "RIGID" => {
                    let data = scenes.get_mut(f[1]).expect("RIGID before SCENE");
                    data.rigids.push(BeardRigid {
                        min: [number(2) as i32, number(3) as i32, number(4) as i32],
                        max: [number(5) as i32, number(6) as i32, number(7) as i32],
                        adjustment: BeardAdjustment::parse(f[8]).expect("adjustment"),
                        ground_level_delta: number(9) as i32,
                    });
                }
                "JUNC" => {
                    let data = scenes.get_mut(f[1]).expect("JUNC before SCENE");
                    data.junctions.push(crate::worldgen::BeardJunction {
                        source_x: number(2) as i32,
                        source_ground_y: number(3) as i32,
                        source_z: number(4) as i32,
                        delta_y: number(5) as i32,
                        rigid: f[6] == "rigid",
                    });
                }
                "SAMPLE" => {
                    let bits = u64::from_str_radix(f[5], 16).expect("density bits");
                    expected.insert(
                        (f[1].to_owned(), number(2) as i32, number(3) as i32, number(4) as i32),
                        bits,
                    );
                }
                "SCENEMETA" => {}
                "ADMIT" => {
                    admits_rows += 1;
                    let want = f[5] == "1";
                    let seed = number(2) as u64;
                    let got = admits(&mut gens, f[1], seed, number(3) as i32, number(4) as i32)
                        .unwrap_or_else(|| panic!("set {} did not load", f[1]));
                    assert_eq!(got, want, "admission {} seed {seed} ({}, {})", f[1], f[3], f[4]);
                    checked_admits += 1;
                }
                "EXCL" => {
                    excl_rows += 1;
                    let seed = number(1) as u64;
                    let (x, z) = (number(2) as i32, number(3) as i32);
                    let want_placement = f[4] == "1";
                    let want_admitted = f[5] == "1";
                    assert_eq!(
                        candidate_only("minecraft:pillager_outposts", seed, x, z),
                        Some(want_placement),
                        "pillager candidate chunk seed {seed} ({x}, {z})"
                    );
                    assert_eq!(
                        admits(&mut gens, "minecraft:pillager_outposts", seed, x, z),
                        Some(want_admitted),
                        "pillager exclusion seed {seed} ({x}, {z})"
                    );
                    checked_excl += 1;
                }
                "RING" => {
                    ring_rows += 1;
                    // Native emitted these chunks from `isStructureChunk` on the
                    // concentric-rings placement, so each one is the relocation of one of
                    // the 128 candidates: the port must admit exactly these, and it can
                    // only do so by routing the rings through the candidate list.
                    let (seed, x, z) =
                        (number(1) as u64, number(2) as i32, number(3) as i32);
                    assert_eq!(
                        admits(&mut gens, "minecraft:strongholds", seed, x, z),
                        Some(true),
                        "native stronghold ring chunk seed {seed} ({x}, {z})"
                    );
                }
                other => panic!("unexpected fixture row {other}"),
            }
        }
        for ((scene, x, y, z), bits) in expected {
            let data = scenes.get(&scene).expect("scene");
            let got = compute_beardifier(data, x, y, z);
            assert_eq!(
                got.to_bits(),
                bits,
                "beardifier {scene} at ({x}, {y}, {z}): {got} vs {}",
                f64::from_bits(bits)
            );
            checked_density += 1;
        }
        assert_eq!(scenes.len(), 21);
        assert_eq!(checked_density, 420);
        assert_eq!(admits_rows, 3320);
        assert_eq!(checked_admits, admits_rows);
        assert_eq!(excl_rows, 73);
        assert_eq!(checked_excl, excl_rows);
        assert_eq!(ring_rows, 8);
    }

    /// The empty structure set must be the zero the port's build places: a chunk with no
    /// adapting structure adds nothing to the terrain density.
    #[test]
    fn an_empty_beard_set_adds_nothing() {
        let data = BeardChunkData::default();
        for (x, y, z) in [(0, 0, 0), (-20, 63, 7), (15, 320, -15)] {
            assert_eq!(compute_beardifier(&data, x, y, z).to_bits(), 0.0f64.to_bits());
        }
    }

    /// A column set built while the beardifier is resolving is the preliminary answer and
    /// must not enter the per-chunk cache: the same chunk's final columns need the data the
    /// nested build could not ask for.
    #[test]
    fn preliminary_columns_are_not_cached_as_final() {
        // The installed generator and the process-wide beard resolver this fixture
        // registers cannot be undone; run in a child like the other generated-world
        // fixtures so later tests still see an uninitialised worldgen.
        if crate::test_support::isolated_world_test() {
            return;
        }
        use std::sync::atomic::{AtomicBool, Ordering};
        static NESTED: AtomicBool = AtomicBool::new(false);
        // A resolver for every chunk: the first call forces a nested terrain read (as a
        // structure's heightmap query does); afterwards every chunk carries empty data.
        fn resolver(g: &mut Gen, cx: i32, cz: i32) -> BeardChunkData {
            if !NESTED.swap(true, Ordering::SeqCst) {
                let _ = g.top_ws(cx * 16 + 24, cz * 16 + 8);
            }
            BeardChunkData::default()
        }
        let _guard = crate::worldgen::lock_gen_for_tests();
        assert!(crate::worldgen::init(7, crate::name_to_state));
        let _beard_guard =
            crate::worldgen::beard_resolver_test_guard::BeardResolverGuard::install(resolver);
        // Chunk (0,0) asks for (1,0) while resolving, which used to leave a cache entry
        // without beard data; the direct read must rebuild it.
        let first = crate::worldgen::chunk_cols(0, 0).expect("columns");
        assert!(crate::worldgen::cols_have_beard(&first));
        let nested = crate::worldgen::chunk_cols(1, 0).expect("columns");
        assert!(
            crate::worldgen::cols_have_beard(&nested),
            "a preliminary column set was served from the cache"
        );
    }

    /// The pipeline must load every set and structure of the pinned data: a silently
    /// missing set admits nothing and looks like a seed without structures.
    #[test]
    fn all_pinned_sets_and_structures_load() {
        let d = defs().expect("structure definitions load");
        assert_eq!(d.sets.len(), 20);
        assert_eq!(d.structures.len(), 34);
        assert_eq!(d.by_step.iter().map(|v| v.len()).sum::<usize>(), 34);
        for set in &d.sets {
            for (id, _) in &set.entries {
                assert!(d.structures.contains_key(id), "{id} is not a loaded structure");
            }
        }
        // The exclusion zone is resolved by name; the pillager set must keep it.
        let pillager = &d.sets[*d.by_id.get("minecraft:pillager_outposts").expect("pillager set")];
        assert_eq!(
            pillager
                .placement
                .base()
                .exclusion
                .as_ref()
                .map(|(other, count)| (other.as_str(), *count)),
            Some(("minecraft:villages", 10))
        );
        assert_eq!(pillager.placement.base().reducer, 1, "legacy_type_1");
        assert!(!d.monument_surrounding.is_empty());
        let strongholds = &d.sets[*d.by_id.get("minecraft:strongholds").expect("strongholds set")];
        assert!(matches!(
            &strongholds.placement,
            PlacementDef::Rings { distance: 32, spread: 3, count: 128, preferred_biomes, .. }
            if !preferred_biomes.is_empty()
        ));
        // Vanilla declares no restrictions on the stronghold set, so the rings arm must
        // read the base record's defaults rather than a vanished field.
        let rings_base = strongholds.placement.base();
        assert!(
            (rings_base.frequency - 1.0).abs() < 1e-6,
            "the stronghold set has no frequency reduction, got {}",
            rings_base.frequency
        );
        assert!(rings_base.exclusion.is_none());
    }

    #[test]
    fn live_stronghold_rings_admit_generate_and_beardify() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        reset_cache();
        let d = defs().expect("structure definitions load");
        let &set = d.by_id.get("minecraft:strongholds").expect("strongholds set");
        let step = d
            .structures
            .get("minecraft:stronghold")
            .expect("stronghold def")
            .step;
        let mut g = Gen::load(4242, crate::name_to_state).expect("overworld gen");
        let mut rings: Vec<(i32, i32)> = ring_chunks(d, &mut g, set).iter().copied().collect();
        rings.sort();
        assert_eq!(rings.len(), 128);

        let found = rings.into_iter().find(|&(cx, cz)| {
            starts_cached(&mut g, cx, cz)
                .iter()
                .any(|s| s.structure == "minecraft:stronghold")
        });
        let (cx, cz) = found.expect("at least one ring chunk generates a stronghold");
        assert!(set_admits(d, &mut g, set, 4242, cx, cz, 0));

        let beard = beard_chunk_data(&mut g, cx, cz);
        assert!(
            beard
                .rigids
                .iter()
                .any(|r| r.adjustment == BeardAdjustment::Bury),
            "stronghold should contribute bury rigid boxes to beardifier"
        );

        let pop = pop_seed(g.wseed(), cx * 16, cz * 16);
        let mut refs = References::collect(&mut g, cx, cz);
        let mut ctx = FC::new(&mut g);
        refs.place_step(&mut ctx, step, pop, cx, cz);
        assert!(!ctx.wr.is_empty(), "stronghold placement should write blocks");
    }

    /// `/locate structure` for a `random_spread` set: the chunk each region cell places,
    /// and the nearest admitted chunk to the origin.
    ///
    /// The coordinates are the native `getPotentialStructureChunk` answer for seed 4242 —
    /// the draw `tools/structure_placement_oracle.py` records in
    /// `tests/data/structure_placement_1211.tsv` (17 024 rows), evaluated for this seed.
    /// They are literal because a re-derived expectation cannot catch the coordinate-space
    /// mistake that made every spread set miss: `cell / spacing` is a *plausible* cell, so
    /// dividing twice returns a wrong chunk instead of an error.
    #[test]
    fn random_spread_locate_chunks_match_native_1211() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        reset_cache();
        let d = defs().expect("structure definitions load");
        let mut g = Gen::load(4242, crate::name_to_state).expect("overworld gen");
        let seed = g.wseed();
        assert_eq!(seed, 4242, "the pinned vectors are for this seed");

        // (set, spacing, separation, salt, triangular, [(cell_x, cell_z, chunk_x, chunk_z)])
        type PinnedPlacementVector<'a> = (&'a str, i32, i32, i32, bool, [(i32, i32, i32, i32); 4]);
        let pinned: [PinnedPlacementVector<'_>; 3] = [
            (
                "minecraft:villages",
                34,
                8,
                10387312,
                false,
                [
                    (0, 0, 22, 18),
                    (1, 0, 58, 6),
                    (-1, 0, -16, 17),
                    (0, 1, 11, 54),
                ],
            ),
            (
                "minecraft:ocean_monuments",
                32,
                5,
                10387313,
                true,
                [
                    (0, 0, 16, 6),
                    (1, 0, 43, 3),
                    (-1, 0, -18, 13),
                    (0, 1, 14, 42),
                ],
            ),
            (
                "minecraft:pillager_outposts",
                32,
                8,
                165745296,
                false,
                [
                    (0, 0, 2, 12),
                    (1, 0, 55, 9),
                    (0, -1, 23, -26),
                    (-1, -1, -9, -20),
                ],
            ),
        ];
        // The nearest admitted chunk to the origin, by Chebyshev distance in chunks.
        // Pillager outposts carry vanilla `frequency = 0.2`, so cell (0,0)'s
        // candidate (2,12) is frequency-filtered and (-55,38) is the nearest admitted chunk.
        let nearest: [(&str, i32, i32, i32); 3] = [
            ("minecraft:villages", -16, 17, 17),
            ("minecraft:ocean_monuments", 16, 6, 16),
            ("minecraft:pillager_outposts", -55, 38, 55),
        ];
        for (set_id, spacing, separation, salt, triangular, cells) in pinned {
            let &set = d.by_id.get(set_id).expect("structure set");
            let base = d.sets[set].placement.base();
            let PlacementDef::Spread {
                spacing: got_spacing,
                separation: got_separation,
                triangular: got_triangular,
                ..
            } = &d.sets[set].placement
            else {
                panic!("{set_id} is not a random_spread set");
            };
            assert_eq!(
                (*got_spacing, *got_separation, base.salt, *got_triangular),
                (spacing, separation, salt, triangular),
                "{set_id}: the pinned chunks assume the vanilla placement parameters"
            );
            let expected_freq = if set_id == "minecraft:pillager_outposts" {
                0.2_f32
            } else {
                1.0_f32
            };
            let frequency = base.frequency;
            assert!(
                (frequency - expected_freq).abs() < 1e-6,
                "{set_id}: expected vanilla frequency {expected_freq}, got {frequency}"
            );
            let spread = mineshaft::spread_placement(
                *got_spacing,
                *got_separation,
                base.salt,
                *got_triangular,
            )
            .expect("spread parameters");
            for (cell_x, cell_z, chunk_x, chunk_z) in cells {
                assert_eq!(
                    potential_chunk_from_cell(cell_x, cell_z, *got_spacing, spread, seed),
                    (chunk_x, chunk_z),
                    "{set_id} cell ({cell_x}, {cell_z})"
                );
                assert!(
                    candidate_admits(d, set, seed, chunk_x, chunk_z),
                    "{set_id}: ({chunk_x}, {chunk_z}) is the cell's candidate chunk"
                );
                assert!(
                    !candidate_admits(d, set, seed, chunk_x + 1, chunk_z),
                    "{set_id}: the rest of the cell must not be a candidate"
                );
            }
        }
        for (set_id, want_x, want_z, want_dist) in nearest {
            let &set = d.by_id.get(set_id).expect("structure set");
            let salt = d.sets[set].placement.base().salt;
            let PlacementDef::Spread {
                spacing,
                separation,
                triangular,
                ..
            } = &d.sets[set].placement
            else {
                panic!("{set_id} is not a random_spread set");
            };
            let spread = mineshaft::spread_placement(*spacing, *separation, salt, *triangular)
                .expect("spread parameters");
            // `/locate structure` in miniature: cells outward from the origin, nearest
            // admitted chunk by Chebyshev distance.
            let mut best: Option<((i32, i32), i32)> = None;
            for cell_x in -8..=8 {
                for cell_z in -8..=8 {
                    let (x, z) = potential_chunk_from_cell(cell_x, cell_z, *spacing, spread, seed);
                    let dist = x.abs().max(z.abs());
                    if best.is_some_and(|(_, seen)| dist >= seen)
                        || !set_admits(d, &mut g, set, seed, x, z, 0)
                    {
                        continue;
                    }
                    best = Some(((x, z), dist));
                }
            }
            assert_eq!(
                best,
                Some(((want_x, want_z), want_dist)),
                "{set_id}: nearest admitted chunk to the origin"
            );
        }
        // The exclusion zone is part of `/locate`: (-23, 19) is the outposts cell's
        // candidate, refused because a village candidate sits 7 chunks away.
        let &outposts = d
            .by_id
            .get("minecraft:pillager_outposts")
            .expect("outposts set");
        assert!(
            candidate_admits(d, outposts, seed, -23, 19),
            "(-23, 19) is the region's candidate chunk"
        );
        assert!(
            !set_admits(d, &mut g, outposts, seed, -23, 19, 0),
            "a villages candidate within 10 chunks suppresses the outpost"
        );
    }

    /// The native ring chunks: the `RING` rows of
    /// `tests/data/beardifier_pipeline_1211.tsv`, which are the chunks
    /// `StructurePlacement.isStructureChunk` admits on the `concentric_rings` placement.
    ///
    /// A stronghold is admitted by the chunk its biome relocation lands on, not by the
    /// candidate chunk, so a candidate-only check — or an admission that rebuilds the
    /// rings without the relocation — answers `false` for all of these and
    /// `/locate structure minecraft:stronghold` never finds one.
    #[test]
    fn stronghold_rings_admit_the_native_1211_chunks() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        reset_cache();
        let d = defs().expect("structure definitions load");
        let &set = d.by_id.get("minecraft:strongholds").expect("strongholds set");
        let native = [
            (4242u64, -96i32, 35i32),
            (4242, 24, -162),
            (4242, 63, 57),
            (4242, 230, -207),
            (-1i64 as u64, -96, -77),
            (-1i64 as u64, -11, 88),
            (-1i64 as u64, 134, -58),
            (-1i64 as u64, 174, -241),
        ];
        let mut gens: HashMap<u64, Gen> = HashMap::new();
        for (seed, x, z) in native {
            let g = gens.entry(seed).or_insert_with(|| {
                Gen::load(seed, crate::name_to_state).expect("overworld generator")
            });
            assert_eq!(
                ring_candidates_cached(d, g, set).len(),
                128,
                "vanilla places 128 stronghold rings"
            );
            assert!(
                set_admits(d, g, set, seed, x, z, 0),
                "native stronghold ring chunk seed {seed} ({x}, {z})"
            );
        }
        // Rings are not "every chunk": a chunk no ring relocates onto is refused.
        let g = gens.get_mut(&4242).expect("seed 4242 generator");
        for (x, z) in [(0, 0), (1, 0), (-1, -1)] {
            assert!(
                !set_admits(d, g, set, 4242, x, z, 0),
                "({x}, {z}) is not a stronghold ring chunk"
            );
        }
    }

    /// A cycle in the structure ordering must be refused, never resolved.
    ///
    /// The exclusion zone is the only recursive edge in `isStructureChunk`, and 1.21.1
    /// data has exactly one level of it (`pillager_outposts` → `villages`). Two sets that
    /// exclude each other are a data cycle: the port refuses the level past the graph
    /// depth the way `FeatureSorter` refuses a feature-order cycle, instead of following
    /// the edge until the stack runs out.
    #[test]
    fn exclusion_cycle_fails_closed_like_feature_sorter() {
        // Touches process-global generator/registry state; serialized on the world guard.
        let _guard = crate::world_guard();
        let structures: Vec<(String, Vec<u8>)> = ["cycle_a", "cycle_b"]
            .iter()
            .map(|id| {
                (
                    format!("minecraft:{id}"),
                    br#"{"type":"minecraft:buried_treasure","step":"surface_structures","biomes":["minecraft:plains"]}"#
                        .to_vec(),
                )
            })
            .collect();
        let sets: Vec<(String, Vec<u8>)> = [("cycle_a", "cycle_b"), ("cycle_b", "cycle_a")]
            .iter()
            .map(|(id, other)| {
                (
                    format!("minecraft:{id}"),
                    format!(
                        r#"{{"placement":{{"type":"minecraft:random_spread","spacing":34,"separation":8,"salt":10387312,"exclusion_zone":{{"other_set":"minecraft:{other}","chunk_count":10}}}},"structures":[{{"structure":"minecraft:{id}","weight":1}}]}}"#
                    )
                    .into_bytes(),
                )
            })
            .collect();
        let d = load_defs_from_files(&structures, &sets).expect("synthetic defs load");
        assert_eq!(d.structures.len(), 2);
        assert_eq!(d.sets.len(), 2);
        // The zone resolves by name, and it resolves both ways: that is the cycle.
        assert_eq!(d.set_meta[0].exclusion_idx, Some(1));
        assert_eq!(d.set_meta[1].exclusion_idx, Some(0));
        let mut g = Gen::load(4242, crate::name_to_state).expect("overworld gen");
        // The recursion bound is the guard: a level beyond the 1.21.1 graph depth is
        // refused rather than followed.
        assert!(
            !set_admits(&d, &mut g, 0, 4242, 0, 0, 3),
            "the exclusion recursion must refuse a level past the data graph"
        );
        // And the cycle terminates: the placement chunk still answers, with its zone
        // consulted one level deep.
        let salt = d.sets[0].placement.base().salt;
        let PlacementDef::Spread {
            spacing,
            separation,
            triangular,
            ..
        } = &d.sets[0].placement
        else {
            panic!("the synthetic set is a random_spread set");
        };
        let spread = mineshaft::spread_placement(*spacing, *separation, salt, *triangular)
            .expect("spread parameters");
        let (cx, cz) = potential_chunk_from_cell(0, 0, *spacing, spread, 4242);
        assert!(candidate_admits(&d, 0, 4242, cx, cz));
        assert!(
            set_admits(&d, &mut g, 0, 4242, cx, cz, 0),
            "the cyclic zone must terminate on its placement chunk"
        );
    }

    /// `exclusion_zone` is data, not a vanilla name check: a datapack set `zzzmod:fort` is
    /// suppressed by `zzzmod:town` exactly as `minecraft:pillager_outposts` is by
    /// `minecraft:villages`, over the `chunk_count` the JSON declares (4, not 10).
    ///
    /// The three loads below make each direction deterministic instead of hoping a random
    /// geometry produces it: identical placement parameters put a `zzzmod:town` chunk on
    /// every fort candidate (always refused), a neighbour whose own reducer refuses
    /// everything leaves every fort candidate admitted, and the third load measures the
    /// zone against the neighbour's candidate chunks directly.
    #[test]
    fn a_datapack_exclusion_zone_gates_its_own_set() {
        // Touches process-global generator/registry state; serialized on the world guard.
        let _guard = crate::world_guard();

        let seed = 4242u64;
        let fort = |salt: i32| {
            format!(
                r#"{{"placement":{{"type":"minecraft:random_spread","spacing":24,"separation":4,"salt":{salt},"exclusion_zone":{{"other_set":"zzzmod:town","chunk_count":4}}}},"structures":[{{"structure":"zzzmod:fort","weight":1}}]}}"#
            )
        };
        let town = |salt: i32, extra: &str| {
            format!(
                r#"{{"placement":{{"type":"minecraft:random_spread","spacing":24,"separation":4,"salt":{salt}{extra}}},"structures":[{{"structure":"zzzmod:town","weight":1}}]}}"#
            )
        };
        let load = |fort_json: &str, town_json: &str| {
            reset_cache();
            synthetic_defs(
                &[
                    ("zzzmod:fort", SYNTHETIC_STRUCTURE),
                    ("zzzmod:town", SYNTHETIC_STRUCTURE),
                ],
                &[
                    ("zzzmod:fort", fort_json),
                    ("zzzmod:town", town_json),
                ],
            )
        };
        // The packed zone is resolved by name, with the count the JSON declared.
        let same = load(&fort(11), &town(11, ""));
        assert_eq!(same.set_meta[0].exclusion_idx, Some(1));
        assert_eq!(
            same.sets[0]
                .placement
                .base()
                .exclusion
                .as_ref()
                .map(|(other, count)| (other.as_str(), *count)),
            Some(("zzzmod:town", 4))
        );
        let (spacing, separation, fort_salt, triangular) = spread_params(&same, 0);
        let fort_spread = mineshaft::spread_placement(spacing, separation, fort_salt, triangular)
            .expect("fort spread parameters");
        let window: Vec<(i32, i32)> = (-6..=6)
            .flat_map(|cell_x| (-6..=6).map(move |cell_z| (cell_x, cell_z)))
            .map(|(cell_x, cell_z)| {
                potential_chunk_from_cell(cell_x, cell_z, spacing, fort_spread, seed)
            })
            .collect();
        let mut g = Gen::load(seed, crate::name_to_state).expect("overworld gen");
        // Same salt for both sets: every fort candidate chunk is also a town candidate
        // chunk, i.e. distance zero, so the 4-chunk zone must refuse all of them.
        for &(x, z) in &window {
            assert!(candidate_admits(&same, 0, seed, x, z));
            assert!(
                !set_admits(&same, &mut g, 0, seed, x, z, 0),
                "({x}, {z}) is a zzzmod:town chunk too, so the zone must refuse it"
            );
        }
        // The same geometry, with the neighbour's own reducer refusing everything: the
        // zone must not fire, which is what proves it consults the other set's
        // `isStructureChunk` and not merely its placement parameters.
        let silent = load(&fort(11), &town(11, r#","frequency":0.0"#));
        for &(x, z) in &window {
            assert!(
                set_admits(&silent, &mut g, 0, seed, x, z, 0),
                "({x}, {z}): a neighbour that admits nothing cannot forbid the fort"
            );
        }
        // Distinct salts: the answer is exactly "is a town candidate within 4 chunks",
        // measured from the town set's own candidate generator.
        let apart = load(&fort(11), &town(21, ""));
        let town_chunks = candidate_chunks(&apart, 1, seed, 16);
        let mut refused = 0;
        let mut admitted = 0;
        for cell_x in -12..=12 {
            for cell_z in -12..=12 {
                let (x, z) = potential_chunk_from_cell(cell_x, cell_z, spacing, fort_spread, seed);
                let near_town = town_chunks
                    .iter()
                    .any(|&(tx, tz)| (x - tx).abs() <= 4 && (z - tz).abs() <= 4);
                assert_eq!(
                    set_admits(&apart, &mut g, 0, seed, x, z, 0),
                    !near_town,
                    "zzzmod:fort candidate ({x}, {z}) against the declared 4-chunk zone"
                );
                if near_town {
                    refused += 1;
                } else {
                    admitted += 1;
                }
            }
        }
        assert!(refused > 0 && admitted > 0, "both answers must appear");
    }

    /// Vanilla data carries exactly one exclusion edge,
    /// `minecraft:pillager_outposts` → `minecraft:villages` over 10 chunks, so this pins
    /// the shipped artifact the brief's outposts-inside-villages report is about.
    #[test]
    fn pillager_outposts_are_gated_by_the_village_zone_both_ways() {
        // Touches process-global generator/registry state; serialized on the world guard.
        let _guard = crate::world_guard();

        reset_cache();
        let seed = 4242u64;
        let d = defs().expect("structure definitions load");
        let outposts = *d.by_id.get("minecraft:pillager_outposts").expect("outposts set");
        let villages = *d.by_id.get("minecraft:villages").expect("villages set");
        let base = d.sets[outposts].placement.base();
        assert_eq!(
            base.exclusion
                .as_ref()
                .map(|(other, count)| (other.as_str(), *count)),
            Some(("minecraft:villages", 10))
        );
        let village_chunks = candidate_chunks(d, villages, seed, 12);
        let (spacing, separation, outpost_salt, triangular) = spread_params(d, outposts);
        let outpost_spread =
            mineshaft::spread_placement(spacing, separation, outpost_salt, triangular)
                .expect("outpost spread parameters");
        let mut g = Gen::load(seed, crate::name_to_state).expect("overworld gen");
        let (mut by_zone, mut by_frequency, mut admitted) = (0, 0, 0);
        for cell_x in -10..=10 {
            for cell_z in -10..=10 {
                let (x, z) =
                    potential_chunk_from_cell(cell_x, cell_z, spacing, outpost_spread, seed);
                assert!(candidate_admits(d, outposts, seed, x, z));
                let near_village = village_chunks
                    .iter()
                    .any(|&(vx, vz)| (x - vx).abs() <= 10 && (z - vz).abs() <= 10);
                let frequency = mineshaft::frequency_allows(
                    base.reducer,
                    seed,
                    base.salt,
                    x,
                    z,
                    base.frequency,
                );
                assert_eq!(
                    set_admits(d, &mut g, outposts, seed, x, z, 0),
                    frequency && !near_village,
                    "outpost candidate ({x}, {z}): frequency {frequency}, village {near_village}"
                );
                if !frequency {
                    by_frequency += 1;
                } else if near_village {
                    by_zone += 1;
                } else {
                    admitted += 1;
                }
            }
        }
        assert!(by_zone > 0, "the village zone must suppress an outpost candidate");
        assert!(
            by_frequency > 0,
            "vanilla `frequency` 0.2 must also suppress candidates"
        );
        assert!(admitted > 0, "outposts clear of both must still be admitted");
    }

    /// `javap ekl` declares only `isPlacementChunk`, so a `concentric_rings` set's
    /// `frequency` and `exclusion_zone` are the base `StructurePlacement` restriction and
    /// must gate ring chunks exactly as they gate a spread set's candidate chunks.
    #[test]
    fn concentric_rings_honour_the_base_frequency_and_exclusion_zone() {
        // Touches process-global generator/registry state; serialized on the world guard.
        let _guard = crate::world_guard();

        let seed = 4242u64;
        let rings = |base: &str| {
            format!(
                r#"{{"placement":{{"type":"minecraft:concentric_rings","distance":1,"spread":3,"count":4,"salt":0,"preferred_biomes":"minecraft:plains"{base}}},"structures":[{{"structure":"zzzmod:tower","weight":1}}]}}"#
            )
        };
        // `spacing` 1 with no separation makes every chunk this set's candidate chunk, so
        // the neighbour a zone is measured against is deterministic.
        let town = |extra: &str| {
            format!(
                r#"{{"placement":{{"type":"minecraft:random_spread","spacing":1,"separation":0,"salt":1{extra}}},"structures":[{{"structure":"zzzmod:town","weight":1}}]}}"#
            )
        };
        let structures = [
            ("zzzmod:tower", SYNTHETIC_STRUCTURE),
            ("zzzmod:town", SYNTHETIC_STRUCTURE),
        ];
        // The ring chunk a set actually admits, plus everything needed to judge it.
        let ring_chunk = |rings_json: &str, town_json: &str| -> ((Defs, Gen), (i32, i32)) {
            reset_cache();
            let d = synthetic_defs(
                &structures,
                &[("zzzmod:rings", rings_json), ("zzzmod:town", town_json)],
            );
            let mut g = Gen::load(seed, crate::name_to_state).expect("overworld gen");
            let chunk = ring_chunk_i(&d, &mut g, 0, 0);
            assert!(
                ring_admit(&d, &mut g, 0, chunk.0, chunk.1),
                "the ring chunk is a `isPlacementChunk` chunk"
            );
            ((d, g), chunk)
        };
        let admitted = |rings_json: &str, town_json: &str| -> bool {
            let ((d, mut g), (cx, cz)) = ring_chunk(rings_json, town_json);
            set_admits(&d, &mut g, 0, seed, cx, cz, 0)
        };
        let plain_town = town("");
        let unrestricted = rings("");
        assert!(
            admitted(unrestricted.as_str(), plain_town.as_str()),
            "an unrestricted rings set admits its ring chunk"
        );
        let no_frequency = rings(r#","frequency":0.0"#);
        assert!(
            !admitted(no_frequency.as_str(), plain_town.as_str()),
            "the base frequency reducer must apply to a rings placement"
        );
        let zoned = rings(r#","exclusion_zone":{"other_set":"zzzmod:town","chunk_count":16}"#);
        assert!(
            !admitted(zoned.as_str(), plain_town.as_str()),
            "the base exclusion zone must apply to a rings placement"
        );
        let silent_town = town(r#","frequency":0.0"#);
        assert!(
            admitted(zoned.as_str(), silent_town.as_str()),
            "a neighbour whose own reducer refuses everything must not forbid the ring"
        );
    }

    /// `FeatureSorter`'s cycle refusal, pinned next to the admission tests that share the
    /// ordering contract: a feature-order edge pointing back at a node already on the DFS
    /// stack is skipped, so the order stays a permutation of the features instead of
    /// looping. (This file is `include!`d into `feature`, so the sorter is in scope.)
    #[test]
    fn feature_order_cycle_is_refused_like_feature_sorter() {
        let mut edges: HashMap<(usize, u32), Vec<(usize, u32)>> = HashMap::new();
        edges.insert((0, 0), vec![(0, 1)]);
        edges.insert((0, 1), vec![(0, 0)]);
        let mut visited: HashSet<(usize, u32)> = HashSet::new();
        let mut in_progress: HashSet<(usize, u32)> = HashSet::new();
        let mut order: Vec<(usize, u32)> = Vec::new();
        dfs_step((0, 0), &edges, &mut visited, &mut in_progress, &mut order);
        assert!(
            in_progress.is_empty(),
            "the refused back edge must leave the DFS stack clean"
        );
        assert_eq!(visited.len(), 2, "each feature is emitted exactly once");
        order.reverse();
        assert_eq!(
            order,
            vec![(0, 0), (0, 1)],
            "the cycle is cut at the back edge, keeping the declaration order"
        );
    }

    #[test]
    fn live_jigsaw_beard_chunk_data_collects_rigids_and_junctions() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        reset_cache();
        let d = defs().expect("structure definitions load");
        let &village_set = d.by_id.get("minecraft:villages").expect("villages set");
        let mut g = Gen::load(4242, crate::name_to_state).expect("overworld gen");

        let mut hit: Option<(i32, i32, usize)> = None;
        'scan: for cx in -40..=40 {
            for cz in -40..=40 {
                if !set_admits(d, &mut g, village_set, 4242, cx, cz, 0) {
                    continue;
                }
                for start in starts_cached(&mut g, cx, cz).iter() {
                    if let StartPieces::Jigsaw { pieces } = &start.pieces {
                        if pieces.iter().any(|p| p.is_rigid())
                            && pieces.iter().any(|p| !p.junctions.is_empty())
                        {
                            let step = d.structures[&start.structure].step;
                            hit = Some((cx, cz, step));
                            break 'scan;
                        }
                    }
                }
            }
        }
        let (cx, cz, step) = hit.expect("a village jigsaw start in seed 4242");
        let beard = beard_chunk_data(&mut g, cx, cz);
        assert!(!beard.rigids.is_empty(), "jigsaw start should emit rigid boxes");
        assert!(
            !beard.junctions.is_empty(),
            "jigsaw start should emit junctions within chunk window"
        );
        let (x0, z0) = (cx << 4, cz << 4);
        for j in &beard.junctions {
            assert!(
                j.source_x > x0 - 12
                    && j.source_z > z0 - 12
                    && j.source_x < x0 + 27
                    && j.source_z < z0 + 27
            );
        }

        let pop = pop_seed(g.wseed(), cx * 16, cz * 16);
        let mut refs = References::collect(&mut g, cx, cz);
        let mut ctx = FC::new(&mut g);
        refs.place_step(&mut ctx, step, pop, cx, cz);
        assert!(!ctx.wr.is_empty(), "village placement should write blocks");
    }

    #[test]
    fn live_pipeline_dispatches_single_piece_wave3a_and_seed_4242_chunk() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        reset_cache();
        let d = defs().expect("structure definitions load");

        // 1. Seed 4242 Overworld chunk (3, -2) full populate() + SinglePiece start placement.
        let mut ow = Gen::load(4242, crate::name_to_state).expect("overworld gen");
        populate(&mut ow, 3, -2);

        let single_sets = [
            "minecraft:buried_treasures",
            "minecraft:desert_pyramids",
            "minecraft:swamp_huts",
            "minecraft:jungle_temples",
        ];
        let mut single_hit: Option<(i32, i32, usize)> = None;
        'ow_scan: for &set_name in &single_sets {
            let &set = d.by_id.get(set_name).expect("single piece set");
            for cx in -64..=64 {
                for cz in -64..=64 {
                    if !set_admits(d, &mut ow, set, 4242, cx, cz, 0) {
                        continue;
                    }
                    for start in starts_cached(&mut ow, cx, cz).iter() {
                        if matches!(
                            start.pieces,
                            StartPieces::BuriedTreasure(_)
                                | StartPieces::SwampHut(_)
                                | StartPieces::DesertPyramid(_)
                                | StartPieces::JungleTemple(_)
                        ) {
                            single_hit = Some((cx, cz, d.structures[&start.structure].step));
                            break 'ow_scan;
                        }
                    }
                }
            }
        }
        let (sx, sz, s_step) = single_hit.expect("at least one SinglePiece start in seed 4242");
        let mut s_refs = References::collect(&mut ow, sx, sz);
        let s_pop = pop_seed(ow.wseed(), sx * 16, sz * 16);
        let mut s_ctx = FC::new(&mut ow);
        s_refs.place_step(&mut s_ctx, s_step, s_pop, sx, sz);
        assert!(!s_ctx.wr.is_empty(), "SinglePiece placement should write blocks");

        // 2. Nether Fortress via Wave3A.
        let mut nether =
            Gen::load_preset(4242, crate::name_to_state, worldgen::NoisePreset::Nether)
                .expect("nether gen");
        let &nether_set = d
            .by_id
            .get("minecraft:nether_complexes")
            .expect("nether complexes");
        let mut fortress_hit: Option<(i32, i32, usize)> = None;
        'nether_scan: for cx in -40..=40 {
            for cz in -40..=40 {
                if !set_admits(d, &mut nether, nether_set, 4242, cx, cz, 0) {
                    continue;
                }
                for start in starts_cached(&mut nether, cx, cz).iter() {
                    if matches!(start.pieces, StartPieces::Fortress { .. }) {
                        fortress_hit = Some((cx, cz, d.structures[&start.structure].step));
                        break 'nether_scan;
                    }
                }
            }
        }
        let (fx, fz, f_step) = fortress_hit.expect("a Nether fortress start in seed 4242");
        let mut f_refs = References::collect(&mut nether, fx, fz);
        let f_pop = pop_seed(nether.wseed(), fx * 16, fz * 16);
        let mut f_ctx = FC::new(&mut nether);
        f_refs.place_step(&mut f_ctx, f_step, f_pop, fx, fz);
        assert!(!f_ctx.wr.is_empty(), "Fortress placement should write blocks");

        // 3. End City via Wave3A (outer End islands start beyond 1000 blocks).
        let mut end = Gen::load_preset(4242, crate::name_to_state, worldgen::NoisePreset::End)
            .expect("end gen");
        let &end_set = d.by_id.get("minecraft:end_cities").expect("end cities");
        let mut end_hit: Option<(i32, i32, usize)> = None;
        'end_scan: for cx in 64..=128 {
            for cz in -40..=40 {
                if !set_admits(d, &mut end, end_set, 4242, cx, cz, 0) {
                    continue;
                }
                for start in starts_cached(&mut end, cx, cz).iter() {
                    if matches!(start.pieces, StartPieces::EndCity { .. }) {
                        end_hit = Some((cx, cz, d.structures[&start.structure].step));
                        break 'end_scan;
                    }
                }
            }
        }
        let (ex, ez, e_step) = end_hit.expect("an End City start in seed 4242");
        let mut e_refs = References::collect(&mut end, ex, ez);
        let e_pop = pop_seed(end.wseed(), ex * 16, ez * 16);
        let mut e_ctx = FC::new(&mut end);
        e_refs.place_step(&mut e_ctx, e_step, e_pop, ex, ez);
        assert!(!e_ctx.wr.is_empty(), "EndCity placement should write blocks");
    }

    /// The block names one chunk's feature layer recorded, with counts.
    fn feature_blocks(
        g: &mut Gen,
        cx: i32,
        cz: i32,
    ) -> std::collections::BTreeMap<String, usize> {
        let reg = crate::block_registry::breg().expect("block registry");
        let mut out: std::collections::BTreeMap<String, usize> = Default::default();
        for x in cx * 16..cx * 16 + 16 {
            for z in cz * 16..cz * 16 + 16 {
                // the world window: a feature may write above the generator top
                for y in g.world_min_y..g.world_min_y + g.world_height {
                    if let Some(st) = g.feature_override(x, y, z) {
                        *out.entry(reg.name_of(st).to_string()).or_default() += 1;
                    }
                }
            }
        }
        out
    }

    /// One piece box per piece of a start (the beardifier's unit).
    fn piece_boxes(start: &Start) -> Vec<BB> {
        match &start.pieces {
            StartPieces::Mineshaft(_) => vec![start.bbox],
            StartPieces::Template { pieces } => pieces.iter().map(|p| p.bb).collect(),
            StartPieces::BuriedTreasure(p) => vec![p.bounds],
            StartPieces::SwampHut(p) => vec![p.bounds],
            StartPieces::DesertPyramid(p) => vec![p.bounds],
            StartPieces::JungleTemple(p) => vec![p.bounds],
            StartPieces::Fortress { pieces, .. } => pieces.iter().map(|p| p.bounds).collect(),
            StartPieces::Monument { layout, .. } => {
                layout.pieces.iter().map(|p| p.bounds).collect()
            }
            StartPieces::Stronghold(s) => s.pieces.iter().map(|p| p.bounds).collect(),
            StartPieces::EndCity { pieces } | StartPieces::Mansion { pieces } => {
                pieces.iter().map(|p| p.bb).collect()
            }
            StartPieces::Jigsaw { pieces } => pieces.iter().map(|p| p.bb).collect(),
        }
    }

    /// The chunk holding the most piece volume: the one chunk where `populate` is
    /// guaranteed to write the start's own blocks (a structure's bbox can span a dozen
    /// chunks while its pieces sit in two of them).
    fn densest_chunk(start: &Start) -> (i32, i32) {
        let mut by_chunk: HashMap<(i32, i32), i64> = HashMap::new();
        for bb in piece_boxes(start) {
            let volume = i64::from(bb[3] - bb[0] + 1)
                * i64::from(bb[4] - bb[1] + 1)
                * i64::from(bb[5] - bb[2] + 1);
            for cx in (bb[0] >> 4)..=(bb[3] >> 4) {
                for cz in (bb[2] >> 4)..=(bb[5] >> 4) {
                    *by_chunk.entry((cx, cz)).or_default() += volume;
                }
            }
        }
        by_chunk
            .into_iter()
            .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0)))
            .map(|(chunk, _)| chunk)
            .unwrap_or((start.bbox[0] >> 4, start.bbox[2] >> 4))
    }

    /// `NetherFossilStructure.findGenerationPoint` scans `ChunkGenerator.getBaseColumn`:
    /// noise only, with no surface rule, no carvers, no features and no beardifier. Two
    /// defects lived in reading the live column instead. The scan was circular - the
    /// fossil's own `beard_thin` moves the local surface by ~20 blocks in the Nether's
    /// soft upper density - and it folded the stage order into the placement, because
    /// `feature::populate` pre-carves the 3x3 before `References::collect`.
    ///
    /// Native oracle: seed 4242, `world/DIM-1`, chunk (-22,20) holds
    /// `minecraft:nether_fossil` with one child at BB [-356, 55, 319, -350, 61, 324];
    /// chunk (-24,20) holds no fossil at all.
    #[test]
    fn nether_fossil_scans_the_noise_column_not_the_live_world() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        reset_cache();
        let mut nether =
            Gen::load_preset(4242, crate::name_to_state, worldgen::NoisePreset::Nether)
                .expect("nether gen");
        let reg = crate::block_registry::breg().expect("block registry");
        let starts = starts_cached(&mut nether, -22, 20);
        let fossil = starts
            .iter()
            .find(|s| s.structure == "minecraft:nether_fossil")
            .expect("nether_fossil start in seed 4242 chunk (-22,20)");
        assert_eq!(fossil.bbox, [-356, 55, 319, -350, 61, 324], "native capture BB");

        // The scan column is the piece origin, not the box corner: `pos` is the box's
        // maximum x/z. The two cells the scan compares there are the noise surface
        // (`netherrack` at 55) and the air pocket above it (56).
        let (x, z) = (-350, 324);
        let mut base = |y: i32| {
            nether
                .base_column_state(x, y, z)
                .map(|st| reg.name_of(st).to_string())
        };
        assert_eq!(base(55).as_deref(), Some("minecraft:netherrack"));
        assert_eq!(base(56).as_deref(), Some("minecraft:air"));
        // The base column is the *noise* answer: one block lower the surface rule paints
        // `soul_soil` in the final chunk while the noise still says `netherrack`.
        assert_eq!(base(57).as_deref(), Some("minecraft:netherrack"));
        assert_eq!(
            reg.name_of(nether.terrain_state(x, 57, z)),
            "minecraft:soul_soil",
            "the base column must not carry the surface rule"
        );

        // Vanilla answers no fossil here; the pre-fix live scan invented one 23 blocks up.
        assert!(
            starts_cached(&mut nether, -24, 20)
                .iter()
                .all(|s| s.structure != "minecraft:nether_fossil"),
            "chunk (-24,20) has no nether_fossil in the native capture"
        );

        // Vanilla settles the start at `structure_starts`, so the carver and feature
        // stages cannot move it. `feature::populate` pre-carves the 3x3 before it
        // collects references, so a scan over live blocks answers differently after a
        // populate (measured pre-fix: (-24,20) had a fossil before any carver ran and
        // none after), while the noise column answers the same either way.
        populate(&mut nether, -22, 20);
        reset_cache();
        let after = starts_cached(&mut nether, -22, 20);
        assert_eq!(
            after
                .iter()
                .find(|s| s.structure == "minecraft:nether_fossil")
                .map(|s| s.bbox),
            Some([-356, 55, 319, -350, 61, 324]),
            "the fossil start must not depend on the carver/feature layer"
        );

        // The beardifier follows the start: the corrected box, at the noise surface.
        let beard = beard_chunk_data(&mut nether, -23, 20);
        assert_eq!(beard.rigids.len(), 1, "{:?}", beard.rigids);
        assert_eq!(beard.rigids[0].min, [-356, 55, 319]);
        assert_eq!(beard.rigids[0].max, [-350, 61, 324]);
        assert_eq!(beard.rigids[0].adjustment, BeardAdjustment::BeardThin);
    }

    /// `Structure.findValidGenerationPoint` gates on the position the structure's own
    /// `findGenerationPoint` returned, never on the chunk centre. Seed 4242's chunk
    /// (-24,22) is the measured case: the fossil scan walks the noise column at
    /// (-382,88,367) in `basalt_deltas` while the chunk centre (-376,64,360) is
    /// `soul_sand_valley`. `#has_structure/nether_fossil` holds only soul_sand_valley, so
    /// vanilla refuses the start (native `world/DIM-1` chunk (-24,22) has an empty
    /// `structures.starts`) where a centre-gated port placed `bb=[-384,88,366,-382,91,367]`
    /// and its `beard_thin` reshaped chunk (-25,22)'s +x columns.
    #[test]
    fn nether_fossil_biome_gate_reads_the_start_not_the_chunk_centre() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        reset_cache();
        let mut nether =
            Gen::load_preset(4242, crate::name_to_state, worldgen::NoisePreset::Nether)
                .expect("nether gen");

        // The two starts the native 9x9 footprint holds, at their saved `Children[].BB`.
        for (cx, cz, bb) in [
            (-22, 20, [-356, 55, 319, -350, 61, 324]),
            (-22, 22, [-337, 76, 355, -333, 80, 357]),
        ] {
            let starts = starts_cached(&mut nether, cx, cz);
            let fossil = starts
                .iter()
                .find(|s| s.structure == "minecraft:nether_fossil")
                .unwrap_or_else(|| panic!("native nether_fossil start in chunk ({cx},{cz})"));
            assert_eq!(fossil.bbox, bb, "native child box for chunk ({cx},{cz})");
        }

        // (-24,22): the placement admits the chunk, the scan succeeds, and the biome the
        // gate has to read is the one at the start it produced.
        assert!(
            starts_cached(&mut nether, -24, 22)
                .iter()
                .all(|s| s.structure != "minecraft:nether_fossil"),
            "native chunk (-24,22) holds no nether_fossil start"
        );
        assert_eq!(
            nether.biome_name_at(-382, 88, 367).as_deref(),
            Some("minecraft:basalt_deltas"),
            "the scan's own position is outside #has_structure/nether_fossil"
        );
        assert_eq!(
            FC::new(&mut nether).biome(-382, 88, 367).as_deref(),
            Some("minecraft:basalt_deltas"),
            "the gate's own read of the start agrees with the quart answer"
        );
        assert_eq!(
            FC::new(&mut nether).biome(-376, 64, 360).as_deref(),
            Some("minecraft:soul_sand_valley"),
            "the centre's biome is the wrong question, which is why the start appeared"
        );

        // Its beard was the visible damage: chunk (-25,22) is the chunk it reshaped.
        let beard = beard_chunk_data(&mut nether, -25, 22);
        assert!(beard.rigids.is_empty(), "{:?}", beard.rigids);
    }

    #[test]
    fn dimension_populate_runs_that_dimensions_decorations_only() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        reset_cache();
        let d = defs().expect("structure definitions load");

        // Offline full-decoration parity for the two non-Overworld dimensions. Until
        // now `MEGU_WG_PRESET=nether|end` refused to run the feature layer at all
        // (`main.rs`) and `tools/port_triage.py` refused `--mode full`, so no test could
        // reach this path. Seed 4242 was scanned for one start of each structure; the
        // chunk is the piece-densest chunk of that start.
        let mut nether =
            Gen::load_preset(4242, crate::name_to_state, worldgen::NoisePreset::Nether)
                .expect("nether gen");
        // Every one of the Nether's own structures: the start exists, and `populate`
        // writes its blocks into the chunk that holds them.
        for (id, at, marker) in [
            ("minecraft:fortress", (-25, 6), "minecraft:nether_bricks"),
            (
                "minecraft:bastion_remnant",
                (-37, -15),
                "minecraft:polished_blackstone_bricks",
            ),
            (
                "minecraft:ruined_portal_nether",
                (-39, -26),
                "minecraft:obsidian",
            ),
        ] {
            let starts = starts_cached(&mut nether, at.0, at.1);
            let start = starts
                .iter()
                .find(|s| s.structure == id)
                .unwrap_or_else(|| panic!("{id} start in seed 4242 chunk {at:?}"));
            let (cx, cz) = densest_chunk(start);
            populate(&mut nether, cx, cz);
            let blocks = feature_blocks(&mut nether, cx, cz);
            assert!(
                blocks.get(marker).copied().unwrap_or(0) > 0,
                "{id}: populate({cx},{cz}) must write {marker}, got {:?}",
                blocks.keys().take(12).collect::<Vec<_>>()
            );
        }

        // `nether_fossil` is the one Nether structure whose `findGenerationPoint` scans
        // block states. It scans `ChunkGenerator.getBaseColumn`, i.e. noise only, so the
        // start is settled at `structure_starts` and never sees the carvers, the
        // features or its own `beard_thin` mound. The native oracle (seed 4242, chunk
        // (-22,20), `world/DIM-1`) puts the fossil at exactly this box.
        let fossil_chunk = (-22, 20);
        let fossil_starts = starts_cached(&mut nether, fossil_chunk.0, fossil_chunk.1);
        let fossil = fossil_starts
            .iter()
            .find(|s| s.structure == "minecraft:nether_fossil")
            .expect("nether_fossil start in seed 4242 chunk (-22,20)");
        let step = d.structures[&fossil.structure].step;
        let (pop_at, fossil_bbox) = (fossil.key, fossil.bbox);
        let pop = pop_seed(nether.wseed(), pop_at.0 * 16, pop_at.1 * 16);
        let mut refs = References::collect(&mut nether, pop_at.0, pop_at.1);
        let mut ctx = FC::new(&mut nether);
        refs.place_step(&mut ctx, step, pop, pop_at.0, pop_at.1);
        let reg = crate::block_registry::breg().expect("block registry");
        let bones = ctx
            .wr
            .iter()
            .filter(|((x, _, z), st)| {
                reg.name_of(**st) == "minecraft:bone_block"
                    && *x >= fossil_bbox[0]
                    && *x <= fossil_bbox[3]
                    && *z >= fossil_bbox[2]
                    && *z <= fossil_bbox[5]
            })
            .count();
        assert!(bones > 0, "nether_fossil placement must write bone blocks");

        // The same populate must not reach across dimensions. Each set below is placed
        // in the Nether chunk space (the placement admits these chunks) and every entry
        // is an Overworld/End structure: the tag-resolved biome set is the only filter.
        for (set_id, cx, cz) in [
            ("minecraft:villages", 22, 18),
            ("minecraft:ocean_monuments", 16, 6),
            ("minecraft:end_cities", 1, 25),
        ] {
            let &set = d.by_id.get(set_id).expect("structure set");
            assert!(
                set_admits(d, &mut nether, set, 4242, cx, cz, 0),
                "{set_id} placement must admit nether chunk ({cx},{cz})"
            );
            for start in starts_cached(&mut nether, cx, cz).iter() {
                let def = d.structures.get(&start.structure).expect("structure def");
                // A member whose biome holder failed to resolve answers `true` for every
                // biome (`valid_biome` with an empty set), which is a cross-dimension
                // placement waiting to happen: require the resolved set to be non-empty.
                assert!(
                    !def.biomes.is_empty(),
                    "{} biome set did not resolve; it can fire in any dimension",
                    start.structure
                );
                assert!(
                    start.structure != "minecraft:end_city"
                        && !start.structure.starts_with("minecraft:village")
                        && start.structure != "minecraft:ocean_monument",
                    "{set_id} member {} fired in the Nether at ({cx},{cz})",
                    start.structure
                );
            }
        }

        // The End: an End City start on the outer islands, populated through the feature
        // layer, plus the End's own small feature (chorus) that the chunk carries.
        let mut end = Gen::load_preset(4242, crate::name_to_state, worldgen::NoisePreset::End)
            .expect("end gen");
        let end_starts = starts_cached(&mut end, 65, 45);
        let city = end_starts
            .iter()
            .find(|s| s.structure == "minecraft:end_city")
            .expect("end_city start in seed 4242 chunk (65,45)");
        let (ecx, ecz) = densest_chunk(city);
        populate(&mut end, ecx, ecz);
        let blocks = feature_blocks(&mut end, ecx, ecz);
        assert!(
            !blocks.is_empty(),
            "end_city populate({ecx},{ecz}) must write blocks"
        );
        assert!(
            blocks.keys().any(|k| k.starts_with("minecraft:purpur")),
            "end_city populate must write purpur, got {:?}",
            blocks.keys().take(12).collect::<Vec<_>>()
        );
        // No Nether/Overworld structure may appear in the End either.
        for (cx, cz) in [(ecx, ecz), (65, 45), (64, 44)] {
            for start in starts_cached(&mut end, cx, cz).iter() {
                assert!(
                    !matches!(
                        start.structure.as_str(),
                        "minecraft:fortress"
                            | "minecraft:bastion_remnant"
                            | "minecraft:nether_fossil"
                            | "minecraft:ruined_portal_nether"
                            | "minecraft:ocean_monument"
                            | "minecraft:stronghold"
                    ),
                    "{} fired in the End at ({cx},{cz})",
                    start.structure
                );
            }
        }
    }

    /// The world window, not the generator window, is what a chunk can *store*.
    ///
    /// 1.21.1 declares them separately: `data/minecraft/dimension_type/the_end.json` is
    /// `min_y 0 / height 256`, `worldgen/noise_settings/end.json` is `0/128`. Terrain,
    /// density, aquifers, carvers and surface rules live in the 128; chunk sections,
    /// heightmaps, the dump length and structure bounds live in the 256. `end_city`
    /// builds *up* with no ceiling of its own, so on the pinned capture
    /// (`captures/matrix-v1/nat-4242-end-city`, chunk (65,45)) vanilla stores 273
    /// non-air cells at y 128..143: `purpur_block` 168, `end_stone_bricks` 54,
    /// `purpur_pillar[axis=y]` 12, `magenta_stained_glass` 12, `purpur_stairs` 20,
    /// `end_rod` 4. Highest block y = 139, stored `WORLD_SURFACE` = 140.
    ///
    /// A port that uses the generator height as the storage bound drops all of them and
    /// still reports `0` differences, because they fall outside the window it compares;
    /// `chunk_triage` only sees the loss as an out-of-window exclusion count. This test
    /// pins the cells, not the window arithmetic.
    #[test]
    fn end_city_stores_cells_above_the_generator_top() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        reset_cache();
        let mut end = Gen::load_preset(4242, crate::name_to_state, worldgen::NoisePreset::End)
            .expect("end gen");
        let starts = starts_cached(&mut end, 65, 45);
        assert!(
            starts.iter().any(|s| s.structure == "minecraft:end_city"),
            "seed 4242 chunk (65,45) must hold an end_city start"
        );
        populate(&mut end, 65, 45);
        let reg = crate::block_registry::breg().expect("block registry");
        // 128..143 is world section 8 and past the generator top, so nothing the terrain
        // layer produces can land here: every cell is a structure write the storage bound
        // has to accept. 144..255 must stay air (vanilla has nothing above 143 here).
        //
        // The read is the dump's own reader (`Gen::block_state_at`, which `terrain_section`
        // wraps), taken from this test's local generator: `worldgen::terrain_section` reads
        // the global `GEN`, which this test does not install.
        let mut census: std::collections::BTreeMap<String, usize> = Default::default();
        let mut above = 0usize;
        let mut higher = 0usize;
        for sy in (128..256).step_by(16) {
            let mut cells = 0usize;
            for ly in 0..16 {
                for lz in 0..16 {
                    for lx in 0..16 {
                        let st = end.block_state_at(
                            65 * 16 + lx,
                            sy + ly,
                            45 * 16 + lz,
                            crate::feature::populate,
                        );
                        if st == 0 || reg.is_air(st) {
                            continue;
                        }
                        cells += 1;
                        *census.entry(reg.canonical_state(st)).or_default() += 1;
                    }
                }
            }
            if sy == 128 {
                above = cells;
            } else {
                higher += cells;
            }
        }
        assert_eq!(
            higher, 0,
            "vanilla stores nothing above y=143 in this chunk; got {higher} cells in 144..255"
        );
        assert_eq!(
            above, 273,
            "the native capture stores 273 non-air cells at y 128..143 (chunk 65,45); \
             got {above} (census: {census:?}). Zero means the storage bound is still the \
             generator window, so every end_city cell above y=127 is dropped"
        );
        // The tower's own materials, so a count that happens to match cannot pass with a
        // different structure in the same section.
        let count = |name: &str| {
            census
                .iter()
                .filter(|(k, _)| k.starts_with(&format!("minecraft:{name}")))
                .map(|(_, v)| *v)
                .sum::<usize>()
        };
        assert_eq!(count("purpur_block"), 168, "census: {census:?}");
        assert_eq!(count("end_stone_bricks"), 54, "census: {census:?}");
        // The chunk's own heightmap has to follow the same window: the native capture stores
        // `Heightmaps.WORLD_SURFACE` top = 140 for this chunk (highest block y = 139), i.e.
        // above the generator top. A heightmap scan that stops at y=127 cannot answer that.
        let mut fc = FC::new(&mut end);
        let mut top = i32::MIN;
        for lz in 0..16 {
            for lx in 0..16 {
                top = top.max(fc.hm_ws(65 * 16 + lx, 45 * 16 + lz));
            }
        }
        assert_eq!(
            top, 140,
            "the native capture stores Heightmaps.WORLD_SURFACE top = 140 for this chunk; a \
             0..127 scan tops out at 128, so the two sides would disagree on every column \
             under the tower"
        );
    }

    #[test]
    fn structure_spawner_and_entity_payloads_reach_fc() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        use crate::generation_payload::GenerationPayload;
        reset_cache();
        let d = defs().expect("structure definitions load");

        // 1. Fortress -> SpawnerEntity("minecraft:blaze")
        let mut nether =
            Gen::load_preset(4242, crate::name_to_state, worldgen::NoisePreset::Nether)
                .expect("nether gen");
        let &nether_set = d
            .by_id
            .get("minecraft:nether_complexes")
            .expect("nether complexes");
        let mut throne_chunks: Option<(usize, Vec<(i32, i32)>)> = None;
        'fort_scan: for cx in -40..=40 {
            for cz in -40..=40 {
                if !set_admits(d, &mut nether, nether_set, 4242, cx, cz, 0) {
                    continue;
                }
                for start in starts_cached(&mut nether, cx, cz).iter() {
                    if let StartPieces::Fortress { pieces, .. } = &start.pieces {
                        let mut chunks = Vec::new();
                        for p in pieces {
                            if p.kind == crate::mineshaft_piece::FortressKind::MonsterThrone {
                                for tx in (p.bounds[0] >> 4)..=(p.bounds[3] >> 4) {
                                    for tz in (p.bounds[2] >> 4)..=(p.bounds[5] >> 4) {
                                        chunks.push((tx, tz));
                                    }
                                }
                            }
                        }
                        if !chunks.is_empty() {
                            throne_chunks = Some((d.structures[&start.structure].step, chunks));
                            break 'fort_scan;
                        }
                    }
                }
            }
        }
        let (f_step, f_chunks) = throne_chunks.expect("a Fortress with MonsterThrone in seed 4242");
        let mut blaze_spawners = Vec::new();
        for (cx, cz) in f_chunks {
            let mut refs = References::collect(&mut nether, cx, cz);
            let pop = pop_seed(nether.wseed(), cx * 16, cz * 16);
            let mut ctx = FC::new(&mut nether);
            refs.place_step(&mut ctx, f_step, pop, cx, cz);
            for (pos, payload) in ctx.payloads {
                if matches!(&payload, GenerationPayload::SpawnerEntity(id) if id == "minecraft:blaze") {
                    blaze_spawners.push(pos);
                }
            }
        }
        assert!(
            !blaze_spawners.is_empty(),
            "Fortress MonsterThrone must push SpawnerEntity(\"minecraft:blaze\")"
        );

        // 2. Stronghold -> SpawnerEntity("minecraft:silverfish")
        let mut ow = Gen::load(4242, crate::name_to_state).expect("overworld gen");
        let &sh_set = d.by_id.get("minecraft:strongholds").expect("strongholds set");
        let sh_step = d.structures["minecraft:stronghold"].step;
        let mut rings: Vec<(i32, i32)> = ring_chunks(d, &mut ow, sh_set).iter().copied().collect();
        rings.sort();
        let mut portal_chunks = None;
        for (cx, cz) in rings {
            for start in starts_cached(&mut ow, cx, cz).iter() {
                if let StartPieces::Stronghold(s) = &start.pieces {
                    if let Some(idx) = s.portal_room {
                        let bb = s.pieces[idx].bounds;
                        let mut chunks = Vec::new();
                        for tx in (bb[0] >> 4)..=(bb[3] >> 4) {
                            for tz in (bb[2] >> 4)..=(bb[5] >> 4) {
                                chunks.push((tx, tz));
                            }
                        }
                        portal_chunks = Some(chunks);
                        break;
                    }
                }
            }
            if portal_chunks.is_some() {
                break;
            }
        }
        let sh_chunks = portal_chunks.expect("a Stronghold PortalRoom in seed 4242");
        let mut silverfish_spawners = Vec::new();
        for (cx, cz) in sh_chunks {
            let mut refs = References::collect(&mut ow, cx, cz);
            let pop = pop_seed(ow.wseed(), cx * 16, cz * 16);
            let mut ctx = FC::new(&mut ow);
            refs.place_step(&mut ctx, sh_step, pop, cx, cz);
            for (pos, payload) in ctx.payloads {
                if matches!(&payload, GenerationPayload::SpawnerEntity(id) if id == "minecraft:silverfish") {
                    silverfish_spawners.push(pos);
                }
            }
        }
        assert!(
            !silverfish_spawners.is_empty(),
            "Stronghold PortalRoom must push SpawnerEntity(\"minecraft:silverfish\")"
        );

        // 3. Monument -> Entity("minecraft:elder_guardian")
        let &mon_set = d.by_id.get("minecraft:ocean_monuments").expect("monuments set");
        let mut mon_hit: Option<(usize, [i32; 6])> = None;
        'mon_scan: for cx in -64..=64 {
            for cz in -64..=64 {
                if !set_admits(d, &mut ow, mon_set, 4242, cx, cz, 0) {
                    continue;
                }
                for start in starts_cached(&mut ow, cx, cz).iter() {
                    if matches!(start.pieces, StartPieces::Monument { .. }) {
                        mon_hit = Some((d.structures[&start.structure].step, start.bbox));
                        break 'mon_scan;
                    }
                }
            }
        }
        let (m_step, m_bb) = mon_hit.expect("an Ocean Monument in seed 4242");
        let mut elder_pos = Vec::new();
        for cx in (m_bb[0] >> 4)..=(m_bb[3] >> 4) {
            for cz in (m_bb[2] >> 4)..=(m_bb[5] >> 4) {
                let mut refs = References::collect(&mut ow, cx, cz);
                let pop = pop_seed(ow.wseed(), cx * 16, cz * 16);
                let mut ctx = FC::new(&mut ow);
                refs.place_step(&mut ctx, m_step, pop, cx, cz);
                for (_, payload) in ctx.payloads {
                    if let GenerationPayload::Entity { id, pos, .. } = payload {
                        if id == "minecraft:elder_guardian" {
                            elder_pos.push(pos);
                        }
                    }
                }
            }
        }
        assert!(
            !elder_pos.is_empty(),
            "Monument placement must push elder_guardian entities"
        );
        for pos in &elder_pos {
            assert_eq!(pos[0].rem_euclid(1.0), 0.5);
            assert_eq!(pos[2].rem_euclid(1.0), 0.5);
        }

        // 4. SwampHut -> Entity("minecraft:witch") & Entity("minecraft:cat")
        let &hut_set = d.by_id.get("minecraft:swamp_huts").expect("swamp_huts set");
        let mut hut_hit: Option<(usize, [i32; 6])> = None;
        'hut_scan: for cx in -512..=512 {
            for cz in -512..=512 {
                if !set_admits(d, &mut ow, hut_set, 4242, cx, cz, 0) {
                    continue;
                }
                for start in starts_cached(&mut ow, cx, cz).iter() {
                    if matches!(start.pieces, StartPieces::SwampHut(_)) {
                        hut_hit = Some((d.structures[&start.structure].step, start.bbox));
                        break 'hut_scan;
                    }
                }
            }
        }
        let (h_step, h_bb) = hut_hit.expect("a SwampHut in seed 4242");
        let mut hut_entities = Vec::new();
        for cx in (h_bb[0] >> 4)..=(h_bb[3] >> 4) {
            for cz in (h_bb[2] >> 4)..=(h_bb[5] >> 4) {
                let mut refs = References::collect(&mut ow, cx, cz);
                let pop = pop_seed(ow.wseed(), cx * 16, cz * 16);
                let mut ctx = FC::new(&mut ow);
                refs.place_step(&mut ctx, h_step, pop, cx, cz);
                for (_, payload) in ctx.payloads {
                    if let GenerationPayload::Entity { id, .. } = payload {
                        hut_entities.push(id);
                    }
                }
            }
        }
        assert!(hut_entities.iter().any(|id| id == "minecraft:witch"));
        assert!(hut_entities.iter().any(|id| id == "minecraft:cat"));
    }

    /// The container payloads the remaining structure families produce reach `FC` during
    /// placement, read at the chunks native generates them for seed 4242.
    #[test]
    fn structure_container_payloads_reach_fc() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        use crate::generation_context::{ContainerKind, GenerationPayload};
        reset_cache();
        let d = defs().expect("structure definitions load");
        let mut ow = Gen::load(4242, crate::name_to_state).expect("overworld gen");

        fn payloads_at(
            g: &mut Gen,
            step: usize,
            cx: i32,
            cz: i32,
        ) -> Vec<((i32, i32, i32), crate::generation_context::GenerationPayload)> {
            let mut refs = References::collect(g, cx, cz);
            let pop = pop_seed(g.wseed(), cx * 16, cz * 16);
            let mut ctx = FC::new(g);
            refs.place_step(&mut ctx, step, pop, cx, cz);
            ctx.payloads
        }

        // `minecraft:buried_treasure`: the piece stages its own chest
        // (`StructurePiece.createChest`).
        let buried = payloads_at(
            &mut ow,
            d.structures["minecraft:buried_treasure"].step,
            -181,
            127,
        );
        assert_eq!(buried.len(), 1, "one buried treasure chest");
        assert_eq!(buried[0].0, (-2887, 52, 2041), "at the cell it was written to");
        match &buried[0].1 {
            GenerationPayload::LootContainer {
                kind,
                loot_table,
                loot_seed,
                ..
            } => {
                assert_eq!(*kind, ContainerKind::Chest);
                assert_eq!(loot_table, "minecraft:chests/buried_treasure");
                // `createChest` draws the seed it stores for a chest with no `LootTableSeed`.
                assert!(loot_seed.is_some(), "the piece draws the chest's loot seed");
            }
            other => panic!("a buried treasure chest stages a loot container, got {other:?}"),
        }

        // `minecraft:desert_pyramid`: the four treasure chests and the
        // archaeology suspicious-sand brushables stage their own payloads.
        let pyramid = payloads_at(
            &mut ow,
            d.structures["minecraft:desert_pyramid"].step,
            -573,
            -555,
        );
        let pyramid_chests: Vec<_> = pyramid
            .iter()
            .filter(|(_, p)| matches!(p, GenerationPayload::LootContainer { .. }))
            .collect();
        let pyramid_brushables: Vec<_> = pyramid
            .iter()
            .filter(|(_, p)| matches!(p, GenerationPayload::Brushable { .. }))
            .collect();
        assert_eq!(pyramid_chests.len(), 4, "four pyramid chests in this chunk");
        assert!(!pyramid_brushables.is_empty(), "pyramid archaeology brushables stage in this chunk");
        assert_eq!(
            pyramid_chests.len() + pyramid_brushables.len(),
            pyramid.len(),
            "only chests and brushables stage in the desert pyramid"
        );
        for (pos, payload) in &pyramid_chests {
            assert_eq!(
                payload,
                &GenerationPayload::LootContainer {
                    kind: ContainerKind::Chest,
                    loot_table: "minecraft:chests/desert_pyramid".to_owned(),
                    loot_seed: match payload {
                        GenerationPayload::LootContainer { loot_seed, .. } => *loot_seed,
                        _ => unreachable!(),
                    },
                    record: None,
                },
                "{pos:?} carries the pyramid chest table"
            );
        }

        // `minecraft:jungle_pyramid`: two chests and two dispensers, each in the store that
        // reads that block.
        let jungle = payloads_at(
            &mut ow,
            d.structures["minecraft:jungle_pyramid"].step,
            -394,
            201,
        );
        let kind_of = |payload: &crate::generation_context::GenerationPayload| match payload {
            GenerationPayload::LootContainer { kind, .. } => Some(*kind),
            _ => None,
        };
        let jungle_chests = jungle
            .iter()
            .filter(|(_, p)| {
                kind_of(p) == Some(ContainerKind::Chest)
                    && matches!(p, GenerationPayload::LootContainer { loot_table, .. } if loot_table == "minecraft:chests/jungle_temple")
            })
            .count();
        let jungle_dispensers = jungle
            .iter()
            .filter(|(_, p)| {
                kind_of(p) == Some(ContainerKind::BlockContainer(9))
                    && matches!(p, GenerationPayload::LootContainer { loot_table, .. } if loot_table == "minecraft:chests/jungle_temple_dispenser")
            })
            .count();
        assert_eq!(jungle_chests, 2, "two jungle temple chests");
        assert_eq!(jungle_dispensers, 2, "two jungle temple dispensers");

        // A `minecraft:village_plains` chunk: a jigsaw piece's container states reach the same
        // stores — the weapon smith's chest as a loot container and the house furnaces as
        // container `Items` in the furnace store.
        let village = payloads_at(
            &mut ow,
            d.structures["minecraft:village_plains"].step,
            -191,
            -95,
        );
        assert!(
            village.iter().any(|(_, p)| matches!(
                p,
                GenerationPayload::Container { kind: ContainerKind::Furnace, .. }
            )),
            "a village furnace's `Items` belong in the furnace store"
        );
        assert!(
            village.iter().any(|(_, p)| matches!(
                p,
                GenerationPayload::LootContainer { kind: ContainerKind::Chest, loot_table, .. }
                    if loot_table == "minecraft:chests/village/village_weaponsmith"
            )),
            "the weapon smith's chest is staged as a chest loot container"
        );
    }

    /// The height this scattered piece's first chunk froze, read back the way a later chunk's
    /// `References::collect` reads it.
    fn frozen_resolution(g: &Gen, idx: usize, key: (i32, i32)) -> Option<ScatteredResolution> {
        ScatteredStore::of(g).get(idx, key)
    }

    /// One chunk's placed payloads and the number of cells the placement wrote.
    type ChunkPlacement = (
        Vec<(
            (i32, i32, i32),
            crate::generation_context::GenerationPayload,
        )>,
        usize,
    );

    /// Place one chunk's structures at `step` and report the payloads plus how many cells the
    /// placement wrote.
    fn place_chunk(g: &mut Gen, step: usize, (cx, cz): (i32, i32)) -> ChunkPlacement {
        let pop = pop_seed(g.wseed(), cx * 16, cz * 16);
        let mut refs = References::collect(g, cx, cz);
        let mut ctx = FC::new(g);
        refs.place_step(&mut ctx, step, pop, cx, cz);
        (ctx.payloads, ctx.wr.len())
    }

    /// A `DesertPyramidPiece` that spans two chunks resolves its ground height exactly once, and
    /// both chunks place against the box that one resolution moved.
    ///
    /// Vanilla keeps one `StructureStart` in the chunk that generated it and calls
    /// `StructurePiece.postProcess` on **that instance** from every chunk the pieces reach
    /// (`StructureManager.getStartForStructure` @0-7 reads the chunk's own `StructureAccess`
    /// slot), so `ScatteredFeaturePiece.heightPosition` is frozen by the first chunk:
    /// `ejp.a(LevelAccessor,int)` (`updateHeightPositionToLowestGroundHeight`) opens with
    /// `if (this.heightPosition >= 0) return true` (@0-8) and `ejp.a(StructurePieceSerialization
    /// Context,CompoundTag)` @30-37 persists the field as NBT `HPos`.
    ///
    /// The saved world's own start tag for seed 0, chunk (0,-188) is
    /// `BB 0,69,-3008,20,83,-2988` with `HPos 71`, and that box reaches chunk (1,-188). The port
    /// rebuilt the piece per chunk, so the second chunk re-derived the height from its own
    /// `postProcess` random — `elm.a` draws `-random.nextInt(3)` (@4-10) on every chunk, even
    /// after the height is frozen — and moved the whole pyramid one block. The archaeology cells
    /// move with it: `DesertPyramidStructure.afterPlace` seeds its `Util.shuffle` from
    /// `RandomSource.create(level.getSeed()).forkPositional().at(PiecesContainer
    /// .calculateBoundingBox().getCenter())` (@107-140), so a moved box moves the center and
    /// picks a different seven of the 83 recorded cells.
    #[test]
    fn desert_pyramid_resolves_its_height_once_across_the_chunk_boundary() {
        // Touches process-global generator/registry state; serialized on the world guard.
        let _guard = crate::world_guard();

        use crate::generation_context::GenerationPayload;

        reset_cache();
        let d = defs().expect("structure definitions load");
        let pyramid = d
            .structures
            .get("minecraft:desert_pyramid")
            .expect("desert pyramid def");
        let (step, idx) = (pyramid.step, pyramid.idx);
        let mut g = Gen::load(0, crate::name_to_state).expect("overworld gen");

        let cached = starts_cached(&mut g, 0, -188);
        let start = cached
            .iter()
            .find(|s| s.structure == "minecraft:desert_pyramid")
            .expect("the seed-0 desert pyramid the saved world stores in chunk (0,-188)");
        assert_eq!(
            start.key,
            (0, -188),
            "a start belongs to the chunk that generated it"
        );
        assert_eq!(
            (start.bbox[0] >> 4, start.bbox[3] >> 4),
            (0, 1),
            "the piece spans chunks (0,-188) and (1,-188), got {:?}",
            start.bbox
        );

        crate::feature::carve_ring(&mut g, 0, -188);
        let (first, first_written) = place_chunk(&mut g, step, (0, -188));
        assert!(
            first_written > 0,
            "chunk (0,-188) places the pyramid's west half"
        );
        let conflicts = SCATTERED_RE_RESOLUTIONS.load(std::sync::atomic::Ordering::Relaxed);
        let resolved = frozen_resolution(&g, idx, (0, -188))
            .expect("the first chunk freezes the piece's ground height");
        assert_eq!(
            resolved.h_pos, 71,
            "the saved world's `HPos` for this piece"
        );
        assert_eq!(
            resolved.bounds,
            [0, 69, -3008, 20, 83, -2988],
            "the saved world's start tag for chunk (0,-188)"
        );

        crate::feature::carve_ring(&mut g, 1, -188);
        let (second, second_written) = place_chunk(&mut g, step, (1, -188));
        assert!(
            second_written > 0,
            "chunk (1,-188) places the pyramid's east half"
        );
        assert_eq!(
            frozen_resolution(&g, idx, (0, -188)),
            Some(resolved),
            "chunk (1,-188) must read the frozen height, not re-derive it from its own random"
        );
        assert_eq!(
            SCATTERED_RE_RESOLUTIONS.load(std::sync::atomic::Ordering::Relaxed),
            conflicts,
            "no chunk may resolve this piece a second time"
        );

        let brushables = |payloads: &[((i32, i32, i32), GenerationPayload)]| {
            let mut out: Vec<(i32, i32, i32)> = payloads
                .iter()
                .filter(|(_, p)| matches!(p, GenerationPayload::Brushable { .. }))
                .map(|(pos, _)| *pos)
                .collect();
            out.sort();
            out
        };
        let west = brushables(&first);
        let east = brushables(&second);
        assert!(
            west.iter().all(|pos| pos.0 >> 4 == 0),
            "chunk (0,-188) only brushes its own cells, got {west:?}"
        );
        assert!(
            east.iter().all(|pos| pos.0 >> 4 == 1),
            "chunk (1,-188) only brushes its own cells, got {east:?}"
        );
        let mut union = west;
        union.extend(east);
        union.sort();
        assert_eq!(
            union,
            vec![
                (15, 66, -3002),
                (15, 68, -3003),
                (16, 66, -3002),
                (17, 66, -3001),
                (17, 68, -3002),
                (17, 68, -2999),
                (18, 68, -3001),
                (18, 69, -2999),
            ],
            "seven shuffled picks plus the collapsed-roof cell, split across the two chunks"
        );
    }

    /// The seam is not the desert pyramid's alone: the other ported `ScatteredFeaturePiece`
    /// subclasses read the frozen height back the same way.
    ///
    /// `SwampHutPiece` and `JungleTemplePiece` resolve through `ejp.a(LevelAccessor,BoundingBox,
    /// int)` (`updateAverageGroundHeight`), which averages `MOTION_BLOCKING_NO_LEAVES` over the
    /// piece's columns **inside the placing chunk's box** (@78-106) and assigns
    /// `heightPosition = sum / count` (@128-134). Which average wins is therefore a function of
    /// the chunk, not of the piece, and only the frozen `HPos` keeps a cross-chunk hut in one
    /// place — a second chunk that averaged its own columns would shift the entire hut.
    #[test]
    fn scattered_hut_resolves_its_height_once_across_the_chunk_boundary() {
        // Touches process-global generator/registry state; serialized on the world guard.
        let _guard = crate::world_guard();

        reset_cache();
        let d = defs().expect("structure definitions load");
        let mut g = Gen::load(0, crate::name_to_state).expect("overworld gen");

        // Seed 0 has the native-recorded desert pyramid at chunk (0,-188); scan only the
        // small neighbourhood around it. The port's own admission still decides which
        // cross-chunk scattered start this pins, but the search is deterministic and bounded.
        let sets: Vec<usize> = [
            "minecraft:desert_pyramids",
            "minecraft:swamp_huts",
            "minecraft:jungle_temples",
        ]
        .iter()
        .map(|id| *d.by_id.get(*id).unwrap_or_else(|| panic!("{id} set loads")))
        .collect();
        let seed = g.wseed();
        let mut hit = None;
        'scan: for cx in -2..=2 {
            for cz in -192..=-184 {
                if !sets
                    .iter()
                    .any(|&set| set_admits(d, &mut g, set, seed, cx, cz, 0))
                {
                    continue;
                }
                let cached = starts_cached(&mut g, cx, cz);
                for start in cached.iter() {
                    let Some(def) = d.structures.get(&start.structure) else {
                        continue;
                    };
                    if start.scattered_resolution().is_none() {
                        continue;
                    }
                    // Exactly two chunks in x, so "the second chunk" is unambiguous.
                    if start.bbox[3] >> 4 != (start.bbox[0] >> 4) + 1 {
                        continue;
                    }
                    hit = Some((
                        start.key,
                        start.bbox,
                        start.structure.clone(),
                        def.idx,
                        def.step,
                    ));
                    break 'scan;
                }
            }
        }
        let (key, bbox, id, idx, step) =
            hit.expect("a scattered start spanning two chunks near the seed-0 pyramid");
        let chunk_z = bbox[2] >> 4;
        let west = (bbox[0] >> 4, chunk_z);
        let east = (bbox[3] >> 4, chunk_z);

        assert!(
            frozen_resolution(&g, idx, key).is_none(),
            "the resolution store starts cold for a fresh key"
        );
        let conflicts = SCATTERED_RE_RESOLUTIONS.load(std::sync::atomic::Ordering::Relaxed);
        crate::feature::carve_ring(&mut g, west.0, west.1);
        let (_, west_written) = place_chunk(&mut g, step, west);
        let resolved = frozen_resolution(&g, idx, key)
            .unwrap_or_else(|| panic!("{id} in chunk {west:?} resolves its ground height"));
        assert!(resolved.h_pos >= 0, "{id} froze {resolved:?}");
        // `BoundingBox.move(0, heightPosition - minY() + yOffset, 0)` puts the piece's box at
        // `HPos + yOffset`, and the only offset either rule passes is `-random.nextInt(3)` (the
        // pyramid) or 0 (the average rule).
        let y_offset = resolved.bounds[1] - resolved.h_pos;
        assert!(
            (-2..=0).contains(&y_offset),
            "{id} places its box at HPos + yOffset, got HPos {} with minY {}",
            resolved.h_pos,
            resolved.bounds[1]
        );

        crate::feature::carve_ring(&mut g, east.0, east.1);
        let (_, east_written) = place_chunk(&mut g, step, east);
        assert!(
            west_written > 0 && east_written > 0,
            "{id} writes across both of its chunks: {west_written} in {west:?}, \
             {east_written} in {east:?}"
        );
        assert_eq!(
            SCATTERED_RE_RESOLUTIONS.load(std::sync::atomic::Ordering::Relaxed),
            conflicts,
            "{id} in chunk {east:?} must read the average chunk {west:?} froze, not average \
             its own columns"
        );
        assert_eq!(
            frozen_resolution(&g, idx, key),
            Some(resolved),
            "{id} keeps the frozen resolution"
        );
    }

    /// When sibling chunk `(1,-188)` runs `place_step` before or concurrently with origin chunk
    /// `(0,-188)`, it must resolve `HPos` and `bounds` deterministically against the origin chunk
    /// and converge on the exact same placement and brushable positions as origin-first order.
    #[test]
    fn desert_pyramid_sibling_chunk_first_converges_on_origin_resolution() {
        let _guard = crate::world_guard();

        use crate::generation_context::GenerationPayload;

        let brushables = |payloads: &[((i32, i32, i32), GenerationPayload)]| {
            let mut out: Vec<(i32, i32, i32)> = payloads
                .iter()
                .filter(|(_, p)| matches!(p, GenerationPayload::Brushable { .. }))
                .map(|(pos, _)| *pos)
                .collect();
            out.sort();
            out
        };

        let d = defs().expect("structure definitions load");
        let pyramid = d
            .structures
            .get("minecraft:desert_pyramid")
            .expect("desert pyramid def");
        let (step, idx) = (pyramid.step, pyramid.idx);

        // Baseline: origin chunk (0,-188) first, sibling chunk (1,-188) second.
        reset_cache();
        let mut g_orig = Gen::load(0, crate::name_to_state).expect("overworld gen");
        crate::feature::carve_ring(&mut g_orig, 0, -188);
        let (orig_west, orig_west_written) = place_chunk(&mut g_orig, step, (0, -188));
        let origin_res = frozen_resolution(&g_orig, idx, (0, -188))
            .expect("origin-first placement freezes the pyramid's ground height");
        crate::feature::carve_ring(&mut g_orig, 1, -188);
        let (orig_east, orig_east_written) = place_chunk(&mut g_orig, step, (1, -188));

        // Sibling-first / concurrent-collect order: both chunks collect while the store is cold,
        // then sibling (1,-188) runs `place_step` before origin (0,-188).
        reset_cache();
        let mut g_rev = Gen::load(0, crate::name_to_state).expect("overworld gen");
        crate::feature::carve_ring(&mut g_rev, 0, -188);
        crate::feature::carve_ring(&mut g_rev, 1, -188);
        let mut refs_origin = References::collect(&mut g_rev, 0, -188);
        let mut refs_sibling = References::collect(&mut g_rev, 1, -188);
        let conflicts = SCATTERED_RE_RESOLUTIONS.load(std::sync::atomic::Ordering::Relaxed);

        let pop_sibling = pop_seed(g_rev.wseed(), 16, -188 * 16);
        let (rev_east, rev_east_written) = {
            let mut ctx = FC::new(&mut g_rev);
            refs_sibling.place_step(&mut ctx, step, pop_sibling, 1, -188);
            (ctx.payloads, ctx.wr.len())
        };
        assert_eq!(
            frozen_resolution(&g_rev, idx, (0, -188)),
            Some(origin_res),
            "sibling chunk (1,-188) running first must resolve against origin (0,-188)"
        );

        let pop_origin = pop_seed(g_rev.wseed(), 0, -188 * 16);
        let (rev_west, rev_west_written) = {
            let mut ctx = FC::new(&mut g_rev);
            refs_origin.place_step(&mut ctx, step, pop_origin, 0, -188);
            (ctx.payloads, ctx.wr.len())
        };
        assert_eq!(
            frozen_resolution(&g_rev, idx, (0, -188)),
            Some(origin_res),
            "origin chunk (0,-188) running second must keep the identical resolution"
        );
        assert_eq!(
            SCATTERED_RE_RESOLUTIONS.load(std::sync::atomic::Ordering::Relaxed),
            conflicts,
            "sibling-first placement must not trigger any scattered re-resolution"
        );
        assert_eq!(
            rev_east_written, orig_east_written,
            "sibling chunk (1,-188) must write the exact same number of blocks"
        );
        assert_eq!(
            rev_west_written, orig_west_written,
            "origin chunk (0,-188) must write the exact same number of blocks"
        );
        assert_eq!(
            brushables(&rev_east),
            brushables(&orig_east),
            "sibling chunk (1,-188) must stage the exact same brushable positions"
        );
        assert_eq!(
            brushables(&rev_west),
            brushables(&orig_west),
            "origin chunk (0,-188) must stage the exact same brushable positions"
        );
    }

    /// Round-less `populate_parallel` workers (`starts_round == None`, as in
    /// `--export-anvil-window` and live-server delivery) run consecutive chunks on distinct OS
    /// threads. Once origin chunk `(0,-188)` freezes `HPos = 71, bounds[1] = 69`, sibling chunks
    /// `(1,-188)` and `(0,-187)` on another OS thread must inherit that exact frozen resolution
    /// from the shared store instead of seeing a cold thread-local cache and re-scanning terrain
    /// already lowered to `min_y = 70` by `(0,-188)`.
    #[test]
    fn desert_pyramid_roundless_cross_thread_shares_frozen_resolution() {
        let _guard = crate::world_guard();

        use crate::generation_context::GenerationPayload;

        let d = defs().expect("structure definitions load");
        let pyramid = d
            .structures
            .get("minecraft:desert_pyramid")
            .expect("desert pyramid def");
        let (step, idx) = (pyramid.step, pyramid.idx);

        reset_cache();
        let mut g_origin = Gen::load(0, crate::name_to_state).expect("overworld gen");
        assert!(g_origin.starts_round.is_none());
        crate::feature::carve_ring(&mut g_origin, 0, -188);
        let (_west, west_written) = place_chunk(&mut g_origin, step, (0, -188));
        assert!(west_written > 0);
        let origin_res = frozen_resolution(&g_origin, idx, (0, -188))
            .expect("origin chunk freezes the pyramid resolution");
        assert_eq!(origin_res.h_pos, 71);
        assert_eq!(origin_res.bounds, [0, 69, -3008, 20, 83, -2988]);

        let conflicts = SCATTERED_RE_RESOLUTIONS.load(std::sync::atomic::Ordering::Relaxed);
        let east_brushables = std::thread::spawn(move || {
            let mut g_worker = Gen::load(0, crate::name_to_state).expect("worker overworld gen");
            assert!(g_worker.starts_round.is_none());
            assert_eq!(
                frozen_resolution(&g_worker, idx, (0, -188)),
                Some(origin_res),
                "round-less worker thread must see origin's frozen scattered resolution"
            );
            crate::feature::carve_ring(&mut g_worker, 1, -188);
            let (east, east_written) = place_chunk(&mut g_worker, step, (1, -188));
            assert!(east_written > 0);
            let mut out: Vec<(i32, i32, i32)> = east
                .into_iter()
                .filter(|(_, p)| matches!(p, GenerationPayload::Brushable { .. }))
                .map(|(pos, _)| pos)
                .collect();
            out.sort();
            out
        })
        .join()
        .expect("worker thread must not panic");

        assert_eq!(
            SCATTERED_RE_RESOLUTIONS.load(std::sync::atomic::Ordering::Relaxed),
            conflicts,
            "cross-thread round-less placement must not trigger any scattered re-resolution"
        );
        assert_eq!(
            east_brushables,
            vec![
                (16, 66, -3002),
                (17, 66, -3001),
                (17, 68, -3002),
                (17, 68, -2999),
                (18, 68, -3001),
                (18, 69, -2999),
            ],
            "chunk (1,-188) on another thread must place all 6 vanilla brushable positions"
        );
    }
}

/// F1 window guards that belong to the *feature* layer's module scope: they call the
/// placement code directly, which is `pub(crate)`-invisible from another module.
///
/// (This file is `include!`d into `feature.rs`, so these tests are children of the
/// module that owns `mod_positions` / `freg` / `Pf`.)
#[cfg(test)]
mod window_tests {
    #[cfg(megu_vanilla_data)]
    use super::*;

    /// `height_range` samples the **generator** window, not the world window.
    ///
    /// It is the placement modifier of 23 Nether placed features (`ore_quartz_nether`,
    /// `glowstone`, `spring_lava`, the `patch_*` vegetation, ...) and 0 End ones, so a
    /// 128 -> 256 change here is loud and invisible at the same time: no Nether fixture
    /// row has a cell above 127, so nothing in the matrix would see the draws move.
    ///
    /// Vanilla resolves the anchors against `WorldGenerationContext`, i.e.
    /// `chunkGenerator.getMinY()/getGenDepth()` — the noise settings window. The
    /// measurement that fixes it: on the pinned Nether fixture chunk (-25,6)
    /// `nether_quartz_ore` reaches y=117 on both sides, which is exactly
    /// `BelowTop(10)` over a 0/128 window; with `hi = 245` roughly half of the ~150
    /// quartz cells would land in air above the roof.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn height_range_positions_sample_the_generator_window() {
        // Touches process-global generator/registry state; serialized on the world guard.
        let _guard = crate::world_guard();
        let mut g = crate::worldgen::Gen::load_preset(
            4242,
            crate::name_to_state,
            crate::worldgen::NoisePreset::Nether,
        )
        .expect("nether gen");
        let gen_window = (g.min_y, g.height);
        let world_window = (g.world_min_y, g.world_height);
        assert_eq!(gen_window, (0, 128), "the noise settings window");
        assert_eq!(world_window, (0, 256), "the dimension_type window");
        let pf = freg()
            .placed
            .get("minecraft:ore_quartz_nether")
            .expect("placed feature ore_quartz_nether");
        let hr = pf
            .mods
            .iter()
            .find(|m| matches!(m, PM::HeightRange(_)))
            .expect("ore_quartz_nether is placed by height_range");
        let PM::HeightRange(hp) = hr else {
            unreachable!()
        };
        let mut ctx = FC::new(&mut g);
        let mut rng = Xor::seed(4242);
        let mut out = Vec::new();
        let mut got = Vec::new();
        for _ in 0..1024 {
            out.clear();
            mod_positions(hr, freg(), &mut ctx, &mut rng, (0, 64, 0), pf, &mut out);
            assert_eq!(out.len(), 1, "height_range emits exactly one position");
            got.push(out[0].1);
        }
        // The same draws, replayed straight from the generator window: the placement code
        // must be passing exactly these two numbers.
        let mut replay = Xor::seed(4242);
        let expected: Vec<i32> = (0..1024)
            .map(|_| hp.get(&mut replay, gen_window.0, gen_window.1))
            .collect();
        assert_eq!(
            got, expected,
            "height_range must sample the generator window ({gen_window:?})"
        );
        // The bounds the Nether's ores were measured inside.
        assert!(got.iter().all(|y| (10..=117).contains(y)), "{:?}", got.iter().min());
        assert_eq!(got.iter().max(), Some(&117), "BelowTop(10) over 0/128");
        // Negative control: the assertion above can fail. The world window is the same
        // range expression resolved against 0/256, and it does not produce these draws.
        let mut replay = Xor::seed(4242);
        let widened: Vec<i32> = (0..1024)
            .map(|_| hp.get(&mut replay, world_window.0, world_window.1))
            .collect();
        assert_ne!(
            got, widened,
            "widening the anchors must change the draws; otherwise this test pins nothing"
        );
        assert!(
            widened.iter().any(|y| *y > 127),
            "the world window must be able to draw above the roof, or the two windows are \\
             indistinguishable here"
        );
    }
}

#[cfg(test)]
mod defs_loader_tests {
    use super::pipeline_test_support::SYNTHETIC_STRUCTURE;
    use super::*;

    #[cfg(megu_vanilla_data)]
    fn vanilla(kind: &str) -> Vec<(String, Vec<u8>)> {
        let mut files: Vec<_> = Gen::dp_files(kind).into_iter().collect();
        files.sort_by_key(|a| registry_sort_key(&a.0));
        files
    }

    #[cfg(megu_vanilla_data)]
    fn fingerprint(d: &Defs) -> String {
        let mut s = String::new();
        let mut ids: Vec<_> = d.structures.keys().collect();
        ids.sort();
        for id in ids {
            let v = &d.structures[id];
            let mut biomes: Vec<_> = v.biomes.iter().collect();
            biomes.sort();
            s.push_str(&format!(
                "S|{id}|{:?}|{}|{}|{:?}|{:?}|{}\n",
                v.kick,
                v.step,
                v.slot,
                v.adjustment,
                v.template,
                biomes.into_iter().map(String::as_str).collect::<Vec<_>>().join(",")
            ));
        }
        for (i, step) in d.by_step.iter().enumerate() {
            s.push_str(&format!("P|{i}|{}\n", step.join(",")));
        }
        let mut set_ids: Vec<_> = d.by_id.iter().collect();
        set_ids.sort();
        for (id, &idx) in set_ids {
            let set = &d.sets[idx];
            let entries: Vec<String> = set
                .entries
                .iter()
                .map(|(e, w)| format!("{e}:{w}"))
                .collect();
            let placement = match &set.placement {
                PlacementDef::Spread {
                    spacing,
                    separation,
                    triangular,
                    ..
                } => {
                    let base = set.placement.base();
                    format!(
                        "spread|{spacing}|{separation}|{}|{triangular}|{}|{}|{:?}",
                        base.salt,
                        base.frequency.to_bits(),
                        base.reducer,
                        base.exclusion
                    )
                }
                PlacementDef::Rings {
                    distance,
                    spread,
                    count,
                    preferred_biomes,
                    ..
                } => {
                    let mut bs: Vec<_> = preferred_biomes.iter().collect();
                    bs.sort();
                    format!(
                        "rings|{distance}|{spread}|{count}|{}",
                        bs.into_iter().map(String::as_str).collect::<Vec<_>>().join(",")
                    )
                }
            };
            s.push_str(&format!("T|{id}|{idx}|{placement}|{}\n", entries.join(",")));
        }
        s.push_str(&format!("A|{:?}\n", d.adapting_sets));
        let mut mono: Vec<_> = d.monument_surrounding.iter().collect();
        mono.sort();
        s.push_str(&format!(
            "M|{}\n",
            mono.into_iter().map(String::as_str).collect::<Vec<_>>().join(",")
        ));
        s
    }

    /// SHA-256 of the fingerprint the pre-skip loader produced from the pinned
    /// vanilla datapack — measured at HEAD `8dad8c7` before `load_defs_from_files`
    /// existed. If a refactor moves one structure slot, template payload, set
    /// placement, biome list or adapting-set index, this digest moves with it.
    #[cfg(megu_vanilla_data)]
    const VANILLA_FP: &str = "915d86995cdbf21f7df2b7e40fb6d6152e19a683edc8b081c7146cb60a35f230";

    #[cfg(megu_vanilla_data)]
    fn digest(d: &Defs) -> String {
        let bytes = crate::generation_math::sha256(fingerprint(d).as_bytes());
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn vanilla_defs_load_identically() {
        let structures = vanilla("structure");
        let sets = vanilla("structure_set");
        let d = load_defs_from_files(&structures, &sets).expect("vanilla defs load");
        assert_eq!(d.structures.len(), 34);
        assert_eq!(d.sets.len(), 20);
        assert_eq!(d.by_step.iter().map(|v| v.len()).sum::<usize>(), 34);
        assert_eq!(
            digest(&d),
            VANILLA_FP,
            "the 0-malformed-file path must be identical to the pre-skip loader"
        );
        // The production entry point enumerates the same files and must agree with
        // the helper exactly, not just in count.
        assert_eq!(digest(&load_defs_inner().expect("defs")), VANILLA_FP);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn malformed_structure_entries_are_skipped_without_shifting_slots() {
        let mut structures = vanilla("structure");
        // All three ids sort before `minecraft:ancient_city`, so an entry that
        // wrongly consumed a slot would shift every valid structure's number.
        structures.push(("minecraft:aaa_bad_json".into(), b"{not json".to_vec()));
        structures.push((
            "minecraft:aaa_bad_step".into(),
            br#"{"type":"minecraft:buried_treasure"}"#.to_vec(),
        ));
        structures.push((
            "minecraft:aaa_bad_template".into(),
            br#"{"type":"minecraft:nether_fossil","step":"underground_structures"}"#.to_vec(),
        ));
        let sets = vanilla("structure_set");
        let d = load_defs_from_files(&structures, &sets)
            .expect("the pipeline must survive malformed structures");
        assert_eq!(d.structures.len(), 34, "exactly the three injected entries drop");
        assert_eq!(d.sets.len(), 20);
        assert_eq!(
            digest(&d),
            VANILLA_FP,
            "every survivor keeps its exact slot, template and set"
        );
        for bad in ["aaa_bad_json", "aaa_bad_step", "aaa_bad_template"] {
            assert!(!d.structures.contains_key(&format!("minecraft:{bad}")));
        }
        // The valid igloo still carries its template and its surface slot.
        let igloo = &d.structures["minecraft:igloo"];
        assert_eq!(igloo.step, 4);
        assert_eq!(igloo.slot, 3);
        assert!(igloo.template.is_some());
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn malformed_structure_set_entries_are_skipped() {
        let structures = vanilla("structure");
        let mut sets = vanilla("structure_set");
        // These sort before the vanilla sets, so a bad set must not shift `by_id`.
        sets.push(("minecraft:aaa_bad_json".into(), b"{not json".to_vec()));
        sets.push((
            "minecraft:aaa_bad_placement".into(),
            br#"{"placement":{"type":"minecraft:no_such_placement"}}"#.to_vec(),
        ));
        sets.push((
            "minecraft:aaa_bad_structures".into(),
            br#"{"placement":{"type":"minecraft:random_spread","spacing":32}}"#.to_vec(),
        ));
        sets.push((
            "minecraft:aaa_empty_structures".into(),
            br#"{"placement":{"type":"minecraft:random_spread","spacing":32},"structures":[]}"#
                .to_vec(),
        ));
        let d = load_defs_from_files(&structures, &sets)
            .expect("the pipeline must survive malformed sets");
        assert_eq!(d.sets.len(), 20, "exactly the four injected sets drop");
        assert_eq!(d.structures.len(), 34);
        assert_eq!(
            digest(&d),
            VANILLA_FP,
            "the surviving sets keep their ids and indices"
        );
        for bad in [
            "aaa_bad_json",
            "aaa_bad_placement",
            "aaa_bad_structures",
            "aaa_empty_structures",
        ] {
            assert!(!d.by_id.contains_key(&format!("minecraft:{bad}")));
        }
        // The pillager exclusion zone and the stronghold rings still resolve.
        let pillager = &d.sets[*d.by_id.get("minecraft:pillager_outposts").expect("pillager")];
        assert_eq!(
            pillager
                .placement
                .base()
                .exclusion
                .as_ref()
                .map(|(other, count)| (other.as_str(), *count)),
            Some(("minecraft:villages", 10))
        );
        let strongholds = &d.sets[*d.by_id.get("minecraft:strongholds").expect("strongholds")];
        assert!(matches!(
            &strongholds.placement,
            PlacementDef::Rings { distance: 32, spread: 3, count: 128, .. }
        ));
    }

    /// The placement codec's bounds are `RegistryDataLoader`'s: a value outside one fails
    /// the whole structure_set, so the port drops the set instead of loading a set whose
    /// admission can never match the native answer.
    ///
    /// `eko.a` gives `frequency` `Codec.floatRange(0, 1)` and `ExclusionZone` an
    /// `intRange(1, 16)` `chunk_count`; `ekm.b`/`ekl.b` give `spacing`/`separation`
    /// `intRange(0, 4096)`, `distance`/`spread` `0..=1023` and `count` `1..=4095`.
    #[test]
    fn placement_codec_range_violations_drop_the_set() {
        let entry = r#""structures":[{"structure":"zzzmod:tower","weight":1}]"#;
        let spread = |extra: &str| {
            format!(
                r#"{{"placement":{{"type":"minecraft:random_spread","spacing":32,"separation":8,"salt":1{extra}}},{entry}}}"#
            )
        };
        let cases: [(&str, String); 7] = [
            ("zzzmod:ok", spread("")),
            ("zzzmod:frequency", spread(r#","frequency":1.5"#)),
            (
                "zzzmod:chunk_count",
                spread(r#","exclusion_zone":{"other_set":"zzzmod:ok","chunk_count":17}"#),
            ),
            (
                "zzzmod:no_separation",
                format!(
                    r#"{{"placement":{{"type":"minecraft:random_spread","spacing":32,"salt":1}},{entry}}}"#
                ),
            ),
            (
                "zzzmod:no_salt",
                format!(
                    r#"{{"placement":{{"type":"minecraft:random_spread","spacing":32,"separation":8}},{entry}}}"#
                ),
            ),
            (
                "zzzmod:spacing_not_larger",
                format!(
                    r#"{{"placement":{{"type":"minecraft:random_spread","spacing":8,"separation":8,"salt":1}},{entry}}}"#
                ),
            ),
            (
                "zzzmod:rings_count",
                format!(
                    r#"{{"placement":{{"type":"minecraft:concentric_rings","distance":32,"spread":3,"count":0,"salt":0,"preferred_biomes":"minecraft:plains"}},{entry}}}"#
                ),
            ),
        ];
        let structures: Vec<(String, Vec<u8>)> =
            vec![("zzzmod:tower".to_owned(), SYNTHETIC_STRUCTURE.as_bytes().to_vec())];
        let sets: Vec<(String, Vec<u8>)> = cases
            .iter()
            .map(|(id, json)| ((*id).to_owned(), json.as_bytes().to_vec()))
            .collect();
        let d = load_defs_from_files(&structures, &sets)
            .expect("the pipeline must survive a set that violates the codec");
        assert_eq!(d.sets.len(), 1, "only the well-formed set loads");
        assert_eq!(d.set_meta.len(), 1);
        // The survivor is the unrestricted one, so its base record is the codec default.
        let base = d.sets[0].placement.base();
        assert!(
            (base.frequency - 1.0).abs() < 1e-6,
            "an absent `frequency` is the codec default 1.0, got {}",
            base.frequency
        );
        assert!(base.exclusion.is_none());
    }

    /// `ExclusionZone.other_set` is a registry key resolved at load. A set naming a set
    /// the registry does not hold never loads — and dropping it orphans its own
    /// referrers, which is why the loader resolves to a fixpoint rather than once.
    #[test]
    fn an_unresolvable_exclusion_other_set_drops_the_set_and_its_referrers() {
        let entry = r#""structures":[{"structure":"zzzmod:tower","weight":1}]"#;
        let zone = |other: &str| {
            format!(
                r#"{{"placement":{{"type":"minecraft:random_spread","spacing":24,"separation":4,"salt":7,"exclusion_zone":{{"other_set":"{other}","chunk_count":4}}}},{entry}}}"#
            )
        };
        let structures: Vec<(String, Vec<u8>)> =
            vec![("zzzmod:tower".to_owned(), SYNTHETIC_STRUCTURE.as_bytes().to_vec())];
        let sets: Vec<(String, Vec<u8>)> = vec![
            (
                "zzzmod:keep".to_owned(),
                format!(
                    r#"{{"placement":{{"type":"minecraft:random_spread","spacing":24,"separation":4,"salt":7}},{entry}}}"#
                )
                .into_bytes(),
            ),
            ("zzzmod:orphan".to_owned(), zone("zzzmod:missing").into_bytes()),
            (
                "zzzmod:downstream".to_owned(),
                zone("zzzmod:orphan").into_bytes(),
            ),
        ];
        let d = load_defs_from_files(&structures, &sets).expect("the loader survives");
        // `zzzmod:orphan` names a set nothing provides; `zzzmod:downstream` then names a
        // set the loader dropped. Both are gone, the independent set is not.
        assert_eq!(d.sets.len(), 1);
        assert_eq!(d.set_meta.len(), 1);
        assert!(d.sets[0].placement.base().exclusion.is_none());
    }
}

/// `Structure.spawn_overrides` — the `getMobsAt` data path, from the pinned datapack.
///
/// Every assertion here is a fact read out of `worldgen/structure/*.json`: the port
/// carries no structure→category→spawns table anywhere, so these tests are the only
/// place the vanilla numbers appear, and they fail against any build that does not
/// parse the field at all (the pre-fix `StructureDef` had nowhere to put it).
#[cfg(all(test, megu_vanilla_data))]
mod spawn_override_tests {
    use super::pipeline_test_support::synthetic_defs;
    use super::*;

    fn spawner(kind: &str, weight: i32, min_count: i32, max_count: i32) -> SpawnerData {
        SpawnerData {
            kind: kind.to_owned(),
            min_count,
            max_count,
            weight,
        }
    }

    fn override_of<'a>(d: &'a Defs, id: &str, category: &str) -> &'a SpawnOverride {
        d.structures
            .get(id)
            .unwrap_or_else(|| panic!("{id} loads"))
            .spawn_overrides
            .get(category)
            .unwrap_or_else(|| panic!("{id} declares a `{category}` spawn_override"))
    }

    /// The 8 `MobCategory` keys `trial_chambers` and `ancient_city` suppress. Reading
    /// them out of the structure JSON is what makes the suppression data-driven.
    #[test]
    fn trial_chambers_and_ancient_city_suppress_every_category() {
        let d = load_defs_inner().expect("structure definitions load");
        for (id, bounding_box) in [
            ("minecraft:trial_chambers", OverrideBoundingBox::Piece),
            ("minecraft:ancient_city", OverrideBoundingBox::Full),
        ] {
            let overrides = &d.structures[id].spawn_overrides;
            assert_eq!(overrides.len(), 8, "{id} declares all eight categories");
            for (category, over) in overrides {
                assert_eq!(over.bounding_box, bounding_box, "{id}/{category}");
                assert!(
                    over.spawns.is_empty(),
                    "{id}/{category} must suppress the category, got {:?}",
                    over.spawns
                );
            }
        }
    }

    #[test]
    fn monument_swamp_hut_and_outpost_overrides_match_the_datapack() {
        let d = load_defs_inner().expect("structure definitions load");
        // Ocean monument (`monument.json`): guardians inside the whole start box.
        let monument = override_of(&d, "minecraft:monument", "monster");
        assert_eq!(monument.bounding_box, OverrideBoundingBox::Full);
        assert_eq!(monument.spawns, vec![spawner("minecraft:guardian", 1, 2, 4)]);
        // ... and no axolotls/underground water creatures at all.
        for category in ["axolotls", "underground_water_creature"] {
            assert!(override_of(&d, "minecraft:monument", category)
                .spawns
                .is_empty());
        }
        // Swamp hut: witch + black cat, both piece-bounded.
        let witch = override_of(&d, "minecraft:swamp_hut", "monster");
        assert_eq!(witch.bounding_box, OverrideBoundingBox::Piece);
        assert_eq!(witch.spawns, vec![spawner("minecraft:witch", 1, 1, 1)]);
        let cat = override_of(&d, "minecraft:swamp_hut", "creature");
        assert_eq!(cat.bounding_box, OverrideBoundingBox::Piece);
        assert_eq!(cat.spawns, vec![spawner("minecraft:cat", 1, 1, 1)]);
        // Pillager outpost: pillagers and nothing else.
        let outpost = override_of(&d, "minecraft:pillager_outpost", "monster");
        assert_eq!(outpost.bounding_box, OverrideBoundingBox::Full);
        assert_eq!(outpost.spawns, vec![spawner("minecraft:pillager", 1, 1, 1)]);
    }

    /// `NetherFortressStructure.FORTRESS_ENEMIES` exists once, in `fortress.json`. The
    /// port used to carry a second copy in `nether_spawn_rules.rs`; this test fails if
    /// one is added back (the list would no longer be this exact slice).
    #[test]
    fn fortress_monster_override_is_the_datapack_list() {
        let d = load_defs_inner().expect("structure definitions load");
        let fortress = override_of(&d, "minecraft:fortress", "monster");
        assert_eq!(fortress.bounding_box, OverrideBoundingBox::Piece);
        assert_eq!(
            fortress.spawns,
            vec![
                spawner("minecraft:blaze", 10, 2, 3),
                spawner("minecraft:zombified_piglin", 5, 4, 4),
                spawner("minecraft:wither_skeleton", 8, 5, 5),
                spawner("minecraft:skeleton", 2, 5, 5),
                spawner("minecraft:magma_cube", 3, 4, 4),
            ]
        );
        // The loaded id → slice accessor answers the same object, which is what
        // `nether_spawn_rules` reads instead of keeping a copy.
        assert_eq!(
            structure_spawn_override("minecraft:fortress", "monster"),
            Some(fortress.spawns.as_slice())
        );
    }

    /// Only the structures that declare an override join the per-chunk index, and every
    /// category they declare is registered once.
    #[test]
    fn the_override_index_covers_exactly_the_declaring_structures() {
        let d = load_defs_inner().expect("structure definitions load");
        assert_eq!(
            d.spawn_override_categories,
            HashSet::from([
                "ambient".to_owned(),
                "axolotls".to_owned(),
                "creature".to_owned(),
                "misc".to_owned(),
                "monster".to_owned(),
                "underground_water_creature".to_owned(),
                "water_ambient".to_owned(),
                "water_creature".to_owned(),
            ])
        );
        let declaring: Vec<&str> = d
            .structures
            .iter()
            .filter(|(_, def)| !def.spawn_overrides.is_empty())
            .map(|(id, _)| id.as_str())
            .collect();
        assert_eq!(declaring.len(), 6, "{declaring:?}");
        // The sets that can place one of them are the ones the position query scans.
        for set in [
            "minecraft:trial_chambers",
            "minecraft:ancient_cities",
            "minecraft:ocean_monuments",
            "minecraft:pillager_outposts",
            "minecraft:nether_complexes",
            "minecraft:swamp_huts",
        ] {
            let index = d.by_id.get(set).copied().unwrap_or_else(|| panic!("{set} loads"));
            assert!(
                d.override_sets.contains(&index),
                "{set} can place a structure with a spawn override"
            );
        }
        // A set with no override-carrying member is not scanned.
        for set in ["minecraft:mineshafts", "minecraft:villages"] {
            let index = d.by_id[set];
            assert!(!d.override_sets.contains(&index), "{set} must not be scanned");
        }
    }

    /// A start built by hand, so the box test is exercised against the real parsed
    /// overrides without needing a generator: `bounding_box` decides which box counts.
    fn fabricated(id: &str, bbox: BB, piece: BB) -> Start {
        Start {
            structure: id.to_owned(),
            key: (0, 0),
            bbox,
            stub: (0, 0, 0),
            pieces: StartPieces::BuriedTreasure(mineshaft::BuriedTreasurePiece { bounds: piece }),
        }
    }

    #[test]
    fn piece_overrides_test_piece_boxes_and_full_overrides_test_the_start_box() {
        let d = load_defs_inner().expect("structure definitions load");
        let (bbox, piece) = ([0, 64, 0, 48, 80, 48], [0, 64, 0, 8, 70, 8]);
        // `trial_chambers` is piece-bounded: inside a piece suppresses, a gap between
        // pieces inside the same start does not.
        let trial = fabricated("minecraft:trial_chambers", bbox, piece);
        let index = vec![spawn_override_entry(&d, &trial).expect("trial_chambers has overrides")];
        assert_eq!(
            spawn_override_from_index(&d, &index, (2, 66, 2), "monster"),
            Some(&[][..]),
            "a trial chamber piece suppresses monster spawns"
        );
        assert_eq!(
            spawn_override_from_index(&d, &index, (40, 66, 40), "monster"),
            None,
            "a position outside every piece keeps the biome table"
        );
        // The same geometry on `ancient_city` (full box) suppresses everywhere inside.
        let city = fabricated("minecraft:ancient_city", bbox, piece);
        let index = vec![spawn_override_entry(&d, &city).expect("ancient_city has overrides")];
        assert_eq!(
            spawn_override_from_index(&d, &index, (40, 66, 40), "monster"),
            Some(&[][..]),
            "an ancient city suppresses monster spawns across its whole box"
        );
        assert_eq!(
            spawn_override_from_index(&d, &index, (40, 200, 40), "monster"),
            None,
            "above the city is not covered"
        );
        // Monument: the guardian list replaces the biome table inside the box.
        let monument = fabricated("minecraft:monument", bbox, piece);
        let index = vec![spawn_override_entry(&d, &monument).expect("monument has overrides")];
        assert_eq!(
            spawn_override_from_index(&d, &index, (24, 66, 24), "monster"),
            Some(&[spawner("minecraft:guardian", 1, 2, 4)][..])
        );
        // A category the structure does not override falls through to the biome.
        assert_eq!(
            spawn_override_from_index(&d, &index, (24, 66, 24), "creature"),
            None
        );
        // A structure that declares nothing never even enters the index.
        let mineshaft = fabricated("minecraft:mineshaft", bbox, piece);
        assert!(spawn_override_entry(&d, &mineshaft).is_none());
    }

    /// Registry order breaks a tie, the order `getAllStructuresAt` builds its map in.
    #[test]
    fn two_overrides_at_one_position_resolve_in_registry_order() {
        let d = load_defs_inner().expect("structure definitions load");
        let bbox = [0, 64, 0, 16, 80, 16];
        let first = spawn_override_entry(
            &d,
            &fabricated("minecraft:ancient_city", bbox, bbox),
        )
        .expect("ancient_city has overrides");
        let second =
            spawn_override_entry(&d, &fabricated("minecraft:monument", bbox, bbox))
                .expect("monument has overrides");
        assert_ne!(first.idx, second.idx);
        let mut index = vec![first.clone(), second.clone()];
        index.sort_by_key(|entry| entry.idx);
        let answer = spawn_override_from_index(&d, &index, (4, 70, 4), "monster").expect("answer");
        let lower = if first.idx < second.idx { &first } else { &second };
        let id = &d.struct_ids[lower.idx];
        assert_eq!(
            answer,
            d.structures[id].spawn_overrides["monster"].spawns.as_slice(),
            "the lower registry index wins, and it is {id}"
        );
    }

    /// The whole point of parsing the field: a structure the port has never heard of
    /// carries its override through the same one path.
    #[test]
    fn a_modded_structure_override_needs_no_named_structure() {
        const CRYPT: &str = r#"{"type":"minecraft:buried_treasure","step":"surface_structures",
            "biomes":["minecraft:plains"],
            "spawn_overrides":{"monster":{"bounding_box":"piece","spawns":[
                {"type":"zzzmod:wraith","weight":3,"minCount":1,"maxCount":2}]}}}"#;
        let d = synthetic_defs(&[("zzzmod:crypt", CRYPT)], &[]);
        let def = d.structures.get("zzzmod:crypt").expect("the entry loads");
        let over = &def.spawn_overrides["monster"];
        assert_eq!(over.bounding_box, OverrideBoundingBox::Piece);
        assert_eq!(over.spawns, vec![spawner("zzzmod:wraith", 3, 1, 2)]);
        // The query itself never names a structure: the id comes from the start.
        let start = fabricated("zzzmod:crypt", [0, 64, 0, 16, 80, 16], [0, 64, 0, 4, 70, 4]);
        let index = vec![spawn_override_entry(&d, &start).expect("the crypt has an override")];
        assert_eq!(
            spawn_override_from_index(&d, &index, (1, 66, 1), "monster"),
            Some(&[spawner("zzzmod:wraith", 3, 1, 2)][..])
        );
        // ... and an empty list suppresses exactly like the vanilla cities do.
        const CRYPT_SILENT: &str = r#"{"type":"minecraft:buried_treasure","step":"surface_structures",
            "spawn_overrides":{"monster":{"bounding_box":"full","spawns":[]}}}"#;
        let d = synthetic_defs(&[("zzzmod:crypt", CRYPT_SILENT)], &[]);
        let start = fabricated("zzzmod:crypt", [0, 64, 0, 16, 80, 16], [0, 64, 0, 4, 70, 4]);
        let index = vec![spawn_override_entry(&d, &start).expect("the crypt has an override")];
        assert_eq!(
            spawn_override_from_index(&d, &index, (12, 78, 12), "monster"),
            Some(&[][..])
        );
    }

    /// The production read path end to end — chunk index, admitted-chunk window and
    /// piece box test — on a real fortress start in the pinned seed.
    #[test]
    fn a_real_fortress_start_answers_get_mobs_at_by_piece() {
        // Touches process-global generator/registry state; serialized on the world guard.
        let _guard = crate::world_guard();
        reset_cache();
        let mut nether = Gen::load_preset(4242, crate::name_to_state, worldgen::NoisePreset::Nether)
            .expect("nether gen");
        // Seed 4242 chunk (-25,6) holds a `minecraft:fortress` start (the same fixture
        // `pipeline_tests` uses for fortress decoration).
        let starts = starts_cached(&mut nether, -25, 6);
        let start = starts
            .iter()
            .find(|s| s.structure == "minecraft:fortress")
            .expect("fortress start");
        let piece = start_piece_boxes(start)
            .into_iter()
            .next()
            .expect("a fortress piece");
        let inside = (piece[0], piece[1], piece[2]);
        let expected = structure_spawn_override("minecraft:fortress", "monster")
            .expect("fortress.json declares the monster override");
        assert_eq!(
            structure_spawn_override_at(&mut nether, inside, "monster"),
            Some(expected),
            "inside a fortress piece the override replaces the biome table"
        );
        // The override is `bounding_box: piece`, so 40 blocks below the piece — still
        // inside the start's own box — is not covered.
        let below = (piece[0], piece[1] - 40, piece[2]);
        assert_eq!(
            structure_spawn_override_at(&mut nether, below, "monster"),
            None,
            "only the piece boxes are covered, not the whole start box"
        );
        // A category no loaded structure declares costs no chunk scan at all.
        assert_eq!(
            structure_spawn_override_at(&mut nether, inside, "zzznotacategory"),
            None
        );
    }

    fn vanilla(kind: &str) -> Vec<(String, Vec<u8>)> {
        let mut files: Vec<_> = Gen::dp_files(kind).into_iter().collect();
        files.sort_by_key(|a| registry_sort_key(&a.0));
        files
    }

    /// A `spawn_overrides` the codec cannot read costs that structure, never the
    /// registry: `RegistryDataLoader` reports the resource and keeps the rest.
    #[test]
    fn a_malformed_spawn_override_drops_only_that_structure() {
        let mut structures = vanilla("structure");
        structures.push((
            "minecraft:aaa_bad_override".into(),
            br#"{"type":"minecraft:buried_treasure","step":"surface_structures",
                 "spawn_overrides":{"monster":{"bounding_box":"sideways","spawns":[]}}}"#
                .to_vec(),
        ));
        let d = load_defs_from_files(&structures, &vanilla("structure_set"))
            .expect("the pipeline must survive a bad override");
        assert_eq!(d.structures.len(), 34, "exactly the injected entry drops");
        assert!(!d.structures.contains_key("minecraft:aaa_bad_override"));
        // Every survivor keeps its exact registry slot and its override.
        let igloo = &d.structures["minecraft:igloo"];
        assert_eq!((igloo.step, igloo.slot), (4, 3));
        assert_eq!(d.structures["minecraft:fortress"].spawn_overrides.len(), 1);
    }
}

#[cfg(test)]
mod cold_starts_rank_tests {
    use super::rank_cold_starts_by_overlap;

    /// The overlap count the ranking files, spelled out per coordinate.
    fn overlap(keys: &[(i32, i32)], at: (i32, i32)) -> usize {
        keys.iter()
            .filter(|&&(kx, kz)| (kx - at.0).abs() <= 8 && (kz - at.1).abs() <= 8)
            .count()
    }

    /// The one-pass ranking must produce the order the comparator form produced: descending
    /// overlap, ties broken by `(x, z)` ascending. This is the order
    /// `prefetch_terrain_with_cols` claims its deferred chunks in, so a difference here is a
    /// different schedule; the count itself is what decides which slow start runs first.
    #[test]
    fn ranking_matches_the_comparator_form_it_replaced() {
        let keys: Vec<(i32, i32)> = (0..6).flat_map(|x| (0..6).map(move |z| (x, z))).collect();
        let mut base: Vec<(i32, i32)> = (-10..15).flat_map(|x| (-10..15).map(move |z| (x, z))).collect();
        base.sort_unstable();
        base.dedup();

        // The form this replaced: two O(|keys|) scans per comparison.
        let mut reference = base.clone();
        reference.sort_unstable_by(|&(ax, az), &(bx, bz)| {
            let ca = keys
                .iter()
                .filter(|&&(kx, kz)| (kx - ax).abs() <= 8 && (kz - az).abs() <= 8)
                .count();
            let cb = keys
                .iter()
                .filter(|&&(kx, kz)| (kx - bx).abs() <= 8 && (kz - bz).abs() <= 8)
                .count();
            cb.cmp(&ca).then_with(|| (ax, az).cmp(&(bx, bz)))
        });

        let mut got = base.clone();
        rank_cold_starts_by_overlap(&mut got, &keys);
        assert_eq!(
            got, reference,
            "the ranked order must match the comparator form"
        );

        // Negative control: the fixture is not already in the ranked order, so the comparison
        // above pins the ranking and not a sorted input.
        let mut by_coord = base.clone();
        by_coord.sort_unstable();
        assert_ne!(
            reference, by_coord,
            "the fixture must carry more than one overlap class, or ranking pins nothing"
        );
        assert_eq!(
            overlap(&keys, reference[0]),
            reference
                .iter()
                .map(|&c| overlap(&keys, c))
                .max()
                .expect("non-empty"),
            "the first coordinate must be a maximum-overlap one"
        );
        assert!(
            overlap(&keys, reference[0]) > overlap(&keys, *reference.last().expect("non-empty")),
            "the last coordinate must be a minimum-overlap one"
        );
        // Ties are broken by `(x, z)` ascending, so the list is ascending inside each class.
        for pair in reference.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let (oa, ob) = (overlap(&keys, a), overlap(&keys, b));
            assert!(oa >= ob, "overlap must not increase down the list");
            if oa == ob {
                assert!(a < b, "equal-overlap coordinates must stay ascending");
            }
        }
    }

    /// Degenerate inputs: one coordinate, no coordinates, and a key set that is empty (every
    /// overlap count is 0, so the ascending tie-break is the whole order).
    #[test]
    fn degenerate_inputs_keep_the_ascending_tie_break() {
        let mut one = vec![(7, -3)];
        rank_cold_starts_by_overlap(&mut one, &[(0, 0), (1, 1)]);
        assert_eq!(one, vec![(7, -3)]);

        let mut none: Vec<(i32, i32)> = Vec::new();
        rank_cold_starts_by_overlap(&mut none, &[(0, 0)]);
        assert!(none.is_empty());

        let mut coords = vec![(3, -4), (-2, 0), (0, 1)];
        rank_cold_starts_by_overlap(&mut coords, &[]);
        assert_eq!(
            coords,
            vec![(-2, 0), (0, 1), (3, -4)],
            "no keys means no overlap, so the ascending tie-break alone decides the order"
        );
    }

    /// Cold adapting starts warmed via `starts_cached` (at `beard_depth == 0`, as
    /// `ColdStartsWorker::warm` does in `carve_batch`) must produce the exact same
    /// `Beardifier` rigids and junctions as building under `with_beard_scope`
    /// (`resolve_beard` / `warm_adapting_start`). Regression guard for the M54
    /// savanna-village corruption at `MEGU_GEN_JOBS >= 5`.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn adapting_starts_cached_enforces_beard_scope_at_depth_zero() {
        use crate::worldgen::{Gen, NoisePreset};
        let _guard = crate::world_guard();
        crate::test_support::require_vanilla_data();
        let _beard_guard =
            crate::worldgen::beard_resolver_test_guard::BeardResolverGuard::install(
                super::beard_resolver,
            );

        let round_a = crate::feature::starts_round_begin();
        let mut g_cold = Gen::load_preset(0, crate::name_to_state, NoisePreset::Overworld)
            .expect("overworld gen");
        g_cold.starts_round = Some(round_a);
        // Cold `starts_cached` at `beard_depth == 0` on savanna village (38, 45).
        let _ = super::starts_cached(&mut g_cold, 38, 45);
        let beard_a = super::beard_chunk_data(&mut g_cold, 39, 45);
        crate::feature::starts_round_end(round_a);

        let round_b = crate::feature::starts_round_begin();
        let mut g_scoped = Gen::load_preset(0, crate::name_to_state, NoisePreset::Overworld)
            .expect("overworld gen");
        g_scoped.starts_round = Some(round_b);
        super::warm_adapting_start(&mut g_scoped, 38, 45);
        let beard_b = super::beard_chunk_data(&mut g_scoped, 39, 45);
        crate::feature::starts_round_end(round_b);

        assert!(!beard_a.rigids.is_empty());
        assert_eq!(beard_a.rigids.len(), beard_b.rigids.len());
        assert_eq!(beard_a.junctions.len(), beard_b.junctions.len());
    }
}
