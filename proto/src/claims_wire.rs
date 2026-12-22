// SPDX-License-Identifier: LGPL-3.0-or-later
//! Canonical clean-room `megu:claims_v1` claim-sync wire codec.
//!
//! One channel, three payload tags, both directions. The tag rides in the
//! payload's first byte so a peer can dispatch before parsing anything else:
//!
//! ```text
//! frame := varint(channel_len) channel_utf8 payload
//!
//! tag 1 — S2C chunk batch (delta or snapshot)
//! payload := u8 1 | u64be revision_from | u64be revision_to
//!            | u16be dimension_len dimension_utf8
//!            | u32be entry_count | entry_count x entry
//! entry   := i32be cx | i32be cz | u8 present (0 absent / 1 cell follows)
//! cell    := u8 owner_kind (1 player / 2 server / 3 expired)
//!            | u16be owner_id_len owner_id_utf8
//!            | u16be sub_claim_len sub_claim_utf8
//!            | u8 forceloaded (0/1) | u32be color_rgb (0x00RRGGBB)
//!
//! tag 2 — S2C GUI metadata (quota, cost preview, known-player roster)
//! payload := u8 2 | u16be dimension_len dimension_utf8
//!            | u32be claims_used | u32be claims_max
//!            | u32be starter_free_chunks | cost
//!            | u32be roster_count | roster_count x roster_entry
//! cost    := u8 0                                          (free)
//!            | u8 1 followed by u64be points
//!            | u8 2 followed by u32be xp_levels
//! roster_entry := u16be uuid_len uuid_utf8 | u16be name_len name_utf8
//!            | u8 online (0/1) | u8 perm_bits (bits 6..8 must be zero)
//!
//! tag 3 — C2S GUI action
//! payload := u8 3 | u8 op | op_body
//! op 0 RequestSync         op_body := (empty)
//! op 1 ClaimChunk          op_body := i32be cx | i32be cz
//! op 2 UnclaimChunk        op_body := i32be cx | i32be cz
//! op 3 SetPlayerPermission op_body := u16be uuid_len uuid_utf8
//!                                     | u8 permission_index (0..6)
//!                                     | u8 allowed (0/1)
//! op 4 RevokePlayer        op_body := u16be uuid_len uuid_utf8
//! ```
//!
//! Tag 1 is *byte-for-byte* the format the `server-files` claims feed already
//! emits and reads, so a peer written against either codec interoperates on
//! live traffic (see `chunk_batch_bytes_match_the_shared_server_fixture`).
//! Tags 2 and 3 carry the claim GUI: quota and cost preview down, one user
//! gesture up.
//!
//! Entries in a tag-1 batch are strictly ascending by `(cx, cz)` on the wire:
//! the encoder sorts a copy of the caller's list and rejects duplicate
//! chunks, so one logical batch always serializes to the same bytes. Roster
//! order in a tag-2 payload is the server's display order and is preserved
//! verbatim.
//!
//! Decoding fails closed and allocates nothing on hostile input — the entry
//! and roster counts are capped before any `Vec` is reserved, and every
//! length-prefixed string is capped before its body is read. Unknown tags or
//! ops, truncation, trailing bytes, invalid UTF-8, invalid identifiers,
//! out-of-range flags/colors/cost tags/permission bits and unsorted or
//! duplicated entries are all [`ClaimsWireError`]s. Nothing in this module
//! panics on malformed, truncated or adversarial input.

use megu_core::id::ResourceLocation;
use std::fmt;

/// The claim-sync channel both the server and the client GUI speak.
pub const CHANNEL_MEGU_CLAIMS_V1: &str = "megu:claims_v1";

/// S2C chunk batch (delta or full snapshot) payload tag.
pub const WIRE_TAG_CHUNK_BATCH: u8 = 1;
/// S2C claim GUI metadata payload tag.
pub const WIRE_TAG_UI_METADATA: u8 = 2;
/// C2S claim GUI action payload tag.
pub const WIRE_TAG_CLIENT_ACTION: u8 = 3;

/// The most chunk entries one tag-1 batch may carry (checked before any
/// allocation).
pub const MAX_WIRE_CLAIMS_PER_BATCH: usize = 4096;
/// The most roster entries one tag-2 payload may carry (checked before any
/// allocation).
pub const MAX_WIRE_ROSTER_ENTRIES: usize = 512;
/// The longest length-prefixed string field, in bytes (checked before any
/// allocation). Covers channel names, dimensions, owner ids, sub-claims,
/// player uuids and display names.
pub const MAX_WIRE_STRING_BYTES: usize = 256;

const OWNER_KIND_PLAYER: u8 = 1;
const OWNER_KIND_SERVER: u8 = 2;
const OWNER_KIND_EXPIRED: u8 = 3;

const COST_TAG_FREE: u8 = 0;
const COST_TAG_POINTS: u8 = 1;
const COST_TAG_XP_LEVELS: u8 = 2;

const ACTION_OP_REQUEST_SYNC: u8 = 0;
const ACTION_OP_CLAIM_CHUNK: u8 = 1;
const ACTION_OP_UNCLAIM_CHUNK: u8 = 2;
const ACTION_OP_SET_PLAYER_PERMISSION: u8 = 3;
const ACTION_OP_REVOKE_PLAYER: u8 = 4;

/// Permission bit 0: break and place blocks inside the claim.
pub const CLAIM_PERM_BUILD: u8 = 1 << 0;
/// Permission bit 1: open chests, barrels, shulkers, hoppers and machines.
pub const CLAIM_PERM_CONTAINERS: u8 = 1 << 1;
/// Permission bit 2: doors, trapdoors, fence gates, buttons, levers and
/// pressure plates.
pub const CLAIM_PERM_DOORS_AND_SWITCHES: u8 = 1 << 2;
/// Permission bit 3: redstone interaction without an explicit switch.
pub const CLAIM_PERM_REDSTONE: u8 = 1 << 3;
/// Permission bit 4: right-click, leash, shear, milk, ride or name entities.
pub const CLAIM_PERM_ENTITY_INTERACT: u8 = 1 << 4;
/// Permission bit 5: explosions (creeper, TNT, beds, respawn anchors).
pub const CLAIM_PERM_EXPLOSIONS: u8 = 1 << 5;
/// How many permission bits the matrix defines (`0..6`).
pub const CLAIM_PERM_COUNT: u8 = 6;
/// Every bit the format defines; bits `6..8` are reserved and must be zero.
pub const CLAIM_PERM_KNOWN_MASK: u8 = CLAIM_PERM_BUILD
    | CLAIM_PERM_CONTAINERS
    | CLAIM_PERM_DOORS_AND_SWITCHES
    | CLAIM_PERM_REDSTONE
    | CLAIM_PERM_ENTITY_INTERACT
    | CLAIM_PERM_EXPLOSIONS;

// ------------------------------------------------------------------ model

/// The `owner_kind` field of a [`ClaimsWireCell`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireOwnerKind {
    /// A player's claim; `owner_id` is their UUID.
    Player,
    /// An admin/server claim; `owner_id` is empty on the wire.
    Server,
    /// A claim whose owner expired; `owner_id` is the expired UUID.
    Expired,
}

impl WireOwnerKind {
    fn from_tag(tag: u8) -> Result<Self, ClaimsWireError> {
        match tag {
            OWNER_KIND_PLAYER => Ok(Self::Player),
            OWNER_KIND_SERVER => Ok(Self::Server),
            OWNER_KIND_EXPIRED => Ok(Self::Expired),
            other => Err(ClaimsWireError::InvalidOwnerKind(other)),
        }
    }

    fn tag(self) -> u8 {
        match self {
            Self::Player => OWNER_KIND_PLAYER,
            Self::Server => OWNER_KIND_SERVER,
            Self::Expired => OWNER_KIND_EXPIRED,
        }
    }
}

/// What a client overlay needs to paint one claimed chunk: the owner, the
/// sub-claim it belongs to, the forceload ticket and the overlay color.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimsWireCell {
    pub owner_kind: WireOwnerKind,
    /// The owner's UUID for player/expired claims, empty for server claims.
    pub owner_id: String,
    /// The sub-claim id this chunk belongs to (non-empty `[a-z0-9_-]`,
    /// normalized to lowercase before validation).
    pub sub_claim: String,
    pub forceloaded: bool,
    /// Overlay color `0xRRGGBB`.
    pub color_rgb: u32,
}

/// One chunk in a batch: `state` is the claim to paint, or `None` when the
/// delta removed the claim (paint wilderness).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimsWireEntry {
    pub cx: i32,
    pub cz: i32,
    pub state: Option<ClaimsWireCell>,
}

/// A tag-1 payload for one dimension: every chunk that changed between
/// `revision_from` and `revision_to` (a delta batch), or the full claim set
/// at `revision_to` with `revision_from == 0` (a snapshot batch).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimsWireBatch {
    /// Always [`WIRE_TAG_CHUNK_BATCH`] for this codec.
    pub protocol_tag: u8,
    pub revision_from: u64,
    pub revision_to: u64,
    /// Canonical `namespace:path` dimension id.
    pub dimension: String,
    pub entries: Vec<ClaimsWireEntry>,
}

impl ClaimsWireBatch {
    /// A batch under the current protocol tag.
    pub fn new(
        revision_from: u64,
        revision_to: u64,
        dimension: impl Into<String>,
        entries: Vec<ClaimsWireEntry>,
    ) -> Self {
        Self {
            protocol_tag: WIRE_TAG_CHUNK_BATCH,
            revision_from,
            revision_to,
            dimension: dimension.into(),
            entries,
        }
    }
}

/// What claiming the next chunk costs, as the GUI must render it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireCostPreview {
    /// The next claim is free (starter chunks, admin free-for-all).
    Free,
    /// The next claim costs `points` (an in-game currency).
    Points(u64),
    /// The next claim costs experience levels (`u32` on the wire).
    XpLevels(u32),
}

impl WireCostPreview {
    /// The `cost_tag` discriminant this variant serializes to.
    pub fn tag(self) -> u8 {
        match self {
            Self::Free => COST_TAG_FREE,
            Self::Points(_) => COST_TAG_POINTS,
            Self::XpLevels(_) => COST_TAG_XP_LEVELS,
        }
    }
}

/// A validated claim permission mask: bits `0..6` are the six toggles the GUI
/// shows, bits `6..8` are reserved and rejected rather than masked away.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WireClaimPermBits(u8);

impl WireClaimPermBits {
    /// Nothing allowed — a stranger's starting point.
    pub const NONE: Self = Self(0);
    /// Every bit the format defines.
    pub const ALL_KNOWN: Self = Self(CLAIM_PERM_KNOWN_MASK);

    /// Wrap a wire byte, failing closed when reserved bits are set: a peer
    /// that sets a permission this codec does not know must be rejected by
    /// the server, never silently downgraded.
    pub fn from_bits(bits: u8) -> Result<Self, ClaimsWireError> {
        if bits & !CLAIM_PERM_KNOWN_MASK != 0 {
            return Err(ClaimsWireError::UnknownPermBits { bits });
        }
        Ok(Self(bits))
    }

    /// The raw wire byte.
    pub fn bits(self) -> u8 {
        self.0
    }

    /// Whether permission `index` (`0..6`) is allowed; an index outside the
    /// matrix is denied.
    pub fn allows(self, index: u8) -> bool {
        if index >= CLAIM_PERM_COUNT {
            return false;
        }
        self.0 & (1u8 << index) != 0
    }

    /// The mask with permission `index` (`0..6`) forced to `allowed`.
    pub fn with(self, index: u8, allowed: bool) -> Result<Self, ClaimsWireError> {
        if index >= CLAIM_PERM_COUNT {
            return Err(ClaimsWireError::InvalidPermissionIndex(index));
        }
        let mask = 1u8 << index;
        Ok(Self(if allowed {
            self.0 | mask
        } else {
            self.0 & !mask
        }))
    }
}

/// One entry of the claim GUI's known-player roster.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireRosterEntry {
    /// The player's UUID; never empty.
    pub uuid: String,
    /// Last seen display name (may be empty when the server has none).
    pub name: String,
    pub online: bool,
    /// A [`WireClaimPermBits`] mask; bits `6..8` must be zero.
    pub perm_bits: u8,
}

impl WireRosterEntry {
    /// The validated permission mask, or the fail-closed error when the entry
    /// carries reserved bits.
    pub fn perm_bits_validated(&self) -> Result<WireClaimPermBits, ClaimsWireError> {
        WireClaimPermBits::from_bits(self.perm_bits)
    }
}

/// The tag-2 claim GUI metadata: how much of the quota is used, what the next
/// claim costs, and who the owner can grant permissions to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimsUiMetadata {
    /// Canonical `namespace:path` dimension id the numbers apply to.
    pub dimension: String,
    pub claims_used: u32,
    pub claims_max: u32,
    pub starter_free_chunks: u32,
    pub default_cost: WireCostPreview,
    pub roster: Vec<WireRosterEntry>,
}

impl ClaimsUiMetadata {
    /// Metadata with an empty roster under `dimension`.
    pub fn new(
        dimension: impl Into<String>,
        claims_used: u32,
        claims_max: u32,
        starter_free_chunks: u32,
        default_cost: WireCostPreview,
    ) -> Self {
        Self {
            dimension: dimension.into(),
            claims_used,
            claims_max,
            starter_free_chunks,
            default_cost,
            roster: Vec::new(),
        }
    }
}

/// One claim GUI gesture, sent client to server as a tag-3 payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaimsClientAction {
    /// Ask for a fresh tag-2 metadata payload (op 0).
    RequestSync,
    /// Claim one chunk (op 1).
    ClaimChunk { cx: i32, cz: i32 },
    /// Release one chunk (op 2).
    UnclaimChunk { cx: i32, cz: i32 },
    /// Toggle one permission bit for one player (op 3).
    SetPlayerPermission {
        player_uuid: String,
        /// `0..6`, matching [`CLAIM_PERM_COUNT`].
        permission_index: u8,
        allowed: bool,
    },
    /// Drop every per-player override for one player (op 4).
    RevokePlayer { player_uuid: String },
}

impl ClaimsClientAction {
    /// The `op` discriminant this action serializes to.
    pub fn op(&self) -> u8 {
        match self {
            Self::RequestSync => ACTION_OP_REQUEST_SYNC,
            Self::ClaimChunk { .. } => ACTION_OP_CLAIM_CHUNK,
            Self::UnclaimChunk { .. } => ACTION_OP_UNCLAIM_CHUNK,
            Self::SetPlayerPermission { .. } => ACTION_OP_SET_PLAYER_PERMISSION,
            Self::RevokePlayer { .. } => ACTION_OP_REVOKE_PLAYER,
        }
    }
}

/// A tag-1 or tag-2 payload, dispatched on its first byte.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaimsS2cMessage {
    ChunkBatch(ClaimsWireBatch),
    UiMetadata(ClaimsUiMetadata),
}

// ------------------------------------------------------------------ errors

/// Every way a claims payload or frame can fail to encode or decode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaimsWireError {
    /// The payload tag is not one this codec reads, or not the one the called
    /// function expects.
    UnsupportedProtocolTag(u8),
    /// The buffer ended inside a field.
    Truncated { needed: usize, remaining: usize },
    /// Bytes remained after the last field.
    TrailingBytes { remaining: usize },
    /// The entry count exceeds [`MAX_WIRE_CLAIMS_PER_BATCH`].
    TooManyEntries { count: usize },
    /// The roster count exceeds [`MAX_WIRE_ROSTER_ENTRIES`].
    TooManyRosterEntries { count: usize },
    /// A length-prefixed string exceeds [`MAX_WIRE_STRING_BYTES`].
    StringTooLong { field: &'static str, length: usize },
    /// A VarInt ran past five bytes or a frame length was negative.
    VarIntTooLong,
    /// A length-prefixed field's bytes are not UTF-8.
    InvalidUtf8 { field: &'static str },
    /// The `owner_kind` byte was not 1, 2 or 3.
    InvalidOwnerKind(u8),
    /// A flag byte carried a value other than 0 or 1.
    InvalidFlag { field: &'static str, value: u8 },
    /// `owner_id` is empty for a player/expired cell or non-empty for a
    /// server cell.
    InvalidOwnerId {
        kind: WireOwnerKind,
        owner_id: String,
    },
    /// The sub-claim id is empty or has characters outside `[a-z0-9_-]`.
    InvalidSubClaim(String),
    /// `color_rgb` does not fit `0xRRGGBB`.
    ColorOutOfRange(u32),
    /// A dimension or channel name fails [`ResourceLocation`] validation.
    InvalidIdentifier { field: &'static str, value: String },
    /// `revision_from > revision_to`.
    RevisionRangeInverted,
    /// Two entries name the same chunk.
    DuplicateChunk { cx: i32, cz: i32 },
    /// Wire entries must be strictly ascending by `(cx, cz)`.
    EntriesOutOfOrder,
    /// The cost preview's tag is not 0, 1 or 2.
    InvalidCostTag(u8),
    /// A permission mask set one of the reserved bits `6..8`.
    UnknownPermBits { bits: u8 },
    /// A permission index was not in `0..6`.
    InvalidPermissionIndex(u8),
    /// A player UUID field was empty.
    EmptyPlayerUuid { field: &'static str },
    /// The action `op` byte is not one this codec reads.
    UnknownActionOp(u8),
}

impl fmt::Display for ClaimsWireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedProtocolTag(t) => {
                write!(f, "unsupported claims wire protocol tag {t}")
            }
            Self::Truncated { needed, remaining } => {
                write!(f, "needed {needed} bytes, {remaining} left")
            }
            Self::TrailingBytes { remaining } => {
                write!(f, "{remaining} bytes left after the last field")
            }
            Self::TooManyEntries { count } => write!(
                f,
                "batch declares {count} entries, more than {MAX_WIRE_CLAIMS_PER_BATCH}"
            ),
            Self::TooManyRosterEntries { count } => write!(
                f,
                "metadata declares {count} roster entries, more than {MAX_WIRE_ROSTER_ENTRIES}"
            ),
            Self::StringTooLong { field, length } => write!(
                f,
                "{field} is {length} bytes, more than {MAX_WIRE_STRING_BYTES}"
            ),
            Self::VarIntTooLong => write!(f, "variable integer longer than five bytes"),
            Self::InvalidUtf8 { field } => write!(f, "{field} is not valid UTF-8"),
            Self::InvalidOwnerKind(k) => write!(f, "invalid owner_kind {k}"),
            Self::InvalidFlag { field, value } => {
                write!(f, "{field} flag must be 0 or 1, got {value}")
            }
            Self::InvalidOwnerId { kind, owner_id } => {
                write!(f, "owner_id {owner_id:?} is invalid for {kind:?} claims")
            }
            Self::InvalidSubClaim(s) => write!(f, "invalid sub-claim id {s:?}"),
            Self::ColorOutOfRange(c) => write!(f, "color {c:#x} does not fit 0xRRGGBB"),
            Self::InvalidIdentifier { field, value } => {
                write!(f, "{field} {value:?} is not a resource location")
            }
            Self::RevisionRangeInverted => write!(f, "revision_from exceeds revision_to"),
            Self::DuplicateChunk { cx, cz } => {
                write!(f, "chunk ({cx}, {cz}) appears twice in one batch")
            }
            Self::EntriesOutOfOrder => write!(f, "entries are not sorted by (cx, cz)"),
            Self::InvalidCostTag(t) => write!(f, "invalid claim cost tag {t}"),
            Self::UnknownPermBits { bits } => write!(
                f,
                "permission mask {bits:#010b} sets bits outside {CLAIM_PERM_KNOWN_MASK:#010b}"
            ),
            Self::InvalidPermissionIndex(i) => {
                write!(f, "permission index {i} is outside 0..{CLAIM_PERM_COUNT}")
            }
            Self::EmptyPlayerUuid { field } => write!(f, "{field} is empty"),
            Self::UnknownActionOp(op) => write!(f, "unknown claim action op {op}"),
        }
    }
}

impl std::error::Error for ClaimsWireError {}

// ---------------------------------------------------------------- encoding

fn put_u16(out: &mut Vec<u8>, n: usize) {
    out.extend_from_slice(&(n as u16).to_be_bytes());
}

fn put_u32(out: &mut Vec<u8>, n: u32) {
    out.extend_from_slice(&n.to_be_bytes());
}

fn put_u64(out: &mut Vec<u8>, n: u64) {
    out.extend_from_slice(&n.to_be_bytes());
}

fn put_i32(out: &mut Vec<u8>, n: i32) {
    out.extend_from_slice(&n.to_be_bytes());
}

/// Length-prefixed UTF-8 with the cap enforced *before* the write.
fn put_str(out: &mut Vec<u8>, field: &'static str, s: &str) -> Result<(), ClaimsWireError> {
    if s.len() > MAX_WIRE_STRING_BYTES {
        return Err(ClaimsWireError::StringTooLong {
            field,
            length: s.len(),
        });
    }
    put_u16(out, s.len());
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

/// Protocol VarInt: unsigned LEB128 of the 32-bit two's-complement form —
/// the same framing `FriendlyByteBuf` writes.
fn put_varint(out: &mut Vec<u8>, value: i32) {
    megu_core::varint::write_varint_i32(value, out);
}

fn put_cost(out: &mut Vec<u8>, cost: WireCostPreview) {
    out.push(cost.tag());
    match cost {
        WireCostPreview::Free => {}
        WireCostPreview::Points(points) => put_u64(out, points),
        WireCostPreview::XpLevels(levels) => put_u32(out, levels),
    }
}

fn check_identifier(field: &'static str, value: &str) -> Result<(), ClaimsWireError> {
    if value.len() > MAX_WIRE_STRING_BYTES {
        return Err(ClaimsWireError::StringTooLong {
            field,
            length: value.len(),
        });
    }
    ResourceLocation::parse(value)
        .map(|_| ())
        .map_err(|_| ClaimsWireError::InvalidIdentifier {
            field,
            value: value.to_owned(),
        })
}

fn check_player_uuid(field: &'static str, uuid: &str) -> Result<(), ClaimsWireError> {
    if uuid.is_empty() {
        return Err(ClaimsWireError::EmptyPlayerUuid { field });
    }
    if uuid.len() > MAX_WIRE_STRING_BYTES {
        return Err(ClaimsWireError::StringTooLong {
            field,
            length: uuid.len(),
        });
    }
    Ok(())
}

/// `SubClaimId`-compatible sub-claim id validation: trimmed, lowercased,
/// `1..=32` bytes of `[a-z0-9_-]`.
fn valid_sub_claim(name: &str) -> bool {
    let trimmed = name.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 32
        && trimmed
            .to_ascii_lowercase()
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

fn validate_cell(cell: &ClaimsWireCell) -> Result<(), ClaimsWireError> {
    let consistent = match cell.owner_kind {
        WireOwnerKind::Player | WireOwnerKind::Expired => !cell.owner_id.is_empty(),
        WireOwnerKind::Server => cell.owner_id.is_empty(),
    };
    if !consistent {
        return Err(ClaimsWireError::InvalidOwnerId {
            kind: cell.owner_kind,
            owner_id: cell.owner_id.clone(),
        });
    }
    if cell.owner_id.len() > MAX_WIRE_STRING_BYTES {
        return Err(ClaimsWireError::StringTooLong {
            field: "owner_id",
            length: cell.owner_id.len(),
        });
    }
    if !valid_sub_claim(&cell.sub_claim) {
        return Err(ClaimsWireError::InvalidSubClaim(cell.sub_claim.clone()));
    }
    if cell.color_rgb > 0x00ff_ffff {
        return Err(ClaimsWireError::ColorOutOfRange(cell.color_rgb));
    }
    Ok(())
}

/// Everything the tag-1 format requires, checked once up front so a bad batch
/// produces no bytes at all.
fn validate_batch(batch: &ClaimsWireBatch) -> Result<(), ClaimsWireError> {
    if batch.protocol_tag != WIRE_TAG_CHUNK_BATCH {
        return Err(ClaimsWireError::UnsupportedProtocolTag(batch.protocol_tag));
    }
    if batch.revision_from > batch.revision_to {
        return Err(ClaimsWireError::RevisionRangeInverted);
    }
    check_identifier("dimension", &batch.dimension)?;
    if batch.entries.len() > MAX_WIRE_CLAIMS_PER_BATCH {
        return Err(ClaimsWireError::TooManyEntries {
            count: batch.entries.len(),
        });
    }
    for entry in &batch.entries {
        if let Some(cell) = &entry.state {
            validate_cell(cell)?;
        }
    }
    Ok(())
}

/// Everything the tag-2 format requires, checked once up front.
fn validate_metadata(meta: &ClaimsUiMetadata) -> Result<(), ClaimsWireError> {
    check_identifier("dimension", &meta.dimension)?;
    if meta.roster.len() > MAX_WIRE_ROSTER_ENTRIES {
        return Err(ClaimsWireError::TooManyRosterEntries {
            count: meta.roster.len(),
        });
    }
    for entry in &meta.roster {
        check_player_uuid("roster_uuid", &entry.uuid)?;
        if entry.name.len() > MAX_WIRE_STRING_BYTES {
            return Err(ClaimsWireError::StringTooLong {
                field: "roster_name",
                length: entry.name.len(),
            });
        }
        WireClaimPermBits::from_bits(entry.perm_bits)?;
    }
    Ok(())
}

/// Serialize `batch` into the deterministic tag-1 payload bytes.
///
/// The caller's `entries` need not be ordered — they are sorted by
/// `(cx, cz)` here — but duplicate chunks are rejected, because two states
/// for one chunk in a single batch is ambiguous.
pub fn encode_claims_batch(batch: &ClaimsWireBatch) -> Result<Vec<u8>, ClaimsWireError> {
    validate_batch(batch)?;

    let mut entries = batch.entries.clone();
    entries.sort_by_key(|e| (e.cx, e.cz));
    for pair in entries.windows(2) {
        if (pair[0].cx, pair[0].cz) == (pair[1].cx, pair[1].cz) {
            return Err(ClaimsWireError::DuplicateChunk {
                cx: pair[0].cx,
                cz: pair[0].cz,
            });
        }
    }

    let mut out = Vec::new();
    out.push(batch.protocol_tag);
    put_u64(&mut out, batch.revision_from);
    put_u64(&mut out, batch.revision_to);
    put_str(&mut out, "dimension", &batch.dimension)?;
    put_u32(&mut out, entries.len() as u32);
    for entry in &entries {
        put_i32(&mut out, entry.cx);
        put_i32(&mut out, entry.cz);
        match &entry.state {
            None => out.push(0),
            Some(cell) => {
                out.push(1);
                out.push(cell.owner_kind.tag());
                put_str(&mut out, "owner_id", &cell.owner_id)?;
                put_str(&mut out, "sub_claim", &cell.sub_claim)?;
                out.push(u8::from(cell.forceloaded));
                put_u32(&mut out, cell.color_rgb);
            }
        }
    }
    Ok(out)
}

/// Serialize `meta` into the deterministic tag-2 payload bytes. Roster order
/// is the caller's display order and is preserved verbatim.
pub fn encode_claims_metadata(meta: &ClaimsUiMetadata) -> Result<Vec<u8>, ClaimsWireError> {
    validate_metadata(meta)?;

    let mut out = Vec::new();
    out.push(WIRE_TAG_UI_METADATA);
    put_str(&mut out, "dimension", &meta.dimension)?;
    put_u32(&mut out, meta.claims_used);
    put_u32(&mut out, meta.claims_max);
    put_u32(&mut out, meta.starter_free_chunks);
    put_cost(&mut out, meta.default_cost);
    put_u32(&mut out, meta.roster.len() as u32);
    for entry in &meta.roster {
        put_str(&mut out, "roster_uuid", &entry.uuid)?;
        put_str(&mut out, "roster_name", &entry.name)?;
        out.push(u8::from(entry.online));
        out.push(entry.perm_bits);
    }
    Ok(out)
}

/// Serialize one claim GUI gesture into its tag-3 payload bytes.
pub fn encode_claims_c2s(action: &ClaimsClientAction) -> Result<Vec<u8>, ClaimsWireError> {
    let mut out = Vec::new();
    out.push(WIRE_TAG_CLIENT_ACTION);
    out.push(action.op());
    match action {
        ClaimsClientAction::RequestSync => {}
        ClaimsClientAction::ClaimChunk { cx, cz } | ClaimsClientAction::UnclaimChunk { cx, cz } => {
            put_i32(&mut out, *cx);
            put_i32(&mut out, *cz);
        }
        ClaimsClientAction::SetPlayerPermission {
            player_uuid,
            permission_index,
            allowed,
        } => {
            check_player_uuid("player_uuid", player_uuid)?;
            if *permission_index >= CLAIM_PERM_COUNT {
                return Err(ClaimsWireError::InvalidPermissionIndex(*permission_index));
            }
            put_str(&mut out, "player_uuid", player_uuid)?;
            out.push(*permission_index);
            out.push(u8::from(*allowed));
        }
        ClaimsClientAction::RevokePlayer { player_uuid } => {
            check_player_uuid("player_uuid", player_uuid)?;
            put_str(&mut out, "player_uuid", player_uuid)?;
        }
    }
    Ok(out)
}

/// Serialize either S2C payload: the tag is derived from the variant, so a
/// caller cannot emit a payload whose tag disagrees with its body.
pub fn encode_claims_s2c(msg: &ClaimsS2cMessage) -> Result<Vec<u8>, ClaimsWireError> {
    match msg {
        ClaimsS2cMessage::ChunkBatch(batch) => encode_claims_batch(batch),
        ClaimsS2cMessage::UiMetadata(meta) => encode_claims_metadata(meta),
    }
}

/// Wrap an already-encoded claims payload in the custom-payload frame the
/// channel rides on: `VarInt(channel_len) + channel + payload`.
pub fn encode_custom_payload_frame(
    channel: &str,
    payload: &[u8],
) -> Result<Vec<u8>, ClaimsWireError> {
    check_identifier("channel", channel)?;
    let mut out = Vec::with_capacity(channel.len() + payload.len() + 8);
    put_varint(&mut out, channel.len() as i32);
    out.extend_from_slice(channel.as_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

// ---------------------------------------------------------------- decoding

struct Reader<'a> {
    bytes: &'a [u8],
    cursor: usize,
}

fn fixed_bytes<const N: usize>(bytes: &[u8]) -> Result<[u8; N], ClaimsWireError> {
    bytes.try_into().map_err(|_| ClaimsWireError::Truncated {
        needed: N,
        remaining: bytes.len(),
    })
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, cursor: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.cursor
    }

    fn rest(&self) -> &'a [u8] {
        &self.bytes[self.cursor..]
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], ClaimsWireError> {
        if count > self.remaining() {
            return Err(ClaimsWireError::Truncated {
                needed: count,
                remaining: self.remaining(),
            });
        }
        let part = &self.bytes[self.cursor..self.cursor + count];
        self.cursor += count;
        Ok(part)
    }

    fn u8(&mut self) -> Result<u8, ClaimsWireError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, ClaimsWireError> {
        Ok(u16::from_be_bytes(fixed_bytes(self.take(2)?)?))
    }

    fn u32(&mut self) -> Result<u32, ClaimsWireError> {
        Ok(u32::from_be_bytes(fixed_bytes(self.take(4)?)?))
    }

    fn u64(&mut self) -> Result<u64, ClaimsWireError> {
        Ok(u64::from_be_bytes(fixed_bytes(self.take(8)?)?))
    }

    fn i32(&mut self) -> Result<i32, ClaimsWireError> {
        Ok(i32::from_be_bytes(fixed_bytes(self.take(4)?)?))
    }

    /// Protocol VarInt: at most five bytes, the last carrying at most four
    /// payload bits.
    fn varint(&mut self) -> Result<i32, ClaimsWireError> {
        match megu_core::varint::read_varint_i32(self.rest()) {
            Ok((value, consumed)) => {
                self.cursor += consumed;
                Ok(value)
            }
            Err(megu_core::varint::VarIntError::UnexpectedEof) => Err(ClaimsWireError::Truncated {
                needed: 1,
                remaining: 0,
            }),
            Err(_) => Err(ClaimsWireError::VarIntTooLong),
        }
    }

    /// A `u16be` length-prefixed UTF-8 string. The cap is checked *before*
    /// the body is touched, so a hostile length yields `StringTooLong` rather
    /// than an oversized read.
    fn read_str(&mut self, field: &'static str) -> Result<String, ClaimsWireError> {
        let len = usize::from(self.u16()?);
        if len > MAX_WIRE_STRING_BYTES {
            return Err(ClaimsWireError::StringTooLong { field, length: len });
        }
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| ClaimsWireError::InvalidUtf8 { field })
    }

    fn read_cell(&mut self) -> Result<ClaimsWireCell, ClaimsWireError> {
        let owner_kind = WireOwnerKind::from_tag(self.u8()?)?;
        let owner_id = self.read_str("owner_id")?;
        let consistent = match owner_kind {
            WireOwnerKind::Player | WireOwnerKind::Expired => !owner_id.is_empty(),
            WireOwnerKind::Server => owner_id.is_empty(),
        };
        if !consistent {
            return Err(ClaimsWireError::InvalidOwnerId {
                kind: owner_kind,
                owner_id,
            });
        }
        let sub_claim = self.read_str("sub_claim")?;
        if !valid_sub_claim(&sub_claim) {
            return Err(ClaimsWireError::InvalidSubClaim(sub_claim));
        }
        let forceloaded = match self.u8()? {
            0 => false,
            1 => true,
            value => {
                return Err(ClaimsWireError::InvalidFlag {
                    field: "forceloaded",
                    value,
                })
            }
        };
        let color_rgb = self.u32()?;
        if color_rgb > 0x00ff_ffff {
            return Err(ClaimsWireError::ColorOutOfRange(color_rgb));
        }
        Ok(ClaimsWireCell {
            owner_kind,
            owner_id,
            sub_claim,
            forceloaded,
            color_rgb,
        })
    }
}

/// Parse one tag-1 payload back into a [`ClaimsWireBatch`]. Fail-closed on
/// every deviation from the format documented at the top of this module.
pub fn decode_claims_batch(bytes: &[u8]) -> Result<ClaimsWireBatch, ClaimsWireError> {
    let mut r = Reader::new(bytes);
    let protocol_tag = r.u8()?;
    if protocol_tag != WIRE_TAG_CHUNK_BATCH {
        return Err(ClaimsWireError::UnsupportedProtocolTag(protocol_tag));
    }
    let revision_from = r.u64()?;
    let revision_to = r.u64()?;
    if revision_from > revision_to {
        return Err(ClaimsWireError::RevisionRangeInverted);
    }
    let dimension = r.read_str("dimension")?;
    check_identifier("dimension", &dimension)?;
    let count = r.u32()? as usize;
    if count > MAX_WIRE_CLAIMS_PER_BATCH {
        return Err(ClaimsWireError::TooManyEntries { count });
    }
    let mut entries = Vec::with_capacity(count);
    let mut previous: Option<(i32, i32)> = None;
    for _ in 0..count {
        let (cx, cz) = (r.i32()?, r.i32()?);
        if let Some(prev) = previous {
            match (cx, cz).cmp(&prev) {
                std::cmp::Ordering::Less => return Err(ClaimsWireError::EntriesOutOfOrder),
                std::cmp::Ordering::Equal => {
                    return Err(ClaimsWireError::DuplicateChunk { cx, cz })
                }
                std::cmp::Ordering::Greater => {}
            }
        }
        previous = Some((cx, cz));
        let state = match r.u8()? {
            0 => None,
            1 => Some(r.read_cell()?),
            value => {
                return Err(ClaimsWireError::InvalidFlag {
                    field: "present",
                    value,
                })
            }
        };
        entries.push(ClaimsWireEntry { cx, cz, state });
    }
    if r.remaining() != 0 {
        return Err(ClaimsWireError::TrailingBytes {
            remaining: r.remaining(),
        });
    }
    Ok(ClaimsWireBatch {
        protocol_tag,
        revision_from,
        revision_to,
        dimension,
        entries,
    })
}

fn read_cost(r: &mut Reader<'_>) -> Result<WireCostPreview, ClaimsWireError> {
    match r.u8()? {
        COST_TAG_FREE => Ok(WireCostPreview::Free),
        COST_TAG_POINTS => Ok(WireCostPreview::Points(r.u64()?)),
        COST_TAG_XP_LEVELS => Ok(WireCostPreview::XpLevels(r.u32()?)),
        other => Err(ClaimsWireError::InvalidCostTag(other)),
    }
}

/// Parse one tag-2 payload back into a [`ClaimsUiMetadata`].
pub fn decode_claims_metadata(bytes: &[u8]) -> Result<ClaimsUiMetadata, ClaimsWireError> {
    let mut r = Reader::new(bytes);
    let tag = r.u8()?;
    if tag != WIRE_TAG_UI_METADATA {
        return Err(ClaimsWireError::UnsupportedProtocolTag(tag));
    }
    let dimension = r.read_str("dimension")?;
    check_identifier("dimension", &dimension)?;
    let claims_used = r.u32()?;
    let claims_max = r.u32()?;
    let starter_free_chunks = r.u32()?;
    let default_cost = read_cost(&mut r)?;
    let count = r.u32()? as usize;
    if count > MAX_WIRE_ROSTER_ENTRIES {
        return Err(ClaimsWireError::TooManyRosterEntries { count });
    }
    let mut roster = Vec::with_capacity(count);
    for _ in 0..count {
        let uuid = r.read_str("roster_uuid")?;
        if uuid.is_empty() {
            return Err(ClaimsWireError::EmptyPlayerUuid {
                field: "roster_uuid",
            });
        }
        let name = r.read_str("roster_name")?;
        let online = match r.u8()? {
            0 => false,
            1 => true,
            value => {
                return Err(ClaimsWireError::InvalidFlag {
                    field: "online",
                    value,
                })
            }
        };
        let perm_bits = r.u8()?;
        WireClaimPermBits::from_bits(perm_bits)?;
        roster.push(WireRosterEntry {
            uuid,
            name,
            online,
            perm_bits,
        });
    }
    if r.remaining() != 0 {
        return Err(ClaimsWireError::TrailingBytes {
            remaining: r.remaining(),
        });
    }
    Ok(ClaimsUiMetadata {
        dimension,
        claims_used,
        claims_max,
        starter_free_chunks,
        default_cost,
        roster,
    })
}

/// Parse one tag-3 payload back into a [`ClaimsClientAction`].
pub fn decode_claims_c2s(payload: &[u8]) -> Result<ClaimsClientAction, ClaimsWireError> {
    let mut r = Reader::new(payload);
    let tag = r.u8()?;
    if tag != WIRE_TAG_CLIENT_ACTION {
        return Err(ClaimsWireError::UnsupportedProtocolTag(tag));
    }
    let op = r.u8()?;
    let action = match op {
        ACTION_OP_REQUEST_SYNC => ClaimsClientAction::RequestSync,
        ACTION_OP_CLAIM_CHUNK => ClaimsClientAction::ClaimChunk {
            cx: r.i32()?,
            cz: r.i32()?,
        },
        ACTION_OP_UNCLAIM_CHUNK => ClaimsClientAction::UnclaimChunk {
            cx: r.i32()?,
            cz: r.i32()?,
        },
        ACTION_OP_SET_PLAYER_PERMISSION => {
            let player_uuid = r.read_str("player_uuid")?;
            if player_uuid.is_empty() {
                return Err(ClaimsWireError::EmptyPlayerUuid {
                    field: "player_uuid",
                });
            }
            let permission_index = r.u8()?;
            if permission_index >= CLAIM_PERM_COUNT {
                return Err(ClaimsWireError::InvalidPermissionIndex(permission_index));
            }
            let allowed = match r.u8()? {
                0 => false,
                1 => true,
                value => {
                    return Err(ClaimsWireError::InvalidFlag {
                        field: "allowed",
                        value,
                    })
                }
            };
            ClaimsClientAction::SetPlayerPermission {
                player_uuid,
                permission_index,
                allowed,
            }
        }
        ACTION_OP_REVOKE_PLAYER => {
            let player_uuid = r.read_str("player_uuid")?;
            if player_uuid.is_empty() {
                return Err(ClaimsWireError::EmptyPlayerUuid {
                    field: "player_uuid",
                });
            }
            ClaimsClientAction::RevokePlayer { player_uuid }
        }
        other => return Err(ClaimsWireError::UnknownActionOp(other)),
    };
    if r.remaining() != 0 {
        return Err(ClaimsWireError::TrailingBytes {
            remaining: r.remaining(),
        });
    }
    Ok(action)
}

/// Dispatch an S2C payload on its leading tag: `1` is a
/// [`ClaimsS2cMessage::ChunkBatch`], `2` a [`ClaimsS2cMessage::UiMetadata`].
pub fn decode_claims_s2c(payload: &[u8]) -> Result<ClaimsS2cMessage, ClaimsWireError> {
    match payload.first() {
        Some(&WIRE_TAG_CHUNK_BATCH) => {
            Ok(ClaimsS2cMessage::ChunkBatch(decode_claims_batch(payload)?))
        }
        Some(&WIRE_TAG_UI_METADATA) => Ok(ClaimsS2cMessage::UiMetadata(decode_claims_metadata(
            payload,
        )?)),
        Some(&tag) => Err(ClaimsWireError::UnsupportedProtocolTag(tag)),
        None => Err(ClaimsWireError::Truncated {
            needed: 1,
            remaining: 0,
        }),
    }
}

/// Unwrap a custom-payload frame into its `(channel, payload)` pair; the
/// channel is returned in canonical `namespace:path` spelling and the payload
/// is the untouched remainder, ready for [`decode_claims_s2c`].
pub fn decode_custom_payload_frame(frame: &[u8]) -> Result<(String, &[u8]), ClaimsWireError> {
    let mut r = Reader::new(frame);
    let len = r.varint()?;
    if len < 0 || len as usize > MAX_WIRE_STRING_BYTES {
        // Read as unsigned bits: a negative i32 is a five-byte VarInt that
        // decodes to a huge length — StringTooLong names it better than the
        // raw sign bit.
        return Err(ClaimsWireError::StringTooLong {
            field: "channel",
            length: if len < 0 {
                len as u32 as usize
            } else {
                len as usize
            },
        });
    }
    let bytes = r.take(len as usize)?;
    let channel = String::from_utf8(bytes.to_vec())
        .map_err(|_| ClaimsWireError::InvalidUtf8 { field: "channel" })?;
    let parsed =
        ResourceLocation::parse(&channel).map_err(|_| ClaimsWireError::InvalidIdentifier {
            field: "channel",
            value: channel.clone(),
        })?;
    Ok((parsed.to_string(), r.rest()))
}

// ------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    fn uuid(n: u8) -> String {
        format!("00000000-0000-0000-0000-0000000000{n:02}")
    }

    fn player_cell(n: u8) -> ClaimsWireCell {
        ClaimsWireCell {
            owner_kind: WireOwnerKind::Player,
            owner_id: uuid(n),
            sub_claim: "main".to_owned(),
            forceloaded: false,
            color_rgb: 0x0011_2233,
        }
    }

    fn entry(cx: i32, cz: i32, state: Option<ClaimsWireCell>) -> ClaimsWireEntry {
        ClaimsWireEntry { cx, cz, state }
    }

    fn batch(dim: &str, entries: Vec<ClaimsWireEntry>) -> ClaimsWireBatch {
        ClaimsWireBatch::new(1, 3, dim, entries)
    }

    /// The four entry kinds in wire order, assembled out of order by callers:
    /// a negative-coordinate player cell, a forceloaded server cell, a
    /// removal, and an expired cell on a negative coordinate.
    fn mixed_entries() -> Vec<ClaimsWireEntry> {
        vec![
            entry(-5, 9, Some(player_cell(7))),
            entry(
                0,
                0,
                Some(ClaimsWireCell {
                    owner_kind: WireOwnerKind::Server,
                    owner_id: String::new(),
                    sub_claim: "spawn".to_owned(),
                    forceloaded: true,
                    color_rgb: 0x00ff_8800,
                }),
            ),
            entry(4, 4, None),
            entry(
                12,
                -300,
                Some(ClaimsWireCell {
                    owner_kind: WireOwnerKind::Expired,
                    owner_id: uuid(9),
                    sub_claim: "main".to_owned(),
                    forceloaded: false,
                    color_rgb: 0,
                }),
            ),
        ]
    }

    fn server_cell(owner_id: &str, sub_claim: &str) -> ClaimsWireCell {
        ClaimsWireCell {
            owner_kind: WireOwnerKind::Server,
            owner_id: owner_id.to_owned(),
            sub_claim: sub_claim.to_owned(),
            forceloaded: false,
            color_rgb: 0,
        }
    }

    /// The tag-1 payload the shared `server-files` claims feed emits for
    /// [`mixed_entries`] at revision `1..3` in `minecraft:overworld`, byte for
    /// byte: `u8 tag`, `u64be` revision pair, `u16be`-prefixed dimension,
    /// `u32be` count, then each entry as `i32be` coordinates plus a present
    /// flag and — for a cell — owner kind, length-prefixed owner id and
    /// sub-claim, forceload flag and `u32be` color.
    const SERVER_FIXTURE: [u8; 193] = [
        0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x03, 0x00, 0x13, 0x6d, 0x69, 0x6e, 0x65, 0x63, 0x72, 0x61, 0x66, 0x74, 0x3a, 0x6f,
        0x76, 0x65, 0x72, 0x77, 0x6f, 0x72, 0x6c, 0x64, 0x00, 0x00, 0x00, 0x04, 0xff, 0xff, 0xff,
        0xfb, 0x00, 0x00, 0x00, 0x09, 0x01, 0x01, 0x00, 0x24, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30,
        0x30, 0x30, 0x2d, 0x30, 0x30, 0x30, 0x30, 0x2d, 0x30, 0x30, 0x30, 0x30, 0x2d, 0x30, 0x30,
        0x30, 0x30, 0x2d, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x37,
        0x00, 0x04, 0x6d, 0x61, 0x69, 0x6e, 0x00, 0x00, 0x11, 0x22, 0x33, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x00, 0x00, 0x00, 0x05, 0x73, 0x70, 0x61, 0x77, 0x6e,
        0x01, 0x00, 0xff, 0x88, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00,
        0x00, 0x00, 0x0c, 0xff, 0xff, 0xfe, 0xd4, 0x01, 0x03, 0x00, 0x24, 0x30, 0x30, 0x30, 0x30,
        0x30, 0x30, 0x30, 0x30, 0x2d, 0x30, 0x30, 0x30, 0x30, 0x2d, 0x30, 0x30, 0x30, 0x30, 0x2d,
        0x30, 0x30, 0x30, 0x30, 0x2d, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30,
        0x30, 0x39, 0x00, 0x04, 0x6d, 0x61, 0x69, 0x6e, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];

    #[test]
    fn chunk_batch_bytes_match_the_shared_server_fixture() {
        let original = batch("minecraft:overworld", mixed_entries());
        let bytes = encode_claims_batch(&original).unwrap();
        assert_eq!(bytes, SERVER_FIXTURE.to_vec());
        // The server's bytes decode into this codec's model exactly.
        let decoded = decode_claims_batch(&SERVER_FIXTURE).unwrap();
        assert_eq!(decoded.protocol_tag, WIRE_TAG_CHUNK_BATCH);
        assert_eq!((decoded.revision_from, decoded.revision_to), (1, 3));
        assert_eq!(decoded.dimension, "minecraft:overworld");
        assert_eq!(decoded.entries, mixed_entries());
        // Re-encoding a decoded batch is bit-identical: the wire form is
        // canonical, not merely round-trippable.
        assert_eq!(encode_claims_batch(&decoded).unwrap(), SERVER_FIXTURE);
        // The unified S2C path emits and reads the same bytes.
        let msg = ClaimsS2cMessage::ChunkBatch(original);
        assert_eq!(encode_claims_s2c(&msg).unwrap(), SERVER_FIXTURE);
        assert_eq!(decode_claims_s2c(&SERVER_FIXTURE).unwrap(), msg);
    }

    #[test]
    fn chunk_batch_sorts_silently_and_rejects_duplicates() {
        let sorted = batch("minecraft:overworld", mixed_entries());
        // Deliberately reversed: the encoder sorts before writing.
        let unsorted = batch(
            "minecraft:overworld",
            mixed_entries().into_iter().rev().collect(),
        );
        assert_eq!(
            encode_claims_batch(&unsorted).unwrap(),
            encode_claims_batch(&sorted).unwrap()
        );
        assert_eq!(
            decode_claims_batch(&encode_claims_batch(&unsorted).unwrap())
                .unwrap()
                .entries,
            mixed_entries()
        );
        // Two states for one chunk is ambiguous, not last-write-wins.
        let duplicated = batch(
            "minecraft:overworld",
            vec![entry(1, 2, None), entry(1, 2, None)],
        );
        assert_eq!(
            encode_claims_batch(&duplicated),
            Err(ClaimsWireError::DuplicateChunk { cx: 1, cz: 2 })
        );
    }

    #[test]
    fn chunk_batch_encoder_fails_closed_before_writing() {
        let mut wrong_tag = batch("minecraft:overworld", Vec::new());
        wrong_tag.protocol_tag = 9;
        assert_eq!(
            encode_claims_batch(&wrong_tag),
            Err(ClaimsWireError::UnsupportedProtocolTag(9))
        );
        let inverted = ClaimsWireBatch::new(5, 4, "minecraft:overworld", Vec::new());
        assert_eq!(
            encode_claims_batch(&inverted),
            Err(ClaimsWireError::RevisionRangeInverted)
        );
        assert!(matches!(
            encode_claims_batch(&batch("not a dimension", Vec::new())),
            Err(ClaimsWireError::InvalidIdentifier {
                field: "dimension",
                ..
            })
        ));
        assert_eq!(
            encode_claims_batch(&batch(&"a".repeat(300), Vec::new())),
            Err(ClaimsWireError::StringTooLong {
                field: "dimension",
                length: 300
            })
        );
        let too_many = batch(
            "minecraft:overworld",
            (0..MAX_WIRE_CLAIMS_PER_BATCH as i32 + 1)
                .map(|cx| entry(cx, 0, None))
                .collect(),
        );
        assert_eq!(
            encode_claims_batch(&too_many),
            Err(ClaimsWireError::TooManyEntries {
                count: MAX_WIRE_CLAIMS_PER_BATCH + 1
            })
        );
        // A player cell must name its owner; a server cell must not.
        let mut empty_player = player_cell(1);
        empty_player.owner_id = String::new();
        assert!(matches!(
            encode_claims_batch(&batch(
                "minecraft:overworld",
                vec![entry(0, 0, Some(empty_player))]
            )),
            Err(ClaimsWireError::InvalidOwnerId { .. })
        ));
        assert_eq!(
            encode_claims_batch(&batch(
                "minecraft:overworld",
                vec![entry(0, 0, Some(server_cell(&uuid(1), "main")))]
            )),
            Err(ClaimsWireError::InvalidOwnerId {
                kind: WireOwnerKind::Server,
                owner_id: uuid(1)
            })
        );
        assert_eq!(
            encode_claims_batch(&batch(
                "minecraft:overworld",
                vec![entry(0, 0, Some(server_cell("", "Not A Sub")))]
            )),
            Err(ClaimsWireError::InvalidSubClaim("Not A Sub".to_owned()))
        );
        let mut bright = player_cell(2);
        bright.color_rgb = 0x0100_0000;
        assert_eq!(
            encode_claims_batch(&batch(
                "minecraft:overworld",
                vec![entry(0, 0, Some(bright))]
            )),
            Err(ClaimsWireError::ColorOutOfRange(0x0100_0000))
        );
    }

    #[test]
    fn chunk_batch_decoder_rejects_hostile_input() {
        let good = SERVER_FIXTURE.to_vec();
        // Truncation at every byte boundary fails, never panics.
        for len in 0..good.len() {
            assert!(decode_claims_batch(&good[..len]).is_err(), "len {len}");
        }
        let mut trailed = good.clone();
        trailed.push(0);
        assert_eq!(
            decode_claims_batch(&trailed),
            Err(ClaimsWireError::TrailingBytes { remaining: 1 })
        );
        let mut bad_tag = good.clone();
        bad_tag[0] = 99;
        assert_eq!(
            decode_claims_batch(&bad_tag),
            Err(ClaimsWireError::UnsupportedProtocolTag(99))
        );
        // The header is `u8 tag + 2 * u64 + u16 len + dimension bytes`, so
        // the count field starts at 19 + the dimension length.
        let dim_len = usize::from(u16::from_be_bytes([good[17], good[18]]));
        assert_eq!(dim_len, 19);
        let count_at = 19 + dim_len;
        let mut too_many = good.clone();
        too_many[count_at..count_at + 4].copy_from_slice(&4097u32.to_be_bytes());
        assert_eq!(
            decode_claims_batch(&too_many),
            Err(ClaimsWireError::TooManyEntries { count: 4097 })
        );
        // A hostile string length is rejected before its body is read.
        let mut long_str = vec![WIRE_TAG_CHUNK_BATCH];
        long_str.extend_from_slice(&1u64.to_be_bytes());
        long_str.extend_from_slice(&1u64.to_be_bytes());
        long_str.extend_from_slice(&300u16.to_be_bytes());
        long_str.extend_from_slice(&[b'a'; 300]);
        assert_eq!(
            decode_claims_batch(&long_str),
            Err(ClaimsWireError::StringTooLong {
                field: "dimension",
                length: 300
            })
        );
        let mut bad_utf8 = vec![WIRE_TAG_CHUNK_BATCH];
        bad_utf8.extend_from_slice(&1u64.to_be_bytes());
        bad_utf8.extend_from_slice(&1u64.to_be_bytes());
        bad_utf8.extend_from_slice(&2u16.to_be_bytes());
        bad_utf8.extend_from_slice(&[0xff, 0xfe]);
        assert_eq!(
            decode_claims_batch(&bad_utf8),
            Err(ClaimsWireError::InvalidUtf8 { field: "dimension" })
        );
        let mut inverted = good.clone();
        inverted[1..9].copy_from_slice(&9u64.to_be_bytes());
        assert_eq!(
            decode_claims_batch(&inverted),
            Err(ClaimsWireError::RevisionRangeInverted)
        );

        // One-cell batches for the per-field corruptions a single byte flip
        // of the shared fixture cannot express.
        let cell_bytes = |owner_kind: u8, owner: &str, sub: &str, flag: u8, color: u32| {
            let mut out = vec![WIRE_TAG_CHUNK_BATCH];
            out.extend_from_slice(&1u64.to_be_bytes());
            out.extend_from_slice(&3u64.to_be_bytes());
            out.extend_from_slice(&11u16.to_be_bytes());
            out.extend_from_slice(b"megu:claims");
            out.extend_from_slice(&1u32.to_be_bytes());
            out.extend_from_slice(&0i32.to_be_bytes());
            out.extend_from_slice(&0i32.to_be_bytes());
            out.push(1);
            out.push(owner_kind);
            out.extend_from_slice(&(owner.len() as u16).to_be_bytes());
            out.extend_from_slice(owner.as_bytes());
            out.extend_from_slice(&(sub.len() as u16).to_be_bytes());
            out.extend_from_slice(sub.as_bytes());
            out.push(flag);
            out.extend_from_slice(&color.to_be_bytes());
            out
        };
        assert_eq!(
            decode_claims_batch(&cell_bytes(9, "id", "main", 0, 0)),
            Err(ClaimsWireError::InvalidOwnerKind(9))
        );
        assert_eq!(
            decode_claims_batch(&cell_bytes(2, "id", "main", 0, 0)),
            Err(ClaimsWireError::InvalidOwnerId {
                kind: WireOwnerKind::Server,
                owner_id: "id".to_owned()
            })
        );
        assert_eq!(
            decode_claims_batch(&cell_bytes(1, "", "main", 0, 0)),
            Err(ClaimsWireError::InvalidOwnerId {
                kind: WireOwnerKind::Player,
                owner_id: String::new()
            })
        );
        assert_eq!(
            decode_claims_batch(&cell_bytes(1, "id", "Main!", 0, 0)),
            Err(ClaimsWireError::InvalidSubClaim("Main!".to_owned()))
        );
        assert_eq!(
            decode_claims_batch(&cell_bytes(1, "id", "", 0, 0)),
            Err(ClaimsWireError::InvalidSubClaim(String::new()))
        );
        assert_eq!(
            decode_claims_batch(&cell_bytes(1, "id", "main", 2, 0)),
            Err(ClaimsWireError::InvalidFlag {
                field: "forceloaded",
                value: 2
            })
        );
        assert_eq!(
            decode_claims_batch(&cell_bytes(1, "id", "main", 0, 0x0100_0000)),
            Err(ClaimsWireError::ColorOutOfRange(0x0100_0000))
        );

        // Entries must arrive strictly ascending; equal and decreasing both
        // fail rather than being silently re-sorted on the client.
        let two_entries = |first: i32, second: i32| {
            let mut out = good[..count_at].to_vec();
            out.extend_from_slice(&2u32.to_be_bytes());
            for cx in [first, second] {
                out.extend_from_slice(&cx.to_be_bytes());
                out.extend_from_slice(&0i32.to_be_bytes());
                out.push(0);
            }
            out
        };
        assert_eq!(
            decode_claims_batch(&two_entries(5, 4)),
            Err(ClaimsWireError::EntriesOutOfOrder)
        );
        assert_eq!(
            decode_claims_batch(&two_entries(5, 5)),
            Err(ClaimsWireError::DuplicateChunk { cx: 5, cz: 0 })
        );
        assert!(decode_claims_batch(&two_entries(4, 5)).is_ok());
        // An unknown `present` flag is rejected, not read as absent.
        let mut bad_present = good[..count_at].to_vec();
        bad_present.extend_from_slice(&1u32.to_be_bytes());
        bad_present.extend_from_slice(&0i32.to_be_bytes());
        bad_present.extend_from_slice(&0i32.to_be_bytes());
        bad_present.push(2);
        assert_eq!(
            decode_claims_batch(&bad_present),
            Err(ClaimsWireError::InvalidFlag {
                field: "present",
                value: 2
            })
        );
    }

    fn sample_metadata(cost: WireCostPreview) -> ClaimsUiMetadata {
        let mut meta = ClaimsUiMetadata::new("minecraft:overworld", 7, 64, 4, cost);
        meta.roster = vec![
            WireRosterEntry {
                uuid: uuid(1),
                name: "Builder".to_owned(),
                online: true,
                perm_bits: CLAIM_PERM_BUILD | CLAIM_PERM_CONTAINERS,
            },
            WireRosterEntry {
                uuid: uuid(2),
                name: String::new(),
                online: false,
                perm_bits: WireClaimPermBits::NONE.bits(),
            },
            WireRosterEntry {
                uuid: uuid(3),
                name: "All".to_owned(),
                online: true,
                perm_bits: WireClaimPermBits::ALL_KNOWN.bits(),
            },
        ];
        meta
    }

    #[test]
    fn metadata_roundtrips_every_cost_variant_and_perm_mask() {
        for cost in [
            WireCostPreview::Free,
            WireCostPreview::Points(0),
            WireCostPreview::Points(u64::MAX),
            WireCostPreview::XpLevels(0),
            WireCostPreview::XpLevels(u32::MAX),
        ] {
            let meta = sample_metadata(cost);
            let bytes = encode_claims_metadata(&meta).unwrap();
            assert_eq!(bytes[0], WIRE_TAG_UI_METADATA);
            assert_eq!(decode_claims_metadata(&bytes).unwrap(), meta);
            // Encoding is stable and the unified path agrees.
            assert_eq!(encode_claims_metadata(&meta).unwrap(), bytes);
            let msg = ClaimsS2cMessage::UiMetadata(meta.clone());
            assert_eq!(encode_claims_s2c(&msg).unwrap(), bytes);
            assert_eq!(decode_claims_s2c(&bytes).unwrap(), msg);
        }
        // Cost tags are the documented discriminants.
        assert_eq!(WireCostPreview::Free.tag(), 0);
        assert_eq!(WireCostPreview::Points(1).tag(), 1);
        assert_eq!(WireCostPreview::XpLevels(1).tag(), 2);
        // A roster-less payload is legal, and so is a single-byte region id.
        let empty = ClaimsUiMetadata::new("megu:claims_v1", 0, 0, 0, WireCostPreview::Free);
        let bytes = encode_claims_metadata(&empty).unwrap();
        assert_eq!(decode_claims_metadata(&bytes).unwrap(), empty);
        // A roster entry exposes its validated mask.
        let meta = sample_metadata(WireCostPreview::Points(3));
        let bits = meta.roster[0].perm_bits_validated().unwrap();
        assert!(bits.allows(0));
        assert!(bits.allows(1));
        assert!(!bits.allows(2));
    }

    #[test]
    fn metadata_decoder_rejects_hostile_input() {
        let good = encode_claims_metadata(&sample_metadata(WireCostPreview::Points(5))).unwrap();
        for len in 0..good.len() {
            assert!(decode_claims_metadata(&good[..len]).is_err(), "len {len}");
        }
        let mut trailed = good.clone();
        trailed.push(0);
        assert_eq!(
            decode_claims_metadata(&trailed),
            Err(ClaimsWireError::TrailingBytes { remaining: 1 })
        );
        let mut bad_tag = good.clone();
        bad_tag[0] = WIRE_TAG_CHUNK_BATCH;
        assert_eq!(
            decode_claims_metadata(&bad_tag),
            Err(ClaimsWireError::UnsupportedProtocolTag(
                WIRE_TAG_CHUNK_BATCH
            ))
        );
        // Header shape: `u8 tag | u16 len | dimension | 3 * u32`, then the
        // cost preview starts.
        let header_tail = 1 + 2 + "minecraft:overworld".len() + 12;
        assert_eq!(good[header_tail], COST_TAG_POINTS);
        // An oversized roster count is rejected before any allocation.
        let mut too_many = good[..header_tail].to_vec();
        too_many.push(COST_TAG_FREE);
        too_many.extend_from_slice(&513u32.to_be_bytes());
        assert_eq!(
            decode_claims_metadata(&too_many),
            Err(ClaimsWireError::TooManyRosterEntries { count: 513 })
        );
        // Reserved permission bits are rejected rather than masked away.
        let mut bad_bits = good.clone();
        let last = bad_bits.len() - 1;
        bad_bits[last] = 0b0100_0000;
        assert_eq!(
            decode_claims_metadata(&bad_bits),
            Err(ClaimsWireError::UnknownPermBits { bits: 0b0100_0000 })
        );
        // An unknown cost tag.
        let mut bad_cost = good[..header_tail].to_vec();
        bad_cost.push(9);
        bad_cost.extend_from_slice(&0u32.to_be_bytes());
        assert_eq!(
            decode_claims_metadata(&bad_cost),
            Err(ClaimsWireError::InvalidCostTag(9))
        );
        // An unknown online flag.
        let mut bad_online = good.clone();
        let online_at = bad_online.len() - 2;
        bad_online[online_at] = 2;
        assert_eq!(
            decode_claims_metadata(&bad_online),
            Err(ClaimsWireError::InvalidFlag {
                field: "online",
                value: 2
            })
        );
        // An empty roster uuid cannot identify anyone.
        let mut empty_uuid = vec![WIRE_TAG_UI_METADATA];
        empty_uuid.extend_from_slice(&2u16.to_be_bytes());
        empty_uuid.extend_from_slice(b"me");
        empty_uuid.extend_from_slice(&0u32.to_be_bytes());
        empty_uuid.extend_from_slice(&0u32.to_be_bytes());
        empty_uuid.extend_from_slice(&0u32.to_be_bytes());
        empty_uuid.push(COST_TAG_FREE);
        empty_uuid.extend_from_slice(&1u32.to_be_bytes());
        empty_uuid.extend_from_slice(&0u16.to_be_bytes());
        assert_eq!(
            decode_claims_metadata(&empty_uuid),
            Err(ClaimsWireError::EmptyPlayerUuid {
                field: "roster_uuid"
            })
        );
        // An invalid dimension identifier is refused in both directions.
        let bad_dim = ClaimsUiMetadata::new("Not A Dimension", 0, 0, 0, WireCostPreview::Free);
        assert!(matches!(
            encode_claims_metadata(&bad_dim),
            Err(ClaimsWireError::InvalidIdentifier {
                field: "dimension",
                ..
            })
        ));
        let mut long_name = sample_metadata(WireCostPreview::Free);
        long_name.roster[0].name = "n".repeat(300);
        assert_eq!(
            encode_claims_metadata(&long_name),
            Err(ClaimsWireError::StringTooLong {
                field: "roster_name",
                length: 300
            })
        );
        let mut empty_roster_uuid = sample_metadata(WireCostPreview::Free);
        empty_roster_uuid.roster[0].uuid = String::new();
        assert_eq!(
            encode_claims_metadata(&empty_roster_uuid),
            Err(ClaimsWireError::EmptyPlayerUuid {
                field: "roster_uuid"
            })
        );
        let mut over_cap = ClaimsUiMetadata::new("megu:claims_v1", 0, 0, 0, WireCostPreview::Free);
        over_cap.roster = (0..=MAX_WIRE_ROSTER_ENTRIES)
            .map(|n| WireRosterEntry {
                uuid: format!("{n}"),
                name: String::new(),
                online: false,
                perm_bits: 0,
            })
            .collect();
        assert_eq!(
            encode_claims_metadata(&over_cap),
            Err(ClaimsWireError::TooManyRosterEntries {
                count: MAX_WIRE_ROSTER_ENTRIES + 1
            })
        );
        let mut reserved = sample_metadata(WireCostPreview::Free);
        reserved.roster[1].perm_bits = 0b1000_0000;
        assert_eq!(
            encode_claims_metadata(&reserved),
            Err(ClaimsWireError::UnknownPermBits { bits: 0b1000_0000 })
        );
    }

    #[test]
    fn client_actions_roundtrip_all_five_ops() {
        let actions = [
            ClaimsClientAction::RequestSync,
            ClaimsClientAction::ClaimChunk { cx: -12, cz: 4096 },
            ClaimsClientAction::UnclaimChunk {
                cx: 0,
                cz: i32::MIN,
            },
            ClaimsClientAction::SetPlayerPermission {
                player_uuid: uuid(4),
                permission_index: 5,
                allowed: true,
            },
            ClaimsClientAction::SetPlayerPermission {
                player_uuid: uuid(5),
                permission_index: 0,
                allowed: false,
            },
            ClaimsClientAction::RevokePlayer {
                player_uuid: uuid(6),
            },
        ];
        for action in actions {
            let bytes = encode_claims_c2s(&action).unwrap();
            assert_eq!(bytes[0], WIRE_TAG_CLIENT_ACTION);
            assert_eq!(bytes[1], action.op());
            assert_eq!(decode_claims_c2s(&bytes).unwrap(), action);
            assert_eq!(encode_claims_c2s(&action).unwrap(), bytes);
        }
        // The op numbers are the documented discriminants.
        assert_eq!(ClaimsClientAction::RequestSync.op(), 0);
        assert_eq!(ClaimsClientAction::ClaimChunk { cx: 0, cz: 0 }.op(), 1);
        assert_eq!(ClaimsClientAction::UnclaimChunk { cx: 0, cz: 0 }.op(), 2);
        assert_eq!(
            ClaimsClientAction::SetPlayerPermission {
                player_uuid: uuid(1),
                permission_index: 0,
                allowed: true
            }
            .op(),
            3
        );
        assert_eq!(
            ClaimsClientAction::RevokePlayer {
                player_uuid: uuid(1)
            }
            .op(),
            4
        );
        // Every permission index the matrix defines is legal and distinct.
        for index in 0..CLAIM_PERM_COUNT {
            let action = ClaimsClientAction::SetPlayerPermission {
                player_uuid: uuid(7),
                permission_index: index,
                allowed: true,
            };
            let bytes = encode_claims_c2s(&action).unwrap();
            // tag + op + u16 uuid length + 36 uuid bytes + index + allowed
            assert_eq!(bytes.len(), 2 + 2 + 36 + 1 + 1);
            assert_eq!(bytes[bytes.len() - 2], index);
            assert_eq!(bytes[bytes.len() - 1], 1);
            assert_eq!(decode_claims_c2s(&bytes).unwrap(), action);
        }
    }

    #[test]
    fn client_actions_reject_hostile_input() {
        let good = encode_claims_c2s(&ClaimsClientAction::ClaimChunk { cx: 1, cz: 2 }).unwrap();
        for len in 0..good.len() {
            assert!(decode_claims_c2s(&good[..len]).is_err(), "len {len}");
        }
        let mut trailed = good.clone();
        trailed.push(0);
        assert_eq!(
            decode_claims_c2s(&trailed),
            Err(ClaimsWireError::TrailingBytes { remaining: 1 })
        );
        // A tag-1 or tag-2 payload is not an action.
        let mut bad_tag = good.clone();
        bad_tag[0] = WIRE_TAG_UI_METADATA;
        assert_eq!(
            decode_claims_c2s(&bad_tag),
            Err(ClaimsWireError::UnsupportedProtocolTag(
                WIRE_TAG_UI_METADATA
            ))
        );
        let mut bad_op = good.clone();
        bad_op[1] = 9;
        assert_eq!(
            decode_claims_c2s(&bad_op),
            Err(ClaimsWireError::UnknownActionOp(9))
        );
        // A trailing byte after a bodyless op, and a missing op byte.
        assert_eq!(
            decode_claims_c2s(&[WIRE_TAG_CLIENT_ACTION, ACTION_OP_REQUEST_SYNC, 0]),
            Err(ClaimsWireError::TrailingBytes { remaining: 1 })
        );
        assert!(matches!(
            decode_claims_c2s(&[WIRE_TAG_CLIENT_ACTION]),
            Err(ClaimsWireError::Truncated { .. })
        ));
        assert_eq!(
            decode_claims_c2s(&[]),
            Err(ClaimsWireError::Truncated {
                needed: 1,
                remaining: 0
            })
        );
        // Permission index and allowed flag are both capped.
        assert_eq!(
            encode_claims_c2s(&ClaimsClientAction::SetPlayerPermission {
                player_uuid: uuid(1),
                permission_index: CLAIM_PERM_COUNT,
                allowed: true
            }),
            Err(ClaimsWireError::InvalidPermissionIndex(CLAIM_PERM_COUNT))
        );
        let mut bad_index = vec![WIRE_TAG_CLIENT_ACTION, ACTION_OP_SET_PLAYER_PERMISSION];
        bad_index.extend_from_slice(&1u16.to_be_bytes());
        bad_index.push(b'u');
        bad_index.push(CLAIM_PERM_COUNT);
        bad_index.push(1);
        assert_eq!(
            decode_claims_c2s(&bad_index),
            Err(ClaimsWireError::InvalidPermissionIndex(CLAIM_PERM_COUNT))
        );
        let mut bad_allowed = vec![WIRE_TAG_CLIENT_ACTION, ACTION_OP_SET_PLAYER_PERMISSION];
        bad_allowed.extend_from_slice(&1u16.to_be_bytes());
        bad_allowed.push(b'u');
        bad_allowed.push(0);
        bad_allowed.push(2);
        assert_eq!(
            decode_claims_c2s(&bad_allowed),
            Err(ClaimsWireError::InvalidFlag {
                field: "allowed",
                value: 2
            })
        );
        // An empty uuid identifies nobody in either direction.
        assert_eq!(
            encode_claims_c2s(&ClaimsClientAction::RevokePlayer {
                player_uuid: String::new()
            }),
            Err(ClaimsWireError::EmptyPlayerUuid {
                field: "player_uuid"
            })
        );
        let mut empty_uuid = vec![WIRE_TAG_CLIENT_ACTION, ACTION_OP_REVOKE_PLAYER];
        empty_uuid.extend_from_slice(&0u16.to_be_bytes());
        assert_eq!(
            decode_claims_c2s(&empty_uuid),
            Err(ClaimsWireError::EmptyPlayerUuid {
                field: "player_uuid"
            })
        );
        // Oversized uuids are refused on both sides.
        assert_eq!(
            encode_claims_c2s(&ClaimsClientAction::RevokePlayer {
                player_uuid: "u".repeat(300)
            }),
            Err(ClaimsWireError::StringTooLong {
                field: "player_uuid",
                length: 300
            })
        );
        let mut long_uuid = vec![WIRE_TAG_CLIENT_ACTION, ACTION_OP_REVOKE_PLAYER];
        long_uuid.extend_from_slice(&300u16.to_be_bytes());
        long_uuid.extend_from_slice(&[b'u'; 300]);
        assert_eq!(
            decode_claims_c2s(&long_uuid),
            Err(ClaimsWireError::StringTooLong {
                field: "player_uuid",
                length: 300
            })
        );
    }

    #[test]
    fn s2c_dispatch_rejects_unknown_and_empty_payloads() {
        assert_eq!(
            decode_claims_s2c(&[]),
            Err(ClaimsWireError::Truncated {
                needed: 1,
                remaining: 0
            })
        );
        assert_eq!(
            decode_claims_s2c(&[WIRE_TAG_CLIENT_ACTION, 0]),
            Err(ClaimsWireError::UnsupportedProtocolTag(
                WIRE_TAG_CLIENT_ACTION
            ))
        );
        assert_eq!(
            decode_claims_s2c(&[200]),
            Err(ClaimsWireError::UnsupportedProtocolTag(200))
        );
        // The tag byte alone is a truncated body, never a default payload.
        assert!(matches!(
            decode_claims_s2c(&[WIRE_TAG_CHUNK_BATCH]),
            Err(ClaimsWireError::Truncated { .. })
        ));
        assert!(matches!(
            decode_claims_s2c(&[WIRE_TAG_UI_METADATA]),
            Err(ClaimsWireError::Truncated { .. })
        ));
    }

    #[test]
    fn payload_frames_roundtrip_and_fail_closed() {
        let payload = encode_claims_batch(&batch("minecraft:overworld", mixed_entries())).unwrap();
        let frame = encode_custom_payload_frame(CHANNEL_MEGU_CLAIMS_V1, &payload).unwrap();
        assert_eq!(frame[0] as usize, CHANNEL_MEGU_CLAIMS_V1.len());
        assert_eq!(
            &frame[1..1 + CHANNEL_MEGU_CLAIMS_V1.len()],
            CHANNEL_MEGU_CLAIMS_V1.as_bytes()
        );
        let (channel, rest) = decode_custom_payload_frame(&frame).unwrap();
        assert_eq!(channel, CHANNEL_MEGU_CLAIMS_V1);
        assert_eq!(rest, payload.as_slice());
        // The payload sliced out of the frame dispatches as a chunk batch.
        assert_eq!(
            decode_claims_s2c(rest).unwrap(),
            ClaimsS2cMessage::ChunkBatch(batch("minecraft:overworld", mixed_entries()))
        );
        // A namespace-less channel is canonicalized on the way out, exactly
        // like `ResourceLocation`.
        let frame = encode_custom_payload_frame("claims", &payload).unwrap();
        let (channel, _) = decode_custom_payload_frame(&frame).unwrap();
        assert_eq!(channel, "minecraft:claims");
        // Invalid and oversized channels fail closed before any write.
        assert!(matches!(
            encode_custom_payload_frame("bad channel", &payload),
            Err(ClaimsWireError::InvalidIdentifier {
                field: "channel",
                ..
            })
        ));
        assert_eq!(
            encode_custom_payload_frame(&"c".repeat(300), &payload),
            Err(ClaimsWireError::StringTooLong {
                field: "channel",
                length: 300
            })
        );
        // A negative VarInt length names the oversized channel rather than
        // surfacing the sign bit.
        assert_eq!(
            decode_custom_payload_frame(&[0xff, 0xff, 0xff, 0xff, 0x0f]),
            Err(ClaimsWireError::StringTooLong {
                field: "channel",
                length: u32::MAX as usize
            })
        );
        // Six continuation bytes is not a VarInt at all.
        assert_eq!(
            decode_custom_payload_frame(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x80]),
            Err(ClaimsWireError::VarIntTooLong)
        );
        // Truncated channel body, invalid UTF-8, invalid identifier, and an
        // empty frame.
        assert_eq!(
            decode_custom_payload_frame(&[4, b'm', b'e']),
            Err(ClaimsWireError::Truncated {
                needed: 4,
                remaining: 2
            })
        );
        let mut bad_utf8 = vec![2];
        bad_utf8.extend_from_slice(&[0xff, 0xfe]);
        assert_eq!(
            decode_custom_payload_frame(&bad_utf8),
            Err(ClaimsWireError::InvalidUtf8 { field: "channel" })
        );
        let mut bad_id = vec![3];
        bad_id.extend_from_slice(b"A B");
        assert_eq!(
            decode_custom_payload_frame(&bad_id),
            Err(ClaimsWireError::InvalidIdentifier {
                field: "channel",
                value: "A B".to_owned()
            })
        );
        assert!(matches!(
            decode_custom_payload_frame(&[]),
            Err(ClaimsWireError::Truncated { .. })
        ));
    }

    #[test]
    fn perm_bits_fail_closed_on_reserved_bits() {
        assert_eq!(WireClaimPermBits::NONE.bits(), 0);
        assert_eq!(WireClaimPermBits::ALL_KNOWN.bits(), CLAIM_PERM_KNOWN_MASK);
        assert_eq!(
            WireClaimPermBits::from_bits(CLAIM_PERM_KNOWN_MASK).unwrap(),
            WireClaimPermBits::ALL_KNOWN
        );
        assert_eq!(
            WireClaimPermBits::from_bits(0b0100_0000),
            Err(ClaimsWireError::UnknownPermBits { bits: 0b0100_0000 })
        );
        assert_eq!(
            WireClaimPermBits::from_bits(0xff),
            Err(ClaimsWireError::UnknownPermBits { bits: 0xff })
        );
        // Each bit maps to the documented matrix order.
        for (index, bit) in [
            CLAIM_PERM_BUILD,
            CLAIM_PERM_CONTAINERS,
            CLAIM_PERM_DOORS_AND_SWITCHES,
            CLAIM_PERM_REDSTONE,
            CLAIM_PERM_ENTITY_INTERACT,
            CLAIM_PERM_EXPLOSIONS,
        ]
        .into_iter()
        .enumerate()
        {
            let bits = WireClaimPermBits::from_bits(bit).unwrap();
            assert!(bits.allows(index as u8), "bit {index}");
            assert_eq!(bits.with(index as u8, false).unwrap().bits(), 0);
        }
        // Out-of-matrix indices are denied, never wrapped onto a real bit.
        assert!(!WireClaimPermBits::ALL_KNOWN.allows(CLAIM_PERM_COUNT));
        assert!(!WireClaimPermBits::ALL_KNOWN.allows(200));
        assert_eq!(
            WireClaimPermBits::NONE.with(CLAIM_PERM_COUNT, true),
            Err(ClaimsWireError::InvalidPermissionIndex(CLAIM_PERM_COUNT))
        );
        let mut bits = WireClaimPermBits::NONE;
        for index in 0..CLAIM_PERM_COUNT {
            bits = bits.with(index, true).unwrap();
        }
        assert_eq!(bits, WireClaimPermBits::ALL_KNOWN);
        // Setting an already-set bit is idempotent, not accumulating.
        assert_eq!(bits.with(0, true).unwrap(), WireClaimPermBits::ALL_KNOWN);
        assert!(!bits.with(0, false).unwrap().allows(0));
    }
}
