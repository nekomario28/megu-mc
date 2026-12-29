// SPDX-License-Identifier: LGPL-3.0-or-later
//! Dependency-free loot-table AST evaluator used by the datapack cross-check
//! tests beside `chest_loot`. Compiled only under `#[cfg(test)]` or
//! `feature = "test-support"`.

use crate::datapack_helpers::{dpj_f64, dpj_i32, dpj_map, dpj_ns_id, dpj_opt_arr, dpj_str};
use megu_server_files::datapack_parsers::{dp_bare_id, dp_norm_id};
use megu_worldgen::json::{jparse, J};
use std::collections::HashSet;

pub const LOOT_EVAL_MAX_DEPTH: usize = 64;

pub struct LootAstHooks {
    pub item_tag_members: fn(&str) -> Vec<String>,
    pub item_tag_contains: fn(&str, &str) -> bool,
    pub smelt_result: fn(&str) -> Option<String>,
    pub max_damage: fn(&str) -> Option<i64>,
    pub table_json: fn(&str) -> Option<String>,
}

pub fn evaluate_loot_table_with(
    id: &str,
    ctx: &mut LootEvalContext,
    hooks: &LootAstHooks,
) -> Vec<LootDrop> {
    let id = dp_norm_id(id);
    if ctx.depth >= LOOT_EVAL_MAX_DEPTH || !ctx.visiting.insert(id.clone()) {
        return Vec::new();
    }
    ctx.depth += 1;
    let out = (hooks.table_json)(&id)
        .and_then(|body| jparse(body.as_bytes()))
        .map(|j| loot_eval_table_def(&loot_table_def(&j), ctx, hooks))
        .unwrap_or_default();
    ctx.depth -= 1;
    ctx.visiting.remove(&id);
    out
}

pub fn evaluate_loot_table_json_with(
    json_str: &str,
    ctx: &mut LootEvalContext,
    hooks: &LootAstHooks,
) -> Vec<LootDrop> {
    jparse(json_str.as_bytes())
        .map(|j| loot_eval_table_def(&loot_table_def(&j), ctx, hooks))
        .unwrap_or_default()
}

#[derive(Clone, Debug)]
pub enum LootNum {
    Constant(f64),
    Uniform(f64, f64),
    Linear { base: f64, per_level: f64 },
    Clamped(Box<LootNum>, f64, f64),
    Fraction(Box<LootNum>, Box<LootNum>),
    LevelsSquared(f64),
    /// An unrecognized provider — fail closed as zero.
    Unsupported,
}

impl LootNum {
    fn f32(&self, ctx: &mut LootEvalContext, level: i32) -> f32 {
        match self {
            LootNum::Constant(v) => *v as f32,
            LootNum::Uniform(lo, hi) => (*lo + (*hi - *lo) * ctx.rng.next_f32() as f64) as f32,
            LootNum::Linear { base, per_level } => {
                (*base + *per_level * (level - 1) as f64) as f32
            }
            LootNum::Clamped(inner, lo, hi) => {
                inner.f32(ctx, level).clamp(*lo as f32, *hi as f32)
            }
            LootNum::Fraction(num, den) => {
                let d = den.f32(ctx, level);
                if d == 0.0 {
                    0.0
                } else {
                    num.f32(ctx, level) / d
                }
            }
            LootNum::LevelsSquared(added) => (level * level) as f32 + *added as f32,
            LootNum::Unsupported => 0.0,
        }
    }

    /// `evy.a(LootContext)`: integral uniform bounds use the
    /// `nextInt(max - min + 1) + min` draw; fractional bounds floor a float.
    fn i32(&self, ctx: &mut LootEvalContext, level: i32) -> i32 {
        match self {
            LootNum::Uniform(lo, hi) if lo.fract() == 0.0 && hi.fract() == 0.0 => {
                let (lo, hi) = (*lo as i64, *hi as i64);
                if lo >= hi {
                    lo as i32
                } else {
                    (ctx.rng.next_bound((hi - lo + 1).min(i32::MAX as i64) as i32) as i64 + lo)
                        as i32
                }
            }
            _ => self.f32(ctx, level).floor() as i32,
        }
    }
}

/// Number provider parse: scalar, `{"type":"uniform","min","max"}`,
/// `{"type":"constant","value"}`, `{"type":"linear",...}`, `clamped`,
/// `fraction`, `levels_squared`, or a `{min,max}` shorthand for uniform.
fn loot_num(j: Option<&J>, default: LootNum) -> LootNum {
    let Some(j) = j else { return default };
    match j {
        J::Num(n) => LootNum::Constant(*n),
        J::Obj(_) => {
            let bare = |k: &str| dpj_f64(j, k);
            match dpj_ns_id(j, "type").as_str() {
                "uniform" => LootNum::Uniform(bare("min"), bare("max")),
                "constant" => LootNum::Constant(bare("value")),
                "linear" => LootNum::Linear {
                    base: bare("base"),
                    per_level: bare("per_level_above_first"),
                },
                "clamped" => LootNum::Clamped(
                    Box::new(loot_num(j.get("value"), LootNum::Unsupported)),
                    bare("min"),
                    bare("max"),
                ),
                "fraction" => LootNum::Fraction(
                    Box::new(loot_num(j.get("numerator"), LootNum::Unsupported)),
                    Box::new(loot_num(j.get("denominator"), LootNum::Unsupported)),
                ),
                "levels_squared" => LootNum::LevelsSquared(bare("added")),
                _ if j.get("min").is_some() || j.get("max").is_some() => {
                    LootNum::Uniform(bare("min"), bare("max"))
                }
                _ => LootNum::Unsupported,
            }
        }
        _ => LootNum::Unsupported,
    }
}

/// `true`/`1` JSON boolean.
fn loot_jbool(j: &J, key: &str) -> bool {
    match j.get(key) {
        Some(J::Num(n)) => *n != 0.0,
        Some(J::Str(s)) => s == "true",
        _ => false,
    }
}

/// One `match_tool` `items` element: a plain id or a `#tag`.
#[derive(Clone, Debug)]
pub enum LootItemMatcher {
    Id(String),
    Tag(String),
}

/// One `match_tool` enchantment predicate: ids set + optional level bounds.
#[derive(Clone, Debug)]
pub struct MatchToolEnchant {
    ids: Vec<String>,
    min: Option<i32>,
    max: Option<i32>,
}

/// The implemented `minecraft:` loot conditions (`evc` registry subset).
/// `Unsupported` is the fail-closed bucket: an unknown condition type can
/// never turn a drop on.
#[derive(Clone, Debug)]
pub enum LootCondition {
    SurvivesExplosion,
    RandomChance(LootNum),
    RandomChanceEnchantedBonus {
        enchantment: String,
        unenchanted: f32,
        enchanted: LootNum,
    },
    KilledByPlayer,
    Inverted(Box<LootCondition>),
    AnyOf(Vec<LootCondition>),
    AllOf(Vec<LootCondition>),
    MatchTool {
        items: Option<Vec<LootItemMatcher>>,
        enchantments: Vec<MatchToolEnchant>,
    },
    Unsupported,
}

/// `HolderSet` spelling: `"id"`, `"#tag"`, or a list of ids (tags allowed).
fn loot_item_matchers(j: Option<&J>) -> Option<Vec<LootItemMatcher>> {
    let j = j?;
    let push = |v: &J, out: &mut Vec<LootItemMatcher>| {
        let s = v.str();
        if let Some(t) = s.strip_prefix('#') {
            out.push(LootItemMatcher::Tag(t.to_owned()));
        } else if !s.is_empty() {
            out.push(LootItemMatcher::Id(s.to_owned()));
        }
    };
    let mut out = Vec::new();
    match j {
        J::Str(_) => push(j, &mut out),
        J::Arr(a) => {
            for v in a {
                push(v, &mut out);
            }
        }
        _ => return None,
    }
    Some(out)
}

/// `{"enchantments": id|[ids], "levels": n|{"min","max"}}` entries.
fn loot_match_tool_enchants(j: Option<&J>) -> Vec<MatchToolEnchant> {
    let mut out = Vec::new();
    for e in dpj_opt_arr(j) {
        // Exact parity with the original reader: only bare strings count, and
        // an array element that is not a string contributes `""` (kept, so a
        // non-empty list still yields an entry).
        let ids: Vec<String> = match e.get("enchantments").or_else(|| e.get("enchantment")) {
            Some(J::Str(s)) => vec![s.clone()],
            Some(J::Arr(a)) => a.iter().map(|v| v.str().to_owned()).collect(),
            _ => Vec::new(),
        };
        if ids.is_empty() {
            continue;
        }
        let (mut min, mut max) = (None, None);
        match e.get("levels") {
            Some(J::Num(n)) => {
                min = Some(*n as i32);
                max = Some(*n as i32);
            }
            Some(levels) => {
                min = levels.get("min").map(|v| v.num() as i32);
                max = levels.get("max").map(|v| v.num() as i32);
            }
            None => {}
        }
        out.push(MatchToolEnchant { ids, min, max });
    }
    out
}

pub fn loot_condition(j: &J) -> LootCondition {
    let id = dpj_ns_id(j, "condition");
    match id.as_str() {
        "survives_explosion" => LootCondition::SurvivesExplosion,
        "random_chance" => {
            LootCondition::RandomChance(loot_num(j.get("chance"), LootNum::Unsupported))
        }
        "random_chance_with_enchanted_bonus" => LootCondition::RandomChanceEnchantedBonus {
            enchantment: dpj_str(j, "enchantment"),
            unenchanted: j
                .get("unenchanted_chance")
                .or_else(|| j.get("base_chance"))
                .map_or(0.0, J::num) as f32,
            enchanted: loot_num(j.get("enchanted_chance"), LootNum::Unsupported),
        },
        "killed_by_player" => LootCondition::KilledByPlayer,
        "inverted" => j.get("term").map_or(LootCondition::Unsupported, |t| {
            LootCondition::Inverted(Box::new(loot_condition(t)))
        }),
        "any_of" | "all_of" => {
            let Some(terms) = j.get("terms").and_then(J::as_arr) else {
                return LootCondition::Unsupported;
            };
            let terms = terms.iter().map(loot_condition).collect::<Vec<_>>();
            if id == "any_of" {
                LootCondition::AnyOf(terms)
            } else {
                LootCondition::AllOf(terms)
            }
        }
        "match_tool" => {
            let pred = j.get("predicate").cloned().unwrap_or(J::Obj(Vec::new()));
            LootCondition::MatchTool {
                items: loot_item_matchers(pred.get("items").or_else(|| pred.get("item"))),
                enchantments: loot_match_tool_enchants(pred.get("enchantments")),
            }
        }
        _ => LootCondition::Unsupported,
    }
}

fn loot_conditions(j: Option<&J>) -> Vec<LootCondition> {
    dpj_opt_arr(j).iter().map(loot_condition).collect()
}

/// `apply_bonus` formula id + parameters.
#[derive(Clone, Debug)]
pub enum ApplyBonusFormula {
    OreDrops,
    UniformBonusCount { bonus_multiplier: i32 },
    BinomialWithBonusCount { extra: i32, probability: f32 },
}

/// The implemented `minecraft:` loot functions (`eth` registry subset).
/// `Unsupported` functions are parse-time kept but evaluation no-ops.
#[derive(Clone, Debug)]
pub enum LootFunction {
    SetCount { provider: LootNum, add: bool },
    ApplyBonus { enchantment: String, formula: ApplyBonusFormula },
    ExplosionDecay,
    FurnaceSmelt,
    LimitCount { min: Option<LootNum>, max: Option<LootNum> },
    SetDamage { provider: LootNum, add: bool },
    /// `minecraft:sequence` — runs each child function in order.
    Sequence(Vec<LootFuncNode>),
    Unsupported,
}

/// A function plus the `conditions` array gating it.
#[derive(Clone, Debug)]
pub struct LootFuncNode {
    func: LootFunction,
    conditions: Vec<LootCondition>,
}

pub fn loot_function(j: &J) -> LootFunction {
    let id = dpj_ns_id(j, "function");
    match id.as_str() {
        "set_count" => LootFunction::SetCount {
            provider: loot_num(j.get("count"), LootNum::Constant(0.0)),
            add: loot_jbool(j, "add"),
        },
        "apply_bonus" => {
            let params = j.get("parameters");
            let formula = match dpj_ns_id(j, "formula").as_str() {
                "ore_drops" => ApplyBonusFormula::OreDrops,
                "uniform_bonus_count" => ApplyBonusFormula::UniformBonusCount {
                    bonus_multiplier: params.map_or(0, |p| dpj_i32(p, "bonusMultiplier")),
                },
                "binomial_with_bonus_count" => ApplyBonusFormula::BinomialWithBonusCount {
                    extra: params.map_or(0, |p| dpj_i32(p, "extra")),
                    probability: params.map_or(0.0, |p| dpj_f64(p, "probability")) as f32,
                },
                _ => return LootFunction::Unsupported,
            };
            LootFunction::ApplyBonus {
                enchantment: dpj_str(j, "enchantment"),
                formula,
            }
        }
        "explosion_decay" => LootFunction::ExplosionDecay,
        "furnace_smelt" => LootFunction::FurnaceSmelt,
        "limit_count" => {
            let (mut min, mut max) = (None, None);
            match j.get("limit") {
                Some(J::Num(_)) => {
                    let v = loot_num(j.get("limit"), LootNum::Unsupported);
                    min = Some(v.clone());
                    max = Some(v);
                }
                Some(limit) => {
                    min = limit
                        .get("min")
                        .map(|v| loot_num(Some(v), LootNum::Unsupported));
                    max = limit
                        .get("max")
                        .map(|v| loot_num(Some(v), LootNum::Unsupported));
                }
                None => {}
            }
            LootFunction::LimitCount { min, max }
        }
        "set_damage" => LootFunction::SetDamage {
            provider: loot_num(j.get("damage"), LootNum::Constant(0.0)),
            add: loot_jbool(j, "add"),
        },
        "sequence" => LootFunction::Sequence(loot_func_nodes(j.get("functions"))),
        _ => LootFunction::Unsupported,
    }
}

fn loot_func_nodes(j: Option<&J>) -> Vec<LootFuncNode> {
    dpj_opt_arr(j)
        .iter()
        .map(|f| LootFuncNode {
            func: loot_function(f),
            conditions: loot_conditions(f.get("conditions")),
        })
        .collect()
}

/// `esf` LootPoolEntries: every kind a pool or composite child can be.
#[derive(Clone, Debug)]
pub enum LootEntryKind {
    Item,
    /// `expand`: the vanilla two-mode tag entry (see `esm`).
    Tag { expand: bool },
    /// `minecraft:loot_table` — NestedLootTable, resolved through
    /// `loot_table_json` with the context's visited-set cycle guard.
    Table,
    Alternatives,
    Group,
    Sequence,
    Empty,
}

/// One parsed pool/composite entry.
#[derive(Clone, Debug)]
pub struct LootEntryNode {
    kind: LootEntryKind,
    /// Item id, tag id, or nested table id depending on `kind`.
    pub name: String,
    weight: i32,
    quality: i32,
    conditions: Vec<LootCondition>,
    functions: Vec<LootFuncNode>,
    children: Vec<LootEntryNode>,
}

pub fn loot_entry_node(j: &J) -> LootEntryNode {
    let kind = match dpj_ns_id(j, "type").as_str() {
        "item" => LootEntryKind::Item,
        "tag" => LootEntryKind::Tag {
            expand: loot_jbool(j, "expand"),
        },
        "loot_table" => LootEntryKind::Table,
        "alternatives" => LootEntryKind::Alternatives,
        "group" => LootEntryKind::Group,
        "sequence" => LootEntryKind::Sequence,
        // `empty`, `dynamic`, `slot` and unknown kinds: never emit.
        _ => LootEntryKind::Empty,
    };
    LootEntryNode {
        kind,
        name: dpj_str(j, "name"),
        weight: j.get("weight").map_or(1, |v| v.num() as i32),
        quality: dpj_i32(j, "quality"),
        conditions: loot_conditions(j.get("conditions")),
        functions: loot_func_nodes(j.get("functions")),
        children: dpj_map(j, "children", loot_entry_node),
    }
}

pub struct LootPoolDef {
    rolls: LootNum,
    bonus_rolls: LootNum,
    conditions: Vec<LootCondition>,
    entries: Vec<LootEntryNode>,
    functions: Vec<LootFuncNode>,
}

pub struct LootTableDef {
    pools: Vec<LootPoolDef>,
    functions: Vec<LootFuncNode>,
}

pub fn loot_table_def(j: &J) -> LootTableDef {
    LootTableDef {
        pools: dpj_map(j, "pools", |p| LootPoolDef {
            rolls: loot_num(p.get("rolls"), LootNum::Constant(1.0)),
            bonus_rolls: loot_num(p.get("bonus_rolls"), LootNum::Constant(0.0)),
            conditions: loot_conditions(p.get("conditions")),
            entries: dpj_map(p, "entries", loot_entry_node),
            functions: loot_func_nodes(p.get("functions")),
        }),
        functions: loot_func_nodes(j.get("functions")),
    }
}

/// One stack produced by the evaluator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LootDrop {
    /// Namespaced item id (`minecraft:diamond`).
    pub item: String,
    pub count: i32,
    /// Damage value; `0` is undamaged.
    pub damage: i32,
}

/// The tool the roll attributes `match_tool` / `enchantment` lookups to
/// (vanilla's `TOOL` loot-context parameter).
#[derive(Clone, Debug, Default)]
pub struct LootTool {
    /// Item id, any namespace spelling.
    pub item: String,
    /// Enchantment id → level; both `silk_touch` and `minecraft:silk_touch`
    /// spellings resolve.
    pub enchantments: std::collections::BTreeMap<String, i32>,
}

/// Non-parser state for one `evaluate_loot_table*` call. `rng` is Java's
/// `java.util.Random` stream (`crate::generation_math::Lcg`), so the same
/// seed replays the same draws.
pub struct LootEvalContext {
    pub rng: crate::generation_math::Lcg,
    /// `luck` attribute (entity/generic.luck) feeding `quality` and
    /// `bonus_rolls`.
    pub luck: f32,
    pub killed_by_player: bool,
    pub tool: Option<LootTool>,
    /// `EXPLOSION_RADIUS` loot-context parameter; `None` means no explosion.
    pub explosion_radius: Option<f32>,
    pub depth: usize,
    pub visiting: HashSet<String>,
}

impl LootEvalContext {
    pub fn seeded(seed: u64) -> Self {
        LootEvalContext {
            rng: crate::generation_math::Lcg::new(seed),
            luck: 0.0,
            killed_by_player: false,
            tool: None,
            explosion_radius: None,
            depth: 0,
            visiting: HashSet::new(),
        }
    }

    /// Enchantment level on the tool, both `id` and `minecraft:id` spellings.
    pub fn tool_level(&self, id: &str) -> i32 {
        let Some(tool) = &self.tool else {
            return 0;
        };
        let bare = dp_bare_id(id);
        tool.enchantments
            .get(id)
            .or_else(|| tool.enchantments.get(bare))
            .copied()
            .unwrap_or(0)
    }
}

/// Expanded member list of an item tag via the datapack registry, normalized
/// to namespaced ids.
fn loot_item_tag_members(tag: &str, hooks: &LootAstHooks) -> Vec<String> {
    (hooks.item_tag_members)(tag)
}

/// `#tag` membership test that accepts both the builtin bare members and the
/// datapack-loaded namespaced ones.
fn loot_item_in_tag(tag: &str, item: &str, hooks: &LootAstHooks) -> bool {
    (hooks.item_tag_contains)(tag, item)
}

fn loot_match_tool(items: &Option<Vec<LootItemMatcher>>, enchants: &[MatchToolEnchant], ctx: &LootEvalContext, hooks: &LootAstHooks) -> bool {
    // Vanilla `evj`: no TOOL parameter means the condition fails even with an
    // empty predicate.
    let Some(tool) = &ctx.tool else {
        return false;
    };
    if let Some(matchers) = items {
        let tool_item = dp_norm_id(&tool.item);
        if !matchers.iter().any(|m| match m {
            LootItemMatcher::Id(id) => dp_norm_id(id) == tool_item,
            LootItemMatcher::Tag(tag) => loot_item_in_tag(tag, &tool_item, hooks),
        }) {
            return false;
        }
    }
    enchants.iter().all(|e| {
        let lvl = e
            .ids
            .iter()
            .map(|id| ctx.tool_level(id))
            .max()
            .unwrap_or(0);
        lvl > 0 && e.min.is_none_or(|m| lvl >= m) && e.max.is_none_or(|m| lvl <= m)
    })
}

pub fn loot_condition_holds(c: &LootCondition, ctx: &mut LootEvalContext, hooks: &LootAstHooks) -> bool {
    match c {
        LootCondition::SurvivesExplosion => match ctx.explosion_radius {
            Some(r) => ctx.rng.next_f32() <= 1.0 / r.max(1.0e-6),
            None => true,
        },
        LootCondition::RandomChance(provider) => {
            let chance = provider.f32(ctx, 0);
            ctx.rng.next_f32() < chance
        }
        LootCondition::RandomChanceEnchantedBonus {
            enchantment,
            unenchanted,
            enchanted,
        } => {
            let level = ctx.tool_level(enchantment);
            let chance = if level > 0 {
                enchanted.f32(ctx, level)
            } else {
                *unenchanted
            };
            ctx.rng.next_f32() < chance
        }
        LootCondition::KilledByPlayer => ctx.killed_by_player,
        LootCondition::Inverted(term) => !loot_condition_holds(term, ctx, hooks),
        LootCondition::AnyOf(terms) => terms.iter().any(|t| loot_condition_holds(t, ctx, hooks)),
        LootCondition::AllOf(terms) => terms.iter().all(|t| loot_condition_holds(t, ctx, hooks)),
        LootCondition::MatchTool { items, enchantments } => {
            loot_match_tool(items, enchantments, ctx, hooks)
        }
        LootCondition::Unsupported => false,
    }
}

fn loot_conditions_pass(conditions: &[LootCondition], ctx: &mut LootEvalContext, hooks: &LootAstHooks) -> bool {
    conditions.iter().all(|c| loot_condition_holds(c, ctx, hooks))
}

/// A weighted candidate emitted by `loot_expand_entry` (`esg` LootPoolEntry).
/// `member` is set only for `expand: true` tag members — those emit their
/// item directly and skip the entry's functions (the `esm$1` quirk).
pub struct LootCandidate<'a> {
    pub node: &'a LootEntryNode,
    pub member: Option<String>,
}

/// `esh.expand`: conditions first, then emit candidates through the consumer.
/// Returns whether the container expanded (what alternatives/sequence read).
pub fn loot_expand_entry<'a>(
    node: &'a LootEntryNode,
    ctx: &mut LootEvalContext,
    hooks: &LootAstHooks,
    out: &mut Vec<LootCandidate<'a>>,
) -> bool {
    if !loot_conditions_pass(&node.conditions, ctx, hooks) {
        return false;
    }
    match &node.kind {
        LootEntryKind::Empty
        | LootEntryKind::Item
        | LootEntryKind::Table
        | LootEntryKind::Tag { expand: false } => {
            out.push(LootCandidate {
                node,
                member: None,
            });
            true
        }
        LootEntryKind::Tag { expand: true } => {
            for member in loot_item_tag_members(&node.name, hooks) {
                out.push(LootCandidate {
                    node,
                    member: Some(member),
                });
            }
            true
        }
        LootEntryKind::Alternatives => node
            .children
            .iter()
            .any(|c| loot_expand_entry(c, ctx, hooks, out)),
        LootEntryKind::Group => {
            for c in &node.children {
                loot_expand_entry(c, ctx, hooks, out);
            }
            true
        }
        LootEntryKind::Sequence => node
            .children
            .iter()
            .all(|c| loot_expand_entry(c, ctx, hooks, out)),
    }
}

/// `esj$c.a(F)`: effective weight `max(0, floor(weight + quality * luck))`.
fn loot_eff_weight(node: &LootEntryNode, luck: f32) -> i32 {
    (node.weight as f32 + node.quality as f32 * luck)
        .floor()
        .max(0.0) as i32
}

/// `furnace_smelt`: the first smelting recipe whose ingredient matches.
fn loot_smelt_result(item: &str, hooks: &LootAstHooks) -> Option<String> {
    (hooks.smelt_result)(item)
}

fn loot_apply_func_nodes(drop: &mut LootDrop, nodes: &[LootFuncNode], ctx: &mut LootEvalContext, hooks: &LootAstHooks) {
    for node in nodes {
        if loot_conditions_pass(&node.conditions, ctx, hooks) {
            loot_apply_function(drop, &node.func, ctx, hooks);
        }
    }
}

pub fn loot_apply_function(drop: &mut LootDrop, func: &LootFunction, ctx: &mut LootEvalContext, hooks: &LootAstHooks) {
    match func {
        LootFunction::SetCount { provider, add } => {
            let v = provider.i32(ctx, 0);
            drop.count = if *add { drop.count + v } else { v };
        }
        LootFunction::ApplyBonus { enchantment, formula } => {
            let level = ctx.tool_level(enchantment).clamp(0, 1 << 20);
            drop.count = match formula {
                ApplyBonusFormula::OreDrops => {
                    // Draws even at level 0 (vanilla calls nextInt unconditionally).
                    let roll = ctx.rng.next_bound(level + 2) - 1;
                    drop.count * (roll.max(0) + 1)
                }
                ApplyBonusFormula::UniformBonusCount { bonus_multiplier } => {
                    drop.count + ctx.rng.next_bound(level * bonus_multiplier + 1)
                }
                ApplyBonusFormula::BinomialWithBonusCount { extra, probability } => {
                    let mut count = drop.count;
                    for _ in 0..(level + extra).max(0) {
                        if ctx.rng.next_f32() < *probability {
                            count += 1;
                        }
                    }
                    count
                }
            };
        }
        LootFunction::ExplosionDecay => {
            if let Some(radius) = ctx.explosion_radius {
                let p = 1.0 / radius.max(1.0e-6);
                let mut keep = 0;
                for _ in 0..drop.count.max(0) {
                    if ctx.rng.next_f32() <= p {
                        keep += 1;
                    }
                }
                drop.count = keep;
            }
        }
        LootFunction::FurnaceSmelt => {
            if let Some(item) = loot_smelt_result(&drop.item, hooks) {
                drop.item = item;
            }
        }
        LootFunction::LimitCount { min, max } => {
            let lo = min
                .as_ref()
                .map(|p| p.i32(ctx, 0))
                .unwrap_or(i32::MIN);
            let hi = max
                .as_ref()
                .map(|p| p.i32(ctx, 0))
                .unwrap_or(i32::MAX);
            drop.count = drop.count.clamp(lo, hi);
        }
        LootFunction::SetDamage { provider, add } => {
            let Some(max_damage) = (hooks.max_damage)(&drop.item) else {
                return;
            };
            if max_damage <= 0 {
                return;
            }
            let base = if *add {
                1.0 - drop.damage as f32 / max_damage as f32
            } else {
                0.0
            };
            let requested = provider.f32(ctx, 0) + base;
            drop.damage = ((1.0 - requested.clamp(0.0, 1.0)) * max_damage as f32).floor() as i32;
        }
        LootFunction::Sequence(children) => loot_apply_func_nodes(drop, children, ctx, hooks),
        LootFunction::Unsupported => {}
    }
}

/// `esj$1`: one emitted stack — the entry's composed functions run on it and a
/// non-positive count drops it. Shared by every candidate source below.
fn loot_emit(
    mut drop: LootDrop,
    node: &LootEntryNode,
    ctx: &mut LootEvalContext,
    hooks: &LootAstHooks,
    out: &mut Vec<LootDrop>,
) {
    loot_apply_func_nodes(&mut drop, &node.functions, ctx, hooks);
    if drop.count > 0 {
        out.push(drop);
    }
}

/// `esj$c.a(F)`: the picked candidate emits stacks through the entry's composed
/// functions (except expanded tag members, which skip them).
fn loot_candidate_generate(
    candidate: &LootCandidate,
    ctx: &mut LootEvalContext,
    hooks: &LootAstHooks,
    out: &mut Vec<LootDrop>,
) {
    if let Some(member) = &candidate.member {
        out.push(LootDrop {
            item: member.clone(),
            count: 1,
            damage: 0,
        });
        return;
    }
    let node = candidate.node;
    let stack = |item: String| LootDrop {
        item,
        count: 1,
        damage: 0,
    };
    match &node.kind {
        LootEntryKind::Item => loot_emit(stack(dp_norm_id(&node.name)), node, ctx, hooks, out),
        LootEntryKind::Tag { expand: false } => {
            for member in loot_item_tag_members(&node.name, hooks) {
                loot_emit(stack(member), node, ctx, hooks, out);
            }
        }
        LootEntryKind::Table => {
            for drop in evaluate_loot_table_with(&node.name, ctx, hooks) {
                loot_emit(drop, node, ctx, hooks, out);
            }
        }
        _ => {}
    }
}

/// `erv.b` — ONE roll: expand every entry (conditions evaluated now), keep
/// positive-weight candidates, weighted pick.
fn loot_pool_roll<'a>(pool: &'a LootPoolDef, ctx: &mut LootEvalContext, hooks: &LootAstHooks, out: &mut Vec<LootDrop>) {
    let mut candidates: Vec<LootCandidate<'a>> = Vec::new();
    for entry in &pool.entries {
        loot_expand_entry(entry, ctx, hooks, &mut candidates);
    }
    candidates.retain(|c| loot_eff_weight(c.node, ctx.luck) > 0);
    if candidates.is_empty() {
        return;
    }
    if candidates.len() == 1 {
        loot_candidate_generate(&candidates[0], ctx, hooks, out);
        return;
    }
    let total: i32 = candidates
        .iter()
        .map(|c| loot_eff_weight(c.node, ctx.luck))
        .sum();
    let mut pick = ctx.rng.next_bound(total);
    for candidate in &candidates {
        pick -= loot_eff_weight(candidate.node, ctx.luck);
        if pick < 0 {
            loot_candidate_generate(candidate, ctx, hooks, out);
            return;
        }
    }
}

pub fn loot_eval_table_def(def: &LootTableDef, ctx: &mut LootEvalContext, hooks: &LootAstHooks) -> Vec<LootDrop> {
    let mut out = Vec::new();
    for pool in &def.pools {
        // `erv.a`: pool conditions gate the whole pool, then
        // `rolls + floor(bonus_rolls * luck)` independent rolls.
        if !loot_conditions_pass(&pool.conditions, ctx, hooks) {
            continue;
        }
        let rolls = pool.rolls.i32(ctx, 0)
            + (pool.bonus_rolls.f32(ctx, 0) * ctx.luck).floor() as i32;
        let mut produced = Vec::new();
        for _ in 0..rolls.max(0) {
            loot_pool_roll(pool, ctx, hooks, &mut produced);
        }
        for mut drop in produced {
            loot_apply_func_nodes(&mut drop, &pool.functions, ctx, hooks);
            if drop.count > 0 {
                out.push(drop);
            }
        }
    }
    for drop in out.iter_mut() {
        loot_apply_func_nodes(drop, &def.functions, ctx, hooks);
    }
    out.retain(|d| d.count > 0);
    out
}
