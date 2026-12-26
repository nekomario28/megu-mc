// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure Minecraft 1.21.1 redstone engine, piston push model and world
//! adapter, extracted from the root server crate so it can be tested and
//! reused without the live host.

pub mod analog;
pub mod adapter;
pub mod engine;
pub mod types;
pub mod world_model;

#[cfg(test)]
mod tests;

// Crate-internal path aliases keep the extracted source spelling (`crate::worldgen::DimId`,
// `crate::block_registry::...`) intact inside module files and tests.
pub(crate) use megu_worldgen::{block_registry, game_event_vibration_frequency, worldgen};

#[cfg(test)]
pub(crate) use megu_worldgen::{block_behaviour_facts_test_ready, world_guard};

#[cfg(all(test, megu_vanilla_data))]
pub(crate) mod test_support {
    pub(crate) use megu_worldgen::require_vanilla_data;
}

pub use adapter::*;
pub use analog::*;
pub use engine::*;
pub use types::*;
pub use world_model::*;
