// SPDX-License-Identifier: LGPL-3.0-or-later
//! Wave A2: Production opt-in `MGP2` capability negotiation & `CKH1` chunk hash/delta sync.
//!
//! Pure Vanilla 1.21.1 (Protocol 767) is ALWAYS the default (`MEGU_MGP2` unset/0).
//! When an operator opts in (`MEGU_MGP2=1`) AND a Megu client advertises
//! `megu:chunk_diff_v2` on `minecraft:register` plus a valid `WireEnvelope` `MGP2`
//! hello with matching `worldgen_epoch_hash`, the server activates MGP2 for that
//! connection only and answers `megu:chunk_hash_sync_v1` (`CKH1`) requests with
//! compact `ServerChunkMatch` / `ServerChunkDelta` / `ServerRequestFull` frames.
//! Vanilla clients never register MGP2 and never receive a single MGP2/CKH1 byte.

use super::*;
use megu_proto::chunk_hash_sync::{
    chunk_merkle_hash, decode_ckh1, encode_ckh1, plan_chunk_sync, section_state_hash,
    ChunkBlockDelta, ChunkDeltaProvider, ChunkHashSyncPacket, ServerChunk,
    CHUNK_HASH_SYNC_CHANNEL,
};
use megu_proto::mgp2_negotiation::{
    encode_mgp2_hello, negotiate_mgp2, Mgp2Features, Mgp2Policy, NegotiationOutcome,
    DEFAULT_MAX_FRAMES_PER_SEC, MGP2_CHANNEL_CHUNK_DIFF, MGP2_HELLO_SPEC,
};

pub(crate) const MGP2_WORLDGEN_EPOCH: &str = "megu-1.21.1-v1";
const MGP2_MAX_SESSIONS: usize = 4096;
const MGP2_HASH_CACHE_CAP: usize = 4096;
const MGP2_MAX_DELTA_EDITS: usize = 1024;
const MGP2_SECTION_BLOCKS: usize = 4096;

/// Observable MGP2 / CKH1 runtime telemetry counters (no silent fallbacks).
pub(crate) static MGP2_SESSIONS_NEGOTIATED: AtomicU64 = AtomicU64::new(0);
pub(crate) static MGP2_FALLBACKS_VANILLA: AtomicU64 = AtomicU64::new(0);
pub(crate) static MGP2_CKH1_CHUNKS_MATCHED: AtomicU64 = AtomicU64::new(0);
pub(crate) static MGP2_CKH1_CHUNKS_DELTA: AtomicU64 = AtomicU64::new(0);
pub(crate) static MGP2_CKH1_CHUNKS_FULL: AtomicU64 = AtomicU64::new(0);
pub(crate) static MGP2_CKH1_WIRE_BYTES_SENT: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
struct Mgp2PeerState {
    register_bytes: Vec<u8>,
    active_features: Mgp2Features,
    control_frames_window: u16,
    window_start: Instant,
}

impl Default for Mgp2PeerState {
    fn default() -> Self {
        Self {
            register_bytes: Vec::new(),
            active_features: Mgp2Features::NONE,
            control_frames_window: 0,
            window_start: Instant::now(),
        }
    }
}

#[derive(Clone, Debug)]
struct CachedChunkSnapshot {
    version: u64,
    server_chunk: ServerChunk,
    hash: [u8; 32],
    prev_hash: Option<[u8; 32]>,
    prev_sections: Option<BTreeMap<i16, Vec<u32>>>,
}

fn mgp2_peers() -> &'static Mutex<HashMap<i32, Mgp2PeerState>> {
    static PEERS: OnceLock<Mutex<HashMap<i32, Mgp2PeerState>>> = OnceLock::new();
    PEERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn mgp2_chunk_cache() -> &'static Mutex<HashMap<(DimId, i32, i32), CachedChunkSnapshot>> {
    static CACHE: OnceLock<Mutex<HashMap<(DimId, i32, i32), CachedChunkSnapshot>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn mgp2_policy_override() -> &'static Mutex<Option<Mgp2Policy>> {
    static OVERRIDE: OnceLock<Mutex<Option<Mgp2Policy>>> = OnceLock::new();
    OVERRIDE.get_or_init(|| Mutex::new(None))
}

/// Set or clear a programmatic runtime `MGP2` policy override (operator config / tests).
pub(crate) fn mgp2_set_policy_override(policy: Option<Mgp2Policy>) {
    *mgp2_policy_override().lock_unpoison() = policy;
}

/// Active server MGP2 policy: Pure Vanilla 767 OFF unless explicitly opted in
/// via runtime policy override or `MEGU_MGP2=1`.
pub(crate) fn mgp2_active_policy() -> Mgp2Policy {
    if let Some(p) = *mgp2_policy_override().lock_unpoison() {
        return p;
    }
    let enabled = std::env::var("MEGU_MGP2")
        .map(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "on"))
        .unwrap_or(false);
    if !enabled {
        return Mgp2Policy::default();
    }
    Mgp2Policy {
        enabled: true,
        allowed_features: Mgp2Features::ALL,
        protocol_version: MGP2_HELLO_SPEC.schema_version,
        max_frames_per_sec: DEFAULT_MAX_FRAMES_PER_SEC,
    }
}

/// Deterministic 8-byte worldgen epoch digest derived from `(MGP2_WORLDGEN_EPOCH, WORLD_SEED)`.
pub(crate) fn mgp2_worldgen_epoch_hash() -> [u8; 8] {
    let seed = WORLD_SEED.load(Ordering::Relaxed);
    let mut input = Vec::with_capacity(MGP2_WORLDGEN_EPOCH.len() + 8);
    input.extend_from_slice(MGP2_WORLDGEN_EPOCH.as_bytes());
    input.extend_from_slice(&seed.to_be_bytes());
    let digest = megu_core::crypto::sha256(&input);
    let mut out = [0u8; 8];
    out.copy_from_slice(&digest[..8]);
    out
}

/// Drop per-connection MGP2 state when a peer disconnects.
pub(crate) fn mgp2_session_forget(eid: i32) {
    mgp2_peers().lock_unpoison().remove(&eid);
}

/// Active negotiated MGP2 feature mask for `eid` (`NONE` for vanilla peers).
pub(crate) fn mgp2_peer_features(eid: i32) -> Mgp2Features {
    mgp2_peers()
        .lock_unpoison()
        .get(&eid)
        .map(|s| s.active_features)
        .unwrap_or(Mgp2Features::NONE)
}

/// Record a peer's `minecraft:register` channel list so a subsequent `MGP2` hello
/// can validate that the peer actually declared the matching channels.
pub(crate) fn mgp2_on_register(client: &Client, payload: &[u8]) {
    if !mgp2_active_policy().enabled {
        return;
    }
    let mut peers = mgp2_peers().lock_unpoison();
    if !peers.contains_key(&client.eid) && peers.len() >= MGP2_MAX_SESSIONS {
        return;
    }
    let entry = peers.entry(client.eid).or_default();
    if !entry.register_bytes.is_empty() && !payload.is_empty() {
        entry.register_bytes.push(0);
    }
    let cap = 2048usize.saturating_sub(entry.register_bytes.len());
    entry
        .register_bytes
        .extend_from_slice(&payload[..payload.len().min(cap)]);
}

fn send_s2c_custom_payload(client: &Client, channel: &str, payload: &[u8]) {
    let mut out = Vec::with_capacity(channel.len() + payload.len() + 8);
    write_str(&mut out, channel);
    out.extend_from_slice(payload);
    let _ = send_packet(&mut client.sock.lock_unpoison(), 0x19, out);
}

/// Handle an untrusted C2S `MGP2` hello frame on `megu:chunk_diff_v2`.
/// Fails closed to Pure Vanilla 767 (sending zero bytes) on policy OFF, invalid
/// envelope/CRC, epoch mismatch, or rate-limit overflow.
pub(crate) fn mgp2_hello_c2s(client: &Client, payload: &[u8]) {
    let policy = mgp2_active_policy();
    if !policy.enabled {
        MGP2_FALLBACKS_VANILLA.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let (register_bytes, frames_in_window) = {
        let mut peers = mgp2_peers().lock_unpoison();
        if !peers.contains_key(&client.eid) && peers.len() >= MGP2_MAX_SESSIONS {
            MGP2_FALLBACKS_VANILLA.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let state = peers.entry(client.eid).or_default();
        if state.window_start.elapsed() >= Duration::from_secs(1) {
            state.window_start = Instant::now();
            state.control_frames_window = 0;
        }
        state.control_frames_window = state.control_frames_window.saturating_add(1);
        (state.register_bytes.clone(), state.control_frames_window)
    };

    let epoch_hash = mgp2_worldgen_epoch_hash();
    let outcome = negotiate_mgp2(
        policy,
        &register_bytes,
        Some(payload),
        epoch_hash,
        u32::from(frames_in_window),
    );
    match outcome {
        NegotiationOutcome::Active { features, .. } => {
            if let Some(state) = mgp2_peers().lock_unpoison().get_mut(&client.eid) {
                state.active_features = features;
            }
            MGP2_SESSIONS_NEGOTIATED.fetch_add(1, Ordering::Relaxed);
            // Echo channel registration + server MGP2 hello with our authoritative epoch hash.
            send_s2c_custom_payload(client, "minecraft:register", MGP2_CHANNEL_CHUNK_DIFF.as_bytes());
            if let Ok(hello) =
                encode_mgp2_hello(MGP2_HELLO_SPEC.schema_version, features, epoch_hash)
            {
                send_s2c_custom_payload(client, MGP2_CHANNEL_CHUNK_DIFF, &hello);
            }
        }
        NegotiationOutcome::PureVanilla767 { .. } => {
            if let Some(state) = mgp2_peers().lock_unpoison().get_mut(&client.eid) {
                state.active_features = Mgp2Features::NONE;
            }
            MGP2_FALLBACKS_VANILLA.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Build a canonical `ServerChunk` from the live `world()` sparse overlay for `(dim, cx, cz)`.
/// Only sections carrying non-zero block states are materialized, keeping hashing O(edited sections).
pub(crate) fn snapshot_live_server_chunk(dim: DimId, cx: i32, cz: i32) -> (ServerChunk, [u8; 32]) {
    let ver = chunk_version_dim(dim, cx, cz);
    {
        let cache = mgp2_chunk_cache().lock_unpoison();
        if let Some(hit) = cache.get(&(dim, cx, cz)) {
            if hit.version == ver {
                return (hit.server_chunk.clone(), hit.hash);
            }
        }
    }

    let mut sections: BTreeMap<i16, Vec<u32>> = BTreeMap::new();
    let overlay_snap = world().snapshot();
    if let Some(chunk_map) = overlay_snap.get(&(dim, cx, cz)) {
        for (&idx, &state) in chunk_map {
            let y_local = (idx >> 8) as i32;
            let world_y = y_local + MIN_Y;
            let sec_y = world_y.div_euclid(16) as i16;
            let ly = world_y.rem_euclid(16) as usize;
            let lx = (idx & 15) as usize;
            let lz = ((idx >> 4) & 15) as usize;
            let local = (ly << 8) | (lz << 4) | lx;
            let buf = sections
                .entry(sec_y)
                .or_insert_with(|| vec![0u32; MGP2_SECTION_BLOCKS]);
            buf[local] = state;
        }
    }
    let section_hashes: Vec<[u8; 32]> = sections
        .values()
        .map(|states| section_state_hash(states))
        .collect();
    let hash = chunk_merkle_hash(MGP2_WORLDGEN_EPOCH, dim.raw() as i32, cx, cz, &section_hashes);
    let server_chunk = ServerChunk { cx, cz, sections };

    let mut cache = mgp2_chunk_cache().lock_unpoison();
    if !cache.contains_key(&(dim, cx, cz)) && cache.len() >= MGP2_HASH_CACHE_CAP {
        if let Some(&evict_key) = cache.keys().next() {
            cache.remove(&evict_key);
        }
    }
    let (prev_hash, prev_sections) = cache
        .get(&(dim, cx, cz))
        .map(|old| (Some(old.hash), Some(old.server_chunk.sections.clone())))
        .unwrap_or((None, None));
    cache.insert(
        (dim, cx, cz),
        CachedChunkSnapshot {
            version: ver,
            server_chunk: server_chunk.clone(),
            hash,
            prev_hash,
            prev_sections,
        },
    );
    (server_chunk, hash)
}

struct LiveCacheDeltaProvider<'a> {
    dim: DimId,
    cache: &'a HashMap<(DimId, i32, i32), CachedChunkSnapshot>,
}

impl ChunkDeltaProvider for LiveCacheDeltaProvider<'_> {
    fn delta_from(
        &self,
        _dim_id: i32,
        cx: i32,
        cz: i32,
        base_hash: &[u8; 32],
        new_hash: &[u8; 32],
    ) -> Option<Vec<ChunkBlockDelta>> {
        let entry = self.cache.get(&(self.dim, cx, cz))?;
        if &entry.hash != new_hash || entry.prev_hash.as_ref() != Some(base_hash) {
            return None;
        }
        let prev = entry.prev_sections.as_ref()?;
        let mut sec_keys: BTreeSet<i16> = prev.keys().copied().collect();
        sec_keys.extend(entry.server_chunk.sections.keys().copied());
        let mut edits = Vec::new();
        for sy in sec_keys {
            let old_s = prev.get(&sy);
            let new_s = entry.server_chunk.sections.get(&sy);
            for local_idx in 0..MGP2_SECTION_BLOCKS {
                let o = old_s.map_or(0, |v| v[local_idx]);
                let n = new_s.map_or(0, |v| v[local_idx]);
                if o != n {
                    edits.push(ChunkBlockDelta {
                        section_y: sy,
                        local_idx: local_idx as u16,
                        new_state: n,
                    });
                    if edits.len() > MGP2_MAX_DELTA_EDITS {
                        return None;
                    }
                }
            }
        }
        Some(edits)
    }
}

/// Handle `megu:chunk_hash_sync_v1` (`CKH1`) C2S frames when the peer has
/// negotiated `Mgp2Features::CHUNK_DIFF`. Returns `true` if handled via MGP2.
pub(crate) fn mgp2_try_handle_ckh1_c2s(client: &Client, payload: &[u8]) -> bool {
    if !mgp2_peer_features(client.eid).contains(Mgp2Features::CHUNK_DIFF) {
        return false;
    }
    let pkt = match decode_ckh1(payload) {
        Ok(p @ ChunkHashSyncPacket::ClientHaveHashes { .. }) => p,
        Ok(_) | Err(_) => return false,
    };
    let ChunkHashSyncPacket::ClientHaveHashes {
        dim_id,
        ref entries,
        ..
    } = pkt
    else {
        return false;
    };
    let dim = DimId::from_raw(dim_id.max(0) as u32);
    let mut coords: Vec<(i32, i32)> = entries.iter().map(|e| (e.cx, e.cz)).collect();
    coords.sort_unstable();
    coords.dedup();
    let server_chunks: Vec<ServerChunk> = coords
        .iter()
        .map(|&(cx, cz)| snapshot_live_server_chunk(dim, cx, cz).0)
        .collect();

    let responses = {
        let cache = mgp2_chunk_cache().lock_unpoison();
        let provider = LiveCacheDeltaProvider { dim, cache: &cache };
        match plan_chunk_sync(
            &pkt,
            MGP2_WORLDGEN_EPOCH,
            dim_id,
            &server_chunks,
            Some(&provider),
            MGP2_MAX_DELTA_EDITS,
        ) {
            Ok(r) => r,
            Err(_) => return false,
        }
    };

    for resp in responses {
        match &resp {
            ChunkHashSyncPacket::ServerChunkMatch { chunks, .. } => {
                MGP2_CKH1_CHUNKS_MATCHED.fetch_add(chunks.len() as u64, Ordering::Relaxed);
            }
            ChunkHashSyncPacket::ServerChunkDelta { .. } => {
                MGP2_CKH1_CHUNKS_DELTA.fetch_add(1, Ordering::Relaxed);
            }
            ChunkHashSyncPacket::ServerRequestFull { chunks, .. } => {
                MGP2_CKH1_CHUNKS_FULL.fetch_add(chunks.len() as u64, Ordering::Relaxed);
            }
            ChunkHashSyncPacket::ClientHaveHashes { .. } => {}
        }
        if let Ok(wire) = encode_ckh1(&resp) {
            MGP2_CKH1_WIRE_BYTES_SENT.fetch_add(wire.len() as u64, Ordering::Relaxed);
            send_s2c_custom_payload(client, CHUNK_HASH_SYNC_CHANNEL, &wire);
        }
    }
    true
}

#[cfg(test)]
mod mgp2_protocol_tests {
    use super::*;
    use megu_proto::chunk_hash_sync::{apply_verified_chunk_delta, ChunkHashEntry, FullSyncReason};
    use megu_proto::mgp2_negotiation::decode_mgp2_hello;

    fn c2s_custom_body(channel: &str, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        write_str(&mut out, channel);
        out.extend_from_slice(payload);
        out
    }

    fn drain_s2c_custom_payloads(stream: &mut std::net::TcpStream) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        let deadline = Instant::now() + Duration::from_millis(120);
        let _ = stream.set_read_timeout(Some(Duration::from_millis(120)));
        while let Some((pid, body)) = read_packet(stream, deadline) {
            if pid == 0x19 {
                let mut sl = body.as_slice();
                if let Some(len) = read_protocol_i32(&mut sl).and_then(|n| usize::try_from(n).ok())
                {
                    if len <= sl.len() {
                        let (ch, pl) = sl.split_at(len);
                        if let Ok(ch_s) = std::str::from_utf8(ch) {
                            out.push((ch_s.to_owned(), pl.to_vec()));
                        }
                    }
                }
            }
        }
        out
    }

    #[test]
    fn mgp2_vanilla_767_default_sends_zero_mgp2_frames() {
        mgp2_set_policy_override(Some(Mgp2Policy::default()));
        let (client, mut rx) = effect_tests::client_pair();
        let hello = encode_mgp2_hello(
            MGP2_HELLO_SPEC.schema_version,
            Mgp2Features::ALL,
            mgp2_worldgen_epoch_hash(),
        )
        .unwrap();
        custom_payload_c2s(
            &client,
            &c2s_custom_body("minecraft:register", MGP2_CHANNEL_CHUNK_DIFF.as_bytes()),
        );
        custom_payload_c2s(&client, &c2s_custom_body(MGP2_CHANNEL_CHUNK_DIFF, &hello));
        assert_eq!(mgp2_peer_features(client.eid), Mgp2Features::NONE);
        assert!(
            drain_s2c_custom_payloads(&mut rx).is_empty(),
            "Pure Vanilla 767 default must emit 0 MGP2 frames"
        );
        mgp2_session_forget(client.eid);
        mgp2_set_policy_override(None);
    }

    #[test]
    fn mgp2_opt_in_handshake_and_ckh1_hash_match_delta_e2e() {
        mgp2_set_policy_override(Some(Mgp2Policy {
            enabled: true,
            allowed_features: Mgp2Features::ALL,
            protocol_version: MGP2_HELLO_SPEC.schema_version,
            max_frames_per_sec: DEFAULT_MAX_FRAMES_PER_SEC,
        }));
        let (client, mut rx) = effect_tests::client_pair();
        let epoch_hash = mgp2_worldgen_epoch_hash();

        // 1. Live socket handshake: minecraft:register + MGP2 hello.
        let reg = format!("{MGP2_CHANNEL_CHUNK_DIFF}\0{CHUNK_HASH_SYNC_CHANNEL}");
        custom_payload_c2s(&client, &c2s_custom_body("minecraft:register", reg.as_bytes()));
        let hello =
            encode_mgp2_hello(MGP2_HELLO_SPEC.schema_version, Mgp2Features::ALL, epoch_hash)
                .unwrap();
        custom_payload_c2s(&client, &c2s_custom_body(MGP2_CHANNEL_CHUNK_DIFF, &hello));
        assert!(mgp2_peer_features(client.eid).contains(Mgp2Features::CHUNK_DIFF));

        let handshake_frames = drain_s2c_custom_payloads(&mut rx);
        assert!(
            handshake_frames.iter().any(|(ch, pl)| {
                ch == MGP2_CHANNEL_CHUNK_DIFF
                    && decode_mgp2_hello(pl)
                        .is_ok_and(|(v, f, h)| v == 1 && f.contains(Mgp2Features::CHUNK_DIFF) && h == epoch_hash)
            }),
            "server must answer opt-in MGP2 handshake with valid signed MGP2 hello"
        );

        // 2. Seed a clean test chunk in End dim far from default spawns.
        let dim = DimId::End;
        let (cx, cz) = (312, -217);
        set_block_dim(dim, cx * 16 + 3, 64, cz * 16 + 5, 1);
        let (chunk_v1, hash_v1) = snapshot_live_server_chunk(dim, cx, cz);

        // 3. Client sends CKH1 ClientHaveHashes with matching hash -> ServerChunkMatch (~20B!).
        let have_match = encode_ckh1(&ChunkHashSyncPacket::ClientHaveHashes {
            worldgen_epoch: MGP2_WORLDGEN_EPOCH.to_owned(),
            dim_id: dim.raw() as i32,
            entries: vec![ChunkHashEntry {
                cx,
                cz,
                hash: hash_v1,
            }],
        })
        .unwrap();
        custom_payload_c2s(&client, &c2s_custom_body(CHUNK_HASH_SYNC_CHANNEL, &have_match));
        let match_frames = drain_s2c_custom_payloads(&mut rx);
        assert_eq!(match_frames.len(), 1);
        assert_eq!(match_frames[0].0, CHUNK_HASH_SYNC_CHANNEL);
        assert!(
            match_frames[0].1.len() <= 32,
            "ServerChunkMatch must be compact (got {} bytes)",
            match_frames[0].1.len()
        );
        assert_eq!(
            decode_ckh1(&match_frames[0].1).unwrap(),
            ChunkHashSyncPacket::ServerChunkMatch {
                dim_id: dim.raw() as i32,
                chunks: vec![(cx, cz)],
            }
        );

        // 4. Mutate 1 block in the chunk -> server computes sparse ServerChunkDelta!
        set_block_dim(dim, cx * 16 + 4, 65, cz * 16 + 6, 4);
        let (_chunk_v2, hash_v2) = snapshot_live_server_chunk(dim, cx, cz);
        assert_ne!(hash_v1, hash_v2);
        custom_payload_c2s(&client, &c2s_custom_body(CHUNK_HASH_SYNC_CHANNEL, &have_match));
        let delta_frames = drain_s2c_custom_payloads(&mut rx);
        assert_eq!(delta_frames.len(), 1);
        let delta_pkt = decode_ckh1(&delta_frames[0].1).unwrap();
        let mut client_sections = chunk_v1.sections.clone();
        apply_verified_chunk_delta(MGP2_WORLDGEN_EPOCH, &delta_pkt, &mut client_sections)
            .expect("client must apply verified CKH1 delta cleanly");
        let applied_hashes: Vec<[u8; 32]> = client_sections
            .values()
            .map(|states| section_state_hash(states))
            .collect();
        let applied_hash =
            chunk_merkle_hash(MGP2_WORLDGEN_EPOCH, dim.raw() as i32, cx, cz, &applied_hashes);
        assert_eq!(applied_hash, hash_v2);

        // 5. Wrong epoch fails closed to ServerRequestFull(EpochMismatch).
        let wrong_epoch = encode_ckh1(&ChunkHashSyncPacket::ClientHaveHashes {
            worldgen_epoch: "stale-epoch".to_owned(),
            dim_id: dim.raw() as i32,
            entries: vec![ChunkHashEntry {
                cx,
                cz,
                hash: hash_v2,
            }],
        })
        .unwrap();
        custom_payload_c2s(&client, &c2s_custom_body(CHUNK_HASH_SYNC_CHANNEL, &wrong_epoch));
        let full_frames = drain_s2c_custom_payloads(&mut rx);
        assert_eq!(
            decode_ckh1(&full_frames[0].1).unwrap(),
            ChunkHashSyncPacket::ServerRequestFull {
                dim_id: dim.raw() as i32,
                chunks: vec![(cx, cz)],
                reason: FullSyncReason::EpochMismatch,
            }
        );

        mgp2_session_forget(client.eid);
        mgp2_set_policy_override(None);
    }
}
