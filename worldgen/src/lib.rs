//! Vanilla 1.21.1 world generation, noise/density fields, biomes, features,
//! trees, structures, block registries, NBT, and datapack sources.
//!
//! Extracted from the root `megu` server crate so gameplay/protocol/AI edits
//! compile and test without rebuilding the 110k-line generation subsystem, and
//! so `dev-iter` keeps worldgen compiled at `opt-level = 2`.

pub mod block_registry;
pub mod feat_bucket;
pub mod feature;
pub mod generation_context;
pub mod generation_leaf_queue;
pub mod generation_math;
pub mod generation_payload;
pub mod generation_providers;
pub mod json;
pub mod mineshaft;
pub mod mineshaft_layout;
pub mod mineshaft_piece;
pub mod nbt;
pub mod note_block;
pub mod pack_source;
pub mod pop_parallel;
pub mod registry_cell;
pub mod sound_facts;
pub mod structure_placement;
pub mod structure_template;
pub mod structure_transform;
pub mod trace_env;
pub mod tree;
pub mod voxel_faces;
pub mod world_rng;
pub mod worldgen;

#[cfg(any(test, feature = "test-support"))]
mod test_support;

#[cfg(any(test, feature = "test-support"))]
pub use test_support::{world_guard, WORLD_TEST_LOCK};
#[cfg(all(any(test, feature = "test-support"), megu_vanilla_data))]
pub use test_support::require_vanilla_data;

pub type BlockPos = (i32, i32, i32);

pub use json::jparse;
pub use note_block::NoteBlockInstrument;
pub use sound_facts::game_event_vibration_frequency;

/// The twelve non-corner cells of a 5x5 end-portal ring anchored at `(ox, oz)`,
/// each facing inward toward the ring center. Shared between the live portal
/// ignition handler and the stronghold structure writer/tests.
pub fn end_portal_ring_matches(
    ox: i32,
    oz: i32,
    mut cell: impl FnMut(i32, i32, &str) -> bool,
) -> bool {
    for d in 1..=3 {
        if !cell(ox + d, oz, "south")
            || !cell(ox + d, oz + 4, "north")
            || !cell(ox, oz + d, "east")
            || !cell(ox + 4, oz + d, "west")
        {
            return false;
        }
    }
    true
}

#[cfg(test)]
pub(crate) fn name_to_state(name: &str) -> Option<u32> {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    if name.contains(':') {
        return None;
    }
    if name == "air" {
        return Some(0);
    }
    block_registry::breg().and_then(|reg| reg.checked_state(name, &[]))
}

#[cfg(any(test, feature = "test-support"))]
pub fn block_behaviour_facts_test_ready() -> bool {
    if block_registry::block_behaviour_facts().is_some() {
        return true;
    }
    eprintln!(
        "skipping a behaviour-facts assertion: run `python3 tools/block_behaviour_facts.py --write` to generate the pinned artifact"
    );
    false
}
