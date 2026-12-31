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

/// Maximum Chebyshev chunk radius a `REQ1` may request from the requester's
/// chunk. Shared so the client clamps its horizon to what the server accepts
/// and neither side can drift (each missed request forces up to 256 heightmap
/// scans).
pub const LOD_V1_MAX_RANGE_CHUNKS: i32 = 64;

/// Per-connection server `REQ1` token bucket: up to `LOD_V1_REQ_BURST`
/// requests may burst, then the bucket refills at `LOD_V1_REQ_PER_SEC` per
/// second. Over-budget requests are dropped before any world scan runs, so
/// the bucket bounds worst-case worldgen cost per connection.
///
/// A well-behaved client paces at `LOD_V1_REQ_PER_SEC` with a burst of at most
/// `LOD_V1_REQ_BURST / 2`: even if its entire burst arrives in one instant on
/// the wire, the server's larger burst absorbs it without dropping a
/// legitimate request.
pub const LOD_V1_REQ_BURST: u32 = 64;
pub const LOD_V1_REQ_PER_SEC: u32 = 32;

/// One wire cell of an `megu:lod_v1` (`LOD1`) frame.
///
/// `top_y` is column-local (offset from the dimension's `min_y`); `-1` is the
/// empty-cell sentinel when the cell footprint contains no non-air block.
/// `light` packs `(sky << 4) | block` nibbles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LodCellV1 {
    pub state_id: u32,
    pub tint: u32,
    pub top_y: i16,
    pub light: u8,
}

/// Empty-cell sentinel on the `megu:lod_v1` wire (`top_y = -1`).
pub const LOD_CELL_EMPTY: LodCellV1 = LodCellV1 {
    state_id: 0,
    tint: 0,
    top_y: -1,
    light: 0,
};

impl LodCellV1 {
    pub const EMPTY: Self = LOD_CELL_EMPTY;

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.top_y < 0
    }
}

/// A decoded `megu:lod_v1` (`LOD1`) column summary at `resolution`
/// (`LOD_RES_COARSE` or `LOD_RES_FINE`) with `resolution * resolution` cells
/// in x-fastest, z-major order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LodFrameV1 {
    pub cx: i32,
    pub cz: i32,
    pub resolution: u8,
    pub cells: Vec<LodCellV1>,
}

/// Why an `megu:lod_v1` frame failed to encode or decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LodV1Error {
    BadResolution,
    BadCellCount,
    Truncated,
    BadMagic,
    BadVersion,
    TrailingBytes,
}

/// Encode one column summary as an `megu:lod_v1` (`LOD1`) frame.
///
/// Layout (all integers little-endian):
/// `"LOD1"` magic, version `1`, resolution byte, cell count u16, `cx`/`cz`
/// i32, then `resolution * resolution` cells of 11 bytes each
/// (`state_id` u32, `tint` u32, `top_y` i16, `light` u8).
pub fn encode_lod_v1(
    cx: i32,
    cz: i32,
    resolution: u8,
    cells: &[LodCellV1],
) -> Result<Vec<u8>, LodV1Error> {
    if !matches!(resolution, LOD_RES_COARSE | LOD_RES_FINE) {
        return Err(LodV1Error::BadResolution);
    }
    let expected_cells = usize::from(resolution) * usize::from(resolution);
    if cells.len() != expected_cells {
        return Err(LodV1Error::BadCellCount);
    }
    let mut frame = Vec::with_capacity(LOD_V1_HEADER + cells.len() * LOD_V1_CELL_BYTES);
    frame.extend_from_slice(LOD_V1_MAGIC);
    frame.push(LOD_V1_VERSION);
    frame.push(resolution);
    frame.extend_from_slice(&(cells.len() as u16).to_le_bytes());
    frame.extend_from_slice(&cx.to_le_bytes());
    frame.extend_from_slice(&cz.to_le_bytes());
    for cell in cells {
        frame.extend_from_slice(&cell.state_id.to_le_bytes());
        frame.extend_from_slice(&cell.tint.to_le_bytes());
        frame.extend_from_slice(&cell.top_y.to_le_bytes());
        frame.push(cell.light);
    }
    Ok(frame)
}

/// Decode an `megu:lod_v1` (`LOD1`) frame. Rejects truncated, oversized,
/// wrong-magic, wrong-version, bad-resolution, and count-mismatched input.
pub fn decode_lod_v1(frame: &[u8]) -> Result<LodFrameV1, LodV1Error> {
    if frame.len() < LOD_V1_HEADER {
        return Err(LodV1Error::Truncated);
    }
    if !frame.starts_with(LOD_V1_MAGIC) {
        return Err(LodV1Error::BadMagic);
    }
    if frame[4] != LOD_V1_VERSION {
        return Err(LodV1Error::BadVersion);
    }
    let resolution = frame[5];
    if !matches!(resolution, LOD_RES_COARSE | LOD_RES_FINE) {
        return Err(LodV1Error::BadResolution);
    }
    let count = u16::from_le_bytes([frame[6], frame[7]]) as usize;
    if count != usize::from(resolution) * usize::from(resolution) {
        return Err(LodV1Error::BadCellCount);
    }
    let expected = LOD_V1_HEADER + count * LOD_V1_CELL_BYTES;
    if frame.len() < expected {
        return Err(LodV1Error::Truncated);
    }
    if frame.len() > expected {
        return Err(LodV1Error::TrailingBytes);
    }
    let cx = i32::from_le_bytes([frame[8], frame[9], frame[10], frame[11]]);
    let cz = i32::from_le_bytes([frame[12], frame[13], frame[14], frame[15]]);
    let mut cells = Vec::with_capacity(count);
    let mut cursor = LOD_V1_HEADER;
    for _ in 0..count {
        cells.push(LodCellV1 {
            state_id: u32::from_le_bytes([
                frame[cursor],
                frame[cursor + 1],
                frame[cursor + 2],
                frame[cursor + 3],
            ]),
            tint: u32::from_le_bytes([
                frame[cursor + 4],
                frame[cursor + 5],
                frame[cursor + 6],
                frame[cursor + 7],
            ]),
            top_y: i16::from_le_bytes([frame[cursor + 8], frame[cursor + 9]]),
            light: frame[cursor + 10],
        });
        cursor += LOD_V1_CELL_BYTES;
    }
    Ok(LodFrameV1 {
        cx,
        cz,
        resolution,
        cells,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Golden contract: exact wire bytes for a coarse frame at (-7, 9) whose
    /// first cell is empty (top_y = -1) and whose remaining cells sit at
    /// column-local top_y = 10.
    const GOLDEN_COARSE_FRAME: &[u8] = &[
        0x4c, 0x4f, 0x44, 0x31, 0x01, 0x04, 0x10, 0x00, 0xf9, 0xff, 0xff, 0xff, 0x09, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0x00, 0x00, 0x00, 0xed,
        0xfe, 0xff, 0x00, 0xff, 0x00, 0x0a, 0x00, 0xf0, 0x01, 0x00, 0xed, 0xfe, 0xff, 0x00, 0xff,
        0x00, 0x0a, 0x00, 0xf0, 0x02, 0x00, 0xed, 0xfe, 0xff, 0x00, 0xff, 0x00, 0x0a, 0x00, 0xf0,
        0x03, 0x00, 0xed, 0xfe, 0xff, 0x00, 0xff, 0x00, 0x0a, 0x00, 0xf0, 0x04, 0x00, 0xed, 0xfe,
        0xff, 0x00, 0xff, 0x00, 0x0a, 0x00, 0xf0, 0x05, 0x00, 0xed, 0xfe, 0xff, 0x00, 0xff, 0x00,
        0x0a, 0x00, 0xf0, 0x06, 0x00, 0xed, 0xfe, 0xff, 0x00, 0xff, 0x00, 0x0a, 0x00, 0xf0, 0x07,
        0x00, 0xed, 0xfe, 0xff, 0x00, 0xff, 0x00, 0x0a, 0x00, 0xf0, 0x08, 0x00, 0xed, 0xfe, 0xff,
        0x00, 0xff, 0x00, 0x0a, 0x00, 0xf0, 0x09, 0x00, 0xed, 0xfe, 0xff, 0x00, 0xff, 0x00, 0x0a,
        0x00, 0xf0, 0x0a, 0x00, 0xed, 0xfe, 0xff, 0x00, 0xff, 0x00, 0x0a, 0x00, 0xf0, 0x0b, 0x00,
        0xed, 0xfe, 0xff, 0x00, 0xff, 0x00, 0x0a, 0x00, 0xf0, 0x0c, 0x00, 0xed, 0xfe, 0xff, 0x00,
        0xff, 0x00, 0x0a, 0x00, 0xf0, 0x0d, 0x00, 0xed, 0xfe, 0xff, 0x00, 0xff, 0x00, 0x0a, 0x00,
        0xf0, 0x0e, 0x00, 0xed, 0xfe, 0xff, 0x00, 0xff, 0x00, 0x0a, 0x00, 0xf0,
    ];

    #[test]
    fn golden_contract_encode_and_decode() {
        let mut cells = vec![LOD_CELL_EMPTY];
        cells.extend((0..15).map(|i| LodCellV1 {
            state_id: 0xfeed_0000 + i as u32,
            tint: 0x00ff_00ff,
            top_y: 10,
            light: 0xf0,
        }));
        let frame = encode_lod_v1(-7, 9, LOD_RES_COARSE, &cells).expect("encodes");
        assert_eq!(frame.as_slice(), GOLDEN_COARSE_FRAME);
        let decoded = decode_lod_v1(GOLDEN_COARSE_FRAME).expect("decodes");
        assert_eq!(
            (decoded.cx, decoded.cz, decoded.resolution),
            (-7, 9, LOD_RES_COARSE)
        );
        assert_eq!(decoded.cells, cells);
        assert!(decoded.cells[0].is_empty());
        assert_eq!(decoded.cells[0].top_y, -1);
    }

    #[test]
    fn req1_budget_and_range_contract() {
        assert!(LOD_V1_MAX_RANGE_CHUNKS > 0);
        assert!(LOD_V1_REQ_BURST >= LOD_V1_REQ_PER_SEC);
        // The client pacer's burst (`BURST / 2`) and refill (`PER_SEC`) fit
        // inside the server bucket, leaving half its capacity for wire jitter.
        assert!(LOD_V1_REQ_BURST / 2 >= LOD_V1_REQ_PER_SEC);
    }

    #[test]
    fn rejects_invalid_inputs_with_specific_errors() {
        let cells = vec![LOD_CELL_EMPTY; 16];
        assert_eq!(encode_lod_v1(0, 0, 8, &cells), Err(LodV1Error::BadResolution));
        assert_eq!(
            encode_lod_v1(0, 0, LOD_RES_COARSE, &cells[..15]),
            Err(LodV1Error::BadCellCount)
        );
        let good = encode_lod_v1(3, -4, LOD_RES_COARSE, &cells).unwrap();
        assert_eq!(decode_lod_v1(&good[..LOD_V1_HEADER - 1]), Err(LodV1Error::Truncated));
        assert_eq!(decode_lod_v1(&good[..good.len() - 1]), Err(LodV1Error::Truncated));

        let mut bad = good.clone();
        bad[0] = b'X';
        assert_eq!(decode_lod_v1(&bad), Err(LodV1Error::BadMagic));

        let mut bad = good.clone();
        bad[4] = 2;
        assert_eq!(decode_lod_v1(&bad), Err(LodV1Error::BadVersion));

        let mut bad = good.clone();
        bad[5] = 8;
        assert_eq!(decode_lod_v1(&bad), Err(LodV1Error::BadResolution));

        let mut bad = good.clone();
        bad[6] = 15;
        assert_eq!(decode_lod_v1(&bad), Err(LodV1Error::BadCellCount));

        let mut bad = good.clone();
        bad.push(0);
        assert_eq!(decode_lod_v1(&bad), Err(LodV1Error::TrailingBytes));
    }
}
