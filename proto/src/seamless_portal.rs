// SPDX-License-Identifier: LGPL-3.0-or-later
//! Phase 1 Seamless Dimension Transfer (`megu:portal_seamless_v1`, `MSP1`).
//!
//! A zero-dependency wire contract plus two sans-IO state machines that let a
//! supported client cross a dimension portal with **no "Loading Terrain"
//! black screen**: the server prefetches destination chunks into a standby
//! cache while the player is still approaching the portal, then commits the
//! dimension swap in a single frame while the atmosphere crossfades.
//!
//! The same frame also carries the *generic seamless gate*: one
//! dimension-agnostic gate record (rectangle, frame, destination transform)
//! plus destination chunk slices, so a vanilla Nether/End portal and a Twilight
//! Forest, Eternal Starlight or TofuCraft portal travel over the exact same
//! contract and render through the same camera math.
//!
//! ## `MSP1` wire shape
//!
//! Every packet is `b"MSP1"` + `version(1)` + `tag(1)` + a big-endian field
//! body. Dimension ids are `VarInt(len) + UTF-8` capped at 128 *bytes*;
//! every float must be finite; `prefetch_radius` is capped at
//! [`MAX_PREFETCH_RADIUS`] so a single portal can never request more than
//! `(2*3+1)^2 = 49` chunks — the standby cache is strictly RAM-bounded.
//! Wrong magic, wrong version, truncated bodies, trailing garbage, forged
//! lengths and non-finite floats all fail closed through
//! [`SeamlessPortalError`]; nothing panics on attacker-controlled input.
//!
//! * tag `0x01` [`SeamlessPortalPacket::PrefetchHint`] — S2C: player is
//!   within range of a portal; warm destination standby chunks in the
//!   background without disturbing the current world.
//! * tag `0x02` [`SeamlessPortalPacket::PrefetchCancel`] — S2C: player left
//!   the hysteresis band; release the standby prefetch cache.
//! * tag `0x03` [`SeamlessPortalPacket::CommitTransfer`] — S2C: swap the
//!   active dimension in one frame with preserved momentum and a smooth
//!   sky/fog crossfade.
//! * tag `0x04` [`SeamlessPortalPacket::PrefetchAck`] — C2S: how many
//!   destination chunks are hot in standby RAM.
//! * tag `0x05` [`SeamlessPortalPacket::RegisterGate`] — S2C: declare one
//!   [`SeamlessGateSpec`], the dimension-agnostic rectangle + frame +
//!   destination transform a client renders seamlessly.
//! * tag `0x06` [`SeamlessPortalPacket::RemoveGate`] — S2C: unregister a gate
//!   by id once its frame breaks or the portal closes.
//! * tag `0x07` [`SeamlessPortalPacket::PortalChunkSlice`] — S2C: one
//!   destination chunk slice streamed *through* a gate so the window view has
//!   geometry without a dimension transfer, bounded to
//!   [`MAX_PORTAL_CHUNK_SLICE_BYTES`].
//!
//! Tags `0x01`–`0x04` keep their original meaning and byte values; the
//! immersive-gate additions are strictly additive so a Phase-1 peer keeps
//! interoperating.
//!
//! ## Layers
//!
//! * [`PortalPrefetchHint`], [`SeamlessDimCommit`],
//!   [`encode_seamless_portal_packet`]/[`decode_seamless_portal_packet`] —
//!   the codec.
//! * [`resolve_portal_destination`] + [`enumerate_prefetch_chunks`] — the
//!   generic dimension/portal coordinate mapper (vanilla 1:8 nether scaling,
//!   the End platform, and arbitrary mod dimensions via
//!   [`PortalKind::Custom`]) and the nearest-first chunk planner.
//! * [`PortalProximityTracker`] — server-side tick-driven proximity gate
//!   with trigger/cancel hysteresis and a Vanilla-client fallback flag.
//! * [`SeamlessDimTransitionState`] — client-side standby-prefetch +
//!   crossfade state machine driving
//!   [`SeamlessDimTransitionState::blended_sky_and_fog`] and
//!   [`SeamlessDimTransitionState::should_suppress_loading_screen`].
//! * [`SeamlessGateSpec`] + [`portal_virtual_camera`] +
//!   [`oblique_clip_projection`] + [`cross_portal_step`] — the generic
//!   seamless gate: one dimension-agnostic wire spec (vanilla Nether/End and
//!   every mod portal share it) plus the exact destination-camera transform,
//!   the oblique near-plane projection that turns the gate rectangle into the
//!   clip plane at the projection's own depth scale, and the one-way
//!   walk-through detector.
//! * [`plan_recursive_portal_views`] — the bounded recursion planner: the
//!   stack of nested destination cameras a root camera sees through portals
//!   seen through portals, deepest-first so a renderer can draw inner before
//!   outer.
//! * [`EndArrivalComfortCurve`] + [`ClosingRiftEffect`] — the one-way End
//!   arrival settle (a damped, accessibility-aware ease onto the upright
//!   platform stance) and the closing spatial rift that seals the window
//!   behind a player who has just been carried through.
//! * [`raycast_through_portals`] + [`split_straddling_aabb`] — cross-portal
//!   geometry: a block-break / interact / arrow ray that keeps going through
//!   gate after gate with its distance preserved, and the two dimension-local
//!   halves of a box caught in a portal plane.
//!
//! Everything is tick/`Instant`-free on the server side: the tracker takes
//! `now_tick: u64` from the caller, so no `SystemTime` appears anywhere.

use std::collections::BTreeSet;
use std::fmt;

use crate::wire::{ProtoError, WireReader, WireWriter};

/// Plugin-message channel carrying `MSP1` packets.
pub const SEAMLESS_PORTAL_CHANNEL: &str = "megu:portal_seamless_v1";

/// Frame magic: `b"MSP1"`.
pub const SEAMLESS_PORTAL_MAGIC: [u8; 4] = *b"MSP1";

/// Wire version. Only `1` is defined; anything else fails closed.
pub const SEAMLESS_PORTAL_VERSION: u8 = 1;

/// Hard cap on `prefetch_radius`: at most `(2*3+1)^2 = 49` standby chunks
/// per portal, keeping client RAM strictly bounded.
pub const MAX_PREFETCH_RADIUS: u8 = 3;

/// Upper bound on a crossfade duration in milliseconds.
pub const MAX_CROSSFADE_MS: u16 = 1500;

/// Default crossfade duration when a commit does not specify one.
pub const DEFAULT_CROSSFADE_MS: u16 = 280;

/// Vanilla world border on X/Z; scaled portal coordinates clamp here.
pub const WORLD_BORDER_LIMIT: f64 = 29_999_872.0;

/// Fallback landing for End → Overworld transfers before the world's real
/// spawn point is resolved (world spawn is server state, not wire state).
pub const OVERWORLD_SPAWN_FALLBACK: [f64; 3] = [0.0, 64.0, 0.0];

/// Hard cap on a dimension id's *byte* length on the wire.
pub const MAX_DIM_ID_BYTES: usize = 128;

/// Hard cap on [`SeamlessGateSpec::max_recursion`]: every extra level is a
/// full destination render pass, so a gate may request at most eight.
pub const MAX_GATE_RECURSION: u8 = 8;

/// Default [`SeamlessGateSpec::max_recursion`] for a freshly registered gate:
/// one nested destination view (the gate itself seen through a gate).
pub const DEFAULT_GATE_MAX_RECURSION: u8 = 1;

/// Hard cap on a gate rectangle's half extents, in blocks. A 64-block-tall
/// gate is already far past anything vanilla or a dimension mod ships.
pub const MAX_GATE_HALF_EXTENT: f32 = 32.0;

/// Hard cap on [`SeamlessGateSpec::scale_ratio`] (source gate size →
/// destination gate size). Vanilla's 1:8 nether *coordinate* scale is a
/// separate concern owned by [`resolve_portal_destination`].
pub const MAX_GATE_SCALE_RATIO: f32 = 4096.0;

/// Hard cap on one [`SeamlessPortalPacket::PortalChunkSlice`] payload, in
/// bytes. A single section/border slice of a destination chunk is well under
/// this; a forged length can never trigger a larger allocation.
pub const MAX_PORTAL_CHUNK_SLICE_BYTES: usize = 64 * 1024;

/// Length under which a gate axis is treated as degenerate, so the frame
/// builder falls back to a canonical orthonormal basis instead of dividing by
/// (almost) zero.
const GATE_EPSILON: f32 = 1e-6;

/// The world's up axis, used only as a last-resort right-vector hint when a
/// gate supplies neither `source_right` nor `source_up` information.
const GATE_WORLD_UP: [f32; 3] = [0.0, 1.0, 0.0];

/// Packet discriminants inside the `MSP1` frame.
const TAG_PREFETCH_HINT: u8 = 0x01;
const TAG_PREFETCH_CANCEL: u8 = 0x02;
const TAG_COMMIT_TRANSFER: u8 = 0x03;
const TAG_PREFETCH_ACK: u8 = 0x04;
const TAG_REGISTER_GATE: u8 = 0x05;
const TAG_REMOVE_GATE: u8 = 0x06;
const TAG_PORTAL_CHUNK_SLICE: u8 = 0x07;

/// Every failure the `MSP1` codec or helpers can produce. Wire-level
/// truncation/UTF-8/length failures surface as [`Self::Wire`]; everything
/// semantic to this protocol has its own variant.
#[derive(Clone, Debug, PartialEq)]
pub enum SeamlessPortalError {
    /// Frame did not start with `b"MSP1"`.
    BadMagic,
    /// Frame version byte was not [`SEAMLESS_PORTAL_VERSION`].
    UnsupportedVersion(u8),
    /// Packet tag byte has no defined meaning.
    UnknownTag(u8),
    /// A float field decoded to `NaN` or an infinity.
    NonFiniteFloat(&'static str),
    /// `target_dim_id` exceeded [`MAX_DIM_ID_BYTES`] bytes.
    DimIdTooLong { bytes: usize, max: usize },
    /// `prefetch_radius` exceeded [`MAX_PREFETCH_RADIUS`].
    RadiusOutOfBounds { radius: u8, max: u8 },
    /// An immersive-gate field decoded outside its documented bound.
    GateFieldOutOfBounds { field: &'static str },
    /// A [`PortalChunkPayload`] was larger than
    /// [`MAX_PORTAL_CHUNK_SLICE_BYTES`].
    ChunkPayloadTooLarge { bytes: usize, max: usize },
    /// Low-level wire failure (truncation, bad UTF-8, forged lengths).
    Wire(ProtoError),
}

impl fmt::Display for SeamlessPortalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadMagic => write!(f, "bad MSP1 magic"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported MSP1 version {v}"),
            Self::UnknownTag(t) => write!(f, "unknown MSP1 packet tag {t:#04x}"),
            Self::NonFiniteFloat(field) => write!(f, "non-finite float in {field}"),
            Self::DimIdTooLong { bytes, max } => {
                write!(f, "dimension id of {bytes} bytes exceeds {max}")
            }
            Self::RadiusOutOfBounds { radius, max } => {
                write!(f, "prefetch radius {radius} exceeds {max}")
            }
            Self::GateFieldOutOfBounds { field } => {
                write!(f, "seamless gate field {field} is out of bounds")
            }
            Self::ChunkPayloadTooLarge { bytes, max } => {
                write!(f, "portal chunk slice payload of {bytes} bytes exceeds {max}")
            }
            Self::Wire(e) => write!(f, "wire error: {e}"),
        }
    }
}

impl std::error::Error for SeamlessPortalError {}

impl From<ProtoError> for SeamlessPortalError {
    fn from(e: ProtoError) -> Self {
        Self::Wire(e)
    }
}

/// S2C hint sent when a player approaches a portal: warm the destination
/// dimension's standby chunks in the background without disturbing the
/// current world.
#[derive(Clone, Debug, PartialEq)]
pub struct PortalPrefetchHint {
    /// Correlates hint → cancel → commit → ack for one approach.
    pub transfer_id: u64,
    /// Destination dimension id (e.g. `"minecraft:the_nether"`).
    pub target_dim_id: String,
    /// Destination chunk the player will land in — prefetched FIRST.
    pub target_center_chunk: [i32; 2],
    /// Chunk prefetch radius, capped at [`MAX_PREFETCH_RADIUS`].
    pub prefetch_radius: u8,
    /// Portal block position in the source dimension.
    pub portal_pos: [f64; 3],
    /// Intended spawn point in the destination dimension.
    pub target_spawn: [f64; 3],
    pub target_yaw: f32,
    pub target_pitch: f32,
    /// Destination sky color, used for the commit crossfade.
    pub target_sky_rgb: [f32; 3],
    /// Destination fog color, used for the commit crossfade.
    pub target_fog_rgb: [f32; 3],
}

/// S2C commit: swap the active dimension in a single frame, preserving
/// momentum and crossfading the atmosphere — zero "Loading Terrain" screen.
#[derive(Clone, Debug, PartialEq)]
pub struct SeamlessDimCommit {
    pub transfer_id: u64,
    pub target_dim_id: String,
    /// Landing position in the destination dimension.
    pub landing_pos: [f64; 3],
    /// Landing velocity; combined with `keep_momentum` for momentum carry.
    pub landing_vel: [f32; 3],
    pub landing_yaw: f32,
    pub landing_pitch: f32,
    /// Crossfade duration in milliseconds, capped at [`MAX_CROSSFADE_MS`].
    pub crossfade_ms: u16,
    /// Whether horizontal momentum carries through the portal.
    pub keep_momentum: bool,
}

/// One seamless gate, dimension-agnostic by construction: the same wire
/// record describes a vanilla nether portal, a Twilight Forest pool portal, an
/// Eternal Starlight / Aether frame and a TofuCraft interact pad, so every
/// portal in the game shares one codec, one camera transform and one
/// walk-through detector.
///
/// The source gate is the rectangle in `source_dim` centred at
/// [`Self::source_center`], spanned by `source_right`/`source_up` (half extents
/// [`Self::half_width`]/[`Self::half_height`]) and facing
/// `source_normal`: the "front" is the `+normal` side, which is where a player
/// stands before walking in. `target_center`/`target_normal` describe the
/// corresponding rectangle in `target_dim`; `yaw_delta_deg` carries the
/// in-plane rotation between the two frames and `scale_ratio` the size ratio
/// (source half extents × `scale_ratio` = destination half extents).
///
/// Wire bounds: ids ≤ [`MAX_DIM_ID_BYTES`], every float finite, half extents
/// in `0.0..=`[`MAX_GATE_HALF_EXTENT`], `yaw_delta_deg` in `-360.0..=360.0`,
/// `scale_ratio` in `0.0..=`[`MAX_GATE_SCALE_RATIO`] (exclusive of 0) and
/// `max_recursion` ≤ [`MAX_GATE_RECURSION`].
#[derive(Clone, Debug, PartialEq)]
pub struct SeamlessGateSpec {
    /// Stable gate identity; [`SeamlessPortalPacket::RemoveGate`] and
    /// [`SeamlessPortalPacket::PortalChunkSlice`] address it.
    pub gate_id: u64,
    /// Dimension the rectangle lives in (`"minecraft:overworld"`, …).
    pub source_dim: String,
    /// Dimension seen through the rectangle.
    pub target_dim: String,
    /// Rectangle centre in `source_dim`.
    pub source_center: [f64; 3],
    /// Unit plane normal in `source_dim`; `+normal` is the approaching side.
    pub source_normal: [f32; 3],
    /// Unit in-plane axis; `source_right × source_up == source_normal`.
    pub source_right: [f32; 3],
    /// Unit in-plane axis pointing at the top of the rectangle.
    pub source_up: [f32; 3],
    /// Half the rectangle's width, in blocks.
    pub half_width: f32,
    /// Half the rectangle's height, in blocks.
    pub half_height: f32,
    /// Rectangle centre in `target_dim`.
    pub target_center: [f64; 3],
    /// Unit plane normal of the destination rectangle.
    pub target_normal: [f32; 3],
    /// In-plane rotation from the source frame to the destination frame, in
    /// degrees about the world `+Y` axis; also the yaw the player gains when
    /// walking through (a proper rotation — a person is never mirrored).
    pub yaw_delta_deg: f32,
    /// Destination size / source size. `1.0` keeps the rectangle identical.
    pub scale_ratio: f32,
    /// Nested destination views this gate may render, capped at
    /// [`MAX_GATE_RECURSION`].
    pub max_recursion: u8,
}

impl SeamlessGateSpec {
    /// A gate on the canonical `+Z` frame with unit half extents and the
    /// identity destination transform: the destination faces the same way, no
    /// yaw change, no scaling, one recursion level. Built-in profiles and the
    /// mod adapter start here and override the frame, size and destination from
    /// the portal shape they actually detected.
    pub fn new(
        gate_id: u64,
        source_dim: impl Into<String>,
        target_dim: impl Into<String>,
        source_center: [f64; 3],
        target_center: [f64; 3],
    ) -> Self {
        Self {
            gate_id,
            source_dim: source_dim.into(),
            target_dim: target_dim.into(),
            source_center,
            source_normal: [0.0, 0.0, 1.0],
            source_right: [1.0, 0.0, 0.0],
            source_up: [0.0, 1.0, 0.0],
            half_width: 1.0,
            half_height: 1.0,
            target_center,
            target_normal: [0.0, 0.0, 1.0],
            yaw_delta_deg: 0.0,
            scale_ratio: 1.0,
            max_recursion: DEFAULT_GATE_MAX_RECURSION,
        }
    }

    /// Sanitized, orthonormal source frame of this gate.
    pub fn source_frame(&self) -> GateFrame {
        let (right, up, normal) = orthonormal_gate_axes(
            sanitize_f32x3(self.source_normal),
            sanitize_f32x3(self.source_right),
            sanitize_f32x3(self.source_up),
        );
        GateFrame {
            center: sanitize_f64x3(self.source_center),
            right,
            up,
            normal,
            half_width: sanitize_half_extent(self.half_width),
            half_height: sanitize_half_extent(self.half_height),
        }
    }

    /// Sanitized destination frame: `target_center` + `target_normal` with the
    /// in-plane roll carried by `yaw_delta_deg` and the extents scaled by
    /// `scale_ratio`.
    pub fn destination_frame(&self) -> GateFrame {
        let source = self.source_frame();
        let yaw = sanitize_yaw_delta(self.yaw_delta_deg);
        let scale = sanitize_scale_ratio(self.scale_ratio);
        let (right, up, normal) = orthonormal_gate_axes(
            sanitize_f32x3(self.target_normal),
            rotate_y_deg(source.right, yaw),
            rotate_y_deg(source.up, yaw),
        );
        GateFrame {
            center: sanitize_f64x3(self.target_center),
            right,
            up,
            normal,
            half_width: sanitize_half_extent(source.half_width * scale),
            half_height: sanitize_half_extent(source.half_height * scale),
        }
    }

    /// Every bound this spec must satisfy before a server registers it: ids
    /// non-empty and within [`MAX_DIM_ID_BYTES`], all floats finite, extents
    /// inside [`MAX_GATE_HALF_EXTENT`], `yaw_delta_deg` inside `±360`,
    /// `scale_ratio` in `0 < r ≤` [`MAX_GATE_SCALE_RATIO`], `max_recursion` ≤
    /// [`MAX_GATE_RECURSION`], and a non-degenerate source basis.
    ///
    /// The encoder repairs what it can (it substitutes a canonical basis for a
    /// degenerate one), so this is the *pre-flight* check a server runs before
    /// registering a gate — a rejected spec is a broken portal shape, never a
    /// silent visual fallback.
    pub fn validate(&self) -> Result<(), SeamlessPortalError> {
        if self.source_dim.is_empty() || self.source_dim.len() > MAX_DIM_ID_BYTES {
            return Err(SeamlessPortalError::GateFieldOutOfBounds {
                field: "source_dim",
            });
        }
        if self.target_dim.is_empty() || self.target_dim.len() > MAX_DIM_ID_BYTES {
            return Err(SeamlessPortalError::GateFieldOutOfBounds {
                field: "target_dim",
            });
        }
        for (field, v) in [
            ("source_center", self.source_center[0]),
            ("source_center", self.source_center[1]),
            ("source_center", self.source_center[2]),
            ("target_center", self.target_center[0]),
            ("target_center", self.target_center[1]),
            ("target_center", self.target_center[2]),
        ] {
            if !v.is_finite() {
                return Err(SeamlessPortalError::NonFiniteFloat(field));
            }
        }
        for (field, v) in [
            ("source_normal", self.source_normal),
            ("source_right", self.source_right),
            ("source_up", self.source_up),
            ("target_normal", self.target_normal),
        ] {
            if !all_finite3(v) {
                return Err(SeamlessPortalError::NonFiniteFloat(field));
            }
        }
        for (field, axis) in [
            ("source_normal", self.source_normal),
            ("source_right", self.source_right),
            ("source_up", self.source_up),
            ("target_normal", self.target_normal),
        ] {
            if len3(axis) <= GATE_EPSILON {
                return Err(SeamlessPortalError::GateFieldOutOfBounds { field });
            }
        }
        for (field, v) in [
            ("half_width", self.half_width),
            ("half_height", self.half_height),
        ] {
            if !v.is_finite() || !(0.0..=MAX_GATE_HALF_EXTENT).contains(&v) {
                return Err(SeamlessPortalError::GateFieldOutOfBounds { field });
            }
        }
        if !self.yaw_delta_deg.is_finite() || self.yaw_delta_deg.abs() > 360.0 {
            return Err(SeamlessPortalError::GateFieldOutOfBounds {
                field: "yaw_delta_deg",
            });
        }
        if !self.scale_ratio.is_finite()
            || self.scale_ratio <= 0.0
            || self.scale_ratio > MAX_GATE_SCALE_RATIO
        {
            return Err(SeamlessPortalError::GateFieldOutOfBounds {
                field: "scale_ratio",
            });
        }
        if self.max_recursion > MAX_GATE_RECURSION {
            return Err(SeamlessPortalError::GateFieldOutOfBounds {
                field: "max_recursion",
            });
        }
        Ok(())
    }
}

/// An orthonormal gate frame in one dimension's coordinates: the rectangle a
/// player walks through, plus its half extents.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GateFrame {
    /// Rectangle centre.
    pub center: [f64; 3],
    /// Unit in-plane axis; `right × up == normal`.
    pub right: [f32; 3],
    /// Unit in-plane axis pointing at the top of the rectangle.
    pub up: [f32; 3],
    /// Unit plane normal; `+normal` is the front of the gate.
    pub normal: [f32; 3],
    pub half_width: f32,
    pub half_height: f32,
}

impl GateFrame {
    /// Frame from raw parts, `right`/`up`/`normal` orthonormalized.
    pub fn new(
        center: [f64; 3],
        normal: [f32; 3],
        right: [f32; 3],
        up: [f32; 3],
        half_width: f32,
        half_height: f32,
    ) -> Self {
        let (right, up, normal) = orthonormal_gate_axes(normal, right, up);
        Self {
            center,
            right,
            up,
            normal,
            half_width,
            half_height,
        }
    }

    /// Signed distance of `pos` from the gate plane: positive in front.
    pub fn signed_distance(&self, pos: [f64; 3]) -> f64 {
        dot_pos_dir(sub_pos(pos, self.center), self.normal)
    }

    /// Gate-local `[right, up, normal]` offsets of `pos`.
    pub fn local(&self, pos: [f64; 3]) -> [f64; 3] {
        let rel = sub_pos(pos, self.center);
        [
            dot_pos_dir(rel, self.right),
            dot_pos_dir(rel, self.up),
            dot_pos_dir(rel, self.normal),
        ]
    }

    /// Whether in-plane offsets are inside the rectangle (edges inclusive).
    pub fn contains_local(&self, right_offset: f64, up_offset: f64) -> bool {
        right_offset.abs() <= f64::from(self.half_width)
            && up_offset.abs() <= f64::from(self.half_height)
    }
}

/// A bounded [`SeamlessPortalPacket::PortalChunkSlice`] payload.
///
/// The bytes are a caller-owned opaque chunk slice (palette, biome and
/// block-entity bytes for one chunk), so the wire layer never interprets them
/// and never truncates them: an over-size payload is refused at construction
/// ([`Self::new`]) and by the decoder's length bound
/// ([`SeamlessPortalError::Wire`] with `LengthOutOfBounds`). Silently cutting a
/// chunk payload in half would ship corrupt geometry, which is why this is a
/// newtype instead of a bare `Vec<u8>`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PortalChunkPayload(Vec<u8>);

impl PortalChunkPayload {
    /// Empty payload (a slice that only carries structure so far).
    pub fn empty() -> Self {
        Self(Vec::new())
    }

    /// Wrap an opaque chunk slice, refusing anything above
    /// [`MAX_PORTAL_CHUNK_SLICE_BYTES`].
    pub fn new(bytes: Vec<u8>) -> Result<Self, SeamlessPortalError> {
        if bytes.len() > MAX_PORTAL_CHUNK_SLICE_BYTES {
            return Err(SeamlessPortalError::ChunkPayloadTooLarge {
                bytes: bytes.len(),
                max: MAX_PORTAL_CHUNK_SLICE_BYTES,
            });
        }
        Ok(Self(bytes))
    }

    /// The opaque payload bytes.
    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }

    /// Payload length in bytes.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the slice carries no bytes yet.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The payload bytes, by value.
    pub fn into_vec(self) -> Vec<u8> {
        self.0
    }
}

impl AsRef<[u8]> for PortalChunkPayload {
    fn as_ref(&self) -> &[u8] {
        self.as_slice()
    }
}

impl TryFrom<Vec<u8>> for PortalChunkPayload {
    type Error = SeamlessPortalError;

    fn try_from(value: Vec<u8>) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

/// The `MSP1` packet variants. Direction is implied by the variant:
/// hints/cancels/commits/gates/slices are S2C, acks are C2S.
///
/// Tags `0x01`–`0x04` are frozen from Phase 1; `0x05`–`0x07` are the additive
/// immersive-gate family.
#[derive(Clone, Debug, PartialEq)]
pub enum SeamlessPortalPacket {
    PrefetchHint(PortalPrefetchHint),
    PrefetchCancel {
        /// The [`PortalPrefetchHint::transfer_id`] being released.
        transfer_id: u64,
    },
    CommitTransfer(SeamlessDimCommit),
    PrefetchAck {
        transfer_id: u64,
        ready_chunks: u16,
        total_chunks: u16,
    },
    /// S2C: declare (or replace) one seamless gate.
    RegisterGate(SeamlessGateSpec),
    /// S2C: drop a gate whose frame broke or whose portal closed.
    RemoveGate {
        /// [`SeamlessGateSpec::gate_id`] being released.
        gate_id: u64,
    },
    /// S2C: one destination chunk slice streamed through a gate so the window
    /// view is complete without a dimension transfer.
    PortalChunkSlice {
        /// Gate this slice is visible through.
        gate_id: u64,
        /// Dimension the chunk lives in.
        dim_id: String,
        cx: i32,
        cz: i32,
        /// Opaque chunk bytes, bounded by [`MAX_PORTAL_CHUNK_SLICE_BYTES`].
        chunk_payload: PortalChunkPayload,
    },
}

// ---------------------------------------------------------------------------
// Vector helpers (gate frames only; everything here is fail-closed)
// ---------------------------------------------------------------------------

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn len3(v: [f32; 3]) -> f32 {
    dot3(v, v).max(0.0).sqrt()
}

fn normalize3_or(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let len = len3(v);
    if !len.is_finite() || len <= GATE_EPSILON {
        fallback
    } else {
        [v[0] / len, v[1] / len, v[2] / len]
    }
}

/// Right-handed rotation of `v` about the world `+Y` axis by `deg` degrees.
fn rotate_y_deg(v: [f32; 3], deg: f32) -> [f32; 3] {
    let rad = deg.to_radians();
    let (sin, cos) = (rad.sin(), rad.cos());
    [v[0] * cos + v[2] * sin, v[1], -v[0] * sin + v[2] * cos]
}

fn sub_pos(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// Dot product of a world position and a unit direction.
fn dot_pos_dir(pos: [f64; 3], dir: [f32; 3]) -> f64 {
    pos[0] * f64::from(dir[0]) + pos[1] * f64::from(dir[1]) + pos[2] * f64::from(dir[2])
}

/// Orthonormal `(right, up, normal)` basis from a gate's declared axes.
///
/// `normal` is authoritative; `right` is the hint projected into the plane;
/// `up` is only consulted when the right hint is degenerate, and the world up
/// axis is the last resort. Every step falls back instead of dividing by a
/// near-zero length, so a malformed gate renders as a canonical `+Z` rectangle
/// rather than producing NaN view matrices. [`SeamlessGateSpec::validate`]
/// reports such a gate so the server can refuse to register it.
fn orthonormal_gate_axes(
    normal: [f32; 3],
    right_hint: [f32; 3],
    up_hint: [f32; 3],
) -> ([f32; 3], [f32; 3], [f32; 3]) {
    let n = normalize3_or(normal, [0.0, 0.0, 1.0]);
    let projected = [
        right_hint[0] - n[0] * dot3(right_hint, n),
        right_hint[1] - n[1] * dot3(right_hint, n),
        right_hint[2] - n[2] * dot3(right_hint, n),
    ];
    let mut right = projected;
    if len3(right) <= GATE_EPSILON {
        right = cross3(up_hint, n);
    }
    if len3(right) <= GATE_EPSILON {
        right = cross3(GATE_WORLD_UP, n);
    }
    let right = normalize3_or(right, [1.0, 0.0, 0.0]);
    let up = normalize3_or(cross3(n, right), [0.0, 1.0, 0.0]);
    (right, up, n)
}

/// Right-handed orthonormal `(right, up)` axes for a unit `forward` vector and
/// an `up_hint` vector, guaranteeing `right × up == -forward`
/// (`det([right, up, -forward]) == +1`) even when `up_hint` is degenerate or
/// collinear with `forward`.
fn orthonormal_camera_axes(forward: [f32; 3], up_hint: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let mut right = cross3(forward, up_hint);
    if len3(right) <= GATE_EPSILON {
        let fallback_up = if forward[1].abs() < 0.9 {
            GATE_WORLD_UP
        } else {
            [0.0, 0.0, 1.0]
        };
        right = cross3(forward, fallback_up);
    }
    let right = normalize3_or(right, [1.0, 0.0, 0.0]);
    let up = normalize3_or(cross3(right, forward), [0.0, 1.0, 0.0]);
    (right, up)
}

/// Rigid (`det = +1`) portal rotation of a free vector (forward/up/velocity)
/// from `from`'s frame into `to`'s frame.
///
/// Both `GateFrame` bases are right-handed orthonormal (`right × up == normal`,
/// `det = +1`). Negating both the lateral (`right`) and depth (`normal`) axes
/// applies `D · diag(-1, +1, -1) · S^T ∈ SO(3)`, which has determinant `+1`:
/// walking into `-from.normal` emerges along `+to.normal` while preserving
/// right-handedness and backface winding across every portal facing pair.
fn gate_direction_to_destination(from: &GateFrame, to: &GateFrame, dir: [f32; 3]) -> [f32; 3] {
    let a = dot3(dir, from.right);
    let b = dot3(dir, from.up);
    let c = dot3(dir, from.normal);
    [
        -a * to.right[0] + b * to.up[0] - c * to.normal[0],
        -a * to.right[1] + b * to.up[1] - c * to.normal[1],
        -a * to.right[2] + b * to.up[2] - c * to.normal[2],
    ]
}

/// `point` re-expressed in `to`'s frame from `from`'s via the rigid (`det = +1`)
/// portal rotation `D · diag(-1, +1, -1) · S^T`, scaled by `scale`.
fn gate_point_to_destination(
    from: &GateFrame,
    to: &GateFrame,
    point: [f64; 3],
    scale: f64,
) -> [f64; 3] {
    let [u, v, w] = from.local(point);
    let mut out = to.center;
    for (axis, component) in out.iter_mut().enumerate() {
        *component += scale
            * (-u * f64::from(to.right[axis]) + v * f64::from(to.up[axis])
                - w * f64::from(to.normal[axis]));
    }
    out
}

// ---------------------------------------------------------------------------
// Codec
// ---------------------------------------------------------------------------

fn sanitize_f64(v: f64) -> f64 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

fn sanitize_f32(v: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

fn sanitize_f64x3(v: [f64; 3]) -> [f64; 3] {
    [sanitize_f64(v[0]), sanitize_f64(v[1]), sanitize_f64(v[2])]
}

fn sanitize_f32x3(v: [f32; 3]) -> [f32; 3] {
    [sanitize_f32(v[0]), sanitize_f32(v[1]), sanitize_f32(v[2])]
}

/// Clamp a gate half extent into `0.0..=`[`MAX_GATE_HALF_EXTENT`]; a
/// non-finite extent becomes 0.0 (a point gate) rather than poisoning the
/// rectangle.
fn sanitize_half_extent(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, MAX_GATE_HALF_EXTENT)
    } else {
        0.0
    }
}

/// Clamp a gate yaw delta into `-360.0..=360.0` degrees.
fn sanitize_yaw_delta(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(-360.0, 360.0)
    } else {
        0.0
    }
}

/// Positive, finite, bounded gate scale ratio; degenerate input becomes `1.0`
/// (identical gate on both sides) instead of a collapsed or infinite portal.
fn sanitize_scale_ratio(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 {
        v.min(MAX_GATE_SCALE_RATIO)
    } else {
        1.0
    }
}

fn all_finite3(v: [f32; 3]) -> bool {
    v.iter().all(|x| x.is_finite())
}

/// Truncate `s` to at most [`MAX_DIM_ID_BYTES`] bytes on a UTF-8 boundary so
/// encoding can never produce a packet the decoder would reject.
fn sanitize_dim_id(s: &str) -> &str {
    if s.len() <= MAX_DIM_ID_BYTES {
        return s;
    }
    let mut end = MAX_DIM_ID_BYTES;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn write_dim_id(w: &mut WireWriter, s: &str) {
    w.write_bytes(s.as_bytes());
}

fn write_f64x3(w: &mut WireWriter, v: [f64; 3]) {
    for x in v {
        w.write_f64(sanitize_f64(x));
    }
}

fn write_f32x3(w: &mut WireWriter, v: [f32; 3]) {
    for x in v {
        w.write_f32(sanitize_f32(x));
    }
}

fn read_f64_checked(r: &mut WireReader<'_>, field: &'static str) -> Result<f64, SeamlessPortalError> {
    let v = r.read_f64()?;
    if v.is_finite() {
        Ok(v)
    } else {
        Err(SeamlessPortalError::NonFiniteFloat(field))
    }
}

fn read_f32_checked(r: &mut WireReader<'_>, field: &'static str) -> Result<f32, SeamlessPortalError> {
    let v = r.read_f32()?;
    if v.is_finite() {
        Ok(v)
    } else {
        Err(SeamlessPortalError::NonFiniteFloat(field))
    }
}

fn read_f64x3(r: &mut WireReader<'_>, field: &'static str) -> Result<[f64; 3], SeamlessPortalError> {
    Ok([
        read_f64_checked(r, field)?,
        read_f64_checked(r, field)?,
        read_f64_checked(r, field)?,
    ])
}

fn read_f32x3(r: &mut WireReader<'_>, field: &'static str) -> Result<[f32; 3], SeamlessPortalError> {
    Ok([
        read_f32_checked(r, field)?,
        read_f32_checked(r, field)?,
        read_f32_checked(r, field)?,
    ])
}

fn read_dim_id(r: &mut WireReader<'_>) -> Result<String, SeamlessPortalError> {
    let raw = r.read_bytes(MAX_DIM_ID_BYTES)?;
    let text = std::str::from_utf8(raw).map_err(|_| ProtoError::InvalidUtf8)?;
    Ok(text.to_owned())
}

fn encode_prefetch_hint(w: &mut WireWriter, h: &PortalPrefetchHint) {
    w.write_u64(h.transfer_id);
    write_dim_id(w, sanitize_dim_id(&h.target_dim_id));
    w.write_i32(h.target_center_chunk[0]);
    w.write_i32(h.target_center_chunk[1]);
    w.write_u8(h.prefetch_radius.min(MAX_PREFETCH_RADIUS));
    write_f64x3(w, sanitize_f64x3(h.portal_pos));
    write_f64x3(w, sanitize_f64x3(h.target_spawn));
    w.write_f32(sanitize_f32(h.target_yaw));
    w.write_f32(sanitize_f32(h.target_pitch));
    write_f32x3(w, sanitize_f32x3(h.target_sky_rgb));
    write_f32x3(w, sanitize_f32x3(h.target_fog_rgb));
}

fn decode_prefetch_hint(r: &mut WireReader<'_>) -> Result<PortalPrefetchHint, SeamlessPortalError> {
    let transfer_id = r.read_u64()?;
    let target_dim_id = read_dim_id(r)?;
    let target_center_chunk = [r.read_i32()?, r.read_i32()?];
    let prefetch_radius = r.read_u8()?;
    if prefetch_radius > MAX_PREFETCH_RADIUS {
        return Err(SeamlessPortalError::RadiusOutOfBounds {
            radius: prefetch_radius,
            max: MAX_PREFETCH_RADIUS,
        });
    }
    let portal_pos = read_f64x3(r, "portal_pos")?;
    let target_spawn = read_f64x3(r, "target_spawn")?;
    let target_yaw = read_f32_checked(r, "target_yaw")?;
    let target_pitch = read_f32_checked(r, "target_pitch")?;
    let target_sky_rgb = read_f32x3(r, "target_sky_rgb")?;
    let target_fog_rgb = read_f32x3(r, "target_fog_rgb")?;
    Ok(PortalPrefetchHint {
        transfer_id,
        target_dim_id,
        target_center_chunk,
        prefetch_radius,
        portal_pos,
        target_spawn,
        target_yaw,
        target_pitch,
        target_sky_rgb,
        target_fog_rgb,
    })
}

fn encode_commit(w: &mut WireWriter, c: &SeamlessDimCommit) {
    w.write_u64(c.transfer_id);
    write_dim_id(w, sanitize_dim_id(&c.target_dim_id));
    write_f64x3(w, sanitize_f64x3(c.landing_pos));
    write_f32x3(w, sanitize_f32x3(c.landing_vel));
    w.write_f32(sanitize_f32(c.landing_yaw));
    w.write_f32(sanitize_f32(c.landing_pitch));
    w.write_u16(c.crossfade_ms.min(MAX_CROSSFADE_MS));
    w.write_bool(c.keep_momentum);
}

fn decode_commit(r: &mut WireReader<'_>) -> Result<SeamlessDimCommit, SeamlessPortalError> {
    let transfer_id = r.read_u64()?;
    let target_dim_id = read_dim_id(r)?;
    let landing_pos = read_f64x3(r, "landing_pos")?;
    let landing_vel = read_f32x3(r, "landing_vel")?;
    let landing_yaw = read_f32_checked(r, "landing_yaw")?;
    let landing_pitch = read_f32_checked(r, "landing_pitch")?;
    let crossfade_ms = r.read_u16()?;
    let keep_momentum = r.read_bool()?;
    Ok(SeamlessDimCommit {
        transfer_id,
        target_dim_id,
        landing_pos,
        landing_vel,
        landing_yaw,
        landing_pitch,
        crossfade_ms,
        keep_momentum,
    })
}

fn encode_gate(w: &mut WireWriter, g: &SeamlessGateSpec) {
    w.write_u64(g.gate_id);
    write_dim_id(w, sanitize_dim_id(&g.source_dim));
    write_dim_id(w, sanitize_dim_id(&g.target_dim));
    write_f64x3(w, sanitize_f64x3(g.source_center));
    let normal = sanitize_f32x3(g.source_normal);
    let right = sanitize_f32x3(g.source_right);
    let up = sanitize_f32x3(g.source_up);
    let (normal, right, up) =
        if len3(normal) <= GATE_EPSILON || len3(right) <= GATE_EPSILON || len3(up) <= GATE_EPSILON {
            // No usable plane: emit the canonical +Z frame instead of a
            // rectangle the decoder could not orient at all.
            ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0])
        } else {
            (normal, right, up)
        };
    write_f32x3(w, normal);
    write_f32x3(w, right);
    write_f32x3(w, up);
    w.write_f32(sanitize_half_extent(g.half_width));
    w.write_f32(sanitize_half_extent(g.half_height));
    write_f64x3(w, sanitize_f64x3(g.target_center));
    let target_normal = sanitize_f32x3(g.target_normal);
    let target_normal = if len3(target_normal) <= GATE_EPSILON {
        [0.0, 0.0, 1.0]
    } else {
        target_normal
    };
    write_f32x3(w, target_normal);
    w.write_f32(sanitize_yaw_delta(g.yaw_delta_deg));
    w.write_f32(sanitize_scale_ratio(g.scale_ratio));
    w.write_u8(g.max_recursion.min(MAX_GATE_RECURSION));
}

fn decode_gate(r: &mut WireReader<'_>) -> Result<SeamlessGateSpec, SeamlessPortalError> {
    let gate_id = r.read_u64()?;
    let source_dim = read_dim_id(r)?;
    let target_dim = read_dim_id(r)?;
    let source_center = read_f64x3(r, "source_center")?;
    let source_normal = read_f32x3(r, "source_normal")?;
    let source_right = read_f32x3(r, "source_right")?;
    let source_up = read_f32x3(r, "source_up")?;
    // A gate with no usable plane is rejected rather than rendered against a
    // silently substituted canonical frame: [`SeamlessGateSpec::validate`]
    // reports the same thing, and the encoder repairs a degenerate basis before
    // it ever reaches this point.
    for (field, axis) in [
        ("source_normal", source_normal),
        ("source_right", source_right),
        ("source_up", source_up),
    ] {
        if len3(axis) <= GATE_EPSILON {
            return Err(SeamlessPortalError::GateFieldOutOfBounds { field });
        }
    }
    let half_width = read_f32_checked(r, "half_width")?;
    if !(0.0..=MAX_GATE_HALF_EXTENT).contains(&half_width) {
        return Err(SeamlessPortalError::GateFieldOutOfBounds {
            field: "half_width",
        });
    }
    let half_height = read_f32_checked(r, "half_height")?;
    if !(0.0..=MAX_GATE_HALF_EXTENT).contains(&half_height) {
        return Err(SeamlessPortalError::GateFieldOutOfBounds {
            field: "half_height",
        });
    }
    let target_center = read_f64x3(r, "target_center")?;
    let target_normal = read_f32x3(r, "target_normal")?;
    if len3(target_normal) <= GATE_EPSILON {
        return Err(SeamlessPortalError::GateFieldOutOfBounds {
            field: "target_normal",
        });
    }
    let yaw_delta_deg = read_f32_checked(r, "yaw_delta_deg")?;
    if yaw_delta_deg.abs() > 360.0 {
        return Err(SeamlessPortalError::GateFieldOutOfBounds {
            field: "yaw_delta_deg",
        });
    }
    let scale_ratio = read_f32_checked(r, "scale_ratio")?;
    if scale_ratio <= 0.0 || scale_ratio > MAX_GATE_SCALE_RATIO {
        return Err(SeamlessPortalError::GateFieldOutOfBounds {
            field: "scale_ratio",
        });
    }
    let max_recursion = r.read_u8()?;
    if max_recursion > MAX_GATE_RECURSION {
        return Err(SeamlessPortalError::GateFieldOutOfBounds {
            field: "max_recursion",
        });
    }
    Ok(SeamlessGateSpec {
        gate_id,
        source_dim,
        target_dim,
        source_center,
        source_normal,
        source_right,
        source_up,
        half_width,
        half_height,
        target_center,
        target_normal,
        yaw_delta_deg,
        scale_ratio,
        max_recursion,
    })
}

fn encode_portal_chunk_slice(
    w: &mut WireWriter,
    gate_id: u64,
    dim_id: &str,
    cx: i32,
    cz: i32,
    payload: &PortalChunkPayload,
) {
    w.write_u64(gate_id);
    write_dim_id(w, sanitize_dim_id(dim_id));
    w.write_i32(cx);
    w.write_i32(cz);
    // The newtype already bounds the payload, so this write is exact.
    w.write_bytes(payload.as_slice());
}

fn decode_portal_chunk_slice(
    r: &mut WireReader<'_>,
) -> Result<SeamlessPortalPacket, SeamlessPortalError> {
    let gate_id = r.read_u64()?;
    let dim_id = read_dim_id(r)?;
    let cx = r.read_i32()?;
    let cz = r.read_i32()?;
    let raw = r.read_bytes(MAX_PORTAL_CHUNK_SLICE_BYTES)?;
    Ok(SeamlessPortalPacket::PortalChunkSlice {
        gate_id,
        dim_id,
        cx,
        cz,
        chunk_payload: PortalChunkPayload::new(raw.to_vec())?,
    })
}

/// Encode one `MSP1` packet. The encoder is total and fail-closed: it
/// sanitizes rather than emits anything the decoder would reject — non-finite
/// floats become `0.0`, `prefetch_radius` clamps to
/// [`MAX_PREFETCH_RADIUS`], `crossfade_ms` clamps to [`MAX_CROSSFADE_MS`],
/// dimension ids truncate to [`MAX_DIM_ID_BYTES`] on a UTF-8 boundary, and
/// immersive-gate fields clamp to their wire bounds (a degenerate gate basis is
/// replaced wholesale by the canonical `+Z` frame).
pub fn encode_seamless_portal_packet(packet: &SeamlessPortalPacket) -> Vec<u8> {
    let mut w = WireWriter::new();
    w.raw(&SEAMLESS_PORTAL_MAGIC);
    w.write_u8(SEAMLESS_PORTAL_VERSION);
    match packet {
        SeamlessPortalPacket::PrefetchHint(h) => {
            w.write_u8(TAG_PREFETCH_HINT);
            encode_prefetch_hint(&mut w, h);
        }
        SeamlessPortalPacket::PrefetchCancel { transfer_id } => {
            w.write_u8(TAG_PREFETCH_CANCEL);
            w.write_u64(*transfer_id);
        }
        SeamlessPortalPacket::CommitTransfer(c) => {
            w.write_u8(TAG_COMMIT_TRANSFER);
            encode_commit(&mut w, c);
        }
        SeamlessPortalPacket::PrefetchAck {
            transfer_id,
            ready_chunks,
            total_chunks,
        } => {
            w.write_u8(TAG_PREFETCH_ACK);
            w.write_u64(*transfer_id);
            w.write_u16(*ready_chunks);
            w.write_u16(*total_chunks);
        }
        SeamlessPortalPacket::RegisterGate(gate) => {
            w.write_u8(TAG_REGISTER_GATE);
            encode_gate(&mut w, gate);
        }
        SeamlessPortalPacket::RemoveGate { gate_id } => {
            w.write_u8(TAG_REMOVE_GATE);
            w.write_u64(*gate_id);
        }
        SeamlessPortalPacket::PortalChunkSlice {
            gate_id,
            dim_id,
            cx,
            cz,
            chunk_payload,
        } => {
            w.write_u8(TAG_PORTAL_CHUNK_SLICE);
            encode_portal_chunk_slice(&mut w, *gate_id, dim_id, *cx, *cz, chunk_payload);
        }
    }
    w.into_vec()
}

/// Decode one `MSP1` packet, failing closed on any malformed input.
pub fn decode_seamless_portal_packet(
    bytes: &[u8],
) -> Result<SeamlessPortalPacket, SeamlessPortalError> {
    if bytes.len() < SEAMLESS_PORTAL_MAGIC.len() + 2 {
        return Err(SeamlessPortalError::Wire(ProtoError::UnexpectedEof {
            needed: SEAMLESS_PORTAL_MAGIC.len() + 2,
            remaining: bytes.len(),
        }));
    }
    if bytes[..4] != SEAMLESS_PORTAL_MAGIC {
        return Err(SeamlessPortalError::BadMagic);
    }
    let version = bytes[4];
    if version != SEAMLESS_PORTAL_VERSION {
        return Err(SeamlessPortalError::UnsupportedVersion(version));
    }
    let mut r = WireReader::new(&bytes[5..]);
    let tag = r.read_u8()?;
    let packet = match tag {
        TAG_PREFETCH_HINT => SeamlessPortalPacket::PrefetchHint(decode_prefetch_hint(&mut r)?),
        TAG_PREFETCH_CANCEL => SeamlessPortalPacket::PrefetchCancel {
            transfer_id: r.read_u64()?,
        },
        TAG_COMMIT_TRANSFER => SeamlessPortalPacket::CommitTransfer(decode_commit(&mut r)?),
        TAG_PREFETCH_ACK => SeamlessPortalPacket::PrefetchAck {
            transfer_id: r.read_u64()?,
            ready_chunks: r.read_u16()?,
            total_chunks: r.read_u16()?,
        },
        TAG_REGISTER_GATE => SeamlessPortalPacket::RegisterGate(decode_gate(&mut r)?),
        TAG_REMOVE_GATE => SeamlessPortalPacket::RemoveGate {
            gate_id: r.read_u64()?,
        },
        TAG_PORTAL_CHUNK_SLICE => decode_portal_chunk_slice(&mut r)?,
        other => return Err(SeamlessPortalError::UnknownTag(other)),
    };
    r.finish()?;
    Ok(packet)
}

// ---------------------------------------------------------------------------
// Seamless gate math: destination camera, oblique clip, walk-through
// ---------------------------------------------------------------------------

/// The destination-frame camera a renderer must use to draw the world behind
/// an seamless gate: where the viewer is in the destination dimension, which
/// way that camera looks, and the destination gate plane expressed in its view
/// space ready for [`oblique_clip_projection`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PortalVirtualCamera {
    /// Eye position in `target_dim`.
    pub pos: [f64; 3],
    /// Unit forward axis in `target_dim`.
    pub forward: [f32; 3],
    /// Unit up axis in `target_dim` (orthogonalized against `forward`).
    pub up: [f32; 3],
    /// Unit right axis in `target_dim`; `right × up == -forward`.
    pub right: [f32; 3],
    /// Yaw, in degrees, the player's camera advances when walking through —
    /// the gate's `yaw_delta_deg` echoed so a caller never re-derives it.
    pub yaw_delta_deg: f32,
    /// The destination gate plane in this camera's view space, normalized with
    /// the kept side (everything visible through the gate) positive. Feed it
    /// straight to [`oblique_clip_projection`]. All zeros when the gate has no
    /// usable plane, which that function treats as "keep your own near plane".
    pub near_clip_plane_view: [f32; 4],
}

/// Transform a viewer's camera from the source side of `gate` into the
/// destination dimension's coordinate frame.
///
/// The transform is an exact rigid rotation (`det = +1`, preserving
/// right-handedness and backface winding across every portal facing pair):
///
/// 1. decompose the eye's offset from the source rectangle into
///    gate-local `(right, up, normal)`;
/// 2. re-express those offsets in the destination frame via
///    `D · diag(-1, +1, -1) · S^T ∈ SO(3)` (negating both the lateral and depth
///    axes — a 180° turn about the portal's `up` axis between the two local
///    frames) and scale every gate-local offset by
///    [`SeamlessGateSpec::scale_ratio`], so a viewer standing in front of the
///    source gate becomes a viewer behind the destination gate looking through
///    it — the window illusion — and a viewer who has just crossed lands
///    continuously on the destination's front side;
/// 3. apply the same rigid `det = +1` rotation to `forward`/`up`, then
///    re-orthonormalize into a right-handed camera basis (`right × up == -forward`).
///
/// At the crossing plane the depth offset is zero, so position and direction
/// are continuous: nothing snaps, and a caller never has to blend two cameras.
/// Everything is total: a malformed gate falls back to a canonical `+Z`
/// rectangle and non-finite camera input is sanitized, never propagated.
pub fn portal_virtual_camera(
    cam_pos: [f64; 3],
    cam_forward: [f32; 3],
    cam_up: [f32; 3],
    gate: &SeamlessGateSpec,
) -> PortalVirtualCamera {
    let source = gate.source_frame();
    let destination = gate.destination_frame();
    let scale = f64::from(sanitize_scale_ratio(gate.scale_ratio));

    let pos = gate_point_to_destination(
        &source,
        &destination,
        sanitize_f64x3(cam_pos),
        scale,
    );
    let forward = normalize3_or(
        gate_direction_to_destination(
            &source,
            &destination,
            sanitize_f32x3(cam_forward),
        ),
        [0.0, 0.0, -1.0],
    );
    let up_hint = gate_direction_to_destination(&source, &destination, sanitize_f32x3(cam_up));
    let (right, up) = orthonormal_camera_axes(forward, up_hint);

    // The destination gate plane, in this camera's view space. View space here
    // is wgpu's: +x right, +y up, -z forward, so the plane's normal components
    // are the destination normal dotted into that basis and its offset is the
    // signed distance from the eye along the plane's normal.
    let plane_normal = destination.normal;
    let plane_offset = dot_pos_dir(sub_pos(pos, destination.center), plane_normal) as f32;
    let view_normal = [
        dot3(right, plane_normal),
        dot3(up, plane_normal),
        -dot3(forward, plane_normal),
    ];
    let plane_len = len3(view_normal);

    PortalVirtualCamera {
        pos,
        forward,
        up,
        right,
        yaw_delta_deg: sanitize_yaw_delta(gate.yaw_delta_deg),
        near_clip_plane_view: if plane_len <= GATE_EPSILON {
            [0.0, 0.0, 0.0, 0.0]
        } else {
            [
                view_normal[0] / plane_len,
                view_normal[1] / plane_len,
                view_normal[2] / plane_len,
                plane_offset / plane_len,
            ]
        },
    }
}

/// Replace a projection's depth row with the oblique near plane defined by
/// `clip_plane_view`, for wgpu's `[0, 1]` depth range.
///
/// `proj` is row-major (`clip = proj · view_pos`) and `clip_plane_view` is the
/// plane in *view* space as `nx·x + ny·y + nz·z + d`, with its normal pointing
/// at the half-space to KEEP. The result is `proj` with row 2 replaced by
/// `depth_scale · plane/|plane_normal|`, where `depth_scale = |proj[2].xyz|`
/// is the incoming projection's own depth coefficient per view-space unit.
///
/// What that buys, all pinned by tests:
///
/// * every point on the plane maps to `clip_z == 0`, so `z_ndc == 0.0` —
///   wgpu's near plane — and the destination world is clipped exactly at the
///   portal rectangle with no depth leak;
/// * points behind the plane map to `z_ndc < 0.0` and are discarded;
/// * the depth slope per view-space unit is the projection's own, so geometry
///   the unmodified projection kept inside its far plane cannot be newly
///   clipped (`z_ndc` only shrinks once the portal plane is at or beyond the
///   original near plane);
/// * rows 0, 1 and 3 are untouched, so the frustum shape and `w` are unchanged.
///
/// Degenerate input — a non-finite matrix or plane, a zero-length plane
/// normal, or a projection with no depth row — returns `proj` verbatim: the
/// caller keeps its own near plane rather than receiving a NaN matrix. This
/// targets the standard `near == 0`, `far == 1` convention; a reversed-Z
/// projection would need the plane mapped to 1 instead and must not use it.
pub fn oblique_clip_projection(proj: [[f32; 4]; 4], clip_plane_view: [f32; 4]) -> [[f32; 4]; 4] {
    if !matrix4_finite(&proj) || !clip_plane_view.iter().all(|v| v.is_finite()) {
        return proj;
    }
    let normal_len = len3([
        clip_plane_view[0],
        clip_plane_view[1],
        clip_plane_view[2],
    ]);
    if normal_len <= GATE_EPSILON {
        return proj;
    }
    let depth_scale = len3([proj[2][0], proj[2][1], proj[2][2]]);
    if !depth_scale.is_finite() || depth_scale <= GATE_EPSILON {
        return proj;
    }
    let k = depth_scale / normal_len;
    let mut out = proj;
    out[2] = [
        clip_plane_view[0] * k,
        clip_plane_view[1] * k,
        clip_plane_view[2] * k,
        clip_plane_view[3] * k,
    ];
    out
}

fn matrix4_finite(m: &[[f32; 4]; 4]) -> bool {
    m.iter().all(|row| row.iter().all(|v| v.is_finite()))
}

/// Detect a seamless walk-through of `gate` between two consecutive entity
/// positions, returning `(new_pos_in_target_dim, yaw_delta_degrees)`.
///
/// The test is deliberately one-way and edge-exclusive so a player is never
/// transferred twice and never rubber-bands:
///
/// * the previous position must be strictly on the gate's front side
///   (`signed_distance > 0.0`), so once an entity *is* the destination side a
///   second call cannot fire again;
/// * the next position must be on or behind the plane (`<= 0.0`);
/// * the segment's intersection with the plane must fall inside the rectangle
///   (`|right| ≤ half_width`, `|up| ≤ half_height`, edges inclusive), so
///   walking *beside* or past the gate is `None`;
/// * the returned position is the post-step position mapped into the
///   destination frame by the same depth-mirroring transform
///   [`portal_virtual_camera`] uses, which is continuous at the plane (a
///   sub-block step maps to a sub-block step, not a jump) and is applied
///   exactly once because of the one-way test above.
///
/// The returned yaw delta is the gate's `yaw_delta_deg`: a proper rotation
/// about the world `+Y` axis, so the player's head is never mirrored. Both
/// positions must be finite and a zero-length step, a non-finite endpoint or a
/// gate with no plane all answer `None` — a transfer is a *decision*, so it
/// fails closed instead of swapping in a sanitized position the caller never
/// asked for.
pub fn cross_portal_step(
    prev_pos: [f64; 3],
    next_pos: [f64; 3],
    gate: &SeamlessGateSpec,
) -> Option<([f64; 3], f32)> {
    if !prev_pos.iter().all(|v| v.is_finite()) || !next_pos.iter().all(|v| v.is_finite()) {
        return None;
    }
    let source = gate.source_frame();
    let destination = gate.destination_frame();

    let prev_distance = source.signed_distance(prev_pos);
    let next_distance = source.signed_distance(next_pos);
    if !prev_distance.is_finite() || !next_distance.is_finite() {
        return None;
    }
    if prev_distance <= 0.0 || next_distance > 0.0 {
        return None;
    }
    let span = prev_distance - next_distance;
    if !span.is_finite() || span <= 0.0 {
        return None;
    }
    let t = prev_distance / span;
    if !(0.0..=1.0).contains(&t) {
        return None;
    }
    let crossing = [
        prev_pos[0] + (next_pos[0] - prev_pos[0]) * t,
        prev_pos[1] + (next_pos[1] - prev_pos[1]) * t,
        prev_pos[2] + (next_pos[2] - prev_pos[2]) * t,
    ];
    let [right_offset, up_offset, _] = source.local(crossing);
    if !source.contains_local(right_offset, up_offset) {
        return None;
    }

    let scale = f64::from(sanitize_scale_ratio(gate.scale_ratio));
    Some((
        gate_point_to_destination(&source, &destination, next_pos, scale),
        sanitize_yaw_delta(gate.yaw_delta_deg),
    ))
}

// ---------------------------------------------------------------------------
// Portal coordinate mapping + chunk prefetch planner
// ---------------------------------------------------------------------------

/// How a portal maps a position in the source dimension to a destination.
/// Vanilla portals are recognized by [`PortalKind::Nether`]/[`PortalKind::End`];
/// modded dimensions (Twilight Forest, Aether, custom `.mmod` content) use
/// [`PortalKind::Custom`] so nothing is hardcoded per-mod.
#[derive(Clone, Debug, PartialEq)]
pub enum PortalKind {
    /// Vanilla nether portal: exact 1:8 / 8:1 X/Z scaling between
    /// `minecraft:overworld` and `minecraft:the_nether`.
    Nether,
    /// Vanilla end portal / stronghold exit: fixed platform out, world-spawn
    /// fallback back.
    End,
    /// Vanilla end gateway: hops inside `minecraft:the_end`; from any other
    /// dimension it behaves like [`PortalKind::End`].
    EndGateway,
    /// Any modded or custom portal. `coord_scale` multiplies destination
    /// X/Z (sanitized to a finite value `> 0`, else `1.0`);
    /// `fixed_spawn` short-circuits scaling entirely.
    Custom {
        target_dim_id: String,
        coord_scale: f64,
        fixed_spawn: Option<[f64; 3]>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VanillaDim {
    Overworld,
    Nether,
    End,
}

fn classify_vanilla_dim(dim: &str) -> Option<VanillaDim> {
    match dim {
        "minecraft:overworld" | "overworld" => Some(VanillaDim::Overworld),
        "minecraft:the_nether" | "the_nether" | "minecraft:nether" | "nether" => {
            Some(VanillaDim::Nether)
        }
        "minecraft:the_end" | "the_end" | "minecraft:end" | "end" => Some(VanillaDim::End),
        _ => None,
    }
}

fn clamp_border(v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    v.clamp(-WORLD_BORDER_LIMIT, WORLD_BORDER_LIMIT)
}

fn scaled_pos(portal_pos: [f64; 3], scale: f64) -> [f64; 3] {
    [
        clamp_border(sanitize_f64(portal_pos[0]) * scale),
        sanitize_f64(portal_pos[1]),
        clamp_border(sanitize_f64(portal_pos[2]) * scale),
    ]
}

/// Resolve where `portal_pos` in `source_dim` lands, returning
/// `(target_dim_id, landing_pos)`. Vanilla overworld↔nether uses exact
/// 1:8/8:1 X/Z scaling clamped to the world border; overworld→End lands on
/// the obsidian platform `(100.5, 49.0, 0.5)`; End→Overworld falls back to
/// [`OVERWORLD_SPAWN_FALLBACK`] until the real spawn is resolved. Custom
/// kinds apply a sanitized `coord_scale` or return `fixed_spawn` verbatim,
/// so modded dimensions need no per-mod code here.
pub fn resolve_portal_destination(
    source_dim: &str,
    portal_pos: [f64; 3],
    kind: &PortalKind,
) -> (String, [f64; 3]) {
    match kind {
        PortalKind::Nether => match classify_vanilla_dim(source_dim) {
            Some(VanillaDim::Overworld) => (
                "minecraft:the_nether".to_string(),
                scaled_pos(portal_pos, 0.125),
            ),
            Some(VanillaDim::Nether) => (
                "minecraft:overworld".to_string(),
                scaled_pos(portal_pos, 8.0),
            ),
            // Nether portals are only defined between the vanilla pair;
            // anything else passes through untouched.
            _ => (source_dim.to_string(), sanitize_f64x3(portal_pos)),
        },
        PortalKind::End | PortalKind::EndGateway => match classify_vanilla_dim(source_dim) {
            Some(VanillaDim::End) => ("minecraft:overworld".to_string(), OVERWORLD_SPAWN_FALLBACK),
            _ => ("minecraft:the_end".to_string(), [100.5, 49.0, 0.5]),
        },
        PortalKind::Custom {
            target_dim_id,
            coord_scale,
            fixed_spawn,
        } => {
            if let Some(spawn) = fixed_spawn {
                return (target_dim_id.clone(), sanitize_f64x3(*spawn));
            }
            let scale = if coord_scale.is_finite() && *coord_scale > 0.0 {
                *coord_scale
            } else {
                1.0
            };
            (target_dim_id.clone(), scaled_pos(portal_pos, scale))
        }
    }
}

/// Enumerate the `(2r+1)^2` chunk coordinates to prefetch around `center`,
/// ordered nearest-first: ring `k` (Chebyshev distance `k` from center) is
/// emitted before ring `k+1`, and ring `0` is exactly `center` — so the
/// landing chunk streams FIRST. `radius` clamps to
/// [`MAX_PREFETCH_RADIUS`], bounding the result to at most 49 chunks.
pub fn enumerate_prefetch_chunks(center: [i32; 2], radius: u8) -> Vec<[i32; 2]> {
    let r = i32::from(radius.min(MAX_PREFETCH_RADIUS));
    let (cx, cz) = (center[0], center[1]);
    let side = 2 * r + 1;
    let mut out = Vec::with_capacity((side * side) as usize);
    for k in 0..=r {
        if k == 0 {
            out.push([cx, cz]);
            continue;
        }
        // Top and bottom rows of the ring, then the side columns between
        // them (corners already emitted by the rows).
        for dx in -k..=k {
            out.push([cx + dx, cz - k]);
            out.push([cx + dx, cz + k]);
        }
        for dz in -k + 1..k {
            out.push([cx - k, cz + dz]);
            out.push([cx + k, cz + dz]);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Server-side proximity prefetch tracker
// ---------------------------------------------------------------------------

/// A portal the tracker can approach: a stable `key` plus the
/// [`PortalPrefetchHint`] template to emit. The tracker fills in
/// `transfer_id` and `portal_pos`-relative bookkeeping itself.
#[derive(Clone, Debug, PartialEq)]
pub struct PortalSite {
    /// Stable identity used for hysteresis (same portal keeps one session).
    pub key: u64,
    /// Hint template; `transfer_id` is overwritten on each start.
    pub hint: PortalPrefetchHint,
}

/// What the tracker wants the caller to do this tick.
#[derive(Clone, Debug, PartialEq)]
pub enum ProximityAction {
    /// Nothing to send.
    None,
    /// Player entered the trigger band: send this prefetch hint.
    StartPrefetch(PortalPrefetchHint),
    /// Player left the cancel band (or the portal vanished): release the
    /// standby cache for this `transfer_id`.
    CancelPrefetch(u64),
}

#[derive(Clone, Debug)]
struct ActivePrefetch {
    site_key: u64,
    transfer_id: u64,
    portal_pos: [f64; 3],
    since_tick: u64,
}

/// Deterministic, tick-driven proximity gate. No `SystemTime` anywhere:
/// the caller supplies `now_tick` and player/portal positions.
///
/// Hysteresis: a prefetch starts at `trigger_distance` (default 16.0) but
/// only cancels past `cancel_distance` (default 22.0), so hovering near the
/// threshold cannot thrash the standby cache.
///
/// `client_supports_seamless` records whether the client advertised
/// [`SEAMLESS_PORTAL_CHANNEL`]; when `false`,
/// [`PortalProximityTracker::can_use_seamless_commit`] returns `false` and
/// the caller should send the standard Protocol 767 `Respawn` instead.
#[derive(Clone, Debug)]
pub struct PortalProximityTracker {
    trigger_distance: f64,
    cancel_distance: f64,
    client_supports_seamless: bool,
    active: Option<ActivePrefetch>,
    next_transfer_id: u64,
}

impl PortalProximityTracker {
    /// Tracker with the default 16.0/22.0 hysteresis band.
    pub fn new(client_supports_seamless: bool) -> Self {
        Self {
            trigger_distance: 16.0,
            cancel_distance: 22.0,
            client_supports_seamless,
            active: None,
            next_transfer_id: 1,
        }
    }

    /// Tracker with an explicit hysteresis band (`cancel` should exceed
    /// `trigger`; values are used as given).
    pub fn with_distances(
        trigger_distance: f64,
        cancel_distance: f64,
        client_supports_seamless: bool,
    ) -> Self {
        Self {
            trigger_distance,
            cancel_distance,
            client_supports_seamless,
            active: None,
            next_transfer_id: 1,
        }
    }

    /// Whether the tracked client advertised `megu:portal_seamless_v1`.
    /// `false` means Vanilla-fallback: standard `Respawn`, no commit.
    pub fn client_supports_seamless(&self) -> bool {
        self.client_supports_seamless
    }

    /// Gate for the seamless commit path: only clients that advertised the
    /// channel may receive [`SeamlessPortalPacket::CommitTransfer`].
    pub fn can_use_seamless_commit(&self) -> bool {
        self.client_supports_seamless
    }

    /// The in-flight prefetch session, if any.
    pub fn active_transfer_id(&self) -> Option<u64> {
        self.active.as_ref().map(|a| a.transfer_id)
    }

    /// Caller tick at which the active prefetch started, if any.
    pub fn active_since_tick(&self) -> Option<u64> {
        self.active.as_ref().map(|a| a.since_tick)
    }

    /// Advance the tracker one tick.
    ///
    /// `player_pos` is the player's position; `nearest_portal` is the
    /// closest [`PortalSite`] (or `None`); `now_tick` is the caller's
    /// monotonic tick counter, recorded as the prefetch start tick.
    pub fn update(
        &mut self,
        player_pos: [f64; 3],
        nearest_portal: Option<&PortalSite>,
        now_tick: u64,
    ) -> ProximityAction {
        if let Some(active) = &self.active {
            let same_site = nearest_portal.is_some_and(|s| s.key == active.site_key);
            let portal_pos = match (same_site, nearest_portal) {
                (true, Some(site)) => site.hint.portal_pos,
                // Portal list changed: measure against the *active* portal's
                // stored position so walking away still cancels cleanly.
                _ => active.portal_pos,
            };
            let dist = distance_3d(player_pos, portal_pos);
            // Non-finite distances fail closed as "far away".
            let dist = if dist.is_finite() { dist } else { f64::MAX };
            if dist > self.cancel_distance {
                let transfer_id = active.transfer_id;
                self.active = None;
                return ProximityAction::CancelPrefetch(transfer_id);
            }
            return ProximityAction::None;
        }

        let Some(site) = nearest_portal else {
            return ProximityAction::None;
        };
        let dist = distance_3d(player_pos, site.hint.portal_pos);
        let dist = if dist.is_finite() { dist } else { f64::MAX };
        if dist > self.trigger_distance {
            return ProximityAction::None;
        }

        self.next_transfer_id = self.next_transfer_id.wrapping_add(1);
        let transfer_id = self.next_transfer_id;
        let mut hint = site.hint.clone();
        hint.transfer_id = transfer_id;
        self.active = Some(ActivePrefetch {
            site_key: site.key,
            transfer_id,
            portal_pos: site.hint.portal_pos,
            since_tick: now_tick,
        });
        ProximityAction::StartPrefetch(hint)
    }

    /// Drop any active prefetch without emitting a cancel (e.g. on disconnect).
    pub fn reset(&mut self) {
        self.active = None;
    }
}

fn distance_3d(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

// ---------------------------------------------------------------------------
// Client-side zero-loading-screen crossfade state machine
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct StandbyPrefetch {
    transfer_id: u64,
    dim_id: String,
    /// Exact chunk set the hint asked for — acks only count these.
    expected: BTreeSet<(i32, i32)>,
    ready: BTreeSet<(i32, i32)>,
    total_chunks: u16,
    target_sky_rgb: [f32; 3],
    target_fog_rgb: [f32; 3],
}

#[derive(Clone, Debug)]
struct Crossfade {
    from_sky_rgb: [f32; 3],
    from_fog_rgb: [f32; 3],
    to_sky_rgb: [f32; 3],
    to_fog_rgb: [f32; 3],
    elapsed_ms: f32,
    duration_ms: f32,
}

/// Client-side state for the seamless path: tracks the standby-prefetched
/// destination dimension and the post-commit atmosphere crossfade.
///
/// Lifecycle: [`Self::on_prefetch_hint`] arms standby →
/// [`Self::mark_standby_chunk_ready`] streams [`SeamlessPortalPacket::PrefetchAck`]s
/// → [`Self::on_commit_transfer`] starts the crossfade and records the
/// committed dimension → [`Self::advance_ms`] progresses it →
/// [`Self::blended_sky_and_fog`] yields eased colors until it returns `None`.
/// [`Self::should_suppress_loading_screen`] stays `true` for the committed
/// dimension, suppressing the black "Loading Terrain" screen entirely.
#[derive(Clone, Debug)]
pub struct SeamlessDimTransitionState {
    standby: Option<StandbyPrefetch>,
    crossfade: Option<Crossfade>,
    current_sky_rgb: [f32; 3],
    current_fog_rgb: [f32; 3],
    committed_dim_id: Option<String>,
}

impl Default for SeamlessDimTransitionState {
    fn default() -> Self {
        Self::new()
    }
}

impl SeamlessDimTransitionState {
    pub fn new() -> Self {
        Self {
            standby: None,
            crossfade: None,
            // Neutral daytime-ish defaults; the renderer overwrites these via
            // on_commit_transfer's `from` capture or set_current_atmosphere.
            current_sky_rgb: [0.47, 0.65, 1.0],
            current_fog_rgb: [0.75, 0.85, 1.0],
            committed_dim_id: None,
        }
    }

    /// Record the *current* dimension's atmosphere so the next commit
    /// crossfades from the right colors.
    pub fn set_current_atmosphere(&mut self, sky_rgb: [f32; 3], fog_rgb: [f32; 3]) {
        self.current_sky_rgb = sanitize_f32x3(sky_rgb);
        self.current_fog_rgb = sanitize_f32x3(fog_rgb);
    }

    /// The standby dimension currently being prefetched, if any.
    pub fn standby_dim_id(&self) -> Option<&str> {
        self.standby.as_ref().map(|s| s.dim_id.as_str())
    }

    /// Standby chunks ready / total for the in-flight prefetch.
    pub fn standby_progress(&self) -> Option<(u16, u16)> {
        self.standby
            .as_ref()
            .map(|s| (s.ready.len() as u16, s.total_chunks))
    }

    /// In-flight transfer id, if a prefetch is armed.
    pub fn standby_transfer_id(&self) -> Option<u64> {
        self.standby.as_ref().map(|s| s.transfer_id)
    }

    /// Arm (or re-arm) standby prefetch for a hint. Any previous standby is
    /// replaced; an in-flight crossfade is unaffected.
    pub fn on_prefetch_hint(&mut self, hint: &PortalPrefetchHint) {
        let chunks = enumerate_prefetch_chunks(hint.target_center_chunk, hint.prefetch_radius);
        let expected: BTreeSet<(i32, i32)> = chunks.iter().map(|c| (c[0], c[1])).collect();
        self.standby = Some(StandbyPrefetch {
            transfer_id: hint.transfer_id,
            dim_id: sanitize_dim_id(&hint.target_dim_id).to_string(),
            total_chunks: chunks.len() as u16,
            expected,
            ready: BTreeSet::new(),
            target_sky_rgb: sanitize_f32x3(hint.target_sky_rgb),
            target_fog_rgb: sanitize_f32x3(hint.target_fog_rgb),
        });
    }

    /// Mark one standby chunk resident. Returns a [`SeamlessPortalPacket::PrefetchAck`]
    /// whenever progress advances (new in-range chunk), `None` for duplicate,
    /// out-of-range, or absent standby state.
    pub fn mark_standby_chunk_ready(&mut self, cx: i32, cz: i32) -> Option<SeamlessPortalPacket> {
        let standby = self.standby.as_mut()?;
        let key = (cx, cz);
        if !standby.expected.contains(&key) || !standby.ready.insert(key) {
            return None;
        }
        Some(SeamlessPortalPacket::PrefetchAck {
            transfer_id: standby.transfer_id,
            ready_chunks: standby.ready.len() as u16,
            total_chunks: standby.total_chunks,
        })
    }

    /// Release standby state for `transfer_id`. Returns `true` if a standby
    /// was actually dropped.
    pub fn on_prefetch_cancel(&mut self, transfer_id: u64) -> bool {
        match &self.standby {
            Some(s) if s.transfer_id == transfer_id => {
                self.standby = None;
                true
            }
            _ => false,
        }
    }

    /// Commit the dimension swap: consume the matching standby (if any),
    /// start the sky/fog crossfade toward the standby's target atmosphere,
    /// and record the committed dimension for
    /// [`Self::should_suppress_loading_screen`].
    pub fn on_commit_transfer(&mut self, commit: &SeamlessDimCommit) {
        let standby = self
            .standby
            .take()
            .filter(|s| s.transfer_id == commit.transfer_id);
        let (to_sky, to_fog) = match &standby {
            Some(s) => (s.target_sky_rgb, s.target_fog_rgb),
            // Commit without a matching hint: crossfade current → current
            // (static atmosphere) rather than guessing.
            None => (self.current_sky_rgb, self.current_fog_rgb),
        };
        let duration_ms = f32::from(commit.crossfade_ms.min(MAX_CROSSFADE_MS));
        self.crossfade = Some(Crossfade {
            from_sky_rgb: self.current_sky_rgb,
            from_fog_rgb: self.current_fog_rgb,
            to_sky_rgb: to_sky,
            to_fog_rgb: to_fog,
            elapsed_ms: 0.0,
            duration_ms,
        });
        self.committed_dim_id = Some(sanitize_dim_id(&commit.target_dim_id).to_string());
    }

    /// Advance the crossfade by `dt_ms`. Non-finite or non-positive deltas
    /// are ignored. When the duration elapses the current atmosphere snaps
    /// to the target and [`Self::blended_sky_and_fog`] starts returning
    /// `None`.
    pub fn advance_ms(&mut self, dt_ms: f32) {
        let Some(cf) = &mut self.crossfade else {
            return;
        };
        if !dt_ms.is_finite() || dt_ms <= 0.0 {
            return;
        }
        cf.elapsed_ms += dt_ms;
        if cf.elapsed_ms >= cf.duration_ms {
            self.current_sky_rgb = cf.to_sky_rgb;
            self.current_fog_rgb = cf.to_fog_rgb;
            self.crossfade = None;
        }
    }

    /// While a crossfade is in flight, returns the smoothstep-eased
    /// `(sky_rgb, fog_rgb, progress)` triple; `None` before any commit and
    /// after the crossfade finishes.
    pub fn blended_sky_and_fog(&self) -> Option<([f32; 3], [f32; 3], f32)> {
        let cf = self.crossfade.as_ref()?;
        let raw = if cf.duration_ms > 0.0 {
            (cf.elapsed_ms / cf.duration_ms).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let t = raw * raw * (3.0 - 2.0 * raw); // smoothstep
        let sky = lerp3(cf.from_sky_rgb, cf.to_sky_rgb, t);
        let fog = lerp3(cf.from_fog_rgb, cf.to_fog_rgb, t);
        Some((sky, fog, t))
    }

    /// `true` when `target_dim` was committed through the seamless path —
    /// the renderer must suppress the black "Loading Terrain" screen.
    pub fn should_suppress_loading_screen(&self, target_dim: &str) -> bool {
        self.committed_dim_id.as_deref() == Some(target_dim)
    }
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

// ---------------------------------------------------------------------------
// Recursive portal views (multi-depth portal-in-portal rendering)
// ---------------------------------------------------------------------------

/// Hard cap on nested destination renders behind one another. Every extra
/// level is a whole destination world pass plus a composite pass, so the chain
/// stops at three: an inner-to-outer stack of `portal → portal → portal` is
/// already deeper than anything Immersive Portals ships, and the bound is what
/// makes the recursion terminate on a cyclic gate graph.
pub const MAX_PORTAL_RECURSION_DEPTH: u8 = 3;

/// Hard cap on the views one [`plan_recursive_portal_views`] call may emit:
/// three levels of eight gates, matching the client renderer's per-frame gate
/// staging cap so the planner can never hand it more work than its
/// pre-allocated destination targets hold.
pub const MAX_RECURSIVE_PORTAL_VIEWS: usize = 24;

/// Maximum Euclidean distance, in blocks, from an observer eye to the nearest
/// point on a portal rectangle before [`plan_recursive_portal_views`] culls it
/// so distant portals never consume render passes or VRAM.
pub const MAX_PORTAL_RENDER_DISTANCE: f64 = 128.0;

/// Conservative vertical half-FOV (degrees) for view-frustum culling in
/// [`plan_recursive_portal_views`], covering vanilla's `30°..=110°` FOV range
/// without false-culling visible portals.
const PORTAL_FRUSTUM_HALF_VFOV_DEG: f64 = 55.0;

/// Conservative horizontal-to-vertical tangent ratio (16:9 widescreen) paired
/// with [`PORTAL_FRUSTUM_HALF_VFOV_DEG`] for frustum-plane culling.
const PORTAL_FRUSTUM_ASPECT: f64 = 16.0 / 9.0;

/// Distance, in blocks, under which an observer counts as standing *on* a gate
/// plane rather than in front of it.
const GATE_VIEW_PLANE_EPSILON: f64 = 1.0e-3;

/// `dot(forward, normal)` at or above this value means the observer is looking
/// away from the gate's front face, so the gate shows its back and is skipped.
const GATE_VIEW_FACING_EPSILON: f32 = 1.0e-4;

/// A rectangle thinner than this in either in-plane axis is a line, not a
/// window; it can neither be looked through nor have a ray cross it.
const GATE_MIN_VIEW_EXTENT: f32 = 1.0e-3;

/// How far, in blocks, a candidate gate's own rectangle may sit from the
/// destination rectangle the observer just emerged through before it stops
/// counting as the same window seen from behind.
const GATE_REENTRY_EPSILON: f64 = 1.0e-2;

/// One nested camera the client must render to show a portal seen *through*
/// another portal, as produced by [`plan_recursive_portal_views`].
#[derive(Clone, Debug, PartialEq)]
pub struct RecursivePortalView {
    /// [`SeamlessGateSpec::gate_id`] of the gate this view looks through.
    pub gate_id: u64,
    /// Chain position: `1` is seen directly from the root camera, `2` through
    /// one gate, `3` through two — never more than
    /// [`MAX_PORTAL_RECURSION_DEPTH`].
    pub depth: u8,
    /// Index, in the same slice, of the view this one is nested inside;
    /// `None` for a view seen directly from the root camera. Because the slice
    /// is deepest-first a parent always appears at a *later* index, so a
    /// renderer walking the slice backwards always has the child's destination
    /// image ready before the parent needs it.
    pub parent_index: Option<usize>,
    /// Dimension the nested camera lives in.
    pub dim_id: String,
    /// Nested eye position in `dim_id`.
    pub position: [f64; 3],
    /// Nested unit forward axis in `dim_id`.
    pub forward: [f32; 3],
    /// Nested unit up axis in `dim_id`.
    pub up: [f32; 3],
    /// The full [`PortalVirtualCamera`] this view was built from — near clip
    /// plane included, ready for [`oblique_clip_projection`].
    pub camera: PortalVirtualCamera,
}

/// An intermediate chain node: the camera plus which gate produced it, so the
/// observer's own dimension is read back from the gate spec and its stance from
/// the camera instead of being duplicated per node.
#[derive(Clone, Copy, Debug)]
struct PendingPortalView {
    gate_index: usize,
    parent: Option<usize>,
    depth: u8,
    camera: PortalVirtualCamera,
}

/// Whether `candidate` is the same window the observer just emerged from,
/// looking back the way it came.
///
/// That rectangle sits exactly on the observer's oblique near plane, so it
/// clips out of every nested view anyway; refusing it here also stops the
/// degenerate `A → B → A` mirror ping-pong at its first step instead of
/// burning the whole depth budget on one window.
fn is_immediate_re_entry(candidate: &SeamlessGateSpec, emerged_through: &SeamlessGateSpec) -> bool {
    if candidate.target_dim != emerged_through.source_dim {
        return false;
    }
    let exit = emerged_through.destination_frame();
    let reentry = candidate.source_frame();
    let delta = sub_pos(reentry.center, exit.center);
    delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]
        <= GATE_REENTRY_EPSILON * GATE_REENTRY_EPSILON
}

/// Whether the nearest point on `frame`'s finite rectangle lies within
/// `max_distance` blocks of `eye`.
fn gate_within_render_distance(frame: &GateFrame, eye: [f64; 3], max_distance: f64) -> bool {
    let [u, v, w] = frame.local(eye);
    let du = (u.abs() - f64::from(frame.half_width)).max(0.0);
    let dv = (v.abs() - f64::from(frame.half_height)).max(0.0);
    du * du + dv * dv + w * w <= max_distance * max_distance
}

/// Exact separating-plane frustum test for a portal rectangle's four corners
/// against the observer's camera plane and four side frustum planes.
///
/// By convexity, if all four corners lie strictly outside any single plane
/// (behind the camera plane, or outside the left, right, bottom, or top
/// frustum half-space), the entire rectangle is off-screen and can be culled
/// without false positives.
fn gate_intersects_view_frustum(
    frame: &GateFrame,
    eye: [f64; 3],
    cam_right: [f32; 3],
    cam_up: [f32; 3],
    cam_forward: [f32; 3],
    tan_half_h: f64,
    tan_half_v: f64,
) -> bool {
    let hw = f64::from(frame.half_width);
    let hh = f64::from(frame.half_height);
    let mut all_behind = true;
    let mut all_left = true;
    let mut all_right = true;
    let mut all_below = true;
    let mut all_above = true;
    for (su, sv) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        let corner = [
            frame.center[0]
                + su * hw * f64::from(frame.right[0])
                + sv * hh * f64::from(frame.up[0]),
            frame.center[1]
                + su * hw * f64::from(frame.right[1])
                + sv * hh * f64::from(frame.up[1]),
            frame.center[2]
                + su * hw * f64::from(frame.right[2])
                + sv * hh * f64::from(frame.up[2]),
        ];
        let rel = sub_pos(corner, eye);
        let x = dot_pos_dir(rel, cam_right);
        let y = dot_pos_dir(rel, cam_up);
        let z = dot_pos_dir(rel, cam_forward);
        if z > GATE_VIEW_PLANE_EPSILON {
            all_behind = false;
        }
        if x >= -z * tan_half_h {
            all_left = false;
        }
        if x <= z * tan_half_h {
            all_right = false;
        }
        if y >= -z * tan_half_v {
            all_below = false;
        }
        if y <= z * tan_half_v {
            all_above = false;
        }
    }
    !(all_behind || all_left || all_right || all_below || all_above)
}

/// Plan the bounded stack of nested destination views a root camera sees
/// through the active gates.
///
/// Breadth-first from the root stance: for every node still inside its depth
/// budget, each gate sourced in the node's own dimension is tested and, when it
/// is a real window from there, turned into one child node whose camera is
/// [`portal_virtual_camera`]'s exact rigid (`det = +1`) transform of the node's
/// camera through that gate. Recursion stops at
/// `max_depth.min(`[`MAX_PORTAL_RECURSION_DEPTH`]`)`, at the gate's own
/// `max_recursion` budget (a gate granting `n` nested views may only appear at
/// chain position `n` or shallower), and at
/// [`MAX_RECURSIVE_PORTAL_VIEWS`] — so a cyclic gate graph terminates by
/// construction rather than by luck.
///
/// A gate is skipped when:
///
/// * it is sourced in another dimension,
/// * either half extent is degenerate (a line, not a window),
/// * the observer is not strictly on the gate's front side, or is looking
///   away from it — the gate shows its back,
/// * its nearest point is farther than [`MAX_PORTAL_RENDER_DISTANCE`] blocks
///   from the observer,
/// * all four corners lie behind the camera plane or strictly outside any side
///   of the observer's view frustum,
/// * it is the window the observer just emerged from
///   ([`is_immediate_re_entry`]).
///
/// The result is ordered **deepest-first** (inner-to-outer), so a renderer that
/// walks it in order always has a nested level's destination image finished
/// before the level that shows it is drawn. Ties keep discovery order. Nothing
/// here allocates per gate beyond the returned `Vec`'s own bound, and an empty
/// gate list, a zero depth budget or a degenerate root camera all answer an
/// empty slice — the default render path never reaches past the first `if`.
pub fn plan_recursive_portal_views(
    position: [f64; 3],
    forward: [f32; 3],
    up: [f32; 3],
    dim_id: &str,
    gates: &[SeamlessGateSpec],
    max_depth: u8,
) -> Vec<RecursivePortalView> {
    let depth_cap = max_depth.min(MAX_PORTAL_RECURSION_DEPTH);
    if depth_cap == 0 || gates.is_empty() {
        return Vec::new();
    }
    let root_position = sanitize_f64x3(position);
    let root_forward = normalize3_or(sanitize_f32x3(forward), [0.0, 0.0, -1.0]);
    let root_up = sanitize_f32x3(up);
    let tan_half_v = PORTAL_FRUSTUM_HALF_VFOV_DEG.to_radians().tan();
    let tan_half_h = tan_half_v * PORTAL_FRUSTUM_ASPECT;

    let mut pending: Vec<PendingPortalView> = Vec::new();
    let mut frontier: Vec<Option<usize>> = Vec::with_capacity(MAX_RECURSIVE_PORTAL_VIEWS + 1);
    frontier.push(None);
    let mut cursor = 0;
    while cursor < frontier.len() {
        let observer = frontier[cursor];
        cursor += 1;
        // Only copies leave this match; the dimension is read back from the
        // gate spec so `pending` stays free to grow below.
        let (eye, look, eye_up, depth, dim) = match observer {
            None => (root_position, root_forward, root_up, 0u8, dim_id),
            Some(index) => {
                let view = &pending[index];
                (
                    view.camera.pos,
                    view.camera.forward,
                    view.camera.up,
                    view.depth,
                    gates[view.gate_index].target_dim.as_str(),
                )
            }
        };
        if depth >= depth_cap || pending.len() >= MAX_RECURSIVE_PORTAL_VIEWS {
            continue;
        }
        let (cam_right, cam_up) = orthonormal_camera_axes(look, eye_up);
        let emerged = observer.map(|index| pending[index].gate_index);
        let view_depth = depth.saturating_add(1);
        for (gate_index, gate) in gates.iter().enumerate() {
            if pending.len() >= MAX_RECURSIVE_PORTAL_VIEWS {
                break;
            }
            if gate.source_dim != dim {
                continue;
            }
            // `max_recursion` is the gate's own nested-view budget: a gate
            // that may render `n` nested views can only appear this deep.
            if gate.max_recursion < view_depth {
                continue;
            }
            let source = gate.source_frame();
            if source.half_width <= GATE_MIN_VIEW_EXTENT
                || source.half_height <= GATE_MIN_VIEW_EXTENT
            {
                continue;
            }
            if source.signed_distance(eye) <= GATE_VIEW_PLANE_EPSILON {
                continue;
            }
            if dot3(look, source.normal) >= -GATE_VIEW_FACING_EPSILON {
                continue;
            }
            if !gate_within_render_distance(&source, eye, MAX_PORTAL_RENDER_DISTANCE) {
                continue;
            }
            if !gate_intersects_view_frustum(
                &source,
                eye,
                cam_right,
                cam_up,
                look,
                tan_half_h,
                tan_half_v,
            ) {
                continue;
            }
            if emerged.is_some_and(|parent_gate| is_immediate_re_entry(gate, &gates[parent_gate])) {
                continue;
            }
            let camera = portal_virtual_camera(eye, look, eye_up, gate);
            if !all_finite3(camera.forward) || !all_finite3(camera.up) {
                continue;
            }
            pending.push(PendingPortalView {
                gate_index,
                parent: observer,
                depth: view_depth,
                camera,
            });
            frontier.push(Some(pending.len() - 1));
        }
    }

    if pending.is_empty() {
        return Vec::new();
    }
    // Deepest first, discovery order preserved inside a level.
    let mut order: Vec<usize> = (0..pending.len()).collect();
    order.sort_by(|a, b| pending[*b].depth.cmp(&pending[*a].depth));
    let mut slot: Vec<usize> = vec![0; pending.len()];
    for (output, internal) in order.iter().enumerate() {
        slot[*internal] = output;
    }
    let mut views = Vec::with_capacity(pending.len());
    for internal in &order {
        let view = &pending[*internal];
        let gate = &gates[view.gate_index];
        views.push(RecursivePortalView {
            gate_id: gate.gate_id,
            depth: view.depth,
            parent_index: view.parent.map(|parent| slot[parent]),
            dim_id: gate.target_dim.clone(),
            position: view.camera.pos,
            forward: view.camera.forward,
            up: view.camera.up,
            camera: view.camera,
        });
    }
    views
}

// ---------------------------------------------------------------------------
// End arrival comfort curve + closing spatial rift
// ---------------------------------------------------------------------------

/// Duration of the End arrival comfort settle, in seconds.
///
/// Vanilla's End teleport snaps the camera from a vertical `-Y` fall straight
/// to the platform stance in one frame, which reads as a head snap on a large
/// display. The opt-in comfort curve spreads the *same* final orientation over
/// roughly a quarter second and never changes where the player ends up.
pub const END_ARRIVAL_COMFORT_SECS: f32 = 0.40;

/// The upright stance the End arrival settles into: facing West, `yaw = 90°`
/// under the `0 = -Z` convention, with no pitch and no roll — the view the
/// obsidian platform at `(100.5, 49.0, 0.5)` presents to a player who has just
/// fallen in through a horizontal End portal.
pub const END_ARRIVAL_SETTLED_YAW_DEG: f32 = 90.0;

/// Duration of the one-way End portal seal animation, in seconds.
pub const CLOSING_RIFT_SECS: f32 = 0.55;

/// Shortest signed difference `to - from`, in degrees, wrapped into
/// `-180.0..180.0`.
///
/// A diametrically opposite target is a true tie — either direction is equally
/// short — and is broken toward `-180.0` so the result is always an *exact*
/// rotation: adding it back to `from` reproduces `to` for every input, which is
/// what lets the arrival curve land on the settled facing instead of on
/// `settled + 360`.
fn angle_delta_deg(from: f32, to: f32) -> f32 {
    let delta = (to - from).rem_euclid(360.0);
    if delta >= 180.0 {
        delta - 360.0
    } else {
        delta
    }
}

/// Damped ease-out used by both one-way effects: fast off the mark, settling
/// asymptotically. `t` is clamped, so the curve is total on every input.
fn ease_out(t: f32) -> f32 {
    let t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let inverse = 1.0 - t;
    1.0 - inverse * inverse * inverse
}

/// A sanitized, positive duration in seconds; a non-finite or negative value
/// falls back to `fallback` instead of poisoning the progress fraction.
fn sanitize_duration_secs(duration_secs: f32, fallback: f32) -> f32 {
    if duration_secs.is_finite() && duration_secs > 0.0 {
        duration_secs
    } else {
        fallback
    }
}

/// One-way End arrival comfort: the camera settles from the entry stance
/// (`entry_pitch = -90°` for a vertical fall) onto the upright platform stance
/// over [`Self::duration_secs`], with an eased, strictly monotonic settle.
///
/// Everything is a pure function of elapsed time, so the caller drives it from
/// its own frame clock (`advance`) and reads the stance back out
/// (`yaw_deg`/`pitch_deg`/`roll_rad`). `reduced_motion` snaps straight to the
/// settled stance: [`Self::progress`] is `1.0` from construction, so an
/// accessibility profile gets the vanilla instant arrival with none of the
/// curve. The curve never changes the landing position — only the orientation
/// the player arrives looking.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EndArrivalComfortCurve {
    duration_secs: f32,
    elapsed_secs: f32,
    reduced_motion: bool,
    start_yaw_deg: f32,
    start_pitch_deg: f32,
    start_roll_rad: f32,
}

impl EndArrivalComfortCurve {
    /// Start the settle from `entry_yaw_deg`/`entry_pitch_deg`/`entry_roll_rad`
    /// over `duration_secs` (`< = 0`, non-finite ⇒
    /// [`END_ARRIVAL_COMFORT_SECS`]). Outside their ranges the entry angles are
    /// sanitized; `reduced_motion` finishes the curve immediately.
    pub fn new(
        entry_yaw_deg: f32,
        entry_pitch_deg: f32,
        entry_roll_rad: f32,
        duration_secs: f32,
        reduced_motion: bool,
    ) -> Self {
        let duration_secs = sanitize_duration_secs(duration_secs, END_ARRIVAL_COMFORT_SECS);
        Self {
            duration_secs,
            elapsed_secs: if reduced_motion { duration_secs } else { 0.0 },
            reduced_motion,
            start_yaw_deg: sanitize_f32(entry_yaw_deg),
            start_pitch_deg: sanitize_f32(entry_pitch_deg).clamp(-90.0, 90.0),
            start_roll_rad: sanitize_f32(entry_roll_rad),
        }
    }

    /// A vertical `-Y` fall through a horizontal End portal: the entry stance
    /// looks straight down, so the settle levels the pitch to the upright
    /// platform view.
    pub fn from_vertical_fall(reduced_motion: bool) -> Self {
        Self::new(
            END_ARRIVAL_SETTLED_YAW_DEG,
            -90.0,
            0.0,
            END_ARRIVAL_COMFORT_SECS,
            reduced_motion,
        )
    }

    /// Advance the settle by one frame's `dt_secs`; negative or non-finite
    /// deltas are ignored and elapsed time stops at `duration_secs`.
    pub fn advance(&mut self, dt_secs: f32) {
        if self.reduced_motion {
            self.elapsed_secs = self.duration_secs;
            return;
        }
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return;
        }
        self.elapsed_secs = (self.elapsed_secs + dt_secs).min(self.duration_secs);
    }

    /// Finish the curve now.
    pub fn snap(&mut self) {
        self.elapsed_secs = self.duration_secs;
    }

    /// Linear fraction of the settle completed, `0.0..=1.0`; always `1.0`
    /// under `reduced_motion`.
    pub fn progress(&self) -> f32 {
        if self.reduced_motion {
            return 1.0;
        }
        if self.duration_secs <= 0.0 {
            return 1.0;
        }
        (self.elapsed_secs / self.duration_secs).clamp(0.0, 1.0)
    }

    /// [`Self::progress`] through [`ease_out`]: the damped curve the camera
    /// actually follows.
    pub fn eased_progress(&self) -> f32 {
        ease_out(self.progress())
    }

    /// Whether the settle has reached the upright stance.
    pub fn is_finished(&self) -> bool {
        self.progress() >= 1.0
    }

    /// Current facing, in degrees, taking the shortest angular path to
    /// [`END_ARRIVAL_SETTLED_YAW_DEG`]. The value is unwrapped, so it may leave
    /// `±180` mid-curve (per-frame consumers never see a seam) and it lands on
    /// the settled *orientation* — a whole turn away at most, which every
    /// consumer of a world-space facing treats as the same direction.
    pub fn yaw_deg(&self) -> f32 {
        let t = self.eased_progress();
        self.start_yaw_deg + angle_delta_deg(self.start_yaw_deg, END_ARRIVAL_SETTLED_YAW_DEG) * t
    }

    /// Current pitch, in degrees, settling to `0.0`.
    pub fn pitch_deg(&self) -> f32 {
        let t = self.eased_progress();
        self.start_pitch_deg + (0.0 - self.start_pitch_deg) * t
    }

    /// Current roll, in radians, settling to `0.0`.
    pub fn roll_rad(&self) -> f32 {
        let t = self.eased_progress();
        self.start_roll_rad + (0.0 - self.start_roll_rad) * t
    }

    pub fn duration_secs(&self) -> f32 {
        self.duration_secs
    }

    pub fn reduced_motion(&self) -> bool {
        self.reduced_motion
    }
}

impl Default for EndArrivalComfortCurve {
    fn default() -> Self {
        Self::from_vertical_fall(false)
    }
}

/// One-way portal seal: the *closing spatial rift* left behind when a player is
/// carried through an End portal and the window shuts behind them.
///
/// The effect owns the world-space rectangle it collapses (centre, orthonormal
/// axes, half extents) plus a normalized `aperture` that runs `1.0 -> 0.0` over
/// [`Self::duration_secs`] (default [`CLOSING_RIFT_SECS`]) on an eased curve.
/// The rectangle is dimension-local exactly like [`GateFrame`]: the caller keeps
/// the dimension id it created the effect in alongside it.
///
/// It is strictly inactive outside a one-way transition —
/// [`Self::for_gate`] answers `None` for a two-way gate, and an effect that has
/// run its course reports [`Self::is_finished`] with `aperture() == 0.0`, so a
/// renderer stages no closing-rift work at all.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClosingRiftEffect {
    gate_id: u64,
    duration_secs: f32,
    elapsed_secs: f32,
    center: [f64; 3],
    normal: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    half_width: f32,
    half_height: f32,
}

impl ClosingRiftEffect {
    /// Start the seal over `frame` — normally the *source* rectangle of the
    /// one-way gate, i.e. where the portal was. A non-finite or non-positive
    /// `duration_secs` falls back to [`CLOSING_RIFT_SECS`].
    pub fn from_frame(frame: &GateFrame, gate_id: u64, duration_secs: f32) -> Self {
        Self {
            gate_id,
            duration_secs: sanitize_duration_secs(duration_secs, CLOSING_RIFT_SECS),
            elapsed_secs: 0.0,
            center: sanitize_f64x3(frame.center),
            normal: normalize3_or(frame.normal, [0.0, 0.0, 1.0]),
            right: normalize3_or(frame.right, [1.0, 0.0, 0.0]),
            up: normalize3_or(frame.up, [0.0, 1.0, 0.0]),
            half_width: sanitize_half_extent(frame.half_width),
            half_height: sanitize_half_extent(frame.half_height),
        }
    }

    /// The seal for `gate` when the transition is one-way; `None` for a
    /// two-way gate, which themes its aperture and never seals.
    pub fn for_gate(gate: &SeamlessGateSpec, one_way: bool, duration_secs: f32) -> Option<Self> {
        if !one_way {
            return None;
        }
        Some(Self::from_frame(
            &gate.source_frame(),
            gate.gate_id,
            duration_secs,
        ))
    }

    pub fn gate_id(&self) -> u64 {
        self.gate_id
    }

    /// Advance the seal by one frame; negative or non-finite deltas are
    /// ignored and elapsed time stops at `duration_secs`.
    pub fn advance(&mut self, dt_secs: f32) {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return;
        }
        self.elapsed_secs = (self.elapsed_secs + dt_secs).min(self.duration_secs);
    }

    /// Linear fraction elapsed, `0.0..=1.0`.
    pub fn progress(&self) -> f32 {
        if self.duration_secs <= 0.0 {
            return 1.0;
        }
        (self.elapsed_secs / self.duration_secs).clamp(0.0, 1.0)
    }

    /// Normalized aperture the GPU pass draws: `1.0` is a fully open window,
    /// `0.0` a sealed one, monotonically collapsed in between.
    pub fn aperture(&self) -> f32 {
        let t = self.progress();
        1.0 - t * t * (3.0 - 2.0 * t)
    }

    /// Whether the seal has finished; a finished effect draws nothing.
    pub fn is_finished(&self) -> bool {
        self.progress() >= 1.0
    }

    /// Whether the seal still has work to draw this frame.
    pub fn is_active(&self) -> bool {
        !self.is_finished()
    }

    pub fn duration_secs(&self) -> f32 {
        self.duration_secs
    }

    /// World-space rectangle centre, in the dimension the effect was created
    /// in.
    pub fn center(&self) -> [f64; 3] {
        self.center
    }

    /// World-space unit plane normal (the aperture's facing).
    pub fn normal(&self) -> [f32; 3] {
        self.normal
    }

    /// World-space unit in-plane right axis.
    pub fn right(&self) -> [f32; 3] {
        self.right
    }

    /// World-space unit in-plane up axis.
    pub fn up(&self) -> [f32; 3] {
        self.up
    }

    /// Half extents of the collapsing rectangle, in blocks.
    pub fn half_extents(&self) -> [f32; 2] {
        [self.half_width, self.half_height]
    }
}

// ---------------------------------------------------------------------------
// Cross-portal raycast + straddling-box geometry
// ---------------------------------------------------------------------------

/// Hard cap on cross-portal raycast hops; a ray may cross at most this many
/// gates in one trace, so the returned slice holds at most
/// `MAX_PORTAL_RAY_HOPS + 1` segments.
pub const MAX_PORTAL_RAY_HOPS: u8 = 3;

/// Blocks the continuation origin is nudged past the destination plane so it
/// cannot re-intersect the same rectangle at zero distance. Sub-millimetre, and
/// it never changes the preserved segment lengths.
const RAY_ORIGIN_NUDGE: f64 = 1.0e-3;

/// One straight piece of a [`raycast_through_portals`] trace.
#[derive(Clone, Debug, PartialEq)]
pub struct PortalRaySegment {
    /// Crossings before this segment: `0` is the source dimension.
    pub hop: u8,
    /// Dimension the segment runs in.
    pub dim_id: String,
    /// Start of the segment, in `dim_id` coordinates.
    pub origin: [f64; 3],
    /// Unit direction inside `dim_id` — rotated through the portal frame at
    /// every crossing.
    pub dir: [f32; 3],
    /// Length of this straight piece, in blocks.
    pub length: f64,
    /// Distance from the original ray origin to this segment's `origin`.
    pub travelled: f64,
    /// Gate this segment ends on, when it ends on one.
    pub exit_gate: Option<u64>,
}

/// Distance along `origin + t·dir` to `gate`'s rectangle, when the ray enters
/// it from the front.
///
/// Front-facing and edge-inclusive, exactly like [`cross_portal_step`]: the ray
/// must start strictly on the `+normal` side, travel *toward* the plane
/// (`dot(dir, normal) < 0`) and its in-plane intersection must land inside the
/// rectangle. A parallel ray, a ray leaving from behind, a degenerate rectangle
/// and an intersection past `max_dist` all answer `None`.
fn ray_gate_intersection(
    origin: [f64; 3],
    dir: [f32; 3],
    max_dist: f64,
    gate: &SeamlessGateSpec,
) -> Option<(f64, [f64; 3])> {
    let frame = gate.source_frame();
    if frame.half_width <= GATE_MIN_VIEW_EXTENT || frame.half_height <= GATE_MIN_VIEW_EXTENT {
        return None;
    }
    let denom = dot3(dir, frame.normal);
    if !denom.is_finite() || denom >= -GATE_VIEW_FACING_EPSILON {
        return None;
    }
    let start_distance = frame.signed_distance(origin);
    if !start_distance.is_finite() || start_distance <= GATE_VIEW_PLANE_EPSILON {
        return None;
    }
    let distance = -start_distance / f64::from(denom);
    if !distance.is_finite() || distance <= GATE_VIEW_PLANE_EPSILON || distance > max_dist {
        return None;
    }
    let hit = [
        origin[0] + f64::from(dir[0]) * distance,
        origin[1] + f64::from(dir[1]) * distance,
        origin[2] + f64::from(dir[2]) * distance,
    ];
    let [right_offset, up_offset, _] = frame.local(hit);
    if !frame.contains_local(right_offset, up_offset) {
        return None;
    }
    Some((distance, hit))
}

/// Trace a block-break / interact / arrow ray through the active gates,
/// emitting the transformed continuation segments in each destination
/// dimension.
///
/// Each crossing is the same depth-mirroring map [`portal_virtual_camera`] and
/// [`cross_portal_step`] use: the in-plane hit point becomes the destination
/// rectangle's matching point, and the direction is re-expressed in the
/// destination frame with the depth axis negated, then normalized. So a ray
/// that enters a Nether portal keeps going the same way *relative to the
/// window*, which is exactly what a crosshair needs to target the block the
/// player sees on the other side.
///
/// Invariants, all pinned by tests:
///
/// * `sum(segment.length) == max_dist.max(0.0)` — the total traced distance is
///   preserved across every crossing (the sub-millimetre origin nudge never
///   enters the length bookkeeping);
/// * `segment.travelled` accumulates exactly those lengths, so a caller can
///   convert a segment-local hit back to a distance from the original eye;
/// * at most `max_hops.min(`[`MAX_PORTAL_RAY_HOPS`]`)` crossings, and a gate is
///   crossed at most once per trace;
/// * a non-finite origin/direction, a zero-length budget or an empty gate list
///   degenerates to a single segment (or none for a zero budget) — never a
///   panic and never an unbounded walk.
pub fn raycast_through_portals(
    origin: [f64; 3],
    dir: [f32; 3],
    max_dist: f64,
    start_dim: &str,
    gates: &[SeamlessGateSpec],
    max_hops: u8,
) -> Vec<PortalRaySegment> {
    let hops = max_hops.min(MAX_PORTAL_RAY_HOPS);
    let mut segments = Vec::with_capacity(usize::from(hops) + 1);
    let mut budget = if max_dist.is_finite() {
        max_dist.max(0.0)
    } else {
        0.0
    };
    if budget <= 0.0 {
        return segments;
    }
    let mut ray_origin = sanitize_f64x3(origin);
    let mut ray_dir = normalize3_or(sanitize_f32x3(dir), [0.0, 0.0, -1.0]);
    let mut volume = start_dim.to_string();
    let mut travelled = 0.0f64;
    let mut previous_gate: Option<u64> = None;

    for hop in 0..=hops {
        // The last hop may not cross anything: it is the straight remainder of
        // the budget, so a zero hop budget never enters a single gate.
        let mut nearest: Option<(f64, [f64; 3], usize)> = None;
        if hop < hops {
            for (index, gate) in gates.iter().enumerate() {
                if gate.source_dim != volume || previous_gate == Some(gate.gate_id) {
                    continue;
                }
                if let Some((distance, hit)) =
                    ray_gate_intersection(ray_origin, ray_dir, budget, gate)
                {
                    if nearest.is_none_or(|(best, _, _)| distance < best) {
                        nearest = Some((distance, hit, index));
                    }
                }
            }
        }
        let Some((distance, hit, index)) = nearest else {
            segments.push(PortalRaySegment {
                hop,
                dim_id: volume,
                origin: ray_origin,
                dir: ray_dir,
                length: budget,
                travelled,
                exit_gate: None,
            });
            return segments;
        };
        let gate = &gates[index];
        segments.push(PortalRaySegment {
            hop,
            dim_id: volume,
            origin: ray_origin,
            dir: ray_dir,
            length: distance,
            travelled,
            exit_gate: Some(gate.gate_id),
        });
        travelled += distance;
        budget -= distance;
        let source = gate.source_frame();
        let destination = gate.destination_frame();
        let scale = f64::from(sanitize_scale_ratio(gate.scale_ratio));
        let plane_point = gate_point_to_destination(&source, &destination, hit, scale);
        let next_dir = normalize3_or(
            gate_direction_to_destination(&source, &destination, ray_dir),
            ray_dir,
        );
        ray_origin = [
            plane_point[0] + f64::from(next_dir[0]) * RAY_ORIGIN_NUDGE,
            plane_point[1] + f64::from(next_dir[1]) * RAY_ORIGIN_NUDGE,
            plane_point[2] + f64::from(next_dir[2]) * RAY_ORIGIN_NUDGE,
        ];
        ray_dir = next_dir;
        previous_gate = Some(gate.gate_id);
        volume = gate.target_dim.clone();
        if budget <= 0.0 {
            return segments;
        }
    }
    segments
}

/// The eight corners of an axis-aligned box, indexed by
/// `x_bit | y_bit << 1 | z_bit << 2`.
fn aabb_corners(min: [f64; 3], max: [f64; 3]) -> [[f64; 3]; 8] {
    [
        [min[0], min[1], min[2]],
        [max[0], min[1], min[2]],
        [min[0], max[1], min[2]],
        [max[0], max[1], min[2]],
        [min[0], min[1], max[2]],
        [max[0], min[1], max[2]],
        [min[0], max[1], max[2]],
        [max[0], max[1], max[2]],
    ]
}

/// The twelve edges of [`aabb_corners`]' box, as corner index pairs that
/// differ in exactly one bit.
const AABB_EDGES: [(usize, usize); 12] = [
    (0, 1),
    (0, 2),
    (0, 4),
    (1, 3),
    (1, 5),
    (2, 3),
    (2, 6),
    (3, 7),
    (4, 5),
    (4, 6),
    (5, 7),
    (6, 7),
];

fn grow_extents(lo: &mut [f64; 3], hi: &mut [f64; 3], point: [f64; 3]) {
    for axis in 0..3 {
        if point[axis] < lo[axis] {
            lo[axis] = point[axis];
        }
        if point[axis] > hi[axis] {
            hi[axis] = point[axis];
        }
    }
}

/// Sanitized `(min, max)` with `min <= max` per axis; a non-finite bound is
/// collapsed onto the other so a broken AABB cannot poison the split.
fn sanitize_aabb(min: [f64; 3], max: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let a = sanitize_f64x3(min);
    let b = sanitize_f64x3(max);
    let mut lo = [0.0; 3];
    let mut hi = [0.0; 3];
    for axis in 0..3 {
        lo[axis] = a[axis].min(b[axis]);
        hi[axis] = a[axis].max(b[axis]);
    }
    (lo, hi)
}

/// Bounding box of `[min, max] ∩ {p : (p - center)·normal >= 0}` — the part of
/// the box on the frame's front side.
///
/// Exact for any plane orientation: the clipped solid is convex, so its bounds
/// are the extremes over the box corners that satisfy the constraint plus the
/// points where box edges pierce the plane. `None` when nothing survives.
fn clip_aabb_above_plane(
    min: [f64; 3],
    max: [f64; 3],
    frame: &GateFrame,
) -> Option<([f64; 3], [f64; 3])> {
    let corners = aabb_corners(min, max);
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    let mut kept = false;
    for corner in corners {
        if frame.signed_distance(corner) >= 0.0 {
            kept = true;
            grow_extents(&mut lo, &mut hi, corner);
        }
    }
    for (start, end) in AABB_EDGES {
        let a = corners[start];
        let b = corners[end];
        let da = frame.signed_distance(a);
        let db = frame.signed_distance(b);
        if (da >= 0.0) == (db >= 0.0) {
            continue;
        }
        let span = da - db;
        if span == 0.0 {
            continue;
        }
        let t = da / span;
        let point = [
            a[0] + (b[0] - a[0]) * t,
            a[1] + (b[1] - a[1]) * t,
            a[2] + (b[2] - a[2]) * t,
        ];
        kept = true;
        grow_extents(&mut lo, &mut hi, point);
    }
    if !kept {
        return None;
    }
    Some((lo, hi))
}

/// Bounding box of `[min, max] ∩ {p : (p - center)·normal <= 0}` — the part of
/// the box behind the frame's plane. Same exact construction as
/// [`clip_aabb_above_plane`].
fn clip_aabb_below_plane(
    min: [f64; 3],
    max: [f64; 3],
    frame: &GateFrame,
) -> Option<([f64; 3], [f64; 3])> {
    let corners = aabb_corners(min, max);
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    let mut kept = false;
    for corner in corners {
        if frame.signed_distance(corner) <= 0.0 {
            kept = true;
            grow_extents(&mut lo, &mut hi, corner);
        }
    }
    for (start, end) in AABB_EDGES {
        let a = corners[start];
        let b = corners[end];
        let da = frame.signed_distance(a);
        let db = frame.signed_distance(b);
        if (da <= 0.0) == (db <= 0.0) {
            continue;
        }
        let span = da - db;
        if span == 0.0 {
            continue;
        }
        let t = da / span;
        let point = [
            a[0] + (b[0] - a[0]) * t,
            a[1] + (b[1] - a[1]) * t,
            a[2] + (b[2] - a[2]) * t,
        ];
        kept = true;
        grow_extents(&mut lo, &mut hi, point);
    }
    if !kept {
        return None;
    }
    Some((lo, hi))
}

/// Both halves of a box that straddles a portal plane, each expressed in its
/// own dimension, so collision, culling and split rendering all read one
/// record.
#[derive(Clone, Debug, PartialEq)]
pub struct PortalStraddleSplit {
    /// Gate the box straddles.
    pub gate_id: u64,
    /// Dimension the local (front-side) box lives in.
    pub source_dim: String,
    /// Dimension the crossed box lives in.
    pub target_dim: String,
    /// Front-side remainder, in `source_dim` coordinates.
    pub source_min: [f64; 3],
    pub source_max: [f64; 3],
    /// Crossed remainder, mapped into `target_dim` coordinates.
    pub target_min: [f64; 3],
    pub target_max: [f64; 3],
    /// Share of the box's plane-normal extent that is on the destination side,
    /// `0.0..=1.0` — the split-render blend weight.
    pub crossing_fraction: f32,
}

/// Split an entity or projectile AABB that straddles an active portal plane.
///
/// For the first gate in `gates` (in slice order, so a caller passes them
/// nearest-first) that satisfies all of:
///
/// * `gate.source_dim == dim`,
/// * a non-degenerate rectangle,
/// * the box spans the plane strictly (`front-extent > 0` and
///   `back-extent > 0`), and
/// * the box's in-plane extent overlaps the rectangle,
///
/// returns the front-side remainder clipped by the plane, the crossed remainder
/// mapped through the same depth-mirroring transform
/// [`cross_portal_step`] uses, and `crossing_fraction`. Both remainders are the
/// exact bounding boxes of convex clippings; the mapped side is the usual
/// axis-aligned bound of a rotated box, which is exact for the axis-aligned
/// frames every vanilla portal uses.
///
/// `None` means "no split": a box fully on one side, a box that grazes the
/// plane without spanning it, a box that misses the rectangle, or a dimension
/// with no gate at all.
pub fn split_straddling_aabb(
    min: [f64; 3],
    max: [f64; 3],
    dim: &str,
    gates: &[SeamlessGateSpec],
) -> Option<PortalStraddleSplit> {
    let (lo, hi) = sanitize_aabb(min, max);
    let corners = aabb_corners(lo, hi);
    for gate in gates {
        if gate.source_dim != dim {
            continue;
        }
        let source = gate.source_frame();
        if source.half_width <= GATE_MIN_VIEW_EXTENT || source.half_height <= GATE_MIN_VIEW_EXTENT {
            continue;
        }
        let mut depth_lo = f64::INFINITY;
        let mut depth_hi = f64::NEG_INFINITY;
        let mut right_lo = f64::INFINITY;
        let mut right_hi = f64::NEG_INFINITY;
        let mut up_lo = f64::INFINITY;
        let mut up_hi = f64::NEG_INFINITY;
        for corner in corners {
            let [right, up, depth] = source.local(corner);
            if depth < depth_lo {
                depth_lo = depth;
            }
            if depth > depth_hi {
                depth_hi = depth;
            }
            if right < right_lo {
                right_lo = right;
            }
            if right > right_hi {
                right_hi = right;
            }
            if up < up_lo {
                up_lo = up;
            }
            if up > up_hi {
                up_hi = up;
            }
        }
        if !(depth_lo < 0.0 && depth_hi > 0.0) {
            continue;
        }
        let half_width = f64::from(source.half_width);
        let half_height = f64::from(source.half_height);
        if right_hi < -half_width || right_lo > half_width {
            continue;
        }
        if up_hi < -half_height || up_lo > half_height {
            continue;
        }
        let Some((source_min, source_max)) = clip_aabb_above_plane(lo, hi, &source) else {
            continue;
        };
        let Some((crossed_min, crossed_max)) = clip_aabb_below_plane(lo, hi, &source) else {
            continue;
        };
        let destination = gate.destination_frame();
        let scale = f64::from(sanitize_scale_ratio(gate.scale_ratio));
        let mut target_min = [f64::INFINITY; 3];
        let mut target_max = [f64::NEG_INFINITY; 3];
        for corner in aabb_corners(crossed_min, crossed_max) {
            grow_extents(
                &mut target_min,
                &mut target_max,
                gate_point_to_destination(&source, &destination, corner, scale),
            );
        }
        let span = depth_hi - depth_lo;
        let crossing_fraction = if span > 0.0 {
            (-depth_lo / span).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        return Some(PortalStraddleSplit {
            gate_id: gate.gate_id,
            source_dim: gate.source_dim.clone(),
            target_dim: gate.target_dim.clone(),
            source_min,
            source_max,
            target_min,
            target_max,
            crossing_fraction,
        });
    }
    None
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_hint() -> PortalPrefetchHint {
        PortalPrefetchHint {
            transfer_id: 42,
            target_dim_id: "minecraft:the_nether".to_string(),
            target_center_chunk: [10, -4],
            prefetch_radius: 2,
            portal_pos: [80.0, 64.0, -32.0],
            target_spawn: [10.0, 64.0, -4.0],
            target_yaw: 90.5,
            target_pitch: -12.25,
            target_sky_rgb: [0.9, 0.4, 0.2],
            target_fog_rgb: [0.5, 0.2, 0.1],
        }
    }

    fn sample_commit() -> SeamlessDimCommit {
        SeamlessDimCommit {
            transfer_id: 42,
            target_dim_id: "minecraft:the_nether".to_string(),
            landing_pos: [10.0, 65.0, -4.0],
            landing_vel: [0.0, 0.0, 4.2],
            landing_yaw: 90.5,
            landing_pitch: -12.25,
            crossfade_ms: DEFAULT_CROSSFADE_MS,
            keep_momentum: true,
        }
    }

    /// Hand-build a raw PrefetchHint body so tests can inject hostile bytes
    /// the sanitizer would otherwise scrub.
    fn raw_hint_bytes(radius: u8, yaw_bits: u32) -> Vec<u8> {
        let mut w = WireWriter::new();
        w.raw(&SEAMLESS_PORTAL_MAGIC);
        w.write_u8(SEAMLESS_PORTAL_VERSION);
        w.write_u8(TAG_PREFETCH_HINT);
        w.write_u64(7);
        w.write_bytes(b"minecraft:the_nether");
        w.write_i32(1);
        w.write_i32(2);
        w.write_u8(radius);
        for _ in 0..6 {
            w.write_f64(0.0);
        }
        w.write_f32(f32::from_bits(yaw_bits));
        w.write_f32(0.0);
        for _ in 0..6 {
            w.write_f32(0.0);
        }
        w.into_vec()
    }

    fn raw_hint_bytes_with_dim(dim: &[u8]) -> Vec<u8> {
        let mut w = WireWriter::new();
        w.raw(&SEAMLESS_PORTAL_MAGIC);
        w.write_u8(SEAMLESS_PORTAL_VERSION);
        w.write_u8(TAG_PREFETCH_HINT);
        w.write_u64(7);
        w.write_bytes(dim);
        w.write_i32(1);
        w.write_i32(2);
        w.write_u8(1);
        for _ in 0..6 {
            w.write_f64(0.0);
        }
        for _ in 0..8 {
            w.write_f32(0.0);
        }
        w.into_vec()
    }

    // -- 1. Wire codec -------------------------------------------------------

    #[test]
    fn codec_roundtrips_all_four_variants() {
        let packets = [
            SeamlessPortalPacket::PrefetchHint(sample_hint()),
            SeamlessPortalPacket::PrefetchCancel { transfer_id: 42 },
            SeamlessPortalPacket::CommitTransfer(sample_commit()),
            SeamlessPortalPacket::PrefetchAck {
                transfer_id: 42,
                ready_chunks: 17,
                total_chunks: 25,
            },
        ];
        for packet in &packets {
            let bytes = encode_seamless_portal_packet(packet);
            assert_eq!(&bytes[..4], b"MSP1");
            assert_eq!(bytes[4], SEAMLESS_PORTAL_VERSION);
            let decoded = decode_seamless_portal_packet(&bytes).unwrap();
            assert_eq!(&decoded, packet);
        }
    }

    #[test]
    fn codec_rejects_adversarial_input() {
        let good = encode_seamless_portal_packet(&SeamlessPortalPacket::PrefetchHint(sample_hint()));

        // Wrong magic.
        let mut bad = good.clone();
        bad[0] = b'X';
        assert_eq!(
            decode_seamless_portal_packet(&bad),
            Err(SeamlessPortalError::BadMagic)
        );

        // Wrong version.
        let mut bad = good.clone();
        bad[4] = 2;
        assert_eq!(
            decode_seamless_portal_packet(&bad),
            Err(SeamlessPortalError::UnsupportedVersion(2))
        );

        // Truncated payload.
        assert!(decode_seamless_portal_packet(&good[..good.len() - 1]).is_err());
        assert!(decode_seamless_portal_packet(&[]).is_err());
        assert!(decode_seamless_portal_packet(&good[..5]).is_err());

        // Trailing garbage.
        let mut bad = good.clone();
        bad.push(0);
        assert!(decode_seamless_portal_packet(&bad).is_err());

        // Unknown tag.
        let mut bad = good.clone();
        bad[5] = 0x7f;
        assert_eq!(
            decode_seamless_portal_packet(&bad),
            Err(SeamlessPortalError::UnknownTag(0x7f))
        );

        // NaN / infinite floats fail closed.
        for bits in [f32::NAN.to_bits(), f32::INFINITY.to_bits(), f32::NEG_INFINITY.to_bits()]
        {
            assert!(matches!(
                decode_seamless_portal_packet(&raw_hint_bytes(1, bits)),
                Err(SeamlessPortalError::NonFiniteFloat(_))
            ));
        }

        // prefetch_radius above the cap.
        assert!(matches!(
            decode_seamless_portal_packet(&raw_hint_bytes(MAX_PREFETCH_RADIUS + 1, 0)),
            Err(SeamlessPortalError::RadiusOutOfBounds { .. })
        ));
        // Radius at the cap decodes fine.
        assert!(decode_seamless_portal_packet(&raw_hint_bytes(MAX_PREFETCH_RADIUS, 0)).is_ok());

        // Dimension id over 128 bytes.
        let long_dim = vec![b'a'; MAX_DIM_ID_BYTES + 1];
        assert!(matches!(
            decode_seamless_portal_packet(&raw_hint_bytes_with_dim(&long_dim)),
            Err(SeamlessPortalError::Wire(ProtoError::LengthOutOfBounds { .. }))
        ));
        // Exactly 128 bytes is fine.
        let ok_dim = vec![b'a'; MAX_DIM_ID_BYTES];
        assert!(decode_seamless_portal_packet(&raw_hint_bytes_with_dim(&ok_dim)).is_ok());
    }

    #[test]
    fn codec_encoder_sanitizes_hostile_fields() {
        let mut hint = sample_hint();
        hint.prefetch_radius = 200;
        hint.target_yaw = f32::NAN;
        hint.target_dim_id = "x".repeat(300);
        let decoded = decode_seamless_portal_packet(&encode_seamless_portal_packet(
            &SeamlessPortalPacket::PrefetchHint(hint),
        ))
        .unwrap();
        let SeamlessPortalPacket::PrefetchHint(h) = decoded else {
            panic!("expected hint");
        };
        assert_eq!(h.prefetch_radius, MAX_PREFETCH_RADIUS);
        assert_eq!(h.target_yaw, 0.0);
        assert!(h.target_dim_id.len() <= MAX_DIM_ID_BYTES);
    }

    // -- 2. Coordinate mapping ----------------------------------------------

    #[test]
    fn nether_scaling_is_exact_eighth() {
        let (dim, pos) = resolve_portal_destination(
            "minecraft:overworld",
            [800.0, 64.0, -160.0],
            &PortalKind::Nether,
        );
        assert_eq!(dim, "minecraft:the_nether");
        assert_eq!(pos, [100.0, 64.0, -20.0]);

        let (dim, pos) = resolve_portal_destination(
            "minecraft:the_nether",
            [100.0, 40.0, -20.0],
            &PortalKind::Nether,
        );
        assert_eq!(dim, "minecraft:overworld");
        assert_eq!(pos, [800.0, 40.0, -160.0]);
    }

    #[test]
    fn nether_scaling_clamps_to_world_border() {
        let (_, pos) = resolve_portal_destination(
            "minecraft:overworld",
            [f64::MAX, 64.0, -f64::MAX],
            &PortalKind::Nether,
        );
        assert_eq!(pos[0], WORLD_BORDER_LIMIT);
        assert_eq!(pos[2], -WORLD_BORDER_LIMIT);
    }

    #[test]
    fn end_portal_platform_and_spawn_fallback() {
        let (dim, pos) =
            resolve_portal_destination("minecraft:overworld", [0.0, 30.0, 0.0], &PortalKind::End);
        assert_eq!(dim, "minecraft:the_end");
        assert_eq!(pos, [100.5, 49.0, 0.5]);

        let (dim, pos) =
            resolve_portal_destination("minecraft:the_end", [100.5, 49.0, 0.5], &PortalKind::End);
        assert_eq!(dim, "minecraft:overworld");
        assert_eq!(pos, OVERWORLD_SPAWN_FALLBACK);
    }

    #[test]
    fn custom_mod_dimensions_scale_or_fixed_spawn() {
        // Twilight Forest-style: coord scaling into a custom dimension.
        let kind = PortalKind::Custom {
            target_dim_id: "twilightforest:twilight_forest".to_string(),
            coord_scale: 0.5,
            fixed_spawn: None,
        };
        let (dim, pos) =
            resolve_portal_destination("minecraft:overworld", [400.0, 80.0, -200.0], &kind);
        assert_eq!(dim, "twilightforest:twilight_forest");
        assert_eq!(pos, [200.0, 80.0, -100.0]);

        // Aether-style: fixed spawn point wins over scaling.
        let kind = PortalKind::Custom {
            target_dim_id: "mymod:sky_realm".to_string(),
            coord_scale: 2.0,
            fixed_spawn: Some([1234.0, 90.0, -567.0]),
        };
        let (dim, pos) = resolve_portal_destination("minecraft:overworld", [1.0, 2.0, 3.0], &kind);
        assert_eq!(dim, "mymod:sky_realm");
        assert_eq!(pos, [1234.0, 90.0, -567.0]);

        // Degenerate scales sanitize to identity rather than NaN/inf.
        for bad in [0.0, -3.0, f64::NAN, f64::INFINITY] {
            let kind = PortalKind::Custom {
                target_dim_id: "mymod:x".to_string(),
                coord_scale: bad,
                fixed_spawn: None,
            };
            let (_, pos) = resolve_portal_destination("minecraft:overworld", [10.0, 64.0, 20.0], &kind);
            assert_eq!(pos, [10.0, 64.0, 20.0]);
        }
    }

    // -- 3. Chunk prefetch planner ------------------------------------------

    #[test]
    fn enumerate_prefetch_chunks_is_nearest_first_and_bounded() {
        // Radius 0: just the landing chunk.
        assert_eq!(enumerate_prefetch_chunks([5, -3], 0), vec![[5, -3]]);

        // Radius 3: exactly 49 unique chunks, center first.
        let chunks = enumerate_prefetch_chunks([5, -3], MAX_PREFETCH_RADIUS);
        assert_eq!(chunks.len(), 49);
        assert_eq!(chunks[0], [5, -3]);
        let unique: BTreeSet<(i32, i32)> = chunks.iter().map(|c| (c[0], c[1])).collect();
        assert_eq!(unique.len(), 49);
        for c in &chunks {
            assert!((c[0] - 5).abs() <= 3 && (c[1] + 3).abs() <= 3);
        }
        // Chebyshev-nearest-first: no ring-2 chunk before all ring-1 chunks.
        let ring1_end = chunks.iter().position(|c| {
            (c[0] - 5).abs().max((c[1] + 3).abs()) == 2
        });
        assert!(ring1_end.is_some());
        assert!(chunks[..ring1_end.unwrap()].iter().all(|c| {
            (c[0] - 5).abs().max((c[1] + 3).abs()) <= 1
        }));

        // Radius above the cap clamps to 49 chunks.
        assert_eq!(enumerate_prefetch_chunks([0, 0], 200).len(), 49);
    }

    // -- 4. Proximity tracker hysteresis ------------------------------------

    fn site(portal_pos: [f64; 3]) -> PortalSite {
        PortalSite {
            key: 7,
            hint: PortalPrefetchHint {
                transfer_id: 0,
                portal_pos,
                ..sample_hint()
            },
        }
    }

    #[test]
    fn proximity_tracker_hysteresis_has_no_thrash() {
        let mut tracker = PortalProximityTracker::new(true);
        let portal = site([0.0, 64.0, 0.0]);

        // 14m away: inside the 16m trigger band → start.
        let action = tracker.update([14.0, 64.0, 0.0], Some(&portal), 100);
        let ProximityAction::StartPrefetch(hint) = action else {
            panic!("expected StartPrefetch, got {action:?}");
        };
        assert_eq!(tracker.active_transfer_id(), Some(hint.transfer_id));

        // 18m away: outside trigger but inside the 22m cancel band → hold.
        for tick in 101..110 {
            assert_eq!(
                tracker.update([18.0, 64.0, 0.0], Some(&portal), tick),
                ProximityAction::None
            );
        }
        assert!(tracker.active_transfer_id().is_some());

        // Past 22m: clean cancel with the same transfer id.
        assert_eq!(
            tracker.update([23.0, 64.0, 0.0], Some(&portal), 110),
            ProximityAction::CancelPrefetch(hint.transfer_id)
        );
        assert_eq!(tracker.active_transfer_id(), None);

        // Re-approach starts a fresh transfer id.
        let action = tracker.update([10.0, 64.0, 0.0], Some(&portal), 111);
        let ProximityAction::StartPrefetch(hint2) = action else {
            panic!("expected StartPrefetch");
        };
        assert_ne!(hint2.transfer_id, hint.transfer_id);
    }

    #[test]
    fn proximity_tracker_vanilla_client_falls_back() {
        let mut tracker = PortalProximityTracker::new(false);
        let portal = site([0.0, 64.0, 0.0]);
        assert!(!tracker.can_use_seamless_commit());
        assert!(!tracker.client_supports_seamless());
        // Hints may still be computed, but the commit gate stays closed so the
        // caller sends a standard Protocol 767 Respawn instead.
        assert!(matches!(
            tracker.update([5.0, 64.0, 0.0], Some(&portal), 1),
            ProximityAction::StartPrefetch(_)
        ));
        assert!(!tracker.can_use_seamless_commit());
    }

    #[test]
    fn proximity_tracker_far_player_and_missing_portal_are_noops() {
        let mut tracker = PortalProximityTracker::new(true);
        let portal = site([0.0, 64.0, 0.0]);
        assert_eq!(tracker.update([100.0, 64.0, 0.0], Some(&portal), 1), ProximityAction::None);
        assert_eq!(tracker.update([0.0, 64.0, 0.0], None, 2), ProximityAction::None);
        // NaN player position fails closed (treated as far).
        assert_eq!(
            tracker.update([f64::NAN, 64.0, 0.0], Some(&portal), 3),
            ProximityAction::None
        );
    }

    // -- 5. Client crossfade state machine ----------------------------------

    #[test]
    fn seamless_lifecycle_suppresses_loading_and_crossfades() {
        let mut state = SeamlessDimTransitionState::new();
        state.set_current_atmosphere([0.1, 0.2, 0.3], [0.4, 0.5, 0.6]);

        let hint = sample_hint(); // radius 2 → 25 chunks, target sky [0.9,0.4,0.2]
        state.on_prefetch_hint(&hint);
        assert_eq!(state.standby_dim_id(), Some("minecraft:the_nether"));
        assert_eq!(state.standby_progress(), Some((0, 25)));

        // Stream every enumerated chunk; each in-range chunk acks exactly once.
        let mut last_ack = None;
        for c in enumerate_prefetch_chunks(hint.target_center_chunk, hint.prefetch_radius) {
            if let Some(pkt) = state.mark_standby_chunk_ready(c[0], c[1]) {
                last_ack = Some(pkt);
            }
        }
        // Out-of-range and duplicate chunks produce nothing.
        assert!(state.mark_standby_chunk_ready(999, 999).is_none());
        assert!(state.mark_standby_chunk_ready(10, -4).is_none());
        let Some(SeamlessPortalPacket::PrefetchAck {
            ready_chunks,
            total_chunks,
            transfer_id,
        }) = last_ack
        else {
            panic!("expected final PrefetchAck");
        };
        assert_eq!((ready_chunks, total_chunks), (25, 25));
        assert_eq!(transfer_id, hint.transfer_id);
        assert_eq!(state.standby_progress(), Some((25, 25)));

        // Commit: loading screen suppressed, crossfade starts at progress 0.
        let mut commit = sample_commit();
        commit.crossfade_ms = 200;
        state.on_commit_transfer(&commit);
        assert!(state.should_suppress_loading_screen("minecraft:the_nether"));
        assert!(!state.should_suppress_loading_screen("minecraft:overworld"));
        assert!(state.standby_dim_id().is_none());

        let (sky0, fog0, p0) = state.blended_sky_and_fog().expect("crossfade active");
        assert_eq!(p0, 0.0);
        assert_eq!(sky0, [0.1, 0.2, 0.3]);
        assert_eq!(fog0, [0.4, 0.5, 0.6]);

        // Half duration: smoothstep(0.5) == 0.5 — colors midway, no NaN.
        state.advance_ms(100.0);
        let (sky, fog, p) = state.blended_sky_and_fog().unwrap();
        assert!((p - 0.5).abs() < 1e-6);
        for v in sky.iter().chain(fog.iter()).chain([&p]) {
            assert!(v.is_finite());
        }
        assert!((sky[0] - 0.5).abs() < 1e-6); // lerp(0.1 → 0.9) at t=0.5

        // Finish: target colors reached, then blended returns None forever.
        state.advance_ms(100.0);
        assert!(state.blended_sky_and_fog().is_none());
        state.advance_ms(50.0);
        assert!(state.blended_sky_and_fog().is_none());
        assert!(state.should_suppress_loading_screen("minecraft:the_nether"));

        // Non-finite / non-positive deltas never corrupt the state.
        let mut fresh = SeamlessDimTransitionState::new();
        fresh.on_prefetch_hint(&hint);
        let mut c2 = sample_commit();
        c2.transfer_id = hint.transfer_id;
        fresh.on_commit_transfer(&c2);
        fresh.advance_ms(f32::NAN);
        fresh.advance_ms(-5.0);
        let (_, _, p) = fresh.blended_sky_and_fog().unwrap();
        assert_eq!(p, 0.0);
    }

    #[test]
    fn prefetch_cancel_and_mismatched_ids_are_safe() {
        let mut state = SeamlessDimTransitionState::new();
        state.on_prefetch_hint(&sample_hint());
        // Wrong transfer id: standby survives.
        assert!(!state.on_prefetch_cancel(999));
        assert!(state.standby_dim_id().is_some());
        // Right id: dropped; further chunk-ready calls are no-ops.
        assert!(state.on_prefetch_cancel(42));
        assert!(state.standby_dim_id().is_none());
        assert!(state.mark_standby_chunk_ready(10, -4).is_none());
    }

    #[test]
    fn commit_without_standby_still_crossfades_safely() {
        let mut state = SeamlessDimTransitionState::new();
        state.set_current_atmosphere([1.0, 1.0, 1.0], [1.0, 1.0, 1.0]);
        state.on_commit_transfer(&sample_commit());
        assert!(state.should_suppress_loading_screen("minecraft:the_nether"));
        // Static crossfade (current → current): progress advances, colors stay put.
        state.advance_ms(140.0);
        let (sky, _, p) = state.blended_sky_and_fog().unwrap();
        assert!(p.is_finite() && p > 0.0);
        assert_eq!(sky, [1.0, 1.0, 1.0]);
    }

    // -- 6. Seamless gate wire contract ------------------------------------

    fn sample_gate() -> SeamlessGateSpec {
        SeamlessGateSpec {
            gate_id: 0xfeed_face,
            source_dim: "minecraft:overworld".to_string(),
            target_dim: "minecraft:the_nether".to_string(),
            source_center: [0.0, 64.0, 0.0],
            source_normal: [0.0, 0.0, 1.0],
            source_right: [1.0, 0.0, 0.0],
            source_up: [0.0, 1.0, 0.0],
            half_width: 2.0,
            half_height: 3.0,
            target_center: [100.0, 64.0, 0.0],
            target_normal: [0.0, 0.0, -1.0],
            yaw_delta_deg: 180.0,
            scale_ratio: 1.0,
            max_recursion: DEFAULT_GATE_MAX_RECURSION,
        }
    }

    /// Hand-build a raw RegisterGate body so tests can inject values the
    /// encoder would clamp, repair or sanitize.
    fn raw_register_gate(
        source_normal: [f32; 3],
        half_width: f32,
        half_height: f32,
        yaw_delta_deg: f32,
        scale_ratio: f32,
        max_recursion: u8,
    ) -> Vec<u8> {
        let mut w = WireWriter::new();
        w.raw(&SEAMLESS_PORTAL_MAGIC);
        w.write_u8(SEAMLESS_PORTAL_VERSION);
        w.write_u8(TAG_REGISTER_GATE);
        w.write_u64(9);
        w.write_bytes(b"minecraft:overworld");
        w.write_bytes(b"minecraft:the_nether");
        for _ in 0..3 {
            w.write_f64(0.0);
        }
        for component in source_normal {
            w.write_f32(component);
        }
        for axis in 0..3 {
            w.write_f32(if axis == 0 { 1.0 } else { 0.0 }); // source_right
        }
        for axis in 0..3 {
            w.write_f32(if axis == 1 { 1.0 } else { 0.0 }); // source_up
        }
        w.write_f32(half_width);
        w.write_f32(half_height);
        for _ in 0..3 {
            w.write_f64(0.0);
        }
        for axis in 0..3 {
            w.write_f32(if axis == 2 { 1.0 } else { 0.0 }); // target_normal
        }
        w.write_f32(yaw_delta_deg);
        w.write_f32(scale_ratio);
        w.write_u8(max_recursion);
        w.into_vec()
    }

    fn raw_portal_chunk_slice(payload_len: usize) -> Vec<u8> {
        let mut w = WireWriter::new();
        w.raw(&SEAMLESS_PORTAL_MAGIC);
        w.write_u8(SEAMLESS_PORTAL_VERSION);
        w.write_u8(TAG_PORTAL_CHUNK_SLICE);
        w.write_u64(3);
        w.write_bytes(b"minecraft:the_nether");
        w.write_i32(-4);
        w.write_i32(9);
        w.write_bytes(&vec![0x5au8; payload_len]);
        w.into_vec()
    }

    fn chunk_payload() -> PortalChunkPayload {
        PortalChunkPayload::new(vec![1, 2, 3, 4, 5, 6, 7, 8]).expect("bounded payload")
    }

    #[test]
    fn seamless_gate_wire_roundtrip_keeps_legacy_tag_bytes() {
        // Phase-1 discrimants are frozen: a Phase-1 peer must keep decoding.
        let legacy = [
            (
                0x01,
                SeamlessPortalPacket::PrefetchHint(sample_hint()),
            ),
            (
                0x02,
                SeamlessPortalPacket::PrefetchCancel { transfer_id: 42 },
            ),
            (
                0x03,
                SeamlessPortalPacket::CommitTransfer(sample_commit()),
            ),
            (
                0x04,
                SeamlessPortalPacket::PrefetchAck {
                    transfer_id: 42,
                    ready_chunks: 3,
                    total_chunks: 25,
                },
            ),
        ];
        for (tag, packet) in &legacy {
            let bytes = encode_seamless_portal_packet(packet);
            assert_eq!(&bytes[..4], b"MSP1");
            assert_eq!(bytes[4], SEAMLESS_PORTAL_VERSION);
            assert_eq!(bytes[5], *tag, "frozen legacy tag byte drifted");
            assert_eq!(&decode_seamless_portal_packet(&bytes).unwrap(), packet);
        }

        let gates = [
            (
                0x05,
                SeamlessPortalPacket::RegisterGate(sample_gate()),
            ),
            (
                0x06,
                SeamlessPortalPacket::RemoveGate { gate_id: 0xfeed_face },
            ),
            (
                0x07,
                SeamlessPortalPacket::PortalChunkSlice {
                    gate_id: 0xfeed_face,
                    dim_id: "minecraft:the_nether".to_string(),
                    cx: -4,
                    cz: 9,
                    chunk_payload: chunk_payload(),
                },
            ),
        ];
        for (tag, packet) in &gates {
            let bytes = encode_seamless_portal_packet(packet);
            assert_eq!(&bytes[..4], b"MSP1");
            assert_eq!(bytes[4], SEAMLESS_PORTAL_VERSION);
            assert_eq!(bytes[5], *tag);
            let decoded = decode_seamless_portal_packet(&bytes).unwrap();
            assert_eq!(&decoded, packet);
        }

        // The gate spec survives verbatim: no silent normalization of a valid
        // frame, and the constructor defaults are the identity transform.
        let SeamlessPortalPacket::RegisterGate(decoded) =
            decode_seamless_portal_packet(&encode_seamless_portal_packet(
                &SeamlessPortalPacket::RegisterGate(sample_gate()),
            ))
            .unwrap()
        else {
            panic!("expected RegisterGate");
        };
        assert_eq!(decoded, sample_gate());
        assert!(decoded.validate().is_ok());

        let identity = SeamlessGateSpec::new(
            5,
            "minecraft:overworld",
            "minecraft:the_end",
            [1.0, 2.0, 3.0],
            [4.0, 5.0, 6.0],
        );
        assert_eq!(identity.source_normal, [0.0, 0.0, 1.0]);
        assert_eq!(identity.source_right, [1.0, 0.0, 0.0]);
        assert_eq!(identity.source_up, [0.0, 1.0, 0.0]);
        assert_eq!((identity.half_width, identity.half_height), (1.0, 1.0));
        assert_eq!(identity.target_normal, identity.source_normal);
        assert_eq!(identity.yaw_delta_deg, 0.0);
        assert_eq!(identity.scale_ratio, 1.0);
        assert_eq!(identity.max_recursion, DEFAULT_GATE_MAX_RECURSION);
        assert!(identity.validate().is_ok());
    }

    #[test]
    fn seamless_gate_wire_rejects_out_of_bounds_fields() {
        // Baseline raw frame decodes.
        assert!(decode_seamless_portal_packet(&raw_register_gate(
            [0.0, 0.0, 1.0],
            2.0,
            3.0,
            180.0,
            1.0,
            DEFAULT_GATE_MAX_RECURSION
        ))
        .is_ok());

        for (frame, field) in [
            (
                raw_register_gate([0.0, 0.0, 1.0], MAX_GATE_HALF_EXTENT + 1.0, 3.0, 0.0, 1.0, 1),
                "half_width",
            ),
            (
                raw_register_gate([0.0, 0.0, 1.0], -1.0, 3.0, 0.0, 1.0, 1),
                "half_width",
            ),
            (
                raw_register_gate([0.0, 0.0, 1.0], 2.0, MAX_GATE_HALF_EXTENT + 1.0, 0.0, 1.0, 1),
                "half_height",
            ),
            (
                raw_register_gate([0.0, 0.0, 1.0], 2.0, 3.0, 400.0, 1.0, 1),
                "yaw_delta_deg",
            ),
            (
                raw_register_gate([0.0, 0.0, 1.0], 2.0, 3.0, 0.0, 0.0, 1),
                "scale_ratio",
            ),
            (
                raw_register_gate(
                    [0.0, 0.0, 1.0],
                    2.0,
                    3.0,
                    0.0,
                    MAX_GATE_SCALE_RATIO * 2.0,
                    1,
                ),
                "scale_ratio",
            ),
            (
                raw_register_gate([0.0, 0.0, 1.0], 2.0, 3.0, 0.0, 1.0, MAX_GATE_RECURSION + 1),
                "max_recursion",
            ),
            // A forged gate with no plane fails closed instead of being drawn
            // against a substituted frame.
            (
                raw_register_gate([0.0, 0.0, 0.0], 2.0, 3.0, 0.0, 1.0, 1),
                "source_normal",
            ),
        ] {
            assert!(
                matches!(
                    decode_seamless_portal_packet(&frame),
                    Err(SeamlessPortalError::GateFieldOutOfBounds { field: got }) if got == field
                ),
                "expected the wire to reject out-of-bounds {field}"
            );
        }

        // Non-finite gate floats fail closed like every other float field.
        assert!(matches!(
            decode_seamless_portal_packet(&raw_register_gate(
                [0.0, 0.0, 1.0],
                f32::NAN,
                3.0,
                0.0,
                1.0,
                1
            )),
            Err(SeamlessPortalError::NonFiniteFloat(_))
        ));

        // The chunk-slice payload is bounded, exactly and on decode.
        assert!(decode_seamless_portal_packet(&raw_portal_chunk_slice(
            MAX_PORTAL_CHUNK_SLICE_BYTES
        ))
        .is_ok());
        assert!(matches!(
            decode_seamless_portal_packet(&raw_portal_chunk_slice(
                MAX_PORTAL_CHUNK_SLICE_BYTES + 1
            )),
            Err(SeamlessPortalError::Wire(
                ProtoError::LengthOutOfBounds { .. }
            ))
        ));
        // ... and cannot be constructed over-size either, so the encoder never
        // truncates a chunk payload behind the caller's back.
        assert!(matches!(
            PortalChunkPayload::new(vec![0u8; MAX_PORTAL_CHUNK_SLICE_BYTES + 1]),
            Err(SeamlessPortalError::ChunkPayloadTooLarge { .. })
        ));
        assert!(PortalChunkPayload::empty().is_empty());
        assert_eq!(
            chunk_payload().as_slice(),
            [1u8, 2, 3, 4, 5, 6, 7, 8].as_slice()
        );

        // Trailing garbage and undefined tags stay rejected.
        let mut good =
            encode_seamless_portal_packet(&SeamlessPortalPacket::RegisterGate(sample_gate()));
        good.push(0);
        assert!(decode_seamless_portal_packet(&good).is_err());
        let mut bad_tag =
            encode_seamless_portal_packet(&SeamlessPortalPacket::RemoveGate { gate_id: 1 });
        bad_tag[5] = 0x08;
        assert_eq!(
            decode_seamless_portal_packet(&bad_tag),
            Err(SeamlessPortalError::UnknownTag(0x08))
        );

        // The pre-flight validator reports what the encoder had to repair.
        let mut degenerate = sample_gate();
        degenerate.source_normal = [0.0, 0.0, 0.0];
        assert!(matches!(
            degenerate.validate(),
            Err(SeamlessPortalError::GateFieldOutOfBounds { field }) if field == "source_normal"
        ));
        // Repaired on the wire: a gate with no plane still round-trips as a
        // canonical +Z frame instead of emitting anything undecodable.
        let repaired = decode_seamless_portal_packet(&encode_seamless_portal_packet(
            &SeamlessPortalPacket::RegisterGate(degenerate),
        ))
        .unwrap();
        let SeamlessPortalPacket::RegisterGate(repaired) = repaired else {
            panic!("expected RegisterGate");
        };
        assert_eq!(repaired.source_normal, [0.0, 0.0, 1.0]);
        assert!(repaired.validate().is_ok());
    }

    // -- 7. Seamless gate camera + clip + walk-through ---------------------

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() <= 1e-5
    }

    fn close3(a: [f32; 3], b: [f32; 3]) -> bool {
        close(a[0], b[0]) && close(a[1], b[1]) && close(a[2], b[2])
    }

    fn close4(a: [f32; 4], b: [f32; 4]) -> bool {
        close(a[0], b[0]) && close(a[1], b[1]) && close(a[2], b[2]) && close(a[3], b[3])
    }

    /// A 180° gate: the destination faces the opposite way, one block offset.
    fn opposite_gate(scale_ratio: f32) -> SeamlessGateSpec {
        SeamlessGateSpec {
            scale_ratio,
            ..sample_gate()
        }
    }

    /// A 90° gate: the destination plane is the `-Z` plane, reached by walking
    /// along `+X` into the source plane.
    fn quarter_turn_gate() -> SeamlessGateSpec {
        SeamlessGateSpec {
            source_normal: [1.0, 0.0, 0.0],
            source_right: [0.0, 0.0, -1.0],
            source_up: [0.0, 1.0, 0.0],
            target_center: [500.0, 64.0, 0.0],
            target_normal: [0.0, 0.0, -1.0],
            yaw_delta_deg: 90.0,
            ..sample_gate()
        }
    }

    #[test]
    fn portal_virtual_camera_matches_180_and_90_degree_gate_rotation() {
        // 180°: eye two blocks in front of the source gate looking into it.
        let camera = portal_virtual_camera(
            [0.0, 64.0, 2.0],
            [0.0, 0.0, -1.0],
            [0.0, 1.0, 0.0],
            &opposite_gate(1.0),
        );
        // The destination normal is flipped, so the mirrored 2-block depth
        // offset lands two blocks along -(-Z) on the destination side.
        assert_eq!(camera.pos, [100.0, 64.0, 2.0]);
        assert!(close3(camera.forward, [0.0, 0.0, -1.0]));
        assert!(close3(camera.up, [0.0, 1.0, 0.0]));
        assert!(close3(camera.right, [1.0, 0.0, 0.0]));
        assert!(close(camera.yaw_delta_deg, 180.0));
        // The destination plane sits 2 blocks in front of the virtual camera,
        // with the kept side positive.
        assert!(close4(camera.near_clip_plane_view, [0.0, 0.0, -1.0, -2.0]));

        // Same-normal destination (`+Z → +Z`) rotates the viewer 180° about +Y
        // (det = +1 rigid transform): lateral +1.5 right becomes -1.5 in world X
        // while facing +Z out of the destination window, preserving handedness.
        let identity = SeamlessGateSpec {
            target_normal: [0.0, 0.0, 1.0],
            yaw_delta_deg: 0.0,
            ..sample_gate()
        };
        let camera = portal_virtual_camera(
            [1.5, 65.0, 2.0],
            [0.0, 0.0, -1.0],
            [0.0, 1.0, 0.0],
            &identity,
        );
        assert_eq!(camera.pos, [98.5, 65.0, -2.0]);
        assert!(close3(camera.forward, [0.0, 0.0, 1.0]));
        assert!(close3(camera.up, [0.0, 1.0, 0.0]));
        assert!(close3(camera.right, [-1.0, 0.0, 0.0]));
        assert!(close4(camera.near_clip_plane_view, [0.0, 0.0, -1.0, -2.0]));

        // scale_ratio is the destination/source size ratio, so a 1:2 gate
        // doubles the eye's distance from the plane.
        let camera = portal_virtual_camera(
            [0.0, 64.0, 2.0],
            [0.0, 0.0, -1.0],
            [0.0, 1.0, 0.0],
            &opposite_gate(2.0),
        );
        assert_eq!(camera.pos, [100.0, 64.0, 4.0]);
        assert!(close4(camera.near_clip_plane_view, [0.0, 0.0, -1.0, -4.0]));

        // 90°: walking along +X into a +X-facing gate lands on the destination
        // -Z plane, with the camera looking down -Z through it.
        let camera = portal_virtual_camera(
            [3.0, 64.0, 0.0],
            [-1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            &quarter_turn_gate(),
        );
        assert_eq!(camera.pos, [500.0, 64.0, 3.0]);
        assert!(close3(camera.forward, [0.0, 0.0, -1.0]));
        assert!(close3(camera.up, [0.0, 1.0, 0.0]));
        assert!(close3(camera.right, [1.0, 0.0, 0.0]));
        assert!(close(camera.yaw_delta_deg, 90.0));
        assert!(close4(camera.near_clip_plane_view, [0.0, 0.0, -1.0, -3.0]));

        // Total on hostile input: NaN positions and a zero-length gate basis
        // never produce a non-finite camera.
        let mut broken = sample_gate();
        broken.source_normal = [f32::NAN, 0.0, 0.0];
        broken.source_right = [0.0, 0.0, 0.0];
        broken.source_up = [0.0, 0.0, 0.0];
        let camera = portal_virtual_camera(
            [f64::NAN, 64.0, 0.0],
            [f32::NAN, 0.0, 0.0],
            [0.0, f32::INFINITY, 0.0],
            &broken,
        );
        for v in camera
            .pos
            .iter()
            .map(|v| *v as f32)
            .chain(camera.forward)
            .chain(camera.up)
            .chain(camera.right)
            .chain(camera.near_clip_plane_view)
        {
            assert!(v.is_finite(), "virtual camera leaked a non-finite value");
        }
    }

    fn det3(c0: [f32; 3], c1: [f32; 3], c2: [f32; 3]) -> f32 {
        dot3(cross3(c0, c1), c2)
    }

    #[test]
    fn portal_virtual_camera_is_rigid_det_plus_one_and_round_trips() {
        // Every N/S/E/W wall facing with its right-handed `(normal, right, yaw)`.
        let wall_facings: [([f32; 3], [f32; 3], f32); 4] = [
            ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], 0.0),    // South (+Z)
            ([1.0, 0.0, 0.0], [0.0, 0.0, -1.0], 90.0),  // East (+X)
            ([0.0, 0.0, -1.0], [-1.0, 0.0, 0.0], 180.0), // North (-Z)
            ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], -90.0), // West (-X)
        ];

        // Non-trivial off-axis camera basis to catch any lateral mirroring.
        let cam_pos = [1.25, 65.5, 2.75];
        let cam_forward = normalize3_or([0.35, -0.2, -0.9], [0.0, 0.0, -1.0]);
        let (cam_right, cam_up) = orthonormal_camera_axes(cam_forward, [0.0, 1.0, 0.0]);
        assert!(close(
            det3(cam_right, cam_up, [-cam_forward[0], -cam_forward[1], -cam_forward[2]]),
            1.0
        ));

        for &(s_norm, s_right, s_yaw) in &wall_facings {
            for &(t_norm, _t_right, t_yaw) in &wall_facings {
                let mut yaw_delta = t_yaw - s_yaw;
                if yaw_delta > 180.0 {
                    yaw_delta -= 360.0;
                } else if yaw_delta < -180.0 {
                    yaw_delta += 360.0;
                }
                let gate = SeamlessGateSpec {
                    source_normal: s_norm,
                    source_right: s_right,
                    source_up: [0.0, 1.0, 0.0],
                    target_center: [250.0, 80.0, -40.0],
                    target_normal: t_norm,
                    yaw_delta_deg: yaw_delta,
                    scale_ratio: 1.0,
                    ..sample_gate()
                };

                // Verify the spatial direction transform matrix M ∈ SO(3):
                // orthonormal columns and det(M) == +1.
                let sf = gate.source_frame();
                let df = gate.destination_frame();
                let mx = gate_direction_to_destination(&sf, &df, [1.0, 0.0, 0.0]);
                let my = gate_direction_to_destination(&sf, &df, [0.0, 1.0, 0.0]);
                let mz = gate_direction_to_destination(&sf, &df, [0.0, 0.0, 1.0]);
                assert!(close(det3(mx, my, mz), 1.0));
                assert!(close(dot3(mx, mx), 1.0));
                assert!(close(dot3(my, my), 1.0));
                assert!(close(dot3(mz, mz), 1.0));
                assert!(close(dot3(mx, my), 0.0));
                assert!(close(dot3(my, mz), 0.0));
                assert!(close(dot3(mz, mx), 0.0));

                // Virtual camera basis must have det([right, up, -forward]) == +1
                // and preserve lateral offset direction (M(cam_right) == right).
                let vcam = portal_virtual_camera(cam_pos, cam_forward, cam_up, &gate);
                let neg_fwd = [-vcam.forward[0], -vcam.forward[1], -vcam.forward[2]];
                assert!(close(det3(vcam.right, vcam.up, neg_fwd), 1.0));
                assert!(close3(
                    gate_direction_to_destination(&sf, &df, cam_right),
                    vcam.right
                ));

                // Round-trip through the paired reverse gate must recover the
                // exact original camera stance.
                let reverse = SeamlessGateSpec {
                    source_center: df.center,
                    source_normal: df.normal,
                    source_right: df.right,
                    source_up: df.up,
                    target_center: sf.center,
                    target_normal: sf.normal,
                    yaw_delta_deg: -yaw_delta,
                    scale_ratio: 1.0,
                    ..sample_gate()
                };
                let back = portal_virtual_camera(vcam.pos, vcam.forward, vcam.up, &reverse);
                assert!((back.pos[0] - cam_pos[0]).abs() <= 1e-5);
                assert!((back.pos[1] - cam_pos[1]).abs() <= 1e-5);
                assert!((back.pos[2] - cam_pos[2]).abs() <= 1e-5);
                assert!(close3(back.forward, cam_forward));
                assert!(close3(back.up, cam_up));
                assert!(close3(back.right, cam_right));
            }
        }

        // Floor (+Y) → Ceiling (-Y) and Floor (+Y) → Wall (-Z) portals also
        // preserve det = +1 and round-trip cleanly.
        let floor_to_ceiling = SeamlessGateSpec {
            source_normal: [0.0, 1.0, 0.0],
            source_right: [1.0, 0.0, 0.0],
            source_up: [0.0, 0.0, -1.0],
            target_center: [100.0, 96.0, 0.0],
            target_normal: [0.0, -1.0, 0.0],
            yaw_delta_deg: 180.0,
            ..sample_gate()
        };
        let vcam = portal_virtual_camera(cam_pos, cam_forward, cam_up, &floor_to_ceiling);
        assert!(close(
            det3(
                vcam.right,
                vcam.up,
                [-vcam.forward[0], -vcam.forward[1], -vcam.forward[2]]
            ),
            1.0
        ));
        let fdf = floor_to_ceiling.destination_frame();
        let fsf = floor_to_ceiling.source_frame();
        let ceiling_to_floor = SeamlessGateSpec {
            source_center: fdf.center,
            source_normal: fdf.normal,
            source_right: fdf.right,
            source_up: fdf.up,
            target_center: fsf.center,
            target_normal: fsf.normal,
            yaw_delta_deg: -180.0,
            ..sample_gate()
        };
        let back = portal_virtual_camera(vcam.pos, vcam.forward, vcam.up, &ceiling_to_floor);
        assert!((back.pos[0] - cam_pos[0]).abs() <= 1e-5);
        assert!((back.pos[1] - cam_pos[1]).abs() <= 1e-5);
        assert!((back.pos[2] - cam_pos[2]).abs() <= 1e-5);
        assert!(close3(back.forward, cam_forward));

        let floor_to_wall = SeamlessGateSpec {
            source_normal: [0.0, 1.0, 0.0],
            source_right: [1.0, 0.0, 0.0],
            source_up: [0.0, 0.0, -1.0],
            target_center: [100.0, 64.0, 0.0],
            target_normal: [0.0, 0.0, -1.0],
            yaw_delta_deg: 0.0,
            ..sample_gate()
        };
        let vcam = portal_virtual_camera(cam_pos, [0.0, -1.0, 0.0], [0.0, 0.0, -1.0], &floor_to_wall);
        assert!(close(
            det3(
                vcam.right,
                vcam.up,
                [-vcam.forward[0], -vcam.forward[1], -vcam.forward[2]]
            ),
            1.0
        ));

        // Collinear forward/up input still yields a proper det = +1 camera basis.
        let straight_down = portal_virtual_camera(
            [0.0, 66.0, 2.0],
            [0.0, -1.0, 0.0],
            [0.0, 1.0, 0.0],
            &opposite_gate(1.0),
        );
        assert!(close(
            det3(
                straight_down.right,
                straight_down.up,
                [
                    -straight_down.forward[0],
                    -straight_down.forward[1],
                    -straight_down.forward[2]
                ]
            ),
            1.0
        ));
    }

    /// Row-major, right-handed wgpu perspective: view space looks down `-Z`,
    /// `w = -z`, and depth spans `[0, 1]` from `near` to `far`.
    fn perspective_wgpu(near: f32, far: f32) -> [[f32; 4]; 4] {
        [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, far / (near - far), far * near / (near - far)],
            [0.0, 0.0, -1.0, 0.0],
        ]
    }

    fn clip(m: &[[f32; 4]; 4], v: [f32; 4]) -> [f32; 4] {
        let mut out = [0.0f32; 4];
        for (row, value) in out.iter_mut().enumerate() {
            *value = m[row][0] * v[0] + m[row][1] * v[1] + m[row][2] * v[2] + m[row][3] * v[3];
        }
        out
    }

    fn ndc_z(m: &[[f32; 4]; 4], point: [f32; 3]) -> f32 {
        let clip = clip(m, [point[0], point[1], point[2], 1.0]);
        clip[2] / clip[3]
    }

    #[test]
    fn oblique_clip_projection_puts_the_gate_plane_at_zero_depth() {
        let projection = perspective_wgpu(0.1, 1000.0);
        // A portal plane two blocks in front of the camera, keeping everything
        // beyond it.
        let plane = [0.0, 0.0, -1.0, -2.0];
        let oblique = oblique_clip_projection(projection, plane);

        // The frustum's shape rows and the w row are untouched.
        for row in [0usize, 1, 3] {
            assert_eq!(oblique[row], projection[row]);
        }

        // Every point on the plane lands exactly on wgpu's near plane.
        for point in [
            [0.0, 0.0, -2.0],
            [1.5, 2.5, -2.0],
            [-3.25, 0.75, -2.0],
        ] {
            let z = ndc_z(&oblique, point);
            assert!(z.abs() <= 1e-5, "plane point mapped to z_ndc {z}");
            assert_eq!(z, 0.0, "plane point must be exactly on the near plane");
        }

        // Behind the plane: negative, so the GPU discards it. In front:
        // inside [0, 1] and increasing with depth.
        for point in [[0.0, 0.0, -1.0], [0.5, -0.5, -0.25]] {
            assert!(ndc_z(&oblique, point) < 0.0);
        }
        for point in [[0.0, 0.0, -2.5], [1.0, 1.0, -5.0], [0.0, 0.0, -64.0]] {
            let z = ndc_z(&oblique, point);
            assert!((0.0..=1.0).contains(&z), "kept point clipped: z_ndc {z}");
        }
        assert!(ndc_z(&oblique, [0.0, 0.0, -3.0]) < ndc_z(&oblique, [0.0, 0.0, -10.0]));

        // The plane is a projective object: scaling it changes nothing.
        let scaled = oblique_clip_projection(projection, [0.0, 0.0, -10.0, -20.0]);
        assert!(close4(scaled[2], oblique[2]));

        // Degenerate input keeps the caller's own near plane instead of
        // returning a NaN matrix.
        assert_eq!(
            oblique_clip_projection(projection, [0.0, 0.0, 0.0, -2.0]),
            projection
        );
        assert_eq!(
            oblique_clip_projection(projection, [0.0, 0.0, f32::NAN, -2.0]),
            projection
        );
        let no_depth_row = [[0.0f32; 4]; 4];
        assert_eq!(oblique_clip_projection(no_depth_row, plane), no_depth_row);
    }

    #[test]
    fn cross_portal_step_crosses_only_inside_the_gate_rectangle() {
        let gate = opposite_gate(1.0);

        // Front → back, through the middle of the rectangle.
        let (pos, yaw) = cross_portal_step([0.0, 64.0, 1.0], [0.0, 64.0, -0.5], &gate)
            .expect("centre crossing must fire");
        assert_eq!(pos, [100.0, 64.0, -0.5]);
        assert!(close(yaw, 180.0));
        // The step is continuous: a sub-block step maps to a sub-block step,
        // never a teleport across the destination.
        assert!((pos[0] - 100.0).abs() < f64::EPSILON && pos[2].abs() < 1.0);

        // Walking beside, above or below the rectangle is ignored.
        assert!(cross_portal_step([2.5, 64.0, 1.0], [2.5, 64.0, -0.5], &gate).is_none());
        assert!(cross_portal_step([0.0, 68.0, 1.0], [0.0, 68.0, -0.5], &gate).is_none());
        assert!(cross_portal_step([0.0, 60.5, 1.0], [0.0, 60.5, -0.5], &gate).is_none());
        // ... while the exact rectangle edge still counts.
        assert!(cross_portal_step([2.0, 64.0, 1.0], [2.0, 64.0, -0.5], &gate).is_some());

        // Approaching without crossing, and walking away, never fire.
        assert!(cross_portal_step([0.0, 64.0, 1.0], [0.0, 64.0, 0.5], &gate).is_none());
        assert!(cross_portal_step([0.0, 64.0, -1.0], [0.0, 64.0, -2.0], &gate).is_none());
        // Sitting exactly on the plane cannot re-trigger a second transfer.
        assert!(cross_portal_step([0.0, 64.0, 0.0], [0.0, 64.0, -0.5], &gate).is_none());
        // A step that lands exactly on the plane counts once (the arrival
        // side), and the next step from there is already non-triggering.
        let landed = cross_portal_step([0.0, 64.0, 1.0], [0.0, 64.0, 0.0], &gate);
        assert!(landed.is_some());
        // Non-finite input fails closed.
        assert!(cross_portal_step([f64::NAN, 64.0, 1.0], [0.0, 64.0, -1.0], &gate).is_none());

        // A zero-length step and a degenerate gate never panic or fire.
        assert!(cross_portal_step([0.0, 64.0, 1.0], [0.0, 64.0, 1.0], &gate).is_none());
        let mut broken = sample_gate();
        broken.source_normal = [0.0, 0.0, 0.0];
        broken.source_right = [0.0, 0.0, 0.0];
        broken.source_up = [0.0, 0.0, 0.0];
        let _ = cross_portal_step([0.0, 64.0, 1.0], [0.0, 64.0, -1.0], &broken);

        // The 90° gate crosses on its own axis.
        let (pos, yaw) =
            cross_portal_step([1.0, 64.0, 0.0], [-0.5, 64.0, 0.0], &quarter_turn_gate())
                .expect("quarter-turn crossing must fire");
        assert_eq!(pos, [500.0, 64.0, -0.5]);
        assert!(close(yaw, 90.0));
    }

    // ------------------------------------------------------------------
    // Recursive portal views, End comfort curve, closing rift, cross-portal
    // raycast and straddling splits
    // ------------------------------------------------------------------

    /// A gate on its source dimension's `+Z` plane reaching `target_center`
    /// with `sample_gate`'s 180° facing, half extents `2 × 3`.
    fn chain_gate(
        gate_id: u64,
        source_dim: &str,
        source_center: [f64; 3],
        target_dim: &str,
        target_center: [f64; 3],
        max_recursion: u8,
    ) -> SeamlessGateSpec {
        SeamlessGateSpec {
            gate_id,
            source_dim: source_dim.to_string(),
            target_dim: target_dim.to_string(),
            source_center,
            target_center,
            max_recursion,
            ..sample_gate()
        }
    }

    /// Three gates chained `overworld → nether → the_end → overworld`, each
    /// destination rectangle six blocks past the previous one so no gate is the
    /// window its own chain emerged through.
    fn three_deep_chain() -> Vec<SeamlessGateSpec> {
        vec![
            chain_gate(
                1,
                "minecraft:overworld",
                [0.0, 64.0, 0.0],
                "minecraft:the_nether",
                [100.0, 64.0, 0.0],
                3,
            ),
            chain_gate(
                2,
                "minecraft:the_nether",
                [100.0, 64.0, -6.0],
                "minecraft:the_end",
                [500.0, 64.0, -6.0],
                3,
            ),
            chain_gate(
                3,
                "minecraft:the_end",
                [500.0, 64.0, -12.0],
                "minecraft:overworld",
                [700.0, 64.0, -12.0],
                3,
            ),
        ]
    }

    fn assert_close_d1(a: f64, b: f64) {
        assert!((a - b).abs() <= 1e-9, "{a} != {b}");
    }

    #[test]
    fn recursive_portal_views_reach_two_and_three_depths() {
        let gates = three_deep_chain();
        let views = plan_recursive_portal_views(
            [0.0, 64.0, 2.0],
            [0.0, 0.0, -1.0],
            [0.0, 1.0, 0.0],
            "minecraft:overworld",
            &gates,
            9,
        );
        // The third-level observer is back in the overworld and can see gate 1
        // again, so without `MAX_PORTAL_RECURSION_DEPTH` this chain would keep
        // growing; the cap is what ends it.
        assert_eq!(views.len(), 3);
        assert_eq!(views.len(), usize::from(MAX_PORTAL_RECURSION_DEPTH));

        // Deepest-first, inner-to-outer.
        assert_eq!(
            views.iter().map(|v| v.depth).collect::<Vec<_>>(),
            vec![3, 2, 1]
        );
        assert_eq!(
            views.iter().map(|v| v.gate_id).collect::<Vec<_>>(),
            vec![3, 2, 1]
        );
        assert_eq!(
            views.iter().map(|v| v.dim_id.as_str()).collect::<Vec<_>>(),
            vec![
                "minecraft:overworld",
                "minecraft:the_end",
                "minecraft:the_nether"
            ]
        );
        // A parent always sits at a *later* index, so a renderer walking the
        // slice forwards always finishes a child before its parent draws.
        assert_eq!(views[0].parent_index, Some(1));
        assert_eq!(views[1].parent_index, Some(2));
        assert_eq!(views[2].parent_index, None);
        for view in &views {
            let parent = view.parent_index.map(|index| views[index].depth);
            assert!(parent.is_none_or(|depth| depth + 1 == view.depth));
        }

        // Each nested eye is the exact depth-mirroring transform of the level
        // above it: six blocks past the chain's previous rectangle.
        assert_close_d1(views[2].position[2], 2.0);
        assert_close_d1(views[1].position[2], 2.0);
        assert_close_d1(views[0].position[2], 2.0);
        assert_close_d1(views[2].position[0], 100.0);
        assert_close_d1(views[1].position[0], 500.0);
        assert_close_d1(views[0].position[0], 700.0);
        for view in &views {
            assert_close_d1(view.position[1], 64.0);
            assert!(close3(view.forward, [0.0, 0.0, -1.0]));
            assert!(close3(view.up, [0.0, 1.0, 0.0]));
        }

        // A smaller budget stops the same chain earlier, which proves the
        // expansion really does continue past depth 3 when it is allowed to.
        let two = plan_recursive_portal_views(
            [0.0, 64.0, 2.0],
            [0.0, 0.0, -1.0],
            [0.0, 1.0, 0.0],
            "minecraft:overworld",
            &gates,
            2,
        );
        assert_eq!(two.len(), 2);
        assert_eq!(two.iter().map(|v| v.depth).collect::<Vec<_>>(), vec![2, 1]);
        assert_eq!(two[0].parent_index, Some(1));

        // The gate's own nested-view budget also bounds the chain: gate 2
        // granting a single nested view means the chain never leaves the
        // nether.
        let mut narrow = three_deep_chain();
        narrow[1].max_recursion = 1;
        let shallow = plan_recursive_portal_views(
            [0.0, 64.0, 2.0],
            [0.0, 0.0, -1.0],
            [0.0, 1.0, 0.0],
            "minecraft:overworld",
            &narrow,
            9,
        );
        assert_eq!(shallow.len(), 1);
        assert_eq!(shallow[0].depth, 1);
    }

    #[test]
    fn recursive_portal_views_reject_the_window_the_chain_emerged_from() {
        // A coincident two-way pair: gate 2's rectangle is exactly where gate
        // 1 delivers the observer, so it is the window just walked out of and
        // is refused instead of mirroring the same portal forever.
        let gates = vec![
            chain_gate(
                1,
                "minecraft:overworld",
                [0.0, 64.0, 0.0],
                "minecraft:the_nether",
                [100.0, 64.0, 0.0],
                3,
            ),
            chain_gate(
                2,
                "minecraft:the_nether",
                [100.0, 64.0, 0.0],
                "minecraft:overworld",
                [200.0, 64.0, 0.0],
                3,
            ),
        ];
        let views = plan_recursive_portal_views(
            [0.0, 64.0, 2.0],
            [0.0, 0.0, -1.0],
            [0.0, 1.0, 0.0],
            "minecraft:overworld",
            &gates,
            9,
        );
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].gate_id, 1);

        // Moving the same gate six blocks away makes it a genuine second
        // window, which is the geometry the rejection must not eat. Gate 1
        // grants a single nested view, so the chain stops at two even though
        // the depth-2 observer could see gate 1 again from the overworld.
        let mut separated = gates.clone();
        separated[0].max_recursion = 1;
        separated[1].source_center = [100.0, 64.0, -6.0];
        let views = plan_recursive_portal_views(
            [0.0, 64.0, 2.0],
            [0.0, 0.0, -1.0],
            [0.0, 1.0, 0.0],
            "minecraft:overworld",
            &separated,
            9,
        );
        assert_eq!(views.len(), 2);
        assert_eq!(
            views.iter().map(|v| v.gate_id).collect::<Vec<_>>(),
            vec![2, 1]
        );
    }

    #[test]
    fn recursive_portal_views_skip_back_facing_degenerate_and_foreign_gates() {
        let root = ([0.0, 64.0, 2.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]);
        let plan = |gates: &[SeamlessGateSpec], max_depth: u8| {
            plan_recursive_portal_views(
                root.0,
                root.1,
                root.2,
                "minecraft:overworld",
                gates,
                max_depth,
            )
        };

        // Nothing registered, and a zero budget, are both free.
        assert!(plan(&[], 9).is_empty());
        assert!(plan(&three_deep_chain(), 0).is_empty());

        // Behind the eye: it looks toward -Z from z = 2, so a gate at z = 5
        // is behind it *and* on its own back side.
        let behind = vec![chain_gate(
            1,
            "minecraft:overworld",
            [0.0, 64.0, 5.0],
            "minecraft:the_nether",
            [100.0, 64.0, 0.0],
            3,
        )];
        assert!(plan(&behind, 9).is_empty());

        // Showing its back: the viewer is on the `+normal` side but looking
        // away from the plane.
        let mut away = behind.clone();
        away[0].source_center = [0.0, 64.0, 4.0];
        away[0].source_normal = [0.0, 0.0, -1.0];
        away[0].target_normal = [0.0, 0.0, 1.0];
        assert!(plan(&away, 9).is_empty());

        // A zero-area rectangle is a line, not a window.
        let mut flat = three_deep_chain();
        flat[0].half_width = 0.0;
        assert!(plan(&flat, 9).is_empty());

        // A gate sourced in another dimension is invisible from here.
        let foreign = vec![chain_gate(
            1,
            "minecraft:the_end",
            [0.0, 64.0, 0.0],
            "minecraft:overworld",
            [100.0, 64.0, 0.0],
            3,
        )];
        assert!(plan(&foreign, 9).is_empty());

        // Neither cap ever escapes: the view set stays inside the bound.
        assert!(plan(&three_deep_chain(), 9).len() <= MAX_RECURSIVE_PORTAL_VIEWS);
    }

    #[test]
    fn recursive_portal_views_cull_off_screen_behind_camera_and_out_of_range() {
        let eye = [0.0, 64.0, 2.0];
        let forward = [0.0, 0.0, -1.0];
        let up = [0.0, 1.0, 0.0];
        let plan = |gates: &[SeamlessGateSpec]| {
            plan_recursive_portal_views(eye, forward, up, "minecraft:overworld", gates, 3)
        };

        // 1. Visible, in-range, in-frustum portal is planned.
        let visible = chain_gate(
            10,
            "minecraft:overworld",
            [0.0, 64.0, -8.0],
            "minecraft:the_nether",
            [100.0, 64.0, 0.0],
            2,
        );
        let planned = plan(std::slice::from_ref(&visible));
        assert_eq!(planned.len(), 1);
        assert_eq!(planned[0].gate_id, 10);

        // 2. Behind the camera plane even when the observer lies on the
        // portal's +normal half-space and looks toward its infinite plane
        // (tilted portal placed behind z = 2).
        let mut tilted_behind = visible.clone();
        tilted_behind.gate_id = 11;
        tilted_behind.source_center = [10.0, 64.0, 8.0];
        tilted_behind.source_normal = [-0.707_106_77, 0.0, 0.707_106_77];
        tilted_behind.source_right = [0.707_106_77, 0.0, 0.707_106_77];
        assert!(tilted_behind.source_frame().signed_distance(eye) > 0.0);
        assert!(dot3(forward, tilted_behind.source_frame().normal) < 0.0);
        assert!(plan(&[tilted_behind]).is_empty());

        // 3. Off-screen outside the left, right, top, and bottom frustum
        // planes (still on the front side and facing the camera, within range).
        for (id, center) in [
            (12, [40.0, 64.0, -2.0]),  // far right
            (13, [-40.0, 64.0, -2.0]), // far left
            (14, [0.0, 94.0, -2.0]),   // far above
            (15, [0.0, 34.0, -2.0]),   // far below
        ] {
            let mut offscreen = visible.clone();
            offscreen.gate_id = id;
            offscreen.source_center = center;
            assert!(
                plan(&[offscreen]).is_empty(),
                "off-screen gate {id} at {center:?} should be culled"
            );
        }

        // 4. Out-of-range portal beyond MAX_PORTAL_RENDER_DISTANCE is culled,
        // even when dead ahead and facing the camera.
        let mut too_far = visible.clone();
        too_far.gate_id = 16;
        too_far.source_center = [0.0, 64.0, 2.0 - (MAX_PORTAL_RENDER_DISTANCE + 10.0)];
        assert!(plan(&[too_far.clone()]).is_empty());

        // 5. Partially visible portal (center slightly off-screen to the right,
        // but its left edge enters the frustum) is NOT falsely culled.
        let mut partial = visible.clone();
        partial.gate_id = 17;
        partial.source_center = [12.0, 64.0, -2.0];
        partial.half_width = 4.0;
        let partial_views = plan(&[partial.clone()]);
        assert_eq!(partial_views.len(), 1);
        assert_eq!(partial_views[0].gate_id, 17);

        // 6. Mixed batch: only the visible gates survive; culled ones do not
        // consume render passes.
        let mut far_right = visible.clone();
        far_right.gate_id = 18;
        far_right.source_center = [40.0, 64.0, -2.0];
        let mut back_facing = visible.clone();
        back_facing.gate_id = 19;
        back_facing.source_normal = [0.0, 0.0, -1.0];
        let mixed = plan(&[too_far, far_right, back_facing, visible, partial]);
        let ids: Vec<u64> = mixed.iter().map(|v| v.gate_id).collect();
        assert_eq!(ids, vec![10, 17]);
    }

    #[test]
    fn end_arrival_comfort_curve_settles_smoothly_without_reduced_motion() {
        let mut curve = EndArrivalComfortCurve::new(270.0, -90.0, 0.25, 0.4, false);
        assert_eq!(curve.duration_secs(), 0.4);
        assert!(!curve.reduced_motion());
        assert!(!curve.is_finished());
        assert_eq!(curve.progress(), 0.0);
        assert_eq!(curve.eased_progress(), 0.0);
        // Straight down and rolled, facing 270°.
        assert_eq!(curve.pitch_deg(), -90.0);
        assert_eq!(curve.roll_rad(), 0.25);
        assert_eq!(curve.yaw_deg(), 270.0);

        // Halfway: the eased curve is already 87.5% of the way through.
        curve.advance(0.2);
        assert!((curve.progress() - 0.5).abs() <= 1e-6);
        assert!((curve.eased_progress() - 0.875).abs() <= 1e-6);

        let mut sampled = EndArrivalComfortCurve::new(270.0, -90.0, 0.25, 0.4, false);
        let mut pitches = vec![sampled.pitch_deg()];
        let mut yaws = vec![sampled.yaw_deg()];
        let mut steps = Vec::new();
        let mut previous = sampled.pitch_deg();
        for _ in 0..8 {
            sampled.advance(0.05);
            pitches.push(sampled.pitch_deg());
            yaws.push(sampled.yaw_deg());
            steps.push((sampled.pitch_deg() - previous).abs());
            previous = sampled.pitch_deg();
        }
        // Monotonic: pitch magnitude only shrinks, and the settle is damped —
        // the first step covers far more than the last.
        for pair in pitches.windows(2) {
            assert!(
                pair[1] >= pair[0],
                "pitch must settle monotonically: {:?}",
                pitches
            );
        }
        assert!(steps[0] > steps[7] * 4.0, "settle is not damped: {steps:?}");
        for pair in yaws.windows(2) {
            assert!(
                pair[1] <= pair[0],
                "yaw must settle monotonically: {yaws:?}"
            );
        }
        // Elapsed time is clamped at the duration, so one more step lands
        // exactly on the settled stance rather than a float-epsilon short.
        sampled.advance(0.05);
        assert!(sampled.is_finished());
        assert_eq!(sampled.pitch_deg(), 0.0);
        assert_eq!(sampled.roll_rad(), 0.0);
        assert!((sampled.yaw_deg() - END_ARRIVAL_SETTLED_YAW_DEG).abs() <= 1e-4);
    }

    #[test]
    fn end_arrival_comfort_curve_snaps_under_reduced_motion() {
        let mut curve = EndArrivalComfortCurve::from_vertical_fall(true);
        // Reduced motion is *already* upright: no settle to wait for.
        assert_eq!(curve.progress(), 1.0);
        assert_eq!(curve.eased_progress(), 1.0);
        assert!(curve.is_finished());
        assert_eq!(curve.pitch_deg(), 0.0);
        assert_eq!(curve.roll_rad(), 0.0);
        assert_eq!(curve.yaw_deg(), END_ARRIVAL_SETTLED_YAW_DEG);
        // Advancing cannot un-finish it.
        curve.advance(1.0);
        assert!(curve.is_finished());
        assert_eq!(curve.progress(), 1.0);

        // A hostile duration falls back instead of dividing by zero.
        let hostile = EndArrivalComfortCurve::new(0.0, -90.0, 0.0, f32::NAN, false);
        assert_eq!(hostile.duration_secs(), END_ARRIVAL_COMFORT_SECS);
        // A zero duration is hostile too: it falls back to the comfort
        // duration rather than reporting a settle that can never advance.
        let zero = EndArrivalComfortCurve::new(0.0, -90.0, 0.0, 0.0, false);
        assert_eq!(zero.duration_secs(), END_ARRIVAL_COMFORT_SECS);
        assert!(!zero.is_finished());
        assert_eq!(zero.progress(), 0.0);
        // Non-finite deltas are ignored, negative ones too.
        let mut idle = EndArrivalComfortCurve::default();
        idle.advance(f32::NAN);
        idle.advance(-1.0);
        assert_eq!(idle.progress(), 0.0);
        idle.snap();
        assert!(idle.is_finished());
    }

    #[test]
    fn closing_rift_collapses_from_open_to_sealed_and_only_one_way() {
        let gate = sample_gate();
        // Two-way: no seal at all.
        assert!(ClosingRiftEffect::for_gate(&gate, false, CLOSING_RIFT_SECS).is_none());

        let mut rift = ClosingRiftEffect::for_gate(&gate, true, CLOSING_RIFT_SECS)
            .expect("a one-way gate seals");
        assert_eq!(rift.gate_id(), gate.gate_id);
        assert_eq!(rift.duration_secs(), CLOSING_RIFT_SECS);
        assert_eq!(rift.aperture(), 1.0);
        assert!(rift.is_active());
        assert!(!rift.is_finished());
        // The rectangle is the *source* window the player left through.
        assert_eq!(rift.center(), [0.0, 64.0, 0.0]);
        assert!(close3(rift.normal(), [0.0, 0.0, 1.0]));
        assert!(close3(rift.right(), [1.0, 0.0, 0.0]));
        assert!(close3(rift.up(), [0.0, 1.0, 0.0]));
        assert!(close(rift.half_extents()[0], 2.0));
        assert!(close(rift.half_extents()[1], 3.0));

        // Halfway the smoothstep collapses exactly half the aperture.
        let mut halfway = rift;
        halfway.advance(CLOSING_RIFT_SECS * 0.5);
        assert!((halfway.aperture() - 0.5).abs() <= 1e-5);

        // Strictly monotone all the way to sealed.
        let mut apertures = vec![rift.aperture()];
        let mut previous = rift.aperture();
        for _ in 0..10 {
            rift.advance(CLOSING_RIFT_SECS / 10.0);
            let aperture = rift.aperture();
            assert!(aperture <= previous, "aperture must only shrink");
            assert!((0.0..=1.0).contains(&aperture));
            apertures.push(aperture);
            previous = aperture;
        }
        assert!(rift.is_finished());
        assert!(!rift.is_active());
        assert_eq!(rift.aperture(), 0.0);
        assert_eq!(apertures.len(), 11);

        // A hostile duration still produces a usable seal.
        let fallback = ClosingRiftEffect::from_frame(&sample_gate().source_frame(), 7, -1.0);
        assert_eq!(fallback.duration_secs(), CLOSING_RIFT_SECS);
        assert_eq!(fallback.aperture(), 1.0);
    }

    #[test]
    fn raycast_through_portals_preserves_distance_and_rotates_direction() {
        let gates = vec![opposite_gate(1.0)];
        let segments = raycast_through_portals(
            [0.0, 64.0, 2.0],
            [0.0, 0.0, -1.0],
            10.0,
            "minecraft:overworld",
            &gates,
            4,
        );
        assert_eq!(segments.len(), 2);
        // The first leg reaches the rectangle at z = 0, two blocks along.
        assert_eq!(segments[0].hop, 0);
        assert_eq!(segments[0].dim_id, "minecraft:overworld");
        assert_close_d1(segments[0].length, 2.0);
        assert_close_d1(segments[0].travelled, 0.0);
        assert_eq!(segments[0].exit_gate, Some(gates[0].gate_id));
        // The continuation is in the destination dimension, starts on the
        // mapped rectangle and keeps the *remaining* distance.
        assert_eq!(segments[1].hop, 1);
        assert_eq!(segments[1].dim_id, "minecraft:the_nether");
        assert_close_d1(segments[1].length, 8.0);
        assert_close_d1(segments[1].travelled, 2.0);
        assert_eq!(segments[1].exit_gate, None);
        assert_close_d1(segments[1].origin[0], 100.0);
        assert_close_d1(segments[1].origin[2], -RAY_ORIGIN_NUDGE);
        assert!(close3(segments[1].dir, [0.0, 0.0, -1.0]));
        // Total traced distance is preserved exactly across the crossing.
        let total: f64 = segments.iter().map(|s| s.length).sum();
        assert!((total - 10.0).abs() <= 1e-9);

        // A 90° gate rotates the continuation onto its own axis.
        let turned = raycast_through_portals(
            [2.0, 64.0, 0.0],
            [-1.0, 0.0, 0.0],
            5.0,
            "minecraft:overworld",
            &[quarter_turn_gate()],
            2,
        );
        assert_eq!(turned.len(), 2);
        assert_close_d1(turned[0].length, 2.0);
        assert!(close3(turned[1].dir, [0.0, 0.0, -1.0]));
        assert_close_d1(turned[1].origin[0], 500.0);
        let total: f64 = turned.iter().map(|s| s.length).sum();
        assert!((total - 5.0).abs() <= 1e-9);

        // No hop budget, no gates, a gate behind the ray and a zero budget all
        // degenerate to a single straight segment (or none).
        let flat = raycast_through_portals(
            [0.0, 64.0, 2.0],
            [0.0, 0.0, -1.0],
            10.0,
            "minecraft:overworld",
            &gates,
            0,
        );
        assert_eq!(flat.len(), 1);
        assert_eq!(flat[0].exit_gate, None);
        assert_close_d1(flat[0].length, 10.0);
        assert!(
            raycast_through_portals(
                [0.0, 64.0, 2.0],
                [0.0, 0.0, -1.0],
                10.0,
                "minecraft:overworld",
                &[],
                3,
            )
            .len()
                == 1
        );
        // Walking away from the portal never crosses it.
        let away = raycast_through_portals(
            [0.0, 64.0, 2.0],
            [0.0, 0.0, 1.0],
            10.0,
            "minecraft:overworld",
            &gates,
            3,
        );
        assert_eq!(away.len(), 1);
        assert_eq!(away[0].exit_gate, None);
        // Beside the rectangle.
        let beside = raycast_through_portals(
            [5.0, 64.0, 2.0],
            [0.0, 0.0, -1.0],
            10.0,
            "minecraft:overworld",
            &gates,
            3,
        );
        assert_eq!(beside.len(), 1);
        assert_eq!(beside[0].exit_gate, None);
        // A zero budget traces nothing at all.
        assert!(raycast_through_portals(
            [0.0, 64.0, 2.0],
            [0.0, 0.0, -1.0],
            0.0,
            "minecraft:overworld",
            &gates,
            3,
        )
        .is_empty());
        // Hostile input stays total.
        let hostile = raycast_through_portals(
            [f64::NAN, 64.0, 2.0],
            [0.0, 0.0, 0.0],
            4.0,
            "minecraft:overworld",
            &gates,
            3,
        );
        assert!(!hostile.is_empty());
        assert!(hostile.iter().all(|s| s.length.is_finite()));
        // The hop cap bounds the trace: a self-feeding gate list cannot grow it.
        assert!(
            raycast_through_portals(
                [0.0, 64.0, 2.0],
                [0.0, 0.0, -1.0],
                64.0,
                "minecraft:overworld",
                &[opposite_gate(1.0)],
                9,
            )
            .len()
                <= usize::from(MAX_PORTAL_RAY_HOPS) + 1
        );
    }

    #[test]
    fn straddling_aabb_splits_across_the_portal_plane() {
        let gates = vec![sample_gate()];
        let split = split_straddling_aabb(
            [-0.5, 63.75, -0.25],
            [0.5, 64.25, 0.25],
            "minecraft:overworld",
            &gates,
        )
        .expect("a box spanning the plane must split");
        assert_eq!(split.gate_id, gates[0].gate_id);
        assert_eq!(split.source_dim, "minecraft:overworld");
        assert_eq!(split.target_dim, "minecraft:the_nether");
        // Front-side remainder stops exactly on the plane.
        assert_eq!(split.source_min, [-0.5, 63.75, 0.0]);
        assert_eq!(split.source_max, [0.5, 64.25, 0.25]);
        // Crossed remainder is mirrored into the destination rectangle.
        assert_eq!(split.target_min, [99.5, 63.75, -0.25]);
        assert_eq!(split.target_max, [100.5, 64.25, 0.0]);
        // A symmetric box straddles half and half.
        assert!((split.crossing_fraction - 0.5).abs() <= 1e-6);

        // An asymmetric box reports the real fraction: 0.25 of 1.0 on the far
        // side.
        let lopsided = split_straddling_aabb(
            [-0.5, 63.75, -0.25],
            [0.5, 64.25, 0.75],
            "minecraft:overworld",
            &gates,
        )
        .expect("still straddling");
        assert!((lopsided.crossing_fraction - 0.25).abs() <= 1e-6);
        assert_eq!(lopsided.source_min[2], 0.0);
        assert_eq!(lopsided.source_max[2], 0.75);

        // Fully on the front side, fully behind it, or grazing the plane
        // without spanning it: no split.
        assert!(split_straddling_aabb(
            [-0.5, 63.75, 0.25],
            [0.5, 64.25, 0.75],
            "minecraft:overworld",
            &gates
        )
        .is_none());
        assert!(split_straddling_aabb(
            [-0.5, 63.75, -0.75],
            [0.5, 64.25, -0.25],
            "minecraft:overworld",
            &gates
        )
        .is_none());
        assert!(split_straddling_aabb(
            [-0.5, 63.75, 0.0],
            [0.5, 64.25, 0.25],
            "minecraft:overworld",
            &gates
        )
        .is_none());

        // Spanning the plane but nowhere near the rectangle: no split.
        assert!(split_straddling_aabb(
            [10.0, 63.75, -0.25],
            [11.0, 64.25, 0.25],
            "minecraft:overworld",
            &gates
        )
        .is_none());
        // Above the rectangle's top edge.
        assert!(split_straddling_aabb(
            [-0.5, 70.0, -0.25],
            [0.5, 71.0, 0.25],
            "minecraft:overworld",
            &gates
        )
        .is_none());
        // Another dimension has no gate to straddle.
        assert!(split_straddling_aabb(
            [-0.5, 63.75, -0.25],
            [0.5, 64.25, 0.25],
            "minecraft:the_nether",
            &gates
        )
        .is_none());
        // Degenerate and hostile input stays total.
        assert!(split_straddling_aabb(
            [f64::NAN, 63.75, -0.25],
            [0.5, 64.25, f64::INFINITY],
            "minecraft:overworld",
            &gates
        )
        .is_none());
        let mut line = sample_gate();
        line.half_height = 0.0;
        assert!(split_straddling_aabb(
            [-0.5, 63.75, -0.25],
            [0.5, 64.25, 0.25],
            "minecraft:overworld",
            &[line]
        )
        .is_none());
        // A swapped (max, min) pair still splits like the ordered box.
        let swapped = split_straddling_aabb(
            [0.5, 64.25, 0.25],
            [-0.5, 63.75, -0.25],
            "minecraft:overworld",
            &gates,
        )
        .expect("argument order must not matter");
        assert_eq!(swapped.source_max, [0.5, 64.25, 0.25]);
    }
}
