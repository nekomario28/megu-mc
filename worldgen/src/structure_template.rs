//! StructureTemplate load, processing and bounded full-cube terrain placement.
//! Load/processing remain read-only; solid placement writes through the generation context.
use crate::block_registry::BReg;
use crate::nbt::{NbtString, Tag};
use std::collections::BTreeMap;

pub type Pos = (i32, i32, i32);

fn add_pos(pos: Pos, offset: Pos) -> Pos {
    (pos.0.wrapping_add(offset.0), pos.1.wrapping_add(offset.1), pos.2.wrapping_add(offset.2))
}

fn transformed_block_pos(
    pos: Pos,
    mirror: crate::structure_transform::Mirror,
    rotation: crate::structure_transform::Rotation,
    pivot: Pos,
    origin: Pos,
) -> Pos {
    add_pos(crate::structure_transform::block(pos, mirror, rotation, pivot), origin)
}

fn positioned_block(original: &BlockInfo, placement: Placement) -> BlockInfo {
    let mut current = original.clone();
    current.pos = transformed_block_pos(original.pos, placement.mirror, placement.rotation, placement.pivot, placement.origin);
    current
}
#[derive(Clone, Debug)]
pub struct BlockInfo {
    pub pos: Pos,
    pub state: u32,
    pub nbt: Option<Tag>,
}
#[derive(Clone, Debug)]
pub struct EntityInfo {
    pub pos: [f64; 3],
    pub block_pos: Pos,
    pub nbt: Tag,
}
/// One `placeEntities` record after the mirror/rotation transform: `pos` is the
/// stored doubles `transform(Vec3)` produces plus the placement origin — the
/// exact triple `Entity.moveTo` reads — `block_pos` is the anchor the clip-box
/// filter tests, `id` is the entity type the constructor resolves, and
/// `yaw`/`pitch` are what `moveTo` applies (`pitch` is never transformed).
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedEntity {
    pub pos: [f64; 3],
    pub block_pos: Pos,
    pub yaw: f32,
    #[cfg(all(any(test, feature = "test-support"), megu_vanilla_data))]
    pub pitch: f32,
    pub id: String,
}
#[derive(Clone, Debug)]
pub struct Template {
    pub size: Pos,
    pub palettes: Vec<Vec<BlockInfo>>,
    pub entities: Vec<EntityInfo>,
}

/// `StructureTemplate.placeEntities`' entity compound as the payload wire carries it.
///
/// Vanilla keeps the loaded compound (`EntityType.loadEntityRecursive`) and lets the
/// constructor read it; the payload cannot hold a `Tag`, so the identical tree is
/// serialized as the unnamed root compound `nbt::write_named` writes — the same
/// encoding `GenerationPayload::BlockEntityNbt` uses, so `main.rs` decodes both with
/// `nbt::read_named`. An encoder failure is a real defect (the tree came from a
/// decoder), so it is named on stderr rather than turned into a silent bare spawn.
pub fn entity_nbt_bytes(id: &str, nbt: &Tag) -> Option<Vec<u8>> {
    match crate::nbt::write_named(&NbtString::text(""), nbt) {
        Ok(bytes) => Some(bytes),
        Err(reason) => {
            eprintln!(
                "megu-server: structure entity {id}: compound not serializable for the payload wire: {reason}"
            );
            None
        }
    }
}

fn integer_pos(value: &Tag) -> Result<Pos, &'static str> {
    let values = value
        .list()
        .ok_or("template position must be an int list")?;
    if values.len() != 3 {
        return Err("template position must have three coordinates");
    }
    Ok((
        values[0].int().ok_or("template coordinate must be int")?,
        values[1].int().ok_or("template coordinate must be int")?,
        values[2].int().ok_or("template coordinate must be int")?,
    ))
}
pub fn field<'a>(value: &'a Tag, key: &str) -> Result<&'a Tag, &'static str> {
    value.get(key).ok_or("missing template field")
}
pub fn list<'a>(value: &'a Tag, key: &str) -> Result<&'a [Tag], &'static str> {
    field(value, key)?
        .list()
        .ok_or("template field must be list")
}
fn state_from_tag(value: &Tag, reg: &BReg) -> Result<u32, &'static str> {
    let name = field(value, "Name")?
        .string()
        .ok_or("palette name must be string")?
        .to_utf8()
        .map_err(|_| "invalid palette name UTF-16")?;
    let mut properties = Vec::new();
    if let Some(value) = value.get("Properties") {
        let Tag::Compound(values) = value else {
            return Err("palette properties must be compound");
        };
        for (key, value) in values {
            properties.push((
                key.to_utf8().map_err(|_| "invalid property key")?,
                value
                    .string()
                    .ok_or("property value must be string")?
                    .to_utf8()
                    .map_err(|_| "invalid property value")?,
            ));
        }
    }
    reg.checked_state(&name, &properties)
        .ok_or("unknown palette block or property")
}

/// Coordinates are transformed before processing, states only during placement.
#[derive(Clone, Copy)]
pub struct Placement {
    pub origin: Pos,
    pub pivot: Pos,
    pub mirror: crate::structure_transform::Mirror,
    pub rotation: crate::structure_transform::Rotation,
}

pub fn state_from_json(value: &crate::json::J, reg: &BReg) -> Result<u32, &'static str> {
    use crate::json::J;
    let Some(J::Str(name)) = value.get("Name") else {
        return Err("missing template state name");
    };
    let mut properties = Vec::new();
    if let Some(props) = value.get("Properties") {
        let J::Obj(props) = props else {
            return Err("template state properties must be an object");
        };
        for (key, val) in props {
            let J::Str(val) = val else {
                return Err("template state property must be a string");
            };
            properties.push((key.clone(), val.clone()));
        }
    }
    reg.checked_state(name, &properties)
        .ok_or("unknown template state")
}

/// `Entity.load` reads yaw/pitch from the `Rotation` list, which native writes
/// as exactly two floats. A missing list defaults both to `0.0`; a present one
/// that is not a float list fails closed — the spawn path would otherwise lose
/// the entity to `loadEntityRecursive`'s empty `Optional`.
fn entity_rotation(nbt: &Tag) -> Result<(f32, f32), &'static str> {
    let Some(tag) = nbt.get("Rotation") else {
        return Ok((0.0, 0.0));
    };
    let items = tag
        .list()
        .ok_or("template entity Rotation must be a float list")?;
    let at = |i: usize| -> Result<f32, &'static str> {
        match items.get(i) {
            None => Ok(0.0),
            Some(Tag::Float(bits)) => Ok(f32::from_bits(*bits)),
            Some(_) => Err("template entity Rotation must be a float list"),
        }
    };
    let (yaw, pitch) = (at(0)?, at(1)?);
    if !yaw.is_finite() || !pitch.is_finite() {
        return Err("template entity Rotation is not finite");
    }
    Ok((yaw, pitch))
}

/// `Mth.wrapDegrees`: fold an angle into `[-180, 180)`.
fn wrap_degrees(angle: f32) -> f32 {
    let wrapped = angle % 360.0;
    if wrapped >= 180.0 {
        wrapped - 360.0
    } else if wrapped < -180.0 {
        wrapped + 360.0
    } else {
        wrapped
    }
}

/// The yaw `placeEntities` computes: `f = entity.mirror(mirror)` then
/// `f += entity.rotate(rotation) - entity.getYRot()`.
///
/// `Entity.mirror` (`bsr.a(dkv)`) is `wrapDegrees(yaw)`, then `-w` for
/// `FRONT_BACK` (inverts x — this port's `FrontBack`) and `180 - w` for
/// `LEFT_RIGHT` (inverts z — this port's `LeftRight`); `Entity.rotate`
/// (`bsr.a(dmm)`) is `wrapDegrees(yaw)` plus 0/90/180/270 for
/// none/CW90/CW180/CCW90. `getYRot()` in the subtraction is the stored yaw
/// un-updated, so `w` is used twice rather than the wrapped result replacing it.
fn transformed_yaw(
    raw_yaw: f32,
    mirror: crate::structure_transform::Mirror,
    rotation: crate::structure_transform::Rotation,
) -> f32 {
    use crate::structure_transform::{Mirror, Rotation};
    let wrapped = wrap_degrees(raw_yaw);
    let mirrored = match mirror {
        Mirror::None => wrapped,
        Mirror::LeftRight => 180.0 - wrapped,
        Mirror::FrontBack => -wrapped,
    };
    let rotated = wrapped
        + match rotation {
            Rotation::None => 0.0,
            Rotation::Clockwise90 => 90.0,
            Rotation::Clockwise180 => 180.0,
            Rotation::Counterclockwise90 => 270.0,
        };
    mirrored + rotated - raw_yaw
}

fn parse_tag_identity(raw: &str, require_hash: bool) -> Result<String, &'static str> {
    let tag = if require_hash {
        raw.strip_prefix('#')
            .filter(|tag| !tag.is_empty())
            .ok_or("protected blocks requires a tag identity")?
    } else {
        if raw.is_empty() || raw.starts_with('#') {
            return Err("invalid tag identity");
        }
        raw
    };
    let tag = crate::block_registry::ns_name(tag);
    let (namespace, path) = tag
        .split_once(':')
        .ok_or("invalid tag identity")?;
    if namespace.is_empty()
        || !namespace.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b)
        })
        || path.is_empty()
        || !path.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || b"/_.-".contains(&b)
        })
    {
        return Err("invalid tag identity");
    }
    Ok(tag)
}

fn json_array_field<'a>(value: &'a crate::json::J, key: &str, err: &'static str) -> Result<&'a [crate::json::J], &'static str> {
    value.get(key).and_then(|v| v.as_arr().map(Vec::as_slice)).ok_or(err)
}

fn finite_probability(value: &crate::json::J, key: &str, missing: &'static str, invalid: &'static str) -> Result<f32, &'static str> {
    let Some(crate::json::J::Num(probability)) = value.get(key) else {
        return Err(missing);
    };
    let probability = *probability as f32;
    if !probability.is_finite() {
        return Err(invalid);
    }
    Ok(probability)
}

fn rule_block_name(value: &crate::json::J, reg: &BReg) -> Result<String, &'static str> {
    let name = value.get("block").ok_or("missing rule block")?.str();
    let state = reg.checked_state(name, &[]).ok_or("unknown rule block")?;
    Ok(reg.name_of(state).to_owned())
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
    fn parse(value: &crate::json::J, reg: &BReg) -> Result<Self, &'static str> {
        use crate::json::J;
        match value.get("predicate_type").map(J::str) {
            Some("minecraft:always_true") => Ok(Self::Always),
            Some("minecraft:block_match") => Ok(Self::Block(rule_block_name(value, reg)?)),
            Some("minecraft:random_block_match") => {
                let name = rule_block_name(value, reg)?;
                let probability = finite_probability(
                    value,
                    "probability",
                    "missing random block match probability",
                    "invalid random block match probability",
                )?;
                Ok(Self::RandomBlock { name, probability })
            }
            Some("minecraft:tag_match") => {
                let Some(J::Str(tag)) = value.get("tag") else {
                    return Err("missing rule tag");
                };
                Ok(Self::Tag(parse_tag_identity(tag, false)?))
            }
            Some("minecraft:blockstate_match") => {
                let bs = value
                    .get("block_state")
                    .ok_or("missing rule block_state")?;
                Ok(Self::BlockState(state_from_json(bs, reg)?))
            }
            Some("minecraft:random_blockstate_match") => {
                let bs = value
                    .get("block_state")
                    .ok_or("missing rule block_state")?;
                let probability = finite_probability(
                    value,
                    "probability",
                    "missing random blockstate match probability",
                    "invalid random blockstate match probability",
                )?;
                Ok(Self::RandomBlockState {
                    state: state_from_json(bs, reg)?,
                    probability,
                })
            }
            _ => Err("unsupported template rule test"),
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
    fn roll(&self, rng: &mut crate::generation_math::Lcg) -> bool {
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
    fn opt_f32(value: &crate::json::J, key: &str, default: f32) -> Result<f32, &'static str> {
        match value.get(key) {
            None => Ok(default),
            Some(crate::json::J::Num(v)) if (*v as f32).is_finite() => Ok(*v as f32),
            _ => Err("invalid position predicate float field"),
        }
    }
    fn opt_i32(value: &crate::json::J, key: &str, default: i32) -> Result<i32, &'static str> {
        match value.get(key) {
            None => Ok(default),
            Some(crate::json::J::Num(v)) if v.is_finite() && v.fract() == 0.0 => Ok(*v as i32),
            _ => Err("invalid position predicate int field"),
        }
    }
    fn linear_pos_fields(value: &crate::json::J) -> Result<(f32, f32, i32, i32), &'static str> {
        Ok((Self::opt_f32(value, "min_chance", 0.0)?, Self::opt_f32(value, "max_chance", 0.0)?, Self::opt_i32(value, "min_dist", 0)?, Self::opt_i32(value, "max_dist", 0)?))
    }

    fn parse(value: &crate::json::J) -> Result<Self, &'static str> {
        use crate::json::J;
        match value.get("predicate_type").map(J::str) {
            Some("minecraft:always_true") => Ok(Self::Always),
            Some("minecraft:axis_aligned_linear_pos") => {
                let (min_chance, max_chance, min_dist, max_dist) = Self::linear_pos_fields(value)?;
                if min_dist >= max_dist {
                    return Err("axis_aligned_linear_pos requires min_dist < max_dist");
                }
                let axis = match value.get("axis") {
                    None => 1,
                    Some(J::Str(a)) => match a.as_str() {
                        "x" => 0,
                        "y" => 1,
                        "z" => 2,
                        _ => return Err("unknown axis in axis_aligned_linear_pos"),
                    },
                    _ => return Err("axis must be a string"),
                };
                Ok(Self::AxisAlignedLinearPos {
                    min_chance,
                    max_chance,
                    min_dist,
                    max_dist,
                    axis,
                })
            }
            Some("minecraft:linear_pos") => {
                let (min_chance, max_chance, min_dist, max_dist) = Self::linear_pos_fields(value)?;
                if min_dist >= max_dist {
                    return Err("linear_pos requires min_dist < max_dist");
                }
                Ok(Self::LinearPos {
                    min_chance,
                    max_chance,
                    min_dist,
                    max_dist,
                })
            }
            _ => Err("unsupported template rule position test"),
        }
    }
    fn clamped_chance(dist: i32, min_dist: i32, max_dist: i32, min_chance: f32, max_chance: f32) -> f32 {
        let t = (dist as f32 - min_dist as f32) / (max_dist as f32 - min_dist as f32);
        if t < 0.0 {
            min_chance
        } else if t > 1.0 {
            max_chance
        } else {
            min_chance + t * (max_chance - min_chance)
        }
    }
    fn matches(
        &self,
        world_pos: Pos,
        pivot: Pos,
        rng: &mut crate::generation_math::Lcg,
    ) -> bool {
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
                let dx = (world_pos.0.wrapping_sub(pivot.0)) as f32;
                let dy = (world_pos.1.wrapping_sub(pivot.1)) as f32;
                let dz = (world_pos.2.wrapping_sub(pivot.2)) as f32;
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
    fn parse(value: &crate::json::J) -> Result<Self, &'static str> {
        use crate::json::J;
        match value.get("type").map(J::str) {
            Some("minecraft:passthrough") => Ok(Self::Passthrough),
            Some("minecraft:append_loot") => {
                let Some(J::Str(loot_table)) = value.get("loot_table") else {
                    return Err("append_loot requires loot_table string");
                };
                if loot_table.is_empty() {
                    return Err("append_loot loot_table cannot be empty");
                }
                Ok(Self::AppendLoot(crate::block_registry::ns_name(loot_table)))
            }
            _ => Err("unsupported template rule block entity modifier"),
        }
    }
    fn apply(&self, rng: &mut crate::generation_math::Lcg, current: Option<Tag>) -> Option<Tag> {
        match self {
            Self::Passthrough => current,
            Self::AppendLoot(loot_table) => {
                let mut map = match current {
                    Some(Tag::Compound(map)) => map,
                    _ => BTreeMap::new(),
                };
                map.insert(
                    NbtString::text("LootTable"),
                    Tag::String(NbtString::text(loot_table)),
                );
                map.insert(NbtString::text("LootTableSeed"), Tag::Long(rng.next_i64()));
                Some(Tag::Compound(map))
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct BlockRule {
    input: RuleTest,
    location: RuleTest,
    position: PosRuleTest,
    output: u32,
    modifier: BlockEntityModifier,
}

#[derive(Clone, Debug)]
pub enum RottableBlocks {
    Names(Vec<String>),
    Tag(String),
}

/// Supported processor shapes mapped to native 1.21.1 `StructureProcessor` semantics.
#[derive(Clone, Debug)]
pub enum Processor {
    BlockIgnore(Vec<String>),
    BlockRot {
        integrity: f32,
        rottable: Option<RottableBlocks>,
    },
    Protected(String),
    Rules(Vec<BlockRule>),
    Gravity {
        heightmap: crate::block_registry::HeightmapKind,
        offset: i32,
    },
    BlackstoneReplace,
    LavaSubmergedBlock,
    Capped {
        delegate: Box<Processor>,
        limit: CappedLimit,
    },
}

#[derive(Clone, Debug)]
pub enum CappedLimit {
    Const(i32),
    Uniform(i32, i32),
    BiasBottom(i32, i32),
    VeryBias(i32, i32),
    Clamped(Box<CappedLimit>, i32, i32),
    Trap(i32, i32, i32),
    Norm(f64, f64, i32, i32),
    Weighted(Vec<(i32, CappedLimit)>),
}

impl CappedLimit {
    fn min_inclusive(&self) -> i32 {
        match self {
            Self::Const(v) => *v,
            Self::Uniform(a, _)
            | Self::BiasBottom(a, _)
            | Self::VeryBias(a, _)
            | Self::Trap(a, _, _) => *a,
            Self::Clamped(_, a, _) => *a,
            Self::Norm(_, _, a, _) => *a,
            Self::Weighted(l) => l.iter().map(|(_, p)| p.min_inclusive()).min().unwrap_or(0),
        }
    }

    fn max_inclusive(&self) -> i32 {
        match self {
            Self::Const(v) => *v,
            Self::Uniform(_, b)
            | Self::BiasBottom(_, b)
            | Self::VeryBias(_, b)
            | Self::Trap(_, b, _) => *b,
            Self::Clamped(_, _, b) => *b,
            Self::Norm(_, _, _, b) => *b,
            Self::Weighted(l) => l.iter().map(|(_, p)| p.max_inclusive()).max().unwrap_or(0),
        }
    }

    fn parse(j: &crate::json::J) -> Option<Self> {
        use crate::json::{J, jarr, jint, jnum, js, jstr};
        if let J::Num(n) = j {
            return Some(Self::Const(*n as i32));
        }
        let ty = jstr(j, "type")?;
        let ty = ty.strip_prefix("minecraft:").unwrap_or(&ty);
        let bounded = |ctor: fn(i32, i32) -> Self| ctor(
            jint(j, "min_inclusive", jint(j, "min", 0)),
            jint(j, "max_inclusive", jint(j, "max", 0)),
        );
        Some(match ty {
            "constant" | "literal" => Self::Const(jint(j, "value", jint(j, "constant", 0))),
            "uniform" => bounded(Self::Uniform),
            "biased_to_bottom" => bounded(Self::BiasBottom),
            "very_biased_to_bottom" => bounded(Self::VeryBias),
            "clamped" => Self::Clamped(
                Box::new(Self::parse(js(j, "source")?)?),
                jint(j, "min_inclusive", 0),
                jint(j, "max_inclusive", 0),
            ),
            "trapezoid" => Self::Trap(
                jint(j, "min_inclusive", jint(j, "min", 0)),
                jint(j, "max_inclusive", jint(j, "max", 0)),
                jint(j, "plateau", 0),
            ),
            "clamped_normal" => Self::Norm(
                jnum(j, "mean").unwrap_or(0.0),
                jnum(j, "deviation").unwrap_or(1.0),
                jint(j, "min_inclusive", 0),
                jint(j, "max_inclusive", 0),
            ),
            "weighted_list" => {
                let mut v = vec![];
                for e in jarr(j, "distribution")? {
                    let w = jint(e, "weight", 1);
                    let d = js(e, "data").unwrap_or(e);
                    v.push((w, Self::parse(d)?));
                }
                Self::Weighted(v)
            }
            _ => return None,
        })
    }
}

/// `BlackstoneReplaceProcessor`'s `ImmutableMap<Block, Block>`.
///
/// Vanilla owner: `BlackstoneReplaceProcessor`, which builds the map in a static initializer from
/// code — no `processor_list` document, datapack entry or registry file expresses it (the pack's
/// 40 `processor_list` files carry `rule` processors and degradation percentages, never this
/// replacement map), so the map has to come from a jar read. It comes from the pinned behaviour
/// artifact's `blackstone_replacements` section, which `tools/block_behaviour_facts.py` extracts
/// out of that initializer; this function is the only reader.
///
/// A block the map does not carry — and every block in a checkout with no artifact — answers
/// `None`, which leaves the placement untouched instead of guessing a replacement.
fn blackstone_replacement(name: &str) -> Option<&'static str> {
    crate::block_registry::block_behaviour_facts()
        .and_then(|facts| facts.blackstone_replacement(name))
}

fn sample_inclusive_lcg(a: i32, b: i32, rng: &mut crate::generation_math::Lcg) -> i32 {
    if a >= b { a } else { a + rng.next_bound(b - a + 1) }
}

fn sample_ip_lcg(ip: &CappedLimit, rng: &mut crate::generation_math::Lcg) -> i32 {
    match ip {
        CappedLimit::Const(v) => *v,
        CappedLimit::Uniform(a, b) => sample_inclusive_lcg(*a, *b, rng),
        CappedLimit::BiasBottom(a, b) => {
            if a >= b {
                *a
            } else {
                let bound = rng.next_bound(b - a + 1) + 1;
                a + rng.next_bound(bound)
            }
        }
        CappedLimit::VeryBias(a, b) => {
            if a >= b {
                *a
            } else {
                sample_inclusive_lcg(*a, *b, rng)
                    .min(sample_inclusive_lcg(*a, *b, rng))
                    .min(sample_inclusive_lcg(*a, *b, rng))
            }
        }
        CappedLimit::Clamped(inner, lo, hi) => sample_ip_lcg(inner, rng).clamp(*lo, *hi),
        CappedLimit::Trap(a, b, pl) => {
            if b - a - pl < 0 {
                return *a;
            }
            let lo = a + (b - a - pl) / 2;
            let hi = b - (b - a - pl) / 2;
            let v = sample_inclusive_lcg(*a, *b, rng);
            if v > lo && v < hi {
                hi - (v - lo)
            } else {
                v
            }
        }
        CappedLimit::Norm(mean, dev, lo, hi) => {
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
        CappedLimit::Weighted(list) => {
            let total: i32 = list.iter().map(|(w, _)| (*w).max(0)).sum();
            if total <= 0 {
                return 0;
            }
            let mut roll = rng.next_bound(total);
            for (w, p) in list {
                roll -= (*w).max(0);
                if roll < 0 {
                    return sample_ip_lcg(p, rng);
                }
            }
            list.last().map_or(0, |(_, p)| sample_ip_lcg(p, rng))
        }
    }
}

fn parse_block_ignore_processor(value: &crate::json::J, reg: &BReg) -> Result<Processor, &'static str> {
    let blocks = json_array_field(value, "blocks", "missing block_ignore blocks")?;
    let names = blocks
        .iter()
        .map(|b| Ok(reg.name_of(state_from_json(b, reg)?).to_owned()))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Processor::BlockIgnore(names))
}

fn parse_rottable_blocks(value: &crate::json::J, reg: &BReg) -> Result<Option<RottableBlocks>, &'static str> {
    use crate::json::J;
    match value.get("rottable_blocks") {
        None => Ok(None),
        Some(J::Arr(values)) => {
            let names = values
                .iter()
                .map(|v| {
                    let J::Str(name) = v else {
                        return Err("rottable block must be an identity");
                    };
                    let state = reg
                        .checked_state(name, &[])
                        .ok_or("unknown rottable block")?;
                    Ok(reg.name_of(state).to_owned())
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Some(RottableBlocks::Names(names)))
        }
        Some(J::Str(tag)) => Ok(Some(RottableBlocks::Tag(parse_tag_identity(tag, true)?))),
        _ => Err("unsupported rottable holder set"),
    }
}

fn parse_block_rot_processor(value: &crate::json::J, reg: &BReg) -> Result<Processor, &'static str> {
    use crate::json::J;
    let Some(J::Num(integrity)) = value.get("integrity") else {
        return Err("missing block rot integrity");
    };
    let integrity = *integrity as f32;
    // Native floatRange compares boxed floats: -0.0 sorts below +0.0.
    if !integrity.is_finite() || integrity.is_sign_negative() || integrity > 1.0 {
        return Err("block rot integrity outside 0..=1");
    }
    Ok(Processor::BlockRot {
        integrity,
        rottable: parse_rottable_blocks(value, reg)?,
    })
}

fn parse_block_rule(value: &crate::json::J, reg: &BReg) -> Result<BlockRule, &'static str> {
    let position = match value.get("position_predicate") {
        None => PosRuleTest::Always,
        Some(p) => PosRuleTest::parse(p)?,
    };
    let modifier = match value.get("block_entity_modifier") {
        None => BlockEntityModifier::Passthrough,
        Some(m) => BlockEntityModifier::parse(m)?,
    };
    let output = value.get("output_state").ok_or("missing rule output state")?;
    Ok(BlockRule {
        input: RuleTest::parse(
            value.get("input_predicate").ok_or("missing rule input test")?,
            reg,
        )?,
        location: RuleTest::parse(
            value.get("location_predicate").ok_or("missing rule location test")?,
            reg,
        )?,
        position,
        output: state_from_json(output, reg)?,
        modifier,
    })
}

fn parse_rules_processor(value: &crate::json::J, reg: &BReg) -> Result<Processor, &'static str> {
    let rules = json_array_field(value, "rules", "missing template rules")?;
    Ok(Processor::Rules(
        rules
            .iter()
            .map(|rule| parse_block_rule(rule, reg))
            .collect::<Result<Vec<_>, _>>()?,
    ))
}

fn parse_gravity_processor(value: &crate::json::J) -> Result<Processor, &'static str> {
    use crate::json::J;
    let heightmap = match value.get("heightmap") {
        None => crate::block_registry::HeightmapKind::WorldSurfaceWg,
        Some(J::Str(name)) => crate::block_registry::HeightmapKind::parse(name)
            .ok_or("unknown gravity heightmap")?,
        _ => return Err("gravity heightmap must be string"),
    };
    let offset = match value.get("offset") {
        None => 0,
        Some(J::Num(v)) if v.is_finite() && v.fract() == 0.0 => *v as i32,
        _ => return Err("gravity offset must be int"),
    };
    Ok(Processor::Gravity { heightmap, offset })
}

fn parse_capped_processor(value: &crate::json::J, reg: &BReg) -> Result<Processor, &'static str> {
    let delegate = value
        .get("delegate")
        .ok_or("missing capped processor delegate")?;
    let limit_json = value
        .get("limit")
        .ok_or("missing capped processor limit")?;
    let limit = CappedLimit::parse(limit_json).ok_or("unsupported capped processor limit")?;
    if limit.min_inclusive() < 1 {
        return Err("capped processor limit must be positive");
    }
    Ok(Processor::Capped {
        delegate: Box::new(Processor::parse(delegate, reg)?),
        limit,
    })
}

impl Processor {
    /// Reject an unsupported required child rather than shorten a processor list.
    pub fn list(value: &crate::json::J, reg: &BReg) -> Result<Vec<Self>, &'static str> {
        let processors = json_array_field(value, "processors", "missing template processor list")?;
        processors.iter().map(|p| Self::parse(p, reg)).collect()
    }
    #[cfg(all(any(test, feature = "test-support"), megu_vanilla_data))]
    pub fn from_json(value: &crate::json::J, reg: &BReg) -> Result<Self, &'static str> {
        Self::parse(value, reg)
    }
    fn parse(value: &crate::json::J, reg: &BReg) -> Result<Self, &'static str> {
        use crate::json::J;
        match value.get("processor_type").map(J::str) {
            Some("minecraft:block_ignore") => parse_block_ignore_processor(value, reg),
            Some("minecraft:block_rot") => parse_block_rot_processor(value, reg),
            Some("minecraft:protected_blocks") => {
                let Some(J::Str(name)) = value.get("value") else {
                    return Err("missing protected block identity");
                };
                Ok(Self::Protected(parse_tag_identity(name, true)?))
            }
            Some("minecraft:rule") => parse_rules_processor(value, reg),
            Some("minecraft:gravity") => parse_gravity_processor(value),
            Some("minecraft:blackstone_replace") => Ok(Self::BlackstoneReplace),
            Some("minecraft:lava_submerged_block") => Ok(Self::LavaSubmergedBlock),
            Some("minecraft:capped") => parse_capped_processor(value, reg),
            _ => Err("unsupported template processor type"),
        }
    }
}

#[expect(clippy::too_many_arguments, reason = "preserve the established placement and simulation call signature")]
fn apply_single_processor(
    processor: &Processor,
    original: &BlockInfo,
    current: &mut BlockInfo,
    pivot: Pos,
    reg: &BReg,
    world: &mut impl FnMut(Pos) -> u32,
    draw: &mut impl FnMut(Pos) -> f32,
    heightmap: &mut impl FnMut(crate::block_registry::HeightmapKind, i32, i32) -> i32,
) -> bool {
    match processor {
        Processor::BlockIgnore(names) => {
            let cur_name = reg.name_of(current.state);
            if names.iter().any(|n| n == cur_name) {
                return false;
            }
        }
        Processor::BlockRot {
            integrity,
            rottable,
        } => {
            // Membership uses the source snapshot, not preceding rule output.
            let rot_eligible = match rottable {
                None => true,
                Some(RottableBlocks::Names(names)) => {
                    names.iter().any(|n| n == reg.name_of(original.state))
                }
                Some(RottableBlocks::Tag(tag)) => reg.in_tag(original.state, tag),
            };
            if rot_eligible && draw(current.pos) > *integrity {
                return false;
            }
        }
        Processor::Protected(tag) => {
            if reg.in_tag(world(current.pos), tag) {
                return false;
            }
        }
        Processor::Rules(rules) => {
            let mut rule_rng = crate::generation_math::Lcg::new(
                crate::generation_math::hash_block_pos(current.pos.0, current.pos.1, current.pos.2)
                    as u64,
            );
            let existing = world(current.pos);
            if let Some(rule) = rules.iter().find(|r| {
                r.input.matches(current.state, reg)
                    && r.input.roll(&mut rule_rng)
                    && r.location.matches(existing, reg)
                    && r.location.roll(&mut rule_rng)
                    && r.position.matches(current.pos, pivot, &mut rule_rng)
            }) {
                current.state = rule.output;
                current.nbt = rule.modifier.apply(&mut rule_rng, current.nbt.take());
            }
        }
        Processor::Gravity {
            heightmap: kind,
            offset,
        } => {
            let surface = heightmap(*kind, current.pos.0, current.pos.2);
            current.pos.1 = surface.wrapping_add(*offset).wrapping_add(original.pos.1);
        }
        Processor::BlackstoneReplace => {
            if let Some(replacement) = blackstone_replacement(reg.name_of(current.state)) {
                let mut next = reg.state_of(replacement, None);
                for prop in ["facing", "half", "type"] {
                    if let Some(val) = reg.get_prop(current.state, prop) {
                        next = reg.with_prop(next, prop, &val);
                    }
                }
                current.state = next;
            }
        }
        Processor::LavaSubmergedBlock => {
            if reg.name_of(world(current.pos)) == "minecraft:lava"
                && !reg.is_collision_shape_full_block(current.state)
            {
                current.state = reg.state_of("minecraft:lava", None);
            }
        }
        Processor::Capped { .. } => {}
    }
    true
}

fn compound_values<'a>(tag: &'a Tag, err: &'static str) -> Result<&'a BTreeMap<NbtString, Tag>, &'static str> {
    let Tag::Compound(values) = tag else {
        return Err(err);
    };
    Ok(values)
}

fn utf8_nbt_key(key: &NbtString) -> Result<String, &'static str> {
    key.to_utf8().map_err(|_| "template NBT key is not UTF-8")
}

fn validate_compound_key_encoding(tag: &Tag) -> Result<(), &'static str> {
    for key in compound_values(tag, "template block NBT must be a compound")?.keys() {
        utf8_nbt_key(key)?;
    }
    Ok(())
}

fn validate_compound_keys(tag: &Tag, allowed: impl Fn(&str) -> bool, err: &'static str) -> Result<(), &'static str> {
    for key in compound_values(tag, "template block NBT must be a compound")?.keys() {
        let key = utf8_nbt_key(key)?;
        if !allowed(&key) {
            return Err(err);
        }
    }
    Ok(())
}

fn container_meta_key(key: &str) -> bool {
    matches!(
        key,
        "id" | "CustomName"
            | "Lock"
            | "BurnTime"
            | "CookTime"
            | "CookTimeTotal"
            | "RecipesUsed"
            | "sherds"
            | "item"
    )
}

fn loot_table_and_seed(tag: &Tag) -> Result<(String, Option<i64>), &'static str> {
    let loot_table = tag.get("LootTable").and_then(Tag::string)
        .ok_or("LootTable must be a string")?.to_utf8().map_err(|_| "LootTable is not UTF-8")?;
    let loot_seed = match tag.get("LootTableSeed") {
        None => None,
        Some(Tag::Long(seed)) => Some(*seed),
        Some(_) => return Err("LootTableSeed must be a long"),
    };
    Ok((loot_table, loot_seed))
}

fn brushable_payload(tag: &Tag) -> Result<crate::generation_payload::GenerationPayload, &'static str> {
    validate_compound_keys(
        tag,
        |key| matches!(key, "id" | "LootTable" | "LootTableSeed"),
        "unsupported brushable block NBT field",
    )?;
    let (loot_table, loot_seed) = loot_table_and_seed(tag)?;
    Ok(crate::generation_payload::GenerationPayload::Brushable { loot_table, loot_seed })
}

fn loot_container_payload(tag: &Tag, kind: crate::generation_payload::ContainerKind) -> Result<crate::generation_payload::GenerationPayload, &'static str> {
    validate_compound_keys(
        tag,
        |key| matches!(key, "LootTable" | "LootTableSeed" | "Items") || container_meta_key(key),
        "unsupported template block NBT: unexpected loot container field",
    )?;
    let (loot_table, loot_seed) = loot_table_and_seed(tag)?;
    Ok(crate::generation_payload::GenerationPayload::LootContainer {
        kind,
        loot_table,
        loot_seed,
        record: Template::record_residual(tag),
    })
}

fn template_container_entry(entry: &Tag) -> Result<(i16, i64, u8), &'static str> {
    let Tag::Compound(_) = entry else {
        return Err("template container item must be a compound");
    };
    let slot = match entry.get("Slot") {
        Some(Tag::Byte(v)) => *v as i16,
        _ => return Err("template container item needs a byte Slot"),
    };
    if !(0..=255).contains(&slot) {
        return Err("template container slot is out of range");
    }
    let count = match entry.get("count") {
        Some(Tag::Int(v)) => *v,
        _ => return Err("template container item needs an int count"),
    };
    if !(1..=64).contains(&count) {
        return Err("template container count is out of range");
    }
    let id = match entry.get("id") {
        Some(Tag::String(v)) => v.to_utf8().map_err(|_| "item id is not UTF-8")?,
        _ => return Err("template container item needs a string id"),
    };
    let item = megu_proto::item_id_by_name(&id).map(i64::from).ok_or("unknown item id in template NBT")?;
    Ok((slot, item, count as u8))
}

fn container_entries(items: Option<&Tag>) -> Result<Vec<(i16, i64, u8)>, &'static str> {
    let Some(Tag::List(_, entries)) = items else {
        return Err("template container Items must be a list");
    };
    entries.iter().map(template_container_entry).collect()
}

fn container_items_payload(tag: &Tag, kind: crate::generation_payload::ContainerKind) -> Result<crate::generation_payload::GenerationPayload, &'static str> {
    let values = compound_values(tag, "template block NBT must be a compound")?;
    let mut has_items = false;
    let mut has_only_items_and_meta = true;
    for key in values.keys() {
        let key = utf8_nbt_key(key)?;
        if key == "Items" {
            has_items = true;
        } else if !container_meta_key(&key) {
            has_only_items_and_meta = false;
        }
    }
    let slots = if has_items && has_only_items_and_meta && values.len() > 1 {
        container_entries(tag.get("Items"))?
    } else {
        Template::container_items(tag)?
    };
    Ok(crate::generation_payload::GenerationPayload::Container {
        kind,
        slots,
        record: Template::record_residual(tag),
    })
}

fn outside_clip(p: Pos, clip: [i32; 6]) -> bool {
    p.0 < clip[0] || p.1 < clip[1] || p.2 < clip[2] || p.0 > clip[3] || p.1 > clip[4] || p.2 > clip[5]
}

// ---------- trial spawner / vault block-entity codec canon ----------

pub fn empty_compound() -> Tag {
    Tag::Compound(BTreeMap::new())
}

pub fn float_tag(value: f32) -> Tag {
    Tag::Float(value.to_bits())
}

/// An NBT numeric tag as the codecs see it: `Codec.INT`/`Codec.FLOAT` accept an int or
/// a float element, so a template may spell `total_mobs` as `6` and get `6.0f`.
fn numeric_value(tag: &Tag) -> Option<f64> {
    match tag {
        Tag::Byte(v) => Some(f64::from(*v)),
        Tag::Short(v) => Some(f64::from(*v)),
        Tag::Int(v) => Some(f64::from(*v)),
        Tag::Long(v) => Some(*v as f64),
        Tag::Float(bits) => Some(f64::from(f32::from_bits(*bits))),
        Tag::Double(bits) => Some(f64::from_bits(*bits)),
        _ => None,
    }
}

fn is_empty_list(tag: &Tag) -> bool {
    matches!(tag, Tag::List(_, entries) if entries.is_empty())
}

/// `CompoundTag.merge(CompoundTag)`: the receiver's keys, then every `other` key wins,
/// and an `other` value that is the `TAG_END` sentinel REMOVES the key (`merge`'s
/// documented way to delete an inherited field).
fn merge_compounds(base: &Tag, over: &Tag) -> Tag {
    let mut out = match base {
        Tag::Compound(fields) => fields.clone(),
        _ => BTreeMap::new(),
    };
    if let Tag::Compound(fields) = over {
        for (key, value) in fields {
            if matches!(value, Tag::End) {
                out.remove(key);
            } else {
                out.insert(key.clone(), value.clone());
            }
        }
    }
    Tag::Compound(out)
}

/// `TrialSpawnerConfig` (`dsg`) after a `TrialSpawnerConfig.CODEC` decode.
///
/// The codec builds every field with `lenientOptionalFieldOf(name, DEFAULT.field)`
/// (`dsg.a(RecordCodecBuilder$Instance)`), where `DEFAULT` is `dsg.a` =
/// `new TrialSpawnerConfig(4, 6.0f, 2.0f, 2.0f, 1.0f, 40, empty,
/// [key@3, consumables@7], items_to_drop_when_ominous)`. Encoding therefore omits a
/// scalar that equals its default, and omits a list/key field only when the parsed value
/// *is* the default instance — which is the case exactly when the input compound did not
/// carry the key (an empty `spawn_potentials` decodes to the shared empty list, so it is
/// omitted too, while an empty `loot_tables_to_eject` is a fresh list and is written).
#[derive(PartialEq)]
pub struct TrialSpawnerConfig {
    ints: [i32; 2],
    floats: [f32; 4],
    spawn_potentials: Option<Tag>,
    loot_tables_to_eject: Option<Tag>,
    items_to_drop_when_ominous: Option<Tag>,
}

impl TrialSpawnerConfig {
    const INT_FIELDS: [(&'static str, i32); 2] = [("spawn_range", 4), ("ticks_between_spawn", 40)];
    const FLOAT_FIELDS: [(&'static str, f32); 4] = [
        ("total_mobs", 6.0),
        ("simultaneous_mobs", 2.0),
        ("total_mobs_added_per_player", 2.0),
        ("simultaneous_mobs_added_per_player", 1.0),
    ];

    pub fn decode(input: &Tag) -> Self {
        let mut config = Self {
            ints: Self::INT_FIELDS.map(|(_, default)| default),
            floats: Self::FLOAT_FIELDS.map(|(_, default)| default),
            spawn_potentials: None,
            loot_tables_to_eject: None,
            items_to_drop_when_ominous: None,
        };
        for (slot, (name, _)) in Self::INT_FIELDS.iter().enumerate() {
            if let Some(value) = input.get(name).and_then(numeric_value) {
                config.ints[slot] = value as i32;
            }
        }
        for (slot, (name, _)) in Self::FLOAT_FIELDS.iter().enumerate() {
            if let Some(value) = input.get(name).and_then(numeric_value) {
                config.floats[slot] = value as f32;
            }
        }
        config.spawn_potentials = input.get("spawn_potentials").cloned();
        config.loot_tables_to_eject = input.get("loot_tables_to_eject").cloned();
        config.items_to_drop_when_ominous = input.get("items_to_drop_when_ominous").cloned();
        config
    }

    pub fn encode(&self) -> Tag {
        let mut fields = BTreeMap::new();
        for (slot, (name, default)) in Self::INT_FIELDS.iter().enumerate() {
            if self.ints[slot] != *default {
                fields.insert(NbtString::text(name), Tag::Int(self.ints[slot]));
            }
        }
        for (slot, (name, default)) in Self::FLOAT_FIELDS.iter().enumerate() {
            if self.floats[slot] != *default {
                fields.insert(NbtString::text(name), float_tag(self.floats[slot]));
            }
        }
        let potentials = self
            .spawn_potentials
            .as_ref()
            .filter(|list| !is_empty_list(list));
        if let Some(list) = potentials {
            fields.insert(NbtString::text("spawn_potentials"), list.clone());
        }
        for (name, value) in [
            ("loot_tables_to_eject", &self.loot_tables_to_eject),
            (
                "items_to_drop_when_ominous",
                &self.items_to_drop_when_ominous,
            ),
        ] {
            if let Some(value) = value {
                fields.insert(NbtString::text(name), value.clone());
            }
        }
        Tag::Compound(fields)
    }
}

/// `TrialSpawnerBlockEntity` (`dsc`)'s load+save round trip.
///
/// `dsc.a(ub,jo$a)` (loadAdditional) rewrites the tag before decoding:
/// `tag.put("ominous_config", tag.getCompound("normal_config").copy()
/// .merge(tag.getCompound("ominous_config")))` whenever `normal_config` is present, so the
/// normal config is the ominous one's *base*. A trial-chamber spawner ships only
/// `{loot_tables_to_eject, simultaneous_mobs: 2.0, total_mobs: 4.0}` as its ominous
/// override and inherits the normal config's `spawn_potentials`, `ticks_between_spawn` and
/// per-player additions. `dsc.b(ub,jo$a)` (saveAdditional) then writes the canonical
/// `normal_config` and `TrialSpawner.getOminousConfigForSerialization()` (`dsf.n`), which
/// answers `TrialSpawnerConfig.DEFAULT` — an empty compound — when the ominous config
/// equals the normal one. Fields outside the two configs (`spawn_data` and the encounter
/// counters) are carried through: no shipped template sets them, and `TrialSpawnerData`'s
/// codec is not re-derived here.
fn trial_spawner_block_entity(tag: &Tag) -> Tag {
    let normal_input = tag
        .get("normal_config")
        .cloned()
        .unwrap_or_else(empty_compound);
    let ominous_input = tag
        .get("ominous_config")
        .cloned()
        .unwrap_or_else(empty_compound);
    let normal = TrialSpawnerConfig::decode(&normal_input);
    let ominous = if tag.get("normal_config").is_some() {
        TrialSpawnerConfig::decode(&merge_compounds(&normal_input, &ominous_input))
    } else {
        TrialSpawnerConfig::decode(&ominous_input)
    };
    let mut fields = match tag {
        Tag::Compound(fields) => fields.clone(),
        _ => BTreeMap::new(),
    };
    fields.remove(&NbtString::text("ominous_config"));
    fields.insert(NbtString::text("normal_config"), normal.encode());
    fields.insert(
        NbtString::text("ominous_config"),
        if ominous == normal {
            empty_compound()
        } else {
            ominous.encode()
        },
    );
    Tag::Compound(fields)
}

/// `VaultConfig`'s codec defaults, from `dsm.<init>()` (`VaultConfig.DEFAULT`):
/// `BuiltInLootTables.TRIAL_CHAMBERS_REWARD` (`ern.S`) for the table and the two ranges
/// the vault opens and closes at.
const VAULT_DEFAULT_LOOT_TABLE: &str = "minecraft:chests/trial_chambers/reward";
pub const VAULT_DEFAULT_ACTIVATION_RANGE: f64 = 4.0;
pub const VAULT_DEFAULT_DEACTIVATION_RANGE: f64 = 4.5;

/// `VaultBlockEntity` (`dsk`)'s load+save round trip: `dsk.b(ub,jo$a)` writes `config`
/// (`dsm.c`), `shared_data` (`dso.b`) and `server_data` (`dsn.b`), and both data codecs
/// default every field (empty `connected_players`/`rewarded_players`/`items_to_eject`,
/// `state_updating_resumes_at` 0, `total_ejections_needed` 0,
/// `connected_particles_range` 4.0, empty `display_item`), so a template that ships
/// neither stages two empty compounds.
///
/// `config` is a record codec over `loot_table`, `activation_range`,
/// `deactivation_range`, `key_item` and `override_loot_table_to_display`
/// (`dsm.a(RecordCodecBuilder$Instance)`). The first two ranges and the table are
/// `lenientOptionalFieldOf(name, DEFAULT.field)`, and DFU's `Codec.optionalFieldOf`
/// maps a value equal to that default through `lambda$optionalFieldOf$12`
/// (`Objects.equals` → `Optional.empty()`), which the record builder absorbs: the key
/// is *omitted*, not written. `key_item` is a plain `fieldOf(ItemStack.OPTIONAL_CODEC)`
/// and is always written; `override_loot_table_to_display` is the `Optional` overload,
/// absent until a template sets it. That is exactly what a trial chamber saves — a
/// `trial_key` vault carries `config: {key_item}` only, an `ominous_vault` carries its
/// `reward_ominous` table — and what the pinned comparison caught this port writing as
/// the default `loot_table` on every vault.
fn vault_block_entity(tag: &Tag) -> Tag {
    let mut fields = match tag {
        Tag::Compound(fields) => fields.clone(),
        _ => BTreeMap::new(),
    };
    for key in ["shared_data", "server_data"] {
        let value = tag.get(key).cloned().unwrap_or_else(empty_compound);
        fields.insert(NbtString::text(key), value);
    }
    if let Some(Tag::Compound(config)) = fields.get_mut(&NbtString::text("config")) {
        let table_is_default = config
            .get(&NbtString::text("loot_table"))
            .and_then(Tag::string)
            .and_then(|s| s.to_utf8().ok())
            .is_some_and(|table| table == VAULT_DEFAULT_LOOT_TABLE);
        if table_is_default {
            config.remove(&NbtString::text("loot_table"));
        }
        for (key, default) in [
            ("activation_range", VAULT_DEFAULT_ACTIVATION_RANGE),
            ("deactivation_range", VAULT_DEFAULT_DEACTIVATION_RANGE),
        ] {
            let at_default = config
                .get(&NbtString::text(key))
                .and_then(numeric_value)
                .is_some_and(|value| value == default);
            if at_default {
                config.remove(&NbtString::text(key));
            }
        }
    }
    Tag::Compound(fields)
}

/// The banner family by block name: standing banners and wall banners alike (`*_wall_banner`
/// ends in `_banner`, so one predicate covers both).
fn banner_family(name: &str) -> bool {
    name.ends_with("_banner")
}

/// `BannerBlockEntity.saveAdditional`'s saved form of a template's banner tag.
///
/// A banner's template compound is *almost* its saved record: `patterns` and `CustomName`
/// are the only two keys `saveAdditional` writes, and the first one is conditional. Pinned
/// 1.21.1 bytecode (`javap -c dpw`): `dpw.b(ub,jo$a)` loads `this.patterns`
/// (`getfield #59 f:Ldpy;`), compares it against `BannerPatternLayers.EMPTY`
/// (`getstatic #57 dpy.a:Ldpy; invokevirtual #103 dpy.equals`), and `ifne 55` jumps past the
/// whole `patterns` encode when they are equal. `dpy` is a record over its `List` (so
/// `equals` is the component's value equality) and its codec `dpy.b` is
/// `dpy$b.a.listOf().xmap((Function)lambda, (Function)lambda)` (`dpy.<clinit>` 19–42), so
/// a decoded empty list IS `EMPTY` and never survives a load/save round trip.
/// `loadAdditional` (`dpw.a`) reads the key only when `ub.e("patterns")` is true, so
/// omitting an empty list is lossless.
///
/// The woodland mansion pieces ship both cases: `1x2_a1` and `1x2_d3` carry
/// `{patterns: [], id: "minecraft:banner"}`, which native saves as `{id}`, while `1x2_d1`
/// carries `{patterns: [{color: white, pattern: minecraft:flower}], id}` and native saves
/// that list back. This port carried the template bytes through, so the pinned 646-chunk M2
/// comparison caught the extra empty `patterns` at all 24 mansion banners and no diff at the
/// layered one.
fn banner_block_entity(tag: &Tag) -> Tag {
    let mut fields = match tag {
        Tag::Compound(fields) => fields.clone(),
        _ => BTreeMap::new(),
    };
    let empty_patterns = fields
        .get(&NbtString::text("patterns"))
        .is_some_and(|patterns| matches!(patterns, Tag::List(_, layers) if layers.is_empty()));
    if empty_patterns {
        fields.remove(&NbtString::text("patterns"));
    }
    Tag::Compound(fields)
}

fn write_template_block(
    ctx: &mut crate::generation_context::FC, reg: &BReg, placement: Placement,
    block: &BlockInfo, clip: [i32; 6], written: &mut Vec<Pos>,
) -> Result<(), &'static str> {
    let p = block.pos;
    if outside_clip(p, clip) {
        return Ok(());
    }
    let state = crate::structure_transform::state_with(
        block.state,
        placement.mirror,
        placement.rotation,
        |s| reg.properties_of(s),
        |s, key, value| reg.with_prop(s, key, value),
    )
    .ok_or("unknown template state transform")?;
    // `WorldGenRegion.setBlock`: the write is refused by the level's build height
    // (`dimension_type`), which is what the clip above uses as well.
    if p.1 < ctx.g.world_min_y || p.1 >= ctx.g.world_min_y + ctx.g.world_height {
        return Ok(());
    }
    ctx.set(p.0, p.1, p.2, state);
    written.push(p);
    // The `StructurePiece.placeBlock` mark: states in the pinned
    // `SHAPE_CHECK_BLOCKS` set are filed for `postProcessGeneration`,
    // which re-derives their support once the chunk settles. `FC::set`
    // already files the separate `hasPostProcess` gate; the two sets
    // are disjoint. Full-cube-only callers (the fossil path) can never
    // reach this mark, so their mark set is unchanged.
    if reg.needs_postprocess_shape(state) {
        ctx.mark_shape(p.0, p.1, p.2);
    }
    if let Some(tag) = block.nbt.as_ref()
        .filter(|tag| !Template::is_passthrough_block_entity(state, tag, reg))
    {
        // Admission checked this tag; the write itself still fails closed
        // rather than staging data the caller never validated.
        ctx.payloads.push((p, Template::staged_payload(tag, state, reg)?));
    }
    Ok(())
}

fn write_template_blocks(
    ctx: &mut crate::generation_context::FC, reg: &BReg, placement: Placement,
    blocks: Vec<BlockInfo>, clip: [i32; 6],
) -> Result<Vec<Pos>, &'static str> {
    let mut written = Vec::with_capacity(blocks.len());
    for block in blocks {
        write_template_block(ctx, reg, placement, &block, clip, &mut written)?;
    }
    Ok(written)
}

/// `air` is the registry air state id, fetched once per pass by the caller:
/// `BReg::state_of` builds a namespaced `String` on every call, and this
/// function would otherwise ask for the same registry constant up to six times
/// per exposed face. It is a pure registry read, so the hoist reorders nothing.
fn template_edge_shape(ctx: &mut crate::generation_context::FC, reg: &BReg, air: u32, pos: Pos, state: u32, neighbor: u32, direction: u8) -> Option<u32> {
    // The registry already owns fragile attachment direction. Native
    // canSupportCenter distinguishes top and bottom slab support.
    if reg.fragile_loses_support(state, direction, air)
        && !reg.is_face_sturdy(neighbor, direction ^ 1, crate::block_registry::Support::Center)
    {
        return Some(air);
    }
    let name = reg.name_of(state);
    let bare = name.strip_prefix("minecraft:").unwrap_or(name);
    // `CarpetBlock.updateShape` (`dgp.a`): `!state.canSurvive -> AIR` on
    // EVERY direction — the direction does not gate it — and
    // `canSurvive` is `!level.isEmptyBlock(below)`, so a liquid floor
    // still counts as occupied.
    if bare.ends_with("_carpet") && reg.is_air(ctx.get(pos.0, pos.1.wrapping_sub(1), pos.2)) {
        return Some(air);
    }
    // `RedStoneWireBlock.updateShape` (`dmb.a`): only the DOWN direction
    // carries a survival check (`canSurviveOn` = the block below is
    // `isFaceSturdy(_, UP, FULL)` or a hopper). The UP and horizontal
    // arms recompute the wire's own connection graph, which this path
    // deliberately does not own; the placed side properties are kept
    // rather than a second wire state machine being invented here.
    if name == "minecraft:redstone_wire"
        && direction == 0
        && !reg.is_face_sturdy(neighbor, 1, crate::block_registry::Support::Full)
        && reg.name_of(neighbor) != "minecraft:hopper"
    {
        return Some(air);
    }
    // `BaseRailBlock.updateShape` (`dfn.a`) only schedules the waterlogged
    // state's fluid tick and never rewrites the rail — rails fall out
    // through `neighborChanged`, not `updateShape` — so there is nothing
    // to add for them here; the fluid reservation below already covers
    // the tick. `FallingBlock.updateShape` (`diu.a`) likewise only
    // reserves a block tick, and the generation-side queue for those is
    // owned by the chunk scheduler, not this entry point.
    let above = if name.ends_with("_wall") {
        ctx.get(pos.0, pos.1.wrapping_add(1), pos.2)
    } else {
        0
    };
    // Native slabs split into single slabs without a connecting side
    // face and double slabs with full connecting faces. The registry
    // already owns the corresponding air/full-cube transition rules.
    let slab_type = reg.name_of(neighbor).ends_with("_slab")
        .then(|| reg.get_prop(neighbor, "type")).flatten();
    let connecting_neighbor = match slab_type.as_deref() {
        Some("top" | "bottom") => air,
        Some("double") => reg.state_of("minecraft:bone_block", None),
        _ if reg.is_liquid_block(neighbor) => air,
        _ => neighbor,
    };
    // The registry's generic fallback detaches an isolated low wall
    // without checking its non-air neighbor. A full face must retain
    // that side even if the dedicated wall rule has no state change.
    if name.ends_with("_wall") && !reg.is_air(connecting_neighbor) {
        return reg.wall_after_full_neighbor(state, connecting_neighbor, above, direction);
    }
    reg.connection_after_neighbor(state, connecting_neighbor, above, direction)
        .or_else(|| {
            if name.ends_with("_stairs") {
                reg.stair_after_neighbors(state, pos, |cell| ctx.get(cell.0, cell.1, cell.2))
            } else {
                None
            }
        })
}

fn template_shape_at(ctx: &mut crate::generation_context::FC, reg: &BReg, air: u32, pos: Pos, state: u32, neighbor: u32, direction: u8) -> Option<u32> {
    template_edge_shape(ctx, reg, air, pos, state, neighbor, direction).or_else(|| {
        let next = update_shape(reg, air, state, direction, neighbor, ctx, pos);
        (next != state).then_some(next)
    })
}

fn finalize_exposed_faces(ctx: &mut crate::generation_context::FC, reg: &BReg, written: &[Pos]) {
    // Native updateShapeAtEdge visits exposed voxel faces after ALL writes,
    // updating inside (`p`) first and passing the resulting state to outside (`q`).
    let air = reg.state_of("minecraft:air", None);
    for (direction, p, q) in crate::voxel_faces::exposed_faces(written.iter().copied()) {
        let mut inside = ctx.get(p.0, p.1, p.2);
        let outside = ctx.get(q.0, q.1, q.2);
        crate::generation_context::schedule_leaf_edge_state(ctx, reg, p, inside, outside);
        crate::generation_context::schedule_leaf_edge_state(ctx, reg, q, outside, inside);
        if let Some(state) = template_shape_at(ctx, reg, air, p, inside, outside, direction) {
            ctx.set(p.0, p.1, p.2, state);
            inside = state;
        }
        if let Some(state) = template_shape_at(ctx, reg, air, q, outside, inside, direction ^ 1) {
            ctx.set(q.0, q.1, q.2, state);
        }
        match reg.fluid_name(inside) {
            "minecraft:water" => ctx.g.schedule_generated_fluid(p, 0),
            "minecraft:lava" => ctx.g.schedule_generated_fluid(p, 2),
            _ => {}
        }
        // A waterlogged pane/stair/fence reports the same source
        // FluidState as a water block. Native ProtoChunkTicks preserves
        // identity/position, not the scheduled delay; unpack happens on
        // chunk activation. This is NOT the 5-GT live-world update path.
        match reg.fluid_name(outside) {
            "minecraft:water" => ctx.g.schedule_generated_fluid(q, 0),
            "minecraft:lava" => ctx.g.schedule_generated_fluid(q, 2),
            _ => {}
        }
    }
}

fn finalize_neighbour_shapes(ctx: &mut crate::generation_context::FC, reg: &BReg, written: &[Pos]) {
    // Native `Block.updateFromNeighbourShapes` runs once per written cell after
    // the exposed-face pass: the same `updateShape` chain applied across
    // `UPDATE_SHAPE_ORDER` (WEST, EAST, NORTH, SOUTH, DOWN, UP), each result
    // cascading into the next direction and the chain stopping at air. This is
    // what connects a cell every one of whose neighbors the template also
    // wrote (it has no exposed face to visit) and what breaks a fragile block
    // placed on a support that is not center-sturdy.
    let air = reg.state_of("minecraft:air", None);
    for &p in written {
        let mut current = ctx.get(p.0, p.1, p.2);
        let start = current;
        for direction in [4u8, 5, 2, 3, 0, 1] {
            let (dx, dy, dz) = direction_delta(direction);
            let neighbor = ctx.get(p.0.wrapping_add(dx), p.1.wrapping_add(dy), p.2.wrapping_add(dz));
            if let Some(next) = template_shape_at(ctx, reg, air, p, current, neighbor, direction) {
                current = next;
            }
            if current == air {
                break;
            }
        }
        if current != start {
            ctx.set(p.0, p.1, p.2, current);
        }
    }
}

impl Template {
    #[expect(clippy::too_many_arguments, reason = "shares the processor stage's established world/RNG access")]
    fn apply_capped_processors(
        result: &mut [BlockInfo], kept_originals: &[&BlockInfo], processors: &[Processor],
        placement: Placement, reg: &BReg, mut world: impl FnMut(Pos) -> u32,
        mut draw: impl FnMut(Pos) -> f32,
        mut heightmap: impl FnMut(crate::block_registry::HeightmapKind, i32, i32) -> i32,
        world_seed: u64,
    ) {
        let mut indices = Vec::new();
        for processor in processors {
            let Processor::Capped { delegate, limit } = processor else {
                continue;
            };
            if limit.max_inclusive() == 0 || result.is_empty() {
                continue;
            }
            let factory_seed = crate::generation_math::Lcg::new(world_seed).next_i64();
            let origin_hash = crate::generation_math::hash_block_pos(placement.origin.0, placement.origin.1, placement.origin.2);
            let mut cap_rng = crate::generation_math::Lcg::new((origin_hash ^ factory_seed) as u64);
            let cap = sample_ip_lcg(limit, &mut cap_rng).min(result.len() as i32);
            if cap < 1 {
                continue;
            }
            indices.clear();
            indices.extend(0..result.len());
            for i in (2..=indices.len()).rev() {
                let j = cap_rng.next_bound(i as i32) as usize;
                indices.swap(i - 1, j);
            }
            let mut replaced = 0i32;
            for idx in indices.iter().copied() {
                if replaced >= cap {
                    break;
                }
                let curr = &result[idx];
                let mut candidate = curr.clone();
                if apply_single_processor(
                    delegate,
                    kept_originals[idx],
                    &mut candidate,
                    placement.origin,
                    reg,
                    &mut world,
                    &mut draw,
                    &mut heightmap,
                ) && (candidate.pos != curr.pos
                    || candidate.state != curr.state
                    || candidate.nbt != curr.nbt)
                {
                    replaced += 1;
                    result[idx] = candidate;
                }
            }
        }
    }

    /// Native processBlockInfos stage: no writes, clipping, state rotation,
    /// palette selection, entities, fluids, or shape updates. The caller supplies
    /// settings.getRandom(current_world_pos).nextFloat, preserving shared versus
    /// position-seeded RNG ownership.
    pub fn process_blocks(
        &self,
        palette: usize,
        placement: Placement,
        processors: &[Processor],
        reg: &BReg,
        world: impl FnMut(Pos) -> u32,
        draw: impl FnMut(Pos) -> f32,
    ) -> Result<Vec<BlockInfo>, &'static str> {
        self.process_blocks_with_context(
            palette,
            placement,
            processors,
            reg,
            world,
            draw,
            |_, _, _| 0,
            0,
        )
    }

    #[expect(clippy::too_many_arguments, reason = "preserve the established placement and simulation call signature")]
    pub fn process_blocks_with_context(
        &self,
        palette: usize,
        placement: Placement,
        processors: &[Processor],
        reg: &BReg,
        mut world: impl FnMut(Pos) -> u32,
        mut draw: impl FnMut(Pos) -> f32,
        mut heightmap: impl FnMut(crate::block_registry::HeightmapKind, i32, i32) -> i32,
        world_seed: u64,
    ) -> Result<Vec<BlockInfo>, &'static str> {
        let palette_blocks = self.palettes.get(palette).ok_or("palette outside template")?;
        let mut kept_originals = Vec::with_capacity(palette_blocks.len());
        let mut result = Vec::with_capacity(palette_blocks.len());
        for original in palette_blocks {
            let mut current = positioned_block(original, placement);
            let keep = processors.iter().all(|processor| {
                apply_single_processor(
                    processor,
                    original,
                    &mut current,
                    placement.origin,
                    reg,
                    &mut world,
                    &mut draw,
                    &mut heightmap,
                )
            });
            if keep {
                kept_originals.push(original);
                result.push(current);
            }
        }
        Self::apply_capped_processors(
            &mut result,
            &kept_originals,
            processors,
            placement,
            reg,
            &mut world,
            &mut draw,
            &mut heightmap,
            world_seed,
        );
        Ok(result)
    }

    /// The one template NBT contract this crate accepts today: a container's `Items`.
    ///
    /// Native loads the tag through the live block entity with the level's registry
    /// access, and a container that also holds a `LootTable` saves that table *instead
    /// of* its items (`tests/data/template_init_1211.tsv` has both cases). Anything
    /// else is refused rather than stored and silently shadowed later.
    pub fn container_items(tag: &Tag) -> Result<Vec<(i16, i64, u8)>, &'static str> {
        validate_compound_keys(
            tag,
            |key| key == "Items",
            "unsupported template block NBT: only container Items are handled",
        )?;
        container_entries(tag.get("Items"))
    }

    /// The block-entity families whose saved chunk record *is* the template's own
    /// compound: `saveAdditional` writes back exactly the keys `loadAdditional` read,
    /// so a verbatim carry is the whole round trip and no payload field can misfile it.
    /// A banner is the one family whose round trip is not byte-for-byte — an empty
    /// `patterns` list is never written — so its carry goes through
    /// [`banner_block_entity`].
    ///
    /// Pinned 1.21.1 bytecode, one family each:
    ///
    /// * `BannerBlockEntity.saveAdditional` (`dpw.b`) writes `patterns`
    ///   (`BannerPatternLayers.CODEC`, omitted while empty) and `CustomName`; the
    ///   `components` half is `BlockEntity`'s own component codec (`dqh.d`). A pillager
    ///   outpost's ominous banner ships `patterns` + `components` and native saves both.
    /// * `BrewingStandBlockEntity.saveAdditional` (`dqk.b`) writes `BrewTime` (`short`),
    ///   `Items` and `Fuel` (`byte`).
    /// * `ComparatorBlockEntity.saveAdditional` (`dqs.b`) writes `OutputSignal` (`int`).
    ///
    /// A sign is *not* here even though its record is just as self-describing: the
    /// `Sign` payload also fills the live `signs()` store, so it keeps its own route.
    pub fn saved_record_is_template(name: &str) -> bool {
        matches!(name, "minecraft:brewing_stand" | "minecraft:comparator") || banner_family(name)
    }

    /// The part of a template block entity's tag the generation payload has no field
    /// for, as the serialized nameless compound [`crate::nbt::write_named`] produces.
    ///
    /// A template's block-entity tag is already the shape vanilla's `saveAdditional`
    /// writes — a furnace ships `BurnTime`/`CookTime`/`CookTimeTotal`/`RecipesUsed` next
    /// to its `Items`, a decorated pot its `sherds` — so a payload's decoded view
    /// (`slots`, `loot_table`/`loot_seed`) is a *projection* of it, never a replacement.
    /// What the projection cannot carry travels here, and the anvil export writes it
    /// out; dropping it is what left those records at their bare default. `id` and the
    /// coordinates are excluded because the export owns those.
    ///
    /// `Items` is excluded because `Container`/`LootContainer` already carry the slots
    /// the store and the export both read; what is left is what no payload field names.
    pub fn record_residual(tag: &Tag) -> Option<Vec<u8>> {
        let Tag::Compound(values) = tag else {
            return None;
        };
        let mut fields = values.clone();
        for key in ["id", "x", "y", "z", "Items", "LootTable", "LootTableSeed"] {
            fields.remove(&NbtString::text(key));
        }
        if fields.is_empty() {
            return None;
        }
        crate::nbt::write_named(&NbtString::text(""), &Tag::Compound(fields)).ok()
    }

    /// A sign side's four lines, decoded from the game's own message form.
    ///
    /// Native stores each message as a JSON string component (`'"Hi"'`); older or edited
    /// data may carry a text object. Anything else is refused rather than shown blank.
    pub fn sign_lines(tag: &Tag) -> Result<[String; 4], &'static str> {
        let Tag::Compound(_) = tag else {
            return Err("template block NBT must be a compound");
        };
        let front = tag
            .get("front_text")
            .ok_or("a sign template needs front_text")?;
        let lines = Self::sign_side(front)?;
        // The Sign payload only carries the front's four lines, but a malformed
        // back side must not silently survive placement either.
        if let Some(back) = tag.get("back_text") {
            Self::sign_side(back)?;
        }
        Ok(lines)
    }

    /// One sign side's four lines, decoded from the game's own message form.
    fn sign_side(side: &Tag) -> Result<[String; 4], &'static str> {
        let Tag::Compound(_) = side else {
            return Err("a sign side must be a compound");
        };
        let Some(Tag::List(_, messages)) = side.get("messages") else {
            return Err("a sign side's messages must be a list");
        };
        if messages.len() != 4 {
            return Err("a sign side has exactly four messages");
        }
        let mut lines: [String; 4] = Default::default();
        for (slot, message) in messages.iter().enumerate() {
            let Tag::String(text) = message else {
                return Err("a sign message must be a string component");
            };
            let raw = text.to_utf8().map_err(|_| "sign message is not UTF-8")?;
            let parsed = crate::json::jparse(raw.as_bytes()).ok_or("sign message is not JSON")?;
            lines[slot] = match &parsed {
                crate::json::J::Str(s) => s.clone(),
                crate::json::J::Obj(_) => match parsed.get("text") {
                    Some(crate::json::J::Str(s)) => s.clone(),
                    _ => return Err("unsupported sign component"),
                },
                _ => return Err("unsupported sign component"),
            };
        }
        Ok(lines)
    }

    /// Structural or decorative block entities that carry no active store in this port
    /// and should pass through template placement without failing closed. Anything a
    /// store or the payload seam owns — containers, signs, a spawner's `SpawnData`,
    /// a decorated pot's `sherds`/`item`/`LootTable`, a banner's `patterns`, a brewing
    /// stand's `Items`, a comparator's `OutputSignal` — routes through `staged_payload`
    /// instead, which stages the supported fields and refuses the rest. Content keys
    /// a live store reads but the seam cannot carry yet (`Book`, a bookshelf's
    /// `Items`) fail closed the same way.
    pub fn is_passthrough_block_entity(state: u32, tag: &Tag, reg: &BReg) -> bool {
        let Tag::Compound(values) = tag else {
            return false;
        };
        let name = reg.name_of(state);
        let bare = name.strip_prefix("minecraft:").unwrap_or(name);
        // A marker with no config stays structural; `SpawnData` (and the config
        // around it) routes through `staged_payload`.
        if bare == "spawner"
            && values
                .keys()
                .all(|k| k.to_utf8().map(|k| k == "id").unwrap_or(false))
        {
            return true;
        }
        if crate::generation_payload::ContainerKind::for_block(name).is_some()
            || Self::saved_record_is_template(name)
            || tag.get("front_text").is_some()
            || name.ends_with("_sign")
            || name.ends_with("_hanging_sign")
            || name.ends_with("_banner")
            || matches!(
                bare,
                "spawner"
                    | "trial_spawner"
                    | "vault"
                    | "decorated_pot"
                    | "brewing_stand"
                    | "comparator"
                    | "jukebox"
            )
        {
            return false;
        }
        // Entities with a live store but no payload route yet fail closed when
        // the tag carries the content that store would read.
        if (bare == "lectern" && tag.get("Book").is_some())
            || (bare == "chiseled_bookshelf" && tag.get("Items").is_some())
            // A suspicious block's archaeology table is the one field the payload seam
            // stages (`brushable_payload`); the buried `item` a hand-buried block keeps
            // with no table is not modelled, so that tag stays verbatim rather than
            // losing the item on the way to the export.
            || (matches!(bare, "suspicious_sand" | "suspicious_gravel")
                && tag.get("LootTable").is_some())
        {
            return false;
        }
        if let Some(be) = crate::block_registry::block_entity_facts() {
            return be.block_has_block_entity(bare);
        }
        // No transcribed membership list stands behind this: `BlockEntityType`'s
        // valid-block set is the generated `block_entity_facts` artifact, and a
        // pack that does not carry it has no answer. The loader already named the
        // file and the extractor that writes it, so this degradation is reported
        // once per process instead of being papered over here; answering "not a
        // passthrough" sends the tag to `staged_payload`, which stages the fields
        // the seam models and refuses the rest.
        false
    }

    /// Which of the supported block-entity payloads a tag carries: a sign's
    /// `front_text` (with `back_text` validated), a spawner's `SpawnData.entity`,
    /// a container's `LootTable` (+ optional `LootTableSeed`), a container's `Items`,
    /// or — for a family whose record no payload models — the compound itself.
    pub fn staged_payload(
        tag: &Tag,
        state: u32,
        reg: &BReg,
    ) -> Result<crate::generation_payload::GenerationPayload, &'static str> {
        use crate::generation_payload::{ContainerKind, GenerationPayload};
        if tag.get("front_text").is_some() {
            return Ok(GenerationPayload::Sign(Self::sign_lines(tag)?));
        }
        let name = reg.name_of(state);
        if name == "minecraft:spawner" {
            return Self::spawner_payload(tag);
        }
        if matches!(name, "minecraft:trial_spawner" | "minecraft:vault") {
            return Self::block_entity_payload(tag, name);
        }
        if matches!(name, "minecraft:suspicious_sand" | "minecraft:suspicious_gravel")
            && tag.get("LootTable").is_some()
        {
            return brushable_payload(tag);
        }
        if Self::saved_record_is_template(name) {
            return Self::block_entity_payload(tag, name);
        }
        let kind = ContainerKind::for_block(name)
            .ok_or("template container NBT on a block with no supported store")?;
        if tag.get("LootTable").is_some() {
            return loot_container_payload(tag, kind);
        }
        if tag.get("Items").is_none() {
            // A container whose saved content key is not `Items`: a decorated pot keeps
            // its single `item` under that key (`dqx.b` writes `item`, never `Items`),
            // beside the `sherds` pattern list, and no container store holds either. The
            // template's own compound is the record, so carry it whole.
            return Self::block_entity_payload(tag, name);
        }
        container_items_payload(tag, kind)
    }

    /// A spawner's saved config. The runtime spawner model keeps the serving
    /// entity id (`SpawnData.entity.id`) and authors its own delay/range
    /// defaults — the same fields the jigsaw path extracts — so the rest of the
    /// vanilla `BaseSpawner` layout is accepted by name but not carried. A tag
    /// without `SpawnData`, or with keys outside the vanilla layout, is refused.
    fn spawner_payload(
        tag: &Tag,
    ) -> Result<crate::generation_payload::GenerationPayload, &'static str> {
        validate_compound_keys(
            tag,
            |key| {
                matches!(
                    key,
                    "id"
                        | "Delay"
                        | "MinSpawnDelay"
                        | "MaxSpawnDelay"
                        | "SpawnCount"
                        | "MaxNearbyEntities"
                        | "RequiredPlayerRange"
                        | "SpawnRange"
                        | "SpawnData"
                        | "SpawnPotentials"
                        | "custom_spawn_rules"
                )
            },
            "unsupported template spawner NBT field",
        )?;
        if let Some(potentials) = tag.get("SpawnPotentials") {
            let Tag::List(_, entries) = potentials else {
                return Err("template spawner SpawnPotentials must be a list");
            };
            if entries
                .iter()
                .any(|entry| !matches!(entry, Tag::Compound(_)))
            {
                return Err("template spawner SpawnPotentials entries must be compounds");
            }
        }
        let Some(Tag::Compound(_)) = tag.get("SpawnData") else {
            return Err("template spawner needs SpawnData");
        };
        let entity = tag
            .get("SpawnData")
            .and_then(|d| d.get("entity"))
            .ok_or("template spawner SpawnData needs an entity")?;
        let Tag::Compound(_) = entity else {
            return Err("template spawner SpawnData.entity must be a compound");
        };
        let id = entity
            .get("id")
            .and_then(Tag::string)
            .ok_or("template spawner entity needs a string id")?
            .to_utf8()
            .map_err(|_| "spawner entity id is not UTF-8")?;
        Ok(crate::generation_payload::GenerationPayload::SpawnerEntity(id))
    }

    /// A trial spawner's, a vault's or a banner's block-entity NBT. These block entities are
    /// configured by open-ended, data-driven compounds — the trial spawner's
    /// `normal_config`/`ominous_config`/`spawn_potentials` (which name the
    /// breeze/zombie/bogged a trial chamber spawns) and the vault's
    /// `config`/`shared_data`/`server_data` — so flattening them into payload fields
    /// would drop exactly the content the template ships. The template tag is the
    /// *input* to both block entities' `loadAdditional`, not their saved form, so the
    /// payload is the codec canonical form (see [`trial_spawner_block_entity`] and
    /// [`vault_block_entity`]) rather than the template's bytes: the pinned server
    /// saves a trial spawner's ominous config merged with its normal config and a
    /// vault's two default-empty data compounds, and carrying the template through
    /// verbatim lost both. A banner is the same story one key narrower: its
    /// `saveAdditional` writes `patterns` only while the list is non-empty
    /// ([`banner_block_entity`]).
    fn block_entity_payload(
        tag: &Tag,
        name: &str,
    ) -> Result<crate::generation_payload::GenerationPayload, &'static str> {
        validate_compound_key_encoding(tag)?;
        let canonical = match name {
            "minecraft:trial_spawner" => trial_spawner_block_entity(tag),
            "minecraft:vault" => vault_block_entity(tag),
            _ if banner_family(name) => banner_block_entity(tag),
            _ => tag.clone(),
        };
        let bytes = crate::nbt::write_named(&NbtString::text(""), &canonical)
            .map_err(|_| "template block entity NBT must encode")?;
        Ok(crate::generation_payload::GenerationPayload::BlockEntityNbt(bytes))
    }

    /// The general template contract: NBT limited to container `Items`/`LootTable`,
    /// signs, a spawner's `SpawnData`, or passthrough structural block entities, and
    /// template entities admitted (they place through the shared entity seam). Callers add
    /// their own restrictions on top (the fossil path requires full cubes and no entities),
    /// so admission is not baked into placement and one owner serves every caller.
    #[cfg(all(any(test, feature = "test-support"), megu_vanilla_data))]
    pub fn validate_placement(&self) -> Result<(), &'static str> {
        let reg = crate::block_registry::breg().ok_or("missing block registry")?;
        for info in self.palettes.iter().flatten() {
            if let Some(tag) = &info.nbt {
                if !Self::is_passthrough_block_entity(info.state, tag, reg) {
                    Self::staged_payload(tag, info.state, reg)?;
                }
            }
        }
        Ok(())
    }

    /// The fossil palette contract: no entities/NBT, and only full-cube outputs.
    /// This is not the general template entity/fluid/shape-finalization pipeline.
    pub fn validate_solid_placement(
        &self,
        processors: &[Processor],
        reg: &BReg,
    ) -> Result<(), &'static str> {
        if !self.entities.is_empty()
            || self
                .palettes
                .iter()
                .flatten()
                .any(|b| b.nbt.is_some() || reg.is_template_solid(b.state) != Some(true))
        {
            return Err("solid template placement requires full cubes without entities or NBT");
        }
        for processor in processors {
            if let Processor::Rules(rules) = processor {
                if rules
                    .iter()
                    .any(|r| reg.is_template_solid(r.output) != Some(true))
                {
                    return Err("solid template rule has a non-full output");
                }
            }
        }
        Ok(())
    }

    /// The fossil entry point. It keeps the full-cube/no-NBT admission that
    /// `validate_solid_placement` states, then runs the shared placement owner, so
    /// loosening placement for other callers cannot loosen the fossil contract.
    pub fn place_solid_blocks(
        &self,
        ctx: &mut crate::generation_context::FC,
        rng: &mut crate::generation_math::Xor,
        placement: Placement,
        processors: &[Processor],
        clip: [i32; 6],
    ) -> Result<bool, &'static str> {
        let reg = crate::block_registry::breg().ok_or("missing block registry")?;
        self.validate_solid_placement(processors, reg)?;
        self.place_blocks(ctx, rng, placement, processors, clip)
    }

    /// Shared-RNG placement for any admitted template: processors, the coordinate
    /// transform, clipping after processing, writes, the bounded edge pass and container
    /// staging. A whole processor pass reads the world before this template's writes;
    /// the next template sees those writes. Clipping is AFTER processing, including
    /// draws for discarded coordinates.
    pub fn place_blocks(
        &self,
        ctx: &mut crate::generation_context::FC,
        rng: &mut crate::generation_math::Xor,
        placement: Placement,
        processors: &[Processor],
        clip: [i32; 6],
    ) -> Result<bool, &'static str> {
        // `StructureTemplate.placeInWorld` places the entity list through
        // `placeEntities` for every caller. This entry point used to refuse a
        // template that carried one, which made "place this template" mean three
        // different things depending on the owner; it now converges on the shared
        // entity seam like the jigsaw and template owners do.
        if self.palettes.is_empty() {
            return Ok(false);
        }
        let palette = rng.next_bound(self.palettes.len() as i32) as usize;
        if self.palettes[palette].is_empty() || self.size.0 < 1 || self.size.1 < 1 || self.size.2 < 1 {
            return Ok(false);
        }
        let reg = crate::block_registry::breg().ok_or("missing block registry")?;
        let world_seed = ctx.g.wseed();
        let blocks = {
            let ctx_cell = std::cell::RefCell::new(&mut *ctx);
            self.process_blocks_with_context(
                palette,
                placement,
                processors,
                reg,
                |p| ctx_cell.borrow_mut().get(p.0, p.1, p.2),
                |_| rng.next_f32(),
                |kind, x, z| ctx_cell.borrow_mut().heightmap(kind, x, z),
                world_seed,
            )?
        };
        let written = write_template_blocks(ctx, reg, placement, blocks, clip)?;
        finalize_exposed_faces(ctx, reg, &written);
        finalize_neighbour_shapes(ctx, reg, &written);
        self.place_entity_payloads(ctx, placement, clip)?;
        Ok(true)
    }

    /// `StructureTemplate.placeEntities` for this entry point.
    ///
    /// Vanilla runs the same `placeEntities` for every template placement: the
    /// mirror/rotation transform of the stored doubles (the `pos` `moveTo` reads), of
    /// the anchor block (the clip filter's input) and of the `Rotation` yaw, then the
    /// entity itself, constructed from its own stored compound. The jigsaw and template
    /// owners already share that transform through `transformed_entities` and now share
    /// the compound too (`push_entity_with_nbt`), so a template's entities cannot depend
    /// on which owner placed it. Nothing was filtered by entity name here and nothing is
    /// now.
    ///
    /// Returns how many entities reached the payload seam.
    fn place_entity_payloads(
        &self,
        ctx: &mut crate::generation_context::FC,
        placement: Placement,
        clip: [i32; 6],
    ) -> Result<usize, &'static str> {
        if self.entities.is_empty() {
            return Ok(0);
        }
        let placed = self.transformed_entities(placement)?;
        let mut staged = 0;
        for (info, entity) in self.entities.iter().zip(placed) {
            if !bb_inside(&clip, entity.block_pos) {
                continue;
            }
            let framed = entity.id == "minecraft:item_frame"
                || entity.id == "minecraft:glow_item_frame";
            if framed {
                // A frame owns no free position: it hangs in the block the template
                // names, faced by its own `Facing` rotated with the placement.
                if let Some(hanging) = hanging_spawn(&info.nbt, placement.mirror, placement.rotation)
                {
                    ctx.push_item_frame(
                        entity.block_pos,
                        entity.id == "minecraft:glow_item_frame",
                        hanging.facing,
                        hanging.item,
                    );
                    staged += 1;
                }
                continue;
            }
            ctx.push_entity_with_nbt(
                &entity.id,
                entity.pos,
                entity.yaw,
                entity_nbt_bytes(&entity.id, &info.nbt),
            );
            staged += 1;
        }
        Ok(staged)
    }

    /// Transformation-only preview. Processors and world placement side effects
    /// must be applied by the structure pipeline, not inferred from this list.
    pub fn transformed_blocks(
        &self,
        palette: usize,
        mirror: crate::structure_transform::Mirror,
        rotation: crate::structure_transform::Rotation,
        pivot: Pos,
        origin: Pos,
    ) -> Result<Vec<BlockInfo>, &'static str> {
        self.palettes
            .get(palette)
            .ok_or("palette outside template")?
            .iter()
            .map(|b| {
                Ok(BlockInfo {
                    pos: transformed_block_pos(b.pos, mirror, rotation, pivot, origin),
                    state: crate::structure_transform::state_with(
                        b.state,
                        mirror,
                        rotation,
                        |s| crate::block_registry::breg()?.properties_of(s),
                        |s, key, value| {
                            crate::block_registry::breg().map_or(s, |reg| reg.with_prop(s, key, value))
                        },
                    )
                    .ok_or("unknown template state transform")?,
                    nbt: b.nbt.clone(),
                })
            })
            .collect()
    }

    /// The transform half of `StructureTemplate.placeEntities`: `transform(Vec3)`
    /// plus `Vec3.atLowerCornerOf(origin)` for the doubles `moveTo` reads,
    /// `transform(blockPos)` plus `origin` for the clip-filter anchor, and the
    /// yaw `entity.mirror(mirror) + entity.rotate(rotation) - entity.getYRot()`,
    /// where `mirror`/`rotate` both wrap `getYRot()` BEFORE the raw value is
    /// subtracted, so an out-of-range yaw is wrapped twice, not once. `UUID`
    /// removal and the `Pos` rewrite are the spawn path's job, as native splits
    /// them; the yaw/pitch `Rotation` list and the entity `id` are validated
    /// here because a malformed entity silently vanishes in native
    /// (`loadEntityRecursive` answers `Optional.empty`) and this port's contract
    /// is to refuse it instead.
    pub fn transformed_entities(
        &self,
        placement: Placement,
    ) -> Result<Vec<PlacedEntity>, &'static str> {
        (0..self.entities.len())
            .map(|index| self.transformed_entity(index, placement))
            .collect()
    }

    /// One `placeEntities` record after the transform, or the reason it cannot be
    /// loaded. `transformed_entities` is this over the whole list; a caller that cannot
    /// fail the placement needs the per-entry split, because native
    /// `loadEntityRecursive` answers empty for one malformed entry and still places the
    /// rest.
    pub fn transformed_entity(
        &self,
        index: usize,
        placement: Placement,
    ) -> Result<PlacedEntity, &'static str> {
        let info = self
            .entities
            .get(index)
            .ok_or("template entity index outside template")?;
        if !info.pos.iter().all(|v| v.is_finite()) {
            return Err("template entity position is not finite");
        }
        let Some(Tag::String(id)) = info.nbt.get("id") else {
            return Err("template entity needs a string id");
        };
        let id = id.to_utf8().map_err(|_| "template entity id is not UTF-8")?;
        let (raw_yaw, pitch) = entity_rotation(&info.nbt)?;
        #[cfg(not(all(any(test, feature = "test-support"), megu_vanilla_data)))]
        let _ = pitch;
        let block = transformed_block_pos(
            info.block_pos,
            placement.mirror,
            placement.rotation,
            placement.pivot,
            placement.origin,
        );
        let pos = crate::structure_transform::entity(
            info.pos,
            placement.mirror,
            placement.rotation,
            placement.pivot,
        );
        Ok(PlacedEntity {
            pos: [
                pos[0] + f64::from(placement.origin.0),
                pos[1] + f64::from(placement.origin.1),
                pos[2] + f64::from(placement.origin.2),
            ],
            block_pos: block,
            yaw: transformed_yaw(raw_yaw, placement.mirror, placement.rotation),
            #[cfg(all(any(test, feature = "test-support"), megu_vanilla_data))]
            pitch,
            id,
        })
    }

    pub fn load(root: &Tag, reg: &BReg) -> Result<Self, &'static str> {
        let size = integer_pos(field(root, "size")?)?;
        if size.0 < 0 || size.1 < 0 || size.2 < 0 {
            return Err("negative template size");
        }
        let raw_blocks = list(root, "blocks")?;
        let raw_palettes: Vec<&[Tag]> = if let Some(palettes) = root.get("palettes") {
            palettes
                .list()
                .ok_or("palettes must be list")?
                .iter()
                .map(|p| p.list().ok_or("palette must be list"))
                .collect::<Result<_, _>>()?
        } else {
            vec![list(root, "palette")?]
        };
        let mut palettes = Vec::new();
        for raw_palette in raw_palettes {
            let states = raw_palette
                .iter()
                .map(|p| state_from_tag(p, reg))
                .collect::<Result<Vec<_>, _>>()?;
            let mut blocks = Vec::new();
            for info in raw_blocks {
                let pos = integer_pos(field(info, "pos")?)?;
                let index = field(info, "state")?
                    .int()
                    .ok_or("palette index must be int")?;
                let state = *states
                    .get(usize::try_from(index).map_err(|_| "negative palette index")?)
                    .ok_or("palette index outside template palette")?;
                let nbt = match info.get("nbt") {
                    None => None,
                    Some(v @ Tag::Compound(_)) => Some(v.clone()),
                    _ => return Err("block entity data must be compound"),
                };
                let category = if nbt.is_some() {
                    2
                } else if reg
                    .is_template_solid(state)
                    .ok_or("missing native template-solid predicate")?
                {
                    0
                } else {
                    1
                };
                blocks.push((category, BlockInfo { pos, state, nbt }));
            }
            // Native addToLists/buildInfoList: full collision blocks first,
            // non-full next, then block entities; stable Y/X/Z order per group.
            blocks.sort_by_key(|(category, b)| (*category, b.pos.1, b.pos.0, b.pos.2));
            palettes.push(blocks.into_iter().map(|(_, block)| block).collect());
        }
        let mut entities = Vec::new();
        for info in list(root, "entities")? {
            let Some(nbt) = info.get("nbt") else {
                continue;
            };
            if !matches!(nbt, Tag::Compound(_)) {
                return Err("template entity NBT must be compound");
            }
            let raw = list(info, "pos")?;
            if raw.len() != 3 {
                return Err("entity position requires three doubles");
            }
            let mut pos = [0.0; 3];
            for (i, value) in raw.iter().enumerate() {
                let Tag::Double(bits) = value else {
                    return Err("entity position requires doubles");
                };
                pos[i] = f64::from_bits(*bits);
            }
            let block_pos = integer_pos(field(info, "blockPos")?)?;
            entities.push(EntityInfo {
                pos,
                block_pos,
                nbt: nbt.clone(),
            });
        }
        Ok(Self {
            size,
            palettes,
            entities,
        })
    }

    /// Exact canonical state/block-entity representation used by the native
    /// loader oracle. This covers every loaded palette's placement order.
    pub fn block_layout(&self, reg: &BReg) -> Result<Vec<u8>, &'static str> {
        fn state_tag(state: u32, reg: &BReg) -> Result<Tag, &'static str> {
            let mut out = BTreeMap::from([(
                NbtString::text("Name"),
                Tag::String(NbtString::text(reg.name_of(state))),
            )]);
            let properties = reg
                .properties_of(state)
                .ok_or("unknown state in template")?;
            if !properties.is_empty() {
                out.insert(
                    NbtString::text("Properties"),
                    Tag::Compound(
                        properties
                            .into_iter()
                            .map(|(k, v)| (NbtString::text(&k), Tag::String(NbtString::text(&v))))
                            .collect(),
                    ),
                );
            }
            Ok(Tag::Compound(out))
        }
        let mut out = Vec::new();
        out.extend_from_slice(&(self.palettes.len() as i32).to_be_bytes());
        for palette in &self.palettes {
            out.extend_from_slice(&(palette.len() as i32).to_be_bytes());
            for info in palette {
                for v in [info.pos.0, info.pos.1, info.pos.2] {
                    out.extend_from_slice(&v.to_be_bytes());
                }
                out.extend(crate::nbt::write_named(
                    &NbtString::text(""),
                    &state_tag(info.state, reg)?,
                )?);
                out.push(u8::from(info.nbt.is_some()));
                if let Some(nbt) = &info.nbt {
                    out.extend(crate::nbt::write_named(&NbtString::text(""), nbt)?);
                }
            }
        }
        Ok(out)
    }
}

include!("template_structures.rs");

include!("end_city_mansion.rs");
