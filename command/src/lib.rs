//! Standalone Brigadier 1.3.10 command engine and protocol-767 wire codec for Megu.

pub mod brigadier;
pub mod brigadier_wire;
pub mod item_predicate;

#[cfg(test)]
mod brigadier_tests;
#[cfg(test)]
mod brigadier_wire_tests;
