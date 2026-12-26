// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure Anvil/NBT/region codecs extracted from the server Anvil lane.
//!
//! Every submodule is self-contained over `std`, `megu_core` and
//! `megu_state_store`; live server globals and cross-subsystem bridges remain
//! in `src/anvil_io.rs`.

pub mod chunk;
pub mod entity;
pub mod level;
pub mod misc;
pub mod nbt;
pub mod poi;
pub mod region;
pub mod saved_data;
pub mod scoreboard;

pub use chunk::*;
pub use entity::*;
pub use level::*;
pub use misc::*;
pub use nbt::*;
pub use poi::*;
pub use region::*;
pub use saved_data::*;
pub use scoreboard::*;
