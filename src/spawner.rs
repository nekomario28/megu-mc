// SPDX-License-Identifier: LGPL-3.0-or-later
//! General 1.21.1 `BaseSpawner.serverTick` lives in `megu_sim::spawner`; this
//! shim binds the host `table_placement` lookup for chunk-generation herds and
//! keeps the vanilla-data integration tests wired.
pub(crate) use megu_sim::spawner::*;

#[cfg(test)]
use crate::{generation_math::Lcg, nbt::NbtString};

/// `SpawnPlacements.<type>.isSpawnPositionOk` family for a creature-table
/// kind — the same `spawn_placements` registration [`table_placement`] reads
/// for the runtime passes, so the chunk-generation herd and the per-tick
/// attempt cannot drift apart (turtle is `ON_GROUND`, not water; parrot is
/// `ON_GROUND`, not air; fox/panda are `NO_RESTRICTIONS`; strider `IN_LAVA`).
fn creature_placement(kind: &str) -> CreaturePlacement {
    match crate::table_placement(kind, crate::MobCategory::Creature) {
        crate::SpawnPlacementType::OnGround => CreaturePlacement::Ground,
        crate::SpawnPlacementType::InWater => CreaturePlacement::Water,
        crate::SpawnPlacementType::InLava => CreaturePlacement::Lava,
        crate::SpawnPlacementType::NoRestrictions => CreaturePlacement::Unrestricted,
    }
}

pub(crate) fn spawn_mobs_for_chunk_generation(
    chunk_x: i32,
    chunk_z: i32,
    center_biome: &str,
    creature_probability: Option<f32>,
    spawners_for: impl FnMut(&str, &str) -> Vec<CreatureSpawnerData>,
    world: &mut impl ChunkGenerationWorld,
    random: &mut crate::generation_math::Lcg,
) {
    spawn_mobs_for_chunk_generation_with(
        chunk_x,
        chunk_z,
        center_biome,
        creature_probability,
        creature_placement,
        spawners_for,
        world,
        random,
    );
}

#[cfg(all(test, megu_vanilla_data))]
#[path = "tests/spawner_tests.rs"]
mod tests;
