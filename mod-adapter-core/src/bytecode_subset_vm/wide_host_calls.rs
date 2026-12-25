// SPDX-License-Identifier: LGPL-3.0-or-later
//! Widened multi-subsystem host calls: the `ModHostCall` vocabulary the category-2 profile may
//! dispatch, and its stack signatures.

use super::*;

// Widened multi-subsystem host calls
// ---------------------------------------------------------------------------

/// Signature of one [`ModHostCall`] in [`WideType`] terms — the
/// category-1/2 counterpart of [`HostSig`].
pub struct WideSig {
    /// `Some(WideType::Ref)` for instance (virtual/interface) calls.
    pub receiver: Option<WideType>,
    /// Declared parameters, left-to-right push order.
    pub params: &'static [WideType],
    /// `Some` when the call pushes a result.
    pub result: Option<WideType>,
}

impl WideSig {
    /// Operand-stack slots popped (receiver + parameters).
    pub fn slot_pops(&self) -> usize {
        self.params
            .iter()
            .map(|t| t.slot_width())
            .sum::<usize>()
            + self.receiver.map_or(0, |t| t.slot_width())
    }

    /// Stack elements popped (receiver + parameters).
    pub fn elem_pops(&self) -> usize {
        self.params.len() + usize::from(self.receiver.is_some())
    }

    /// Operand-stack slots pushed by the result.
    pub fn slot_result(&self) -> usize {
        self.result.map_or(0, |t| t.slot_width())
    }

    /// Every type this call consumes, receiver first.
    pub fn popped_types(&self) -> Vec<WideType> {
        let mut types = Vec::with_capacity(self.elem_pops());
        if let Some(receiver) = self.receiver {
            types.push(receiver);
        }
        types.extend_from_slice(self.params);
        types
    }
}

/// Multi-subsystem host calls the widened subset can make. Every variant
/// keeps Megu on the *declarative* side of a mod's logic: it observes or
/// mutates a bounded scalar projection of vanilla state, never an object
/// graph, an iterator, or a stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModHostCall {
    /// `entity.getX()D`.
    EntityGetPosX,
    /// `entity.getY()D`.
    EntityGetPosY,
    /// `entity.getZ()D`.
    EntityGetPosZ,
    /// `entity.getDeltaMovementY()D` — the vertical component of the
    /// motion vector as a scalar.
    EntityGetDeltaMovementY,
    /// `entity.setDeltaMovement(DDD)V` — scalar motion assignment.
    EntitySetDeltaMovement,
    /// `entity.isOnGround()Z`.
    EntityIsOnGround,
    /// `entity.isInWater()Z`.
    EntityIsInWater,
    /// `entity.hurt(F)Z` — damage applied without a `DamageSource`
    /// object; the host supplies the generic source.
    EntityHurt,
    /// `entity.heal(F)V`.
    EntityHeal,
    /// `entity.hasEffect(Ljava/lang/String;)Z` — effect id lookup.
    EntityHasEffect,
    /// `entity.addEffect(Ljava/lang/String;II)V` — id, duration, amplifier.
    EntityAddEffect,
    /// `entity.getTypeId()Ljava/lang/String;` — registry id of the type.
    EntityGetTypeId,
    /// `stack.getItemId()Ljava/lang/String;`.
    ItemStackGetId,
    /// `stack.getCount()I`.
    ItemStackGetCount,
    /// `stack.shrink(I)V`.
    ItemStackShrink,
    /// `stack.grow(I)V`.
    ItemStackGrow,
    /// `stack.isEmpty()Z`.
    ItemStackIsEmpty,
    /// `stack.getDamageValue()I`.
    ItemStackGetDamage,
    /// `stack.setDamageValue(I)V`.
    ItemStackSetDamage,
    /// `stack.is(Ljava/lang/String;)Z` — tag or id membership.
    ItemStackIsTag,
    /// `pos.getX()I`.
    BlockPosGetX,
    /// `pos.getY()I`.
    BlockPosGetY,
    /// `pos.getZ()I`.
    BlockPosGetZ,
    /// `pos.above()Lnet/minecraft/core/BlockPos;`.
    BlockPosAbove,
    /// `pos.below()Lnet/minecraft/core/BlockPos;`.
    BlockPosBelow,
    /// `state.getBlockId()Ljava/lang/String;`.
    BlockStateGetBlockId,
    /// `state.is(Ljava/lang/String;)Z`.
    BlockStateIsTag,
    /// `state.getIntValue(Ljava/lang/String;)I`.
    BlockStateGetIntProperty,
    /// `level.getGameTime()J`.
    LevelGetGameTime,
    /// `level.isClientSide()Z`.
    LevelIsClientSide,
    /// `level.isRaining()Z`.
    LevelIsRaining,
    /// `level.getDimensionId()Ljava/lang/String;`.
    LevelGetDimensionId,
    /// `level.playSound(Ljava/lang/String;DDDFF)V`.
    LevelPlaySound,
    /// `level.getRandom()Lnet/minecraft/util/RandomSource;`.
    LevelGetRandom,
    /// `random.nextInt(I)I`.
    RandomNextInt,
    /// `random.nextFloat()F`.
    RandomNextFloat,
    /// `random.nextDouble()D`.
    RandomNextDouble,
    /// `container.getContainerSize()I`.
    ContainerGetSlotCount,
    /// `container.getItem(I)I` — slot index to item count.
    ContainerGetItemCount,
    /// `energy.getEnergyStored()J`.
    EnergyGetStored,
    /// `energy.extractEnergy(JI)J` — amount, simulated.
    EnergyExtract,
    /// `energy.receiveEnergy(JI)J` — amount, simulated.
    EnergyInsert,
    /// `fluid.getAmount()J`.
    FluidGetAmount,
    /// `Math.abs(F)F` — NaN-preserving.
    MathAbsFloat,
    /// `Math.abs(I)I`.
    MathAbsInt,
    /// `Mth.floor(D)D`.
    MathFloorDouble,
    /// `Mth.ceil(D)D`.
    MathCeilDouble,
    /// `Math.sqrt(D)D`.
    MathSqrtDouble,
    /// `Math.sin(D)D`.
    MathSinDouble,
    /// `Math.cos(D)D`.
    MathCosDouble,
    /// `Mth.clamp(III)I`.
    MathClampInt,
    /// `Mth.clamp(DDD)D`.
    MathClampDouble,
}

impl ModHostCall {
    /// The VM-level signature used for stack-effect verification and for
    /// run-time argument/result kind checking.
    pub fn signature(self) -> WideSig {
        match self {
            Self::EntityGetPosX | Self::EntityGetPosY | Self::EntityGetPosZ => WideSig {
                receiver: Some(RT2),
                params: &[],
                result: Some(DT),
            },
            Self::EntityGetDeltaMovementY => WideSig {
                receiver: Some(RT2),
                params: &[],
                result: Some(DT),
            },
            Self::EntitySetDeltaMovement => WideSig {
                receiver: Some(RT2),
                params: &[DT, DT, DT],
                result: None,
            },
            Self::EntityIsOnGround | Self::EntityIsInWater => WideSig {
                receiver: Some(RT2),
                params: &[],
                result: Some(IT2),
            },
            Self::EntityHurt => WideSig {
                receiver: Some(RT2),
                params: &[WideType::Float],
                result: Some(IT2),
            },
            Self::EntityHeal => WideSig {
                receiver: Some(RT2),
                params: &[WideType::Float],
                result: None,
            },
            Self::EntityHasEffect => WideSig {
                receiver: Some(RT2),
                params: &[ST2],
                result: Some(IT2),
            },
            Self::EntityAddEffect => WideSig {
                receiver: Some(RT2),
                params: &[ST2, IT2, IT2],
                result: None,
            },
            Self::EntityGetTypeId => WideSig {
                receiver: Some(RT2),
                params: &[],
                result: Some(ST2),
            },
            Self::ItemStackGetId | Self::BlockStateGetBlockId | Self::LevelGetDimensionId => {
                WideSig {
                    receiver: Some(RT2),
                    params: &[],
                    result: Some(ST2),
                }
            }
            Self::ItemStackGetCount
            | Self::ItemStackGetDamage
            | Self::BlockPosGetX
            | Self::BlockPosGetY
            | Self::BlockPosGetZ
            | Self::ContainerGetSlotCount => WideSig {
                receiver: Some(RT2),
                params: &[],
                result: Some(IT2),
            },
            Self::BlockStateGetIntProperty => WideSig {
                receiver: Some(RT2),
                params: &[ST2],
                result: Some(IT2),
            },
            Self::ItemStackShrink | Self::ItemStackGrow | Self::ItemStackSetDamage => WideSig {
                receiver: Some(RT2),
                params: &[IT2],
                result: None,
            },
            Self::ItemStackIsEmpty | Self::LevelIsClientSide | Self::LevelIsRaining => WideSig {
                receiver: Some(RT2),
                params: &[],
                result: Some(IT2),
            },
            Self::ItemStackIsTag | Self::BlockStateIsTag => WideSig {
                receiver: Some(RT2),
                params: &[ST2],
                result: Some(IT2),
            },
            Self::BlockPosAbove | Self::BlockPosBelow => WideSig {
                receiver: Some(RT2),
                params: &[],
                result: Some(RT2),
            },
            Self::LevelGetRandom => WideSig {
                receiver: Some(RT2),
                params: &[],
                result: Some(RT2),
            },
            Self::LevelGetGameTime
            | Self::EnergyGetStored
            | Self::FluidGetAmount => WideSig {
                receiver: Some(RT2),
                params: &[],
                result: Some(LT),
            },
            Self::EnergyExtract | Self::EnergyInsert => WideSig {
                receiver: Some(RT2),
                params: &[LT, IT2],
                result: Some(LT),
            },
            Self::LevelPlaySound => WideSig {
                receiver: Some(RT2),
                params: &[ST2, DT, DT, DT, WideType::Float, WideType::Float],
                result: None,
            },
            Self::ContainerGetItemCount => WideSig {
                receiver: Some(RT2),
                params: &[IT2],
                result: Some(IT2),
            },
            Self::RandomNextInt => WideSig {
                receiver: Some(RT2),
                params: &[IT2],
                result: Some(IT2),
            },
            Self::MathClampInt => WideSig {
                receiver: None,
                params: &[IT2, IT2, IT2],
                result: Some(IT2),
            },
            Self::RandomNextFloat => WideSig {
                receiver: Some(RT2),
                params: &[],
                result: Some(WideType::Float),
            },
            Self::RandomNextDouble => WideSig {
                receiver: Some(RT2),
                params: &[],
                result: Some(DT),
            },
            Self::MathAbsFloat => WideSig {
                receiver: None,
                params: &[WideType::Float],
                result: Some(WideType::Float),
            },
            Self::MathAbsInt => WideSig {
                receiver: None,
                params: &[IT2],
                result: Some(IT2),
            },
            Self::MathFloorDouble
            | Self::MathCeilDouble
            | Self::MathSqrtDouble
            | Self::MathSinDouble
            | Self::MathCosDouble => WideSig {
                receiver: None,
                params: &[DT],
                result: Some(DT),
            },
            Self::MathClampDouble => WideSig {
                receiver: None,
                params: &[DT, DT, DT],
                result: Some(DT),
            },
        }
    }
}

// ---------------------------------------------------------------------------
// JVM descriptor parsing (JVMS §4.3)
// ---------------------------------------------------------------------------
