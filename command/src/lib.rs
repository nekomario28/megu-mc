//! Standalone Brigadier 1.3.10 command engine and protocol-767 wire codec for Megu.

pub mod brigadier;
pub mod brigadier_wire;

#[cfg(test)]
mod brigadier_tests;
#[cfg(test)]
mod brigadier_wire_tests;
