// SPDX-License-Identifier: LGPL-3.0-or-later
//! The data-driven multi-subsystem host-call allowlist: mod-owned entity/level/item class rules
//! resolved by owner, name, and descriptor rather than by hand-written arms.

use super::*;

// ---------------------------------------------------------------------------
// Multi-subsystem host-call allowlist (data-driven)
// ---------------------------------------------------------------------------

/// Class families the multi-subsystem calls resolve against. Factual
/// Mojang 1.21.1 internal names plus the clean symbolic `megu/api`
/// surface — never a mod-specific name.
pub(super) const MOD_ENTITY_CLASSES: &[&str] = &[
    "net/minecraft/world/entity/Entity",
    "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/player/Player",
    "net/minecraft/server/level/ServerPlayer",
    "megu/api/Entity",
];

pub(super) const MOD_ITEM_STACK_CLASSES: &[&str] = &[
    "net/minecraft/world/item/ItemStack",
    "megu/api/ItemStack",
];

pub(super) const MOD_BLOCK_POS_CLASSES: &[&str] = &["net/minecraft/core/BlockPos", "megu/api/BlockPos"];

pub(super) const MOD_BLOCK_STATE_CLASSES: &[&str] = &[
    "net/minecraft/world/level/block/state/BlockState",
    "megu/api/BlockState",
];

pub(super) const MOD_LEVEL_CLASSES: &[&str] = &[
    "net/minecraft/world/level/Level",
    "net/minecraft/world/level/LevelAccessor",
    "net/minecraft/server/level/ServerLevel",
    "megu/api/Level",
];

pub(super) const MOD_RANDOM_CLASSES: &[&str] = &[
    "net/minecraft/util/RandomSource",
    "java/util/Random",
    "megu/api/Random",
];

pub(super) const MOD_CONTAINER_CLASSES: &[&str] = &[
    "net/minecraft/world/Container",
    "net/minecraft/world/SimpleContainer",
    "megu/api/Inventory",
];

pub(super) const MOD_ENERGY_CLASSES: &[&str] = &[
    "net/neoforged/neoforge/energy/IEnergyStorage",
    "megu/api/EnergyStorage",
];

pub(super) const MOD_FLUID_CLASSES: &[&str] = &[
    "net/neoforged/neoforge/fluids/FluidStack",
    "megu/api/FluidTank",
];

/// One allowlist row: any `class` in `classes` × any `name` in `names` ×
/// any `descriptor` in `descriptors` resolves to `kind`.
pub(super) struct ModHostRule {
    pub(super) kind: ModHostCall,
    pub(super) classes: &'static [&'static str],
    pub(super) names: &'static [&'static str],
    pub(super) descriptors: &'static [&'static str],
}

/// The multi-subsystem allowlist. Every descriptor is verified against
/// the row's [`ModHostCall::signature`] by `tests::mod_host_rules_match_signatures`.
pub(super) const MOD_HOST_ALLOWLIST: &[ModHostRule] = &[
    ModHostRule {
        kind: ModHostCall::EntityGetPosX,
        classes: MOD_ENTITY_CLASSES,
        names: &["getX"],
        descriptors: &["()D"],
    },
    ModHostRule {
        kind: ModHostCall::EntityGetPosY,
        classes: MOD_ENTITY_CLASSES,
        names: &["getY"],
        descriptors: &["()D"],
    },
    ModHostRule {
        kind: ModHostCall::EntityGetPosZ,
        classes: MOD_ENTITY_CLASSES,
        names: &["getZ"],
        descriptors: &["()D"],
    },
    ModHostRule {
        kind: ModHostCall::EntityGetDeltaMovementY,
        classes: MOD_ENTITY_CLASSES,
        names: &["getDeltaMovementY"],
        descriptors: &["()D"],
    },
    ModHostRule {
        kind: ModHostCall::EntitySetDeltaMovement,
        classes: MOD_ENTITY_CLASSES,
        names: &["setDeltaMovement"],
        descriptors: &["(DDD)V"],
    },
    ModHostRule {
        kind: ModHostCall::EntityIsOnGround,
        classes: MOD_ENTITY_CLASSES,
        names: &["isOnGround"],
        descriptors: &["()Z"],
    },
    ModHostRule {
        kind: ModHostCall::EntityIsInWater,
        classes: MOD_ENTITY_CLASSES,
        names: &["isInWater"],
        descriptors: &["()Z"],
    },
    ModHostRule {
        kind: ModHostCall::EntityHurt,
        classes: MOD_ENTITY_CLASSES,
        names: &["hurt", "damage"],
        descriptors: &["(F)Z"],
    },
    ModHostRule {
        kind: ModHostCall::EntityHeal,
        classes: MOD_ENTITY_CLASSES,
        names: &["heal"],
        descriptors: &["(F)V"],
    },
    ModHostRule {
        kind: ModHostCall::EntityHasEffect,
        classes: MOD_ENTITY_CLASSES,
        names: &["hasEffect"],
        descriptors: &["(Ljava/lang/String;)Z"],
    },
    ModHostRule {
        kind: ModHostCall::EntityAddEffect,
        classes: MOD_ENTITY_CLASSES,
        names: &["addEffect"],
        descriptors: &["(Ljava/lang/String;II)V"],
    },
    ModHostRule {
        kind: ModHostCall::EntityGetTypeId,
        classes: MOD_ENTITY_CLASSES,
        names: &["getTypeId"],
        descriptors: &["()Ljava/lang/String;"],
    },
    ModHostRule {
        kind: ModHostCall::ItemStackGetId,
        classes: MOD_ITEM_STACK_CLASSES,
        names: &["getItemId"],
        descriptors: &["()Ljava/lang/String;"],
    },
    ModHostRule {
        kind: ModHostCall::ItemStackGetCount,
        classes: MOD_ITEM_STACK_CLASSES,
        names: &["getCount"],
        descriptors: &["()I"],
    },
    ModHostRule {
        kind: ModHostCall::ItemStackShrink,
        classes: MOD_ITEM_STACK_CLASSES,
        names: &["shrink"],
        descriptors: &["(I)V"],
    },
    ModHostRule {
        kind: ModHostCall::ItemStackGrow,
        classes: MOD_ITEM_STACK_CLASSES,
        names: &["grow"],
        descriptors: &["(I)V"],
    },
    ModHostRule {
        kind: ModHostCall::ItemStackIsEmpty,
        classes: MOD_ITEM_STACK_CLASSES,
        names: &["isEmpty"],
        descriptors: &["()Z"],
    },
    ModHostRule {
        kind: ModHostCall::ItemStackGetDamage,
        classes: MOD_ITEM_STACK_CLASSES,
        names: &["getDamageValue"],
        descriptors: &["()I"],
    },
    ModHostRule {
        kind: ModHostCall::ItemStackSetDamage,
        classes: MOD_ITEM_STACK_CLASSES,
        names: &["setDamageValue"],
        descriptors: &["(I)V"],
    },
    ModHostRule {
        kind: ModHostCall::ItemStackIsTag,
        classes: MOD_ITEM_STACK_CLASSES,
        names: &["is"],
        descriptors: &["(Ljava/lang/String;)Z"],
    },
    ModHostRule {
        kind: ModHostCall::BlockPosGetX,
        classes: MOD_BLOCK_POS_CLASSES,
        names: &["getX"],
        descriptors: &["()I"],
    },
    ModHostRule {
        kind: ModHostCall::BlockPosGetY,
        classes: MOD_BLOCK_POS_CLASSES,
        names: &["getY"],
        descriptors: &["()I"],
    },
    ModHostRule {
        kind: ModHostCall::BlockPosGetZ,
        classes: MOD_BLOCK_POS_CLASSES,
        names: &["getZ"],
        descriptors: &["()I"],
    },
    ModHostRule {
        kind: ModHostCall::BlockPosAbove,
        classes: MOD_BLOCK_POS_CLASSES,
        names: &["above"],
        descriptors: &["()Lnet/minecraft/core/BlockPos;"],
    },
    ModHostRule {
        kind: ModHostCall::BlockPosBelow,
        classes: MOD_BLOCK_POS_CLASSES,
        names: &["below"],
        descriptors: &["()Lnet/minecraft/core/BlockPos;"],
    },
    ModHostRule {
        kind: ModHostCall::BlockStateGetBlockId,
        classes: MOD_BLOCK_STATE_CLASSES,
        names: &["getBlockId"],
        descriptors: &["()Ljava/lang/String;"],
    },
    ModHostRule {
        kind: ModHostCall::BlockStateIsTag,
        classes: MOD_BLOCK_STATE_CLASSES,
        names: &["is"],
        descriptors: &["(Ljava/lang/String;)Z"],
    },
    ModHostRule {
        kind: ModHostCall::BlockStateGetIntProperty,
        classes: MOD_BLOCK_STATE_CLASSES,
        names: &["getIntValue", "getIntProperty"],
        descriptors: &["(Ljava/lang/String;)I"],
    },
    ModHostRule {
        kind: ModHostCall::LevelGetGameTime,
        classes: MOD_LEVEL_CLASSES,
        names: &["getGameTime"],
        descriptors: &["()J"],
    },
    ModHostRule {
        kind: ModHostCall::LevelIsClientSide,
        classes: MOD_LEVEL_CLASSES,
        names: &["isClientSide"],
        descriptors: &["()Z"],
    },
    ModHostRule {
        kind: ModHostCall::LevelIsRaining,
        classes: MOD_LEVEL_CLASSES,
        names: &["isRaining"],
        descriptors: &["()Z"],
    },
    ModHostRule {
        kind: ModHostCall::LevelGetDimensionId,
        classes: MOD_LEVEL_CLASSES,
        names: &["getDimensionId"],
        descriptors: &["()Ljava/lang/String;"],
    },
    ModHostRule {
        kind: ModHostCall::LevelPlaySound,
        classes: MOD_LEVEL_CLASSES,
        names: &["playSound"],
        descriptors: &["(Ljava/lang/String;DDDFF)V"],
    },
    ModHostRule {
        kind: ModHostCall::LevelGetRandom,
        classes: MOD_LEVEL_CLASSES,
        names: &["getRandom"],
        descriptors: &["()Lnet/minecraft/util/RandomSource;"],
    },
    ModHostRule {
        kind: ModHostCall::RandomNextInt,
        classes: MOD_RANDOM_CLASSES,
        names: &["nextInt"],
        descriptors: &["(I)I"],
    },
    ModHostRule {
        kind: ModHostCall::RandomNextFloat,
        classes: MOD_RANDOM_CLASSES,
        names: &["nextFloat"],
        descriptors: &["()F"],
    },
    ModHostRule {
        kind: ModHostCall::RandomNextDouble,
        classes: MOD_RANDOM_CLASSES,
        names: &["nextDouble"],
        descriptors: &["()D"],
    },
    ModHostRule {
        kind: ModHostCall::ContainerGetSlotCount,
        classes: MOD_CONTAINER_CLASSES,
        names: &["getContainerSize", "getSlotCount"],
        descriptors: &["()I"],
    },
    ModHostRule {
        kind: ModHostCall::ContainerGetItemCount,
        classes: MOD_CONTAINER_CLASSES,
        names: &["getItemCount", "countItem"],
        descriptors: &["(I)I"],
    },
    ModHostRule {
        kind: ModHostCall::EnergyGetStored,
        classes: MOD_ENERGY_CLASSES,
        names: &["getEnergyStored"],
        descriptors: &["()J"],
    },
    ModHostRule {
        kind: ModHostCall::EnergyExtract,
        classes: MOD_ENERGY_CLASSES,
        names: &["extractEnergy"],
        descriptors: &["(JI)J"],
    },
    ModHostRule {
        kind: ModHostCall::EnergyInsert,
        classes: MOD_ENERGY_CLASSES,
        names: &["receiveEnergy", "insertEnergy"],
        descriptors: &["(JI)J"],
    },
    ModHostRule {
        kind: ModHostCall::FluidGetAmount,
        classes: MOD_FLUID_CLASSES,
        names: &["getAmount"],
        descriptors: &["()J"],
    },
    ModHostRule {
        kind: ModHostCall::MathAbsFloat,
        classes: MATH_CLASSES,
        names: &["abs"],
        descriptors: &["(F)F"],
    },
    ModHostRule {
        kind: ModHostCall::MathAbsInt,
        classes: MATH_CLASSES,
        names: &["abs"],
        descriptors: &["(I)I"],
    },
    ModHostRule {
        kind: ModHostCall::MathFloorDouble,
        classes: MATH_CLASSES,
        names: &["floor"],
        descriptors: &["(D)D"],
    },
    ModHostRule {
        kind: ModHostCall::MathCeilDouble,
        classes: MATH_CLASSES,
        names: &["ceil"],
        descriptors: &["(D)D"],
    },
    ModHostRule {
        kind: ModHostCall::MathSqrtDouble,
        classes: MATH_CLASSES,
        names: &["sqrt"],
        descriptors: &["(D)D"],
    },
    ModHostRule {
        kind: ModHostCall::MathSinDouble,
        classes: MATH_CLASSES,
        names: &["sin"],
        descriptors: &["(D)D"],
    },
    ModHostRule {
        kind: ModHostCall::MathCosDouble,
        classes: MATH_CLASSES,
        names: &["cos"],
        descriptors: &["(D)D"],
    },
    ModHostRule {
        kind: ModHostCall::MathClampInt,
        classes: CLAMP_CLASSES,
        names: &["clamp"],
        descriptors: &["(III)I"],
    },
    ModHostRule {
        kind: ModHostCall::MathClampDouble,
        classes: CLAMP_CLASSES,
        names: &["clamp"],
        descriptors: &["(DDD)D"],
    },
];

/// Classify one multi-subsystem `(class, name, descriptor)` target.
pub(super) enum ModHostResolution {
    Kind(ModHostCall),
    SignatureMismatch,
    Forbidden,
    Unknown,
}

pub(super) fn resolve_mod_host_call(class: &str, name: &str, descriptor: &str) -> ModHostResolution {
    if is_forbidden_class(class) {
        return ModHostResolution::Forbidden;
    }
    let mut name_matched = false;
    for row in MOD_HOST_ALLOWLIST {
        if !row.classes.contains(&class) || !row.names.contains(&name) {
            continue;
        }
        name_matched = true;
        if row.descriptors.contains(&descriptor) {
            return ModHostResolution::Kind(row.kind);
        }
    }
    if name_matched {
        ModHostResolution::SignatureMismatch
    } else {
        ModHostResolution::Unknown
    }
}

// ---------------------------------------------------------------------------
