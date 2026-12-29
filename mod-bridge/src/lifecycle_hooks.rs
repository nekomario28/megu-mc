// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure entity-interaction and respawn hook payload types + id normalization
//! extracted from `src/live_mod_bridge/lifecycle_hooks.rs`.

use megu_worldgen::worldgen::DimId;

/// Verdict word: no mod is interested, the vanilla interaction runs.
pub const LIVE_ENTITY_INTERACT_PASS: u8 = 0;
/// Verdict word: a mod consumed the right-click, so no vanilla interaction may
/// run for it.
pub const LIVE_ENTITY_INTERACT_CONSUME: u8 = 1;
/// Verdict word: a mod cancelled the right-click outright.
pub const LIVE_ENTITY_INTERACT_CANCEL: u8 = 2;

/// Verdict word: the attack continues into the vanilla damage formula.
pub const LIVE_ENTITY_ATTACK_PASS: u8 = 0;
/// Verdict word: a mod cancelled the attack before any damage was computed.
pub const LIVE_ENTITY_ATTACK_CANCEL: u8 = 1;

/// Registered right-click rules. Bounded so a hostile or buggy adapter cannot
/// grow the per-interaction scan without limit.
pub const MAX_MOD_ENTITY_INTERACT_RULES: usize = 128;
/// Registered interceptors plus attack hooks, one shared bound.
pub const MAX_MOD_ENTITY_HOOKS: usize = 64;
/// Declared members across every mod entity tag.
pub const MAX_MOD_ENTITY_TAG_MEMBERS: usize = 4096;

/// Which entity a rule or hook is armed for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModEntitySelector {
    /// A namespaced entity type id (`"mymod:fluffy_alpaca"`).
    Entity(String),
    /// An entity tag (`"#c:milkable"`, `"#c:shearable"`).
    Tag(String),
}

/// Which held stack a rule answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModToolMatcher {
    /// Exactly this item id.
    Item(String),
    /// Any item in this item tag.
    Tag(String),
    /// The runtime's shear-tool predicate.
    ShearTool,
    /// The runtime's empty-bucket predicate.
    EmptyBucket,
    /// Any held stack, including an empty hand.
    Any,
}

/// What a matching rule does with the interaction.
#[derive(Clone, Debug, PartialEq)]
pub enum ModEntityInteractOutcome {
    /// One held item becomes `output_item`.
    TransformHeldItem {
        output_item: String,
        sound: Option<String>,
    },
    /// `IShearable`-style drops with optional tool damage/conversion/sheared marking.
    ShearDrops {
        drop_item: String,
        min_count: u8,
        max_count: u8,
        convert_to_entity: Option<String>,
        damage_tool: bool,
        mark_sheared: bool,
        sound: Option<String>,
    },
    /// A callback that only needs the dispatch.
    CustomEvent {
        hook_id: String,
        consume_item: bool,
    },
}

/// One registered right-click rule.
#[derive(Clone, Debug, PartialEq)]
pub struct ModEntityInteractRule {
    pub target: ModEntitySelector,
    pub tool: ModToolMatcher,
    pub outcome: ModEntityInteractOutcome,
}

/// What an entity-interaction interceptor answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModInteractVerdict {
    Pass,
    Consume,
    Cancel,
}

/// What an entity-attack hook answers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ModAttackVerdict {
    Pass,
    Cancel,
    ModifyDamage(f32),
}

/// One registered interaction interceptor.
#[derive(Clone, Debug, PartialEq)]
pub struct ModEntityInteractInterceptor {
    pub target: ModEntitySelector,
    pub hook_id: String,
    pub verdict: ModInteractVerdict,
}

/// One registered attack hook.
#[derive(Clone, Debug, PartialEq)]
pub struct ModEntityAttackHook {
    pub target: ModEntitySelector,
    pub hook_id: String,
    pub verdict: ModAttackVerdict,
}

/// Registry spelling of an id or tag reference: one leading `#` dropped and an
/// absent namespace defaulted to `minecraft:`.
pub fn canonical_resource_id(id: &str) -> String {
    let bare = id.trim();
    let bare = bare.strip_prefix('#').unwrap_or(bare);
    if bare.contains(':') {
        bare.to_string()
    } else {
        format!("minecraft:{bare}")
    }
}

/// A respawn coordinate carried across loader-agnostic respawn seams.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiveRespawnPosition {
    pub dim: DimId,
    pub pos: (i32, i32, i32),
    pub yaw: f32,
}

/// What a `RespawnPoint` hook answers for the point the search derived.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ModRespawnPointVerdict {
    Keep,
    Deny,
    Replace(LiveRespawnPosition),
}

/// What a `Respawn` hook answers once the point is final.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ModRespawnVerdict {
    Keep,
    Move { x: i32, y: i32, z: i32, yaw: f32 },
}

/// One `RespawnPoint` data row: the role a block or block tag plays in
/// respawn-point resolution.
#[derive(Clone, Debug, PartialEq)]
pub struct ModRespawnBlockRoleRule {
    pub target: String,
    pub role: megu_core::world_cycle::RespawnBlockRole,
    pub source: Option<String>,
    pub priority: i32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_resource_id_normalizes_tags_and_default_namespace() {
        assert_eq!(canonical_resource_id("shears"), "minecraft:shears");
        assert_eq!(canonical_resource_id("#c:milkable"), "c:milkable");
        assert_eq!(canonical_resource_id("  #minecraft:beds "), "minecraft:beds");
        assert_eq!(canonical_resource_id("mymod:item"), "mymod:item");
    }
}
