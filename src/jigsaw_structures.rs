// Vanilla 1.21.1 `JigsawStructure` / `JigsawPlacement` pool expansion and
// `PoolElementStructurePiece` placement kernel, matched against the native
// 1.21.1 server oracle across all 10 `minecraft:jigsaw` structures.

use crate::nbt::Tag;
use crate::structure_template::{BlockInfo, Template};
use crate::structure_transform::{block as transform_block, bounds as transform_bounds, Mirror, Rotation};

fn transform_state(state: u32, mirror: Mirror, rotation: Rotation) -> Option<u32> {
    crate::structure_transform::state_with(
        state,
        mirror,
        rotation,
        |s| crate::block_registry::breg()?.properties_of(s),
        |s, key, value| {
            crate::block_registry::breg().map_or(s, |reg| reg.with_prop(s, key, value))
        },
    )
}
use std::collections::{BTreeMap, VecDeque};
#[cfg(all(test, megu_vanilla_data))]
use std::path::Path;

type Pos = (i32, i32, i32);
type BBox = [i32; 6]; // [min_x, min_y, min_z, max_x, max_y, max_z], inclusive

#[cfg(all(test, megu_vanilla_data))]
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A `vertical_anchor` kept unresolved until sample time: vanilla evaluates
/// `above_bottom`/`below_top` against the *target dimension's* build height
/// (`WorldGenerationContext`), not when the structure file is parsed, so a
/// Nether or custom dimension must not inherit the Overworld's -64/320 window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VerticalAnchor {
    Absolute(i32),
    AboveBottom(i32),
    BelowTop(i32),
}

impl VerticalAnchor {
    fn resolve(self, min_y: i32, max_y_excl: i32) -> i32 {
        match self {
            Self::Absolute(y) => y,
            Self::AboveBottom(offset) => min_y + offset,
            Self::BelowTop(offset) => max_y_excl - 1 - offset,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum HeightProvider {
    Constant(VerticalAnchor),
    Uniform {
        min: VerticalAnchor,
        max: VerticalAnchor,
    },
}

impl HeightProvider {
    fn parse_vertical_anchor(v: &J) -> Result<VerticalAnchor, String> {
        let obj = j_obj(v).ok_or("vertical anchor must be object")?;
        if let Some(val) = obj.get("absolute") {
            let n = j_num(val).ok_or("absolute anchor must be number")?;
            return Ok(VerticalAnchor::Absolute(n as i32));
        }
        if let Some(val) = obj.get("above_bottom") {
            let n = j_num(val).ok_or("above_bottom anchor must be number")?;
            return Ok(VerticalAnchor::AboveBottom(n as i32));
        }
        if let Some(val) = obj.get("below_top") {
            let n = j_num(val).ok_or("below_top anchor must be number")?;
            return Ok(VerticalAnchor::BelowTop(n as i32));
        }
        Err("unsupported vertical anchor".into())
    }

    fn parse(v: &J) -> Result<Self, String> {
        let obj = j_obj(v).ok_or("start_height must be object")?;
        if let Some(ty) = obj.get("type").map(J::str) {
            match ty {
                "minecraft:constant" | "constant" => {
                    let val = obj.get("value").ok_or("missing constant start_height.value")?;
                    Ok(Self::Constant(Self::parse_vertical_anchor(val)?))
                }
                "minecraft:uniform" | "uniform" => {
                    let min = Self::parse_vertical_anchor(
                        obj.get("min_inclusive").ok_or("missing uniform min_inclusive")?,
                    )?;
                    let max = Self::parse_vertical_anchor(
                        obj.get("max_inclusive").ok_or("missing uniform max_inclusive")?,
                    )?;
                    Ok(Self::Uniform { min, max })
                }
                other => Err(format!("unsupported height_provider type: {other}")),
            }
        } else {
            Ok(Self::Constant(Self::parse_vertical_anchor(v)?))
        }
    }

    /// Sample against the placing dimension's `[min_y, max_y_excl)` window —
    /// the same bounds `generate_pieces_with_hm` clamps pieces to.
    fn sample(&self, min_y: i32, max_y_excl: i32, rng: &mut Lcg) -> i32 {
        match *self {
            Self::Constant(anchor) => anchor.resolve(min_y, max_y_excl),
            Self::Uniform { min, max } => {
                let (min, max) = (
                    min.resolve(min_y, max_y_excl),
                    max.resolve(min_y, max_y_excl),
                );
                // `UniformHeight.sample` (1.21.1 `eia.a` 23-70): a strictly empty
                // range logs `Empty height range` once and returns the minimum
                // without a draw; an *equal* range still goes through
                // `Mth.randomBetweenInclusive` -> `nextInt(1)`, which consumes one
                // `next(31)`. Folding the equal case into the empty one (as
                // `min >= max` did) dropped that draw, shifting every later draw of
                // the piece layout by one.
                if min > max {
                    if jigsaw_trace() {
                        eprintln!(
                            "SPIPE start_height empty range min={min} max={max} (vanilla warns once and returns the minimum without a draw)"
                        );
                    }
                    min
                } else {
                    min + rng.next_bound(max - min + 1)
                }
            }
        }
    }
}

fn j_num(j: &J) -> Option<f64> {
    match j {
        J::Num(n) => Some(*n),
        _ => None,
    }
}

fn j_bool(j: &J) -> Option<bool> {
    match j {
        J::Num(n) => Some(*n != 0.0),
        _ => None,
    }
}

fn j_obj(j: &J) -> Option<&J> {
    match j {
        J::Obj(_) => Some(j),
        _ => None,
    }
}

// ---------- Datapack schemas & strict parsers ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LiquidSettings {
    IgnoreWaterlogging = 0,
    ApplyWaterlogging = 1,
}

impl LiquidSettings {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "ignore_waterlogging" => Ok(Self::IgnoreWaterlogging),
            "apply_waterlogging" => Ok(Self::ApplyWaterlogging),
            other => Err(format!("unknown liquid_settings: {other}")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Projection {
    Rigid,
    TerrainMatching,
}

impl Projection {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "rigid" => Ok(Self::Rigid),
            "terrain_matching" => Ok(Self::TerrainMatching),
            other => Err(format!("unknown projection: {other}")),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum PoolAliasBinding {
    Direct {
        alias: String,
        target: String,
    },
    Random {
        alias: String,
        targets: Vec<(i32, String)>,
    },
    RandomGroup {
        groups: Vec<(i32, Vec<PoolAliasBinding>)>,
    },
}

impl PoolAliasBinding {
    fn parse(v: &J) -> Result<Self, String> {
        let ty = v.get("type").map(J::str).ok_or("missing pool alias type")?;
        match ty {
            "minecraft:direct" => {
                let alias = ns_name(v.get("alias").and_then(|j| match j {
                    J::Str(s) => Some(s.as_str()),
                    _ => None,
                }).ok_or("direct alias missing alias")?);
                let target = ns_name(v.get("target").and_then(|j| match j {
                    J::Str(s) => Some(s.as_str()),
                    _ => None,
                }).ok_or("direct alias missing target")?);
                Ok(Self::Direct { alias, target })
            }
            "minecraft:random" => {
                let alias = ns_name(v.get("alias").and_then(|j| match j {
                    J::Str(s) => Some(s.as_str()),
                    _ => None,
                }).ok_or("random alias missing alias")?);
                let arr = v
                    .get("targets")
                    .and_then(J::as_arr)
                    .ok_or("random alias missing targets")?;
                let mut targets = Vec::with_capacity(arr.len());
                for entry in arr {
                    let weight = entry
                        .get("weight")
                        .and_then(j_num)
                        .ok_or("random alias entry missing weight")? as i32;
                    let data = entry
                        .get("data")
                        .and_then(|j| match j {
                            J::Str(s) => Some(ns_name(s)),
                            _ => None,
                        })
                        .ok_or("random alias entry missing data")?;
                    targets.push((weight, data));
                }
                Ok(Self::Random { alias, targets })
            }
            "minecraft:random_group" => {
                let arr = v
                    .get("groups")
                    .and_then(J::as_arr)
                    .ok_or("random_group missing groups")?;
                let mut groups = Vec::with_capacity(arr.len());
                for entry in arr {
                    let weight = entry
                        .get("weight")
                        .and_then(j_num)
                        .ok_or("random_group entry missing weight")? as i32;
                    let data_arr = entry
                        .get("data")
                        .and_then(J::as_arr)
                        .ok_or("random_group entry missing data")?;
                    let mut bindings = Vec::with_capacity(data_arr.len());
                    for b in data_arr {
                        bindings.push(Self::parse(b)?);
                    }
                    groups.push((weight, bindings));
                }
                Ok(Self::RandomGroup { groups })
            }
            other => Err(format!("unsupported pool alias type: {other}")),
        }
    }

    fn apply(&self, rng: &mut Lcg, out: &mut HashMap<String, String>) {
        match self {
            Self::Direct { alias, target } => {
                out.insert(alias.clone(), target.clone());
            }
            Self::Random { alias, targets } => {
                if let Some(chosen) = weighted_pick(targets, rng) {
                    out.insert(alias.clone(), chosen.clone());
                }
            }
            Self::RandomGroup { groups } => {
                if let Some(group) = weighted_pick(groups, rng) {
                    for binding in group {
                        binding.apply(rng, out);
                    }
                }
            }
        }
    }
}

fn weighted_pick<'a, T>(items: &'a [(i32, T)], rng: &mut Lcg) -> Option<&'a T> {
    let total: i32 = items.iter().map(|(w, _)| *w).sum();
    if total <= 0 {
        return None;
    }
    let mut roll = rng.next_bound(total);
    for (w, item) in items {
        roll -= *w;
        if roll < 0 {
            return Some(item);
        }
    }
    None
}

#[derive(Clone, Debug)]
pub(crate) struct JigsawStructure {
    pub(crate) start_pool: String,
    pub(crate) start_jigsaw_name: Option<String>,
    pub(crate) max_depth: i32,
    pub(crate) start_height: HeightProvider,
    pub(crate) project_start_to_heightmap: Option<HeightmapKind>,
    pub(crate) max_distance_from_center: i32,
    pub(crate) use_expansion_hack: bool,
    pub(crate) pool_aliases: Vec<PoolAliasBinding>,
    pub(crate) dimension_padding: (i32, i32), // (bottom, top)
    pub(crate) liquid_settings: LiquidSettings,
}

impl JigsawStructure {
    fn parse(_id: &str, v: &J) -> Result<Self, String> {
        let start_pool = ns_name(
            v.get("start_pool")
                .and_then(|j| match j {
                    J::Str(s) => Some(s.as_str()),
                    _ => None,
                })
                .ok_or("missing start_pool")?,
        );
        let start_jigsaw_name = match v.get("start_jigsaw_name") {
            None => None,
            Some(J::Str(s)) => Some(ns_name(s)),
            _ => return Err("start_jigsaw_name must be string".into()),
        };
        let max_depth = v
            .get("size")
            .and_then(j_num)
            .ok_or("missing size")? as i32;
        let start_height = HeightProvider::parse(
            v.get("start_height").ok_or("missing start_height")?,
        )?;
        let project_start_to_heightmap = match v.get("project_start_to_heightmap") {
            None => None,
            Some(J::Str(s)) => Some(
                HeightmapKind::parse(s)
                    .ok_or_else(|| format!("unknown heightmap: {s}"))?,
            ),
            _ => return Err("project_start_to_heightmap must be string".into()),
        };
        let max_distance_from_center = match v.get("max_distance_from_center") {
            Some(J::Num(n)) => *n as i32,
            Some(o @ J::Obj(_)) => o
                .get("horizontal")
                .and_then(j_num)
                .ok_or("missing max_distance_from_center.horizontal")? as i32,
            _ => return Err("missing max_distance_from_center".into()),
        };
        let use_expansion_hack = v
            .get("use_expansion_hack")
            .and_then(j_bool)
            .ok_or("missing use_expansion_hack")?;
        let pool_aliases = match v.get("pool_aliases") {
            None => Vec::new(),
            Some(J::Arr(arr)) => arr
                .iter()
                .map(PoolAliasBinding::parse)
                .collect::<Result<Vec<_>, _>>()?,
            _ => return Err("pool_aliases must be array".into()),
        };
        let dimension_padding = match v.get("dimension_padding") {
            None => (0, 0),
            Some(J::Num(n)) => (*n as i32, *n as i32),
            Some(o @ J::Obj(_)) => {
                let bottom = o.get("bottom").and_then(j_num).unwrap_or(0.0) as i32;
                let top = o.get("top").and_then(j_num).unwrap_or(0.0) as i32;
                (bottom, top)
            }
            _ => return Err("invalid dimension_padding".into()),
        };
        let liquid_settings = match v.get("liquid_settings") {
            None => LiquidSettings::ApplyWaterlogging,
            Some(J::Str(s)) => LiquidSettings::parse(s)?,
            _ => return Err("invalid liquid_settings".into()),
        };
        Ok(Self {
            start_pool,
            start_jigsaw_name,
            max_depth,
            start_height,
            project_start_to_heightmap,
            max_distance_from_center,
            use_expansion_hack,
            pool_aliases,
            dimension_padding,
            liquid_settings,
        })
    }
}

// ---------- Processor AST (strict parity with 1.21.1) ----------

fn state_from_json(value: &J, reg: &BReg) -> Result<u32, String> {
    let J::Str(name) = value.get("Name").ok_or("missing Name in block_state")? else {
        return Err("block_state Name must be string".into());
    };
    let mut properties = Vec::new();
    if let Some(props) = value.get("Properties") {
        let J::Obj(map) = props else {
            return Err("block_state Properties must be object".into());
        };
        for (k, v) in map {
            let J::Str(vs) = v else {
                return Err("block_state property value must be string".into());
            };
            properties.push((k.clone(), vs.clone()));
        }
    }
    reg.checked_state(name, &properties)
        .ok_or_else(|| format!("unknown block state: {name}"))
}

fn parse_tag_id(raw: &str, require_hash: bool) -> Result<String, String> {
    let s = if require_hash {
        raw.strip_prefix('#')
            .filter(|t| !t.is_empty())
            .ok_or_else(|| format!("expected #tag, got {raw}"))?
    } else {
        if raw.is_empty() || raw.starts_with('#') {
            return Err(format!("invalid tag id: {raw}"));
        }
        raw
    };
    Ok(ns_name(s))
}

#[derive(Clone, Debug)]
enum RuleTest {
    Always,
    Block(String),
    RandomBlock { name: String, probability: f32 },
    Tag(String),
    BlockState(u32),
    RandomBlockState { state: u32, probability: f32 },
}

impl RuleTest {
    fn parse(value: &J, reg: &BReg) -> Result<Self, String> {
        match value.get("predicate_type").map(J::str) {
            Some("minecraft:always_true") => Ok(Self::Always),
            Some("minecraft:block_match") => {
                let name = value.get("block").ok_or("missing rule block")?.str();
                let state = reg
                    .checked_state(name, &[])
                    .ok_or_else(|| format!("unknown rule block {name}"))?;
                Ok(Self::Block(reg.name_of(state).to_owned()))
            }
            Some("minecraft:random_block_match") => {
                let name = value.get("block").ok_or("missing rule block")?.str();
                let state = reg
                    .checked_state(name, &[])
                    .ok_or_else(|| format!("unknown rule block {name}"))?;
                let prob = value
                    .get("probability")
                    .and_then(j_num)
                    .ok_or("missing probability")? as f32;
                Ok(Self::RandomBlock {
                    name: reg.name_of(state).to_owned(),
                    probability: prob,
                })
            }
            Some("minecraft:tag_match") => {
                let J::Str(tag) = value.get("tag").ok_or("missing rule tag")? else {
                    return Err("tag_match tag must be string".into());
                };
                Ok(Self::Tag(parse_tag_id(tag, false)?))
            }
            Some("minecraft:blockstate_match") => {
                let bs = value.get("block_state").ok_or("missing block_state")?;
                Ok(Self::BlockState(state_from_json(bs, reg)?))
            }
            Some("minecraft:random_blockstate_match") => {
                let bs = value.get("block_state").ok_or("missing block_state")?;
                let prob = value
                    .get("probability")
                    .and_then(j_num)
                    .ok_or("missing probability")? as f32;
                Ok(Self::RandomBlockState {
                    state: state_from_json(bs, reg)?,
                    probability: prob,
                })
            }
            other => Err(format!("unsupported rule predicate_type: {other:?}")),
        }
    }

    fn matches(&self, state: u32, reg: &BReg) -> bool {
        match self {
            Self::Always => true,
            Self::Block(name) | Self::RandomBlock { name, .. } => reg.name_of(state) == name,
            Self::Tag(tag) => reg.in_tag(state, tag),
            Self::BlockState(target) | Self::RandomBlockState { state: target, .. } => {
                state == *target
            }
        }
    }

    fn roll(&self, rng: &mut Lcg) -> bool {
        match self {
            Self::RandomBlock { probability, .. }
            | Self::RandomBlockState { probability, .. } => rng.next_f32() < *probability,
            _ => true,
        }
    }
}

#[derive(Clone, Debug)]
enum PosRuleTest {
    Always,
    AxisAlignedLinearPos {
        min_chance: f32,
        max_chance: f32,
        min_dist: i32,
        max_dist: i32,
        axis: u8,
    },
    LinearPos {
        min_chance: f32,
        max_chance: f32,
        min_dist: i32,
        max_dist: i32,
    },
}

impl PosRuleTest {
    fn opt_f32(v: &J, k: &str, def: f32) -> Result<f32, String> {
        match v.get(k) {
            None => Ok(def),
            Some(J::Num(n)) => Ok(*n as f32),
            _ => Err(format!("invalid float for {k}")),
        }
    }
    fn opt_i32(v: &J, k: &str, def: i32) -> Result<i32, String> {
        match v.get(k) {
            None => Ok(def),
            Some(J::Num(n)) => Ok(*n as i32),
            _ => Err(format!("invalid int for {k}")),
        }
    }
    fn parse(v: &J) -> Result<Self, String> {
        match v.get("predicate_type").map(J::str) {
            Some("minecraft:always_true") => Ok(Self::Always),
            Some("minecraft:axis_aligned_linear_pos") => {
                let min_chance = Self::opt_f32(v, "min_chance", 0.0)?;
                let max_chance = Self::opt_f32(v, "max_chance", 0.0)?;
                let min_dist = Self::opt_i32(v, "min_dist", 0)?;
                let max_dist = Self::opt_i32(v, "max_dist", 0)?;
                let axis = match v.get("axis") {
                    None => 1,
                    Some(J::Str(a)) => match a.as_str() {
                        "x" => 0,
                        "y" => 1,
                        "z" => 2,
                        other => return Err(format!("unknown axis: {other}")),
                    },
                    _ => return Err("axis must be string".into()),
                };
                Ok(Self::AxisAlignedLinearPos {
                    min_chance,
                    max_chance,
                    min_dist,
                    max_dist,
                    axis,
                })
            }
            Some("minecraft:linear_pos") => Ok(Self::LinearPos {
                min_chance: Self::opt_f32(v, "min_chance", 0.0)?,
                max_chance: Self::opt_f32(v, "max_chance", 0.0)?,
                min_dist: Self::opt_i32(v, "min_dist", 0)?,
                max_dist: Self::opt_i32(v, "max_dist", 0)?,
            }),
            other => Err(format!("unsupported position_predicate: {other:?}")),
        }
    }

    fn clamped_chance(dist: i32, min_dist: i32, max_dist: i32, min_chance: f32, max_chance: f32) -> f32 {
        if min_dist >= max_dist {
            return min_chance;
        }
        let t = (dist as f32 - min_dist as f32) / (max_dist as f32 - min_dist as f32);
        let t = t.clamp(0.0, 1.0);
        min_chance + t * (max_chance - min_chance)
    }

    fn matches(&self, world_pos: Pos, pivot: Pos, rng: &mut Lcg) -> bool {
        match *self {
            Self::Always => true,
            Self::AxisAlignedLinearPos {
                min_chance,
                max_chance,
                min_dist,
                max_dist,
                axis,
            } => {
                let dist = match axis {
                    0 => world_pos.0.wrapping_sub(pivot.0).abs(),
                    1 => world_pos.1.wrapping_sub(pivot.1).abs(),
                    _ => world_pos.2.wrapping_sub(pivot.2).abs(),
                };
                rng.next_f32()
                    <= Self::clamped_chance(dist, min_dist, max_dist, min_chance, max_chance)
            }
            Self::LinearPos {
                min_chance,
                max_chance,
                min_dist,
                max_dist,
            } => {
                let dx = world_pos.0.wrapping_sub(pivot.0) as f32;
                let dy = world_pos.1.wrapping_sub(pivot.1) as f32;
                let dz = world_pos.2.wrapping_sub(pivot.2) as f32;
                let dist = (dx * dx + dy * dy + dz * dz).sqrt().floor() as i32;
                rng.next_f32()
                    <= Self::clamped_chance(dist, min_dist, max_dist, min_chance, max_chance)
            }
        }
    }
}

#[derive(Clone, Debug)]
enum BlockEntityModifier {
    Passthrough,
    AppendLoot(String),
}

impl BlockEntityModifier {
    fn parse(v: &J) -> Result<Self, String> {
        match v.get("type").map(J::str) {
            Some("minecraft:passthrough") => Ok(Self::Passthrough),
            Some("minecraft:append_loot") => {
                let J::Str(lt) = v.get("loot_table").ok_or("append_loot missing loot_table")? else {
                    return Err("append_loot loot_table must be string".into());
                };
                Ok(Self::AppendLoot(ns_name(lt)))
            }
            other => Err(format!("unsupported block_entity_modifier: {other:?}")),
        }
    }

    fn apply(&self, rng: &mut Lcg, current: Option<Tag>) -> Option<Tag> {
        match self {
            Self::Passthrough => current,
            Self::AppendLoot(loot_table) => {
                let mut map = match current {
                    Some(Tag::Compound(m)) => m,
                    _ => BTreeMap::new(),
                };
                map.insert(
                    crate::nbt::NbtString::text("LootTable"),
                    Tag::String(crate::nbt::NbtString::text(loot_table)),
                );
                map.insert(
                    crate::nbt::NbtString::text("LootTableSeed"),
                    Tag::Long(rng.next_i64()),
                );
                Some(Tag::Compound(map))
            }
        }
    }
}

#[derive(Clone, Debug)]
struct BlockRule {
    input: RuleTest,
    location: RuleTest,
    position: PosRuleTest,
    output: u32,
    output_nbt: Option<Tag>,
    modifier: BlockEntityModifier,
}

#[derive(Clone, Debug)]
enum RottableBlocks {
    Names(Vec<String>),
    Tag(String),
}

#[derive(Clone, Debug)]
enum IntProvider {
    Const(i32),
    Uniform(i32, i32),
    BiasBottom(i32, i32),
    VeryBias(i32, i32),
    Clamped(Box<IntProvider>, i32, i32),
    Trap(i32, i32, i32),
    Norm(f64, f64, i32, i32),
    Weighted(Vec<(i32, IntProvider)>),
}

impl IntProvider {
    fn parse(j: &J) -> Result<Self, String> {
        if let J::Num(n) = j {
            return Ok(Self::Const(*n as i32));
        }
        let ty = j.get("type").map(J::str).ok_or("missing int provider type")?;
        let ty = ty.strip_prefix("minecraft:").unwrap_or(ty);
        let get_i = |k: &str, k2: &str, def: i32| -> i32 {
            j.get(k)
                .or_else(|| j.get(k2))
                .and_then(j_num)
                .map(|n| n as i32)
                .unwrap_or(def)
        };
        match ty {
            "constant" | "literal" => Ok(Self::Const(get_i("value", "constant", 0))),
            "uniform" => Ok(Self::Uniform(
                get_i("min_inclusive", "min", 0),
                get_i("max_inclusive", "max", 0),
            )),
            "biased_to_bottom" => Ok(Self::BiasBottom(
                get_i("min_inclusive", "min", 0),
                get_i("max_inclusive", "max", 0),
            )),
            "very_biased_to_bottom" => Ok(Self::VeryBias(
                get_i("min_inclusive", "min", 0),
                get_i("max_inclusive", "max", 0),
            )),
            "clamped" => Ok(Self::Clamped(
                Box::new(Self::parse(j.get("source").ok_or("clamped missing source")?)?),
                get_i("min_inclusive", "min", 0),
                get_i("max_inclusive", "max", 0),
            )),
            "trapezoid" => Ok(Self::Trap(
                get_i("min_inclusive", "min", 0),
                get_i("max_inclusive", "max", 0),
                get_i("plateau", "plateau", 0),
            )),
            "clamped_normal" => Ok(Self::Norm(
                j.get("mean").and_then(j_num).unwrap_or(0.0),
                j.get("deviation").and_then(j_num).unwrap_or(1.0),
                get_i("min_inclusive", "min", 0),
                get_i("max_inclusive", "max", 0),
            )),
            "weighted_list" => {
                let arr = j
                    .get("distribution")
                    .and_then(J::as_arr)
                    .ok_or("weighted_list missing distribution")?;
                let mut v = Vec::with_capacity(arr.len());
                for e in arr {
                    let w = e.get("weight").and_then(j_num).unwrap_or(1.0) as i32;
                    let d = e.get("data").unwrap_or(e);
                    v.push((w, Self::parse(d)?));
                }
                Ok(Self::Weighted(v))
            }
            other => Err(format!("unsupported int provider: {other}")),
        }
    }

    fn max_inclusive(&self) -> i32 {
        match self {
            Self::Const(v) => *v,
            Self::Uniform(_, b) | Self::BiasBottom(_, b) | Self::VeryBias(_, b) | Self::Trap(_, b, _) => *b,
            Self::Clamped(_, _, b) | Self::Norm(_, _, _, b) => *b,
            Self::Weighted(l) => l.iter().map(|(_, p)| p.max_inclusive()).max().unwrap_or(0),
        }
    }

    fn sample(&self, rng: &mut Lcg) -> i32 {
        match self {
            Self::Const(v) => *v,
            Self::Uniform(a, b) => {
                if a >= b {
                    *a
                } else {
                    a + rng.next_bound(b - a + 1)
                }
            }
            Self::BiasBottom(a, b) => {
                if a >= b {
                    *a
                } else {
                    let bound = rng.next_bound(b - a + 1) + 1;
                    a + rng.next_bound(bound)
                }
            }
            Self::VeryBias(a, b) => {
                if a >= b {
                    *a
                } else {
                    let u1 = a + rng.next_bound(b - a + 1);
                    let u2 = a + rng.next_bound(b - a + 1);
                    let u3 = a + rng.next_bound(b - a + 1);
                    u1.min(u2).min(u3)
                }
            }
            Self::Clamped(inner, lo, hi) => inner.sample(rng).clamp(*lo, *hi),
            Self::Trap(a, b, pl) => {
                if b - a - pl < 0 {
                    return *a;
                }
                let lo = a + (b - a - pl) / 2;
                let hi = b - (b - a - pl) / 2;
                let v = if a >= b { *a } else { a + rng.next_bound(b - a + 1) };
                if v > lo && v < hi {
                    hi - (v - lo)
                } else {
                    v
                }
            }
            Self::Norm(mean, dev, lo, hi) => {
                let gauss = loop {
                    let v1 = 2.0 * rng.next_f64() - 1.0;
                    let v2 = 2.0 * rng.next_f64() - 1.0;
                    let s = v1 * v1 + v2 * v2;
                    if s < 1.0 && s != 0.0 {
                        break v1 * (-2.0 * s.ln() / s).sqrt();
                    }
                };
                (mean + gauss * dev).round().clamp(*lo as f64, *hi as f64) as i32
            }
            Self::Weighted(list) => {
                let total: i32 = list.iter().map(|(w, _)| (*w).max(0)).sum();
                if total <= 0 {
                    return 0;
                }
                let mut roll = rng.next_bound(total);
                for (w, p) in list {
                    roll -= (*w).max(0);
                    if roll < 0 {
                        return p.sample(rng);
                    }
                }
                list.last().map(|(_, p)| p.sample(rng)).unwrap_or(0)
            }
        }
    }
}

#[derive(Clone, Debug)]
enum Processor {
    BlockIgnore(Vec<String>),
    JigsawReplacement,
    BlockRot {
        integrity: f32,
        rottable: Option<RottableBlocks>,
    },
    Protected(String),
    Rules(Vec<BlockRule>),
    Gravity {
        heightmap: HeightmapKind,
        offset: i32,
    },
    Capped {
        delegate: Box<Processor>,
        limit: IntProvider,
    },
}

impl Processor {
    fn parse_list(value: &J, reg: &BReg) -> Result<Vec<Self>, String> {
        let arr = value
            .get("processors")
            .and_then(J::as_arr)
            .ok_or("missing processors array")?;
        arr.iter().map(|p| Self::parse(p, reg)).collect()
    }

    fn parse(value: &J, reg: &BReg) -> Result<Self, String> {
        match value.get("processor_type").map(J::str) {
            Some("minecraft:block_ignore") => {
                let blocks = value
                    .get("blocks")
                    .and_then(J::as_arr)
                    .ok_or("missing block_ignore.blocks")?;
                let names = blocks
                    .iter()
                    .map(|b| Ok(reg.name_of(state_from_json(b, reg)?).to_owned()))
                    .collect::<Result<Vec<_>, String>>()?;
                Ok(Self::BlockIgnore(names))
            }
            Some("minecraft:block_rot") => {
                let integrity = value
                    .get("integrity")
                    .and_then(j_num)
                    .ok_or("missing block_rot integrity")? as f32;
                let rottable = match value.get("rottable_blocks") {
                    None => None,
                    Some(J::Arr(vals)) => Some(RottableBlocks::Names(
                        vals.iter()
                            .map(|v| {
                                let J::Str(name) = v else {
                                    return Err("rottable block must be string".into());
                                };
                                let st = reg
                                    .checked_state(name, &[])
                                    .ok_or_else(|| format!("unknown rottable block {name}"))?;
                                Ok(reg.name_of(st).to_owned())
                            })
                            .collect::<Result<Vec<_>, String>>()?,
                    )),
                    Some(J::Str(tag)) => Some(RottableBlocks::Tag(parse_tag_id(tag, true)?)),
                    _ => return Err("unsupported rottable_blocks".into()),
                };
                Ok(Self::BlockRot {
                    integrity,
                    rottable,
                })
            }
            Some("minecraft:protected_blocks") => {
                let J::Str(tag) = value.get("value").ok_or("missing protected_blocks value")?
                else {
                    return Err("protected_blocks value must be string".into());
                };
                Ok(Self::Protected(parse_tag_id(tag, true)?))
            }
            Some("minecraft:rule") => {
                let arr = value
                    .get("rules")
                    .and_then(J::as_arr)
                    .ok_or("missing rules array")?;
                let mut rules = Vec::with_capacity(arr.len());
                for r in arr {
                    let position = match r.get("position_predicate") {
                        None => PosRuleTest::Always,
                        Some(p) => PosRuleTest::parse(p)?,
                    };
                    let modifier = match r.get("block_entity_modifier") {
                        None => BlockEntityModifier::Passthrough,
                        Some(m) => BlockEntityModifier::parse(m)?,
                    };
                    let output_j = r.get("output_state").ok_or("missing output_state")?;
                    rules.push(BlockRule {
                        input: RuleTest::parse(
                            r.get("input_predicate").ok_or("missing input_predicate")?,
                            reg,
                        )?,
                        location: RuleTest::parse(
                            r.get("location_predicate")
                                .ok_or("missing location_predicate")?,
                            reg,
                        )?,
                        position,
                        output: state_from_json(output_j, reg)?,
                        output_nbt: None,
                        modifier,
                    });
                }
                Ok(Self::Rules(rules))
            }
            Some("minecraft:gravity") => {
                let heightmap = match value.get("heightmap") {
                    None => HeightmapKind::WorldSurfaceWg,
                    Some(J::Str(s)) => HeightmapKind::parse(s)
                        .ok_or_else(|| format!("unknown gravity heightmap: {s}"))?,
                    _ => return Err("invalid gravity heightmap".into()),
                };
                let offset = value
                    .get("offset")
                    .and_then(j_num)
                    .map(|n| n as i32)
                    .unwrap_or(0);
                Ok(Self::Gravity { heightmap, offset })
            }
            Some("minecraft:capped") => {
                let delegate = Self::parse(
                    value.get("delegate").ok_or("missing capped delegate")?,
                    reg,
                )?;
                let limit = IntProvider::parse(value.get("limit").ok_or("missing capped limit")?)?;
                Ok(Self::Capped {
                    delegate: Box::new(delegate),
                    limit,
                })
            }
            other => Err(format!("unsupported processor_type: {other:?}")),
        }
    }
}

#[derive(Clone, Debug)]
enum ProcessorRef {
    Named(String),
    Inline(Vec<Processor>),
}

impl ProcessorRef {
    fn parse(v: &J, reg: &BReg) -> Result<Self, String> {
        match v {
            J::Str(s) => Ok(Self::Named(ns_name(s))),
            J::Obj(_) => Ok(Self::Inline(Processor::parse_list(v, reg)?)),
            J::Arr(arr) => {
                let procs = arr
                    .iter()
                    .map(|p| Processor::parse(p, reg))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Self::Inline(procs))
            }
            _ => Err("processors must be string, object, or array".into()),
        }
    }
}

#[derive(Clone, Debug)]
enum PoolElement {
    Empty,
    Single {
        location: String,
        processors: ProcessorRef,
        projection: Projection,
        override_liquid_settings: Option<LiquidSettings>,
    },
    LegacySingle {
        location: String,
        processors: ProcessorRef,
        projection: Projection,
        override_liquid_settings: Option<LiquidSettings>,
    },
    Feature {
        feature: String,
        projection: Projection,
    },
    List {
        elements: Vec<PoolElement>,
        projection: Projection,
    },
}

impl PoolElement {
    fn parse(v: &J, reg: &BReg) -> Result<Self, String> {
        let ty = v
            .get("element_type")
            .map(J::str)
            .ok_or("missing element_type")?;
        match ty {
            "minecraft:empty_pool_element" => Ok(Self::Empty),
            "minecraft:single_pool_element" | "minecraft:legacy_single_pool_element" => {
                let loc = match v.get("location") {
                    Some(J::Str(s)) => ns_name(s),
                    _ => return Err("single_pool_element missing location".into()),
                };
                let processors = ProcessorRef::parse(
                    v.get("processors").ok_or("missing element processors")?,
                    reg,
                )?;
                let projection = Projection::parse(
                    v.get("projection")
                        .map(J::str)
                        .ok_or("missing element projection")?,
                )?;
                let override_liquid_settings = match v.get("override_liquid_settings") {
                    None => None,
                    Some(J::Str(s)) => Some(LiquidSettings::parse(s)?),
                    _ => return Err("invalid override_liquid_settings".into()),
                };
                if ty == "minecraft:legacy_single_pool_element" {
                    Ok(Self::LegacySingle {
                        location: loc,
                        processors,
                        projection,
                        override_liquid_settings,
                    })
                } else {
                    Ok(Self::Single {
                        location: loc,
                        processors,
                        projection,
                        override_liquid_settings,
                    })
                }
            }
            "minecraft:feature_pool_element" => {
                let feature = match v.get("feature") {
                    Some(J::Str(s)) => ns_name(s),
                    _ => return Err("feature_pool_element missing feature id".into()),
                };
                let projection = Projection::parse(
                    v.get("projection")
                        .map(J::str)
                        .ok_or("missing feature_pool_element projection")?,
                )?;
                Ok(Self::Feature {
                    feature,
                    projection,
                })
            }
            "minecraft:list_pool_element" => {
                let arr = v
                    .get("elements")
                    .and_then(J::as_arr)
                    .ok_or("list_pool_element missing elements")?;
                let mut elements = Vec::with_capacity(arr.len());
                for item in arr {
                    elements.push(Self::parse(item, reg)?);
                }
                let projection = Projection::parse(
                    v.get("projection")
                        .map(J::str)
                        .ok_or("missing list_pool_element projection")?,
                )?;
                Ok(Self::List {
                    elements,
                    projection,
                })
            }
            other => Err(format!("unsupported element_type: {other}")),
        }
    }

    fn projection(&self) -> Projection {
        match self {
            Self::Empty => Projection::Rigid,
            Self::Single { projection, .. }
            | Self::LegacySingle { projection, .. }
            | Self::Feature { projection, .. }
            | Self::List { projection, .. } => *projection,
        }
    }

    fn ground_level_delta(&self) -> i32 {
        match self {
            Self::Empty => 0,
            _ => 1,
        }
    }

    #[cfg(all(test, megu_vanilla_data))]
    fn describe(&self) -> String {
        match self {
            Self::Empty => "empty".to_owned(),
            Self::Single { location, .. } => format!("single:{location}"),
            Self::LegacySingle { location, .. } => format!("legacy:{location}"),
            Self::Feature { feature, .. } => format!("feature:{feature}"),
            Self::List { elements, .. } => {
                let inner: Vec<String> = elements.iter().map(Self::describe).collect();
                format!("list:[{}]", inner.join(","))
            }
        }
    }
}

#[derive(Clone, Debug)]
struct TemplatePool {
    fallback: String,
    raw_elements: Vec<(i32, PoolElement)>,
    templates: Vec<PoolElement>, // weighted expansion
}

impl TemplatePool {
    fn parse(v: &J, reg: &BReg) -> Result<Self, String> {
        let fallback = ns_name(
            v.get("fallback")
                .and_then(|j| match j {
                    J::Str(s) => Some(s.as_str()),
                    _ => None,
                })
                .ok_or("missing fallback")?,
        );
        let arr = v
            .get("elements")
            .and_then(J::as_arr)
            .ok_or("missing elements")?;
        let mut raw_elements = Vec::with_capacity(arr.len());
        let mut templates = Vec::new();
        for pair in arr {
            let weight = pair
                .get("weight")
                .and_then(j_num)
                .ok_or("pool entry missing weight")? as i32;
            let el = PoolElement::parse(pair.get("element").ok_or("pool entry missing element")?, reg)?;
            for _ in 0..weight {
                templates.push(el.clone());
            }
            raw_elements.push((weight, el));
        }
        Ok(Self {
            fallback,
            raw_elements,
            templates,
        })
    }

    fn get_random_template(&self, rng: &mut Lcg) -> PoolElement {
        if self.templates.is_empty() {
            PoolElement::Empty
        } else {
            let idx = rng.next_bound(self.templates.len() as i32) as usize;
            self.templates[idx].clone()
        }
    }

    fn get_shuffled_templates(&self, rng: &mut Lcg) -> Vec<PoolElement> {
        let mut out = self.templates.clone();
        util_shuffle(&mut out, rng);
        out
    }
}

trait JigsawData {
    fn pool(&self, id: &str) -> Option<&TemplatePool>;
    fn resolve_processors(&self, pref: &ProcessorRef) -> Result<Vec<Processor>, String>;
    fn template(&mut self, id: &str, reg: &BReg) -> Result<std::sync::Arc<Template>, String>;
}

struct DatapackRepo {
    #[cfg(all(test, megu_vanilla_data))]
    structures: HashMap<String, JigsawStructure>,
    pools: HashMap<String, TemplatePool>,
    processor_lists: HashMap<String, Vec<Processor>>,
    templates: HashMap<String, std::sync::Arc<Template>>,
}

struct LiveJigsawDefs {
    structures: HashMap<String, JigsawStructure>,
    pools: HashMap<String, TemplatePool>,
    processor_lists: HashMap<String, Vec<Processor>>,
}

fn load_template_arc(id: &str, reg: &BReg) -> Result<std::sync::Arc<Template>, String> {
    let key = ns_name(id);
    let tpl = if let Some(bytes) = Gen::dp_resource("structure", &key, "nbt") {
        let (_, root) = crate::nbt::read_gzip(&bytes, 16 * 1024 * 1024)
            .map_err(|e| format!("nbt {key}: {e}"))?;
        Template::load(&root, reg).map_err(|e| format!("template {key}: {e}"))?
    } else {
        // Vanilla's `StructureTemplateManager.getOrCreate` substitutes an empty template
        // here too, with no log (`enu.a` 89-115), so this stays a silent fallback on
        // purpose - but it is now greppable, because an empty template turns into a
        // piece that places nothing.
        if jigsaw_trace() {
            eprintln!(
                "SPIPE jigsaw template missing: {key} (vanilla substitutes an empty template here)"
            );
        }
        Template {
            size: (0, 0, 0),
            palettes: Vec::new(),
            entities: Vec::new(),
        }
    };
    Ok(std::sync::Arc::new(tpl))
}

static LIVE_JIGSAW_DEFS: std::sync::OnceLock<Option<LiveJigsawDefs>> = std::sync::OnceLock::new();

/// Upper bound on cached templates in `LIVE_JIGSAW_TEMPLATES_SHARED` (vanilla 1.21.1
/// ships ~700 `.nbt` structure templates; 2048 covers every vanilla template plus room
/// for custom datapacks without unbounded growth).
const MAX_LIVE_JIGSAW_TEMPLATES_SHARED: usize = 2048;

/// Process-wide L2 template cache shared across all terrain/feature worker threads so
/// each structure `.nbt` file is GZIP-decompressed and NBT-parsed at most once.
static LIVE_JIGSAW_TEMPLATES_SHARED: std::sync::OnceLock<
    std::sync::RwLock<HashMap<String, std::sync::Arc<Template>>>,
> = std::sync::OnceLock::new();

thread_local! {
    static LIVE_JIGSAW_TEMPLATES: std::cell::RefCell<HashMap<String, std::sync::Arc<Template>>> =
        std::cell::RefCell::new(HashMap::new());
}

fn live_jigsaw_defs(reg: &BReg) -> Option<&'static LiveJigsawDefs> {
    LIVE_JIGSAW_DEFS
        .get_or_init(|| match DatapackRepo::load_dp(reg) {
            Ok(defs) => Some(defs),
            Err(e) => {
                eprintln!("SPIPE jigsaw definitions failed to load: {e}");
                None
            }
        })
        .as_ref()
}

struct LiveJigsawRepo<'a>(&'a LiveJigsawDefs);

impl JigsawData for LiveJigsawRepo<'_> {
    fn pool(&self, id: &str) -> Option<&TemplatePool> {
        self.0.pools.get(id)
    }

    fn resolve_processors(&self, pref: &ProcessorRef) -> Result<Vec<Processor>, String> {
        match pref {
            ProcessorRef::Named(id) => self
                .0
                .processor_lists
                .get(id)
                .cloned()
                .ok_or_else(|| format!("missing processor_list: {id}")),
            ProcessorRef::Inline(list) => Ok(list.clone()),
        }
    }

    fn template(&mut self, id: &str, reg: &BReg) -> Result<std::sync::Arc<Template>, String> {
        let key = ns_name(id);
        if let Some(hit) = LIVE_JIGSAW_TEMPLATES.with(|slot| slot.borrow().get(&key).cloned()) {
            return Ok(hit);
        }
        let shared = LIVE_JIGSAW_TEMPLATES_SHARED
            .get_or_init(|| std::sync::RwLock::new(HashMap::new()));
        if let Some(hit) = shared
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned()
        {
            LIVE_JIGSAW_TEMPLATES.with(|slot| {
                slot.borrow_mut().insert(key, hit.clone());
            });
            return Ok(hit);
        }
        let tpl = load_template_arc(&key, reg)?;
        {
            let mut map = shared.write().unwrap_or_else(|e| e.into_inner());
            if map.len() >= MAX_LIVE_JIGSAW_TEMPLATES_SHARED {
                map.clear();
            }
            map.insert(key.clone(), tpl.clone());
        }
        LIVE_JIGSAW_TEMPLATES.with(|slot| {
            slot.borrow_mut().insert(key, tpl.clone());
        });
        Ok(tpl)
    }
}

#[cfg(all(test, megu_vanilla_data))]
fn collect_json_files(dir: &Path, prefix: &str, out: &mut Vec<(String, std::path::PathBuf)>) -> Result<(), String> {
    if !dir.exists() {
        return Ok(());
    }
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("read_dir {}: {e}", dir.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("dir entry: {e}"))?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            let sub = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            collect_json_files(&path, &sub, out)?;
        } else if let Some(stem) = name.strip_suffix(".json") {
            let id = if prefix.is_empty() {
                format!("minecraft:{stem}")
            } else {
                format!("minecraft:{prefix}/{stem}")
            };
            out.push((id, path));
        }
    }
    Ok(())
}

impl DatapackRepo {
    fn load_dp(reg: &BReg) -> Result<LiveJigsawDefs, String> {
        let mut struct_files: Vec<(String, Vec<u8>)> = Gen::dp_files("structure").into_iter().collect();
        struct_files.sort_by(|a, b| a.0.cmp(&b.0));
        let mut structures = HashMap::new();
        for (id, bytes) in struct_files {
            let json = jparse(&bytes)
                .ok_or_else(|| format!("invalid JSON in structure {id}"))?;
            if json.get("type").map(J::str) == Some("minecraft:jigsaw") {
                structures.insert(id.clone(), JigsawStructure::parse(&id, &json)?);
            }
        }

        let mut pool_files: Vec<(String, Vec<u8>)> = Gen::dp_files("template_pool").into_iter().collect();
        pool_files.sort_by(|a, b| a.0.cmp(&b.0));
        let mut pools = HashMap::new();
        for (id, bytes) in pool_files {
            let json = jparse(&bytes)
                .ok_or_else(|| format!("invalid JSON in template_pool {id}"))?;
            pools.insert(id, TemplatePool::parse(&json, reg)?);
        }

        let mut proc_files: Vec<(String, Vec<u8>)> = Gen::dp_files("processor_list").into_iter().collect();
        proc_files.sort_by(|a, b| a.0.cmp(&b.0));
        let mut processor_lists = HashMap::new();
        processor_lists.insert("minecraft:empty".to_owned(), Vec::new());
        for (id, bytes) in proc_files {
            let json = jparse(&bytes)
                .ok_or_else(|| format!("invalid JSON in processor_list {id}"))?;
            let list = Processor::parse_list(&json, reg)
                .map_err(|e| format!("{id}: {e}"))?;
            processor_lists.insert(id, list);
        }

        Ok(LiveJigsawDefs {
            structures,
            pools,
            processor_lists,
        })
    }

    #[cfg(all(test, megu_vanilla_data))]
    fn load(reg: &BReg) -> Result<Self, String> {
        let base = Path::new("datapacks/vanilla/data/minecraft/worldgen");

        let mut struct_files = Vec::new();
        collect_json_files(&base.join("structure"), "", &mut struct_files)?;
        let mut structures = HashMap::new();
        for (id, path) in struct_files {
            let bytes = std::fs::read(&path)
                .map_err(|e| format!("read {}: {e}", path.display()))?;
            let json = jparse(&bytes)
                .ok_or_else(|| format!("invalid JSON in {}", path.display()))?;
            if json.get("type").map(J::str) == Some("minecraft:jigsaw") {
                structures.insert(id.clone(), JigsawStructure::parse(&id, &json)?);
            }
        }

        let mut pool_files = Vec::new();
        collect_json_files(&base.join("template_pool"), "", &mut pool_files)?;
        let mut pools = HashMap::new();
        for (id, path) in pool_files {
            let bytes = std::fs::read(&path)
                .map_err(|e| format!("read {}: {e}", path.display()))?;
            let json = jparse(&bytes)
                .ok_or_else(|| format!("invalid JSON in {}", path.display()))?;
            pools.insert(id, TemplatePool::parse(&json, reg)?);
        }

        let mut proc_files = Vec::new();
        collect_json_files(&base.join("processor_list"), "", &mut proc_files)?;
        let mut processor_lists = HashMap::new();
        processor_lists.insert("minecraft:empty".to_owned(), Vec::new());
        for (id, path) in proc_files {
            let bytes = std::fs::read(&path)
                .map_err(|e| format!("read {}: {e}", path.display()))?;
            let json = jparse(&bytes)
                .ok_or_else(|| format!("invalid JSON in {}", path.display()))?;
            let list = Processor::parse_list(&json, reg)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            processor_lists.insert(id, list);
        }

        Ok(Self {
            structures,
            pools,
            processor_lists,
            templates: HashMap::new(),
        })
    }
}

impl JigsawData for DatapackRepo {
    fn pool(&self, id: &str) -> Option<&TemplatePool> {
        self.pools.get(id)
    }

    fn resolve_processors(&self, pref: &ProcessorRef) -> Result<Vec<Processor>, String> {
        match pref {
            ProcessorRef::Named(id) => self
                .processor_lists
                .get(id)
                .cloned()
                .ok_or_else(|| format!("missing processor_list: {id}")),
            ProcessorRef::Inline(list) => Ok(list.clone()),
        }
    }

    fn template(&mut self, id: &str, reg: &BReg) -> Result<std::sync::Arc<Template>, String> {
        let key = ns_name(id);
        if !self.templates.contains_key(&key) {
            let tpl = load_template_arc(&key, reg)?;
            self.templates.insert(key.clone(), tpl);
        }
        Ok(self.templates.get(&key).unwrap().clone())
    }
}

// ---------- Jigsaw helpers & geometry ----------

fn util_shuffle<T>(slice: &mut [T], rng: &mut Lcg) {
    let mut i = slice.len();
    while i > 1 {
        let j = rng.next_bound(i as i32) as usize;
        slice.swap(i - 1, j);
        i -= 1;
    }
}

fn dir_normal(dir: &str) -> Pos {
    match dir {
        "down" => (0, -1, 0),
        "up" => (0, 1, 0),
        "north" => (0, 0, -1),
        "south" => (0, 0, 1),
        "west" => (-1, 0, 0),
        "east" => (1, 0, 0),
        _ => (0, 0, 0),
    }
}

fn dir_opposite(dir: &str) -> &'static str {
    match dir {
        "down" => "up",
        "up" => "down",
        "north" => "south",
        "south" => "north",
        "west" => "east",
        "east" => "west",
        _ => "down",
    }
}

fn dir_is_horizontal(dir: &str) -> bool {
    matches!(dir, "north" | "south" | "west" | "east")
}

fn jigsaw_front_top(state: u32, reg: &BReg) -> (&'static str, &'static str) {
    let orient = reg.get_prop(state, "orientation");
    let (front, top) = orient
        .as_deref()
        .and_then(|s| s.split_once('_'))
        .unwrap_or(("north", "up"));
    let norm = |d: &str| -> &'static str {
        match d {
            "down" => "down",
            "up" => "up",
            "north" => "north",
            "south" => "south",
            "west" => "west",
            "east" => "east",
            _ => "north",
        }
    };
    (norm(front), norm(top))
}

fn nbt_str(tag: &Tag, key: &str) -> Option<String> {
    tag.get(key)?.string()?.to_utf8().ok()
}

fn nbt_int(tag: &Tag, key: &str) -> Option<i32> {
    tag.get(key)?.int()
}

fn nbt_long(tag: &Tag, key: &str) -> Option<i64> {
    match tag.get(key)? {
        Tag::Long(value) => Some(*value),
        _ => None,
    }
}

/// Pre-parsed jigsaw block metadata cached once per `(template, rotation)`.
///
/// The pool attachment loop checks `jigsaws_can_attach` across thousands of
/// `(parent, candidate, rotation, jigsaw)` pairs; pre-extracting orientation,
/// normalized `name`/`target`/`pool`, priorities, and `rollable` eliminates
/// repeated `BReg::get_prop`, `BTreeMap` NBT lookups, and `String` allocations.
#[derive(Clone, Debug)]
struct CachedJigsaw {
    pos: Pos,
    front: &'static str,
    top: &'static str,
    has_nbt: bool,
    name: std::sync::Arc<str>,
    target: std::sync::Arc<str>,
    pool: std::sync::Arc<str>,
    selection_priority: i32,
    placement_priority: i32,
    rollable: bool,
}

impl CachedJigsaw {
    fn from_block(pos: Pos, state: u32, nbt: Option<&Tag>, reg: &BReg) -> Self {
        let (front, top) = jigsaw_front_top(state, reg);
        let has_nbt = nbt.is_some();
        let (name, target, pool, selection_priority, placement_priority, rollable) =
            if let Some(tag) = nbt {
                let name = nbt_str(tag, "name").map(|s| ns_name(&s)).unwrap_or_default();
                let target = nbt_str(tag, "target").map(|s| ns_name(&s)).unwrap_or_default();
                let pool = nbt_str(tag, "pool").unwrap_or_else(|| "minecraft:empty".to_owned());
                let selection_priority = nbt_int(tag, "selection_priority").unwrap_or(0);
                let placement_priority = nbt_int(tag, "placement_priority").unwrap_or(0);
                let rollable = match nbt_str(tag, "joint").as_deref() {
                    Some("rollable") => true,
                    Some("aligned") => false,
                    _ => !dir_is_horizontal(front),
                };
                (
                    std::sync::Arc::<str>::from(name),
                    std::sync::Arc::<str>::from(target),
                    std::sync::Arc::<str>::from(pool),
                    selection_priority,
                    placement_priority,
                    rollable,
                )
            } else {
                (
                    std::sync::Arc::<str>::from(""),
                    std::sync::Arc::<str>::from(""),
                    std::sync::Arc::<str>::from("minecraft:empty"),
                    0,
                    0,
                    !dir_is_horizontal(front),
                )
            };
        Self {
            pos,
            front,
            top,
            has_nbt,
            name,
            target,
            pool,
            selection_priority,
            placement_priority,
            rollable,
        }
    }

    fn translated(&self, offset: Pos) -> Self {
        Self {
            pos: (
                self.pos.0.wrapping_add(offset.0),
                self.pos.1.wrapping_add(offset.1),
                self.pos.2.wrapping_add(offset.2),
            ),
            front: self.front,
            top: self.top,
            has_nbt: self.has_nbt,
            name: self.name.clone(),
            target: self.target.clone(),
            pool: self.pool.clone(),
            selection_priority: self.selection_priority,
            placement_priority: self.placement_priority,
            rollable: self.rollable,
        }
    }
}

fn jigsaws_can_attach(parent: &CachedJigsaw, cand: &CachedJigsaw) -> bool {
    parent.front == dir_opposite(cand.front)
        && parent.has_nbt
        && cand.has_nbt
        && parent.target == cand.name
        && (parent.rollable || parent.top == cand.top)
}

fn bb_contains_pos(bb: BBox, p: Pos) -> bool {
    p.0 >= bb[0] && p.0 <= bb[3] && p.1 >= bb[1] && p.1 <= bb[4] && p.2 >= bb[2] && p.2 <= bb[5]
}

fn jigsaw_bb_intersects(a: BBox, b: BBox) -> bool {
    a[3] >= b[0] && a[0] <= b[3] && a[5] >= b[2] && a[2] <= b[5] && a[4] >= b[1] && a[1] <= b[4]
}

fn bb_move(bb: BBox, dx: i32, dy: i32, dz: i32) -> BBox {
    [
        bb[0] + dx,
        bb[1] + dy,
        bb[2] + dz,
        bb[3] + dx,
        bb[4] + dy,
        bb[5] + dz,
    ]
}

fn jigsaw_bb_encapsulate(a: BBox, b: BBox) -> BBox {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].min(b[2]),
        a[3].max(b[3]),
        a[4].max(b[4]),
        a[5].max(b[5]),
    ]
}

fn bb_yspan(bb: BBox) -> i32 {
    bb[4] - bb[1] + 1
}

#[derive(Clone, Copy, Debug)]
struct Aabb {
    min_x: f64,
    min_y: f64,
    min_z: f64,
    max_x: f64,
    max_y: f64,
    max_z: f64,
}

impl Aabb {
    fn of_bb(bb: BBox) -> Self {
        Self {
            min_x: bb[0] as f64,
            min_y: bb[1] as f64,
            min_z: bb[2] as f64,
            max_x: (bb[3] + 1) as f64,
            max_y: (bb[4] + 1) as f64,
            max_z: (bb[5] + 1) as f64,
        }
    }

    fn deflate(self, d: f64) -> Self {
        Self {
            min_x: self.min_x + d,
            min_y: self.min_y + d,
            min_z: self.min_z + d,
            max_x: self.max_x - d,
            max_y: self.max_y - d,
            max_z: self.max_z - d,
        }
    }

    fn is_empty(&self) -> bool {
        self.min_x >= self.max_x || self.min_y >= self.max_y || self.min_z >= self.max_z
    }

    fn contained_in(&self, outer: &Aabb) -> bool {
        self.min_x >= outer.min_x
            && self.min_y >= outer.min_y
            && self.min_z >= outer.min_z
            && self.max_x <= outer.max_x
            && self.max_y <= outer.max_y
            && self.max_z <= outer.max_z
    }

    fn intersects_strict(&self, other: &Aabb) -> bool {
        self.min_x < other.max_x
            && self.max_x > other.min_x
            && self.min_y < other.max_y
            && self.max_y > other.min_y
            && self.min_z < other.max_z
            && self.max_z > other.min_z
    }
}

#[derive(Clone, Debug)]
struct FreeShape {
    outer: Aabb,
    obstacles: Vec<Aabb>,
}

impl FreeShape {
    fn from_aabb(outer: Aabb) -> Self {
        Self {
            outer,
            obstacles: Vec::new(),
        }
    }

    /// Mirrors `Shapes.joinIsNotEmpty(freeShape, Shapes.create(candBox), BooleanOp.ONLY_SECOND)`.
    fn blocks_cand(&self, cand: &Aabb) -> bool {
        if cand.is_empty() {
            return false;
        }
        !cand.contained_in(&self.outer)
            || self.obstacles.iter().any(|obs| cand.intersects_strict(obs))
    }

    fn cut_out(&mut self, cand_full: Aabb) {
        if !cand_full.is_empty() {
            self.obstacles.push(cand_full);
        }
    }
}

fn element_bounding_box<D: JigsawData>(
    repo: &mut D,
    el: &PoolElement,
    pos: Pos,
    rot: Rotation,
    reg: &BReg,
) -> Result<BBox, String> {
    match el {
        PoolElement::Empty => Err("empty pool element has no bounding box".into()),
        PoolElement::Feature { .. } => Ok([pos.0, pos.1, pos.2, pos.0, pos.1, pos.2]),
        PoolElement::Single { location, .. } | PoolElement::LegacySingle { location, .. } => {
            let tpl = repo.template(location, reg)?;
            if tpl.size.0 < 1 || tpl.size.1 < 1 || tpl.size.2 < 1 {
                Ok([pos.0, pos.1, pos.2, pos.0, pos.1, pos.2])
            } else {
                Ok(transform_bounds(tpl.size, pos, (0, 0, 0), Mirror::None, rot))
            }
        }
        PoolElement::List { elements, .. } => {
            let mut combined: Option<BBox> = None;
            for sub in elements {
                if matches!(sub, PoolElement::Empty) {
                    continue;
                }
                let sub_bb = element_bounding_box(repo, sub, pos, rot, reg)?;
                combined = Some(match combined {
                    None => sub_bb,
                    Some(cur) => jigsaw_bb_encapsulate(cur, sub_bb),
                });
            }
            combined.ok_or_else(|| "list pool element has only empty elements".into())
        }
    }
}

/// The template's jigsaw blocks rotated to `rot` at position `(0,0,0)`, extracted
/// once per `(template, rotation)` and shared. The pool attach loop asks for this
/// list once per candidate x rotation x parent piece — that is per element the
/// palette scan, the per-block `transform_state` and, most of all, the NBT
/// `BTreeMap` deep clone of every jigsaw block, repeated hundreds of times for a
/// handful of templates. `Arc` entries make the per-call vector clone free; the
/// shuffle and sort that follow still run on the caller's RNG so the produced
/// order is unchanged.
fn rotated_jigsaws(
    tpl: &std::sync::Arc<Template>,
    rot: Rotation,
    reg: &BReg,
) -> Vec<std::sync::Arc<CachedJigsaw>> {
    type RotatedJigsawCache =
        HashMap<(usize, u8), (std::sync::Weak<Template>, Vec<std::sync::Arc<CachedJigsaw>>)>;
    thread_local! {
        // Keyed by the template's Arc identity so an entry can never outlive a
        // reload and answer for a different template at a reused address.
        static ROTATED_JIGSAWS: std::cell::RefCell<RotatedJigsawCache> =
            std::cell::RefCell::new(HashMap::new());
    }
    let key = (std::sync::Arc::as_ptr(tpl) as usize, rot as u8);
    if let Some((weak, list)) = ROTATED_JIGSAWS.with(|c| c.borrow().get(&key).cloned()) {
        if weak.upgrade().is_some_and(|a| std::sync::Arc::ptr_eq(&a, tpl)) {
            return list;
        }
    }
    let list: Vec<std::sync::Arc<CachedJigsaw>> = match tpl.palettes.first() {
        None => Vec::new(),
        Some(pal) => pal
            .iter()
            .filter(|b| reg.name_of(b.state) == "minecraft:jigsaw")
            .map(|b| {
                let tp = transform_block(b.pos, Mirror::None, rot, (0, 0, 0));
                let state = transform_state(b.state, Mirror::None, rot).unwrap_or(b.state);
                std::sync::Arc::new(CachedJigsaw::from_block(tp, state, b.nbt.as_ref(), reg))
            })
            .collect(),
    };
    ROTATED_JIGSAWS.with(|c| {
        c.borrow_mut()
            .insert(key, (std::sync::Arc::downgrade(tpl), list.clone()))
    });
    list
}

fn element_shuffled_jigsaws<D: JigsawData>(
    repo: &mut D,
    el: &PoolElement,
    pos: Pos,
    rot: Rotation,
    rng: &mut Lcg,
    reg: &BReg,
) -> Result<Vec<std::sync::Arc<CachedJigsaw>>, String> {
    match el {
        PoolElement::Empty => Ok(Vec::new()),
        PoolElement::Feature { .. } => {
            if reg
                .checked_state("minecraft:jigsaw", &[("orientation".into(), "down_south".into())])
                .is_none()
            {
                return Err("missing jigsaw down_south state".into());
            }
            Ok(vec![std::sync::Arc::new(CachedJigsaw {
                pos,
                front: "down",
                top: "south",
                has_nbt: true,
                name: std::sync::Arc::from("minecraft:bottom"),
                target: std::sync::Arc::from("minecraft:empty"),
                pool: std::sync::Arc::from("minecraft:empty"),
                selection_priority: 0,
                placement_priority: 0,
                rollable: true,
            })])
        }
        PoolElement::Single { location, .. } | PoolElement::LegacySingle { location, .. } => {
            let tpl = repo.template(location, reg)?;
            let mut list: Vec<std::sync::Arc<CachedJigsaw>> = if pos == (0, 0, 0) {
                rotated_jigsaws(&tpl, rot, reg)
            } else {
                // A nonzero offset bakes into `pos`, so translate into shallow
                // `Arc<str>` clones without touching NBT `BTreeMap`s.
                rotated_jigsaws(&tpl, rot, reg)
                    .iter()
                    .map(|b| std::sync::Arc::new(b.translated(pos)))
                    .collect()
            };
            util_shuffle(&mut list, rng);
            // Stable sort descending by selection_priority (default 0)
            list.sort_by_key(|a| std::cmp::Reverse(a.selection_priority));
            Ok(list)
        }
        PoolElement::List { elements, .. } => {
            if let Some(first) = elements.first() {
                element_shuffled_jigsaws(repo, first, pos, rot, rng, reg)
            } else {
                Ok(Vec::new())
            }
        }
    }
}

fn pool_max_size_cached<D: JigsawData>(
    repo: &mut D,
    pool_id: &str,
    reg: &BReg,
    memo: &mut HashMap<String, i32>,
) -> Result<i32, String> {
    if let Some(&v) = memo.get(pool_id) {
        return Ok(v);
    }
    let Some(pool) = repo.pool(pool_id).cloned() else {
        memo.insert(pool_id.to_owned(), 0);
        return Ok(0);
    };
    let mut best = 0i32;
    for (_, el) in &pool.raw_elements {
        if matches!(el, PoolElement::Empty) {
            continue;
        }
        let bb = element_bounding_box(repo, el, (0, 0, 0), Rotation::None, reg)?;
        best = best.max(bb_yspan(bb));
    }
    memo.insert(pool_id.to_owned(), best);
    Ok(best)
}

// ---------- JigsawPlacement ----------

#[derive(Clone, Debug)]
pub(crate) struct JigsawPiece {
    element: PoolElement,
    pos: Pos,
    gld: i32,
    rot: Rotation,
    pub(crate) bb: BBox,
    liquid_settings: LiquidSettings,
    pub(crate) junctions: Vec<crate::worldgen::BeardJunction>,
}

impl JigsawPiece {
    fn move_by(&mut self, dx: i32, dy: i32, dz: i32) {
        self.pos = (self.pos.0 + dx, self.pos.1 + dy, self.pos.2 + dz);
        self.bb = bb_move(self.bb, dx, dy, dz);
    }

    pub(crate) fn is_rigid(&self) -> bool {
        self.element.projection() == Projection::Rigid
    }

    pub(crate) fn ground_level_delta(&self) -> i32 {
        self.gld
    }
}

struct PriorityQueue<T> {
    queues: BTreeMap<i32, VecDeque<T>>,
}

impl<T> PriorityQueue<T> {
    fn new() -> Self {
        Self {
            queues: BTreeMap::new(),
        }
    }
    fn push(&mut self, item: T, priority: i32) {
        self.queues.entry(priority).or_default().push_back(item);
    }
    fn pop(&mut self) -> Option<T> {
        let (&max_prio, _) = self.queues.iter().next_back()?;
        let q = self.queues.get_mut(&max_prio)?;
        let item = q.pop_front();
        if q.is_empty() {
            self.queues.remove(&max_prio);
        }
        item
    }
}

// ---------- Observable refusals ----------

/// `true` when the jigsaw refusal stream was asked for. `MEGU_JIGSAW_TRACE` is the
/// narrow switch; `SPIPE_TRACE` is the structure-pipeline stream these lines belong
/// to, so one flag still shows the whole placement story.
fn jigsaw_trace() -> bool {
    crate::trace_env::env_flag!("MEGU_JIGSAW_TRACE") || crate::trace_env::env_flag!("SPIPE_TRACE")
}

/// Why the jigsaw kernel refused one structural candidate: `JigsawStructure`'s
/// generation point plus the biome filter `Structure.findValidGenerationPoint`
/// applies to its stub.
///
/// Vanilla names exactly one of these (`JigsawPlacement.getRandomNamedJigsaw` logs
/// `No starting jigsaw {} found in start pool {}`); the empty start element and the
/// biome gate are silent `Optional.empty()` returns. Here every exit records a
/// reason, so a row can never again read "no candidate" with nothing anywhere in
/// the log (`AGENTS.md`: a silent drop is a defect, not resilience).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JigsawRefusalReason {
    /// The `minecraft:jigsaw` definition set did not load at all.
    DefinitionsUnavailable,
    /// No `minecraft:jigsaw` structure definition carries this id.
    UnknownStructure,
    /// `start_pool` (after `PoolAliasLookup`) is absent from the datapack.
    MissingStartPool,
    /// `startPool.getRandomTemplate` drew `EmptyPoolElement.INSTANCE`
    /// (`JigsawPlacement.addPieces` 93-104).
    EmptyStartElement,
    /// `getRandomNamedJigsaw` found no `start_jigsaw_name` anchor
    /// (`addPieces` 138-180).
    StartJigsawMissing,
    /// `Structure.isValidBiome` rejected the stub position (`Structure.b` 239).
    BiomeGate,
    /// The kernel raised on a template, pool, processor or NBT payload.
    GenerationError,
}

impl JigsawRefusalReason {
    /// Every reason. The counter array length and `index` both derive from this
    /// list, so a new variant cannot silently share another reason's counter.
    const ALL: [Self; 7] = [
        Self::DefinitionsUnavailable,
        Self::UnknownStructure,
        Self::MissingStartPool,
        Self::EmptyStartElement,
        Self::StartJigsawMissing,
        Self::BiomeGate,
        Self::GenerationError,
    ];

    fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|&reason| reason == self)
            .unwrap_or(Self::ALL.len() - 1)
    }

    /// Stable, greppable name for the trace stream and the counter summary.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::DefinitionsUnavailable => "definitions_unavailable",
            Self::UnknownStructure => "unknown_structure",
            Self::MissingStartPool => "missing_start_pool",
            Self::EmptyStartElement => "empty_start_element",
            Self::StartJigsawMissing => "start_jigsaw_missing",
            Self::BiomeGate => "biome_gate",
            Self::GenerationError => "generation_error",
        }
    }
}

const JIGSAW_REFUSAL_KINDS: usize = JigsawRefusalReason::ALL.len();

static JIGSAW_REFUSALS: [std::sync::atomic::AtomicU64; JIGSAW_REFUSAL_KINDS] =
    [const { std::sync::atomic::AtomicU64::new(0) }; JIGSAW_REFUSAL_KINDS];

/// Record one refusal and, when tracing, print structure, chunk, running count and
/// the sampled detail (biome, anchor name, failing pool). Returns the reason's total.
fn record_jigsaw_refusal(
    reason: JigsawRefusalReason,
    structure: &str,
    cx: i32,
    cz: i32,
    detail: &str,
) -> u64 {
    let count =
        JIGSAW_REFUSALS[reason.index()].fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if jigsaw_trace() {
        eprintln!(
            "SPIPE jigsaw refuse reason={} structure={structure} chunk=({cx},{cz}) count={count} {detail}",
            reason.label()
        );
    }
    count
}

/// Cumulative refusal counts, one entry per reason. Read by the trace summary and by
/// the unit tests: a refusal nothing can read is another silent drop.
pub(crate) fn jigsaw_refusal_counts() -> [(JigsawRefusalReason, u64); JIGSAW_REFUSAL_KINDS] {
    JigsawRefusalReason::ALL.map(|reason| {
        (
            reason,
            JIGSAW_REFUSALS[reason.index()].load(std::sync::atomic::Ordering::Relaxed),
        )
    })
}

/// One-line `reason=count` summary of every non-zero counter.
fn jigsaw_refusal_summary() -> String {
    let mut out = String::new();
    for (reason, count) in jigsaw_refusal_counts() {
        if count == 0 {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(reason.label());
        out.push('=');
        out.push_str(&count.to_string());
    }
    out
}

/// `Structure.isValidBiome`'s answer plus the biome it sampled, so a refused
/// candidate can name the biome instead of dropping silently.
struct BiomeGateVerdict {
    allowed: bool,
    biome: Option<String>,
}

trait JigsawWorld {
    fn heightmap(&mut self, x: i32, z: i32, kind: HeightmapKind) -> i32;
    /// Noise biome at the stub (`QuartPos.fromBlock` of each block coordinate) tested
    /// against the structure's biome set — `Structure.isValidBiome` (`ejr.a` 152-177,
    /// reached from `Structure.findValidGenerationPoint` at line 239).
    fn biome_gate(&mut self, x: i32, y: i32, z: i32) -> BiomeGateVerdict;
}

#[cfg(all(test, megu_vanilla_data))]
struct TestJigsawWorld {
    flat_top: i32,
}

#[cfg(all(test, megu_vanilla_data))]
impl JigsawWorld for TestJigsawWorld {
    fn heightmap(&mut self, _x: i32, _z: i32, _kind: HeightmapKind) -> i32 {
        self.flat_top
    }

    fn biome_gate(&mut self, _x: i32, _y: i32, _z: i32) -> BiomeGateVerdict {
        BiomeGateVerdict {
            allowed: true,
            biome: None,
        }
    }
}

struct LiveJigsawWorld<'a> {
    g: &'a mut Gen,
    allowed_biomes: &'a HashSet<String>,
}

impl JigsawWorld for LiveJigsawWorld<'_> {
    fn heightmap(&mut self, x: i32, z: i32, kind: HeightmapKind) -> i32 {
        match kind {
            HeightmapKind::OceanFloor | HeightmapKind::OceanFloorWg => self.g.top_oc(x, z),
            _ => self.g.top_ws(x, z),
        }
    }

    fn biome_gate(&mut self, x: i32, y: i32, z: i32) -> BiomeGateVerdict {
        // One sample per candidate: `validBiome.test(biomeSource.getNoiseBiome(...))`.
        // An empty biome set is "matches all" and costs no sample, as before.
        if self.allowed_biomes.is_empty() {
            return BiomeGateVerdict {
                allowed: true,
                biome: None,
            };
        }
        let biome = self.g.biome_name_at(x, y, z);
        let allowed = biome
            .as_ref()
            .is_some_and(|name| self.allowed_biomes.contains(name));
        BiomeGateVerdict { allowed, biome }
    }
}

#[expect(clippy::too_many_arguments, reason = "preserve the established placement and simulation call signature")]
fn generate_pieces_with_hm<D: JigsawData, W: JigsawWorld>(
    repo: &mut D,
    world: &mut W,
    structure: &JigsawStructure,
    structure_id: &str,
    seed: i64,
    cx: i32,
    cz: i32,
    dim_min_y: i32,
    dim_max_y_excl: i32,
    reg: &BReg,
) -> Result<Option<(Pos, Vec<JigsawPiece>)>, String> {
    let mut gen_rng = Lcg::for_large_feature(seed as u64, cx, cz);
    let sampled_y = structure
        .start_height
        .sample(dim_min_y, dim_max_y_excl, &mut gen_rng);
    let start_pos = (cx << 4, sampled_y, cz << 4);

    let mut alias_map = HashMap::new();
    if !structure.pool_aliases.is_empty() {
        let factory_seed = Lcg::new(seed as u64).next_i64();
        let mut alias_rng =
            Lcg::new((hash_block_pos(start_pos.0, start_pos.1, start_pos.2) ^ factory_seed) as u64);
        for binding in &structure.pool_aliases {
            binding.apply(&mut alias_rng, &mut alias_map);
        }
    }
    let lookup_pool = |raw: &str| -> String {
        let n = ns_name(raw);
        alias_map.get(&n).cloned().unwrap_or(n)
    };

    let start_pool_id = lookup_pool(&structure.start_pool);
    let Some(start_pool) = repo.pool(&start_pool_id).cloned() else {
        record_jigsaw_refusal(
            JigsawRefusalReason::MissingStartPool,
            structure_id,
            cx,
            cz,
            &format!("start_pool={start_pool_id}"),
        );
        return Ok(None);
    };

    let start_rot = Rotation::from_index(gen_rng.next_bound(4) as u8).unwrap();
    let start_el = start_pool.get_random_template(&mut gen_rng);
    if matches!(start_el, PoolElement::Empty) {
        // Vanilla: `startPoolElement == EmptyPoolElement.INSTANCE` -> `Optional.empty()`,
        // with no log line of its own (`addPieces` 93-104). Named here instead.
        record_jigsaw_refusal(
            JigsawRefusalReason::EmptyStartElement,
            structure_id,
            cx,
            cz,
            &format!("start_pool={start_pool_id}"),
        );
        return Ok(None);
    }

    let delta = if let Some(jigsaw_name) = &structure.start_jigsaw_name {
        let jigsaws = element_shuffled_jigsaws(repo, &start_el, start_pos, start_rot, &mut gen_rng, reg)?;
        let mut found = None;
        for j in jigsaws {
            if j.has_nbt && !j.name.is_empty() && j.name.as_ref() == jigsaw_name.as_str() {
                found = Some(j.pos);
                break;
            }
        }
        let Some(found_pos) = found else {
            // Vanilla logs `No starting jigsaw {} found in start pool {}` and returns
            // `Optional.empty()` (`addPieces` 138-180); this is the only anchor-based
            // start in the vanilla datapack (`minecraft:city_anchor`).
            record_jigsaw_refusal(
                JigsawRefusalReason::StartJigsawMissing,
                structure_id,
                cx,
                cz,
                &format!("start_jigsaw_name={jigsaw_name} start_pool={start_pool_id}"),
            );
            return Ok(None);
        };
        (
            found_pos.0 - start_pos.0,
            found_pos.1 - start_pos.1,
            found_pos.2 - start_pos.2,
        )
    } else {
        (0, 0, 0)
    };

    let piece_pos = (
        start_pos.0 - delta.0,
        start_pos.1 - delta.1,
        start_pos.2 - delta.2,
    );
    let piece_bb = element_bounding_box(repo, &start_el, piece_pos, start_rot, reg)?;
    let mut start_piece = JigsawPiece {
        element: start_el.clone(),
        pos: piece_pos,
        gld: start_el.ground_level_delta(),
        rot: start_rot,
        bb: piece_bb,
        liquid_settings: structure.liquid_settings,
        junctions: Vec::new(),
    };

    let center_x = (piece_bb[3] + piece_bb[0]) / 2;
    let center_z = (piece_bb[5] + piece_bb[2]) / 2;
    let target_y = if let Some(hm_kind) = structure.project_start_to_heightmap {
        start_pos.1 + world.heightmap(center_x, center_z, hm_kind)
    } else {
        piece_pos.1
    };
    let anchor_y = piece_bb[1] + start_piece.gld;
    start_piece.move_by(0, target_y - anchor_y, 0);
    let center_y = target_y + delta.1;
    let stub = (center_x, center_y, center_z);

    // `Structure.findValidGenerationPoint` filters the stub through `isValidBiome`:
    // the noise biome at `QuartPos.fromBlock(stub)` against the structure's biomes.
    // For `ancient_city` that stub is `y = -27` (the `city_anchor`), i.e. deep_dark's
    // quart `-7` - not the surface biome and not the chunk centre at sea level.
    let gate = world.biome_gate(center_x, center_y, center_z);
    if !gate.allowed {
        record_jigsaw_refusal(
            JigsawRefusalReason::BiomeGate,
            structure_id,
            cx,
            cz,
            &format!(
                "stub=({center_x},{center_y},{center_z}) biome={}",
                gate.biome.as_deref().unwrap_or("<unknown>")
            ),
        );
        return Ok(None);
    }

    // `Placer.tryPlacingChildren` always walks the root's jigsaws: pool templates are
    // gated on `depth != maxDepth` (`ekv$b` 379-411) but fallback templates are added
    // unconditionally (`ekv$b` 412-436), so `size: 0` still attaches the root's
    // fallback children. Returning early here skipped them entirely.
    let mut pieces = vec![start_piece];

    let max_d = structure.max_distance_from_center;
    let (pad_bottom, pad_top) = structure.dimension_padding;
    let outer_aabb = Aabb {
        min_x: (center_x - max_d) as f64,
        min_y: (center_y - max_d).max(dim_min_y + pad_bottom) as f64,
        min_z: (center_z - max_d) as f64,
        max_x: (center_x + max_d + 1) as f64,
        max_y: (center_y + max_d + 1).min(dim_max_y_excl - pad_top) as f64,
        max_z: (center_z + max_d + 1) as f64,
    };
    let mut root_shape = FreeShape::from_aabb(outer_aabb);
    root_shape.cut_out(Aabb::of_bb(pieces[0].bb));

    // Placer::tryPlacingChildren runs on root piece then queued pieces
    #[derive(Clone)]
    enum ShapeSlot {
        Root,
        Local(usize), // index into local_shapes
    }
    let mut local_shapes: Vec<Option<FreeShape>> = Vec::new();
    let mut queue: PriorityQueue<(usize, ShapeSlot, i32)> = PriorityQueue::new();
    let mut pool_max_memo: HashMap<String, i32> = HashMap::new();

    let mut try_place_children =
        |parent_idx: usize,
         parent_shape_slot: ShapeSlot,
         depth: i32,
         pieces: &mut Vec<JigsawPiece>,
         root_shape: &mut FreeShape,
         local_shapes: &mut Vec<Option<FreeShape>>,
         queue: &mut PriorityQueue<(usize, ShapeSlot, i32)>,
         world: &mut W|
         -> Result<(), String> {
            let (parent_element, parent_pos, parent_bb, parent_gld, parent_rot) = {
                let p = &pieces[parent_idx];
                (p.element.clone(), p.pos, p.bb, p.gld, p.rot)
            };
            let parent_rigid = parent_element.projection() == Projection::Rigid;
            let parent_min_y = parent_bb[1];
            let parent_jigsaws =
                element_shuffled_jigsaws(repo, &parent_element, parent_pos, parent_rot, &mut gen_rng, reg)?;
            let parent_children_idx = local_shapes.len();
            local_shapes.push(None);

            for p_jig in parent_jigsaws {
                let p_front = p_jig.front;
                let p_jig_pos = p_jig.pos;
                let n = dir_normal(p_front);
                let target_pos = (p_jig_pos.0 + n.0, p_jig_pos.1 + n.1, p_jig_pos.2 + n.2);
                let parent_jig_rel_y = p_jig_pos.1 - parent_min_y;
                let mut cached_hm_k: i32 = -1;

                let pool_id = lookup_pool(&p_jig.pool);
                // Vanilla warns `Empty or non-existent pool: {}` and `Empty or
                // non-existent fallback pool: {}` here (`ekv$b` 169-326); this dropped
                // the jigsaw silently, which is indistinguishable from "nothing to
                // attach" in a capture log.
                let Some(pool) = repo.pool(&pool_id) else {
                    if jigsaw_trace() {
                        eprintln!("SPIPE jigsaw skip jigsaw-children: empty or non-existent pool {pool_id}");
                    }
                    continue;
                };
                if pool.templates.is_empty() && pool_id != "minecraft:empty" {
                    if jigsaw_trace() {
                        eprintln!("SPIPE jigsaw skip jigsaw-children: empty or non-existent pool {pool_id}");
                    }
                    continue;
                }
                let fallback_id = pool.fallback.clone();
                let Some(fallback) = repo.pool(&fallback_id) else {
                    if jigsaw_trace() {
                        eprintln!("SPIPE jigsaw skip jigsaw-children: empty or non-existent fallback pool {fallback_id}");
                    }
                    continue;
                };
                if fallback.templates.is_empty() && fallback_id != "minecraft:empty" {
                    if jigsaw_trace() {
                        eprintln!("SPIPE jigsaw skip jigsaw-children: empty or non-existent fallback pool {fallback_id}");
                    }
                    continue;
                }

                let use_local = bb_contains_pos(parent_bb, target_pos);
                let mut candidates = Vec::new();
                if depth != structure.max_depth {
                    candidates.extend(pool.get_shuffled_templates(&mut gen_rng));
                }
                candidates.extend(fallback.get_shuffled_templates(&mut gen_rng));

                let placement_priority = p_jig.placement_priority;

                'cand_loop: for cand_el in candidates {
                    if matches!(cand_el, PoolElement::Empty) {
                        break 'cand_loop;
                    }
                    let mut rots = [
                        Rotation::None,
                        Rotation::Clockwise90,
                        Rotation::Clockwise180,
                        Rotation::Counterclockwise90,
                    ];
                    util_shuffle(&mut rots, &mut gen_rng);
                    for cand_rot in rots {
                        let cand_jigs = element_shuffled_jigsaws(
                            repo,
                            &cand_el,
                            (0, 0, 0),
                            cand_rot,
                            &mut gen_rng,
                            reg,
                        )?;
                        let mut cand_zero_bb_and_exp: Option<(BBox, i32)> = None;

                        for cand_jig in &cand_jigs {
                            if !jigsaws_can_attach(&p_jig, cand_jig.as_ref()) {
                                continue;
                            }
                            let (cand_zero_bb, expansion) = match cand_zero_bb_and_exp {
                                Some(cached) => cached,
                                None => {
                                    let cand_zero_bb = element_bounding_box(
                                        repo,
                                        &cand_el,
                                        (0, 0, 0),
                                        cand_rot,
                                        reg,
                                    )?;
                                    let expansion = if structure.use_expansion_hack
                                        && bb_yspan(cand_zero_bb) <= 16
                                    {
                                        let mut best = 0i32;
                                        for cj in &cand_jigs {
                                            let cn = dir_normal(cj.front);
                                            let adj = (
                                                cj.pos.0 + cn.0,
                                                cj.pos.1 + cn.1,
                                                cj.pos.2 + cn.2,
                                            );
                                            if !bb_contains_pos(cand_zero_bb, adj) {
                                                continue;
                                            }
                                            let cj_pool_id = lookup_pool(&cj.pool);
                                            let s1 = pool_max_size_cached(
                                                repo,
                                                &cj_pool_id,
                                                reg,
                                                &mut pool_max_memo,
                                            )?;
                                            let s2 = if let Some(p) = repo.pool(&cj_pool_id) {
                                                let fb = p.fallback.clone();
                                                pool_max_size_cached(
                                                    repo,
                                                    &fb,
                                                    reg,
                                                    &mut pool_max_memo,
                                                )?
                                            } else {
                                                0
                                            };
                                            best = best.max(s1.max(s2));
                                        }
                                        best
                                    } else {
                                        0
                                    };
                                    cand_zero_bb_and_exp = Some((cand_zero_bb, expansion));
                                    (cand_zero_bb, expansion)
                                }
                            };
                            let cj_pos = cand_jig.pos;
                            let cand_offset = (
                                target_pos.0 - cj_pos.0,
                                target_pos.1 - cj_pos.1,
                                target_pos.2 - cj_pos.2,
                            );
                            let cand_bb_at_off = bb_move(
                                cand_zero_bb,
                                cand_offset.0,
                                cand_offset.1,
                                cand_offset.2,
                            );
                            let cand_bb_min_y = cand_bb_at_off[1];
                            let cand_rigid = cand_el.projection() == Projection::Rigid;
                            let cj_y = cj_pos.1;
                            let y_diff = parent_jig_rel_y - cj_y + n.1;
                            let child_anchor_y = if parent_rigid && cand_rigid {
                                parent_min_y + y_diff
                            } else {
                                if cached_hm_k == -1 {
                                    cached_hm_k = world.heightmap(
                                        p_jig_pos.0,
                                        p_jig_pos.2,
                                        HeightmapKind::WorldSurfaceWg,
                                    );
                                }
                                cached_hm_k - cj_y
                            };
                            let move_y = child_anchor_y - cand_bb_min_y;
                            let mut final_bb = bb_move(cand_bb_at_off, 0, move_y, 0);
                            let final_pos = (
                                cand_offset.0,
                                cand_offset.1 + move_y,
                                cand_offset.2,
                            );
                            if expansion > 0 {
                                let expand_by =
                                    (expansion + 1).max(final_bb[4] - final_bb[1]);
                                final_bb[4] = final_bb[4].max(final_bb[1] + expand_by);
                            }

                            let deflated = Aabb::of_bb(final_bb).deflate(0.25);
                            let blocked = if use_local {
                                let slot = local_shapes[parent_children_idx]
                                    .get_or_insert_with(|| FreeShape::from_aabb(Aabb::of_bb(parent_bb)));
                                slot.blocks_cand(&deflated)
                            } else {
                                match &parent_shape_slot {
                                    ShapeSlot::Root => root_shape.blocks_cand(&deflated),
                                    ShapeSlot::Local(idx) => local_shapes[*idx]
                                        .as_ref()
                                        .unwrap()
                                        .blocks_cand(&deflated),
                                }
                            };
                            if blocked {
                                continue;
                            }

                            let active_slot = if use_local {
                                local_shapes[parent_children_idx]
                                    .as_mut()
                                    .unwrap()
                                    .cut_out(Aabb::of_bb(final_bb));
                                ShapeSlot::Local(parent_children_idx)
                            } else {
                                match &parent_shape_slot {
                                    ShapeSlot::Root => root_shape.cut_out(Aabb::of_bb(final_bb)),
                                    ShapeSlot::Local(idx) => {
                                        local_shapes[*idx].as_mut().unwrap().cut_out(Aabb::of_bb(final_bb));
                                    }
                                }
                                parent_shape_slot.clone()
                            };

                            let child_gld = if cand_rigid {
                                parent_gld - y_diff
                            } else {
                                cand_el.ground_level_delta()
                            };

                            let junc_y = if parent_rigid {
                                parent_min_y + parent_jig_rel_y
                            } else if cand_rigid {
                                child_anchor_y + cj_y
                            } else {
                                if cached_hm_k == -1 {
                                    cached_hm_k = world.heightmap(
                                        p_jig_pos.0,
                                        p_jig_pos.2,
                                        HeightmapKind::WorldSurfaceWg,
                                    );
                                }
                                cached_hm_k + y_diff / 2
                            };

                            pieces[parent_idx]
                                .junctions
                                .push(crate::worldgen::BeardJunction {
                                    source_x: target_pos.0,
                                    source_ground_y: junc_y - parent_jig_rel_y + parent_gld,
                                    source_z: target_pos.2,
                                    delta_y: y_diff,
                                    rigid: cand_rigid,
                                });

                            let child_piece = JigsawPiece {
                                element: cand_el.clone(),
                                pos: final_pos,
                                gld: child_gld,
                                rot: cand_rot,
                                bb: final_bb,
                                liquid_settings: structure.liquid_settings,
                                junctions: vec![crate::worldgen::BeardJunction {
                                    source_x: p_jig_pos.0,
                                    source_ground_y: junc_y - cj_y + child_gld,
                                    source_z: p_jig_pos.2,
                                    delta_y: -y_diff,
                                    rigid: parent_rigid,
                                }],
                            };
                            let child_idx = pieces.len();
                            pieces.push(child_piece);
                            if depth < structure.max_depth {
                                queue.push((child_idx, active_slot, depth + 1), placement_priority);
                            }
                            break 'cand_loop;
                        }
                    }
                }
            }
            Ok(())
        };

    try_place_children(
        0,
        ShapeSlot::Root,
        0,
        &mut pieces,
        &mut root_shape,
        &mut local_shapes,
        &mut queue,
        world,
    )?;
    while let Some((piece_idx, slot, depth)) = queue.pop() {
        try_place_children(
            piece_idx,
            slot,
            depth,
            &mut pieces,
            &mut root_shape,
            &mut local_shapes,
            &mut queue,
            world,
        )?;
    }

    Ok(Some((stub, pieces)))
}

#[cfg(all(test, megu_vanilla_data))]
fn generate_pieces(
    repo: &mut DatapackRepo,
    structure: &JigsawStructure,
    seed: i64,
    cx: i32,
    cz: i32,
    flat_top: i32,
    reg: &BReg,
) -> Result<Vec<JigsawPiece>, String> {
    let mut world = TestJigsawWorld { flat_top };
    // The scene oracle is the Overworld: its start-height anchors resolve
    // against the Overworld window, as they did under the old constants.
    let dim = crate::worldgen::DimId::Overworld;
    generate_pieces_with_hm(
        repo,
        &mut world,
        structure,
        "<scene-oracle>",
        seed,
        cx,
        cz,
        dim.min_y(),
        dim.min_y() + dim.height(),
        reg,
    )?
    .map(|(_, pieces)| pieces)
    .ok_or_else(|| {
        format!(
            "jigsaw kernel refused the candidate: {}",
            jigsaw_refusal_summary()
        )
    })
}

pub(crate) fn generate_jigsaw_pieces_live(
    g: &mut Gen,
    struct_id: &str,
    allowed_biomes: &HashSet<String>,
    seed: u64,
    cx: i32,
    cz: i32,
    reg: &BReg,
) -> Option<(Pos, Vec<JigsawPiece>)> {
    let Some(defs) = live_jigsaw_defs(reg) else {
        record_jigsaw_refusal(
            JigsawRefusalReason::DefinitionsUnavailable,
            struct_id,
            cx,
            cz,
            "structure/template_pool/processor_list datapack load failed",
        );
        return None;
    };
    let Some(structure) = defs.structures.get(struct_id) else {
        record_jigsaw_refusal(
            JigsawRefusalReason::UnknownStructure,
            struct_id,
            cx,
            cz,
            "no minecraft:jigsaw structure definition with this id",
        );
        return None;
    };
    let mut repo = LiveJigsawRepo(defs);
    // `JigsawPlacement`'s root box is clamped by the level's build height
    // (`LevelHeightAccessor`), not by the noise settings: `dimension_padding` is padding
    // from the *world* top/bottom. The Nether's bastions keep their own 0..127 start
    // range either way, but the bound has to be the one vanilla uses so a padding change
    // cannot silently move a jigsaw start.
    let dim_min_y = g.world_min_y;
    let dim_max_y_excl = g.world_min_y + g.world_height;
    let mut world = LiveJigsawWorld { g, allowed_biomes };
    match generate_pieces_with_hm(
        &mut repo,
        &mut world,
        structure,
        struct_id,
        seed as i64,
        cx,
        cz,
        dim_min_y,
        dim_max_y_excl,
        reg,
    ) {
        Ok(res) => res,
        Err(e) => {
            record_jigsaw_refusal(JigsawRefusalReason::GenerationError, struct_id, cx, cz, &e);
            if crate::trace_env::env_flag!("SPIPE_TRACE") {
                eprintln!("SPIPE jigsaw {struct_id} ({cx},{cz}) error: {e}");
                eprintln!("SPIPE jigsaw refusals: {}", jigsaw_refusal_summary());
            }
            None
        }
    }
}

// ---------- Chunk placement (`StructureStart::placeInChunk`) ----------

#[cfg(all(test, megu_vanilla_data))]
fn scene_height(scene: &str, x: i32, z: i32) -> i32 {
    match scene {
        "sloped" => 60 + (x * 3 + z * 7).rem_euclid(9),
        "nether" => 120,
        _ => 64,
    }
}

#[cfg(all(test, megu_vanilla_data))]
fn scene_state(scene: &str, x: i32, y: i32, z: i32, reg: &BReg) -> u32 {
    let top = scene_height(scene, x, z);
    let stone = reg.state_of("minecraft:stone", None);
    let grass = reg.state_of("minecraft:grass_block", None);
    let water = reg.state_of("minecraft:water", None);
    let deepslate = reg.state_of("minecraft:deepslate", None);
    let netherrack = reg.state_of("minecraft:netherrack", None);
    let air = reg.state_of("minecraft:air", None);
    match scene {
        "flat" => if y < top { stone } else { air },
        "grass" | "sloped" => {
            if y < top - 1 {
                stone
            } else if y == top - 1 {
                grass
            } else {
                air
            }
        }
        "flooded" => {
            if y < 52 {
                stone
            } else if y < 64 {
                water
            } else {
                air
            }
        }
        "underground" => if y < 64 { deepslate } else { air },
        "nether" => if y < 120 { netherrack } else { air },
        other => panic!("unknown scene {other}"),
    }
}

enum JigsawTarget<'a, 'g> {
    #[cfg(all(test, megu_vanilla_data))]
    Scene {
        scene: &'a str,
        writes: &'a mut HashMap<Pos, u32>,
        gen: &'a mut crate::worldgen::Gen,
    },
    Live(&'a mut FC<'g>),
}

impl<'a, 'g> JigsawTarget<'a, 'g> {
    fn get_world(&mut self, p: Pos, #[cfg_attr(not(all(test, megu_vanilla_data)), allow(unused_variables))] reg: &BReg) -> u32 {
        match self {
            #[cfg(all(test, megu_vanilla_data))]
            Self::Scene { scene, writes, .. } => writes
                .get(&p)
                .copied()
                .unwrap_or_else(|| scene_state(scene, p.0, p.1, p.2, reg)),
            Self::Live(ctx) => ctx.get(p.0, p.1, p.2),
        }
    }

    fn live_ctx(&mut self) -> Option<&mut FC<'g>> {
        match self {
            #[cfg(all(test, megu_vanilla_data))]
            Self::Scene { .. } => None,
            Self::Live(ctx) => Some(&mut **ctx),
        }
    }

    fn set_world(&mut self, p: Pos, st: u32) {
        match self {
            #[cfg(all(test, megu_vanilla_data))]
            Self::Scene { writes, .. } => {
                writes.insert(p, st);
            }
            Self::Live(ctx) => {
                ctx.set(p.0, p.1, p.2, st);
            }
        }
    }

    fn gravity_surface(&mut self, kind: HeightmapKind, x: i32, z: i32) -> i32 {
        match self {
            #[cfg(all(test, megu_vanilla_data))]
            Self::Scene { scene, .. } => scene_height(scene, x, z),
            Self::Live(ctx) => ctx.heightmap(kind, x, z),
        }
    }
}

fn parse_final_state(raw: &str, reg: &BReg) -> Option<u32> {
    let raw = raw.trim();
    if let Some((name, rest)) = raw.split_once('[') {
        // `BlockStateParser.parse` (`JigsawReplacementProcessor` -> `egb.a` reads the block
        // name, then skips to the closing `]` and never looks at the rest of the string), so
        // a template property list terminated early still resolves. Measured:
        // `village/savanna/savanna_lamp_post_01.nbt` carries
        // `minecraft:acacia_fence[...west=false]]` (doubled bracket) and native places the
        // fence, while a strict `strip_suffix(']')` dropped it - village_savanna_s1 lost the
        // two lamp-post fences in chunk (0,0) and one each in (2,1)/(3,1).
        let props_str = rest.split_once(']').map(|(p, _)| p)?;
        let mut props = Vec::new();
        for pair in props_str.split(',').filter(|s| !s.is_empty()) {
            let (k, v) = pair.split_once('=')?;
            props.push((k.trim().to_owned(), v.trim().to_owned()));
        }
        reg.checked_state(name.trim(), &props)
    } else {
        reg.checked_state(raw, &[])
    }
}

/// `RandomizableContainer` implementors among the placed states.
///
/// This is the *draw* list, not the store list: native `setBlockEntityLootTable` spends a
/// `nextLong` for exactly these types, and a furnace is not one of them. `ContainerKind::for_block`
/// therefore stays a separate list — a furnace has a store and draws nothing — because merging
/// the two would either spend a draw the reference does not take or drop the furnace's contents.
///
/// DEBT (AGENTS.md exception): the membership is a class fact —
/// `blockEntity instanceof RandomizableContainerBlockEntity` — and none of the pinned
/// artifacts carries it. `block_entity_facts` keys types by state and `saveWithFullMetadata`
/// payload, `block_behaviour_facts` carries `blockEntityType` and `containerSlots`, and
/// neither column separates this set: a furnace (`containerSlots` 3) and a brewing stand
/// (5) are containers that spend no draw, while `decorated_pot` (1) and `hopper` (5) do.
/// The missing piece is one extractor column naming the `RandomizableContainer`
/// implementors (a `RandomizableContainerBlockEntity` instanceof probe in
/// `tools/block_entity_facts_from_jar.py`), not a different reading of what is there.
fn is_randomizable_container_be(name: &str) -> bool {
    matches!(
        name,
        "minecraft:chest"
            | "minecraft:trapped_chest"
            | "minecraft:barrel"
            | "minecraft:dispenser"
            | "minecraft:dropper"
            | "minecraft:hopper"
            | "minecraft:crafter"
            | "minecraft:decorated_pot"
            | "minecraft:shulker_box"
    ) || name.ends_with("_shulker_box")
}

fn can_place_water_liquid(reg: &BReg, st: u32) -> bool {
    let name = reg.name_of(st);
    if !reg.has_prop(name, "waterlogged") {
        return false;
    }
    if name.ends_with("_slab") && reg.get_prop(st, "type").as_deref() == Some("double") {
        return false;
    }
    true
}

/// `dbg_proc` is `JIGSAW_DBG_PROC`, read once per placement by the caller. The
/// gate sits inside the placement kernel's block×processor loop, so passing the
/// answer down keeps even the cached environment read out of that loop.
fn apply_processor(
    proc: &Processor,
    original: &BlockInfo,
    current: &mut BlockInfo,
    pivot: Pos,
    reg: &BReg,
    target: &mut JigsawTarget<'_, '_>,
    dbg_proc: bool,
) -> bool {
    match proc {
        Processor::BlockIgnore(names) => {
            let n = reg.name_of(current.state);
            if dbg_proc {
                eprintln!("  BI name={n} hit={}", names.iter().any(|x| x == n));
            }
            if names.iter().any(|x| x == n) {
                return false;
            }
        }
        Processor::JigsawReplacement => {
            if reg.name_of(current.state) == "minecraft:jigsaw" {
                if let Some(nbt) = &current.nbt {
                    let final_str = nbt_str(nbt, "final_state").unwrap_or_default();
                    let Some(st) = parse_final_state(&final_str, reg) else {
                        return false;
                    };
                    if reg.name_of(st) == "minecraft:structure_void" {
                        return false;
                    }
                    current.state = st;
                    current.nbt = None;
                }
            }
        }
        Processor::BlockRot { integrity, rottable } => {
            let eligible = match rottable {
                None => true,
                Some(RottableBlocks::Names(names)) => {
                    names.iter().any(|n| n == reg.name_of(original.state))
                }
                Some(RottableBlocks::Tag(tag)) => reg.in_tag(original.state, tag),
            };
            if eligible {
                let mut r = Lcg::new(hash_block_pos(current.pos.0, current.pos.1, current.pos.2) as u64);
                if r.next_f32() > *integrity {
                    return false;
                }
            }
        }
        Processor::Protected(tag) => {
            if reg.in_tag(target.get_world(current.pos, reg), tag) {
                return false;
            }
        }
        Processor::Rules(rules) => {
            let mut r = Lcg::new(hash_block_pos(current.pos.0, current.pos.1, current.pos.2) as u64);
            let existing = target.get_world(current.pos, reg);
            if let Some(rule) = rules.iter().find(|rule| {
                rule.input.matches(current.state, reg)
                    && rule.input.roll(&mut r)
                    && rule.location.matches(existing, reg)
                    && rule.location.roll(&mut r)
                    && rule.position.matches(current.pos, pivot, &mut r)
            }) {
                current.state = rule.output;
                let base_nbt = rule.output_nbt.clone().or_else(|| current.nbt.take());
                current.nbt = rule.modifier.apply(&mut r, base_nbt);
            }
        }
        Processor::Gravity { heightmap, offset } => {
            let surface = target.gravity_surface(*heightmap, current.pos.0, current.pos.2);
            current.pos.1 = surface.wrapping_add(*offset).wrapping_add(original.pos.1);
        }
        Processor::Capped { .. } => {}
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn place_single_or_legacy<D: JigsawData>(
    repo: &mut D,
    location: &str,
    processors_ref: &ProcessorRef,
    projection: Projection,
    override_ls: Option<LiquidSettings>,
    legacy: bool,
    piece_pos: Pos,
    start_center: Pos,
    rot: Rotation,
    clip: BBox,
    piece_ls: LiquidSettings,
    world_seed: i64,
    target: &mut JigsawTarget<'_, '_>,
    rng: &mut Xor,
    reg: &BReg,
) -> Result<(), String> {
    let list_procs = repo.resolve_processors(processors_ref)?;
    let tpl = repo.template(location, reg)?;
    if tpl.palettes.is_empty() || tpl.size.0 < 1 || tpl.size.1 < 1 || tpl.size.2 < 1 {
        return Ok(());
    }
    // `SinglePoolElement.getSettings` / `LegacySinglePoolElement.getSettings`, read from the
    // pinned 1.21.1 bytecode (`eky.a(dmm,ejj,end,Z)` + `ekw.a(...)`):
    //   single: addProcessor(BlockIgnoreProcessor.STRUCTURE_BLOCK)          -> `emu.b`
    //   legacy: removeProcessor(STRUCTURE_BLOCK); addProcessor(STRUCTURE_AND_AIR)  -> `emu.d`
    // `enp.a(enq)` appends and `enp.b(enq)` removes (`java/util/List.add` / `.remove`), so the
    // legacy air filter is appended **after** `JigsawReplacementProcessor` — a jigsaw block
    // whose `final_state` is `minecraft:air` is dropped rather than written. `emu.b` ignores
    // `minecraft:structure_block` only; `emu.d` ignores `minecraft:air` and
    // `minecraft:structure_block`.
    let mut processors = Vec::new();
    if !legacy {
        processors.push(Processor::BlockIgnore(vec![
            "minecraft:structure_block".to_owned(),
        ]));
    }
    processors.push(Processor::JigsawReplacement);
    processors.extend(list_procs);
    if projection == Projection::TerrainMatching {
        processors.push(Processor::Gravity {
            heightmap: HeightmapKind::WorldSurfaceWg,
            offset: -1,
        });
    }
    if legacy {
        // `Projection.getProcessors()` is appended before this, and `ekw.a(...)` appends
        // `STRUCTURE_AND_AIR` last: after `JigsawReplacement` has turned jigsaw blocks into
        // their `final_state` (often `minecraft:air`), every air cell is dropped.
        processors.push(Processor::BlockIgnore(vec![
            "minecraft:air".to_owned(),
            "minecraft:structure_block".to_owned(),
        ]));
    }

    // StructurePlaceSettings.getRandomPalette uses getRandom(piece_pos) when palettes.len() > 1
    let palette_idx = if tpl.palettes.len() > 1 {
        let mut r = Lcg::new(hash_block_pos(piece_pos.0, piece_pos.1, piece_pos.2) as u64);
        r.next_bound(tpl.palettes.len() as i32) as usize
    } else {
        0
    };
    let raw_blocks = &tpl.palettes[palette_idx];

    // Both vectors take at most one entry per palette cell, which is the exact
    // upper bound here.
    let mut kept_originals = Vec::with_capacity(raw_blocks.len());
    let mut processed = Vec::with_capacity(raw_blocks.len());
    // Read once per placement instead of once per block per processor: a raw
    // `std::env::var` at the block×processor site took the environ lock and
    // allocated a `String` in the placement kernel's innermost iteration.
    let dbg_proc = crate::trace_env::env_flag!("JIGSAW_DBG_PROC");
    for original in raw_blocks {
        let tp = transform_block(original.pos, Mirror::None, rot, (0, 0, 0));
        let mut current = original.clone();
        current.pos = (
            tp.0.wrapping_add(piece_pos.0),
            tp.1.wrapping_add(piece_pos.1),
            tp.2.wrapping_add(piece_pos.2),
        );
        let mut keep = true;
        for proc in &processors {
            if dbg_proc {
                if let Processor::BlockIgnore(names) = proc {
                    eprintln!(
                        "PROC legacy={legacy} state={} name={} ignores={:?}",
                        original.state,
                        reg.name_of(original.state),
                        names
                    );
                }
            }
            if !apply_processor(proc, original, &mut current, start_center, reg, target, dbg_proc) {
                keep = false;
                break;
            }
        }
        if keep {
            kept_originals.push(original);
            processed.push(current);
        }
    }

    // CappedProcessor second pass
    for proc in &processors {
        if let Processor::Capped { delegate, limit } = proc {
            if limit.max_inclusive() == 0 || processed.is_empty() {
                continue;
            }
            let factory_seed = Lcg::new(world_seed as u64).next_i64();
            let mut cap_rng = Lcg::new(
                (hash_block_pos(piece_pos.0, piece_pos.1, piece_pos.2) ^ factory_seed) as u64,
            );
            let cap = limit.sample(&mut cap_rng).min(processed.len() as i32);
            if cap < 1 {
                continue;
            }
            let mut indices: Vec<usize> = (0..processed.len()).collect();
            util_shuffle(&mut indices, &mut cap_rng);
            let mut replaced = 0i32;
            for idx in indices {
                if replaced >= cap {
                    break;
                }
                let curr = &processed[idx];
                let mut cand = curr.clone();
                if apply_processor(
                    delegate,
                    kept_originals[idx],
                    &mut cand,
                    start_center,
                    reg,
                    target,
                    dbg_proc,
                ) && (cand.pos != curr.pos || cand.state != curr.state || cand.nbt != curr.nbt)
                {
                    replaced += 1;
                    processed[idx] = cand;
                }
            }
        }
    }

    let effective_ls = override_ls.unwrap_or(piece_ls);
    let apply_waterlogging = effective_ls == LiquidSettings::ApplyWaterlogging;
    let mut fluid_sources: HashSet<Pos> = HashSet::new();
    let mut to_waterlog: Vec<Pos> = Vec::new();
    // One environment read per placement, not one per written block, and the
    // registry name lookup only when the trace is actually on.
    let dbg_air = crate::trace_env::env_flag!("JIGSAW_DBG_AIR");

    for info in processed {
        let p = info.pos;
        if !bb_contains_pos(clip, p) {
            continue;
        }
        if p.1 < clip[1] || p.1 > clip[4] {
            continue;
        }
        let existing_fluid_is_water_source = if apply_waterlogging {
            let ex = target.get_world(p, reg);
            reg.fluid_name(ex) == "minecraft:water"
        } else {
            false
        };
        let placed = transform_state(info.state, Mirror::None, rot).unwrap_or(info.state);
        if dbg_air && reg.name_of(placed) == "minecraft:air" {
            eprintln!(
                "AIRWRITE {},{},{} from {location} legacy={legacy} orig={} cur={} placed={}",
                p.0,
                p.1,
                p.2,
                info.state,
                info.state,
                placed
            );
        }
        // `SinglePoolElement` (`eky.a`) places via `StructureTemplate.placeInWorld` (`ent.a`)
        // -> `WorldGenRegion.setBlock` (`arb.a`), NOT `StructurePiece.placeBlock` (`ejv.a`).
        // `WorldGenRegion.setBlock` only calls `markPosForPostprocessing` when
        // `BlockState.hasPostProcess` (`dtb.q`) is true, never for `StructurePiece.SHAPE_CHECK_BLOCKS`
        // (`iron_bars`, fences, torches, ladders). Marking them here caused `postprocess_shape_marks`
        // to connect `trail_ruins/buildings/large_room_1` `iron_bars` at `(-442, 53..54, 731)` to
        // exterior stone (`west=false -> west=true`).
        target.set_world(p, placed);

        if let Some(nbt) = info.nbt.as_ref() {
            let bname = reg.name_of(placed);
            let kind = crate::generation_context::ContainerKind::for_block(bname);
            // `RandomizableContainer.setBlockEntityLootTable` consumes a `nextLong` only for a
            // block entity that implements the interface, and which ones do is decided by the
            // placed state, not by the template's tag. A furnace block entity is not a
            // `RandomizableContainer` in 1.21.1, so it draws nothing; `then` keeps that draw
            // out of the stream rather than spending it. The draw is taken for the same states
            // and in the same order as before, which `tests/data/jigsaw_structures_1211.tsv`
            // pins through its `rng_after` column.
            let loot_seed = is_randomizable_container_be(bname).then(|| rng.next_i64_legacy());
            let loot_table = nbt_str(nbt, "LootTable");
            if let Some(ctx) = target.live_ctx() {
                let brushable_loot = matches!(
                    bname,
                    "minecraft:suspicious_sand" | "minecraft:suspicious_gravel"
                ) && loot_table.is_some();
                if matches!(bname, "minecraft:trial_spawner" | "minecraft:vault") {
                    // Trial spawner / vault NBT is data-driven configuration
                    // (`normal_config`/`ominous_config`/`spawn_potentials`,
                    // `config`/`shared_data`): carry it verbatim so a generated
                    // trial chamber spawns its configured mobs instead of an
                    // inert default block entity.
                    match Template::staged_payload(nbt, placed, reg) {
                        Ok(payload) => {
                            ctx.payloads.push((p, payload));
                        }
                        Err(reason) => {
                            if crate::trace_env::env_flag!("SPIPE_PAYLOAD") {
                                eprintln!("SPIPE_PAYLOAD jigsaw {bname} @ {p:?} refused: {reason}");
                            }
                        }
                    }
                } else if brushable_loot {
                    match Template::staged_payload(nbt, placed, reg) {
                        Ok(payload) => {
                            ctx.payloads.push((p, payload));
                        }
                        Err(reason) => {
                            if crate::trace_env::env_flag!("SPIPE_PAYLOAD") {
                                eprintln!("SPIPE_PAYLOAD jigsaw {bname} @ {p:?} refused: {reason}");
                            }
                        }
                    }
                } else if Template::saved_record_is_template(bname) {
                    // A banner, a brewing stand or a comparator saves exactly the
                    // compound its template stores (`patterns`/`components`,
                    // `BrewTime`/`Fuel`/`Items`, `OutputSignal`), so the record IS the
                    // payload. Without this arm a pillager outpost's ominous banners and
                    // a village/igloo brewing stand saved as bare defaults.
                    match Template::staged_payload(nbt, placed, reg) {
                        Ok(payload) => {
                            ctx.payloads.push((p, payload));
                        }
                        Err(reason) => {
                            if crate::trace_env::env_flag!("SPIPE_PAYLOAD") {
                                eprintln!("SPIPE_PAYLOAD jigsaw {bname} @ {p:?} refused: {reason}");
                            }
                        }
                    }
                } else if let Some(table) = loot_table {
                    let table = ns_name(&table);
                    // The store is decided BEFORE anything can refuse the state: a
                    // furnace/blast_furnace/smoker carries its loot in `furnaces()`, so it must
                    // not fall through the "no store for this kind" arm below it.
                    match kind {
                        Some(kind) => {
                            let seed = loot_seed.or_else(|| nbt_long(nbt, "LootTableSeed"));
                            // A decorated pot's `sherds` ride along with its table: the
                            // store keeps the one slot, the saved record keeps the pattern
                            // list (`dqx.b` writes `sherds`, then the table, then `item`).
                            let record = Template::record_residual(nbt);
                            ctx.push_loot_container(p, kind, table, seed, record);
                        }
                        None => {
                            if crate::trace_env::env_flag!("SPIPE_PAYLOAD") {
                                eprintln!("SPIPE_PAYLOAD jigsaw {bname} @ {p:?} table={table}");
                            }
                        }
                    }
                } else if kind.is_some() {
                    // Container `Items` (bastion blast furnaces, village furnaces and chests).
                    // `LootTable` wins over `Items` above because a container still holding a
                    // table saves the table INSTEAD of its items; the decoder is the template
                    // path's, so one owner reads both pipelines' container NBT.
                    match Template::staged_payload(nbt, placed, reg) {
                        Ok(payload) => ctx.payloads.push((p, payload)),
                        Err(reason) => {
                            if crate::trace_env::env_flag!("SPIPE_PAYLOAD") {
                                eprintln!("SPIPE_PAYLOAD jigsaw {bname} @ {p:?} refused: {reason}");
                            }
                        }
                    }
                } else if bname == "minecraft:spawner" {
                    let entity_id = nbt
                        .get("SpawnData")
                        .and_then(|d| d.get("entity"))
                        .and_then(|e| nbt_str(e, "id"))
                        .map(|s| ns_name(&s));
                    if let Some(entity_id) = entity_id {
                        ctx.push_spawner(p, &entity_id);
                    }
                }
            }
        }

        if apply_waterlogging {
            if reg.fluid_name(placed) == "minecraft:water" {
                fluid_sources.insert(p);
            } else if can_place_water_liquid(reg, placed) {
                if existing_fluid_is_water_source {
                    let wl = reg.with_prop(placed, "waterlogged", "true");
                    target.set_world(p, wl);
                } else {
                    to_waterlog.push(p);
                }
            }
        }
    }

    if apply_waterlogging && !to_waterlog.is_empty() {
        const DIRS: [Pos; 5] = [(0, 1, 0), (0, 0, -1), (1, 0, 0), (0, 0, 1), (-1, 0, 0)];
        let mut changed = true;
        while changed {
            changed = false;
            let mut next_pending = Vec::with_capacity(to_waterlog.len());
            for p in to_waterlog {
                let st = target.get_world(p, reg);
                if reg.fluid_name(st) == "minecraft:water" {
                    continue;
                }
                let mut found_source = false;
                for d in DIRS {
                    let nb = (p.0 + d.0, p.1 + d.1, p.2 + d.2);
                    if fluid_sources.contains(&nb) {
                        continue;
                    }
                    let nb_st = target.get_world(nb, reg);
                    if reg.fluid_name(nb_st) == "minecraft:water" {
                        found_source = true;
                        break;
                    }
                }
                if found_source && can_place_water_liquid(reg, st) {
                    let wl = reg.with_prop(st, "waterlogged", "true");
                    target.set_world(p, wl);
                    changed = true;
                } else {
                    next_pending.push(p);
                }
            }
            to_waterlog = next_pending;
        }
    }

    if let Some(ctx) = target.live_ctx() {
        // No shape pass here, and none over the `Scene` target either: a jigsaw pool
        // element places with `StructurePlaceSettings.setKnownShape(true)`
        // (`SinglePoolElement.getSettings`, `eky.a(dmm,ejj,end,Z)`: `iconst_1` then
        // `enp.b:(Z)Lenp`, the setter of field `j` that `enp.h` reads back), and
        // `StructureTemplate.placeInWorld` gates BOTH passes on `!getKnownShape()`
        // (`ent.a`: `enp.h()` then `ifne` past the exposed-face loop at
        // `updateShapeAtEdge`, and again past the per-cell
        // `Block.updateFromNeighbourShapes` call). Villages are the visible case: a
        // farm template writes `wheat`/`carrots`/`potatoes` on `farmland`, and
        // `CropBlock.canSurvive` (`dht.a(dtc,dcz,jd)`: `getRawBrightness(pos,0) >= 8`
        // then `BushBlock.canSurvive`) answers false in a FEATURES-stage chunk, whose
        // light engine has not run, so running the pass deleted all 53 crops the
        // pinned server keeps. Earlier procedural `StructurePiece.placeBlock` (`ejv.a`)
        // pieces still file their own `SHAPE_CHECK_BLOCKS` marks for
        // `LevelChunk.postProcessGeneration`, whereas `SinglePoolElement` (`eky.a`) /
        // `StructureTemplate.placeInWorld` (`ent.a`) writes via `WorldGenRegion.setBlock`
        // (`arb.a`) and never marks `SHAPE_CHECK_BLOCKS`.
        let placement = crate::structure_template::Placement {
            origin: piece_pos,
            pivot: (0, 0, 0),
            mirror: Mirror::None,
            rotation: rot,
        };
        let placed_entities = tpl.transformed_entities(placement)?;
        for (info, placed_entity) in tpl.entities.iter().zip(placed_entities) {
            let block_pos = placed_entity.block_pos;
            if !bb_contains_pos(clip, block_pos) {
                continue;
            }
            let id = ns_name(&placed_entity.id);
            if id == "minecraft:item_frame" || id == "minecraft:glow_item_frame" {
                // A hanging entity owns no free position: it hangs in the block the
                // template names, faced by its own `Facing` rotated with the piece.
                if let Some(hanging) =
                    crate::structure_template::hanging_spawn(&info.nbt, Mirror::None, rot)
                {
                    ctx.push_item_frame(
                        block_pos,
                        id == "minecraft:glow_item_frame",
                        hanging.facing,
                        hanging.item,
                    );
                    continue;
                }
                // A frame whose `Facing` is missing or vertical is not a hanging spawn
                // this payload can express; `loadEntityRecursive` would answer empty
                // for it too. Traced so the drop is never assumed.
                if crate::trace_env::env_flag!("SPIPE_PAYLOAD") {
                    eprintln!("SPIPE_PAYLOAD unrouted jigsaw frame {id} at {block_pos:?}");
                }
                continue;
            }
            if id == "minecraft:painting" {
                // `HangingEntity` covers paintings too, but a painting's identity is its
                // `variant`, which no payload carries: `ItemFrame` holds `glow`/`facing`/
                // `item` only, so staging a painting through it would place a bare frame.
                // `minecraft:armor_stand` is NOT in this class and must not be filtered
                // here: it is an ordinary placed entity whose `ArmorItems`/`Pose` are its
                // own compound, so it routes through the entity seam like any other.
                if crate::trace_env::env_flag!("SPIPE_PAYLOAD") {
                    eprintln!("SPIPE_PAYLOAD unrouted jigsaw entity {id} at {block_pos:?}");
                }
                continue;
            }
            // `StructureTemplate.placeEntities` constructs the entity from the record's
            // own compound, so the piece's `ArmorItems`, `VillagerData`, `CannotHunt`, ...
            // ride the payload to the runtime instead of stopping at this seam.
            ctx.push_entity_with_nbt(
                &id,
                placed_entity.pos,
                placed_entity.yaw,
                crate::structure_template::entity_nbt_bytes(&id, &info.nbt),
            );
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn place_element<D: JigsawData>(
    repo: &mut D,
    element: &PoolElement,
    piece_pos: Pos,
    start_center: Pos,
    rot: Rotation,
    clip: BBox,
    piece_ls: LiquidSettings,
    world_seed: i64,
    target: &mut JigsawTarget<'_, '_>,
    rng: &mut Xor,
    reg: &BReg,
) -> Result<(), String> {
    match element {
        PoolElement::Empty => Ok(()),
        PoolElement::Single {
            location,
            processors,
            projection,
            override_liquid_settings,
        } => place_single_or_legacy(
            repo,
            location,
            processors,
            *projection,
            *override_liquid_settings,
            false,
            piece_pos,
            start_center,
            rot,
            clip,
            piece_ls,
            world_seed,
            target,
            rng,
            reg,
        ),
        PoolElement::LegacySingle {
            location,
            processors,
            projection,
            override_liquid_settings,
        } => place_single_or_legacy(
            repo,
            location,
            processors,
            *projection,
            *override_liquid_settings,
            true,
            piece_pos,
            start_center,
            rot,
            clip,
            piece_ls,
            world_seed,
            target,
            rng,
            reg,
        ),
        PoolElement::Feature { feature, .. } => match target {
            #[cfg(all(test, megu_vanilla_data))]
            JigsawTarget::Scene { scene, writes, gen } => {
                let (world_min_y, world_max_y) =
                    (gen.world_min_y, gen.world_min_y + gen.world_height - 1);
                let mut ctx = FC::new(gen);
                ctx.test_default_air = true;
                ctx.test_biome("minecraft:plains");
                let r = 16;
                for x in (piece_pos.0 - r)..=(piece_pos.0 + r) {
                    for z in (piece_pos.2 - r)..=(piece_pos.2 + r) {
                        let top = scene_height(scene, x, z);
                        ctx.test_frozen_height(HeightmapKind::WorldSurfaceWg, x, z, top);
                        ctx.test_frozen_height(HeightmapKind::OceanFloorWg, x, z, top);
                        let y_lo = (top - 8).min(piece_pos.1 - 8).max(world_min_y);
                        let y_hi = (top + 2).max(piece_pos.1 + 8).min(world_max_y);
                        for y in y_lo..=y_hi {
                            let st = scene_state(scene, x, y, z, reg);
                            if st != 0 {
                                ctx.test_base_cell((x, y, z), st);
                            }
                        }
                    }
                }
                for (&p, &st) in writes.iter() {
                    if (p.0 - piece_pos.0).abs() <= r && (p.2 - piece_pos.2).abs() <= r {
                        ctx.wr.insert(p, st);
                    }
                }
                let ok = gen_placed_feature_by_name(feature, &mut ctx, rng, piece_pos);
                if !ok {
                    return Err(format!("unknown placed feature in FeaturePoolElement: {feature}"));
                }
                for (p, st) in ctx.wr {
                    writes.insert(p, st);
                }
                Ok(())
            }
            JigsawTarget::Live(ctx) => {
                let ok = gen_placed_feature_by_name(feature, ctx, rng, piece_pos);
                if !ok {
                    return Err(format!("unknown placed feature in FeaturePoolElement: {feature}"));
                }
                Ok(())
            }
        },
        PoolElement::List { elements, .. } => {
            for sub in elements {
                place_element(
                    repo,
                    sub,
                    piece_pos,
                    start_center,
                    rot,
                    clip,
                    piece_ls,
                    world_seed,
                    target,
                    rng,
                    reg,
                )?;
            }
            Ok(())
        }
    }
}

pub(crate) fn place_jigsaw_chunk_live(
    ctx: &mut FC<'_>,
    pieces: &[JigsawPiece],
    world_seed: i64,
    rng: &mut Xor,
    clip: BBox,
    reg: &BReg,
) -> Result<(), String> {
    if pieces.is_empty() {
        return Ok(());
    }
    let Some(defs) = live_jigsaw_defs(reg) else {
        return Err("jigsaw definitions failed to load".into());
    };
    let mut repo = LiveJigsawRepo(defs);
    let first_bb = pieces[0].bb;
    let start_center = (
        first_bb[0] + (first_bb[3] - first_bb[0] + 1) / 2,
        first_bb[1],
        first_bb[2] + (first_bb[5] - first_bb[2] + 1) / 2,
    );
    let mut target = JigsawTarget::Live(ctx);
    for piece in pieces {
        if jigsaw_bb_intersects(piece.bb, clip) {
            place_element(
                &mut repo,
                &piece.element,
                piece.pos,
                start_center,
                piece.rot,
                clip,
                piece.liquid_settings,
                world_seed,
                &mut target,
                rng,
                reg,
            )?;
        }
    }
    Ok(())
}

#[cfg(all(test, megu_vanilla_data))]
fn decoration_rng(seed: i64, cx: i32, cz: i32) -> Xor {
    let mut r = Xor::seed_worldgen(seed as u64);
    let l = r.next_i64_legacy() | 1;
    let m = r.next_i64_legacy() | 1;
    let bx = (cx << 4) as i64;
    let bz = (cz << 4) as i64;
    let deco = bx.wrapping_mul(l).wrapping_add(bz.wrapping_mul(m)) ^ seed;
    Xor::seed_worldgen(deco as u64)
}

#[cfg(all(test, megu_vanilla_data))]
#[expect(clippy::too_many_arguments, reason = "preserve the established placement and simulation call signature")]
fn place_chunk(
    repo: &mut DatapackRepo,
    pieces: &[JigsawPiece],
    world_seed: i64,
    cx: i32,
    cz: i32,
    scene: &str,
    gen: &mut crate::worldgen::Gen,
    reg: &BReg,
) -> Result<(usize, String, i64, String), String> {
    let clip: BBox = [
        cx << 4,
        gen.world_min_y,
        cz << 4,
        (cx << 4) + 15,
        gen.world_min_y + gen.world_height - 1,
        (cz << 4) + 15,
    ];
    let first_bb = pieces[0].bb;
    let start_center = (
        first_bb[0] + (first_bb[3] - first_bb[0] + 1) / 2,
        first_bb[1],
        first_bb[2] + (first_bb[5] - first_bb[2] + 1) / 2,
    );
    let mut rng = decoration_rng(world_seed, cx, cz);
    let mut writes: HashMap<Pos, u32> = HashMap::new();
    let mut target = JigsawTarget::Scene {
        scene,
        writes: &mut writes,
        gen,
    };

    for piece in pieces {
        if jigsaw_bb_intersects(piece.bb, clip) {
            place_element(
                repo,
                &piece.element,
                piece.pos,
                start_center,
                piece.rot,
                clip,
                piece.liquid_settings,
                world_seed,
                &mut target,
                &mut rng,
                reg,
            )?;
        }
    }

    let mut entries: Vec<(Pos, u32)> = writes.into_iter().collect();
    entries.sort_by_key(|a| a.0);
    let mut buf = String::new();
    for ((x, y, z), st) in &entries {
        buf.push_str(&format!("{x},{y},{z}={}\n", reg.canonical_state(*st)));
    }
    let w_sha = hex(&sha256(buf.as_bytes()));
    let rng_after = rng.next_i64_legacy();
    Ok((entries.len(), w_sha, rng_after, buf))
}

/// One block emitted by live `C2S_JIGSAW_GENERATE` expansion.
#[derive(Clone, Debug)]
pub(crate) struct LiveJigsawPlacedBlock {
    pub(crate) pos: Pos,
    pub(crate) state: u32,
    pub(crate) nbt: Option<Tag>,
}

/// Vanilla `JigsawStructure.MAX_DEPTH` (`20`) and `JigsawPlacement.generateJigsaw`
/// search radius (`128`), with defensive caps on total pieces and emitted blocks.
const LIVE_JIGSAW_MAX_DEPTH: i32 = 20;
const LIVE_JIGSAW_MAX_DISTANCE: i32 = 128;
const LIVE_JIGSAW_MAX_PIECES: usize = 256;
const LIVE_JIGSAW_MAX_BLOCKS: usize = 200_000;

/// Front-face step offset of a `minecraft:jigsaw` block state (`JigsawBlock.getFrontFacing`).
pub(crate) fn jigsaw_block_front_offset(state: u32, reg: &BReg) -> Pos {
    let (front, _) = jigsaw_front_top(state, reg);
    dir_normal(front)
}

fn collect_live_element_blocks<D: JigsawData>(
    repo: &mut D,
    el: &PoolElement,
    pos: Pos,
    rot: Rotation,
    keep_jigsaws: bool,
    reg: &BReg,
    out: &mut Vec<LiveJigsawPlacedBlock>,
) -> Result<(), String> {
    match el {
        PoolElement::Empty | PoolElement::Feature { .. } => Ok(()),
        PoolElement::List { elements, .. } => {
            for child in elements {
                collect_live_element_blocks(repo, child, pos, rot, keep_jigsaws, reg, out)?;
            }
            Ok(())
        }
        PoolElement::Single { location, .. } | PoolElement::LegacySingle { location, .. } => {
            let legacy = matches!(el, PoolElement::LegacySingle { .. });
            let tpl = repo.template(location, reg)?;
            if tpl.palettes.first().is_none_or(Vec::is_empty) {
                return Ok(());
            }
            let blocks = tpl
                .transformed_blocks(0, Mirror::None, rot, (0, 0, 0), pos)
                .map_err(str::to_owned)?;
            for mut b in blocks {
                if out.len() >= LIVE_JIGSAW_MAX_BLOCKS {
                    break;
                }
                let bname = reg.name_of(b.state);
                if bname == "minecraft:structure_block" || bname == "minecraft:structure_void" {
                    continue;
                }
                if legacy && bname == "minecraft:air" {
                    continue;
                }
                if !keep_jigsaws && bname == "minecraft:jigsaw" {
                    let final_str = b
                        .nbt
                        .as_ref()
                        .and_then(|t| nbt_str(t, "final_state"))
                        .unwrap_or_else(|| "minecraft:air".to_owned());
                    let Some(st) = parse_final_state(&final_str, reg) else {
                        continue;
                    };
                    if reg.name_of(st) == "minecraft:structure_void" {
                        continue;
                    }
                    b.state = st;
                    b.nbt = None;
                }
                out.push(LiveJigsawPlacedBlock {
                    pos: b.pos,
                    state: b.state,
                    nbt: b.nbt,
                });
            }
            Ok(())
        }
    }
}

/// Vanilla 1.21.1 `JigsawPlacement.generateJigsaw` expansion over any [`JigsawData`]
/// repository: chooses a starting template from `pool_id`, aligns a jigsaw matching
/// `target_name` to `start_pos` when present, expands child pieces up to
/// `max_depth.clamp(0, 20)` with collision checks, and flattens every piece's
/// transformed blocks (honoring `keep_jigsaws`).
#[expect(
    clippy::too_many_arguments,
    reason = "matches Vanilla JigsawPlacement.generateJigsaw parameters plus dimension bounds"
)]
fn expand_jigsaw_with_repo<D: JigsawData>(
    repo: &mut D,
    pool_id: &str,
    target_name: &str,
    start_pos: Pos,
    max_depth: i32,
    keep_jigsaws: bool,
    seed: i64,
    dim_min_y: i32,
    dim_max_y_excl: i32,
    reg: &BReg,
) -> Result<Vec<LiveJigsawPlacedBlock>, String> {
    let depth_limit = max_depth.clamp(0, LIVE_JIGSAW_MAX_DEPTH);
    let pool_key = ns_name(pool_id);
    let pool = repo
        .pool(&pool_key)
        .cloned()
        .ok_or_else(|| format!("unknown template pool {pool_key}"))?;
    if pool.templates.is_empty() {
        return Err(format!("empty template pool {pool_key}"));
    }

    let mut gen_rng = Lcg::new(seed as u64);
    let mut rots = [
        Rotation::None,
        Rotation::Clockwise90,
        Rotation::Clockwise180,
        Rotation::Counterclockwise90,
    ];
    util_shuffle(&mut rots, &mut gen_rng);
    let start_rot = rots[0];
    let start_element = pool.get_random_template(&mut gen_rng);
    if matches!(start_element, PoolElement::Empty) {
        return Ok(Vec::new());
    }

    let mut piece_pos = start_pos;
    let mut piece_bb = element_bounding_box(repo, &start_element, piece_pos, start_rot, reg)?;
    let target_key = ns_name(target_name);
    if !target_name.is_empty() && target_key != "minecraft:empty" {
        let start_jigs =
            element_shuffled_jigsaws(repo, &start_element, piece_pos, start_rot, &mut gen_rng, reg)?;
        if let Some(matched) = start_jigs.iter().find(|j| {
            j.has_nbt && !j.name.is_empty() && j.name.as_ref() == target_key.as_str()
        }) {
            let dx = start_pos.0 - matched.pos.0;
            let dy = start_pos.1 - matched.pos.1;
            let dz = start_pos.2 - matched.pos.2;
            piece_pos = (piece_pos.0 + dx, piece_pos.1 + dy, piece_pos.2 + dz);
            piece_bb = bb_move(piece_bb, dx, dy, dz);
        }
    }

    let mut pieces = vec![JigsawPiece {
        gld: start_element.ground_level_delta(),
        element: start_element,
        pos: piece_pos,
        rot: start_rot,
        bb: piece_bb,
        liquid_settings: LiquidSettings::ApplyWaterlogging,
        junctions: Vec::new(),
    }];

    let root_bb: BBox = [
        start_pos.0 - LIVE_JIGSAW_MAX_DISTANCE,
        dim_min_y.max(start_pos.1 - LIVE_JIGSAW_MAX_DISTANCE),
        start_pos.2 - LIVE_JIGSAW_MAX_DISTANCE,
        start_pos.0 + LIVE_JIGSAW_MAX_DISTANCE,
        (dim_max_y_excl - 1).min(start_pos.1 + LIVE_JIGSAW_MAX_DISTANCE),
        start_pos.2 + LIVE_JIGSAW_MAX_DISTANCE,
    ];
    let mut root_shape = FreeShape::from_aabb(Aabb::of_bb(root_bb));
    root_shape.cut_out(Aabb::of_bb(pieces[0].bb));

    if depth_limit > 0 {
        #[derive(Clone)]
        enum LiveShapeSlot {
            Root,
            Local(usize),
        }
        let mut local_shapes: Vec<Option<FreeShape>> = Vec::new();
        let mut queue: PriorityQueue<(usize, LiveShapeSlot, i32)> = PriorityQueue::new();
        queue.push((0, LiveShapeSlot::Root, 0), 0);

        while let Some((parent_idx, parent_shape_slot, depth)) = queue.pop() {
            if pieces.len() >= LIVE_JIGSAW_MAX_PIECES {
                break;
            }
            let (parent_element, parent_pos, parent_bb, parent_gld, parent_rot) = {
                let p = &pieces[parent_idx];
                (p.element.clone(), p.pos, p.bb, p.gld, p.rot)
            };
            let parent_rigid = parent_element.projection() == Projection::Rigid;
            let parent_min_y = parent_bb[1];
            let parent_jigsaws = element_shuffled_jigsaws(
                repo,
                &parent_element,
                parent_pos,
                parent_rot,
                &mut gen_rng,
                reg,
            )?;
            let parent_children_idx = local_shapes.len();
            local_shapes.push(None);

            for p_jig in parent_jigsaws {
                if pieces.len() >= LIVE_JIGSAW_MAX_PIECES {
                    break;
                }
                let p_front = p_jig.front;
                let p_jig_pos = p_jig.pos;
                let n = dir_normal(p_front);
                let target_pos = (p_jig_pos.0 + n.0, p_jig_pos.1 + n.1, p_jig_pos.2 + n.2);
                let parent_jig_rel_y = p_jig_pos.1 - parent_min_y;

                let child_pool_id = ns_name(&p_jig.pool);
                let Some(child_pool) = repo.pool(&child_pool_id).cloned() else {
                    continue;
                };
                let fallback_id = child_pool.fallback.clone();
                let fallback = repo.pool(&fallback_id).cloned();

                let use_local = bb_contains_pos(parent_bb, target_pos);
                let mut candidates = Vec::new();
                if depth < depth_limit {
                    candidates.extend(child_pool.get_shuffled_templates(&mut gen_rng));
                }
                if let Some(fb) = fallback {
                    candidates.extend(fb.get_shuffled_templates(&mut gen_rng));
                }

                let placement_priority = p_jig.placement_priority;

                'cand_loop: for cand_el in candidates {
                    if matches!(cand_el, PoolElement::Empty) {
                        break 'cand_loop;
                    }
                    let mut cand_rots = [
                        Rotation::None,
                        Rotation::Clockwise90,
                        Rotation::Clockwise180,
                        Rotation::Counterclockwise90,
                    ];
                    util_shuffle(&mut cand_rots, &mut gen_rng);
                    for cand_rot in cand_rots {
                        let cand_jigs = element_shuffled_jigsaws(
                            repo,
                            &cand_el,
                            (0, 0, 0),
                            cand_rot,
                            &mut gen_rng,
                            reg,
                        )?;
                        let mut cand_zero_bb_cache: Option<BBox> = None;
                        for cand_jig in &cand_jigs {
                            if !jigsaws_can_attach(&p_jig, cand_jig.as_ref()) {
                                continue;
                            }
                            let cand_zero_bb = match cand_zero_bb_cache {
                                Some(bb) => bb,
                                None => {
                                    let bb = element_bounding_box(
                                        repo,
                                        &cand_el,
                                        (0, 0, 0),
                                        cand_rot,
                                        reg,
                                    )?;
                                    cand_zero_bb_cache = Some(bb);
                                    bb
                                }
                            };
                            let cj_pos = cand_jig.pos;
                            let cand_offset = (
                                target_pos.0 - cj_pos.0,
                                target_pos.1 - cj_pos.1,
                                target_pos.2 - cj_pos.2,
                            );
                            let cand_bb_at_off = bb_move(
                                cand_zero_bb,
                                cand_offset.0,
                                cand_offset.1,
                                cand_offset.2,
                            );
                            let cand_bb_min_y = cand_bb_at_off[1];
                            let cand_rigid = cand_el.projection() == Projection::Rigid;
                            let cj_y = cj_pos.1;
                            let y_diff = parent_jig_rel_y - cj_y + n.1;
                            let child_anchor_y = if parent_rigid && cand_rigid {
                                parent_min_y + y_diff
                            } else {
                                start_pos.1 - cj_y
                            };
                            let move_y = child_anchor_y - cand_bb_min_y;
                            let final_bb = bb_move(cand_bb_at_off, 0, move_y, 0);
                            let final_pos = (
                                cand_offset.0,
                                cand_offset.1 + move_y,
                                cand_offset.2,
                            );

                            let deflated = Aabb::of_bb(final_bb).deflate(0.25);
                            let blocked = if use_local {
                                let slot = local_shapes[parent_children_idx]
                                    .get_or_insert_with(|| {
                                        FreeShape::from_aabb(Aabb::of_bb(parent_bb))
                                    });
                                slot.blocks_cand(&deflated)
                            } else {
                                match &parent_shape_slot {
                                    LiveShapeSlot::Root => root_shape.blocks_cand(&deflated),
                                    LiveShapeSlot::Local(idx) => local_shapes
                                        .get(*idx)
                                        .and_then(|s| s.as_ref())
                                        .is_none_or(|s| s.blocks_cand(&deflated)),
                                }
                            };
                            if blocked {
                                continue;
                            }

                            let active_slot = if use_local {
                                if let Some(slot) = local_shapes[parent_children_idx].as_mut() {
                                    slot.cut_out(Aabb::of_bb(final_bb));
                                }
                                LiveShapeSlot::Local(parent_children_idx)
                            } else {
                                match &parent_shape_slot {
                                    LiveShapeSlot::Root => {
                                        root_shape.cut_out(Aabb::of_bb(final_bb));
                                    }
                                    LiveShapeSlot::Local(idx) => {
                                        if let Some(slot) =
                                            local_shapes.get_mut(*idx).and_then(|s| s.as_mut())
                                        {
                                            slot.cut_out(Aabb::of_bb(final_bb));
                                        }
                                    }
                                }
                                parent_shape_slot.clone()
                            };

                            let child_gld = if cand_rigid {
                                parent_gld - y_diff
                            } else {
                                cand_el.ground_level_delta()
                            };

                            let child_idx = pieces.len();
                            pieces.push(JigsawPiece {
                                element: cand_el.clone(),
                                pos: final_pos,
                                gld: child_gld,
                                rot: cand_rot,
                                bb: final_bb,
                                liquid_settings: LiquidSettings::ApplyWaterlogging,
                                junctions: Vec::new(),
                            });
                            if depth < depth_limit {
                                queue.push((child_idx, active_slot, depth + 1), placement_priority);
                            }
                            break 'cand_loop;
                        }
                    }
                }
            }
        }
    }

    let mut out = Vec::new();
    for piece in &pieces {
        collect_live_element_blocks(
            repo,
            &piece.element,
            piece.pos,
            piece.rot,
            keep_jigsaws,
            reg,
            &mut out,
        )?;
    }
    Ok(out)
}

/// Live entry point for `C2S_JIGSAW_GENERATE` (`0x17`), reading pools and templates
/// from the loaded datapack registry.
#[expect(
    clippy::too_many_arguments,
    reason = "matches Vanilla JigsawPlacement.generateJigsaw parameters plus dimension bounds"
)]
pub(crate) fn expand_jigsaw_block_live(
    pool_id: &str,
    target_name: &str,
    start_pos: Pos,
    max_depth: i32,
    keep_jigsaws: bool,
    seed: i64,
    dim_min_y: i32,
    dim_max_y_excl: i32,
    reg: &BReg,
) -> Result<Vec<LiveJigsawPlacedBlock>, String> {
    let defs = live_jigsaw_defs(reg).ok_or_else(|| "jigsaw definitions unavailable".to_owned())?;
    let mut repo = LiveJigsawRepo(defs);
    expand_jigsaw_with_repo(
        &mut repo,
        pool_id,
        target_name,
        start_pos,
        max_depth,
        keep_jigsaws,
        seed,
        dim_min_y,
        dim_max_y_excl,
        reg,
    )
}

#[cfg(test)]
pub(crate) mod jigsaw_structures {
#[cfg(megu_vanilla_data)]
    pub(crate) mod tests {
        use super::super::*;

    /// A one-block jigsaw piece of the given state and tag, placed into a live context.
    ///
    /// The template is injected into a repository with no datapack behind it, so the case does
    /// not depend on which vanilla template happens to carry the shape it needs.
    #[expect(clippy::too_many_arguments, reason = "preserve the established placement and simulation call signature")]
    fn place_single_block_piece(
        repo: &mut DatapackRepo,
        id: &str,
        state: u32,
        nbt: Option<Tag>,
        piece_pos: Pos,
        seed: i64,
        ctx: &mut FC<'_>,
        rng: &mut Xor,
        reg: &BReg,
    ) -> Result<(), String> {
        repo.templates.insert(
            ns_name(id),
            std::sync::Arc::new(Template {
                size: (1, 1, 1),
                palettes: vec![vec![BlockInfo {
                    pos: (0, 0, 0),
                    state,
                    nbt,
                }]],
                entities: Vec::new(),
            }),
        );
        let clip: BBox = [
            piece_pos.0 - 1,
            piece_pos.1 - 1,
            piece_pos.2 - 1,
            piece_pos.0 + 1,
            piece_pos.1 + 1,
            piece_pos.2 + 1,
        ];
        let mut target = JigsawTarget::Live(ctx);
        place_single_or_legacy(
            repo,
            id,
            &ProcessorRef::Named("minecraft:empty".to_owned()),
            Projection::Rigid,
            None,
            false,
            piece_pos,
            piece_pos,
            Rotation::None,
            clip,
            LiquidSettings::IgnoreWaterlogging,
            seed,
            &mut target,
            rng,
            reg,
        )
    }

    fn empty_repo() -> DatapackRepo {
        DatapackRepo {
            structures: HashMap::new(),
            pools: HashMap::new(),
            processor_lists: HashMap::from([("minecraft:empty".to_owned(), Vec::new())]),
            templates: HashMap::new(),
        }
    }

    /// A parsed `feature_pool_element`, the element type the ancient city's
    /// `minecraft:ancient_city/sculk` pool uses for `minecraft:sculk_patch_ancient_city`.
    fn feature_element(feature: &str, reg: &BReg) -> PoolElement {
        let json = format!(
            r#"{{"element_type":"minecraft:feature_pool_element","feature":"{feature}","projection":"rigid"}}"#
        );
        PoolElement::parse(&jparse(json.as_bytes()).expect("element json"), reg)
            .expect("feature_pool_element parses")
    }

    /// `FeaturePoolElement.getShuffledJigsawBlocks` (`ekt.a(enu,jd,dmm,ayw)`) answers
    /// **one** connector: `Blocks.JIGSAW.defaultBlockState()` with
    /// `ORIENTATION = FrontAndTop.fromFrontAndTop(DOWN, SOUTH)` at the element's own
    /// position, carrying `fillDefaultJigsawNBT()` (`name=minecraft:bottom`,
    /// `final_state=minecraft:air`, `pool=minecraft:empty`, `target=minecraft:empty`,
    /// `joint=rollable`).
    ///
    /// This is the only thing that attaches the ancient city's sculk patch: the
    /// `minecraft:ancient_city/sculk` pool is a `feature_pool_element` (vanilla
    /// `data/minecraft/worldgen/template_pool/ancient_city/sculk.json`, weight 6 against
    /// one `empty_pool_element`), so a connector that goes missing or is renamed moves
    /// the patch origin — and with it every `sculk_sensor`, `sculk_shrieker` and
    /// `sculk_catalyst` the patch grows.
    #[test]
    fn feature_pool_element_connector_is_the_default_bottom_jigsaw() {
        // Touches process-global generator/registry state; serialized on the world guard.
        let _guard = crate::world_guard();
        let reg = breg().expect("block registry");
        let mut repo = empty_repo();
        let el = feature_element("minecraft:sculk_patch_ancient_city", reg);
        let pos = (16, -51, 1744);
        let mut rng = Lcg::new(0);
        let list = element_shuffled_jigsaws(&mut repo, &el, pos, Rotation::None, &mut rng, reg)
            .expect("connectors");
        assert_eq!(
            list.len(),
            1,
            "a feature pool element contributes exactly one connector"
        );
        let entry = &list[0];
        assert_eq!(
            entry.pos, pos,
            "the connector sits at the element position, not at an offset"
        );
        assert_eq!(
            (entry.front, entry.top),
            ("down", "south"),
            "FrontAndTop.fromFrontAndTop(DOWN, SOUTH)"
        );
        assert!(entry.has_nbt, "the default connector carries its NBT");
        assert_eq!(entry.name.as_ref(), "minecraft:bottom");
        assert_eq!(entry.pool.as_ref(), "minecraft:empty");
        assert_eq!(entry.target.as_ref(), "minecraft:empty");
        assert!(entry.rollable, "fillDefaultJigsawNBT joint=rollable");
        assert_eq!(entry.selection_priority, 0);
        assert_eq!(entry.placement_priority, 0);
    }

    /// `FeaturePoolElement.getSize` (`ekt.a(enu,dmm)`) returns `Vec3i.ZERO`, so
    /// `getBoundingBox` is `BoundingBox(pos.x, pos.y, pos.z, pos.x, pos.y, pos.z)` — the
    /// origin cell alone — and the element reports the default `groundLevelDelta` of 1
    /// while `EmptyPoolElement` reports 0.
    ///
    /// The box decides which chunk places the element: a feature element widened to a
    /// template-sized box would run its patch in neighbouring chunks as well, and each
    /// extra run draws from the start's shared `RandomSource`, so every later patch in
    /// the city would land somewhere else.
    #[test]
    fn feature_pool_element_box_is_the_origin_cell_and_ground_delta_one() {
        // Touches process-global generator/registry state; serialized on the world guard.
        let _guard = crate::world_guard();
        let reg = breg().expect("block registry");
        let mut repo = empty_repo();
        let el = feature_element("minecraft:sculk_patch_ancient_city", reg);
        let pos = (16, -51, 1744);
        assert_eq!(
            element_bounding_box(&mut repo, &el, pos, Rotation::None, reg).expect("box"),
            [pos.0, pos.1, pos.2, pos.0, pos.1, pos.2],
            "getSize is Vec3i.ZERO, so the box is the origin cell"
        );
        assert_eq!(el.ground_level_delta(), 1, "StructurePoolElement default");
        assert_eq!(
            PoolElement::Empty.ground_level_delta(),
            0,
            "EmptyPoolElement overrides it"
        );
        assert!(
            element_bounding_box(&mut repo, &PoolElement::Empty, pos, Rotation::None, reg).is_err(),
            "vanilla throws for an empty element's box instead of answering one"
        );
    }

    /// `ListPoolElement.getShuffledJigsawBlocks` (`eku.a`) delegates to its **first**
    /// element and answers empty for an empty list, so a list whose first element is a
    /// feature pool element contributes that element's single connector and nothing from
    /// the rest.
    #[test]
    fn list_pool_element_delegates_connectors_to_its_first_element() {
        // Touches process-global generator/registry state; serialized on the world guard.
        let _guard = crate::world_guard();
        let reg = breg().expect("block registry");
        let mut repo = empty_repo();
        let leading_empty = PoolElement::parse(
            &jparse(
                br#"{"element_type":"minecraft:list_pool_element","projection":"rigid","elements":[{"element_type":"minecraft:empty_pool_element"},{"element_type":"minecraft:feature_pool_element","feature":"minecraft:sculk_patch_ancient_city","projection":"rigid"}]}"#,
            )
            .expect("list json"),
            reg,
        )
        .expect("list_pool_element parses");
        let pos = (16, -51, 1744);
        let mut rng = Lcg::new(0);
        assert!(
            element_shuffled_jigsaws(
                &mut repo,
                &leading_empty,
                pos,
                Rotation::None,
                &mut rng,
                reg
            )
            .expect("connectors")
            .is_empty(),
            "an empty first element contributes no connector"
        );

        let leading_feature = PoolElement::parse(
            &jparse(
                br#"{"element_type":"minecraft:list_pool_element","projection":"rigid","elements":[{"element_type":"minecraft:feature_pool_element","feature":"minecraft:sculk_patch_ancient_city","projection":"rigid"},{"element_type":"minecraft:empty_pool_element"}]}"#,
            )
            .expect("list json"),
            reg,
        )
        .expect("list_pool_element parses");
        let delegated = element_shuffled_jigsaws(
            &mut repo,
            &leading_feature,
            pos,
            Rotation::None,
            &mut rng,
            reg,
        )
        .expect("connectors");
        assert_eq!(
            delegated.len(),
            1,
            "the first element's connector is the list's only connector"
        );
        assert_eq!(delegated[0].pos, pos);
        assert_eq!((delegated[0].front, delegated[0].top), ("down", "south"));

        let empty_only = PoolElement::parse(
            &jparse(br#"{"element_type":"minecraft:list_pool_element","projection":"rigid","elements":[]}"#)
                .expect("list json"),
            reg,
        )
        .expect("list_pool_element parses");
        assert!(
            element_shuffled_jigsaws(&mut repo, &empty_only, pos, Rotation::None, &mut rng, reg)
                .expect("connectors")
                .is_empty(),
            "an empty element list contributes no connector"
        );
    }

    #[test]
    fn jigsaw_append_loot_suspicious_gravel_stages_brushable_payload() {
        // Touches process-global generator/registry state; serialized on the world guard.
        let _guard = crate::world_guard();
        use crate::generation_payload::GenerationPayload;
        let reg = breg().expect("block registry");
        let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).expect("gen");
        let mut repo = empty_repo();
        repo.templates.insert(
            ns_name("spinetest:trail_gravel"),
            std::sync::Arc::new(Template {
                size: (1, 1, 1),
                palettes: vec![vec![BlockInfo {
                    pos: (0, 0, 0),
                    state: reg.state_of("minecraft:gravel", None),
                    nbt: None,
                }]],
                entities: Vec::new(),
            }),
        );
        let processors = ProcessorRef::Inline(vec![Processor::Rules(vec![BlockRule {
            input: RuleTest::Always,
            location: RuleTest::Always,
            position: PosRuleTest::Always,
            output: reg.state_of("minecraft:suspicious_gravel", None),
            output_nbt: None,
            modifier: BlockEntityModifier::AppendLoot(
                "minecraft:archaeology/trail_ruins_common".to_owned(),
            ),
        }])]);

        let mut ctx = FC::new(&mut g);
        ctx.test_default_air = true;
        let mut rng = Xor::seed_worldgen(17);
        let piece_pos = (0, 70, 0);
        let clip: BBox = [-1, 69, -1, 1, 71, 1];
        let mut target = JigsawTarget::Live(&mut ctx);
        place_single_or_legacy(
            &mut repo,
            "spinetest:trail_gravel",
            &processors,
            Projection::Rigid,
            None,
            false,
            piece_pos,
            piece_pos,
            Rotation::None,
            clip,
            LiquidSettings::IgnoreWaterlogging,
            7,
            &mut target,
            &mut rng,
            reg,
        )
        .expect("trail gravel piece places");

        assert_eq!(
            reg.name_of(ctx.get(0, 70, 0)),
            "minecraft:suspicious_gravel"
        );
        let expected_seed = Lcg::new(hash_block_pos(0, 70, 0) as u64).next_i64();
        assert_eq!(
            ctx.payloads,
            vec![(
                (0, 70, 0),
                GenerationPayload::Brushable {
                    loot_table: "minecraft:archaeology/trail_ruins_common".to_owned(),
                    loot_seed: Some(expected_seed),
                }
            )]
        );
    }

    #[test]
    fn jigsaw_template_entity_payload_preserves_nbt_yaw_and_piece_rotation() {
        // Touches process-global generator/registry state; serialized on the world guard.
        let _guard = crate::world_guard();
        use crate::generation_payload::GenerationPayload;
        let reg = breg().expect("block registry");
        let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).expect("gen");
        let mut repo = empty_repo();
        let entity_nbt = Tag::Compound(BTreeMap::from([
            (
                crate::nbt::NbtString::text("id"),
                Tag::String(crate::nbt::NbtString::text("minecraft:villager")),
            ),
            (
                crate::nbt::NbtString::text("Rotation"),
                Tag::List(5, vec![Tag::Float(20.0f32.to_bits()), Tag::Float(0.0f32.to_bits())]),
            ),
        ]));
        repo.templates.insert(
            ns_name("spinetest:villager_piece"),
            std::sync::Arc::new(Template {
                size: (1, 1, 1),
                palettes: vec![vec![BlockInfo {
                    pos: (0, 0, 0),
                    state: reg.state_of("minecraft:dirt", None),
                    nbt: None,
                }]],
                entities: vec![crate::structure_template::EntityInfo {
                    pos: [0.25, 0.5, 0.75],
                    block_pos: (0, 0, 0),
                    nbt: entity_nbt,
                }],
            }),
        );

        let mut ctx = FC::new(&mut g);
        ctx.test_default_air = true;
        let mut rng = Xor::seed_worldgen(19);
        let piece_pos = (10, 70, 10);
        let clip: BBox = [9, 69, 9, 11, 71, 11];
        let mut target = JigsawTarget::Live(&mut ctx);
        place_single_or_legacy(
            &mut repo,
            "spinetest:villager_piece",
            &ProcessorRef::Named("minecraft:empty".to_owned()),
            Projection::Rigid,
            None,
            false,
            piece_pos,
            piece_pos,
            Rotation::Clockwise90,
            clip,
            LiquidSettings::IgnoreWaterlogging,
            7,
            &mut target,
            &mut rng,
            reg,
        )
        .expect("entity piece places");

        assert_eq!(ctx.payloads.len(), 1, "the piece's one entity is staged");
        let (payload_pos, payload) = &ctx.payloads[0];
        assert_eq!(*payload_pos, (10, 70, 10));
        let GenerationPayload::Entity {
            id,
            pos,
            yaw,
            nbt,
        } = payload
        else {
            panic!("the template entity stages the living-entity payload");
        };
        assert_eq!(id, "minecraft:villager");
        assert_eq!(*pos, [10.25, 70.5, 10.25]);
        assert_eq!(*yaw, 110.0, "`Rotation` 20 rotated clockwise by 90");
        let (_, staged) = crate::nbt::read_named(
            nbt.as_deref()
                .expect("the piece's compound travels with the spawn"),
        )
        .expect("the staged compound decodes");
        let rotation = staged
            .get("Rotation")
            .and_then(Tag::list)
            .expect("the compound's `Rotation`");
        assert_eq!(
            rotation.first(),
            Some(&Tag::Float(20.0f32.to_bits())),
            "the record's own rotation is in the transported compound"
        );
    }

    /// `StructureTemplate.placeEntities` places armor stands too.
    ///
    /// `village/taiga/houses/taiga_armorer_2.nbt` stores two `minecraft:armor_stand`
    /// entities, both with `ArmorItems`/`Pose`/`DisabledSlots`. The jigsaw owner refused
    /// `armor_stand` by name together with item frames and paintings, so a taiga armorer's
    /// shop staged no stands at all. This fails against that code: it stages zero entity
    /// payloads for this template.
    #[test]
    fn taiga_armorer_template_stages_both_armor_stands() {
        // Touches process-global generator/registry state; serialized on the world guard.
        let _guard = crate::world_guard();
        use crate::generation_payload::GenerationPayload;
        let reg = breg().expect("block registry");
        let bytes = crate::worldgen::Gen::dp_resource(
            "structure",
            "minecraft:village/taiga/houses/taiga_armorer_2",
            "nbt",
        )
        .expect("armorer template bytes");
        let (_name, root) = crate::nbt::read_gzip(&bytes, 16 * 1024 * 1024).expect("template nbt");
        let template = Template::load(&root, reg).expect("armorer template");
        assert_eq!(template.entities.len(), 2, "two armor stands");
        for info in &template.entities {
            assert_eq!(
                nbt_str(&info.nbt, "id").as_deref(),
                Some("minecraft:armor_stand")
            );
            assert!(
                info.nbt.get("ArmorItems").is_some(),
                "each stand's armor is in its own compound"
            );
        }
        let mut repo = empty_repo();
        repo.templates.insert(
            ns_name("spinetest:taiga_armorer_2"),
            std::sync::Arc::new(template),
        );

        let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).expect("gen");
        let mut ctx = FC::new(&mut g);
        ctx.test_default_air = true;
        let mut rng = Xor::seed_worldgen(23);
        let piece_pos = (0, 70, 0);
        let clip: BBox = [-1, 69, -1, 8, 78, 8];
        let mut target = JigsawTarget::Live(&mut ctx);
        place_single_or_legacy(
            &mut repo,
            "spinetest:taiga_armorer_2",
            &ProcessorRef::Named("minecraft:empty".to_owned()),
            Projection::Rigid,
            None,
            false,
            piece_pos,
            piece_pos,
            Rotation::None,
            clip,
            LiquidSettings::IgnoreWaterlogging,
            7,
            &mut target,
            &mut rng,
            reg,
        )
        .expect("armorer piece places");

        let mut staged: Vec<(Pos, [f64; 3], f32, Tag)> = ctx
            .payloads
            .iter()
            .filter_map(|(pos, payload)| match payload {
                GenerationPayload::Entity {
                    id,
                    pos: entity_pos,
                    yaw,
                    nbt,
                } => {
                    assert_eq!(id, "minecraft:armor_stand");
                    assert_eq!(entity_pos[1], 71.0, "the stand keeps its stored y");
                    assert_eq!(
                        [entity_pos[0].floor(), entity_pos[2].floor()],
                        [pos.0 as f64, pos.2 as f64],
                        "the payload key is the placed block"
                    );
                    let (_, tag) = crate::nbt::read_named(
                        nbt.as_deref()
                            .expect("each stand carries its `ArmorItems`/`Pose` compound"),
                    )
                    .expect("the staged compound decodes");
                    Some((*pos, *entity_pos, *yaw, tag))
                }
                _ => None,
            })
            .collect();
        staged.sort_by(|a, b| a.2.partial_cmp(&b.2).expect("yaw order"));
        assert_eq!(
            staged
                .iter()
                .map(|(_, pos, yaw, _)| (*pos, *yaw))
                .collect::<Vec<_>>(),
            vec![([2.5, 71.0, 1.5], 45.0), ([4.5, 71.0, 5.5], 90.0)],
            "both stands reach the seam with their stored doubles and `Rotation` yaw"
        );

        // `taiga_armorer_2.nbt` gives the first stand an iron helmet in the head slot and
        // a `Pose`/`DisabledSlots` compound; the second carries the same shape. These are
        // the fields that made the by-name refusal lose a stand's whole identity.
        let (first_pos, _, _, first) = &staged[0];
        assert_eq!(*first_pos, (2, 71, 1));
        assert_eq!(
            first
                .get("ArmorItems")
                .and_then(Tag::list)
                .and_then(|slots| slots.last())
                .and_then(|head| head.get("id"))
                .and_then(Tag::string)
                .and_then(|id| id.to_utf8().ok())
                .as_deref(),
            Some("minecraft:iron_helmet"),
            "the stand's helmet is in the compound that reaches the runtime"
        );
        let pose = first.get("Pose").expect("the stand's `Pose`");
        assert!(
            pose.get("Head").and_then(Tag::list).is_some(),
            "the stand's head pose rides the wire"
        );
        assert_eq!(
            first.get("DisabledSlots").and_then(Tag::int),
            Some(0),
            "`DisabledSlots` is part of the same compound"
        );
        assert!(
            staged.iter().all(|(_, _, _, tag)| tag.get("Pose").is_some()),
            "both stands carry their pose"
        );
    }

    /// The container admission, read from the placed state: a piece's loot table reaches the
    /// store the runtime reads for that block, and the furnace family (which the `LootTable`
    /// match used to exclude, leaving its arm unreachable) is admitted before any refusal.
    #[test]
    fn jigsaw_container_states_reach_the_store_that_owns_them() {
        // Touches process-global generator/registry state; serialized on the world guard.
        let _guard = crate::world_guard();
        use crate::generation_context::{ContainerKind, GenerationPayload};
        let reg = breg().expect("block registry");
        let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).expect("gen");

        let loot_tag = |table: &str| {
            Tag::Compound(BTreeMap::from([(
                crate::nbt::NbtString::text("LootTable"),
                Tag::String(crate::nbt::NbtString::text(table)),
            )]))
        };

        for (name, expected) in [
            ("minecraft:chest", ContainerKind::Chest),
            ("minecraft:barrel", ContainerKind::Chest),
            ("minecraft:shulker_box", ContainerKind::Chest),
            ("minecraft:furnace", ContainerKind::Furnace),
            ("minecraft:blast_furnace", ContainerKind::Furnace),
            ("minecraft:smoker", ContainerKind::Furnace),
            ("minecraft:dispenser", ContainerKind::BlockContainer(9)),
            ("minecraft:dropper", ContainerKind::BlockContainer(9)),
            ("minecraft:hopper", ContainerKind::BlockContainer(5)),
            ("minecraft:decorated_pot", ContainerKind::BlockContainer(1)),
        ] {
            let mut repo = empty_repo();
            let mut ctx = FC::new(&mut g);
            ctx.test_default_air = true;
            let mut rng = Xor::seed_worldgen(11);
            place_single_block_piece(
                &mut repo,
                "spinetest:loot_piece",
                reg.state_of(name, None),
                Some(loot_tag("minecraft:chests/simple_dungeon")),
                (0, 70, 0),
                7,
                &mut ctx,
                &mut rng,
                reg,
            )
            .unwrap_or_else(|e| panic!("{name}: {e}"));
            let mut fresh = Xor::seed_worldgen(11);
            let expected_seed = match name {
                // A furnace is not a `RandomizableContainer`, so it spends no draw.
                "minecraft:furnace" | "minecraft:blast_furnace" | "minecraft:smoker" => None,
                _ => Some(fresh.next_i64_legacy()),
            };
            assert_eq!(
                ctx.payloads,
                vec![(
                    (0, 70, 0),
                    GenerationPayload::LootContainer {
                        kind: expected,
                        loot_table: "minecraft:chests/simple_dungeon".to_owned(),
                        loot_seed: expected_seed,
                        record: None,
                    }
                )],
                "{name} must stage its loot table into the store that reads it"
            );
        }
    }

    /// `SinglePoolElement.getSettings` (`eky.a`) sets `knownShape = true` (`enp.b(true)`),
    /// so `StructureTemplate.placeInWorld` (`ent.a`) skips both of its shape passes.
    /// That keeps village crops on farmland alive during FEATURES (where light is 0),
    /// while cross-piece fence/wall connections happen at chunk promotion via
    /// `SHAPE_CHECK_BLOCKS` marks (`postprocess_shape_marks`), not during template placement.
    #[test]
    fn jigsaw_piece_known_shape_keeps_crops_and_defers_fence_connection_to_promotion() {
        // Touches process-global generator/registry state; serialized on the world guard.
        let _guard = crate::world_guard();
        let reg = breg().expect("block registry");
        let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).expect("gen");
        let mut repo = empty_repo();
        let mut ctx = FC::new(&mut g);
        ctx.test_default_air = true;
        // An earlier mineshaft rail with a wall to the west and its own SHAPE_CHECK_BLOCKS mark.
        ctx.set(-1, 70, 0, reg.state_of("minecraft:oak_planks", None));
        let fence = reg.with_prop(
            reg.state_of("minecraft:oak_fence", None),
            "west",
            "true",
        );
        ctx.set(0, 70, 0, fence);
        ctx.shape_marks.push((0, 70, 0));

        // A farmland cell beneath a village wheat piece.
        ctx.set(4, 69, 4, reg.state_of("minecraft:farmland", None));

        let mut rng = Xor::seed_worldgen(3);
        place_single_block_piece(
            &mut repo,
            "spinetest:wall",
            reg.state_of("minecraft:tuff_bricks", None),
            None,
            (0, 70, 1),
            7,
            &mut ctx,
            &mut rng,
            reg,
        )
        .expect("wall piece places");
        place_single_block_piece(
            &mut repo,
            "spinetest:crop",
            reg.state_of("minecraft:wheat", None),
            None,
            (4, 70, 4),
            7,
            &mut ctx,
            &mut rng,
            reg,
        )
        .expect("crop piece places");

        // During jigsaw placement itself, knownShape=true leaves both untouched.
        assert_eq!(
            reg.name_of(ctx.get(4, 70, 4)),
            "minecraft:wheat",
            "knownShape=true must not run Block.updateFromNeighbourShapes and delete village crops"
        );
        assert_eq!(
            reg.get_prop(ctx.get(0, 70, 0), "south").as_deref(),
            Some("false"),
            "knownShape=true defers adjacent fence connection to chunk promotion"
        );

        // At chunk promotion, SHAPE_CHECK_BLOCKS connects the earlier fence to the new wall.
        let marks = std::mem::take(&mut ctx.shape_marks);
        crate::structure_template::postprocess_shape_marks_with_states(&mut ctx, reg, &marks, &[]);
        let after = ctx.get(0, 70, 0);
        assert_eq!(reg.name_of(after), "minecraft:oak_fence");
        assert_eq!(
            reg.get_prop(after, "south").as_deref(),
            Some("true"),
            "promotion must connect the marked fence beside the jigsaw wall"
        );
        assert_eq!(reg.get_prop(after, "west").as_deref(), Some("true"));
        assert_eq!(reg.get_prop(after, "east").as_deref(), Some("false"));
        assert_eq!(reg.get_prop(after, "north").as_deref(), Some("false"));
    }

    /// Bastion blast furnaces and village furnaces carry container `Items`, not a loot table.
    /// The jigsaw path used to read only `LootTable`, so those contents were dropped.
    #[test]
    fn jigsaw_furnace_contents_reach_the_furnace_store() {
        // Touches process-global generator/registry state; serialized on the world guard.
        let _guard = crate::world_guard();
        use crate::generation_context::{ContainerKind, GenerationPayload};
        let reg = breg().expect("block registry");
        let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).expect("gen");
        let mut entry = BTreeMap::new();
        entry.insert(crate::nbt::NbtString::text("Slot"), Tag::Byte(0));
        entry.insert(
            crate::nbt::NbtString::text("id"),
            Tag::String(crate::nbt::NbtString::text("minecraft:iron_ingot")),
        );
        entry.insert(crate::nbt::NbtString::text("count"), Tag::Int(3));
        let tag = Tag::Compound(BTreeMap::from([
            (crate::nbt::NbtString::text("id"), Tag::String(crate::nbt::NbtString::text("minecraft:blast_furnace"))),
            (crate::nbt::NbtString::text("Items"), Tag::List(10, vec![Tag::Compound(entry)])),
        ]));

        let mut repo = empty_repo();
        let mut ctx = FC::new(&mut g);
        ctx.test_default_air = true;
        let mut rng = Xor::seed_worldgen(5);
        place_single_block_piece(
            &mut repo,
            "spinetest:loot_piece",
            reg.state_of("minecraft:blast_furnace", None),
            Some(tag),
            (4, 70, 4),
            7,
            &mut ctx,
            &mut rng,
            reg,
        )
        .expect("blast furnace piece places");
        let iron = crate::name_to_item("minecraft:iron_ingot").expect("iron ingot");
        assert_eq!(
            ctx.payloads,
            vec![(
                (4, 70, 4),
                GenerationPayload::Container {
                    kind: ContainerKind::Furnace,
                    slots: vec![(0, iron, 3)],
                    record: None,
                }
            )],
            "a blast furnace's Items belong in the furnace store"
        );
        assert_eq!(
            rng.next_i64_legacy(),
            Xor::seed_worldgen(5).next_i64_legacy(),
            "a furnace is not a RandomizableContainer, so it spends no loot draw"
        );
    }

    #[test]
    fn jigsaw_datapacks_parse_without_losses() {
        let reg = breg().expect("block registry");
        let repo = DatapackRepo::load(reg).expect("all jigsaw datapacks parse");
        assert_eq!(repo.structures.len(), 10, "expected 10 jigsaw structures");
        assert_eq!(repo.pools.len(), 186, "expected 186 template pools");
        assert_eq!(
            repo.processor_lists.len(),
            40,
            "expected 40 vanilla processor lists"
        );
        for expected in [
            "minecraft:village_plains",
            "minecraft:village_desert",
            "minecraft:village_savanna",
            "minecraft:village_snowy",
            "minecraft:village_taiga",
            "minecraft:pillager_outpost",
            "minecraft:ancient_city",
            "minecraft:bastion_remnant",
            "minecraft:trail_ruins",
            "minecraft:trial_chambers",
        ] {
            assert!(
                repo.structures.contains_key(expected),
                "missing structure {expected}"
            );
        }
        // Fail-closed checks for unknown types
        let bad_el = jparse(br#"{"element_type":"minecraft:bogus"}"#).unwrap();
        assert!(PoolElement::parse(&bad_el, reg).is_err());
        let bad_proc = jparse(br#"{"processor_type":"minecraft:bogus"}"#).unwrap();
        assert!(Processor::parse(&bad_proc, reg).is_err());
        let bad_alias = jparse(br#"{"type":"minecraft:bogus"}"#).unwrap();
        assert!(PoolAliasBinding::parse(&bad_alias).is_err());
    }

    #[test]
    fn jigsaw_structures_match_1211_native_fixture() {
        // Touches process-global generator/registry state; serialized on the world guard.
        let _guard = crate::world_guard();
        let reg = breg().expect("block registry");
        let mut repo = DatapackRepo::load(reg).expect("load datapacks");
        let mut gen = crate::worldgen::Gen::load(0, crate::name_to_state).expect("gen load");

        let tsv = include_str!("../tests/data/jigsaw_structures_1211.tsv");
        let mut current_case: Option<(String, i64, String, Vec<JigsawPiece>)> = None;
        let mut rows = 0usize;
        let mut mismatches = Vec::new();

        for line in tsv.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            match f[0] {
                "CASE" => {
                    assert_eq!(f.len(), 12);
                    let id = f[1];
                    let struct_id = f[2];
                    let seed: i64 = f[3].parse().unwrap();
                    let cx: i32 = f[4].parse().unwrap();
                    let cz: i32 = f[5].parse().unwrap();
                    let scene = f[6];
                    let flat_top: i32 = f[7].parse().unwrap();
                    let exp_count: usize = f[8].parse().unwrap();
                    let exp_sha = f[9];
                    let exp_first_el = f[10];
                    let exp_first_rot: u8 = f[11].parse().unwrap();

                    let structure = repo
                        .structures
                        .get(struct_id)
                        .unwrap_or_else(|| panic!("missing {struct_id}"))
                        .clone();
                    let pieces =
                        generate_pieces(&mut repo, &structure, seed, cx, cz, flat_top, reg)
                            .unwrap_or_else(|e| panic!("{id}: {e}"));

                    let mut desc = String::new();
                    for (i, p) in pieces.iter().enumerate() {
                        desc.push_str(&format!(
                            "{i}\t{}\t{},{},{}\t{}\t{}\t{},{},{},{},{},{}\t{}\n",
                            p.element.describe(),
                            p.pos.0,
                            p.pos.1,
                            p.pos.2,
                            p.rot as u8,
                            p.gld,
                            p.bb[0],
                            p.bb[1],
                            p.bb[2],
                            p.bb[3],
                            p.bb[4],
                            p.bb[5],
                            p.liquid_settings as u8,
                        ));
                    }
                    let got_sha = hex(&sha256(desc.as_bytes()));
                    if pieces.len() != exp_count
                        || pieces[0].element.describe() != exp_first_el
                        || pieces[0].rot as u8 != exp_first_rot
                        || got_sha != exp_sha
                    {
                        mismatches.push(format!(
                            "CASE {id}: count={}/{} first={}/{} rot={}/{} sha={}/{}",
                            pieces.len(),
                            exp_count,
                            pieces[0].element.describe(),
                            exp_first_el,
                            pieces[0].rot as u8,
                            exp_first_rot,
                            &got_sha[..12],
                            &exp_sha[..12],
                        ));
                    }

                    current_case = Some((id.to_owned(), seed, scene.to_owned(), pieces));
                    rows += 1;
                }
                "CHUNK" => {
                    assert_eq!(f.len(), 7);
                    let id = f[1];
                    let cx: i32 = f[2].parse().unwrap();
                    let cz: i32 = f[3].parse().unwrap();
                    let exp_writes: usize = f[4].parse().unwrap();
                    let exp_sha = f[5];
                    let exp_rng: i64 = f[6].parse().unwrap();

                    let (case_id, seed, scene, pieces) =
                        current_case.as_ref().expect("CHUNK before CASE");
                    assert_eq!(case_id, id);

                    let (writes_len, w_sha, rng_after, _buf) =
                        place_chunk(&mut repo, pieces, *seed, cx, cz, scene, &mut gen, reg)
                            .unwrap_or_else(|e| panic!("{id} chunk {cx},{cz}: {e}"));
                    if writes_len != exp_writes || w_sha != exp_sha || rng_after != exp_rng {
                        mismatches.push(format!(
                            "CHUNK {id} ({cx},{cz}): writes={writes_len}/{exp_writes} rng={rng_after}/{exp_rng} sha={}/{}",
                            &w_sha[..12],
                            &exp_sha[..12],
                        ));
                    }
                    rows += 1;
                }
                other => panic!("unexpected row kind {other}"),
            }
        }
        assert_eq!(rows, 140, "expected all 140 rows in fixture");
        assert!(
            mismatches.is_empty(),
            "{} mismatches:\n{}",
            mismatches.len(),
            mismatches.join("\n")
        );
    }

    /// Vanilla `SinglePoolElement` (`eky.a`) places via `StructureTemplate.placeInWorld` (`ent.a`)
    /// with `knownShape = true` (`enp.b(true)`) and `WorldGenRegion.setBlock` (`arb.a`), never
    /// `StructurePiece.placeBlock` (`ejv.a`). Thus jigsaw-placed `iron_bars`/fences must NOT file
    /// a `SHAPE_CHECK_BLOCKS` mark on `FC` and must keep their template connection state across
    /// chunk promotion (regression for `W25 trail_ruins` `(-442, 53..54, 731)`).
    #[test]
    fn jigsaw_piece_does_not_mark_shape_check_block_for_promotion() {
        // Touches process-global generator/registry state; serialized on the world guard.
        let _guard = crate::world_guard();
        let reg = breg().expect("block registry");
        let mut g = crate::worldgen::Gen::load(0, crate::name_to_state).expect("gen");
        let mut repo = empty_repo();
        let mut ctx = FC::new(&mut g);
        ctx.test_default_air = true;
        ctx.set(-1, 70, 0, reg.state_of("minecraft:stone", None));
        let mut rng = Xor::seed_worldgen(9);
        place_single_block_piece(
            &mut repo,
            "spinetest:iron_bars_piece",
            reg.state_of("minecraft:iron_bars", None),
            None,
            (0, 70, 0),
            7,
            &mut ctx,
            &mut rng,
            reg,
        )
        .expect("iron_bars piece places");

        assert!(
            !ctx.shape_marks.contains(&(0, 70, 0)),
            "jigsaw SinglePoolElement must not file SHAPE_CHECK_BLOCKS marks, got {:?}",
            ctx.shape_marks
        );
        let marks = std::mem::take(&mut ctx.shape_marks);
        crate::structure_template::postprocess_shape_marks_with_states(&mut ctx, reg, &marks, &[]);
        assert_eq!(
            reg.get_prop(ctx.get(0, 70, 0), "west").as_deref(),
            Some("false"),
            "promotion must keep template iron_bars state unconnected to exterior stone"
        );
    }
    }
}

#[cfg(test)]
mod jigsaw_bounds_tests {
    use super::*;

    fn provider(json: &str) -> HeightProvider {
        HeightProvider::parse(&jparse(json.as_bytes()).unwrap()).unwrap()
    }

    /// `above_bottom`/`below_top` anchors resolve against the placing
    /// dimension's `[min_y, max_y_excl)` window at sample time — the same
    /// bounds `generate_pieces_with_hm` clamps to — not the Overworld's
    /// historical -64/320 constants.
    #[test]
    fn start_height_anchors_follow_the_dimension_window() {
        let spread = provider(
            r#"{"type":"minecraft:uniform",
                "min_inclusive":{"above_bottom":0},
                "max_inclusive":{"below_top":0}}"#,
        );
        let mut rng = Lcg::new(42);

        // Overworld [-64, 320): identical to the old constants' answer.
        for _ in 0..64 {
            let y = spread.sample(-64, 320, &mut rng);
            assert!((-64..320).contains(&y), "overworld sample {y}");
        }
        // Nether-shaped [0, 128): the same anchors must stay inside it.
        for _ in 0..64 {
            let y = spread.sample(0, 128, &mut rng);
            assert!((0..128).contains(&y), "nether-shaped sample {y}");
        }
        // Tall custom [-128, 384): below_top reaches past the old 320 cap.
        let mut saw_above_old_top = false;
        for _ in 0..256 {
            let y = spread.sample(-128, 384, &mut rng);
            assert!((-128..384).contains(&y), "tall sample {y}");
            saw_above_old_top |= y >= 320;
        }
        assert!(saw_above_old_top, "uniform must be able to reach the tall window's top");

        // Constant anchors pin exactly, per dimension.
        let bottom = provider(r#"{"above_bottom": 5}"#);
        assert_eq!(bottom.sample(0, 128, &mut rng), 5);
        let top = provider(r#"{"type":"minecraft:constant","value":{"below_top": 3}}"#);
        assert_eq!(top.sample(0, 128, &mut rng), 124);
        assert_eq!(top.sample(-64, 320, &mut rng), 316);
        let absolute = provider(r#"{"absolute": 70}"#);
        assert_eq!(absolute.sample(-128, 384, &mut rng), 70);
    }

    /// `UniformHeight.sample` (`eia.a` 23-70): an *equal* range is not an empty one —
    /// it takes `Mth.randomBetweenInclusive`'s `nextInt(1)` draw. Only a strictly
    /// inverted range short-circuits (and logs). Dropping the equal-range draw shifted
    /// every later draw of the piece layout by one.
    #[test]
    fn start_height_uniform_draws_match_vanilla_for_degenerate_ranges() {
        let equal = provider(
            r#"{"type":"minecraft:uniform",
                "min_inclusive":{"absolute":5},
                "max_inclusive":{"absolute":5}}"#,
        );
        let mut rng = Lcg::new(11);
        assert_eq!(equal.sample(-64, 320, &mut rng), 5);
        let mut one_draw = Lcg::new(11);
        assert_eq!(one_draw.next_bound(1), 0);
        assert_eq!(
            rng.state48(),
            one_draw.state48(),
            "an equal uniform range must consume exactly the one nextInt(1) draw"
        );

        let inverted = provider(
            r#"{"type":"minecraft:uniform",
                "min_inclusive":{"absolute":9},
                "max_inclusive":{"absolute":2}}"#,
        );
        let mut rng = Lcg::new(11);
        assert_eq!(inverted.sample(-64, 320, &mut rng), 9);
        assert_eq!(
            rng.state48(),
            Lcg::new(11).state48(),
            "an empty uniform range returns the minimum without drawing"
        );

        // A constant start height draws nothing either (`ConstantHeight.sample`).
        let constant = provider(r#"{"absolute": -27}"#);
        let mut rng = Lcg::new(11);
        assert_eq!(constant.sample(-64, 320, &mut rng), -27);
        assert_eq!(rng.state48(), Lcg::new(11).state48());
    }
}

/// Every `Ok(None)` exit of the jigsaw kernel is a *named* refusal, not a silent
/// drop (`AGENTS.md`). These tests are the production path: they call
/// `generate_pieces_with_hm` itself and read the counters it bumps, so a future
/// `return Ok(None)` without a reason fails here.
///
/// The counters are process-global, so each test owns one reason variant.
#[cfg(all(test, megu_vanilla_data))]
mod jigsaw_refusal_tests {
    use super::*;

    fn pool(json: &str, reg: &BReg) -> TemplatePool {
        TemplatePool::parse(&jparse(json.as_bytes()).expect("pool json"), reg).expect("pool")
    }

    fn structure(json: &str) -> JigsawStructure {
        JigsawStructure::parse(
            "spinetest:refusal",
            &jparse(json.as_bytes()).expect("structure json"),
        )
        .expect("structure")
    }

    fn count(reason: JigsawRefusalReason) -> u64 {
        jigsaw_refusal_counts()
            .into_iter()
            .find(|(kind, _)| *kind == reason)
            .map(|(_, seen)| seen)
            .expect("every reason owns a counter")
    }

    /// A repository with only the always-present `minecraft:empty` pool, in the
    /// same shape the datapack loader builds.
    fn repo() -> DatapackRepo {
        DatapackRepo {
            structures: HashMap::new(),
            pools: HashMap::from([(
                "minecraft:empty".to_owned(),
                TemplatePool {
                    fallback: "minecraft:empty".to_owned(),
                    raw_elements: Vec::new(),
                    templates: Vec::new(),
                },
            )]),
            processor_lists: HashMap::from([("minecraft:empty".to_owned(), Vec::new())]),
            templates: HashMap::new(),
        }
    }

    fn one_block_template(state: u32, nbt: Option<Tag>) -> std::sync::Arc<Template> {
        std::sync::Arc::new(Template {
            size: (1, 1, 1),
            palettes: vec![vec![BlockInfo {
                pos: (0, 0, 0),
                state,
                nbt,
            }]],
            entities: Vec::new(),
        })
    }

    /// A one-block template whose only block is the `minecraft:jigsaw` the pool
    /// placement kernel attaches through. `orientation` is vanilla's
    /// `FrontAndTop` name (`north_up`, `south_up`, ...); `target` must equal the
    /// child's `name` for `JigsawBlock.canAttach` to accept the pair.
    fn jigsaw_template(
        reg: &BReg,
        orientation: &str,
        name: &str,
        target: &str,
        pool_id: &str,
    ) -> std::sync::Arc<Template> {
        let state = reg
            .checked_state(
                "minecraft:jigsaw",
                &[("orientation".to_owned(), orientation.to_owned())],
            )
            .expect("jigsaw orientation state");
        let nbt = Tag::Compound(BTreeMap::from([
            (
                crate::nbt::NbtString::text("name"),
                Tag::String(crate::nbt::NbtString::text(name)),
            ),
            (
                crate::nbt::NbtString::text("pool"),
                Tag::String(crate::nbt::NbtString::text(pool_id)),
            ),
            (
                crate::nbt::NbtString::text("target"),
                Tag::String(crate::nbt::NbtString::text(target)),
            ),
            (
                crate::nbt::NbtString::text("final_state"),
                Tag::String(crate::nbt::NbtString::text("minecraft:air")),
            ),
            (
                crate::nbt::NbtString::text("joint"),
                Tag::String(crate::nbt::NbtString::text("rollable")),
            ),
        ]));
        one_block_template(state, Some(nbt))
    }

    /// `placer` chain: `spinetest:start` -> `spinetest:child` (whose *fallback*
    /// carries the only attachable element) so a test can tell "pool templates were
    /// drawn" apart from "fallback templates were drawn".
    fn attachable_repo(reg: &BReg) -> DatapackRepo {
        let mut repo = repo();
        repo.templates.insert(
            "spinetest:root".to_owned(),
            jigsaw_template(
                reg,
                "north_up",
                "minecraft:empty",
                "spinetest:attach",
                "spinetest:child",
            ),
        );
        repo.templates.insert(
            "spinetest:child_piece".to_owned(),
            jigsaw_template(
                reg,
                "south_up",
                "spinetest:attach",
                "minecraft:empty",
                "minecraft:empty",
            ),
        );
        repo.templates.insert(
            "spinetest:decoy".to_owned(),
            one_block_template(reg.state_of("minecraft:stone", None), None),
        );
        repo.pools.insert(
            "spinetest:start".to_owned(),
            pool(
                r#"{"fallback":"minecraft:empty","elements":[{"weight":1,"element":{
                    "element_type":"minecraft:single_pool_element",
                    "location":"spinetest:root","processors":[],"projection":"rigid"}}]}"#,
                reg,
            ),
        );
        repo.pools.insert(
            "spinetest:child".to_owned(),
            pool(
                r#"{"fallback":"spinetest:fallback","elements":[{"weight":1,"element":{
                    "element_type":"minecraft:single_pool_element",
                    "location":"spinetest:decoy","processors":[],"projection":"rigid"}}]}"#,
                reg,
            ),
        );
        repo.pools.insert(
            "spinetest:fallback".to_owned(),
            pool(
                r#"{"fallback":"minecraft:empty","elements":[{"weight":1,"element":{
                    "element_type":"minecraft:single_pool_element",
                    "location":"spinetest:child_piece","processors":[],"projection":"rigid"}}]}"#,
                reg,
            ),
        );
        repo
    }

    const ATTACH_STRUCTURE: &str = r#"{"start_pool":"spinetest:start","size":3,
        "start_height":{"absolute":0},"max_distance_from_center":80,
        "use_expansion_hack":false}"#;

    /// `startPool.getRandomTemplate == EmptyPoolElement.INSTANCE` -> vanilla
    /// `Optional.empty()` with no log line (`addPieces` 93-104).
    #[test]
    fn empty_start_element_refusal_is_counted() {
        let reg = breg().expect("block registry");
        let mut repo = repo();
        repo.pools.insert(
            "spinetest:empty_start".to_owned(),
            pool(
                r#"{"fallback":"minecraft:empty","elements":[{"weight":1,
                    "element":{"element_type":"minecraft:empty_pool_element"}}]}"#,
                reg,
            ),
        );
        let st = structure(
            r#"{"start_pool":"spinetest:empty_start","size":0,"start_height":{"absolute":0},
                "max_distance_from_center":80,"use_expansion_hack":false}"#,
        );
        let before = count(JigsawRefusalReason::EmptyStartElement);
        let mut world = TestJigsawWorld { flat_top: 64 };
        let refused = generate_pieces_with_hm(
            &mut repo,
            &mut world,
            &st,
            "spinetest:empty_start",
            4242,
            3,
            -7,
            -64,
            320,
            reg,
        )
        .expect("an empty start element is a refusal, not an error");
        assert!(refused.is_none(), "an empty start element cannot place");
        assert_eq!(
            count(JigsawRefusalReason::EmptyStartElement),
            before + 1,
            "the silent exit must be counted: {}",
            jigsaw_refusal_summary()
        );
    }

    /// A `start_pool` that is not in the datapack is a refusal with a reason, not an
    /// anonymous `Err` that the live caller can only drop.
    #[test]
    fn missing_start_pool_refusal_is_counted() {
        let reg = breg().expect("block registry");
        let mut repo = repo();
        let st = structure(
            r#"{"start_pool":"spinetest:absent","size":3,"start_height":{"absolute":0},
                "max_distance_from_center":80,"use_expansion_hack":false}"#,
        );
        let before = count(JigsawRefusalReason::MissingStartPool);
        let mut world = TestJigsawWorld { flat_top: 64 };
        let refused = generate_pieces_with_hm(
            &mut repo,
            &mut world,
            &st,
            "spinetest:absent",
            1,
            0,
            0,
            -64,
            320,
            reg,
        )
        .expect("a missing start pool is a refusal");
        assert!(refused.is_none());
        assert_eq!(count(JigsawRefusalReason::MissingStartPool), before + 1);
    }

    /// `getRandomNamedJigsaw` found no anchor: vanilla logs
    /// `No starting jigsaw ... found in start pool ...` and returns empty. This is
    /// `minecraft:ancient_city`'s only start mode (`minecraft:city_anchor`), so the
    /// refusal has to be visible.
    #[test]
    fn missing_start_jigsaw_refusal_is_counted() {
        let reg = breg().expect("block registry");
        let mut repo = attachable_repo(reg);
        let st = structure(
            r#"{"start_pool":"spinetest:start","size":3,"start_height":{"absolute":0},
                "start_jigsaw_name":"minecraft:city_anchor","max_distance_from_center":80,
                "use_expansion_hack":false}"#,
        );
        let before = count(JigsawRefusalReason::StartJigsawMissing);
        let mut world = TestJigsawWorld { flat_top: 64 };
        let refused = generate_pieces_with_hm(
            &mut repo,
            &mut world,
            &st,
            "spinetest:anchor",
            1,
            0,
            0,
            -64,
            320,
            reg,
        )
        .expect("a missing named anchor is a refusal");
        assert!(refused.is_none());
        assert_eq!(count(JigsawRefusalReason::StartJigsawMissing), before + 1);
    }

    struct RejectingBiomeWorld {
        flat_top: i32,
    }

    impl JigsawWorld for RejectingBiomeWorld {
        fn heightmap(&mut self, _x: i32, _z: i32, _kind: HeightmapKind) -> i32 {
            self.flat_top
        }

        fn biome_gate(&mut self, _x: i32, _y: i32, _z: i32) -> BiomeGateVerdict {
            BiomeGateVerdict {
                allowed: false,
                biome: Some("minecraft:ocean".to_owned()),
            }
        }
    }

    /// `Structure.findValidGenerationPoint` -> `isValidBiome` rejecting the stub is
    /// the other silent `Optional.empty()`; it must name itself and the biome.
    #[test]
    fn biome_gate_refusal_is_counted() {
        let reg = breg().expect("block registry");
        let mut repo = attachable_repo(reg);
        let st = structure(ATTACH_STRUCTURE);
        let before = count(JigsawRefusalReason::BiomeGate);
        let mut world = RejectingBiomeWorld { flat_top: 64 };
        let refused = generate_pieces_with_hm(
            &mut repo,
            &mut world,
            &st,
            "spinetest:biome",
            1,
            0,
            0,
            -64,
            320,
            reg,
        )
        .expect("a biome rejection is a refusal");
        assert!(refused.is_none());
        assert_eq!(count(JigsawRefusalReason::BiomeGate), before + 1);
    }

    /// `Placer.tryPlacingChildren` runs on the root even at `depth == maxDepth`:
    /// pool templates are gated on `depth != maxDepth` (`ekv$b` 379-411) but the
    /// fallback templates are added unconditionally (`ekv$b` 412-436). `size: 0`
    /// therefore still attaches the root's fallback children; the port used to
    /// return the bare root here.
    #[test]
    fn size_zero_still_attaches_the_roots_fallback_children() {
        let reg = breg().expect("block registry");
        let mut repo = attachable_repo(reg);
        let st = structure(
            r#"{"start_pool":"spinetest:start","size":0,"start_height":{"absolute":0},
                "max_distance_from_center":80,"use_expansion_hack":false}"#,
        );
        let mut world = TestJigsawWorld { flat_top: 64 };
        let (stub, pieces) = generate_pieces_with_hm(
            &mut repo,
            &mut world,
            &st,
            "spinetest:size_zero",
            7,
            0,
            0,
            -64,
            320,
            reg,
        )
        .expect("generation")
        .expect("the start element is not empty");
        assert_eq!(stub, (0, 0, 0));
        assert_eq!(
            pieces.len(),
            2,
            "the root must still draw its fallback children at depth == maxDepth: {}",
            jigsaw_refusal_summary()
        );
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn live_jigsaw_expansion_respects_depth_and_keep_jigsaws() {
        let reg = crate::block_registry::breg().expect("vanilla block registry");
        let stone = reg.state_of("minecraft:stone", None);
        let planks = reg.state_of("minecraft:oak_planks", None);
        let jig_east = reg
            .checked_state("minecraft:jigsaw", &[("orientation".into(), "east_up".into())])
            .expect("jigsaw east_up");
        let jig_west = reg
            .checked_state("minecraft:jigsaw", &[("orientation".into(), "west_up".into())])
            .expect("jigsaw west_up");

        let make_jigsaw_nbt = |name: &str, target: &str, pool: &str, final_state: &str| {
            let mut m = BTreeMap::new();
            m.insert(crate::nbt::NbtString::text("name"), Tag::String(crate::nbt::NbtString::text(name)));
            m.insert(crate::nbt::NbtString::text("target"), Tag::String(crate::nbt::NbtString::text(target)));
            m.insert(crate::nbt::NbtString::text("pool"), Tag::String(crate::nbt::NbtString::text(pool)));
            m.insert(crate::nbt::NbtString::text("final_state"), Tag::String(crate::nbt::NbtString::text(final_state)));
            m.insert(crate::nbt::NbtString::text("joint"), Tag::String(crate::nbt::NbtString::text("aligned")));
            Tag::Compound(m)
        };

        let root_tpl = Template {
            size: (2, 1, 1),
            palettes: vec![vec![
                BlockInfo { pos: (0, 0, 0), state: stone, nbt: None },
                BlockInfo {
                    pos: (1, 0, 0),
                    state: jig_east,
                    nbt: Some(make_jigsaw_nbt(
                        "minecraft:start",
                        "minecraft:link",
                        "megu:child_pool",
                        "minecraft:oak_planks",
                    )),
                },
            ]],
            entities: Vec::new(),
        };
        let child_tpl = Template {
            size: (2, 1, 1),
            palettes: vec![vec![
                BlockInfo {
                    pos: (0, 0, 0),
                    state: jig_west,
                    nbt: Some(make_jigsaw_nbt(
                        "minecraft:link",
                        "minecraft:empty",
                        "minecraft:empty",
                        "minecraft:oak_planks",
                    )),
                },
                BlockInfo { pos: (1, 0, 0), state: planks, nbt: None },
            ]],
            entities: Vec::new(),
        };

        let root_el = PoolElement::Single {
            location: "megu:root_piece".to_owned(),
            processors: ProcessorRef::Named("minecraft:empty".to_owned()),
            projection: Projection::Rigid,
            override_liquid_settings: None,
        };
        let child_el = PoolElement::Single {
            location: "megu:child_piece".to_owned(),
            processors: ProcessorRef::Named("minecraft:empty".to_owned()),
            projection: Projection::Rigid,
            override_liquid_settings: None,
        };

        let mut pools = HashMap::new();
        pools.insert(
            "megu:root_pool".to_owned(),
            TemplatePool {
                fallback: "minecraft:empty".to_owned(),
                raw_elements: vec![(1, root_el.clone())],
                templates: vec![root_el],
            },
        );
        pools.insert(
            "megu:child_pool".to_owned(),
            TemplatePool {
                fallback: "minecraft:empty".to_owned(),
                raw_elements: vec![(1, child_el.clone())],
                templates: vec![child_el],
            },
        );
        pools.insert(
            "minecraft:empty".to_owned(),
            TemplatePool {
                fallback: "minecraft:empty".to_owned(),
                raw_elements: Vec::new(),
                templates: Vec::new(),
            },
        );

        let mut templates = HashMap::new();
        templates.insert("megu:root_piece".to_owned(), std::sync::Arc::new(root_tpl));
        templates.insert("megu:child_piece".to_owned(), std::sync::Arc::new(child_tpl));

        let mut repo = DatapackRepo {
            structures: HashMap::new(),
            pools,
            processor_lists: HashMap::new(),
            templates,
        };

        // depth 0 with keep_jigsaws=true: only the root piece (2 blocks), jigsaw kept.
        let depth0 = expand_jigsaw_with_repo(
            &mut repo,
            "megu:root_pool",
            "minecraft:start",
            (10, 64, 10),
            0,
            true,
            42,
            -64,
            320,
            reg,
        )
        .expect("depth 0 expansion");
        assert_eq!(depth0.len(), 2);
        assert!(depth0.iter().any(|b| reg.name_of(b.state) == "minecraft:jigsaw"));

        // depth 1 with keep_jigsaws=false: root + attached child (4 blocks), all jigsaws replaced by final_state.
        let depth1 = expand_jigsaw_with_repo(
            &mut repo,
            "megu:root_pool",
            "minecraft:start",
            (10, 64, 10),
            1,
            false,
            42,
            -64,
            320,
            reg,
        )
        .expect("depth 1 expansion");
        assert_eq!(depth1.len(), 4);
        assert!(
            depth1.iter().all(|b| reg.name_of(b.state) != "minecraft:jigsaw"),
            "keep_jigsaws=false must replace jigsaw blocks with final_state"
        );
        assert_eq!(
            depth1.iter().filter(|b| b.state == planks).count(),
            3,
            "two replaced jigsaws + child planks"
        );

        // Unknown pool fails cleanly.
        assert!(expand_jigsaw_with_repo(
            &mut repo,
            "megu:nonexistent_pool",
            "minecraft:empty",
            (10, 64, 10),
            1,
            false,
            42,
            -64,
            320,
            reg,
        )
        .is_err());
    }

    /// A new variant must not silently share another reason's counter.
    #[test]
    fn refusal_reasons_own_distinct_counters_and_labels() {
        let mut labels = std::collections::BTreeSet::new();
        for (index, reason) in JigsawRefusalReason::ALL.iter().enumerate() {
            assert_eq!(reason.index(), index, "{} moved", reason.label());
            assert!(labels.insert(reason.label()), "duplicate label {}", reason.label());
        }
        assert_eq!(
            jigsaw_refusal_counts().len(),
            JigsawRefusalReason::ALL.len()
        );
    }
}
