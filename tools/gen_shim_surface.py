#!/usr/bin/env python3
"""Data-driven Vanilla 1.21.1 + NeoForge 21.1.172 + Fabric shim surface extractor.

Extracts exact JVM class hierarchy (`super`, `interfaces`), public/protected
methods, fields, enum constants, record components, and 4-tier fail-closed
backing status (`backed_core`, `generated_pure`, `generated_delegating`,
`signature_only_unbacked`) from local Vanilla/NeoForge JARs and mappings.

Clean-room / repository boundary:
- Generated Mojang-derived overlays MUST stay in gitignored build trees
  (default: `compat/neoforge-events/.build/generated/shim-surface.json` and
  `compat/fabric-probe/.build/generated/shim-surface.json`).
- `--mode core-enrich` updates only the clean-room checked-in core surfaces
  using hand-written `compat/neoforge-events/java/` and pinned NeoForge/Bus/FML
  dependency JARs (never Mojang-derived inputs).
"""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
import re
import struct
import sys
import zipfile
from dataclasses import dataclass, field
from pathlib import Path
from typing import Dict, Iterable, List, Optional, Sequence, Set, Tuple

ROOT = Path(__file__).resolve().parents[1]
NEOFORGE_DIR = ROOT / "compat" / "neoforge-events"
FABRIC_DIR = ROOT / "compat" / "fabric-probe"
DEFAULT_NEOFORGE_CORE = NEOFORGE_DIR / "shim-surface.json"
DEFAULT_FABRIC_CORE = FABRIC_DIR / "shim-surface.json"
DEFAULT_FULL_OUT = NEOFORGE_DIR / ".build" / "generated" / "shim-surface.json"
DEFAULT_FABRIC_OUT = FABRIC_DIR / ".build" / "generated" / "shim-surface.json"

ACC_PUBLIC = 0x0001
ACC_PRIVATE = 0x0002
ACC_PROTECTED = 0x0004
ACC_STATIC = 0x0008
ACC_FINAL = 0x0010
ACC_INTERFACE = 0x0200
ACC_ABSTRACT = 0x0400
ACC_SYNTHETIC = 0x1000
ACC_ANNOTATION = 0x2000
ACC_ENUM = 0x4000

BACKING_RANK = {
    "signature_only_unbacked": 0,
    "generated_pure": 1,
    "generated_delegating": 2,
    "backed_core": 3,
}

# Declarative pure immutable value / geometry / NBT / chat / registry-key classes
# that require no mutable world state and can be deterministically generated or
# served purely in-memory.
GENERATED_PURE_CLASSES: Set[str] = {
    # Geometry / positions / hit results
    "net/minecraft/core/Vec3i",
    "net/minecraft/world/phys/Vec3",
    "net/minecraft/world/phys/Vec2",
    "net/minecraft/world/phys/AABB",
    "net/minecraft/world/level/ChunkPos",
    "net/minecraft/core/SectionPos",
    "net/minecraft/core/GlobalPos",
    "net/minecraft/core/BlockPos$MutableBlockPos",
    "net/minecraft/world/phys/HitResult",
    "net/minecraft/world/phys/HitResult$Type",
    "net/minecraft/world/phys/BlockHitResult",
    "net/minecraft/world/phys/EntityHitResult",
    "net/minecraft/util/Mth",
    "net/minecraft/util/Tuple",
    "net/minecraft/util/Unit",
    "net/minecraft/util/TriState",
    # NBT Tag hierarchy (pure value trees)
    "net/minecraft/nbt/Tag",
    "net/minecraft/nbt/TagTypes",
    "net/minecraft/nbt/TagType",
    "net/minecraft/nbt/EndTag",
    "net/minecraft/nbt/NumericTag",
    "net/minecraft/nbt/ByteTag",
    "net/minecraft/nbt/ShortTag",
    "net/minecraft/nbt/IntTag",
    "net/minecraft/nbt/LongTag",
    "net/minecraft/nbt/FloatTag",
    "net/minecraft/nbt/DoubleTag",
    "net/minecraft/nbt/StringTag",
    "net/minecraft/nbt/CollectionTag",
    "net/minecraft/nbt/ByteArrayTag",
    "net/minecraft/nbt/IntArrayTag",
    "net/minecraft/nbt/LongArrayTag",
    "net/minecraft/nbt/CompoundTag",
    "net/minecraft/nbt/ListTag",
    # Chat / text components
    "net/minecraft/network/chat/Component",
    "net/minecraft/network/chat/MutableComponent",
    "net/minecraft/network/chat/FormattedText",
    "net/minecraft/network/chat/Style",
    "net/minecraft/network/chat/TextColor",
    "net/minecraft/network/chat/ClickEvent",
    "net/minecraft/network/chat/HoverEvent",
    "net/minecraft/network/chat/CommonComponents",
    # Registry keys / tags / identifiers / constant holders
    "net/minecraft/resources/ResourceLocation",
    "net/minecraft/resources/ResourceKey",
    "net/minecraft/core/registries/Registries",
    "net/minecraft/tags/TagKey",
    "net/minecraft/tags/BlockTags",
    "net/minecraft/tags/ItemTags",
    "net/minecraft/tags/EntityTypeTags",
    "net/minecraft/tags/BiomeTags",
    "net/minecraft/tags/FluidTags",
    "net/minecraft/tags/DamageTypeTags",
    "net/minecraft/tags/EnchantmentTags",
    "net/minecraft/tags/GameEventTags",
    "net/minecraft/tags/StructureTags",
    "net/minecraft/tags/BannerPatternTags",
    "net/minecraft/tags/CatVariantTags",
    "net/minecraft/tags/PaintingVariantTags",
    "net/minecraft/tags/PoiTypeTags",
    "net/minecraft/tags/InstrumentTags",
    "net/minecraft/tags/FlatLevelGeneratorPresetTags",
    "net/minecraft/tags/WorldPresetTags",
    "net/minecraft/sounds/SoundEvent",
    "net/minecraft/sounds/SoundEvents",
    "net/minecraft/world/damagesource/DamageTypes",
    "net/minecraft/world/damagesource/DamageType",
    "net/minecraft/world/effect/MobEffects",
    "net/minecraft/world/effect/MobEffect",
    "net/minecraft/world/effect/MobEffectInstance",
    "net/minecraft/world/item/enchantment/Enchantments",
    "net/minecraft/world/item/enchantment/Enchantment",
    "net/minecraft/world/level/dimension/DimensionType",
    "net/minecraft/world/level/dimension/BuiltinDimensionTypes",
    "net/minecraft/world/level/biome/Biomes",
    "net/minecraft/core/component/DataComponents",
    "net/minecraft/core/component/DataComponentType",
    "net/minecraft/core/component/DataComponentMap",
    "net/minecraft/core/component/DataComponentPatch",
    "net/minecraft/world/InteractionResultHolder",
    "net/minecraft/world/ItemInteractionResult",
    "net/minecraft/util/RandomSource",
    "net/minecraft/util/valueproviders/IntProvider",
    "net/minecraft/util/valueproviders/ConstantInt",
    "net/minecraft/util/valueproviders/UniformInt",
    # NeoForge pure tags / common constants / utilities
    "net/neoforged/neoforge/common/Tags",
    "net/neoforged/neoforge/common/Tags$Blocks",
    "net/neoforged/neoforge/common/Tags$Items",
    "net/neoforged/neoforge/common/Tags$EntityTypes",
    "net/neoforged/neoforge/common/Tags$Fluids",
    "net/neoforged/neoforge/common/Tags$Biomes",
    "net/neoforged/neoforge/common/Tags$DamageTypes",
    "net/neoforged/neoforge/common/Tags$Enchantments",
    "net/neoforged/neoforge/common/ItemAbilities",
    "net/neoforged/neoforge/common/ItemAbility",
    "net/neoforged/neoforge/common/util/TriState",
    "net/neoforged/neoforge/fluids/FluidStack",
    # Pure geometry / shapes / bounding / collections / sound / food / attributes / data holders
    "net/minecraft/world/level/levelgen/structure/BoundingBox",
    "net/minecraft/world/phys/shapes/VoxelShape",
    "net/minecraft/world/phys/shapes/Shapes",
    "net/minecraft/world/phys/shapes/BooleanOp",
    "net/minecraft/world/phys/shapes/CollisionContext",
    "net/minecraft/core/NonNullList",
    "net/minecraft/world/level/block/SoundType",
    "net/minecraft/world/item/component/CustomData",
    "net/minecraft/world/food/FoodProperties",
    "net/minecraft/world/food/FoodProperties$Builder",
    "net/minecraft/world/food/Foods",
    "net/minecraft/world/item/Rarity",
    "net/minecraft/world/item/Tiers",
    "net/minecraft/world/item/Tier",
    "net/minecraft/world/item/ArmorMaterials",
    "net/minecraft/world/item/ArmorMaterial",
    "net/minecraft/world/item/CreativeModeTabs",
    "net/minecraft/world/item/CreativeModeTab",
    "net/minecraft/world/item/CreativeModeTab$Output",
    "net/minecraft/world/item/CreativeModeTab$Builder",
    "net/minecraft/world/entity/ai/attributes/Attributes",
    "net/minecraft/world/entity/ai/attributes/Attribute",
    "net/minecraft/world/entity/ai/attributes/AttributeModifier",
    "net/minecraft/world/entity/ai/attributes/AttributeSupplier",
    "net/minecraft/world/entity/ai/attributes/AttributeSupplier$Builder",
    "net/minecraft/world/entity/ai/attributes/AttributeInstance",
    "net/minecraft/world/entity/ai/attributes/AttributeMap",
    "net/minecraft/world/entity/player/Abilities",
    "net/minecraft/world/damagesource/DamageSource",
    "net/minecraft/world/damagesource/DamageSources",
    "net/minecraft/core/particles/ParticleTypes",
    "net/minecraft/core/particles/ParticleOptions",
    "net/minecraft/core/particles/SimpleParticleType",
    "net/minecraft/core/RegistryAccess",
    "net/minecraft/core/RegistryAccess$Frozen",
    "net/minecraft/network/syncher/SynchedEntityData",
    "net/minecraft/network/syncher/SynchedEntityData$Builder",
    "net/minecraft/network/syncher/EntityDataAccessor",
    "net/minecraft/network/syncher/EntityDataSerializer",
    "net/minecraft/network/syncher/EntityDataSerializers",
    "net/neoforged/neoforge/common/ModConfigSpec",
    "net/neoforged/neoforge/common/ModConfigSpec$Builder",
    "net/neoforged/neoforge/common/ModConfigSpec$ConfigValue",
    "net/neoforged/fml/ModList",
    "net/neoforged/fml/ModContainer",
    "net/neoforged/fml/loading/FMLEnvironment",
    "net/minecraft/world/entity/EntityType$Builder",
    "net/minecraft/world/level/block/entity/BlockEntityType$Builder",
}

# Packages and classes that MUST remain fail-closed `signature_only_unbacked`
# because they cross IO, networking, storage, thread-pool, or datagen boundaries.
FORBIDDEN_AUTO_BACKING_PREFIXES: Tuple[str, ...] = (
    "net/minecraft/network/protocol/",
    "net/minecraft/network/codec/",
    "net/minecraft/world/level/storage/",
    "net/minecraft/data/",
    "net/minecraft/gametest/",
    "net/minecraft/util/datafix/",
    "net/minecraft/server/network/",
)
FORBIDDEN_AUTO_BACKING_EXACT: Set[str] = {
    "net/minecraft/Util",
    "net/minecraft/network/FriendlyByteBuf",
    "net/minecraft/network/RegistryFriendlyByteBuf",
    "net/minecraft/network/Connection",
    "net/minecraft/nbt/NbtIo",
}

# Ordered `(ancestor_class, core_delegate_target)` rules for structural
# hierarchy-driven delegation (data-driven from the extracted JVMS class graph).
STRUCTURAL_DELEGATING_ANCESTORS: Tuple[Tuple[str, str], ...] = (
    ("net/minecraft/world/level/block/Block", "net/minecraft/world/level/block/Block"),
    ("net/minecraft/world/item/Item", "net/minecraft/world/item/Item"),
    ("net/minecraft/world/level/block/entity/BlockEntity", "net/minecraft/world/level/block/entity/BlockEntity"),
    ("net/minecraft/world/entity/player/Player", "net/minecraft/world/entity/player/Player"),
    ("net/minecraft/world/entity/LivingEntity", "net/minecraft/world/entity/LivingEntity"),
    ("net/minecraft/world/entity/Entity", "net/minecraft/world/entity/Entity"),
    ("net/minecraft/world/entity/ai/goal/Goal", "net/minecraft/world/entity/LivingEntity"),
    ("net/minecraft/world/level/block/state/StateHolder", "net/minecraft/world/level/block/state/BlockState"),
    ("net/minecraft/world/level/material/Fluid", "net/minecraft/world/level/block/state/BlockState"),
    ("net/minecraft/world/inventory/AbstractContainerMenu", "net/minecraft/world/Container"),
    ("net/minecraft/world/level/chunk/ChunkAccess", "net/minecraft/world/level/Level"),
)

# Declarative core-facade delegation mapping:
# Each entry maps a Vanilla / NeoForge API class or interface to the clean-room
# `backed_core` boundary it delegates to (`Level`, `Entity`, `LivingEntity`,
# `Player`, `Block`, `Item`, `BlockCapabilityBus`, `RegistryStore`, `MinecraftServer`).
GENERATED_DELEGATING_TARGETS: Dict[str, str] = {
    # Level / world reader facades -> Level
    "net/minecraft/server/level/ServerLevel": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/LevelReader": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/LevelAccessor": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/CommonLevelAccessor": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/ServerLevelAccessor": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/WorldGenLevel": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/BlockGetter": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/BlockAndTintGetter": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/CollisionGetter": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/EntityGetter": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/LevelWriter": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/LevelSimulatedReader": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/LevelSimulatedRW": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/SignalGetter": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/LevelTimeAccess": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/LevelHeightAccessor": "net/minecraft/world/level/Level",
    # Entity hierarchy facades -> Entity / LivingEntity / Player
    "net/minecraft/server/level/ServerPlayer": "net/minecraft/world/entity/player/Player",
    "net/minecraft/world/entity/Mob": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/PathfinderMob": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/AgeableMob": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/animal/Animal": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/monster/Monster": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/TamableAnimal": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/NeutralMob": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/OwnableEntity": "net/minecraft/world/entity/Entity",
    "net/minecraft/world/entity/TraceableEntity": "net/minecraft/world/entity/Entity",
    "net/minecraft/world/entity/item/ItemEntity": "net/minecraft/world/entity/Entity",
    "net/minecraft/world/entity/projectile/Projectile": "net/minecraft/world/entity/Entity",
    "net/minecraft/world/entity/projectile/AbstractArrow": "net/minecraft/world/entity/Entity",
    "net/minecraft/world/entity/EntityType": "net/minecraft/world/entity/Entity",
    "net/minecraft/world/entity/ai/goal/GoalSelector": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/ai/navigation/PathNavigation": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/ai/control/MoveControl": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/player/Inventory": "net/minecraft/world/Container",
    # Block / Item / BlockEntity / Properties facades -> Block / Item / BlockState
    "net/minecraft/world/level/block/state/BlockBehaviour": "net/minecraft/world/level/block/Block",
    "net/minecraft/world/level/block/state/BlockBehaviour$Properties": "net/minecraft/world/level/block/Block",
    "net/minecraft/world/level/block/state/BlockBehaviour$BlockStateBase": "net/minecraft/world/level/block/state/BlockState",
    "net/minecraft/world/level/block/state/StateHolder": "net/minecraft/world/level/block/state/BlockState",
    "net/minecraft/world/level/block/state/StateDefinition": "net/minecraft/world/level/block/state/BlockState",
    "net/minecraft/world/level/block/state/StateDefinition$Builder": "net/minecraft/world/level/block/state/BlockState",
    "net/minecraft/world/level/block/state/properties/Property": "net/minecraft/world/level/block/state/BlockState",
    "net/minecraft/world/level/block/state/properties/BooleanProperty": "net/minecraft/world/level/block/state/BlockState",
    "net/minecraft/world/level/block/state/properties/IntegerProperty": "net/minecraft/world/level/block/state/BlockState",
    "net/minecraft/world/level/block/state/properties/EnumProperty": "net/minecraft/world/level/block/state/BlockState",
    "net/minecraft/world/level/block/state/properties/DirectionProperty": "net/minecraft/world/level/block/state/BlockState",
    "net/minecraft/world/level/block/state/properties/BlockStateProperties": "net/minecraft/world/level/block/state/BlockState",
    "net/minecraft/world/level/block/Blocks": "net/minecraft/world/level/block/Block",
    "net/minecraft/world/level/block/EntityBlock": "net/minecraft/world/level/block/Block",
    "net/minecraft/world/level/block/entity/BlockEntity": "net/minecraft/world/level/block/entity/BlockEntity",
    "net/minecraft/world/level/block/entity/BlockEntityType": "net/minecraft/world/level/block/entity/BlockEntity",
    "net/minecraft/world/level/block/entity/BlockEntityTicker": "net/minecraft/world/level/block/entity/BlockEntity",
    "net/minecraft/world/item/Item$Properties": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/Items": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/BlockItem": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/TieredItem": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/DiggerItem": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/SwordItem": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/PickaxeItem": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/AxeItem": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/ShovelItem": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/HoeItem": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/ArmorItem": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/ItemLike": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/context/UseOnContext": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/context/BlockPlaceContext": "net/minecraft/world/item/Item",
    "net/minecraft/world/Container": "net/minecraft/world/Container",
    "net/minecraft/world/SimpleContainer": "net/minecraft/world/Container",
    "net/minecraft/world/WorldlyContainer": "net/minecraft/world/Container",
    "net/minecraft/world/Clearable": "net/minecraft/world/Container",
    "net/minecraft/world/Nameable": "net/minecraft/world/entity/Entity",
    "net/minecraft/world/MenuProvider": "net/minecraft/world/Container",
    "net/minecraft/world/SimpleMenuProvider": "net/minecraft/world/Container",
    # Capability facades -> BlockCapabilityBus
    "net/neoforged/neoforge/items/IItemHandler": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/items/IItemHandlerModifiable": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/items/ItemStackHandler": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/fluids/capability/IFluidHandler": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/fluids/capability/IFluidHandler$FluidAction": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/fluids/capability/IFluidHandlerItem": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/fluids/capability/templates/FluidTank": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/energy/IEnergyStorage": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/energy/EnergyStorage": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/capabilities/Capabilities": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/capabilities/Capabilities$ItemHandler": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/capabilities/Capabilities$FluidHandler": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/capabilities/Capabilities$EnergyStorage": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/capabilities/BlockCapability": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/capabilities/EntityCapability": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/capabilities/ItemCapability": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/capabilities/RegisterCapabilitiesEvent": "net/megu/neoforge/BlockCapabilityBus",
    # Registry & DeferredRegister facades -> Registry / BuiltInRegistries
    "net/minecraft/core/Registry": "net/minecraft/core/Registry",
    "net/minecraft/core/WritableRegistry": "net/minecraft/core/Registry",
    "net/minecraft/core/DefaultedRegistry": "net/minecraft/core/Registry",
    "net/minecraft/core/MappedRegistry": "net/minecraft/core/Registry",
    "net/minecraft/core/registries/BuiltInRegistries": "net/minecraft/core/Registry",
    "net/minecraft/core/Holder": "net/minecraft/core/Registry",
    "net/minecraft/core/Holder$Reference": "net/minecraft/core/Registry",
    "net/minecraft/core/Holder$Direct": "net/minecraft/core/Registry",
    "net/minecraft/core/HolderSet": "net/minecraft/core/Registry",
    "net/minecraft/core/HolderLookup": "net/minecraft/core/Registry",
    "net/minecraft/core/HolderLookup$Provider": "net/minecraft/core/Registry",
    "net/minecraft/core/HolderLookup$RegistryLookup": "net/minecraft/core/Registry",
    "net/neoforged/neoforge/registries/DeferredRegister": "net/minecraft/core/Registry",
    "net/neoforged/neoforge/registries/DeferredRegister$Blocks": "net/minecraft/core/Registry",
    "net/neoforged/neoforge/registries/DeferredRegister$Items": "net/minecraft/core/Registry",
    "net/neoforged/neoforge/registries/DeferredHolder": "net/minecraft/core/Registry",
    "net/neoforged/neoforge/registries/DeferredBlock": "net/minecraft/core/Registry",
    "net/neoforged/neoforge/registries/DeferredItem": "net/minecraft/core/Registry",
    "net/neoforged/neoforge/registries/RegisterEvent": "net/minecraft/core/Registry",
    # Server / Command facades -> MinecraftServer / CommandSourceStack
    "net/minecraft/server/MinecraftServer": "net/minecraft/server/MinecraftServer",
    "net/minecraft/server/dedicated/DedicatedServer": "net/minecraft/server/MinecraftServer",
    "net/minecraft/server/players/PlayerList": "net/minecraft/server/MinecraftServer",
    "net/minecraft/commands/CommandSourceStack": "net/minecraft/commands/CommandSourceStack",
    "net/minecraft/commands/CommandSource": "net/minecraft/commands/CommandSourceStack",
    "net/minecraft/commands/Commands": "net/minecraft/commands/CommandSourceStack",
    "net/minecraft/commands/Commands$CommandSelection": "net/minecraft/commands/CommandSourceStack",
    "net/minecraft/commands/CommandBuildContext": "net/minecraft/commands/CommandSourceStack",
    # DirectBatchBridge S3 batching boundary
    "net/megu/neoforge/DirectBatchBridge": "net/megu/neoforge/DirectBatchBridge",
}

PRIMITIVE_DESCS = {
    "boolean": "Z",
    "byte": "B",
    "char": "C",
    "short": "S",
    "int": "I",
    "long": "J",
    "float": "F",
    "double": "D",
    "void": "V",
}


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


@dataclass
class ExtractedClass:
    name: str
    super_class: Optional[str]
    interfaces: List[str]
    access_flags: int
    methods: List[str] = field(default_factory=list)
    fields: List[str] = field(default_factory=list)
    enum_constants: List[str] = field(default_factory=list)
    record_components: List[Tuple[str, str]] = field(default_factory=list)
    client_only: bool = False
    source_jar: str = ""


class ProguardMapper:
    """Remap obfuscated Vanilla 1.21.1 `.class` symbols to official Mojang names."""

    def __init__(self, path: Path) -> None:
        self.path = path
        self.obf_to_named: Dict[str, str] = {}
        self.named_to_obf: Dict[str, str] = {}
        self.methods: Dict[str, Dict[Tuple[str, str], str]] = {}
        self.fields: Dict[str, Dict[Tuple[str, str], str]] = {}
        self._load(path)

    def _load(self, path: Path) -> None:
        lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
        # Pass 1: class map (obf internal -> named internal).
        for line in lines:
            if not line or line.startswith("#") or line[0] == " " or " -> " not in line:
                continue
            named, obf = line.split(" -> ", 1)
            named_int = named.strip().replace(".", "/")
            obf_int = obf.strip().rstrip(":").replace(".", "/")
            self.obf_to_named[obf_int] = named_int
            self.named_to_obf[named_int] = obf_int
        if not self.obf_to_named:
            raise ValueError(f"ProGuard mapping file contains no class entries: {path}")

        # Pass 2: field & method maps keyed by (obf_class, obf_name, obf_desc).
        current_obf: Optional[str] = None
        for line in lines:
            if not line or line.startswith("#"):
                continue
            if line[0] != " ":
                if " -> " in line:
                    current_obf = line.split(" -> ", 1)[1].strip().rstrip(":").replace(".", "/")
                else:
                    current_obf = None
                continue
            if current_obf is None or "->" not in line:
                continue
            left, right = line.strip().rsplit("->", 1)
            left = left.strip()
            obf_member = right.strip()
            if "(" in left:
                head, tail = left.split("(", 1)
                ret_t, _, named_method = head.rpartition(" ")
                if not ret_t or not named_method:
                    continue
                params_raw = tail.rstrip(")")
                params = [p.strip() for p in params_raw.split(",") if p.strip()]
                obf_desc = "(" + "".join(self._type_to_obf_desc(p) for p in params) + ")" + self._type_to_obf_desc(ret_t)
                self.methods.setdefault(current_obf, {})[(obf_member, obf_desc)] = named_method
            else:
                decl_t, _, named_field = left.rpartition(" ")
                if not decl_t or not named_field:
                    continue
                obf_desc = self._type_to_obf_desc(decl_t)
                self.fields.setdefault(current_obf, {})[(obf_member, obf_desc)] = named_field

    def _type_to_obf_desc(self, java_type: str) -> str:
        t = re.sub(r"^\d+:\d+:", "", java_type.strip())
        dims = 0
        while t.endswith("[]"):
            dims += 1
            t = t[:-2]
        prefix = "[" * dims
        if t in PRIMITIVE_DESCS:
            return prefix + PRIMITIVE_DESCS[t]
        internal = t.replace(".", "/")
        obf = self.named_to_obf.get(internal, internal)
        return f"{prefix}L{obf};"

    def map_class(self, obf_internal: str) -> str:
        if obf_internal.startswith("["):
            return self.map_descriptor(obf_internal)
        return self.obf_to_named.get(obf_internal, obf_internal)

    def map_descriptor(self, desc: str) -> str:
        out: List[str] = []
        i = 0
        n = len(desc)
        while i < n:
            ch = desc[i]
            if ch == "L":
                end = desc.find(";", i + 1)
                if end == -1:
                    out.append(desc[i:])
                    break
                cls = desc[i + 1 : end]
                out.append("L")
                out.append(self.obf_to_named.get(cls, cls))
                out.append(";")
                i = end + 1
            else:
                out.append(ch)
                i += 1
        return "".join(out)

    def map_method(self, obf_owner: str, obf_name: str, obf_desc: str) -> Tuple[str, str]:
        if obf_name in ("<init>", "<clinit>"):
            return obf_name, self.map_descriptor(obf_desc)
        named = self.methods.get(obf_owner, {}).get((obf_name, obf_desc), obf_name)
        return named, self.map_descriptor(obf_desc)

    def map_field(self, obf_owner: str, obf_name: str, obf_desc: str) -> Tuple[str, str]:
        named = self.fields.get(obf_owner, {}).get((obf_name, obf_desc), obf_name)
        return named, self.map_descriptor(obf_desc)


def parse_class_bytes(
    data: bytes,
    mapper: Optional[ProguardMapper] = None,
    source_jar: str = "",
) -> Optional[ExtractedClass]:
    """Parse one JVMS §4 `.class` buffer with zero external dependencies."""
    if len(data) < 24 or struct.unpack_from(">I", data, 0)[0] != 0xCAFEBABE:
        return None
    pos = 8
    cp_count = struct.unpack_from(">H", data, pos)[0]
    pos += 2
    cp: List[Optional[Tuple[int, object]]] = [None] * cp_count
    i = 1
    while i < cp_count:
        tag = data[pos]
        pos += 1
        if tag == 1:  # Utf8
            length = struct.unpack_from(">H", data, pos)[0]
            pos += 2
            raw = data[pos : pos + length]
            pos += length
            cp[i] = (tag, raw.decode("utf-8", errors="replace"))
        elif tag in (3, 4):  # Integer / Float
            cp[i] = (tag, struct.unpack_from(">I", data, pos)[0])
            pos += 4
        elif tag in (5, 6):  # Long / Double
            cp[i] = (tag, struct.unpack_from(">Q", data, pos)[0])
            pos += 8
            i += 2
            continue
        elif tag in (7, 8, 16, 19, 20):  # Class, String, MethodType, Module, Package
            cp[i] = (tag, struct.unpack_from(">H", data, pos)[0])
            pos += 2
        elif tag in (9, 10, 11, 12, 17, 18):  # Refs, NameAndType, Dynamic, InvokeDynamic
            cp[i] = (tag, struct.unpack_from(">HH", data, pos))
            pos += 4
        elif tag == 15:  # MethodHandle
            cp[i] = (tag, (data[pos], struct.unpack_from(">H", data, pos + 1)[0]))
            pos += 3
        else:
            return None
        i += 1

    def cp_utf8(idx: int) -> str:
        if 0 < idx < cp_count and cp[idx] is not None and cp[idx][0] == 1:
            return str(cp[idx][1])
        return ""

    def cp_class(idx: int) -> str:
        if 0 < idx < cp_count and cp[idx] is not None and cp[idx][0] == 7:
            return cp_utf8(int(cp[idx][1]))
        return ""

    access_flags, this_idx, super_idx = struct.unpack_from(">HHH", data, pos)
    pos += 6
    obf_this = cp_class(this_idx)
    if not obf_this or (access_flags & ACC_SYNTHETIC):
        return None
    # Skip package-info and module-info
    if obf_this.endswith("/package-info") or obf_this == "module-info":
        return None

    obf_super = cp_class(super_idx) if super_idx else ""
    iface_count = struct.unpack_from(">H", data, pos)[0]
    pos += 2
    obf_ifaces = [cp_class(struct.unpack_from(">H", data, pos + 2 * k)[0]) for k in range(iface_count)]
    pos += 2 * iface_count

    mapped_this = mapper.map_class(obf_this) if mapper else obf_this
    mapped_super = (
        (mapper.map_class(obf_super) if mapper else obf_super) if obf_super else None
    )
    mapped_ifaces = sorted(
        {mapper.map_class(ifc) if mapper else ifc for ifc in obf_ifaces if ifc}
    )

    is_enum = bool(access_flags & ACC_ENUM)
    is_record = mapped_super == "java/lang/Record"

    # Fields
    field_count = struct.unpack_from(">H", data, pos)[0]
    pos += 2
    fields_out: List[str] = []
    enum_constants: List[str] = []
    for _ in range(field_count):
        f_flags, f_name_idx, f_desc_idx, f_attr_count = struct.unpack_from(">HHHH", data, pos)
        pos += 8
        for _a in range(f_attr_count):
            _, attr_len = struct.unpack_from(">HI", data, pos)
            pos += 6 + attr_len
        if f_flags & ACC_SYNTHETIC:
            continue
        f_name = cp_utf8(f_name_idx)
        f_desc = cp_utf8(f_desc_idx)
        if not f_name or not f_desc:
            continue
        if f_flags & (ACC_PUBLIC | ACC_PROTECTED):
            m_name, m_desc = (
                mapper.map_field(obf_this, f_name, f_desc) if mapper else (f_name, f_desc)
            )
            fields_out.append(f"{m_name}:{m_desc}")
            if is_enum and (f_flags & ACC_ENUM):
                enum_constants.append(m_name)

    # Methods
    method_count = struct.unpack_from(">H", data, pos)[0]
    pos += 2
    methods_out: List[str] = []
    for _ in range(method_count):
        m_flags, m_name_idx, m_desc_idx, m_attr_count = struct.unpack_from(">HHHH", data, pos)
        pos += 8
        for _a in range(m_attr_count):
            _, attr_len = struct.unpack_from(">HI", data, pos)
            pos += 6 + attr_len
        if m_flags & ACC_SYNTHETIC:
            continue
        m_name = cp_utf8(m_name_idx)
        m_desc = cp_utf8(m_desc_idx)
        if not m_name or not m_desc or m_name == "<clinit>":
            continue
        if m_flags & (ACC_PUBLIC | ACC_PROTECTED):
            mapped_name, mapped_desc = (
                mapper.map_method(obf_this, m_name, m_desc) if mapper else (m_name, m_desc)
            )
            methods_out.append(f"{mapped_name}{mapped_desc}")

    # Class attributes: inspect Record components and @OnlyIn(CLIENT)
    class_attr_count = struct.unpack_from(">H", data, pos)[0]
    pos += 2
    record_components: List[Tuple[str, str]] = []
    client_only = mapped_this.startswith("net/minecraft/client/") or "/client/" in mapped_this
    for _ in range(class_attr_count):
        if pos + 6 > len(data):
            break
        a_name_idx, a_len = struct.unpack_from(">HI", data, pos)
        pos += 6
        a_start = pos
        a_end = pos + a_len
        a_name = cp_utf8(a_name_idx)
        if a_name == "Record" and is_record and a_end <= len(data):
            rpos = a_start
            comp_count = struct.unpack_from(">H", data, rpos)[0]
            rpos += 2
            for _c in range(comp_count):
                if rpos + 6 > a_end:
                    break
                c_name_idx, c_desc_idx, c_attrs = struct.unpack_from(">HHH", data, rpos)
                rpos += 6
                for _ca in range(c_attrs):
                    if rpos + 6 > a_end:
                        break
                    _, ca_len = struct.unpack_from(">HI", data, rpos)
                    rpos += 6 + ca_len
                c_name = cp_utf8(c_name_idx)
                c_desc = cp_utf8(c_desc_idx)
                if mapper:
                    c_name, c_desc = mapper.map_field(obf_this, c_name, c_desc)
                if c_name and c_desc:
                    record_components.append((c_name, c_desc))
        elif a_name == "RuntimeVisibleAnnotations" and a_end <= len(data):
            # Detect @OnlyIn(Dist.CLIENT) / @Environment(EnvType.CLIENT)
            rva_bytes = data[a_start:a_end]
            if _annotations_mark_client_only(rva_bytes, cp_utf8):
                client_only = True
        pos = a_end

    # Skip anonymous/local classes (`Foo$1`, `Foo$2`, etc.)
    if re.search(r"\$\d+$", mapped_this):
        return None

    return ExtractedClass(
        name=mapped_this,
        super_class=mapped_super,
        interfaces=mapped_ifaces,
        access_flags=access_flags,
        methods=sorted(set(methods_out)),
        fields=sorted(set(fields_out)),
        enum_constants=enum_constants,
        record_components=record_components,
        client_only=client_only,
        source_jar=source_jar,
    )


def _annotations_mark_client_only(buf: bytes, cp_utf8) -> bool:
    if len(buf) < 2:
        return False
    pos = 2
    num_ann = struct.unpack_from(">H", buf, 0)[0]
    for _ in range(num_ann):
        if pos + 4 > len(buf):
            return False
        type_idx, num_pairs = struct.unpack_from(">HH", buf, pos)
        pos += 4
        ann_desc = cp_utf8(type_idx)
        is_dist_ann = ann_desc in (
            "Lnet/neoforged/api/distmarker/OnlyIn;",
            "Lnet/fabricmc/api/Environment;",
        )
        for _p in range(num_pairs):
            if pos + 2 > len(buf):
                return False
            pos += 2  # element_name_index
            val_ok, is_client, pos = _scan_element_value(buf, pos, cp_utf8)
            if not val_ok:
                return False
            if is_dist_ann and is_client:
                return True
    return False


def _scan_element_value(buf: bytes, pos: int, cp_utf8) -> Tuple[bool, bool, int]:
    if pos >= len(buf):
        return False, False, pos
    tag = chr(buf[pos])
    pos += 1
    if tag in "BCDFIJSZs":
        return (pos + 2 <= len(buf)), False, pos + 2
    if tag == "e":
        if pos + 4 > len(buf):
            return False, False, pos
        _, const_idx = struct.unpack_from(">HH", buf, pos)
        return True, cp_utf8(const_idx) == "CLIENT", pos + 4
    if tag == "c":
        return (pos + 2 <= len(buf)), False, pos + 2
    if tag == "@":
        if pos + 4 > len(buf):
            return False, False, pos
        _, npairs = struct.unpack_from(">HH", buf, pos)
        pos += 4
        for _ in range(npairs):
            pos += 2
            ok, _, pos = _scan_element_value(buf, pos, cp_utf8)
            if not ok:
                return False, False, pos
        return True, False, pos
    if tag == "[":
        if pos + 2 > len(buf):
            return False, False, pos
        cnt = struct.unpack_from(">H", buf, pos)[0]
        pos += 2
        saw_client = False
        for _ in range(cnt):
            ok, cl, pos = _scan_element_value(buf, pos, cp_utf8)
            if not ok:
                return False, False, pos
            saw_client = saw_client or cl
        return True, saw_client, pos
    return False, False, pos


def extract_jar_classes(
    jar_path: Path,
    mapper: Optional[ProguardMapper] = None,
    allowed_prefixes: Optional[Tuple[str, ...]] = None,
) -> Dict[str, ExtractedClass]:
    """Extract classes from a JAR (transparently handling Mojang bundler JARs)."""
    result: Dict[str, ExtractedClass] = {}
    with zipfile.ZipFile(jar_path, "r") as zf:
        names = zf.namelist()
        # Mojang 1.18+ server bundler wraps the real server jar inside META-INF/versions/
        nested_server = [
            n for n in names if n.startswith("META-INF/versions/") and n.endswith(".jar")
        ]
        if nested_server and not any(n.endswith(".class") for n in names if "/" not in n or n.startswith("net/")):
            inner_bytes = zf.read(nested_server[0])
            with zipfile.ZipFile(io.BytesIO(inner_bytes), "r") as inner_zf:
                _read_zip_classes(inner_zf, mapper, allowed_prefixes, jar_path.name, result)
        else:
            _read_zip_classes(zf, mapper, allowed_prefixes, jar_path.name, result)
    return result


def _read_zip_classes(
    zf: zipfile.ZipFile,
    mapper: Optional[ProguardMapper],
    allowed_prefixes: Optional[Tuple[str, ...]],
    source_name: str,
    out: Dict[str, ExtractedClass],
) -> None:
    for entry in sorted(zf.namelist()):
        if not entry.endswith(".class") or entry.startswith("META-INF/"):
            continue
        raw = zf.read(entry)
        parsed = parse_class_bytes(raw, mapper=mapper, source_jar=source_name)
        if parsed is None or parsed.client_only:
            continue
        if allowed_prefixes and not parsed.name.startswith(allowed_prefixes):
            continue
        out[parsed.name] = parsed


def _is_subclass_of(
    cls_name: str,
    target: str,
    hierarchy: Dict[str, ExtractedClass],
) -> bool:
    cur: Optional[str] = cls_name
    visited: Set[str] = set()
    while cur and cur not in visited:
        if cur == target:
            return True
        visited.add(cur)
        info = hierarchy.get(cur)
        if info is None:
            break
        cur = info.super_class
    return False


def _implements_interface(
    cls_name: str,
    target_iface: str,
    hierarchy: Dict[str, ExtractedClass],
) -> bool:
    stack: List[str] = [cls_name]
    visited: Set[str] = set()
    while stack:
        cur = stack.pop()
        if cur in visited:
            continue
        visited.add(cur)
        if cur == target_iface:
            return True
        info = hierarchy.get(cur)
        if info is None:
            continue
        if info.super_class:
            stack.append(info.super_class)
        stack.extend(info.interfaces)
    return False


def _is_forbidden_auto_backing(name: str) -> bool:
    return name in FORBIDDEN_AUTO_BACKING_EXACT or name.startswith(FORBIDDEN_AUTO_BACKING_PREFIXES)


def resolve_delegating_target(
    cls_name: str,
    hierarchy: Dict[str, ExtractedClass],
) -> Optional[str]:
    if cls_name in GENERATED_DELEGATING_TARGETS:
        return GENERATED_DELEGATING_TARGETS[cls_name]
    if _is_forbidden_auto_backing(cls_name):
        return None
    for ancestor, target in STRUCTURAL_DELEGATING_ANCESTORS:
        if _is_subclass_of(cls_name, ancestor, hierarchy):
            return target
    return None


def classify_backing(
    cls: ExtractedClass,
    core_classes: Set[str],
    hierarchy: Dict[str, ExtractedClass],
) -> str:
    """Assign fail-closed 4-tier backing classification."""
    name = cls.name
    if name in core_classes:
        return "backed_core"
    if _is_forbidden_auto_backing(name):
        return "signature_only_unbacked"
    if name in GENERATED_DELEGATING_TARGETS:
        return "generated_delegating"
    if name in GENERATED_PURE_CLASSES:
        return "generated_pure"
    # Every server-side enum is pure value data (constants + values() + valueOf())
    if cls.access_flags & ACC_ENUM:
        return "generated_pure"
    # Every NeoForge / Bus / FML annotation or marker interface
    if (cls.access_flags & ACC_ANNOTATION) and name.startswith("net/neoforged/"):
        return "generated_pure"
    # Every NeoForge / Bus event DTO subclass
    if name.startswith("net/neoforged/") and _is_subclass_of(
        name, "net/neoforged/bus/api/Event", hierarchy
    ):
        return "generated_pure"
    # NeoForge ModConfigSpec$ConfigValue typed value holders (BooleanValue, IntValue, ...)
    if _is_subclass_of(
        name, "net/neoforged/neoforge/common/ModConfigSpec$ConfigValue", hierarchy
    ):
        return "generated_pure"
    # Pure blockstate property / value-provider / recipe DTO subclasses
    if (
        _is_subclass_of(name, "net/minecraft/world/level/block/state/properties/Property", hierarchy)
        or _is_subclass_of(name, "net/minecraft/util/valueproviders/IntProvider", hierarchy)
        or _is_subclass_of(name, "net/minecraft/util/valueproviders/FloatProvider", hierarchy)
        or _is_subclass_of(name, "net/minecraft/world/level/levelgen/heightproviders/HeightProvider", hierarchy)
        or _implements_interface(name, "net/minecraft/world/item/crafting/Recipe", hierarchy)
        or _implements_interface(name, "net/minecraft/world/item/crafting/RecipeInput", hierarchy)
        or _implements_interface(name, "net/minecraft/world/item/crafting/RecipeSerializer", hierarchy)
        or _implements_interface(name, "net/minecraft/world/item/crafting/RecipeType", hierarchy)
    ):
        return "generated_pure"
    # Pure Java 21 records whose components are primitives/Strings/known pure types
    if cls.super_class == "java/lang/Record" and cls.record_components:
        if all(_is_pure_value_descriptor(desc, core_classes, hierarchy) for _, desc in cls.record_components):
            return "generated_pure"
    # Pure tag / registry constant-holder classes (no mutable state)
    if (
        name.startswith("net/minecraft/tags/")
        and name.endswith("Tags")
        and (cls.access_flags & (ACC_INTERFACE | ACC_ABSTRACT)) == 0
    ):
        return "generated_pure"
    # Structural delegation: direct subclasses of backed core boundaries
    if resolve_delegating_target(name, hierarchy) is not None:
        return "generated_delegating"
    return "signature_only_unbacked"


def _is_pure_value_descriptor(
    desc: str,
    core_classes: Optional[Set[str]] = None,
    hierarchy: Optional[Dict[str, ExtractedClass]] = None,
) -> bool:
    if desc in ("Z", "B", "C", "S", "I", "J", "F", "D"):
        return True
    if desc in (
        "Ljava/lang/String;",
        "Ljava/util/List;",
        "Ljava/util/Set;",
        "Ljava/util/Map;",
        "Ljava/util/Optional;",
        "Lnet/minecraft/resources/ResourceLocation;",
        "Lnet/minecraft/resources/ResourceKey;",
        "Lnet/minecraft/core/BlockPos;",
        "Lnet/minecraft/core/Holder;",
        "Lnet/minecraft/world/phys/Vec3;",
        "Lnet/minecraft/world/level/ChunkPos;",
        "Lnet/minecraft/network/chat/Component;",
        "Lnet/minecraft/tags/TagKey;",
        "Lnet/minecraft/world/item/ItemStack;",
        "Lnet/minecraft/world/level/block/state/BlockState;",
        "Lnet/minecraft/nbt/CompoundTag;",
    ):
        return True
    if desc.startswith("L") and desc.endswith(";"):
        internal = desc[1:-1]
        if internal in GENERATED_PURE_CLASSES:
            return True
        if core_classes is not None and internal in core_classes:
            return True
        if hierarchy is not None:
            info = hierarchy.get(internal)
            if info is not None and (info.access_flags & ACC_ENUM):
                return True
    return False


def parse_java_source_hierarchy(java_root: Path) -> Dict[str, Tuple[Optional[str], List[str]]]:
    """Extract clean-room `super`/`interfaces` from hand-written `compat/*/java/` sources."""
    out: Dict[str, Tuple[Optional[str], List[str]]] = {}
    if not java_root.is_dir():
        return out
    pkg_re = re.compile(r"^\s*package\s+([\w.]+)\s*;", re.MULTILINE)
    imp_re = re.compile(r"^\s*import\s+([\w.$]+)\s*;", re.MULTILINE)
    decl_re = re.compile(
        r"\b(class|interface|enum|record)\s+([A-Za-z_]\w*)\s*(?:<[^>{]*>)?\s*(?:\([^)]*\)\s*)?"
        r"(?:extends\s+([^{]+?))?(?:implements\s+([^{]+?))?\s*\{"
    )
    for java_file in sorted(java_root.rglob("*.java")):
        text = java_file.read_text(encoding="utf-8", errors="replace")
        pkg_m = pkg_re.search(text)
        pkg = pkg_m.group(1).replace(".", "/") if pkg_m else ""
        imports: Dict[str, str] = {}
        for im in imp_re.finditer(text):
            fqn = im.group(1).replace(".", "/")
            simple = fqn.rsplit("/", 1)[-1]
            imports[simple] = fqn
        m = decl_re.search(text)
        if not m:
            continue
        kind, simple_name, ext_raw, imp_raw = m.groups()
        internal = f"{pkg}/{simple_name}" if pkg else simple_name

        def resolve(raw_type: str) -> str:
            t = re.sub(r"<.*>", "", raw_type).strip()
            if "." in t:
                return t.replace(".", "/")
            if t in imports:
                return imports[t]
            if t in ("Object", "Enum", "Record", "Comparable", "CharSequence", "Iterable", "AutoCloseable", "Runnable"):
                return f"java/lang/{t}"
            if t == "Serializable":
                return "java/io/Serializable"
            return f"{pkg}/{t}" if pkg else t

        super_cls: Optional[str] = None
        ifaces: List[str] = []
        if kind == "enum":
            super_cls = "java/lang/Enum"
        elif kind == "record":
            super_cls = "java/lang/Record"
        elif kind == "interface":
            super_cls = "java/lang/Object"
            if ext_raw:
                ifaces.extend(resolve(part) for part in ext_raw.split(",") if part.strip())
        else:
            super_cls = resolve(ext_raw.split(",")[0]) if ext_raw else "java/lang/Object"
        if imp_raw:
            ifaces.extend(resolve(part) for part in imp_raw.split(",") if part.strip())
        out[internal] = (super_cls, sorted(set(ifaces)))
    return out


def discover_pinned_neoforge_jars() -> List[Path]:
    cache = NEOFORGE_DIR / ".cache"
    deps_file = NEOFORGE_DIR / "dependencies.json"
    if not deps_file.is_file():
        return []
    pins = json.loads(deps_file.read_text(encoding="utf-8"))
    jars: List[Path] = []
    for key in ("neoforge", "bus", "fml", "distmarker"):
        pin = pins.get(key)
        if not pin:
            continue
        jar_path = cache / pin["url"].rsplit("/", 1)[1]
        if jar_path.is_file():
            actual = sha256_file(jar_path)
            if actual != pin["sha256"]:
                raise RuntimeError(
                    f"Pinned SHA-256 mismatch for {jar_path.name}: expected {pin['sha256']}, got {actual}"
                )
            jars.append(jar_path)
    return jars


def auto_detect_vanilla_jar() -> Optional[Path]:
    env = os.environ.get("MEGU_VANILLA_JAR")
    if env and Path(env).is_file():
        return Path(env)
    for candidate in (
        Path.home() / "civitas-sewm-live" / "versions" / "1.21.1" / "server-1.21.1.jar",
        ROOT / "server-1.21.1.jar",
        ROOT / "server.jar",
    ):
        if candidate.is_file():
            return candidate
    return None


def auto_detect_mappings() -> Optional[Path]:
    env = os.environ.get("MEGU_VANILLA_MAPPINGS")
    if env and Path(env).is_file():
        return Path(env)
    for candidate in (
        Path("/data/jarprobe/server.txt"),
        ROOT / "server.txt",
    ):
        if candidate.is_file():
            return candidate
    return None


def build_full_surface(
    core_surface_path: Path,
    neoforge_jars: Sequence[Path],
    vanilla_jar: Optional[Path],
    mappings_path: Optional[Path],
    include_unbacked_members: bool = True,
) -> Dict[str, object]:
    core_data = json.loads(core_surface_path.read_text(encoding="utf-8"))
    core_classes_raw: Dict[str, dict] = core_data.get("classes", {})
    core_names: Set[str] = set(core_classes_raw.keys())
    java_src_hier = parse_java_source_hierarchy(NEOFORGE_DIR / "java")

    extracted: Dict[str, ExtractedClass] = {}
    provenance_inputs: Dict[str, str] = {
        "core_surface_sha256": sha256_file(core_surface_path),
        "generator_sha256": sha256_file(Path(__file__).resolve()),
    }

    # 1. Extract Vanilla 1.21.1 server JAR (remapped with Mojang server.txt)
    if vanilla_jar is not None:
        if mappings_path is None or not mappings_path.is_file():
            raise RuntimeError(
                "Vanilla JAR supplied without Mojang server.txt mappings (--mappings / MEGU_VANILLA_MAPPINGS)"
            )
        mapper = ProguardMapper(mappings_path)
        provenance_inputs["vanilla_jar"] = str(vanilla_jar)
        provenance_inputs["vanilla_jar_sha256"] = sha256_file(vanilla_jar)
        provenance_inputs["mappings"] = str(mappings_path)
        provenance_inputs["mappings_sha256"] = sha256_file(mappings_path)
        vanilla_classes = extract_jar_classes(
            vanilla_jar,
            mapper=mapper,
            allowed_prefixes=("net/minecraft/", "com/mojang/brigadier/"),
        )
        extracted.update(vanilla_classes)

    # 2. Extract pinned NeoForge / Bus / FML / DistMarker JARs
    nf_hashes: Dict[str, str] = {}
    for jar_path in neoforge_jars:
        nf_hashes[jar_path.name] = sha256_file(jar_path)
        nf_classes = extract_jar_classes(
            jar_path,
            mapper=None,
            allowed_prefixes=("net/neoforged/", "net/minecraft/", "com/mojang/brigadier/"),
        )
        # NeoForge patches take precedence over vanilla for patched signatures
        for cname, cinfo in nf_classes.items():
            if cname in extracted:
                merged = extracted[cname]
                merged.methods = sorted(set(merged.methods) | set(cinfo.methods))
                merged.fields = sorted(set(merged.fields) | set(cinfo.fields))
                merged.interfaces = sorted(set(merged.interfaces) | set(cinfo.interfaces))
                if not merged.super_class and cinfo.super_class:
                    merged.super_class = cinfo.super_class
            else:
                extracted[cname] = cinfo
    if nf_hashes:
        provenance_inputs["neoforge_jars_sha256"] = nf_hashes

    # 3. Build output classes map with deterministic 4-tier backing
    out_classes: Dict[str, dict] = {}
    backing_counts = {
        "backed_core": 0,
        "generated_pure": 0,
        "generated_delegating": 0,
        "signature_only_unbacked": 0,
    }

    all_names = sorted(set(core_names) | set(extracted.keys()))
    for cname in all_names:
        core_entry = core_classes_raw.get(cname)
        ext = extracted.get(cname)

        if cname in core_names:
            backing = "backed_core"
        elif ext is not None:
            backing = classify_backing(ext, core_names, extracted)
        else:
            backing = "signature_only_unbacked"

        # Determine super_class & interfaces
        super_cls: Optional[str] = None
        ifaces: Set[str] = set()
        if core_entry:
            if isinstance(core_entry.get("super"), str):
                super_cls = core_entry["super"]
            for ifc in core_entry.get("interfaces", []):
                if isinstance(ifc, str):
                    ifaces.add(ifc)
        if ext:
            if ext.super_class and (super_cls is None or super_cls == "java/lang/Object"):
                super_cls = ext.super_class
            ifaces.update(ext.interfaces)
        if cname in java_src_hier:
            j_sup, j_ifaces = java_src_hier[cname]
            if super_cls is None and j_sup:
                super_cls = j_sup
            ifaces.update(j_ifaces)

        # Methods & fields: backed_core preserves exact hand-written core surface
        # (never silently claiming unimplemented vanilla methods are backed_core!).
        if backing == "backed_core" and core_entry is not None:
            methods = sorted(set(core_entry.get("methods", [])))
            fields = sorted(set(core_entry.get("fields", [])))
        elif ext is not None and (backing != "signature_only_unbacked" or include_unbacked_members):
            methods = ext.methods
            fields = ext.fields
        else:
            methods = []
            fields = []

        row: Dict[str, object] = {
            "backing": backing,
            "methods": methods,
            "fields": fields,
        }
        if super_cls:
            row["super"] = super_cls
        if ifaces:
            row["interfaces"] = sorted(ifaces)
        if ext is not None:
            if ext.access_flags & ACC_ENUM:
                row["kind"] = "enum"
                if ext.enum_constants:
                    row["enum_constants"] = ext.enum_constants
            elif ext.access_flags & ACC_INTERFACE:
                row["kind"] = "interface"
            elif ext.access_flags & ACC_ANNOTATION:
                row["kind"] = "annotation"
            elif ext.super_class == "java/lang/Record":
                row["kind"] = "record"
                if ext.record_components:
                    row["record_components"] = [
                        {"name": n, "descriptor": d} for n, d in ext.record_components
                    ]
            if cname.startswith("net/neoforged/") and _is_subclass_of(
                cname, "net/neoforged/bus/api/Event", extracted
            ):
                row["cancellable"] = _implements_interface(
                    cname, "net/neoforged/bus/api/ICancellableEvent", extracted
                )
        delegate = resolve_delegating_target(cname, extracted)
        if backing == "generated_delegating" and delegate is not None:
            row["delegates_to"] = delegate

        out_classes[cname] = row
        backing_counts[backing] += 1

    return {
        "schema": "megu-neoforge-generated-v1",
        "schema_version": 2,
        "minecraft": core_data.get("minecraft", "1.21.1"),
        "neoforge": core_data.get("neoforge", "21.1.172"),
        "loader": core_data.get("loader", "neoforge"),
        "provenance": provenance_inputs,
        "counts": {
            "total_classes": len(out_classes),
            **backing_counts,
        },
        "classes": out_classes,
    }


class IntermediaryProjector:
    """Project Mojang/Yarn-named classes & members to Fabric Intermediary names.

    Supports both:
    - Tiny v1 / Tiny v2 `.tiny` mapping files (`official` / `named` -> `intermediary`)
    - Checked-in `compat/fabric-probe/runtime-intermediary.properties` fallback.
    """

    def __init__(self) -> None:
        self.class_map: Dict[str, str] = {}
        self.method_map: Dict[Tuple[str, str, str], str] = {}
        self.field_map: Dict[Tuple[str, str, str], str] = {}

    def load_properties(self, prop_path: Path) -> None:
        if not prop_path.is_file():
            return
        for raw in prop_path.read_text(encoding="utf-8", errors="replace").splitlines():
            line = raw.strip()
            if not line or line.startswith("#") or "=" not in line:
                continue
            key, val = line.split("=", 1)
            key = key.replace("\\:", ":").strip()
            val = val.strip()
            if key.startswith("class."):
                self.class_map[key[len("class.") :]] = val
            elif key.startswith("field."):
                body = key[len("field.") :]
                if "." in body and ":" in body:
                    owner, rest = body.rsplit(".", 1)
                    fname, fdesc = rest.split(":", 1)
                    self.field_map[(owner, fname, fdesc)] = val
            elif key.startswith("method."):
                body = key[len("method.") :]
                if "." in body and "(" in body:
                    owner, rest = body.rsplit(".", 1)
                    open_p = rest.index("(")
                    mname, mdesc = rest[:open_p], rest[open_p:]
                    self.method_map[(owner, mname, mdesc)] = val

    def load_tiny(self, tiny_path: Path, proguard: Optional[ProguardMapper] = None) -> None:
        """Load Tiny v1 or Tiny v2 mappings into (mojang/named -> intermediary)."""
        lines = tiny_path.read_text(encoding="utf-8", errors="replace").splitlines()
        if not lines:
            return
        header = lines[0].split("\t")
        if header[0] == "v1":
            # v1\tofficial\tintermediary[\tnamed]
            namespaces = header[1:]
            inter_idx = namespaces.index("intermediary") if "intermediary" in namespaces else 1
            named_idx = namespaces.index("named") if "named" in namespaces else 0
            use_proguard = named_idx == 0 and proguard is not None
            for line in lines[1:]:
                parts = line.split("\t")
                if not parts:
                    continue
                if parts[0] == "CLASS" and len(parts) > max(inter_idx, named_idx) + 1:
                    src = parts[1 + named_idx]
                    if use_proguard:
                        src = proguard.map_class(src)
                    dst = parts[1 + inter_idx]
                    self.class_map[src] = dst
                elif parts[0] == "METHOD" and len(parts) >= 5:
                    owner = proguard.map_class(parts[1]) if use_proguard else parts[1]
                    desc = proguard.map_descriptor(parts[2]) if use_proguard else parts[2]
                    src_name = parts[3 + named_idx]
                    if use_proguard:
                        src_name, desc = proguard.map_method(parts[1], parts[3], parts[2])
                    dst_name = parts[3 + inter_idx]
                    self.method_map[(owner, src_name, desc)] = dst_name
                elif parts[0] == "FIELD" and len(parts) >= 5:
                    owner = proguard.map_class(parts[1]) if use_proguard else parts[1]
                    desc = proguard.map_descriptor(parts[2]) if use_proguard else parts[2]
                    src_name = parts[3 + named_idx]
                    if use_proguard:
                        src_name, desc = proguard.map_field(parts[1], parts[3], parts[2])
                    dst_name = parts[3 + inter_idx]
                    self.field_map[(owner, src_name, desc)] = dst_name
        elif header[0] == "tiny" and len(header) >= 5:
            # tiny\t2\t0\t<ns0>\t<ns1>...
            namespaces = header[3:]
            inter_idx = namespaces.index("intermediary") if "intermediary" in namespaces else 1
            named_idx = namespaces.index("named") if "named" in namespaces else 0
            use_proguard = named_idx == 0 and proguard is not None
            cur_obf = ""
            cur_src = ""
            for line in lines[1:]:
                if not line or line.startswith("\t\t"):
                    continue
                if line.startswith("c\t"):
                    parts = line.split("\t")
                    if len(parts) > max(inter_idx, named_idx) + 1:
                        cur_obf = parts[1]
                        cur_src = proguard.map_class(cur_obf) if use_proguard else parts[1 + named_idx]
                        self.class_map[cur_src] = parts[1 + inter_idx]
                elif line.startswith("\tm\t") and cur_src:
                    parts = line.lstrip("\t").split("\t")
                    if len(parts) > max(inter_idx, named_idx) + 2:
                        raw_desc = parts[1]
                        if use_proguard:
                            mname, mdesc = proguard.map_method(cur_obf, parts[2], raw_desc)
                        else:
                            mname, mdesc = parts[2 + named_idx], raw_desc
                        self.method_map[(cur_src, mname, mdesc)] = parts[2 + inter_idx]
                elif line.startswith("\tf\t") and cur_src:
                    parts = line.lstrip("\t").split("\t")
                    if len(parts) > max(inter_idx, named_idx) + 2:
                        raw_desc = parts[1]
                        if use_proguard:
                            fname, fdesc = proguard.map_field(cur_obf, parts[2], raw_desc)
                        else:
                            fname, fdesc = parts[2 + named_idx], raw_desc
                        self.field_map[(cur_src, fname, fdesc)] = parts[2 + inter_idx]

    def project_descriptor(self, desc: str) -> str:
        out: List[str] = []
        i = 0
        n = len(desc)
        while i < n:
            if desc[i] == "L":
                end = desc.find(";", i + 1)
                if end == -1:
                    out.append(desc[i:])
                    break
                cls = desc[i + 1 : end]
                out.append("L")
                out.append(self.class_map.get(cls, cls))
                out.append(";")
                i = end + 1
            else:
                out.append(desc[i])
                i += 1
        return "".join(out)

    def project_surface(
        self,
        full_surface: Dict[str, object],
        fabric_core_path: Path,
    ) -> Dict[str, object]:
        fabric_core = json.loads(fabric_core_path.read_text(encoding="utf-8"))
        out_classes: Dict[str, dict] = {}
        for cname, row in fabric_core.get("classes", {}).items():
            copied = dict(row)
            copied.setdefault("backing", "backed_core")
            out_classes[cname] = copied

        for src_cls, row in full_surface.get("classes", {}).items():
            if not src_cls.startswith("net/minecraft/"):
                continue
            inter_cls = self.class_map.get(src_cls)
            if not inter_cls:
                continue
            backing = row.get("backing", "signature_only_unbacked")
            proj_methods: List[str] = []
            for m in row.get("methods", []):
                if "(" not in m:
                    continue
                open_p = m.index("(")
                mname, mdesc = m[:open_p], m[open_p:]
                mapped_m = self.method_map.get((src_cls, mname, mdesc), mname)
                proj_methods.append(f"{mapped_m}{self.project_descriptor(mdesc)}")
            proj_fields: List[str] = []
            for f in row.get("fields", []):
                if ":" not in f:
                    continue
                fname, fdesc = f.split(":", 1)
                mapped_f = self.field_map.get((src_cls, fname, fdesc), fname)
                proj_fields.append(f"{mapped_f}:{self.project_descriptor(fdesc)}")

            existing = out_classes.get(inter_cls)
            if existing is None or BACKING_RANK.get(backing, 0) > BACKING_RANK.get(
                existing.get("backing", "signature_only_unbacked"), 0
            ):
                entry: Dict[str, object] = {
                    "backing": existing["backing"] if existing and existing.get("backing") == "backed_core" else backing,
                    "methods": sorted(set(proj_methods) | set(existing.get("methods", []) if existing else [])),
                    "fields": sorted(set(proj_fields) | set(existing.get("fields", []) if existing else [])),
                }
                if "super" in row:
                    entry["super"] = self.class_map.get(row["super"], row["super"])
                if "interfaces" in row:
                    entry["interfaces"] = sorted(
                        self.class_map.get(ifc, ifc) for ifc in row["interfaces"]
                    )
                out_classes[inter_cls] = entry

        return {
            "schema_version": 2,
            "minecraft": full_surface.get("minecraft", "1.21.1"),
            "loader": "fabric",
            "provenance": {
                "fabric_core_sha256": sha256_file(fabric_core_path),
                "projected_class_mappings": len(self.class_map),
                "generator_sha256": sha256_file(Path(__file__).resolve()),
            },
            "classes": dict(sorted(out_classes.items())),
        }


def enrich_core_surface_in_place(core_path: Path, neoforge_jars: Sequence[Path]) -> Dict[str, object]:
    """Add clean-room `super`/`interfaces`/`backing` metadata to tracked core surface.

    Uses ONLY clean-room `compat/neoforge-events/java/` sources and pinned
    NeoForge/Bus/FML dependency JARs (never Mojang-derived inputs).
    """
    core_data = json.loads(core_path.read_text(encoding="utf-8"))
    java_hier = parse_java_source_hierarchy(NEOFORGE_DIR / "java")
    nf_extracted: Dict[str, ExtractedClass] = {}
    for jar_path in neoforge_jars:
        nf_extracted.update(
            extract_jar_classes(
                jar_path,
                mapper=None,
                allowed_prefixes=("net/neoforged/",),
            )
        )
    classes = core_data.get("classes", {})
    for cname, spec in classes.items():
        if not isinstance(spec, dict):
            continue
        spec.setdefault("backing", "backed_core")
        super_cls = spec.get("super")
        ifaces: Set[str] = set(spec.get("interfaces", []))
        if cname in java_hier:
            j_sup, j_ifaces = java_hier[cname]
            if not super_cls and j_sup:
                super_cls = j_sup
            ifaces.update(j_ifaces)
        if cname in nf_extracted:
            ext = nf_extracted[cname]
            if ext.super_class and (not super_cls or super_cls == "java/lang/Object"):
                super_cls = ext.super_class
            ifaces.update(ext.interfaces)
        if super_cls:
            spec["super"] = super_cls
        if ifaces:
            spec["interfaces"] = sorted(ifaces)
    return core_data


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = argparse.ArgumentParser(
        description="Extract data-driven Vanilla 1.21.1 + NeoForge 21.1.172 + Fabric shim surface."
    )
    parser.add_argument(
        "--mode",
        choices=("full", "core-enrich"),
        default="full",
        help="`full` writes gitignored local overlay; `core-enrich` updates clean-room core metadata only.",
    )
    parser.add_argument("--core-surface", type=Path, default=DEFAULT_NEOFORGE_CORE)
    parser.add_argument("--vanilla-jar", type=Path, default=None)
    parser.add_argument("--mappings", type=Path, default=None)
    parser.add_argument("--out", type=Path, default=DEFAULT_FULL_OUT)
    parser.add_argument("--fabric-core", type=Path, default=DEFAULT_FABRIC_CORE)
    parser.add_argument("--intermediary-tiny", type=Path, default=None)
    parser.add_argument("--fabric-out", type=Path, default=None)
    parser.add_argument("--no-auto-vanilla", action="store_true")
    parser.add_argument("--json-summary", action="store_true")
    args = parser.parse_args(argv)

    neoforge_jars = discover_pinned_neoforge_jars()

    if args.mode == "core-enrich":
        enriched = enrich_core_surface_in_place(args.core_surface, neoforge_jars)
        args.core_surface.write_text(json.dumps(enriched, indent=2) + "\n", encoding="utf-8")
        if args.json_summary:
            print(json.dumps({"mode": "core-enrich", "classes": len(enriched.get("classes", {}))}))
        else:
            print(f"enriched {args.core_surface} ({len(enriched.get('classes', {}))} classes)")
        return 0

    vanilla_jar = args.vanilla_jar
    mappings_path = args.mappings
    if not args.no_auto_vanilla:
        if vanilla_jar is None:
            vanilla_jar = auto_detect_vanilla_jar()
        if mappings_path is None:
            mappings_path = auto_detect_mappings()

    surface = build_full_surface(
        core_surface_path=args.core_surface,
        neoforge_jars=neoforge_jars,
        vanilla_jar=vanilla_jar,
        mappings_path=mappings_path,
    )
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(surface, indent=2, sort_keys=False) + "\n", encoding="utf-8")

    fabric_summary = None
    if args.fabric_out is not None:
        projector = IntermediaryProjector()
        projector.load_properties(FABRIC_DIR / "runtime-intermediary.properties")
        tiny_path = args.intermediary_tiny or (
            Path(os.environ["MEGU_INTERMEDIARY_TINY"])
            if os.environ.get("MEGU_INTERMEDIARY_TINY")
            else None
        )
        proguard = ProguardMapper(mappings_path) if mappings_path and mappings_path.is_file() else None
        if tiny_path and tiny_path.is_file():
            projector.load_tiny(tiny_path, proguard=proguard)
        fabric_surface = projector.project_surface(surface, args.fabric_core)
        args.fabric_out.parent.mkdir(parents=True, exist_ok=True)
        args.fabric_out.write_text(json.dumps(fabric_surface, indent=2) + "\n", encoding="utf-8")
        fabric_summary = {
            "out": str(args.fabric_out),
            "classes": len(fabric_surface["classes"]),
        }

    summary = {
        "mode": "full",
        "out": str(args.out),
        "counts": surface["counts"],
        "vanilla_jar": str(vanilla_jar) if vanilla_jar else None,
        "neoforge_jars": [p.name for p in neoforge_jars],
        "fabric": fabric_summary,
    }
    if args.json_summary:
        print(json.dumps(summary, indent=2))
    else:
        c = surface["counts"]
        print(
            f"generated {args.out}: {c['total_classes']} classes "
            f"(backed_core={c['backed_core']}, generated_pure={c['generated_pure']}, "
            f"generated_delegating={c['generated_delegating']}, "
            f"signature_only_unbacked={c['signature_only_unbacked']})"
        )
    return 0


if __name__ == "__main__":
    sys.exit(main())
