// SPDX-License-Identifier: LGPL-3.0-or-later
//! Protocol 767 kernel with checked Rust APIs and a versioned C facade.

#![deny(unsafe_op_in_unsafe_fn)]

#[rustfmt::skip]
#[allow(clippy::all)]
#[path = "../../src/brigadier.rs"]
mod brigadier;
pub mod command;
pub mod debug_chords;
pub mod entity_interp;
mod ffi;
mod gzip;
#[rustfmt::skip]
#[allow(dead_code, clippy::all)]
#[path = "../../src/json.rs"]
mod json;
mod light;
pub mod occlusion_table;
mod physics;
pub mod player_physics;
pub mod qol_gameplay;
pub mod raycast;
mod registry;
mod section;
pub mod skeletal_anim;

// The NBT codec is `megu_core::nbt`: the same reader/writer the server's save,
// template and component paths will use, instead of a build-time re-slice of
// `src/nbt.rs` under a `dead_code`-silencing module wrapper.
use megu_core::nbt;

pub use command::{CommandDispatcher, CommandParse, Suggestions};
pub use entity_interp::{
    evaluate_sky_and_fog, lerp_angle_deg, vanilla_brightness_dependent_fog_color,
    vanilla_day_brightness, vanilla_fog_color, vanilla_fog_distance, vanilla_fog_distances,
    vanilla_fog_factor, vanilla_sky_color, vanilla_time_of_day, wrap_angle_deg,
    EntityInterpolationTable, InterpolatedPose, SkyFogInput, SkyFogOutput, VanillaFogColorInput,
    VanillaFogDimension, VanillaFogKind, VanillaFogMedium, VanillaFogShape,
    INTERP_UPDATE_POSITION, INTERP_UPDATE_REMOVE, INTERP_UPDATE_ROTATION, INTERP_UPDATE_SNAP,
    MAX_INTERP_ENTITIES, MAX_INTERP_STEPS, TELEPORT_DISTANCE_SQ,
    VANILLA_FOG_RENDER_DISTANCE_FLOOR, VANILLA_PLAINS_FOG_RGB, VANILLA_PLAINS_SKY_RGB,
    VANILLA_PLAINS_WATER_FOG_RGB,
};
pub use light::{
    ChunkLightUpdate, ChunkLightUpdateMultiWord, LightEdit, LightEngine, LightFact, LightKind,
    LightMasksMultiWord, LightUpdate, LightUpdateMultiWord, LIGHT_SECTION_BYTES,
};
pub use megu_core::id::ResourceLocation;
pub use megu_core::version::{TargetVersion, VersionMeta};
pub use occlusion_table::{
    BlockLightState, BlockShapeKind, ChunkLightBatch, CoalescedLightQueue, Direction, FaceMask,
    HorizontalFacing, PackedLightProps, PrebakedLightTable, QueuedLightEdit,
};
pub use physics::{
    collide, fluid_impulse, Aabb, Collision, FluidCell, FluidImpulse, FluidKind, FluidQuery,
};
pub use raycast::{
    raycast_blocks, raycast_entities, BlockHitFace, EntityRayHit, FluidClipMode, RayHit,
};
// The C-ABI entry points are also callable from Rust so integration tests can
// pin the pointer/length contract against the checked API bit-for-bit.
#[doc(hidden)]
pub use ffi::{
    megu_interp_entities_batch, megu_interp_table_free, megu_interp_table_new,
    megu_sky_fog_eval, InterpEntityUpdate, InterpPoseOut, SkyFogInputC, SkyFogOutputC,
};
pub use registry::{BlockFacts, Registry};
pub use section::PalettedSection;

/// No-op world serialization guard for the shared `src/lighting.rs` unit tests
/// included via `light::owner` (the server binary supplies a real global mutex).
#[doc(hidden)]
pub fn world_guard() {}

pub const ABI_VERSION: u32 = 1;
/// The single vanilla release this kernel implements, sourced from the
/// `megu-core` target registry every crate shares.
pub const TARGET_VERSION: TargetVersion = TargetVersion::V1_21_1;
/// Numeric protocol version sent in handshakes, derived from
/// [`TARGET_VERSION`] so the constant cannot drift from the core registry.
pub const PROTOCOL: u32 = TARGET_VERSION.protocol() as u32;

/// The canonical metadata for [`TARGET_VERSION`]: release id, protocol,
/// `DataVersion`, pack formats and the Java floor, pinned in `megu-core`.
pub const fn version_meta() -> &'static VersionMeta {
    TARGET_VERSION.meta()
}
pub const SECTION_CELLS: usize = 4096;
/// Number of vanilla block states in the pinned 1.21.1 registry.
pub const STATE_COUNT: u32 = 26_684;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum Error {
    Null = 1,
    OutOfRange = 2,
    InvalidUtf8 = 3,
    InvalidState = 4,
    InvalidNbt = 5,
    NbtDepth = 6,
    ByteBudget = 7,
    InvalidGzip = 8,
    InvalidArgument = 9,
    BufferTooSmall = 10,
    QueryFailed = 11,
    Panic = 12,
    InvalidWire = 13,
    InvalidJson = 14,
    NotFound = 15,
}

fn nbt_error(error: &str) -> Error {
    match error {
        nbt::NBT_DEPTH_ERROR => Error::NbtDepth,
        _ => Error::InvalidNbt,
    }
}

pub fn nbt_read_named_validate(input: &[u8]) -> Result<(), Error> {
    nbt::read_named(input).map(|_| ()).map_err(nbt_error)
}

pub fn nbt_read_gzip_validate(input: &[u8], max_uncompressed: usize) -> Result<(), Error> {
    nbt_read_named_validate(&gzip::decode(input, max_uncompressed)?)
}

pub fn nbt_roundtrip_named(input: &[u8]) -> Result<Vec<u8>, Error> {
    let (name, value) = nbt::read_named(input).map_err(nbt_error)?;
    nbt::write_named(&name, &value).map_err(nbt_error)
}
