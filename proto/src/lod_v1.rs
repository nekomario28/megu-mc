// SPDX-License-Identifier: LGPL-3.0-or-later
//! Shared wire constants for the opt-in `megu:lod_v1` (`LOD1` / `REQ1`)
//! distant-terrain plugin channel spoken by both server (`src/lod_protocol.rs`)
//! and client (`client-app/src/lod.rs`).

/// Plugin channel name registered on `minecraft:register` to opt in.
pub const LOD_V1_CHANNEL: &str = "megu:lod_v1";

/// `LOD1` column-frame header constants.
pub const LOD_V1_MAGIC: &[u8; 4] = b"LOD1";
pub const LOD_V1_VERSION: u8 = 1;
pub const LOD_V1_HEADER: usize = 16;
pub const LOD_V1_CELL_BYTES: usize = 11;

/// `REQ1` client column-request frame constants.
pub const LOD_V1_REQ_MAGIC: &[u8; 4] = b"REQ1";
pub const LOD_V1_REQ_BYTES: usize = 13;

/// Supported column resolutions (4x4 coarse cells or 16x16 fine cells).
pub const LOD_RES_COARSE: u8 = 4;
pub const LOD_RES_FINE: u8 = 16;
