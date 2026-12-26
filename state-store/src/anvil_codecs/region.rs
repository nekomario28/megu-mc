// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure `.mca` region framing, LZ4 block framing and atomic staging helpers.
//! Self-contained over `std` and `megu_core` only.

use std::io::Write;

static ANVIL_ATOMIC_WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn codec_atomic_lock() -> std::sync::MutexGuard<'static, ()> {
    ANVIL_ATOMIC_WRITE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub fn anvil_sync_parent_dir_core(path: &std::path::Path) {
    let Some(parent) = path.parent() else {
        return;
    };
    let parent = if parent.as_os_str().is_empty() {
        std::path::Path::new(".")
    } else {
        parent
    };
    let _ = std::fs::File::open(parent).and_then(|f| f.sync_all());
}

pub const ANVIL_SECTOR: usize = 4096;
// Decompression budgets: one chunk payload is at most 255 sectors (~1 MiB) on
// disk but can inflate far past that; level.dat is unbounded on disk. Both are
// far above anything a legitimate 1.21.1 file contains.
pub const ANVIL_CHUNK_NBT_BUDGET: usize = 64 << 20;
pub const ANVIL_LEVEL_NBT_BUDGET: usize = 256 << 20;

// Vanilla's `RegionFileVersion` type 4 wraps a slot in `lz4-java`'s
// `LZ4BlockOutputStream` / `LZ4BlockInputStream` (`RegionFileVersion.<clinit>`
// registers id 4 with those two wrappers). The stream is a *sequence* of
// self-delimiting blocks: every one carries its own 21-byte header — the
// 8-byte `LZ4Block` magic, a 1-byte `method | block-size-exponent` token, the
// LE compressed length, the LE original length and the LE XXH32 of the
// *uncompressed* block (lz4-java's `DEFAULT_SEED`) — and the whole stream ends
// with one empty header (both lengths zero, checksum zero) that
// `LZ4BlockOutputStream.finish()` appends. A chunk under 64 KiB is one block;
// a larger one is several. The block codec is `megu_core::lz4`; only this
// framing lives here.
pub const ANVIL_LZ4_MAGIC: [u8; 8] = *b"LZ4Block";
pub const ANVIL_LZ4_HEADER_LEN: usize = 21;
/// lz4-java's default block size: `LZ4BlockOutputStream(OutputStream)` uses
/// `1 << 16`, so one header covers at most 64 KiB of uncompressed input.
pub const ANVIL_LZ4_BLOCK_SIZE: usize = 64 << 10;
/// The token's low nibble is the block-size exponent (`10 + nibble`); 6 is
/// `1 << 16`, which is what every slot a 1.21.1 server writes carries.
pub const ANVIL_LZ4_TOKEN_LEVEL: u8 = 6;
/// The token's high nibble: the block is stored verbatim (it did not shrink).
pub const ANVIL_LZ4_METHOD_RAW: u8 = 0x10;
/// The token's high nibble: the block is LZ4 compressed.
pub const ANVIL_LZ4_METHOD_LZ4: u8 = 0x20;
/// lz4-java's `DEFAULT_SEED`, the seed of the per-block XXH32 trailer that
/// `LZ4BlockInputStream` verifies (`XXHashFactory.newStreamingHash32(...)`).
pub const ANVIL_LZ4_CHECK_SEED: u32 = 0x9747_b28c;

/// `r.<rx>.<rz>.mca` -> (rx, rz); negative coords parse as written.
pub fn anvil_region_coords(path: &std::path::Path) -> Result<(i32, i32), String> {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| format!("region path has no file name: {}", path.display()))?;
    let parts: Vec<&str> = stem.split('.').collect();
    if parts.len() != 3 || parts[0] != "r" {
        return Err(format!("not a region file name: {}", path.display()));
    }
    let rx = parts[1]
        .parse::<i32>()
        .map_err(|_| format!("bad region x in {}", path.display()))?;
    let rz = parts[2]
        .parse::<i32>()
        .map_err(|_| format!("bad region z in {}", path.display()))?;
    Ok((rx, rz))
}

/// `RegionFile.getTimestamp()`: the unix epoch second a 1.21.1 server stamps into
/// a slot's timestamp entry — on a write and on `RegionFile.clear` alike.
///
/// `border_now_ms` is the *world-border* clock: milliseconds elapsed since a
/// process-local `Instant` epoch. Dividing it by 1000 gives 0 for the first
/// second of uptime and process-relative seconds after that, so as a region
/// timestamp it was both non-vanilla and indistinguishable from an empty slot
/// (whose timestamp entry is all zeroes) whenever a save ran early.

/// Decompress one `LZ4Block`-framed (type 4) chunk payload, failing closed.
///
/// Walks the stream one 21-byte header at a time, so a chunk that spans several
/// 64 KiB blocks decodes block by block and stops at the empty terminator
/// header `LZ4BlockOutputStream.finish()` appends — exactly what
/// `LZ4BlockInputStream.refill` does. Every declared length is checked against
/// the remaining budget and against the bytes actually present *before*
/// allocation, and each block's XXH32 trailer must match the block it guards:
/// vanilla's reader verifies the same value and fails the chunk on a mismatch,
/// so a slot this codec accepts is a slot vanilla accepts.
pub fn anvil_lz4_decompress(payload: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut rest = payload;
    while !rest.is_empty() {
        let header = rest
            .get(..ANVIL_LZ4_HEADER_LEN)
            .ok_or_else(|| format!("truncated LZ4 block header: {} bytes left", rest.len()))?;
        if header.get(..8) != Some(ANVIL_LZ4_MAGIC.as_slice()) {
            return Err("LZ4 chunk payload lacks the LZ4Block magic".to_string());
        }
        let method = header[8] & 0xf0;
        let compressed_len =
            u32::from_le_bytes([header[9], header[10], header[11], header[12]]) as usize;
        let original_len =
            u32::from_le_bytes([header[13], header[14], header[15], header[16]]) as usize;
        let check = u32::from_le_bytes([header[17], header[18], header[19], header[20]]);
        // The terminator: `finish()` writes zero lengths and a zero checksum.
        if original_len == 0 && compressed_len == 0 {
            if check != 0 {
                return Err("LZ4 stream terminator carries a checksum".to_string());
            }
            return Ok(out);
        }
        if !matches!(method, ANVIL_LZ4_METHOD_RAW | ANVIL_LZ4_METHOD_LZ4) {
            return Err(format!(
                "LZ4 block declares unknown compression method {method:#04x}"
            ));
        }
        if original_len > ANVIL_LZ4_BLOCK_SIZE {
            return Err(format!(
                "LZ4 block declares {original_len} bytes, over the {ANVIL_LZ4_BLOCK_SIZE}-byte block size"
            ));
        }
        if out.len().saturating_add(original_len) > ANVIL_CHUNK_NBT_BUDGET {
            return Err("chunk NBT exceeds size budget".to_string());
        }
        let body = &rest[ANVIL_LZ4_HEADER_LEN..];
        let block = body.get(..compressed_len).ok_or_else(|| {
            format!(
                "LZ4 block declares {compressed_len} compressed bytes, {} present",
                body.len()
            )
        })?;
        let block_out = if method == ANVIL_LZ4_METHOD_RAW {
            // A raw block is stored verbatim, so its lengths must agree.
            if compressed_len != original_len {
                return Err("raw LZ4 block lengths disagree".to_string());
            }
            block.to_vec()
        } else {
            megu_core::lz4::decompress_block_exact(block, original_len)
                .map_err(|e| format!("invalid LZ4 chunk block: {e}"))?
        };
        if anvil_lz4_check(&block_out) != check {
            return Err("LZ4 block checksum mismatch".to_string());
        }
        out.extend_from_slice(&block_out);
        rest = &body[compressed_len..];
    }
    // `LZ4BlockInputStream` is built with `stopOnEmptyBlock`, so a payload that
    // stops between blocks is a truncated stream, never a clean end.
    Err(format!(
        "LZ4 stream ends without its empty terminator block ({} bytes decoded)",
        out.len()
    ))
}

/// Encode one chunk payload as an `LZ4Block` stream: one 21-byte header per
/// 64 KiB of uncompressed input, then the empty terminator header. The write
/// lane re-encodes a read slot as deflate (`anvil_writable_compression`), but
/// decoding and encoding have to agree byte for byte or a round-trip through
/// an LZ4 slot is impossible.
pub fn anvil_lz4_compress(nbt: &[u8]) -> Vec<u8> {
    let blocks = nbt.len().div_ceil(ANVIL_LZ4_BLOCK_SIZE);
    let mut out = Vec::with_capacity(nbt.len() + (blocks + 1) * ANVIL_LZ4_HEADER_LEN);
    for block in nbt.chunks(ANVIL_LZ4_BLOCK_SIZE) {
        let packed = megu_core::lz4::compress_block(block);
        // lz4-java stores a block raw whenever compressing it did not shrink
        // it, so the decoder's `compressed_len != original_len` rule holds.
        let (method, body) = if packed.len() < block.len() {
            (ANVIL_LZ4_METHOD_LZ4, packed.as_slice())
        } else {
            (ANVIL_LZ4_METHOD_RAW, block)
        };
        out.extend_from_slice(&ANVIL_LZ4_MAGIC);
        out.push(method | ANVIL_LZ4_TOKEN_LEVEL);
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&(block.len() as u32).to_le_bytes());
        out.extend_from_slice(&anvil_lz4_check(block).to_le_bytes());
        out.extend_from_slice(body);
    }
    out.extend_from_slice(&ANVIL_LZ4_MAGIC);
    out.push(ANVIL_LZ4_METHOD_RAW | ANVIL_LZ4_TOKEN_LEVEL);
    out.extend_from_slice(&[0u8; 12]);
    out
}

/// The per-block XXH32 trailer: lz4-java hashes the *uncompressed* block with
/// `DEFAULT_SEED`, and `LZ4BlockInputStream` rejects a block whose trailer
/// disagrees with what it inflated.
///
/// The trailer is the hash through lz4-java's `StreamingXXHash32.asChecksum()`
/// adapter, whose `getValue()` returns `getValue() & 0x0FFFFFFF` — the writer and
/// the reader both go through it, so the top four bits of the hash never reach
/// the file and masking here is what makes a written slot readable by vanilla.
pub fn anvil_lz4_check(block: &[u8]) -> u32 {
    anvil_xxh32(block, ANVIL_LZ4_CHECK_SEED) & 0x0fff_ffff
}

/// XXH32 (32-bit XXHash), the checksum lz4-java's block stream carries per
/// block. Kept local because this framing is its only consumer in the tree:
/// [`anvil_lz4_check`] is the trailer, `megu_core` owns the block codec itself.
pub fn anvil_xxh32(bytes: &[u8], seed: u32) -> u32 {
    const P1: u32 = 0x9E37_79B1;
    const P2: u32 = 0x85EB_CA77;
    const P3: u32 = 0xC2B2_AE3D;
    const P4: u32 = 0x27D4_EB2F;
    const P5: u32 = 0x1656_67B1;
    let lane =
        |at: usize| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    let mut at = 0usize;
    let mut hash = if bytes.len() >= 16 {
        let mut acc = [
            seed.wrapping_add(P1).wrapping_add(P2),
            seed.wrapping_add(P2),
            seed,
            seed.wrapping_sub(P1),
        ];
        while at + 16 <= bytes.len() {
            for (nth, a) in acc.iter_mut().enumerate() {
                *a = a
                    .wrapping_add(lane(at + nth * 4).wrapping_mul(P2))
                    .rotate_left(13)
                    .wrapping_mul(P1);
            }
            at += 16;
        }
        acc[0]
            .rotate_left(1)
            .wrapping_add(acc[1].rotate_left(7))
            .wrapping_add(acc[2].rotate_left(12))
            .wrapping_add(acc[3].rotate_left(18))
    } else {
        seed.wrapping_add(P5)
    };
    hash = hash.wrapping_add(bytes.len() as u32);
    while at + 4 <= bytes.len() {
        hash = hash
            .wrapping_add(lane(at).wrapping_mul(P3))
            .rotate_left(17)
            .wrapping_mul(P4);
        at += 4;
    }
    while at < bytes.len() {
        hash = hash
            .wrapping_add(u32::from(bytes[at]).wrapping_mul(P5))
            .rotate_left(11)
            .wrapping_mul(P1);
        at += 1;
    }
    hash ^= hash >> 15;
    hash = hash.wrapping_mul(P2);
    hash ^= hash >> 13;
    hash = hash.wrapping_mul(P3);
    hash ^= hash >> 16;
    hash
}


/// The compression flavour a region record is *written* with: a chunk read from
/// an LZ4 slot is re-encoded as deflate.
///
/// Vanilla never carries a slot's previous flavour forward — `RegionFile`'s
/// `ChunkBuffer` ctor writes `RegionFileVersion.getSelected().getId()` as the
/// version byte of every slot it stores — so the written flavour is the
/// configured one, and this codec's configuration is deflate. Deflate also
/// keeps the external-chunk path (`> 255` sectors) available, whose stub
/// carries the same selected id. `anvil_compress` still encodes a faithful
/// type-4 stream, so an LZ4 round-trip is available to the codec.
pub fn anvil_writable_compression(compression: u8) -> u8 {
    if compression == 4 {
        2
    } else {
        compression
    }
}

/// Read one `r.<rx>.<rz>.mca`: the 4 KiB location table, the 4 KiB timestamp
/// table, then each live slot's `len | compression | payload` record. Strict:
/// the first corrupt slot aborts the read — the merge-write path depends on
/// never rewriting a file it could not fully parse. The slot loop lives in
/// `src/region.rs` (`read_region_file_impl`), shared with the tolerant import
/// reader.

/// Drop a staged sibling file, reporting instead of swallowing a failure: a
/// stranded `*.tmp`/`*_new` is recoverable on its own, but only if the operator
/// can see that the cleanup failed.
pub fn anvil_discard_staged(path: &std::path::Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => eprintln!("anvil: cannot remove staged {}: {e}", path.display()),
    }
}

/// `path.tmp` -> `path`, fsynced before the rename — the same discipline
/// `write_world_file` uses for the v2 save, minus its backup generations.
pub fn anvil_atomic_write(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    let _write = codec_atomic_lock();
    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp_name);
    {
        let mut f = std::fs::File::create(&tmp)
            .map_err(|e| format!("cannot create {}: {e}", tmp.display()))?;
        if let Err(e) = f.write_all(bytes).and_then(|_| f.sync_all()) {
            drop(f);
            anvil_discard_staged(&tmp);
            return Err(format!("cannot write {}: {e}", tmp.display()));
        }
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        anvil_discard_staged(&tmp);
        format!(
            "cannot rename {} over {}: {e}",
            tmp.display(),
            path.display()
        )
    })?;
    // Pin the directory entry too: without it a crash can roll the rename back
    // even though every staged byte was fsynced first.
    anvil_sync_parent_dir_core(path);
    Ok(())
}

/// Append one `len | compression | payload` record to a region body, padded to
/// the next sector; returns its start sector.
pub fn anvil_region_record(body: &mut Vec<u8>, len: u32, compression: u8, payload: &[u8]) -> usize {
    let offset = 2 + body.len() / ANVIL_SECTOR;
    body.extend_from_slice(&len.to_be_bytes());
    body.push(compression);
    body.extend_from_slice(payload);
    body.resize(body.len().div_ceil(ANVIL_SECTOR) * ANVIL_SECTOR, 0);
    offset
}

/// Point one chunk slot at `offset`/`sectors` and stamp its record time.
pub fn anvil_region_locate(
    locations: &mut [u8; ANVIL_SECTOR],
    timestamps: &mut [u8; ANVIL_SECTOR],
    cx: i32,
    cz: i32,
    offset: usize,
    sectors: u8,
    timestamp: u32,
) {
    let slot = ((cx & 31) + (cz & 31) * 32) as usize;
    let offset = (offset as u32).to_be_bytes();
    locations[slot * 4..slot * 4 + 3].copy_from_slice(&offset[1..]);
    locations[slot * 4 + 3] = sectors;
    timestamps[slot * 4..slot * 4 + 4].copy_from_slice(&timestamp.to_be_bytes());
}

