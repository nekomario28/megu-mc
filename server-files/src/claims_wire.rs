// SPDX-License-Identifier: LGPL-3.0-or-later
//! Clean-room `CustomPacketPayload` wire codec for the claims sync feed.
//!
//! [`crate::claims`] keeps a monotonic `revision`-stamped
//! [`ClaimsSyncDelta`] queue plus atomic `openpac_claims.json` persistence;
//! this module is how that state reaches client-side minimap / world-map
//! overlays (Xaero's World Map, OpenPAC, FTB Chunks bridges) through
//! Minecraft custom payload channels.
//!
//! The channel names are the ones those overlays listen on —
//! `openpartiesandclaims:claims_sync`, `ftbchunks:claims_sync` — plus our own
//! `megu:claims_v1`. The *payload* is a deterministic clean-room format
//! defined here, not a byte-compat clone of either mod's private schema:
//!
//! ```text
//! frame   := varint(channel_len) channel_bytes payload
//! payload := u8 protocol_tag (1)
//!            u64be revision_from u64be revision_to
//!            u16be dimension_len dimension_utf8
//!            u32be entry_count
//!            entry[entry_count]
//! entry   := i32be cx i32be cz u8 present (0x00 absent / 0x01 cell follows)
//! cell    := u8 owner_kind (1 player, 2 server, 3 expired)
//!            u16be owner_id_len owner_id_utf8
//!            u16be sub_claim_len sub_claim_utf8
//!            u8 forceloaded (0/1)
//!            u32be color_rgb (0x00RRGGBB)
//! ```
//!
//! Entries are strictly ascending by `(cx, cz)` on the wire — the encoder
//! sorts a copy of the caller's list and rejects duplicate chunks, so the
//! same logical batch always serializes to the same bytes.
//!
//! Decoding fails closed: an unknown protocol tag, a truncated or trailing
//! byte, an entry count above [`MAX_WIRE_CLAIMS_PER_BATCH`], a string
//! length above [`MAX_WIRE_STRING_BYTES`] (both caps are checked *before*
//! any allocation happens), invalid UTF-8, an unknown `owner_kind`, a flag
//! byte other than 0/1, an out-of-range color, an unsorted or duplicated
//! entry list, and an inverted revision range are all
//! [`ClaimsWireError`]s. Nothing in this module panics on hostile input.

use crate::claims::{ClaimOwner, ClaimsSyncDelta, ClaimsWorld, ChunkClaim};
use megu_core::id::ResourceLocation;
use std::collections::BTreeMap;

/// OpenPAC's claims sync channel name.
pub const CHANNEL_OPENPAC_CLAIMS_SYNC: &str = "openpartiesandclaims:claims_sync";
/// FTB Chunks' claims sync channel name.
pub const CHANNEL_FTBCHUNKS_CLAIMS_SYNC: &str = "ftbchunks:claims_sync";

// Canonical wire types, limits, channel name, and tag-1 batch codec live in
// `megu_proto::claims_wire` so server, server-files, and client share one
// representation and one fail-closed binary decoder.
pub use megu_proto::claims_wire::{
    decode_claims_batch, encode_claims_batch, ClaimsWireBatch, ClaimsWireCell, ClaimsWireEntry,
    ClaimsWireError, WireOwnerKind, CHANNEL_MEGU_CLAIMS_V1, MAX_WIRE_CLAIMS_PER_BATCH,
    MAX_WIRE_STRING_BYTES,
};

/// The tag-1 chunk-batch protocol tag (`megu_proto::claims_wire::WIRE_TAG_CHUNK_BATCH`).
pub const WIRE_PROTOCOL_TAG: u8 = megu_proto::claims_wire::WIRE_TAG_CHUNK_BATCH;

/// Convert an engine [`ChunkClaim`] to its canonical [`ClaimsWireCell`].
pub fn claim_to_wire_cell(claim: &ChunkClaim) -> ClaimsWireCell {
    let (owner_kind, owner_id) = match &claim.owner {
        ClaimOwner::Player(u) => (WireOwnerKind::Player, u.clone()),
        ClaimOwner::Server => (WireOwnerKind::Server, String::new()),
        ClaimOwner::Expired(u) => (WireOwnerKind::Expired, u.clone()),
    };
    ClaimsWireCell {
        owner_kind,
        owner_id,
        sub_claim: claim.sub_claim.clone(),
        forceloaded: claim.forceloaded,
        color_rgb: claim.color_rgb,
    }
}

/// Convert a [`ClaimsWireCell`] back to an engine [`ChunkClaim`].
pub fn wire_cell_to_claim(cell: &ClaimsWireCell) -> ChunkClaim {
    let owner = match cell.owner_kind {
        WireOwnerKind::Player => ClaimOwner::Player(cell.owner_id.clone()),
        WireOwnerKind::Server => ClaimOwner::Server,
        WireOwnerKind::Expired => ClaimOwner::Expired(cell.owner_id.clone()),
    };
    ChunkClaim {
        owner,
        sub_claim: cell.sub_claim.clone(),
        forceloaded: cell.forceloaded,
        color_rgb: cell.color_rgb,
    }
}

/// Frame an encoded batch as a Minecraft `CustomPacketPayload`:
/// `varint(channel.len) | channel_bytes | batch_payload`. `channel` is
/// validated as a canonical `namespace:path` resource location.
pub fn encode_custom_payload_frame(
    channel: &str,
    batch: &ClaimsWireBatch,
) -> Result<Vec<u8>, ClaimsWireError> {
    let payload = encode_claims_batch(batch)?;
    megu_proto::claims_wire::encode_custom_payload_frame(channel, &payload)
}

/// Decode a `CustomPacketPayload` frame into `(channel, batch)`.
pub fn decode_custom_payload_frame(
    bytes: &[u8],
) -> Result<(String, ClaimsWireBatch), ClaimsWireError> {
    let (channel, payload) = megu_proto::claims_wire::decode_custom_payload_frame(bytes)?;
    let batch = decode_claims_batch(&payload)?;
    Ok((channel, batch))
}

// -------------------------------------------------- ClaimsWorld adapters

/// Split a dimension's full claim set into snapshot batches of at most
/// `max_per_batch` entries (clamped to `1..=MAX_WIRE_CLAIMS_PER_BATCH`),
/// sorted by `(cx, cz)` — exactly what [`ClaimsWorld::claims`]'s `BTreeMap`
/// order already yields once filtered. `revision_from` is `0` and
/// `revision_to` is the world's current revision: a snapshot states what
/// is true *as of* that revision. An invalid `dimension` or a dimension
/// with no claims yields no batches.
pub fn build_dimension_sync_batches(
    world: &ClaimsWorld,
    dimension: &str,
    max_per_batch: usize,
) -> Vec<ClaimsWireBatch> {
    let Ok(loc) = ResourceLocation::parse(dimension) else {
        return Vec::new();
    };
    let dimension = loc.to_string();
    let cap = max_per_batch.clamp(1, MAX_WIRE_CLAIMS_PER_BATCH);
    let revision_to = world.revision();
    let mut batches = Vec::new();
    let mut entries: Vec<ClaimsWireEntry> = Vec::with_capacity(cap.min(1024));
    for (key, claim) in world.claims() {
        if key.dimension != dimension {
            continue;
        }
        if entries.len() == cap {
            batches.push(ClaimsWireBatch::new(
                0,
                revision_to,
                dimension.clone(),
                std::mem::take(&mut entries),
            ));
        }
        entries.push(ClaimsWireEntry {
            cx: key.cx,
            cz: key.cz,
            state: Some(claim_to_wire_cell(claim)),
        });
    }
    if !entries.is_empty() {
        batches.push(ClaimsWireBatch::new(0, revision_to, dimension, entries));
    }
    batches
}

/// Fold a run of [`ClaimsSyncDelta`]s into wire batches: deltas are grouped
/// by dimension (preserving delta order), chunked to
/// [`MAX_WIRE_CLAIMS_PER_BATCH`], and compacted so a chunk touched more
/// than once in a batch carries only its latest state. `revision_from` /
/// `revision_to` are the first and last delta revisions the batch covers,
/// so a client that kept every batch sees a gap-free per-dimension feed.
/// Output order is `(dimension, revision)`.
pub fn build_delta_batches(deltas: &[ClaimsSyncDelta]) -> Vec<ClaimsWireBatch> {
    let mut by_dimension: BTreeMap<String, Vec<&ClaimsSyncDelta>> = BTreeMap::new();
    for delta in deltas {
        let ClaimsSyncDelta::ClaimUpdated { key, .. } = delta;
        by_dimension
            .entry(key.dimension.clone())
            .or_default()
            .push(delta);
    }
    let mut batches = Vec::new();
    for (dimension, group) in by_dimension {
        for window in group.chunks(MAX_WIRE_CLAIMS_PER_BATCH) {
            let (revision_from, revision_to) =
                (window[0].revision(), window[window.len() - 1].revision());
            let mut latest: BTreeMap<(i32, i32), Option<ClaimsWireCell>> = BTreeMap::new();
            for delta in window {
                let ClaimsSyncDelta::ClaimUpdated { key, claim, .. } = delta;
                latest.insert((key.cx, key.cz), claim.as_ref().map(claim_to_wire_cell));
            }
            let entries = latest
                .into_iter()
                .map(|((cx, cz), state)| ClaimsWireEntry { cx, cz, state })
                .collect();
            batches.push(ClaimsWireBatch::new(
                revision_from,
                revision_to,
                dimension.clone(),
                entries,
            ));
        }
    }
    batches
}

// ------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claims::{ClaimChunkKey, ClaimsWorld, SubClaimId};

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

    #[test]
    fn batch_roundtrip_covers_every_cell_kind_and_removals() {
        let cells = vec![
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
            entry(4, 4, None), // a removal
        ];
        // Deliberately unsorted: the encoder sorts before writing.
        let batch = batch("minecraft:overworld", cells.clone().into_iter().rev().collect());
        let bytes = encode_claims_batch(&batch).unwrap();
        let decoded = decode_claims_batch(&bytes).unwrap();
        let mut sorted = cells.clone();
        sorted.sort_by_key(|e| (e.cx, e.cz));
        assert_eq!(decoded.entries, sorted);
        assert_eq!(decoded.revision_from, 1);
        assert_eq!(decoded.revision_to, 3);
        assert_eq!(decoded.dimension, "minecraft:overworld");
        // ChunkClaim conversion preserves the engine's shape exactly.
        let cell = decoded.entries[1].state.as_ref().unwrap();
        let claim = wire_cell_to_claim(cell);
        assert_eq!(claim.owner, ClaimOwner::Server);
        assert_eq!(claim.sub_claim, "spawn");
        // Encoding twice is bit-identical.
        assert_eq!(encode_claims_batch(&decoded).unwrap(), bytes);
    }

    #[test]
    fn frames_roundtrip_on_all_three_channels() {
        let batch = batch(
            "aeronautics:space",
            vec![entry(1, 1, Some(player_cell(1))), entry(2, 2, None)],
        );
        for channel in [
            CHANNEL_OPENPAC_CLAIMS_SYNC,
            CHANNEL_FTBCHUNKS_CLAIMS_SYNC,
            CHANNEL_MEGU_CLAIMS_V1,
        ] {
            let frame = encode_custom_payload_frame(channel, &batch).unwrap();
            let (decoded_channel, decoded) = decode_custom_payload_frame(&frame).unwrap();
            assert_eq!(decoded_channel, channel);
            assert_eq!(decoded, batch);
        }
        // The frame really is VarInt(len) + channel + payload.
        let frame =
            encode_custom_payload_frame(CHANNEL_MEGU_CLAIMS_V1, &batch).unwrap();
        assert_eq!(frame[0] as usize, CHANNEL_MEGU_CLAIMS_V1.len());
        assert_eq!(
            &frame[1..1 + CHANNEL_MEGU_CLAIMS_V1.len()],
            CHANNEL_MEGU_CLAIMS_V1.as_bytes()
        );
    }

    #[test]
    fn decode_rejects_every_corruption_fail_closed() {
        let batch = batch(
            "minecraft:overworld",
            vec![entry(1, 1, Some(player_cell(1))), entry(2, 2, None)],
        );
        let good = encode_claims_batch(&batch).unwrap();

        // Truncation at every byte boundary fails, never panics.
        for len in 0..good.len() {
            assert!(decode_claims_batch(&good[..len]).is_err(), "len {len}");
        }
        // Trailing bytes fail.
        let mut trailed = good.clone();
        trailed.push(0);
        assert!(matches!(
            decode_claims_batch(&trailed),
            Err(ClaimsWireError::TrailingBytes { .. })
        ));
        // Unknown protocol tag.
        let mut bad_tag = good.clone();
        bad_tag[0] = 99;
        assert_eq!(
            decode_claims_batch(&bad_tag),
            Err(ClaimsWireError::UnsupportedProtocolTag(99))
        );
        // Oversized entry count is rejected before allocation: count lives
        // at offset 19 (tag + 2×u64 + u16 + dim bytes) for this fixture.
        let dim_len = u16::from_be_bytes([good[17], good[18]]) as usize;
        let count_at = 19 + dim_len;
        let mut too_many = good.clone();
        too_many[count_at..count_at + 4].copy_from_slice(&(4097u32).to_be_bytes());
        assert_eq!(
            decode_claims_batch(&too_many),
            Err(ClaimsWireError::TooManyEntries { count: 4097 })
        );
        // Oversized string: rewrite the dimension length past the cap.
        let mut long_str = Vec::new();
        long_str.push(1u8);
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
        // Invalid UTF-8 inside the dimension.
        let mut bad_utf8 = Vec::new();
        bad_utf8.push(1u8);
        bad_utf8.extend_from_slice(&1u64.to_be_bytes());
        bad_utf8.extend_from_slice(&1u64.to_be_bytes());
        bad_utf8.extend_from_slice(&2u16.to_be_bytes());
        bad_utf8.extend_from_slice(&[0xff, 0xfe]);
        assert_eq!(
            decode_claims_batch(&bad_utf8),
            Err(ClaimsWireError::InvalidUtf8 {
                field: "dimension"
            })
        );
        // encode sorts, so hand-build an unsorted stream instead.
        let mut manual = Vec::new();
        manual.push(1u8);
        manual.extend_from_slice(&1u64.to_be_bytes());
        manual.extend_from_slice(&1u64.to_be_bytes());
        manual.extend_from_slice(&(b"minecraft:overworld".len() as u16).to_be_bytes());
        manual.extend_from_slice(b"minecraft:overworld");
        manual.extend_from_slice(&2u32.to_be_bytes());
        manual.extend_from_slice(&2i32.to_be_bytes());
        manual.extend_from_slice(&2i32.to_be_bytes());
        manual.push(0);
        manual.extend_from_slice(&1i32.to_be_bytes());
        manual.extend_from_slice(&1i32.to_be_bytes());
        manual.push(0);
        assert_eq!(
            decode_claims_batch(&manual),
            Err(ClaimsWireError::EntriesOutOfOrder)
        );
    }

    #[test]
    fn decode_rejects_bad_owner_kind_flags_and_colors() {
        let cell = player_cell(1);
        let good = encode_claims_batch(&batch(
            "minecraft:overworld",
            vec![entry(0, 0, Some(cell))],
        ))
        .unwrap();
        // owner_kind byte sits after tag(1) + rev(16) + dimlen+dim(2+19) +
        // count(4) + cx(4) + cz(4) + present(1) = offset 51.
        let owner_kind_at = 1 + 16 + 2 + 19 + 4 + 4 + 4 + 1;
        let mut bad_kind = good.clone();
        bad_kind[owner_kind_at] = 7;
        assert_eq!(
            decode_claims_batch(&bad_kind),
            Err(ClaimsWireError::InvalidOwnerKind(7))
        );
        // forceloaded flag = owner_kind_at + 1 + (2 + uuid_len=36) + (2 + 4).
        let forceload_at = owner_kind_at + 1 + 38 + 6;
        let mut bad_flag = good.clone();
        bad_flag[forceload_at] = 9;
        assert_eq!(
            decode_claims_batch(&bad_flag),
            Err(ClaimsWireError::InvalidFlag {
                field: "forceloaded",
                value: 9
            })
        );
        // color out of 0xRRGGBB range.
        let color_at = forceload_at + 1;
        let mut bad_color = good.clone();
        bad_color[color_at..color_at + 4].copy_from_slice(&0x0100_0000u32.to_be_bytes());
        assert_eq!(
            decode_claims_batch(&bad_color),
            Err(ClaimsWireError::ColorOutOfRange(0x0100_0000))
        );
        // Inverted revision range.
        let mut inverted = good.clone();
        inverted[1..9].copy_from_slice(&5u64.to_be_bytes());
        inverted[9..17].copy_from_slice(&1u64.to_be_bytes());
        assert_eq!(
            decode_claims_batch(&inverted),
            Err(ClaimsWireError::RevisionRangeInverted)
        );
        // Encode-side: a batch with a bad tag or oversized data refuses too.
        let mut bad = batch("minecraft:overworld", vec![]);
        bad.protocol_tag = 2;
        assert!(matches!(
            encode_claims_batch(&bad),
            Err(ClaimsWireError::UnsupportedProtocolTag(2))
        ));
        let dup = batch(
            "minecraft:overworld",
            vec![entry(1, 1, None), entry(1, 1, Some(player_cell(2)))],
        );
        assert!(matches!(
            encode_claims_batch(&dup),
            Err(ClaimsWireError::DuplicateChunk { cx: 1, cz: 1 })
        ));
    }

    #[test]
    fn frames_reject_bad_channel_and_varint_overflow() {
        let batch = batch("minecraft:overworld", vec![entry(0, 0, None)]);
        for channel in ["", "not a channel", "a:b:c", "UPPER:x"] {
            assert!(matches!(
                encode_custom_payload_frame(channel, &batch),
                Err(ClaimsWireError::InvalidIdentifier { .. })
                    | Err(ClaimsWireError::StringTooLong { .. })
            ));
        }
        // A VarInt that never terminates is too long.
        let frame = [0x80, 0x80, 0x80, 0x80, 0x80, 0x01];
        assert_eq!(
            decode_custom_payload_frame(&frame),
            Err(ClaimsWireError::VarIntTooLong)
        );
        // A channel length above the cap is rejected before the read.
        let frame = [0x81, 0x02]; // varint 257
        assert_eq!(
            decode_custom_payload_frame(&frame),
            Err(ClaimsWireError::StringTooLong {
                field: "channel",
                length: 257
            })
        );
    }

    #[test]
    fn dimension_sync_batches_split_sort_and_stay_under_the_cap() {
        let mut world = ClaimsWorld::new();
        let sub = SubClaimId::main();
        // Claims in two dimensions; the nether ones must not leak in.
        for i in 0..10 {
            world
                .claim_chunk_as(
                    &uuid(1),
                    false,
                    ClaimChunkKey::new("overworld", i * 3 - 12, i - 5).unwrap(),
                    &sub,
                )
                .unwrap();
        }
        world
            .claim_server_chunk(true, ClaimChunkKey::new("the_nether", 0, 0).unwrap(), &sub)
            .unwrap();

        // One batch when everything fits, preserving (cx, cz) order.
        let batches = build_dimension_sync_batches(&world, "overworld", 100);
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].entries.len(), 10);
        assert_eq!(batches[0].revision_from, 0);
        assert_eq!(batches[0].revision_to, world.revision());
        assert_eq!(batches[0].dimension, "minecraft:overworld");
        let coords: Vec<(i32, i32)> =
            batches[0].entries.iter().map(|e| (e.cx, e.cz)).collect();
        let mut sorted = coords.clone();
        sorted.sort();
        assert_eq!(coords, sorted);
        assert!(batches[0]
            .entries
            .iter()
            .all(|e| e.state.as_ref().unwrap().owner_kind == WireOwnerKind::Player));

        // Chunked at max_per_batch; every batch round-trips.
        let batches = build_dimension_sync_batches(&world, "minecraft:overworld", 4);
        assert_eq!(batches.len(), 3);
        assert_eq!(
            batches.iter().map(|b| b.entries.len()).collect::<Vec<_>>(),
            vec![4, 4, 2]
        );
        for b in &batches {
            let bytes = encode_claims_batch(b).unwrap();
            assert_eq!(&decode_claims_batch(&bytes).unwrap(), b);
        }
        // The flattened stream still covers every claim, in order.
        let all: Vec<(i32, i32)> = batches
            .iter()
            .flat_map(|b| b.entries.iter().map(|e| (e.cx, e.cz)))
            .collect();
        assert_eq!(all, coords);

        // Unknown/invalid dimensions yield nothing; over-cap max_per_batch
        // is clamped rather than exploding the batch count.
        assert!(build_dimension_sync_batches(&world, "bad dim", 4).is_empty());
        assert!(build_dimension_sync_batches(&world, "the_end", 4).is_empty());
        assert_eq!(build_dimension_sync_batches(&world, "overworld", usize::MAX).len(), 1);
        assert_eq!(build_dimension_sync_batches(&world, "overworld", 0).len(), 10);
    }

    #[test]
    fn delta_batches_group_compact_and_carry_revision_ranges() {
        let mut world = ClaimsWorld::new();
        let sub = SubClaimId::main();
        let key = |dim: &str, cx, cz| ClaimChunkKey::new(dim, cx, cz).unwrap();
        world.claim_chunk(&uuid(1), key("overworld", 0, 0), &sub).unwrap();
        world.claim_chunk(&uuid(1), key("overworld", 1, 0), &sub).unwrap();
        world.claim_chunk(&uuid(2), key("the_nether", 5, 5), &sub).unwrap();
        world.set_forceload(&uuid(1), &key("overworld", 0, 0), true).unwrap();
        world.unclaim_chunk(&uuid(1), &key("overworld", 1, 0)).unwrap();
        // The wire cell carries the engine-computed claim color.
        let ow_color = world.claim_at(&key("overworld", 0, 0)).unwrap().color_rgb;
        let deltas = world.drain_deltas();
        assert_eq!(deltas.len(), 5);

        let batches = build_delta_batches(&deltas);
        // Two dimensions -> two batches in (dimension, revision) order;
        // overworld covers revisions 1..5 (its own 1,2,4,5 — the range
        // still bounds them), nether covers 3.
        assert_eq!(batches.len(), 2);
        let (ow, nt) = (&batches[0], &batches[1]);
        assert_eq!(ow.dimension, "minecraft:overworld");
        assert_eq!((ow.revision_from, ow.revision_to), (1, 5));
        assert_eq!(nt.dimension, "minecraft:the_nether");
        assert_eq!((nt.revision_from, nt.revision_to), (3, 3));
        // (0,0) collapsed claim+forceload into the final state; (1,0) ends
        // as a removal.
        assert_eq!(ow.entries.len(), 2);
        assert_eq!(
            ow.entries[0],
            entry(
                0,
                0,
                Some(ClaimsWireCell {
                    owner_kind: WireOwnerKind::Player,
                    owner_id: uuid(1),
                    sub_claim: "main".to_owned(),
                    forceloaded: true,
                    color_rgb: ow_color,
                })
            )
        );
        assert_eq!(ow.entries[1], entry(1, 0, None));
        for b in &batches {
            let bytes = encode_claims_batch(b).unwrap();
            assert_eq!(&decode_claims_batch(&bytes).unwrap(), b);
        }

        // An empty feed produces no batches.
        assert!(build_delta_batches(&[]).is_empty());
        // A drained world has nothing left to send.
        assert!(world.pending_deltas().is_empty());
    }
}
