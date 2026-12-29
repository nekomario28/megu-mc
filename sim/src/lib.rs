// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure Vanilla 1.21.1 world and entity simulation engines extracted from the
//! root server crate so they can be compiled, tested, and reused independently
//! of live socket/session glue.

pub mod block_sound_facts;
pub mod cached_lookup;
pub mod chest_loot;
pub mod datapack_helpers;
#[cfg(any(test, feature = "test-support"))]
pub mod datapack_loot_ast;
pub mod effects;
pub mod entity_registry;
pub mod flowing_fluid;
pub mod generated_content;
pub mod item_registry;
pub mod landing_types;
pub mod minecart;
pub mod nether_spawn_rules;
pub mod recipes_and_stats;
pub mod scheduled_ticks;
pub mod spawner;
pub mod tick_queue;
pub mod world_overlay;
pub mod xp_orbs;

/// Vanilla four-second tick queue ceiling (4 * 20 ticks/sec).
pub const MAX_DELAY_TICKS: usize = 4 * 20;

// Crate-internal path aliases keep extracted source spellings (`crate::worldgen::DimId`,
// `crate::generation_math::...`, `crate::nbt::...`) intact.
pub(crate) use megu_worldgen::{generation_math, json, nbt, structure_transform, worldgen};

#[cfg(test)]
pub(crate) use megu_worldgen::world_guard;
