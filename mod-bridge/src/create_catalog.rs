// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure Create-catalog data types and classifiers extracted from `src/live_mod_bridge/create_catalog.rs`.

/// Processing duration in ticks at `REFERENCE_RPM` — progress accrues in
/// rpm·tick units so a faster shaft finishes proportionally sooner. Used for a
/// machine recipe that declares no `processing_time` of its own; a declared
/// duration always wins.
#[cfg(feature = "mod-suite")]
pub const LIVE_CREATE_PROCESS_TICKS: u32 = 40;

/// One processing ingredient: an exact item id, or a `#tag` membership
/// probe resolved live against the shared cross-mod tag index so
/// `#c:ingots/iron` and `#forge:ingots/iron` (and a mod JAR's nested
/// equivalents) match uniformly.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Debug)]
pub enum LiveCreateIngredient {
    Item(u32),
    Tag(String),
}

/// One resolved live machine recipe, in the runtime's ingredient vocabulary.
/// `id` is assigned once over the whole catalog, so the `active` pin on
/// [`LiveCreateHeld`] identifies a row unambiguously across every recipe type
/// one machine can process.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Debug)]
pub struct LiveCreateRecipe {
    pub id: u32,
    pub base_ticks: u32,
    pub inputs: Vec<(LiveCreateIngredient, u32)>,
    pub outputs: Vec<(u32, u32)>,
}

/// `true` when `recipe_type` and `block_id` share a namespace and the recipe
/// type's stem names the block (`create:pressing` -> `press`,
/// `zzzmod:compacting` -> `compact`).
#[cfg(feature = "mod-suite")]
pub fn live_machine_convention_matches(recipe_type: &str, block_id: &str) -> bool {
    let (Some((recipe_ns, recipe_path)), Some((block_ns, block_path))) =
        (recipe_type.split_once(':'), block_id.split_once(':'))
    else {
        return false;
    };
    if recipe_ns != block_ns {
        return false;
    }
    let stem = recipe_path.strip_suffix("ing").unwrap_or(recipe_path);
    stem.len() >= 3 && (block_path.contains(stem) || stem.contains(block_path))
}

/// The item id one recipe output operand names, plus its amount.
#[cfg(feature = "mod-suite")]
pub fn live_recipe_operand_item(
    operand: &mod_adapter_core::data_loader::JsonValue,
) -> Option<(String, u32)> {
    use mod_adapter_core::data_loader::JsonValue;
    let count = live_recipe_operand_count(operand);
    match operand {
        JsonValue::String(name) => Some((name.clone(), count)),
        JsonValue::Object(fields) => {
            for key in ["item", "id", "result", "output", "name"] {
                if let Some(JsonValue::String(name)) = fields.get(key) {
                    return Some((name.clone(), count));
                }
            }
            for key in ["items", "results", "outputs", "value"] {
                if let Some(nested) = fields.get(key) {
                    if let Some(found) = live_recipe_operand_item(nested) {
                        return Some(found);
                    }
                }
            }
            None
        }
        JsonValue::Array(items) => items.iter().find_map(live_recipe_operand_item),
        _ => None,
    }
}

/// The `count`/`amount` one recipe operand declares, defaulting to one item.
#[cfg(feature = "mod-suite")]
pub fn live_recipe_operand_count(operand: &mod_adapter_core::data_loader::JsonValue) -> u32 {
    if let Some(fields) = operand.as_object() {
        for key in ["count", "amount"] {
            if let Some(count) = fields
                .get(key)
                .and_then(|value| value.as_u64())
                .filter(|&count| count > 0)
            {
                return u32::try_from(count).unwrap_or(u32::MAX);
            }
        }
    }
    1
}

/// Memoizer key for one machine: the recipe types it processes, hashed so two
/// machines with the same binding set share a memo space and two with different
/// bindings never cross-hit.
#[cfg(feature = "mod-suite")]
pub fn live_machine_kind_key(recipe_types: &[String]) -> u32 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for recipe_type in recipe_types {
        for byte in recipe_type.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash ^= u64::from(b':');
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (hash ^ (hash >> 32)) as u32
}

/// Items resting in a held-slot terminal. `progress` accrues rpm·ticks while a
/// powered machine two blocks above has a recipe type bound to it that matches
/// `items`; `active` pins the accruing row's catalog id so a changed match
/// restarts cleanly.
#[cfg(feature = "mod-suite")]
#[derive(Default)]
pub struct LiveCreateHeld {
    pub items: Vec<i64>,
    pub progress: f64,
    pub active: Option<u32>,
}

/// The item-transport contract one tracked block carries through the live
/// `SleepingTransport` layer. Moving ducts (belts, chutes, funnels) shift items
/// between cells; held-slot terminals (depot, basin) own the slots the rest of
/// the runtime (`held`, machine processing) understands.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveDuctKind {
    Belt,
    Chute,
    Funnel,
    BeltFunnel,
    Depot,
    Basin,
}

#[cfg(feature = "mod-suite")]
impl LiveDuctKind {
    /// `SleepingTransport` machine capacity for this duct — input and
    /// output FIFOs each hold at most this many item ids. A held terminal
    /// mirrors its slot count.
    pub fn capacity(self) -> u32 {
        match self {
            Self::Belt => 1,
            Self::Chute => 4,
            Self::Funnel | Self::BeltFunnel | Self::Depot => 1,
            Self::Basin => 9,
        }
    }

    pub fn uses_held_slots(self) -> bool {
        matches!(self, Self::Depot | Self::Basin)
    }

    /// Capacity of the `held` slot overlay — only a terminal owns one.
    pub fn held_capacity(self) -> usize {
        match self {
            Self::Basin => 9,
            _ => 1,
        }
    }
}

/// The item-transport role one block carries, derived from the facts the one
/// authoritative modded table transports for it rather than from its id.
///
/// DEBT (AGENTS.md exception): the terminal's exact slot count belongs to its
/// block entity (`ContainerFacts.slot_count`), which the bytecode extractor
/// reports as `None` today, so [`LiveDuctKind::held_capacity`] keeps the
/// transport contract's slot count. The missing piece is a `container_slots`
/// column in `assets/block_behaviour_facts_*.json`'s block-entity rows.
#[cfg(feature = "mod-suite")]
pub fn live_duct_kind_for_def(
    def: &create_adapter::blockstates::BlockDef<create_adapter::blockstates::CreateBlockRole>,
) -> Option<LiveDuctKind> {
    use create_adapter::blockstates::CreateBlockRole as Role;
    let property = |name: &str| def.properties.iter().find(|prop| prop.name == name);
    match def.role {
        Role::Belt => Some(LiveDuctKind::Belt),
        Role::Transport => {
            if property("extracting").is_some() {
                return Some(LiveDuctKind::Funnel);
            }
            let belt_side_state_machine = property("shape").is_some_and(|shape| {
                shape
                    .values
                    .iter()
                    .any(|value| value.starts_with("pulling") || value.starts_with("pushing"))
            });
            if belt_side_state_machine {
                return Some(LiveDuctKind::BeltFunnel);
            }
            if property("facing").is_some() {
                return Some(LiveDuctKind::Chute);
            }
            Some(LiveDuctKind::Depot)
        }
        Role::Processor => property("facing")
            .filter(|facing| facing.values.iter().any(|value| value == "down"))
            .map(|_| LiveDuctKind::Basin),
        _ => None,
    }
}

#[cfg(all(test, feature = "mod-suite"))]
mod tests {
    use super::*;

    #[test]
    fn machine_convention_and_kind_key_behave_deterministically() {
        assert!(live_machine_convention_matches("create:pressing", "create:mechanical_press"));
        assert!(!live_machine_convention_matches("create:pressing", "other:mechanical_press"));
        let a = vec!["create:pressing".to_string()];
        let b = vec!["create:mixing".to_string()];
        assert_eq!(live_machine_kind_key(&a), live_machine_kind_key(&a));
        assert_ne!(live_machine_kind_key(&a), live_machine_kind_key(&b));
    }

    #[test]
    fn duct_kind_capacities_match_transport_contract() {
        assert_eq!(LiveDuctKind::Belt.capacity(), 1);
        assert_eq!(LiveDuctKind::Chute.capacity(), 4);
        assert_eq!(LiveDuctKind::Basin.held_capacity(), 9);
        assert!(LiveDuctKind::Depot.uses_held_slots());
        assert!(!LiveDuctKind::Belt.uses_held_slots());
    }
}
