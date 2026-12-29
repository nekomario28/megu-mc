// Natural spawn rules from the pinned 1.21.1 server (59353fb40c36d304f2035d51e7d6e6baa98dc05c).
// Core rules, light parsing, fortress override loading, and unit tests live in
// `megu_sim::nether_spawn_rules`; this shim binds the host `MobCategory`,
// `SpawnPlacementType`, `NaturalSpawnPos`, and `monster_spawn_light_allows`.

use crate::block_registry::HeightmapKind;
use crate::feature::SpawnerData;
pub(crate) use megu_sim::nether_spawn_rules::{
    choose_nether_spawner, NetherFortressBounds, NetherSpawnMobKind, NetherSpawnRulesCore,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum NetherSpawnMob {
    ZombifiedPiglin,
    Ghast,
    MagmaCube,
    Enderman,
    Piglin,
    Hoglin,
    Skeleton,
    Strider,
    Blaze,
    WitherSkeleton,
}

impl NetherSpawnMob {
    const fn to_kind(self) -> NetherSpawnMobKind {
        match self {
            Self::ZombifiedPiglin => NetherSpawnMobKind::ZombifiedPiglin,
            Self::Ghast => NetherSpawnMobKind::Ghast,
            Self::MagmaCube => NetherSpawnMobKind::MagmaCube,
            Self::Enderman => NetherSpawnMobKind::Enderman,
            Self::Piglin => NetherSpawnMobKind::Piglin,
            Self::Hoglin => NetherSpawnMobKind::Hoglin,
            Self::Skeleton => NetherSpawnMobKind::Skeleton,
            Self::Strider => NetherSpawnMobKind::Strider,
            Self::Blaze => NetherSpawnMobKind::Blaze,
            Self::WitherSkeleton => NetherSpawnMobKind::WitherSkeleton,
        }
    }

    const fn from_kind(kind: NetherSpawnMobKind) -> Self {
        match kind {
            NetherSpawnMobKind::ZombifiedPiglin => Self::ZombifiedPiglin,
            NetherSpawnMobKind::Ghast => Self::Ghast,
            NetherSpawnMobKind::MagmaCube => Self::MagmaCube,
            NetherSpawnMobKind::Enderman => Self::Enderman,
            NetherSpawnMobKind::Piglin => Self::Piglin,
            NetherSpawnMobKind::Hoglin => Self::Hoglin,
            NetherSpawnMobKind::Skeleton => Self::Skeleton,
            NetherSpawnMobKind::Strider => Self::Strider,
            NetherSpawnMobKind::Blaze => Self::Blaze,
            NetherSpawnMobKind::WitherSkeleton => Self::WitherSkeleton,
        }
    }

    pub(crate) fn from_id(id: &str) -> Option<Self> {
        Some(match id {
            "minecraft:zombified_piglin" => Self::ZombifiedPiglin,
            "minecraft:ghast" => Self::Ghast,
            "minecraft:magma_cube" => Self::MagmaCube,
            "minecraft:enderman" => Self::Enderman,
            "minecraft:piglin" => Self::Piglin,
            "minecraft:hoglin" => Self::Hoglin,
            "minecraft:skeleton" => Self::Skeleton,
            "minecraft:strider" => Self::Strider,
            "minecraft:blaze" => Self::Blaze,
            "minecraft:wither_skeleton" => Self::WitherSkeleton,
            _ => return None,
        })
    }

    /// The placement and heightmap registered by SpawnPlacements.
    pub(crate) const fn placement(self) -> (SpawnPlacementType, HeightmapKind) {
        let kind = self.to_kind();
        let placement = if kind.is_in_lava() {
            SpawnPlacementType::InLava
        } else {
            SpawnPlacementType::OnGround
        };
        (placement, kind.heightmap())
    }
}

pub(crate) trait NetherSpawnQueries {
    fn is_peaceful(&self) -> bool;
    fn block_id(&self, pos: NaturalSpawnPos) -> &str;
    fn block_light(&self, pos: NaturalSpawnPos) -> i32;
    /// BlockState.isValidSpawn for the given entity type and supporting block.
    fn is_valid_spawn(&self, pos: NaturalSpawnPos, mob: NetherSpawnMob) -> bool;
    /// FluidState.is(FluidTags.LAVA), including flowing lava. Out-of-world fluid is empty.
    fn is_lava(&self, pos: NaturalSpawnPos) -> bool;
    /// BlockState.isAir, including cave air and void air.
    fn is_air(&self, pos: NaturalSpawnPos) -> bool;
}

pub(crate) struct NetherSpawnRules(NetherSpawnRulesCore);

impl NetherSpawnRules {
    pub(crate) fn vanilla() -> Self {
        Self(NetherSpawnRulesCore::vanilla())
    }

    /// SpawnPlacements.checkSpawnRules for MobSpawnType.NATURAL.
    pub(crate) fn allows(
        &self,
        mob: NetherSpawnMob,
        pos: NaturalSpawnPos,
        world: &impl NetherSpawnQueries,
        next_int: impl FnOnce(i32) -> i32,
    ) -> bool {
        let to_pos = |(x, y, z)| NaturalSpawnPos { x, y, z };
        self.0.allows_raw(
            mob.to_kind(),
            (pos.x, pos.y, pos.z),
            world,
            |w| w.is_peaceful(),
            |w, p| w.block_id(to_pos(p)) == "minecraft:nether_wart_block",
            |w, p| w.block_light(to_pos(p)),
            |w, p, m| w.is_valid_spawn(to_pos(p), NetherSpawnMob::from_kind(m)),
            |w, p| w.is_lava(to_pos(p)),
            |w, p| w.is_air(to_pos(p)),
            next_int,
            |block_limit, sky_roll, read_bl, spawn_limit| {
                monster_spawn_light_allows(
                    0,
                    sky_roll,
                    block_limit,
                    read_bl,
                    0,
                    || spawn_limit,
                )
            },
        )
    }

    /// NaturalSpawner.mobsAt and ChunkGenerator.getMobsAt for the pinned Nether.
    pub(crate) fn spawners_at(
        &self,
        biome: &str,
        category: MobCategory,
        pos: NaturalSpawnPos,
        below_is_nether_bricks: impl FnOnce(NaturalSpawnPos) -> bool,
        mut in_fortress: impl FnMut(NaturalSpawnPos, NetherFortressBounds) -> bool,
    ) -> &[SpawnerData] {
        let to_pos = |(x, y, z)| NaturalSpawnPos { x, y, z };
        if let Some(list) = self.0.fortress_override_at(
            category == MobCategory::Monster,
            (pos.x, pos.y, pos.z),
            |p| below_is_nether_bricks(to_pos(p)),
            |p, bounds| in_fortress(to_pos(p), bounds),
        ) {
            return list;
        }
        let category = match category {
            MobCategory::Monster => "monster",
            MobCategory::Creature => "creature",
            MobCategory::Ambient => "ambient",
            MobCategory::Axolotls => "axolotls",
            MobCategory::UndergroundWaterCreature => "underground_water_creature",
            MobCategory::WaterCreature => "water_creature",
            MobCategory::WaterAmbient => "water_ambient",
        };
        feature::spawners_for(biome, category).unwrap_or_default()
    }
}

pub(crate) fn nether_spawn_below(pos: NaturalSpawnPos) -> NaturalSpawnPos {
    NaturalSpawnPos {
        x: pos.x,
        y: pos.y - 1,
        z: pos.z,
    }
}
