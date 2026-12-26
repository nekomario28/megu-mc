// SPDX-License-Identifier: LGPL-3.0-or-later
#![forbid(unsafe_code)]
//! `megu_core::attributes` — the canonical Vanilla 1.21.1 attribute registry
//! metadata and modifier evaluation shared by the server (`src/`) and the
//! client (`client-app/`, `client-gpu/`).
//!
//! Every row in [`ATTRIBUTE_SPECS`] mirrors the `Attributes` static
//! initializer (`net.minecraft.world.entity.ai.attributes.Attributes`,
//! `buw.<clinit>`, 1.21.1): the registry declaration order is the protocol
//! attribute id, and each `RangedAttribute` carries the exact
//! `(default, min, max)` triple. Attribute definitions are code-registered in
//! Vanilla rather than packed as datapack JSON, so the pinned jar registry is
//! the authoritative source.
//!
//! [`calculate_value`] reproduces
//! `AttributeInstance.calculateValue` (`bus.calculateValue`) together with
//! `RangedAttribute.sanitizeValue` (`buy.sanitizeValue`):
//!
//! 1. start from the base value and add every `add_value` modifier;
//! 2. add `post_add_base * amount` for every `add_multiplied_base` modifier;
//! 3. multiply by `1.0 + amount` for every `add_multiplied_total` modifier;
//! 4. `NaN` becomes the minimum, otherwise clamp to `[min, max]`.
//!
//! The three passes are kept separate, in modifier order, so floating-point
//! rounding follows the Vanilla map iteration rather than collapsing the
//! operations into a mathematically equivalent but differently rounded fold.

/// One Vanilla `AttributeModifier.Operation` (`buu$Operation`).
///
/// The discriminants are the protocol ids `AttributeModifier.STREAM_CODEC`
/// maps through `ByIdMap.continuous(Operation::id, ...)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum AttributeModifierOp {
    /// `ADD_VALUE` (`id = 0`): added to the base before multiplication.
    AddValue = 0,
    /// `ADD_MULTIPLIED_BASE` (`id = 1`): multiplied by the post-`ADD_VALUE`
    /// base and summed into the intermediate value.
    AddMultipliedBase = 1,
    /// `ADD_MULTIPLIED_TOTAL` (`id = 2`): `total *= 1.0 + amount`.
    AddMultipliedTotal = 2,
}

impl AttributeModifierOp {
    /// The protocol operation id (`0`, `1`, `2`).
    #[must_use]
    pub const fn id(self) -> u8 {
        self as u8
    }

    /// Decode an operation id from the wire. Unknown ids answer `None`
    /// instead of silently falling back to `AddValue`.
    #[must_use]
    pub const fn from_id(id: u8) -> Option<Self> {
        match id {
            0 => Some(Self::AddValue),
            1 => Some(Self::AddMultipliedBase),
            2 => Some(Self::AddMultipliedTotal),
            _ => None,
        }
    }
}

/// One evaluated attribute modifier: an amount and its Vanilla operation.
///
/// The modifier's identity (`ResourceLocation`) only matters when a container
/// adds, replaces or removes it; [`calculate_value`] consumes the amount and
/// operation alone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AttributeModifier {
    /// Modifier amount as stored on the attribute instance.
    pub amount: f64,
    /// Which of the three Vanilla folds this modifier joins.
    pub operation: AttributeModifierOp,
}

impl AttributeModifier {
    /// Construct a modifier for [`calculate_value`].
    #[must_use]
    pub const fn new(amount: f64, operation: AttributeModifierOp) -> Self {
        Self { amount, operation }
    }
}

/// One code-registered Vanilla attribute (`RangedAttribute`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AttributeSpec {
    /// Canonical namespaced registry id (`minecraft:generic.max_health`).
    pub id: &'static str,
    /// Protocol 767 dense registry id (`BuiltInRegistries.ATTRIBUTE` order).
    pub protocol_id: u32,
    /// `RangedAttribute` default value.
    pub default_value: f64,
    /// Inclusive lower clamp bound.
    pub min_value: f64,
    /// Inclusive upper clamp bound.
    pub max_value: f64,
}

impl AttributeSpec {
    /// `RangedAttribute.sanitizeValue`: `NaN` answers the minimum (not the
    /// default), and every other value is clamped to `[min, max]` using
    /// `Mth.clamp` semantics, so infinities collapse to the nearest bound.
    #[must_use]
    pub fn sanitize_value(&self, value: f64) -> f64 {
        if value.is_nan() {
            return self.min_value;
        }
        if value < self.min_value {
            self.min_value
        } else if value > self.max_value {
            self.max_value
        } else {
            value
        }
    }
}

/// The 31 Vanilla 1.21.1 attributes in `Attributes` registration order.
///
/// Each row is `Attributes.register(name, new RangedAttribute(desc, default,
/// min, max)...)` (`buw.<clinit>`). The index is the protocol attribute id.
pub static ATTRIBUTE_SPECS: [AttributeSpec; 31] = [
    AttributeSpec {
        id: "minecraft:generic.armor",
        protocol_id: 0,
        default_value: 0.0,
        min_value: 0.0,
        max_value: 30.0,
    },
    AttributeSpec {
        id: "minecraft:generic.armor_toughness",
        protocol_id: 1,
        default_value: 0.0,
        min_value: 0.0,
        max_value: 20.0,
    },
    AttributeSpec {
        id: "minecraft:generic.attack_damage",
        protocol_id: 2,
        default_value: 2.0,
        min_value: 0.0,
        max_value: 2048.0,
    },
    AttributeSpec {
        id: "minecraft:generic.attack_knockback",
        protocol_id: 3,
        default_value: 0.0,
        min_value: 0.0,
        max_value: 5.0,
    },
    AttributeSpec {
        id: "minecraft:generic.attack_speed",
        protocol_id: 4,
        default_value: 4.0,
        min_value: 0.0,
        max_value: 1024.0,
    },
    AttributeSpec {
        id: "minecraft:player.block_break_speed",
        protocol_id: 5,
        default_value: 1.0,
        min_value: 0.0,
        max_value: 1024.0,
    },
    AttributeSpec {
        id: "minecraft:player.block_interaction_range",
        protocol_id: 6,
        default_value: 4.5,
        min_value: 0.0,
        max_value: 64.0,
    },
    AttributeSpec {
        id: "minecraft:generic.burning_time",
        protocol_id: 7,
        default_value: 1.0,
        min_value: 0.0,
        max_value: 1024.0,
    },
    AttributeSpec {
        id: "minecraft:generic.explosion_knockback_resistance",
        protocol_id: 8,
        default_value: 0.0,
        min_value: 0.0,
        max_value: 1.0,
    },
    AttributeSpec {
        id: "minecraft:player.entity_interaction_range",
        protocol_id: 9,
        default_value: 3.0,
        min_value: 0.0,
        max_value: 64.0,
    },
    AttributeSpec {
        id: "minecraft:generic.fall_damage_multiplier",
        protocol_id: 10,
        default_value: 1.0,
        min_value: 0.0,
        max_value: 100.0,
    },
    AttributeSpec {
        id: "minecraft:generic.flying_speed",
        protocol_id: 11,
        default_value: 0.4,
        min_value: 0.0,
        max_value: 1024.0,
    },
    AttributeSpec {
        id: "minecraft:generic.follow_range",
        protocol_id: 12,
        default_value: 32.0,
        min_value: 0.0,
        max_value: 2048.0,
    },
    AttributeSpec {
        id: "minecraft:generic.gravity",
        protocol_id: 13,
        default_value: 0.08,
        min_value: -1.0,
        max_value: 1.0,
    },
    AttributeSpec {
        id: "minecraft:generic.jump_strength",
        protocol_id: 14,
        // `0.42f` widened to the double `0.41999998688697815`.
        default_value: 0.419_999_986_886_978_15,
        min_value: 0.0,
        max_value: 32.0,
    },
    AttributeSpec {
        id: "minecraft:generic.knockback_resistance",
        protocol_id: 15,
        default_value: 0.0,
        min_value: 0.0,
        max_value: 1.0,
    },
    AttributeSpec {
        id: "minecraft:generic.luck",
        protocol_id: 16,
        default_value: 0.0,
        min_value: -1024.0,
        max_value: 1024.0,
    },
    AttributeSpec {
        id: "minecraft:generic.max_absorption",
        protocol_id: 17,
        default_value: 0.0,
        min_value: 0.0,
        max_value: 2048.0,
    },
    AttributeSpec {
        id: "minecraft:generic.max_health",
        protocol_id: 18,
        default_value: 20.0,
        min_value: 1.0,
        max_value: 1024.0,
    },
    AttributeSpec {
        id: "minecraft:player.mining_efficiency",
        protocol_id: 19,
        default_value: 0.0,
        min_value: 0.0,
        max_value: 1024.0,
    },
    AttributeSpec {
        id: "minecraft:generic.movement_efficiency",
        protocol_id: 20,
        default_value: 0.0,
        min_value: 0.0,
        max_value: 1.0,
    },
    AttributeSpec {
        id: "minecraft:generic.movement_speed",
        protocol_id: 21,
        default_value: 0.7,
        min_value: 0.0,
        max_value: 1024.0,
    },
    AttributeSpec {
        id: "minecraft:generic.oxygen_bonus",
        protocol_id: 22,
        default_value: 0.0,
        min_value: 0.0,
        max_value: 1024.0,
    },
    AttributeSpec {
        id: "minecraft:generic.safe_fall_distance",
        protocol_id: 23,
        default_value: 3.0,
        min_value: -1024.0,
        max_value: 1024.0,
    },
    AttributeSpec {
        id: "minecraft:generic.scale",
        protocol_id: 24,
        default_value: 1.0,
        min_value: 0.0625,
        max_value: 16.0,
    },
    AttributeSpec {
        id: "minecraft:player.sneaking_speed",
        protocol_id: 25,
        default_value: 0.3,
        min_value: 0.0,
        max_value: 1.0,
    },
    AttributeSpec {
        id: "minecraft:zombie.spawn_reinforcements",
        protocol_id: 26,
        default_value: 0.0,
        min_value: 0.0,
        max_value: 1.0,
    },
    AttributeSpec {
        id: "minecraft:generic.step_height",
        protocol_id: 27,
        default_value: 0.6,
        min_value: 0.0,
        max_value: 10.0,
    },
    AttributeSpec {
        id: "minecraft:player.submerged_mining_speed",
        protocol_id: 28,
        default_value: 0.2,
        min_value: 0.0,
        max_value: 20.0,
    },
    AttributeSpec {
        id: "minecraft:player.sweeping_damage_ratio",
        protocol_id: 29,
        default_value: 0.0,
        min_value: 0.0,
        max_value: 1.0,
    },
    AttributeSpec {
        id: "minecraft:generic.water_movement_efficiency",
        protocol_id: 30,
        default_value: 0.0,
        min_value: 0.0,
        max_value: 1.0,
    },
];

/// Look up an attribute by its namespaced or bare Vanilla id.
///
/// Both `"minecraft:generic.max_health"` and `"generic.max_health"` resolve to
/// the same row, matching the server's interned ids and the client's wire
/// lookups.
#[must_use]
pub fn attribute_spec_by_id(id: &str) -> Option<&'static AttributeSpec> {
    let key = id.strip_prefix("minecraft:").unwrap_or(id);
    ATTRIBUTE_SPECS
        .iter()
        .find(|spec| spec.id.strip_prefix("minecraft:").unwrap_or(spec.id) == key)
}

/// Look up an attribute by its protocol 767 registry id.
#[must_use]
pub fn attribute_spec_by_protocol_id(protocol_id: u32) -> Option<&'static AttributeSpec> {
    ATTRIBUTE_SPECS
        .iter()
        .find(|spec| spec.protocol_id == protocol_id)
}

/// The `RangedAttribute` default value for a namespaced or bare attribute id.
#[must_use]
pub fn attribute_default(id: &str) -> Option<f64> {
    attribute_spec_by_id(id).map(|spec| spec.default_value)
}

/// `ServerPlayer.CREATIVE_BLOCK_INTERACTION_RANGE_MODIFIER` amount:
/// `+0.5` on `player.block_interaction_range` (`4.5 → 5.0`).
pub const CREATIVE_BLOCK_INTERACTION_BONUS: f64 = 0.5;

/// `ServerPlayer.CREATIVE_ENTITY_INTERACTION_RANGE_MODIFIER` amount:
/// `+2.0` on `player.entity_interaction_range` (`3.0 → 5.0`).
pub const CREATIVE_ENTITY_INTERACTION_BONUS: f64 = 2.0;

const BLOCK_INTERACTION_RANGE_PROTOCOL_ID: u32 = 6;
const ENTITY_INTERACTION_RANGE_PROTOCOL_ID: u32 = 9;

/// `ServerPlayer.updatePlayerAttributes` for block reach: Creative mode applies
/// the transient `minecraft:creative_mode_block_range` `add_value` `+0.5`
/// modifier before `AttributeInstance.calculateValue` sanitizes the result.
///
/// `attr_value` is the attribute instance value without that transient
/// modifier (normally [`attribute_default`] `4.5` or a synced/modified value);
/// the returned effective reach is re-clamped by the attribute's
/// `[0.0, 64.0]` range.
#[must_use]
pub fn effective_block_interaction_range(attr_value: f64, is_creative: bool) -> f64 {
    let raw = if is_creative {
        attr_value + CREATIVE_BLOCK_INTERACTION_BONUS
    } else {
        attr_value
    };
    attribute_spec_by_protocol_id(BLOCK_INTERACTION_RANGE_PROTOCOL_ID)
        .map_or(raw, |spec| spec.sanitize_value(raw))
}

/// `ServerPlayer.updatePlayerAttributes` for entity reach: Creative mode
/// applies the transient `minecraft:creative_mode_entity_range` `add_value`
/// `+2.0` modifier before `AttributeInstance.calculateValue` sanitizes the
/// result.
///
/// `attr_value` is the attribute instance value without that transient
/// modifier (normally [`attribute_default`] `3.0` or a synced/modified value);
/// the returned effective reach is re-clamped by the attribute's
/// `[0.0, 64.0]` range.
#[must_use]
pub fn effective_entity_interaction_range(attr_value: f64, is_creative: bool) -> f64 {
    let raw = if is_creative {
        attr_value + CREATIVE_ENTITY_INTERACTION_BONUS
    } else {
        attr_value
    };
    attribute_spec_by_protocol_id(ENTITY_INTERACTION_RANGE_PROTOCOL_ID)
        .map_or(raw, |spec| spec.sanitize_value(raw))
}

/// `AttributeInstance.calculateValue` before `RangedAttribute.sanitizeValue`.
///
/// The three operation buckets are evaluated in Vanilla order: all
/// `ADD_VALUE` modifiers in slice order, then all `ADD_MULTIPLIED_BASE`
/// modifiers against the post-`ADD_VALUE` value, then each
/// `ADD_MULTIPLIED_TOTAL` multiplier in order.
///
/// Non-finite modifier amounts are ignored before folding so untrusted wire
/// data cannot poison the result; callers that need the final clamped, always
/// finite attribute value use [`calculate_value`].
#[must_use]
pub fn calculate_value_unclamped(base: f64, modifiers: &[AttributeModifier]) -> f64 {
    let mut value = base;
    for modifier in modifiers {
        if modifier.operation == AttributeModifierOp::AddValue && modifier.amount.is_finite() {
            value += modifier.amount;
        }
    }
    let add_value_base = value;
    for modifier in modifiers {
        if modifier.operation == AttributeModifierOp::AddMultipliedBase
            && modifier.amount.is_finite()
        {
            value += add_value_base * modifier.amount;
        }
    }
    for modifier in modifiers {
        if modifier.operation == AttributeModifierOp::AddMultipliedTotal
            && modifier.amount.is_finite()
        {
            value *= 1.0 + modifier.amount;
        }
    }
    value
}

/// Canonical `AttributeInstance.calculateValue` for one attribute row:
/// [`calculate_value_unclamped`] followed by [`AttributeSpec::sanitize_value`].
///
/// Because every Vanilla range is finite, a `NaN` base or an overflowing fold
/// resolves to a finite bound (`min` for `NaN`, the nearest bound for
/// infinities) rather than propagating a non-finite value.
#[must_use]
pub fn calculate_value(
    base: f64,
    modifiers: &[AttributeModifier],
    spec: &AttributeSpec,
) -> f64 {
    spec.sanitize_value(calculate_value_unclamped(base, modifiers))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn modifier_operation_ids_roundtrip() {
        assert_eq!(AttributeModifierOp::AddValue.id(), 0);
        assert_eq!(AttributeModifierOp::AddMultipliedBase.id(), 1);
        assert_eq!(AttributeModifierOp::AddMultipliedTotal.id(), 2);
        for op in [
            AttributeModifierOp::AddValue,
            AttributeModifierOp::AddMultipliedBase,
            AttributeModifierOp::AddMultipliedTotal,
        ] {
            assert_eq!(AttributeModifierOp::from_id(op.id()), Some(op));
        }
        assert_eq!(AttributeModifierOp::from_id(3), None);
        assert_eq!(AttributeModifierOp::from_id(u8::MAX), None);
    }

    #[test]
    fn calculate_value_follows_vanilla_operation_order() {
        let spec = attribute_spec_by_id("generic.max_health").expect("max health spec");
        let modifiers = [
            AttributeModifier::new(2.0, AttributeModifierOp::AddValue),
            AttributeModifier::new(0.5, AttributeModifierOp::AddMultipliedBase),
            AttributeModifier::new(0.5, AttributeModifierOp::AddMultipliedTotal),
        ];
        // add_value: 30 + 2 = 32
        // add_multiplied_base: 32 + 32 * 0.5 = 48
        // add_multiplied_total: 48 * (1 + 0.5) = 72
        assert_eq!(calculate_value(30.0, &modifiers, spec), 72.0);
    }

    #[test]
    fn calculate_value_groups_operations_regardless_of_input_order() {
        let spec = attribute_spec_by_id("generic.max_health").expect("max health spec");
        let reordered = [
            AttributeModifier::new(0.5, AttributeModifierOp::AddMultipliedTotal),
            AttributeModifier::new(0.5, AttributeModifierOp::AddMultipliedBase),
            AttributeModifier::new(2.0, AttributeModifierOp::AddValue),
        ];
        assert_eq!(calculate_value(30.0, &reordered, spec), 72.0);
    }

    #[test]
    fn multiple_multiplications_follow_the_bytecode_loops() {
        let spec = attribute_spec_by_id("generic.max_health").expect("max health spec");
        // Two add_multiplied_base modifiers both scale the post-add_value base
        // (15), never the growing intermediate value: 15 + 7.5 + 7.5 = 30.
        let mult_base = [
            AttributeModifier::new(5.0, AttributeModifierOp::AddValue),
            AttributeModifier::new(0.5, AttributeModifierOp::AddMultipliedBase),
            AttributeModifier::new(0.5, AttributeModifierOp::AddMultipliedBase),
        ];
        assert_eq!(calculate_value(10.0, &mult_base, spec), 30.0);
        // Two add_multiplied_total modifiers multiply successively:
        // 10 * 1.5 * 1.5 = 22.5.
        let mult_total = [
            AttributeModifier::new(0.5, AttributeModifierOp::AddMultipliedTotal),
            AttributeModifier::new(0.5, AttributeModifierOp::AddMultipliedTotal),
        ];
        assert_eq!(calculate_value(10.0, &mult_total, spec), 22.5);
    }

    #[test]
    fn calculate_value_clamps_and_guards_non_finite_values() {
        let max_health = attribute_spec_by_id("generic.max_health").expect("max health spec");
        let none: &[AttributeModifier] = &[];
        assert_eq!(calculate_value(5000.0, none, max_health), 1024.0);
        assert_eq!(calculate_value(-10.0, none, max_health), 1.0);
        assert_eq!(calculate_value(f64::NAN, none, max_health), 1.0);
        assert_eq!(calculate_value(f64::INFINITY, none, max_health), 1024.0);
        assert_eq!(calculate_value(f64::NEG_INFINITY, none, max_health), 1.0);
        // Finite modifier sums that overflow still land on the upper bound.
        assert_eq!(
            calculate_value(
                1.0e308,
                &[AttributeModifier::new(1.0e308, AttributeModifierOp::AddValue)],
                max_health
            ),
            1024.0
        );
        // Non-finite modifier amounts are ignored by the finite guard.
        let poisoned = [
            AttributeModifier::new(f64::NAN, AttributeModifierOp::AddValue),
            AttributeModifier::new(f64::INFINITY, AttributeModifierOp::AddMultipliedBase),
            AttributeModifier::new(f64::NEG_INFINITY, AttributeModifierOp::AddMultipliedTotal),
        ];
        assert_eq!(calculate_value(20.0, &poisoned, max_health), 20.0);
        assert_eq!(
            calculate_value_unclamped(20.0, &poisoned),
            20.0
        );

        let scale = attribute_spec_by_id("generic.scale").expect("scale spec");
        assert_eq!(calculate_value(0.01, none, scale), 0.0625);
        assert_eq!(calculate_value(100.0, none, scale), 16.0);
        let luck = attribute_spec_by_id("generic.luck").expect("luck spec");
        assert_eq!(calculate_value(-5000.0, none, luck), -1024.0);
        assert_eq!(calculate_value(5000.0, none, luck), 1024.0);
    }

    #[test]
    fn sanitize_value_matches_ranged_attribute() {
        let gravity = attribute_spec_by_id("generic.gravity").expect("gravity spec");
        assert_eq!(gravity.sanitize_value(f64::NAN), -1.0);
        assert_eq!(gravity.sanitize_value(f64::NEG_INFINITY), -1.0);
        assert_eq!(gravity.sanitize_value(f64::INFINITY), 1.0);
        assert_eq!(gravity.sanitize_value(-5.0), -1.0);
        assert_eq!(gravity.sanitize_value(5.0), 1.0);
        assert_eq!(gravity.sanitize_value(0.08), 0.08);
    }

    #[test]
    fn protocol_ids_form_a_bijection_with_the_registry_order() {
        assert_eq!(ATTRIBUTE_SPECS.len(), 31);
        let mut ids = HashSet::new();
        let mut protocol_ids = HashSet::new();
        for (index, spec) in ATTRIBUTE_SPECS.iter().enumerate() {
            assert_eq!(
                spec.protocol_id as usize, index,
                "{} protocol id must equal its registry index",
                spec.id
            );
            assert!(ids.insert(spec.id), "duplicate id {}", spec.id);
            assert!(
                protocol_ids.insert(spec.protocol_id),
                "duplicate protocol id {}",
                spec.protocol_id
            );
            assert_eq!(attribute_spec_by_protocol_id(spec.protocol_id), Some(spec));
            assert_eq!(attribute_spec_by_id(spec.id), Some(spec));
            let bare = spec
                .id
                .strip_prefix("minecraft:")
                .expect("namespaced registry id");
            assert_eq!(attribute_spec_by_id(bare), Some(spec));
            assert_eq!(attribute_default(spec.id), Some(spec.default_value));
            assert_eq!(attribute_default(bare), Some(spec.default_value));
            assert!(
                spec.min_value <= spec.max_value,
                "{} min <= max",
                spec.id
            );
            assert!(
                spec.min_value <= spec.default_value && spec.default_value <= spec.max_value,
                "{} default lies within [min, max]",
                spec.id
            );
            assert!(spec.default_value.is_finite());
            assert!(spec.min_value.is_finite() && spec.max_value.is_finite());
        }
        assert_eq!(attribute_spec_by_protocol_id(31), None);
        assert_eq!(attribute_spec_by_protocol_id(u32::MAX), None);
        assert_eq!(attribute_spec_by_id("not-an-attribute"), None);
        assert_eq!(attribute_spec_by_id("minecraft:"), None);

        let armor = attribute_spec_by_protocol_id(0).expect("armor");
        assert_eq!(armor.id, "minecraft:generic.armor");
        let attack_damage = attribute_spec_by_protocol_id(2).expect("attack damage");
        assert_eq!(attack_damage.id, "minecraft:generic.attack_damage");
        assert_eq!(attack_damage.default_value, 2.0);
        let attack_speed = attribute_spec_by_protocol_id(4).expect("attack speed");
        assert_eq!(attack_speed.default_value, 4.0);
        assert_eq!(
            attribute_spec_by_protocol_id(6).expect("block reach").default_value,
            4.5
        );
        assert_eq!(
            attribute_spec_by_protocol_id(9).expect("entity reach").default_value,
            3.0
        );
        assert_eq!(
            attribute_spec_by_protocol_id(18)
                .expect("max health")
                .default_value,
            20.0
        );
        assert_eq!(
            attribute_spec_by_protocol_id(29)
                .expect("sweeping damage ratio")
                .id,
            "minecraft:player.sweeping_damage_ratio"
        );
        assert_eq!(
            attribute_spec_by_protocol_id(30)
                .expect("water movement efficiency")
                .id,
            "minecraft:generic.water_movement_efficiency"
        );
        // `0.42f` widened to double exactly.
        assert_eq!(attribute_default("generic.jump_strength"), Some(0.419_999_986_886_978_15));
        assert_eq!(attribute_default("generic.gravity"), Some(0.08));
        assert_eq!(attribute_default("generic.step_height"), Some(0.6));
        assert_eq!(attribute_default("generic.movement_speed"), Some(0.7));
    }

    #[test]
    fn creative_interaction_reach_matches_server_player_modifiers() {
        // Survival uses the attribute value as-is.
        assert_eq!(effective_block_interaction_range(4.5, false), 4.5);
        assert_eq!(effective_entity_interaction_range(3.0, false), 3.0);
        // Creative adds +0.5 block and +2.0 entity reach, both landing on 5.0.
        assert_eq!(effective_block_interaction_range(4.5, true), 5.0);
        assert_eq!(effective_entity_interaction_range(3.0, true), 5.0);
        // Modified attributes keep the additive bonus on top.
        assert_eq!(effective_block_interaction_range(10.0, false), 10.0);
        assert_eq!(effective_block_interaction_range(10.0, true), 10.5);
        assert_eq!(effective_entity_interaction_range(10.0, false), 10.0);
        assert_eq!(effective_entity_interaction_range(10.0, true), 12.0);
        // `RangedAttribute` upper bound 64.0 still applies after the modifier.
        assert_eq!(effective_block_interaction_range(63.8, true), 64.0);
        assert_eq!(effective_entity_interaction_range(63.0, true), 64.0);
        // `RangedAttribute.sanitizeValue` guards non-finite inputs.
        assert_eq!(effective_block_interaction_range(f64::NAN, false), 0.0);
        assert_eq!(effective_entity_interaction_range(f64::INFINITY, false), 64.0);
    }
}
