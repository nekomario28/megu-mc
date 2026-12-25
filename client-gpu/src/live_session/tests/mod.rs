// SPDX-License-Identifier: LGPL-3.0-or-later
//! Live-session regression tests: themed suites over shared fixtures.

#[allow(unused_imports)]
pub(super) use super::data::{
    banner::*, biome_audio::*, block_mining_rows::*, jukebox::*,
};
#[allow(unused_imports)]
pub(super) use super::render_data::{clouds::*, entities::*, fx::*, lights::*};
pub(super) use super::*;

mod support_tests;
pub(super) use support_tests::*;
mod audio;
mod client_audio_claims_tests;
mod cloud_deck_tests;
mod data;
mod events;
mod hub;
mod hud;
mod nature_ambience_cache_tests;
mod physics;
mod pick_block_tests;
mod recipe_book_wire_tests;
mod ride_pose_owner_tests;
mod survival_wiring_tests;
mod workstation_selector_tests;
mod world;
