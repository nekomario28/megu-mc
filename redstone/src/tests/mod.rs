// SPDX-License-Identifier: LGPL-3.0-or-later
//! Redstone crate test suite, split across focused include files that share
//! one module scope and its imports.

use std::cmp::Reverse;
use std::collections::{BTreeMap, VecDeque};

use crate::*;
use megu_worldgen::block_registry::{breg, BReg};
#[cfg(megu_vanilla_data)]
use megu_worldgen::jparse;
use megu_worldgen::note_block::NoteBlockInstrument;

include!("core_tests.rs");
include!("components_tests.rs");
include!("piston_tests.rs");
include!("p4b_parity_tests.rs");
include!("p6c_redstone_parity_tests.rs");
include!("adapter_tests.rs");
