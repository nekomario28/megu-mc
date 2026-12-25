// SPDX-License-Identifier: LGPL-3.0-or-later

/// Read a pre-play packet only after charging it against the connection's
/// packet budget. Rejected packets are consumed and skipped; a sustained flood
/// ends the connection through the same two-second policy as play traffic.
fn read_preplay_frame(
    s: &mut TcpStream,
    deadline: Instant,
    compression: Option<usize>,
    rate: &mut connection_limits::PacketRateLimit,
) -> Option<(i64, Vec<u8>)> {
    read_preplay_frame_with_legacy(s, deadline, compression, rate, false)
}

fn read_preplay_frame_with_legacy(
    s: &mut TcpStream,
    deadline: Instant,
    compression: Option<usize>,
    rate: &mut connection_limits::PacketRateLimit,
    allow_legacy_ping: bool,
) -> Option<(i64, Vec<u8>)> {
    loop {
        let packet = if allow_legacy_ping {
            read_login_frame_cap(
                s,
                deadline,
                compression,
                connection_limits::MAX_PRELOGIN_FRAME_BYTES,
                true,
            )?
        } else {
            read_login_frame(s, deadline, compression)?
        };
        let now = Instant::now();
        if rate.allow(now) {
            return Some(packet);
        }
        if rate.should_disconnect(now) {
            return None;
        }
    }
}

fn read_login_frame(
    s: &mut TcpStream,
    deadline: Instant,
    compression: Option<usize>,
) -> Option<(i64, Vec<u8>)> {
    read_login_frame_cap(s, deadline, compression, connection_limits::MAX_PRELOGIN_FRAME_BYTES, false)
}

fn read_login_frame_cap(
    s: &mut TcpStream,
    deadline: Instant,
    compression: Option<usize>,
    max_login_frame: usize,
    allow_legacy_ping: bool,
) -> Option<(i64, Vec<u8>)> {
    let mut len = 0u64;
    let mut done = false;
    for i in 0..5 {
        let mut b = [0u8; 1];
        read_before(s, &mut b, deadline)?;
        // Legacy Server List Ping (0xFE): raw unframed byte starting Beta 1.8 /
        // 1.4-1.5 / 1.6 status queries before any VarInt length prefix. Valid
        // ONLY on the initial handshake byte, never on framed packets whose
        // VarInt length happens to start with 0xfe (len % 128 == 126, len >= 128).
        if allow_legacy_ping && i == 0 && b[0] == 0xfe && compression.is_none() {
            let prev = s.read_timeout().ok().flatten();
            let _ = s.set_read_timeout(Some(Duration::from_millis(50)));
            let mut tail = [0u8; 64];
            let n = s.read(&mut tail).unwrap_or(0);
            let _ = s.set_read_timeout(prev);
            return Some((0xfe, tail[..n].to_vec()));
        }
        len |= ((b[0] & 0x7f) as u64) << (7 * i);
        if b[0] & 0x80 == 0 {
            done = true;
            break;
        }
    }
    // Pre-play packets are small; reject large declared allocations.
    if !done || len == 0 || len > max_login_frame as u64 {
        let _ = s.shutdown(std::net::Shutdown::Both);
        return None;
    }
    let mut body = vec![0u8; len as usize];
    read_before(s, &mut body, deadline)?;
    decode_packet(body, compression, max_login_frame)
}

fn decode_packet(
    body: Vec<u8>,
    compression: Option<usize>,
    max_size: usize,
) -> Option<(i64, Vec<u8>)> {
    let body = match compression {
        Some(threshold) => {
            connection_limits::decode_compressed_frame(&body, threshold, max_size).ok()?
        }
        None => body,
    };
    let mut payload = body.as_slice();
    let id = read_protocol_i32(&mut payload)?;
    (id >= 0).then(|| (i64::from(id), payload.to_vec()))
}

/// The ceiling an *inflated* play frame may occupy, from `/megu policy set
/// max_frame_mib <2..=8>` — vanilla's CompressionDecoder absolute maximum.
/// The wire prefix still cannot describe more than
/// vanilla's three-byte VarInt bound — this governs the decompressed payload
/// only, so raising it admits modded frames whose compressed bodies stay
/// small. The default `2` lands exactly on `ingress_guard::MAX_PLAY_FRAME`.
fn live_play_frame_bound() -> usize {
    ((live_server_policy()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .max_frame_mib as usize)
        << 20)
        - 1
}
// Buffered frame reader for the consume loop: a mid-frame timeout must NOT
// drop already-read bytes. Dropped length bytes desync the stream -> garbage
// length fields -> repeated <=16MiB allocs -> allocator arena churn -> the OOM.
struct RxBuf {
    buf: std::collections::VecDeque<u8>,
    compression: Option<usize>,
}
enum RxOut {
    Closed,
    Idle,
    Frame(i64, Vec<u8>),
}
impl RxBuf {
    fn new(compression: Option<usize>) -> Self {
        RxBuf {
            buf: std::collections::VecDeque::new(),
            compression,
        }
    }
    fn try_frame(&mut self) -> Option<Option<RxOut>> {
        let n = self.buf.len();
        let mut len = 0i64;
        let mut i = 0usize;
        loop {
            if i >= n {
                return Some(None);
            }
            let b = self.buf[i];
            len |= ((b & 0x7f) as i64) << (7 * i);
            i += 1;
            if b & 0x80 == 0 {
                break;
            }
            if i == 3 {
                return None;
            }
        }
        // vanilla's Varint21FrameDecoder bound: a three-byte length prefix cannot
        // describe more, so a larger frame is not something a 1.21.1 client sends.
        if len == 0 || len as usize > ingress_guard::MAX_PLAY_FRAME {
            return None;
        }
        let total = i + len as usize;
        if n < total {
            return Some(None);
        }
        let body: Vec<u8> = self
            .buf
            .iter()
            .skip(i)
            .take(len as usize)
            .copied()
            .collect();
        self.buf.drain(..total);
        let (id, payload) = decode_packet(body, self.compression, live_play_frame_bound())?;
        Some(Some(RxOut::Frame(id, payload)))
    }
    fn next(&mut self, s: &mut TcpStream) -> RxOut {
        match self.try_frame() {
            None => {
                let _ = s.shutdown(std::net::Shutdown::Both);
                return RxOut::Closed;
            }
            Some(Some(f)) => return f,
            Some(None) => {}
        }
        let mut tmp = [0u8; 8192];
        match s.read(&mut tmp) {
            Ok(0) => RxOut::Closed,
            Ok(n) => {
                if let Some(cipher) = conn_cipher(s) {
                    cipher.rx.lock().unwrap_or_else(|e| e.into_inner()).decrypt(&mut tmp[..n]);
                }
                self.buf.extend(&tmp[..n]);
                match self.try_frame() {
                    Some(frame) => frame.unwrap_or(RxOut::Idle),
                    None => {
                        let _ = s.shutdown(std::net::Shutdown::Both);
                        RxOut::Closed
                    }
                }
            }
            Err(ref e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                RxOut::Idle
            }
            Err(_) => RxOut::Closed,
        }
    }
}
#[cfg(unix)]
fn socket_key(socket: &TcpStream) -> u64 {
    use std::os::fd::AsRawFd;
    socket.as_raw_fd() as u64
}

#[cfg(windows)]
fn socket_key(socket: &TcpStream) -> u64 {
    use std::os::windows::io::AsRawSocket;
    socket.as_raw_socket() as u64
}

#[derive(Default)]
struct SocketWireState {
    compression: Option<usize>,
    play: Option<PlayWireState>,
    cipher: Option<Arc<ConnCipher>>,
    tx_queue: Option<Arc<connection_limits::ClientTxQueue>>,
    tx_writer: Option<std::thread::JoinHandle<()>>,
}

/// The AES-128-CFB8 pair one online-mode connection runs under. Registered per
/// socket fd like the rest of `SocketWireState`: the login socket and the
/// `try_clone`d play writer are two fds pointing at one `Arc`, so bytes either
/// side writes advance a single keystream — matching Java's single cipher pair.
struct ConnCipher {
    rx: Mutex<Aes128Cfb8>,
    tx: Mutex<Aes128Cfb8>,
}

/// The connection's cipher if encryption was negotiated on this socket, else
/// `None` — one map lookup per socket call, on top of the lookup `send_packet`
/// already performs.
fn conn_cipher(s: &TcpStream) -> Option<Arc<ConnCipher>> {
    let state = wire_state(socket_key(s))?;
    let cipher = state.lock().unwrap_or_else(|e| e.into_inner()).cipher.clone();
    cipher
}

/// Arm encryption on `s`'s wire entry with the negotiated shared secret. Called
/// the moment the Encryption Response verifies: every later byte crossing the
/// read/write paths below is en- or decrypted through `conn_cipher`.
fn enable_conn_encryption(s: &TcpStream, secret: &[u8; 16]) {
    let cipher = Arc::new(ConnCipher {
        rx: Mutex::new(Aes128Cfb8::new(secret, secret)),
        tx: Mutex::new(Aes128Cfb8::new(secret, secret)),
    });
    let state = wire_state_or_insert(socket_key(s));
    state.lock().unwrap_or_else(|e| e.into_inner()).cipher = Some(cipher);
}

#[derive(Default)]
struct PlayWireState {
    poses: HashMap<i32, TrackedWirePose>,
    chunk_delivery: connection_limits::ChunkDelivery,
    /// The chunk centre this connection's client was last told through
    /// `ClientboundSetChunkCacheCenterPacket` (`0x54`). Vanilla `ChunkMap.move`
    /// announces the section the player landed on, once; every Megu delivery
    /// pass runs the same check through
    /// [`announce_chunk_cache_center`] against this record instead of
    /// re-deriving "did the centre move?" per call site.
    chunk_center: Option<(i32, i32)>,
}

struct TrackedWirePose {
    pose: EntityWirePose,
    interval: u64,
    last_sent_tick: Option<u64>,
    /// Evaluations since the last absolute sync; vanilla teleports past 400.
    delay: u16,
    /// Evaluations while tracked; every 60th forces a position emit.
    tick_count: u64,
}

#[derive(Clone, Copy, PartialEq)]
struct EntityWirePose {
    pos: [f64; 3],
    yaw: u8,
    pitch: u8,
    on_ground: Option<bool>,
}

impl EntityWirePose {
    fn read(fields: &[u8], spawn: bool) -> Option<Self> {
        let pos = [
            f64::from_be_bytes(fields.get(..8)?.try_into().ok()?),
            f64::from_be_bytes(fields.get(8..16)?.try_into().ok()?),
            f64::from_be_bytes(fields.get(16..24)?.try_into().ok()?),
        ];
        let [a, b, tail] = fields.get(24..27)?.try_into().ok()?;
        let (yaw, pitch, on_ground) = if spawn {
            (b, a, None)
        } else {
            (a, b, Some(tail != 0))
        };
        Some(Self {
            pos,
            yaw,
            pitch,
            on_ground,
        })
    }

}

impl PlayWireState {
    fn remember_spawn(&mut self, mut payload: &[u8]) {
        let Some(eid) = read_protocol_i32(&mut payload) else {
            return;
        };
        let Some(mut fields) = payload.get(16..) else {
            return; // UUID
        };
        let Some(etype) = read_protocol_i32(&mut fields) else {
            return;
        };
        let Some(pose) = EntityWirePose::read(fields, true) else {
            return;
        };
        let interval = entity_spec_by_id(i64::from(etype))
            .map_or(0, |spec| u64::from(entity_update_interval_ticks(spec.name)));
        self.poses.insert(
            eid,
            TrackedWirePose {
                pose,
                interval,
                last_sent_tick: None,
                delay: 0,
                tick_count: 0,
            },
        );
    }

    fn update_packet(&mut self, id: &mut i64, payload: &mut Vec<u8>, tick: u64) -> bool {
        let mut fields = payload.as_slice();
        match *id {
            0x70 => {
                let Some(eid) = read_protocol_i32(&mut fields) else {
                    return true;
                };
                let Some(previous) = self.poses.get_mut(&eid) else {
                    return true;
                };
                let Some(next) = EntityWirePose::read(fields, false) else {
                    return true;
                };
                // These producers also send teleports and impulse-driven movement.
                // Only a repeat of the last sent pose is safe to pace by type here.
                if previous.pose == next
                    && previous
                        .last_sent_tick
                        .is_some_and(|sent| tick.wrapping_sub(sent) < previous.interval)
                {
                    return false;
                }
                previous.delay = previous.delay.saturating_add(1);
                previous.tick_count = previous.tick_count.saturating_add(1);
                // Vanilla 1.21.1 ServerEntity#sendChanges: an absolute teleport
                // heals an out-of-i16 delta, an on-ground flip, and more than
                // 400 evaluations without one. A spawn-seeded baseline carries
                // no on_ground, so it cannot "flip".
                let ground_flipped = next
                    .on_ground
                    .is_some_and(|n| previous.pose.on_ground.is_some_and(|g| g != n));
                let delta = match connection_limits::relative_move_delta(previous.pose.pos, next.pos) {
                    Some(delta) if previous.delay <= 400 && !ground_flipped => delta,
                    _ => {
                        previous.pose = next;
                        previous.delay = 0;
                        previous.last_sent_tick = Some(tick);
                        return true;
                    }
                };
                // Position "changed" past the vanilla constant or on the
                // 60th-evaluation forced resync (vanilla ServerEntity
                // tickCount); rotation on a quantized byte change.
                let len_sqr: f64 = (0..3).map(|i| {
                    let d = next.pos[i] - previous.pose.pos[i];
                    d * d
                }).sum();
                let pos_changed =
                    len_sqr >= 7.629_394_531_25e-6 || previous.tick_count % 60 == 0;
                let rot_changed =
                    (previous.pose.yaw, previous.pose.pitch) != (next.yaw, next.pitch);
                let grounded = next.on_ground.unwrap_or(false);
                (*id, *payload) = match (pos_changed, rot_changed) {
                    (true, true) => (
                        0x2f,
                        connection_limits::entity_relative_move(
                            eid,
                            delta,
                            Some((next.yaw, next.pitch)),
                            grounded,
                        ),
                    ),
                    (true, false) => (
                        0x2e,
                        connection_limits::entity_relative_move(eid, delta, None, grounded),
                    ),
                    (false, true) => (
                        0x30,
                        connection_limits::entity_rotation(
                            eid,
                            next.yaw,
                            next.pitch,
                            grounded,
                        ),
                    ),
                    // Unchanged: vanilla sends no movement packet this tick.
                    (false, false) => return false,
                };
                // Only fields the packet actually carried advance the
                // baseline; an unsent position stays outstanding against the
                // last-sent value (vanilla VecDeltaCodec semantics).
                if pos_changed {
                    previous.pose.pos = next.pos;
                }
                if rot_changed {
                    previous.pose.yaw = next.yaw;
                    previous.pose.pitch = next.pitch;
                }
                previous.pose.on_ground = next.on_ground;
                previous.last_sent_tick = Some(tick);
            }
            0x42 => {
                let Some(count) = read_protocol_i32(&mut fields) else {
                    return true;
                };
                for _ in 0..count {
                    let Some(eid) = read_protocol_i32(&mut fields) else {
                        return true;
                    };
                    self.poses.remove(&eid);
                }
            }
            0x47 => {
                self.poses.clear();
                self.chunk_delivery.reset_window();
                // The client accepted a respawn in a new dimension: its chunk
                // cache is empty again, so the centre has to be re-announced
                // even when the player lands in the chunk it came from.
                self.chunk_center = None;
            }
            _ => {}
        }
        true
    }
}

// Existing packet producers share TcpStream, including the cloned Play writer.
// Store framing against each owned handle until its owner drops, before the OS
// can reuse the handle. The registry lock is released before compression or I/O.
static SOCKET_WIRE: OnceLock<std::sync::RwLock<HashMap<u64, Arc<Mutex<SocketWireState>>>>> = OnceLock::new();

fn socket_wire() -> &'static std::sync::RwLock<HashMap<u64, Arc<Mutex<SocketWireState>>>> {
    SOCKET_WIRE.get_or_init(std::sync::RwLock::default)
}

fn wire_state(key: u64) -> Option<Arc<Mutex<SocketWireState>>> {
    SOCKET_WIRE.get()?.read().unwrap_or_else(|e| e.into_inner()).get(&key).cloned()
}

fn wire_state_or_insert(key: u64) -> Arc<Mutex<SocketWireState>> {
    let mut states = socket_wire().write().unwrap_or_else(|e| e.into_inner());
    Arc::clone(states.entry(key).or_insert_with(|| Arc::new(Mutex::default())))
}

fn with_play_wire<T>(socket: &TcpStream, f: impl FnOnce(&mut PlayWireState) -> T) -> Option<T> {
    let state = wire_state(socket_key(socket))?;
    let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
    state.play.as_mut().map(f)
}

fn unregister_socket_wire(key: u64) {
    if let Some(states) = SOCKET_WIRE.get() {
        states
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
    }
}

struct LoginCompression(u64);

impl std::ops::Drop for LoginCompression {
    fn drop(&mut self) {
        unregister_socket_wire(self.0);
    }
}

/// Same drop-unregister discipline for the cipher `enable_conn_encryption`
/// arms on the login socket's fd. Without it the entry outlives the connection
/// and a later connection reusing the fd inherits a dead keystream.
struct SocketCipherGuard(u64);

impl std::ops::Drop for SocketCipherGuard {
    fn drop(&mut self) {
        unregister_socket_wire(self.0);
    }
}

fn negotiate_compression(
    s: &mut TcpStream,
    threshold: i32,
) -> std::io::Result<Option<LoginCompression>> {
    let Ok(size) = usize::try_from(threshold) else {
        return Ok(None);
    };
    send_packet(s, 0x03, connection_limits::set_compression(threshold))?;
    let key = socket_key(s);
    let state = wire_state_or_insert(key);
    // Merge, not overwrite: online-mode login arms a cipher on this socket
    // before compression is negotiated.
    state.lock().unwrap_or_else(|e| e.into_inner()).compression = Some(size);
    Ok(Some(LoginCompression(key)))
}

fn send_packet(s: &mut TcpStream, mut id: i64, mut payload: Vec<u8>) -> std::io::Result<()> {
    if id == 0x5a {
        // SetEntityMotion: whatever the server (or a mod acting through it) launches a
        // player with is movement the anti-cheat must allow for.
        let mut body = payload.as_slice();
        if let Some(eid) = read_varint(&mut body) {
            if body.len() >= 6 {
                let axis = |i: usize| f64::from(i16::from_be_bytes([body[i], body[i + 1]])) / 8000.0;
                ac_note_server_velocity(eid as i32, [axis(0), axis(2), axis(4)]);
            }
        }
    }
    let mut send = true;
    let (compression, queued) = wire_state(socket_key(s)).map(|state| {
        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(play) = &mut state.play {
            send = play.update_packet(&mut id, &mut payload, TICK_IDX.load(Ordering::Relaxed));
        }
        // Keep the baseline update, compression and AES keystream advance in
        // one producer critical section. FIFO enqueue preserves that order
        // even if multiple tick/broadcast threads produce concurrently.
        let queued = if send && state.tx_queue.is_some() {
            let mut body = Vec::with_capacity(payload.len() + 5);
            write_varint(&mut body, id);
            body.extend_from_slice(&payload);
            queue_play_owned_frame(&state, encoded_frame(&body, state.compression))
        } else {
            None
        };
        (state.compression, queued)
    }).unwrap_or((None, None));
    if !send {
        return Ok(());
    }
    if let Some(result) = queued {
        return queued_send_result(s, result);
    }
    let mut body = Vec::new();
    write_varint(&mut body, id);
    body.extend_from_slice(&payload);
    write_frame(s, &body, compression)
}

fn encoded_frame(body: &[u8], compression: Option<usize>) -> Vec<u8> {
    match compression {
        Some(threshold) => connection_limits::encode_compressed_frame(body, threshold),
        None => {
            let mut frame = Vec::new();
            write_varint(&mut frame, body.len() as i64);
            frame.extend_from_slice(body);
            frame
        }
    }
}

/// Queue already-framed bytes while holding this connection's wire state. Encryption must
/// precede FIFO enqueue: AES-CFB8 is a stream cipher, so rearranging the
/// producer-side cipher advances would corrupt every later packet. Concatenating
/// encrypted frames in the writer's coalescer is byte-preserving.
fn queue_play_frame(
    state: &SocketWireState,
    mut frame: Arc<[u8]>,
) -> Option<Result<(), connection_limits::TxQueueError>> {
    let queue = state.tx_queue.as_ref()?;
    if let Some(cipher) = &state.cipher {
        let mut bytes = frame.to_vec();
        cipher.tx.lock().unwrap_or_else(|e| e.into_inner()).encrypt(&mut bytes);
        frame = Arc::from(bytes);
    }
    let result = queue.try_enqueue_arc(frame);
    if result == Err(connection_limits::TxQueueError::BackpressureSlowClient) {
        queue.close();
    }
    Some(result)
}

fn queue_play_owned_frame(
    state: &SocketWireState,
    mut frame: Vec<u8>,
) -> Option<Result<(), connection_limits::TxQueueError>> {
    let queue = state.tx_queue.as_ref()?;
    if let Some(cipher) = &state.cipher {
        cipher.tx.lock().unwrap_or_else(|e| e.into_inner()).encrypt(&mut frame);
    }
    let result = queue.try_enqueue(frame);
    if result == Err(connection_limits::TxQueueError::BackpressureSlowClient) {
        queue.close();
    }
    Some(result)
}

/// A saturated outbound queue closes only the offending socket; its producers
/// never perform network writes and therefore cannot stall a broadcast loop.
fn queued_send_result(
    s: &TcpStream,
    result: Result<(), connection_limits::TxQueueError>,
) -> std::io::Result<()> {
    match result {
        Ok(()) => Ok(()),
        Err(connection_limits::TxQueueError::Closed) => Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe)),
        Err(connection_limits::TxQueueError::BackpressureSlowClient) => {
            eprintln!("[spine] disconnecting slow client: outbound queue full");
            let _ = s.shutdown(std::net::Shutdown::Both);
            Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
        }
    }
}

fn write_frame(s: &mut TcpStream, body: &[u8], compression: Option<usize>) -> std::io::Result<()> {
    // Login/status/configuration sockets have no TX queue and keep their
    // synchronous handshake writes. Once Play is armed, all entry points use
    // the same produce-order serialization, including direct frame writers.
    let queued = wire_state(socket_key(s)).and_then(|state| {
        let state = state.lock().unwrap_or_else(|e| e.into_inner());
        if state.tx_queue.is_some() {
            queue_play_owned_frame(&state, encoded_frame(body, compression))
        } else {
            None
        }
    });
    if let Some(result) = queued {
        return queued_send_result(s, result);
    }
    let mut frame = encoded_frame(body, compression);
    if let Some(cipher) = conn_cipher(s) {
        cipher.tx.lock().unwrap_or_else(|e| e.into_inner()).encrypt(&mut frame);
    }
    let result = s.write_all(&frame);
    if result.is_err() {
        // A partial write invalidates both the frame boundary and entity baselines.
        let _ = s.shutdown(std::net::Shutdown::Both);
    }
    result
}

/// `write_frame` for an already-framed packet. `SharedBroadcastFrame` fans the
/// same `Arc<[u8]>` out to every recipient, so the bytes here are borrowed: a
/// plain connection writes them with no copy at all, while a ciphered
/// connection encrypts a scratch copy rather than mutating the shared
/// allocation the other recipients still have to send.
fn write_raw_frame_arc(s: &mut TcpStream, frame: Arc<[u8]>) -> std::io::Result<()> {
    let queued = wire_state(socket_key(s)).and_then(|state| {
        let state = state.lock().unwrap_or_else(|e| e.into_inner());
        queue_play_frame(&state, frame.clone())
    });
    if let Some(result) = queued {
        return queued_send_result(s, result);
    }
    let result = if let Some(cipher) = conn_cipher(s) {
        let mut bytes = frame.to_vec();
        cipher
            .tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .encrypt(&mut bytes);
        s.write_all(&bytes)
    } else {
        s.write_all(&frame)
    };
    if result.is_err() {
        // A partial write invalidates both the frame boundary and entity baselines.
        let _ = s.shutdown(std::net::Shutdown::Both);
    }
    result
}

/// One broadcast's reusable wire form. The first `(id, payload)` `mk` produces
/// is framed once by the `SharedBroadcastFrame`; every later recipient `mk`
/// hands the same bytes to is served from it, so the fanout encodes and — for
/// compressed clients — compresses once instead of once per client. A
/// recipient whose `mk` returns different bytes reframes, which keeps
/// per-client producers byte-exact.
struct BroadcastFrameCache {
    id: i64,
    payload: Box<[u8]>,
    frame: connection_limits::SharedBroadcastFrame,
}

/// The shared frame for `(id, payload)`, building the cache entry on the first
/// call and whenever `mk` produced different bytes than the last recipient.
fn broadcast_frame<'c>(
    cache: &'c mut Option<BroadcastFrameCache>,
    id: i64,
    payload: &[u8],
) -> &'c mut connection_limits::SharedBroadcastFrame {
    let hit = cache
        .as_ref()
        .is_some_and(|c| c.id == id && c.payload.as_ref() == payload);
    if !hit {
        *cache = Some(BroadcastFrameCache {
            id,
            payload: payload.into(),
            frame: connection_limits::SharedBroadcastFrame::new(id, payload),
        });
    }
    &mut cache.as_mut().expect("populated above").frame
}

/// `send_packet` for the broadcast loops: the per-recipient work — the
/// anti-cheat note and the pose-tracking `update_packet` gate — still runs on
/// every client exactly as before, so a gate suppression or a per-client
/// rewrite (a `0x70` teleport becoming a relative move this one recipient
/// tracks differently) stays byte-identical to the old per-client send. Only
/// the framing changes: a packet that crosses the gate unmodified writes the
/// broadcast's shared `SharedBroadcastFrame`, encoding and compressing once
/// for the whole fanout rather than once per recipient.
fn send_broadcast_frame(
    s: &mut TcpStream,
    cache: &mut Option<BroadcastFrameCache>,
    mut id: i64,
    payload: &[u8],
) -> std::io::Result<()> {
    if id == 0x5a {
        // SetEntityMotion: whatever the server (or a mod acting through it) launches a
        // player with is movement the anti-cheat must allow for.
        let mut body = payload;
        if let Some(eid) = read_varint(&mut body) {
            if body.len() >= 6 {
                let axis = |i: usize| f64::from(i16::from_be_bytes([body[i], body[i + 1]])) / 8000.0;
                ac_note_server_velocity(eid as i32, [axis(0), axis(2), axis(4)]);
            }
        }
    }
    let mut send = true;
    let mut rewritten: Option<Vec<u8>> = None;
    let (compression, queued) = wire_state(socket_key(s)).map(|state| {
        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(play) = &mut state.play {
            let mut wire_id = id;
            let mut scratch = payload.to_vec();
            send = play.update_packet(
                &mut wire_id,
                &mut scratch,
                TICK_IDX.load(Ordering::Relaxed),
            );
            if wire_id != id || scratch.as_slice() != payload {
                id = wire_id;
                rewritten = Some(scratch);
            }
        }
        let queued = if send && state.tx_queue.is_some() {
            if let Some(payload) = &rewritten {
                let mut body = Vec::with_capacity(payload.len() + 5);
                write_varint(&mut body, id);
                body.extend_from_slice(payload);
                queue_play_owned_frame(&state, encoded_frame(&body, state.compression))
            } else {
                queue_play_frame(
                    &state,
                    broadcast_frame(cache, id, payload).frame_for(state.compression),
                )
            }
        } else {
            None
        };
        (state.compression, queued)
    }).unwrap_or((None, None));
    if !send {
        return Ok(());
    }
    if let Some(result) = queued {
        return queued_send_result(s, result);
    }
    if let Some(payload) = rewritten {
        let mut body = Vec::with_capacity(payload.len() + 5);
        write_varint(&mut body, id);
        body.extend_from_slice(&payload);
        return write_frame(s, &body, compression);
    }
    let frame = broadcast_frame(cache, id, payload).frame_for(compression);
    write_raw_frame_arc(s, frame)
}

/// A START_DESTROY_BLOCK the client has not cancelled or finished.
///
/// Vanilla 1.21.1 keeps dig progress on the *client*: `MultiPlayerGameMode`
/// accumulates `destroyProgress` in `continueDestroyBlock` and sends
/// `STOP_DESTROY_BLOCK` (protocol `FINISH`) once it passes 1.0, which
/// `ServerPlayerGameMode.handleBlockBreakAction` turns straight into a
/// destroy. The server's own `ServerPlayerGameMode` only remembers
/// `isDestroyingBlock`/`destroyPos` so `Level.destroyBlockProgress` can fan the
/// crack stage out to nearby viewers and so a dig whose block vanished is
/// reaped. That is exactly what this record is: the crack broadcast's subject
/// (`pos`/`state` pin the block the dig was computed for, `seconds` and
/// `start_tick` drive the stage timeline), not a completion trigger.
#[derive(Clone, Copy)]
struct PendingDig {
    pos: DimBlockPos,
    state: u32,
    start_tick: u64,
    seconds: f32,
    /// The last crack stage broadcast to viewers (`-1` = none yet) —
    /// vanilla `destroyBlockProgress` emits only on stage changes.
    last_stage: i8,
}

/// Mining acceptance follows simulated server ticks, even if wall-clock time
/// advances while the server is stalled, so a crack stage is derived from
/// `dig_required_ticks(seconds, fraction)` against the pending dig's age.
fn dig_required_ticks(seconds: f32, fraction: f64) -> u64 {
    (f64::from(seconds.max(0.0)) * 20.0 * fraction).ceil() as u64
}

/// The one canonical pose-aware eye Y for every dig/place/attack reach and
/// underwater check: `player_eye_height_at` resolves standing `1.62`,
/// sneaking `1.27` and the `0.40` crawl/swim/fall-fly pose from the
/// client's flags and the collision shapes that would force the 1x1 pose.
/// A hardcoded `py + 1.62` rejects real 1x1-trapdoor branch mining.
fn client_eye_y(me: &Client, dim: DimId, px: f64, py: f64, pz: f64) -> f64 {
    let sneaking = *me.sneaking.lock().unwrap_or_else(|e| e.into_inner());
    let fall_fly = *me.fall_fly.lock().unwrap_or_else(|e| e.into_inner());
    let sprinting = *me.sprinting.lock().unwrap_or_else(|e| e.into_inner());
    // `Player.updateSwimming`: the swim flag is `isSprinting && isInWater`.
    let swimming =
        sprinting && aabb_in_water_dim(dim, player_bounding_box(px, py, pz, false, false));
    py + f64::from(player_eye_height_at(
        dim, px, py, pz, sneaking, fall_fly, swimming,
    ))
}

/// A queued `use_on` resend: `(dim, x, y, z, tick)` of the clicked cell.
type UseOnResend = Mutex<Option<(DimId, i32, i32, i32, i64)>>;

struct Client {
    eid: i32,
    uuid: [u8; 16],
    name: String,
    pos: Mutex<(f64, f64, f64, f32, f32, bool)>,
    teleport: Mutex<connection_limits::TeleportSync>,
    hp: Mutex<f32>,
    sock: Mutex<TcpStream>,
    inv: Mutex<HashMap<i16, Stack>>,
    cursor: Mutex<Stack>,
    drag: Mutex<(i32, Vec<i16>)>, // (button, painted window slots) for click-mode 5
    open_chest: Mutex<Option<(ContainerKey, Option<ContainerKey>)>>, // (key, double-chest partner)
    chest_sync: Mutex<Option<ChestSyncState>>,
    open_furnace: Mutex<Option<DimBlockPos>>,
    craft: Mutex<HashMap<i16, Stack>>,
    craft9: Mutex<HashMap<i16, Stack>>,
    open_table: Mutex<bool>,
    bow_draw: Mutex<Option<Instant>>,
    dig: Mutex<Option<PendingDig>>,
    eat_start: Mutex<Option<Instant>>,
    blocking: Mutex<bool>,
    sprinting: Mutex<bool>,
    sneaking: Mutex<bool>,
    last_melee: Mutex<Instant>,
    fall_fly: Mutex<bool>,
    invulnerable: Mutex<i32>, // vanilla LivingEntity.invulnerableTime, in server ticks
    spawn_invulnerable: AtomicI32, // vanilla ServerPlayer.spawnInvulnerableTime (60 ticks on login/respawn)
    last_hurt: Mutex<f32>,    // vanilla LivingEntity.lastHurt: the last accepted damage
    shield_cd: Mutex<Instant>,
    absorb: Mutex<f32>,
    pearl_cd: Mutex<Instant>,
    xp: Mutex<i64>,
    skin: Mutex<Option<(String, String)>>, // textures (value, signature) resolved from Mojang
    seen: Mutex<EntityIntSet>,             // entity ids currently spawned for this client
    chunks: Mutex<HashSet<(i32, i32)>>,    // chunks the client currently holds
    chunk_ack: Mutex<ChunkFeedback>,       // chunk batch pacing: the client's requested rate
    gen_sources: Mutex<GenSources>, // generated light emitters per held chunk, for the light pass
    gm: Mutex<u8>,                  // 0=survival 1=creative 3=spectator
    fall_from: Mutex<f64>,
    food: Mutex<i32>,
    air: Mutex<i32>,
    armor_pts: Mutex<i32>,
    sat: Mutex<f32>,
    walk_acc: Mutex<f64>,
    lastp: Mutex<(f64, f64, f64)>,
    spawn_pt: Mutex<Option<(f64, f64, f64, f32)>>,
    // P2-3-S4: a player lives in one dimension at a time. Every dimension-scoped
    // audience filter (chunks, block deltas, entity visibility) reads this, and a
    // 0x47 Respawn flips it together with the chunk window. The saved spawn point
    // carries its own dimension so death respawn returns the player to the right
    // world even when they died in another one.
    dim: Mutex<DimId>,
    // The client's effective view distance, mirrored from the connection so commands and
    // portals can rebuild a window of the same size without a stream reference.
    view: Mutex<i32>,
    spawn_dim: Mutex<DimId>,
    // Set while the client is standing inside a portal block. Cleared on arrival
    // in the destination so the freshly-materialised return portal does not bounce
    // the player straight back (a per-player, not per-block, guard).
    in_portal: Mutex<bool>,
    portal_at: Mutex<Option<Instant>>,
    held: Mutex<i16>,
    effs: Mutex<Vec<Eff>>,
    // The `megu:lod_v1` opt-in from the client's `minecraft:register`
    // payload. Vanilla clients never set it and must never receive a `lod_v1`
    // packet, so the flag is checked before every channel write.
    lod_v1_enabled: AtomicBool,
    // Anti-xray lane hysteresis: `true` while the player is underground enough
    // to see real chunks, `false` while they get the surface-occluded lane.
    // Flipped by `update_underground_lane`, which re-sends held chunks.
    underground_revealed: AtomicBool,
    // `Some` while the player lies in a bed; `sleep_tick` ages it and clears it
    // on wake, damage or a completed night skip.
    sleeping: Mutex<Option<Sleeping>>,
    // Window-0/container stateId counter: every server-initiated full-content
    // resync bumps it so a stale client echo on 0x0e can be detected.
    inv_state_id: AtomicI32,
    generic_kill_pending: AtomicBool,
    // `handleUseItemOn` resends `ClientboundBlockUpdatePacket` for the clicked
    // cell and `clicked + face` at the end of every use_on; the next queued
    // flush emits them so they carry post-write states like vanilla's tail.
    use_on_resend: UseOnResend,
    // Warm-pass state for the chunk sender: per-column frame-build tickets
    // still in flight and the tick of the last lookup, so a tick never
    // recomputes a revision for a build already queued (vanilla's ChunkMap
    // keeps the same "already scheduled" knowledge in its chunk futures).
    chunk_warm: Mutex<HashMap<(i32, i32), ChunkWarmEntry>>,
}

/// One column's warm-pass record: the delivery-pool ticket while a frame
/// build is queued, and the tick the last cache probe ran. `ticket: None`
/// means no build is in flight and the column re-probes once
/// `WARM_RETRY_TICKS` have passed — the cadence a declined build, an
/// `Uncached` resolution, and a verified cache `Hit` all share, so a
/// `ChunkPacketCache` eviction can never outlive the re-validation that
/// would notice it.
struct ChunkWarmEntry {
    dim: DimId,
    attempted: Option<u64>,
    ticket: Option<async_chunk_delivery::Ticket<FrameOutcome>>,
    /// Live `stream_gen` ticket held while waiting for a column (or halo
    /// neighbor) to finish worldgen and publish its sections + emitters before
    /// any `chunk_frame_pool` build is queued.
    gen_ticket: Option<stream_gen::Ticket>,
    /// Already-framed `0x27` wire bytes built by a background worker (or
    /// verified in the shared cache), used as a non-blocking fallback if live
    /// ticks bump `chunk_versions_3x3` between worker completion and send.
    ready: Option<Arc<[u8]>>,
}

/// Ticks between warm-pass cache re-validations for a column with no build
/// in flight — a declined or `Uncached` build retries on this cadence, and a
/// verified cache `Hit` re-probes on it too so an eviction before first send
/// is always noticed. 4 ticks = 0.2 s at the vanilla 20 TPS cadence.
const WARM_RETRY_TICKS: u64 = 4;

/// Columns one warm pass queues frame builds for — the nearest unsent ones by
/// squared chunk distance from the player.
///
/// The window is still scanned whole (its unsent set feeds the sender's
/// `pendingChunks`), but the 3x3 light halo costs nine set inserts per column:
/// warming a view-16 window whole was ~9,800 inserts per player per tick, and
/// the delivery pool spent that budget on the far rim. The rest re-enter as the
/// player advances or as sent columns leave the unsent set.
const WARM_NEAREST_COLUMNS: usize = 128;

// Per-player bed occupancy: the bed position, game ticks slept so far and the
// `last_hurt` watermark at sleep entry so damage wakes the player.
#[derive(Clone, Copy)]
struct Sleeping {
    bed: (i32, i32, i32),
    ticks: u32,
    last_hurt: f32,
    had_bed: bool,
}

impl Client {
    fn enter_play_wire(
        &self,
        compression: Option<usize>,
        chunk_delivery: connection_limits::ChunkDelivery,
    ) -> bool {
        // Some synthetic clients have no reader/handler for a failed socket.
        // Log the setup error here while allowing their existing call sites
        // to ignore the status; the real connection handler checks it.
        match self.try_enter_play_wire(compression, chunk_delivery) {
            Ok(()) => true,
            Err(error) => {
                eprintln!("[spine] {} play writer setup failed: {error}", self.name);
                false
            }
        }
    }

    fn try_enter_play_wire(
        &self,
        compression: Option<usize>,
        chunk_delivery: connection_limits::ChunkDelivery,
    ) -> std::io::Result<()> {
        let (key, mut stream) = {
            let socket = self.sock.lock().unwrap_or_else(|e| e.into_inner());
            (socket_key(&socket), socket.try_clone()?)
        };
        // The Play writer uses its own fd. Login/config and initial Join Game
        // have already been synchronously sent on the original socket.
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        let queue = Arc::new(connection_limits::ClientTxQueue::default());
        let writer_queue = Arc::clone(&queue);
        let name = self.name.clone();
        let writer = std::thread::Builder::new()
            .name(format!("spine-tx-{}", self.eid))
            .spawn(move || {
                if let Err(error) = writer_queue.writer_loop(&mut stream) {
                    eprintln!("[spine] {name} writer failed: {error}");
                    writer_queue.close();
                    // A partial encrypted write invalidates the socket stream.
                    // Wake the read loop so its normal cleanup path runs.
                    let _ = stream.shutdown(std::net::Shutdown::Both);
                }
            })?;
        let state = wire_state_or_insert(key);
        // Merge, not overwrite: the encryption handshake may have armed a
        // cipher on this writer fd before the play state existed.
        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
        state.compression = compression;
        state.play = Some(PlayWireState {
            // The join burst already announced the spawn/rejoin chunk: the
            // `placeNewPlayer` `0x54` goes out before the initial stream, for
            // the same chunk the initial window centres on. Adopting that
            // centre keeps the first delivery pass from repeating it.
            chunk_center: chunk_delivery.window().map(|window| window.center),
            chunk_delivery,
            ..PlayWireState::default()
        });
        state.tx_queue = Some(queue);
        state.tx_writer = Some(writer);
        drop(state);
        #[cfg(all(feature = "mod-suite", feature = "create-offload"))]
        aeronautics_portal_sync_for_client(self);
        Ok(())
    }

    /// Drop queued Play traffic that has not entered the writer's current
    /// batch. Used only when the server itself is closing and a Disconnect
    /// reason is about to replace that backlog.
    fn clear_play_backlog(&self) {
        let Ok(socket) = self.sock.try_lock() else {
            return;
        };
        let key = socket_key(&socket);
        drop(socket);
        let queue = wire_state(key).and_then(|state| {
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .tx_queue
                .clone()
        });
        if let Some(queue) = queue {
            queue.clear_pending();
        }
    }

    /// Close the queue without joining the writer. This is only for process
    /// shutdown: the final save must never wait behind socket backpressure,
    /// and process exit is the writer thread's hard teardown boundary.
    fn close_play_writer_detached(&self) {
        let Ok(socket) = self.sock.try_lock() else {
            return;
        };
        let key = socket_key(&socket);
        drop(socket);
        let queue = wire_state(key).and_then(|state| {
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .tx_queue
                .clone()
        });
        if let Some(queue) = queue {
            queue.close();
        }
    }

    /// Closing keeps queued Play Disconnect packets ahead of writer shutdown;
    /// joining here ensures no detached per-client writer survives teardown.
    fn close_play_writer(&self) {
        let key = {
            let socket = self.sock.lock().unwrap_or_else(|e| e.into_inner());
            socket_key(&socket)
        };
        let (queue, writer) = {
            match wire_state(key) {
                Some(state) => {
                    let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
                    (state.tx_queue.clone(), state.tx_writer.take())
                }
                None => (None, None),
            }
        };
        if let Some(queue) = queue {
            queue.close();
        }
        let socket = self.sock.lock().unwrap_or_else(|e| e.into_inner());
        shutdown_and_join_writer(&socket, writer, &self.name);
    }

    fn is_creative(&self) -> bool {
        *self.gm.lock().unwrap_or_else(|e| e.into_inner()) == 1
    }

    fn is_spectator(&self) -> bool {
        *self.gm.lock().unwrap_or_else(|e| e.into_inner()) == 3
    }
    fn touch_aabb(&self) -> EntityAabb {
        let (px, py, pz, ..) = *self.pos.lock().unwrap_or_else(|e| e.into_inner());
        let sneaking = *self.sneaking.lock().unwrap_or_else(|e| e.into_inner());
        let fall_fly = *self.fall_fly.lock().unwrap_or_else(|e| e.into_inner());
        player_touch_aabb(px, py, pz, sneaking, fall_fly)
    }
}

impl std::ops::Drop for Client {
    fn drop(&mut self) {
        // Also covers early exits before the online-client cleanup guard exists.
        self.close_play_writer();
        ac_forget(self.eid);
        let socket = self.sock.get_mut().unwrap_or_else(|e| e.into_inner());
        unregister_socket_wire(socket_key(socket));
    }
}
static CLIENTS: OnceLock<Mutex<Vec<Arc<Client>>>> = OnceLock::new();
const PLAYER_ENTITY_TYPE: i64 = 128; // minecraft:player in 1.21.1
static NEXT_EID: AtomicI32 = AtomicI32::new(1000);
fn clients() -> &'static Mutex<Vec<Arc<Client>>> {
    CLIENTS.get_or_init(|| Mutex::new(Vec::new()))
}

/// The entity ids whose login identity the server verified (online-mode session
/// check or Velocity forwarding). Login stamps the mark; every disconnect path
/// clears it. An unmarked client is an offline-mode claim: permission lookups
/// on it must never let a stored UUID be overruled by a name collision.
fn authenticated_players() -> &'static Mutex<HashSet<i32>> {
    static AUTHENTICATED: OnceLock<Mutex<HashSet<i32>>> = OnceLock::new();
    AUTHENTICATED.get_or_init(|| Mutex::new(HashSet::new()))
}
fn mark_authenticated(eid: i32) {
    authenticated_players()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(eid);
}
fn authenticated_player(eid: i32) -> bool {
    authenticated_players()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&eid)
}
enum AngleRounding {
    Floor,
    Truncate,
}

// 1.21.1 packet constructors have distinct rounding policies. Narrow through
// Java's int boundary before the wrapping byte conversion, including overflow.
fn angle_byte(scaled: f64, rounding: AngleRounding) -> i8 {
    let value = scaled as i32; // Java's saturating floating-point -> int conversion.
    let value = if matches!(rounding, AngleRounding::Floor) && scaled < f64::from(value) {
        value.wrapping_sub(1) // Mth.floor also wraps below Integer.MIN_VALUE.
    } else {
        value
    };
    value as i8 // Java int -> byte wraps; a direct Rust float -> i8 saturates.
}
fn angle(deg: f32) -> i8 {
    angle_byte(f64::from(deg * 256.0 / 360.0), AngleRounding::Floor)
}
fn teleport_angle(deg: f32) -> i8 {
    // ClientboundTeleportEntityPacket (afw) uses f2i, not Mth.floor.
    angle_byte(f64::from(deg * 256.0 / 360.0), AngleRounding::Truncate)
}
fn spawn_angles(out: &mut Vec<u8>, yaw: f32, pitch: f32) {
    // ClientboundAddEntityPacket (abv): body uses f32, head uses f64.
    out.extend_from_slice(&[
        angle(pitch) as u8,
        angle(yaw) as u8,
        angle_byte(f64::from(yaw) * 256.0 / 360.0, AngleRounding::Floor) as u8,
    ]);
}

// Bounded: one entry per distinct name an (unauthenticated) client logs in
// with would otherwise grow forever, and each miss costs two outbound requests.
const SKIN_CACHE_CAP: usize = 1024;
const SKIN_TTL_HIT: Duration = Duration::from_secs(60 * 60);
const SKIN_TTL_MISS: Duration = Duration::from_secs(5 * 60);
/// Concurrent outbound lookups (and lookup threads); a login whose name is not
/// cached while this many are in flight simply goes without a skin.
const SKIN_LOOKUPS_MAX: usize = 4;
static SKIN_INFLIGHT: AtomicUsize = AtomicUsize::new(0);
type SkinEntry = (Instant, Option<(String, String)>);
static SKIN_CACHE: OnceLock<Mutex<HashMap<String, SkinEntry>>> = OnceLock::new();
fn skin_cache() -> &'static Mutex<HashMap<String, SkinEntry>> {
    SKIN_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}
fn skin_entry_fresh(e: &SkinEntry, now: Instant) -> bool {
    let ttl = if e.1.is_some() {
        SKIN_TTL_HIT
    } else {
        SKIN_TTL_MISS
    };
    now.saturating_duration_since(e.0) < ttl
}
/// Fresh cached result for `key` (outer `None` = not cached or expired).
fn skin_cache_get(
    c: &HashMap<String, SkinEntry>,
    key: &str,
    now: Instant,
) -> Option<Option<(String, String)>> {
    c.get(key)
        .filter(|e| skin_entry_fresh(e, now))
        .map(|e| e.1.clone())
}
/// Insert, keeping at most `cap` entries: expired ones go first, then the oldest.
fn skin_cache_put(
    c: &mut HashMap<String, SkinEntry>,
    key: String,
    res: Option<(String, String)>,
    now: Instant,
    cap: usize,
) {
    if c.len() >= cap && !c.contains_key(&key) {
        c.retain(|_, e| skin_entry_fresh(e, now));
        while c.len() >= cap {
            let Some(oldest) = c.iter().min_by_key(|(_, e)| e.0).map(|(k, _)| k.clone()) else {
                break;
            };
            c.remove(&oldest);
        }
    }
    c.insert(key, (now, res));
}
fn load_skin_properties(name: &str) -> Option<(String, String)> {
    // offline-mode skin resolution: name -> uuid -> session profile textures
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(6)))
        .build()
        .into();
    let prof = agent
        .get(format!(
            "https://api.mojang.com/users/profiles/minecraft/{}",
            name
        ))
        .call()
        .ok()?
        .body_mut()
        .with_config()
        .limit(1 << 20)
        .read_to_string()
        .ok()?;
    let id = jstr(&prof, "id")?.to_string();
    let full = agent
        .get(format!(
            "https://sessionserver.mojang.com/session/minecraft/profile/{}?unsigned=false",
            id
        ))
        .call()
        .ok()?
        .body_mut()
        .with_config()
        .limit(1 << 20)
        .read_to_string()
        .ok()?;
    let value = jstr(&full, "value")?.to_string();
    let signature = jstr(&full, "signature")?.to_string();
    Some((value, signature))
}
/// Give `t` its resolved textures and re-announce it so connected viewers see them.
fn apply_skin(t: &Arc<Client>, res: Option<(String, String)>) {
    if let Some((v, sig)) = res {
        *t.skin.lock().unwrap_or_else(|e| e.into_inner()) = Some((v.clone(), sig.clone()));
        // re-add player info so already-connected viewers pick up the skin.
        // Snapshot the audience and drop `clients()` before any socket write:
        // a peer that stopped reading must never park the registry lock every
        // login admission check and the tick's block-entity path need.
        let audience = client_snapshot();
        if !audience.iter().any(|c| Arc::ptr_eq(c, t)) {
            return;
        }
        let pi = player_info_add(t);
        for c in audience {
            let _ = send_packet(&mut c.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x3e, pi.clone());
        }
    }
}
struct SkinLookupSlot;
impl SkinLookupSlot {
    fn try_acquire() -> Option<Self> {
        if SKIN_INFLIGHT.fetch_add(1, Ordering::SeqCst) < SKIN_LOOKUPS_MAX {
            Some(SkinLookupSlot)
        } else {
            SKIN_INFLIGHT.fetch_sub(1, Ordering::SeqCst);
            None
        }
    }
}
impl std::ops::Drop for SkinLookupSlot {
    fn drop(&mut self) {
        SKIN_INFLIGHT.fetch_sub(1, Ordering::SeqCst);
    }
}
fn kick_skin(name: String, target: &Arc<Client>) {
    // Mojang names are case-insensitive; one cache entry per name, not per spelling.
    let key = name.to_ascii_lowercase();
    let hit = skin_cache_get(&skin_cache().lock().unwrap_or_else(|e| e.into_inner()), &key, Instant::now());
    if let Some(res) = hit {
        apply_skin(target, res);
        return;
    }
    // Not cached: at most SKIN_LOOKUPS_MAX lookups (and threads) at a time.
    let Some(slot) = SkinLookupSlot::try_acquire() else {
        return;
    };
    let t = target.clone();
    thread::spawn(move || {
        let _slot = slot;
        let r = load_skin_properties(&name);
        skin_cache_put(
            &mut skin_cache().lock().unwrap_or_else(|e| e.into_inner()),
            key,
            r.clone(),
            Instant::now(),
            SKIN_CACHE_CAP,
        );
        apply_skin(&t, r);
    });
}
/// One entry of `ClientboundPlayerInfoUpdatePacket` under the full action set
/// vanilla's `aea.a(Collection)` join burst uses: add_player | update_game_mode
/// | update_listed | update_latency | update_display_name | update_chat_session
/// = 0x3f. Display name and chat session ride as absent optionals — offline
/// players have neither, matching vanilla's `getTabListDisplayName`/`chatSession`
/// for a non-session profile.
///
/// `ClientboundPlayerInfoUpdatePacket.Action` ordinals own the field order
/// (`aea$a.<clinit>`: ADD_PLAYER 0, **INITIALIZE_CHAT 1**, UPDATE_GAME_MODE 2,
/// UPDATE_LISTED 3, UPDATE_LATENCY 4, UPDATE_DISPLAY_NAME 5) because
/// `aea.a(vw, aea$b)` iterates the packet's `EnumSet` in ordinal order and runs
/// each action's `write`. The chat-session byte therefore sits between the
/// properties list and the game-mode VarInt, not at the end of the entry — the
/// same layout `client-app/src/protocol.rs` decodes.
fn player_info_entry_write(
    out: &mut Vec<u8>,
    uuid: &[u8; 16],
    name: &str,
    skin: &Option<(String, String)>,
    gamemode: u8,
    listed: bool,
    latency: i32,
) {
    out.extend_from_slice(uuid);
    write_str(out, name);
    match skin {
        Some((value, signature)) => {
            write_varint(out, 1);
            write_str(out, "textures");
            write_str(out, value);
            out.push(1); // signed
            write_str(out, signature);
        }
        None => {
            write_varint(out, 0); // properties
        }
    }
    out.push(0); // INITIALIZE_CHAT (ordinal 1): no chat session
    write_varint(out, i64::from(gamemode));
    out.push(u8::from(listed));
    write_varint(out, i64::from(latency));
    out.push(0); // UPDATE_DISPLAY_NAME (ordinal 5): no override
}

/// One `0x3e` entry: `(uuid, name, skin, gamemode, listed, latency)`.
type PlayerInfoRow<'a> = (
    &'a [u8; 16],
    &'a str,
    &'a Option<(String, String)>,
    u8,
    bool,
    i32,
);

/// The 0x3e body carrying `entries` — used by the join burst, where the
/// joining client learns every online player and every online client learns
/// the joiner, all under the same full action set.
fn player_info_update_body(entries: &[PlayerInfoRow<'_>]) -> Vec<u8> {
    let mut p = vec![0x3fu8];
    write_varint(&mut p, entries.len() as i64);
    for (uuid, name, skin, gamemode, listed, latency) in entries {
        player_info_entry_write(&mut p, uuid, name, skin, *gamemode, *listed, *latency);
    }
    p
}

fn player_info_add(c: &Client) -> Vec<u8> {
    let skin = c.skin.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let gamemode = *c.gm.lock().unwrap_or_else(|e| e.into_inner());
    player_info_update_body(&[(&c.uuid, c.name.as_str(), &skin, gamemode, true, 0)])
}

/// The join-burst `0x3e` the joining client receives: one packet whose entries
/// describe every already-online player (`aea.a(this.l)` in `placeNewPlayer`).
fn player_info_update_for_clients(others: &[Arc<Client>]) -> Vec<u8> {
    let mut p = vec![0x3fu8];
    write_varint(&mut p, others.len() as i64);
    for c in others {
        let skin = c.skin.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let gamemode = *c.gm.lock().unwrap_or_else(|e| e.into_inner());
        player_info_entry_write(&mut p, &c.uuid, &c.name, &skin, gamemode, true, 0);
    }
    p
}

/// S2C `ClientboundPlayerInfoRemovePacket` (`0x3d`): a VarInt count followed
/// by the UUIDs whose tab-list entries are removed.
fn player_info_remove_pkt(uuids: &[[u8; 16]]) -> Vec<u8> {
    let mut p = Vec::with_capacity(5 + uuids.len() * 16);
    write_varint(&mut p, uuids.len() as i64);
    for uuid in uuids {
        p.extend_from_slice(uuid);
    }
    p
}
fn spawn_player(c: &Client) -> Vec<u8> {
    let (x, y, z, yaw, pitch, _g) = *c.pos.lock().unwrap_or_else(|e| e.into_inner());
    let mut p = Vec::new();
    write_varint(&mut p, c.eid as i64);
    p.extend_from_slice(&c.uuid);
    write_varint(&mut p, PLAYER_ENTITY_TYPE);
    p.extend_from_slice(&x.to_be_bytes());
    p.extend_from_slice(&y.to_be_bytes());
    p.extend_from_slice(&z.to_be_bytes());
    spawn_angles(&mut p, yaw, pitch);
    write_varint(&mut p, 0);
    p.extend_from_slice(&[0u8; 6]); // velocity
    p
}
fn entity_teleport(eid: i32, x: f64, y: f64, z: f64, yaw: f32, pitch: f32, g: bool) -> Vec<u8> {
    let mut p = Vec::new();
    write_varint(&mut p, eid as i64);
    p.extend_from_slice(&x.to_be_bytes());
    p.extend_from_slice(&y.to_be_bytes());
    p.extend_from_slice(&z.to_be_bytes());
    p.push(teleport_angle(yaw) as u8);
    p.push(teleport_angle(pitch) as u8);
    p.push(g as u8);
    p
}
fn head_rot(eid: i32, yaw: f32) -> Vec<u8> {
    connection_limits::entity_head_rotation(eid, angle(yaw) as u8)
}
// LOCK ORDER: acquires clients() internally — the caller must NOT
// hold clients().lock() (self-deadlock). Per-client field locks are
// fine: the client list is snapshotted before any field is touched.
/// Snapshot the client list and release the lock before handing it back. Every
/// caller must come through here, because sending while holding `clients()`
/// self-deadlocks: the send paths acquire it themselves. That was hit twice
/// before the rule was written down, so the rule is a function rather than a
/// comment that the next caller has to find.
fn client_snapshot() -> Vec<Arc<Client>> {
    clients().lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect()
}

/// Send one packet to every client the predicate accepts. The snapshot is taken
/// before any send, so the lock order above is structural rather than remembered.
/// The audience is a parameter, not a global read: the four broadcast helpers
/// are pinned by a test that hands them its own three clients, and that test
/// asserts that the *other* clients receive nothing. While the audience came
/// from `clients()`, any test running beside it that broadcast to the global
/// list wrote into those sockets and broke the negative assertions - measured
/// once in four eight-thread runs (`fanout_tests`, 68 bytes on the sender).
fn fanout_in<F, P>(audience: &[Arc<Client>], interested: P, mk: F)
where
    F: Fn(&Client) -> (i64, Vec<u8>),
    P: Fn(&Client) -> bool,
{
    let mut shared = None;
    fanout_shared_in(audience, interested, mk, &mut shared);
}

/// `fanout_in` with the broadcast's frame cache handed in rather than owned:
/// production callers pass a fresh `None`; a test keeps the cache afterwards
/// and reads `frame.encode_count()`, the direct proof that a fanout encoded
/// once for every identical packet instead of once per recipient.
fn fanout_shared_in<F, P>(
    audience: &[Arc<Client>],
    interested: P,
    mk: F,
    shared: &mut Option<BroadcastFrameCache>,
) where
    F: Fn(&Client) -> (i64, Vec<u8>),
    P: Fn(&Client) -> bool,
{
    for c in audience.iter() {
        if !interested(c) {
            continue;
        }
        let (id, packet) = mk(c);
        if let Ok(mut w) = c.sock.lock() {
            let _ = send_broadcast_frame(&mut w, shared, id, &packet);
        }
    }
}

/// Fan out one already-built payload without cloning it for each recipient.
/// The broadcast frame cache still handles each wire compression class once.
fn fanout_packet_in<P>(
    audience: &[Arc<Client>],
    interested: P,
    id: i64,
    packet: &[u8],
    shared: &mut Option<BroadcastFrameCache>,
) where
    P: Fn(&Client) -> bool,
{
    for c in audience.iter() {
        if !interested(c) {
            continue;
        }
        if let Ok(mut w) = c.sock.lock() {
            let _ = send_broadcast_frame(&mut w, shared, id, packet);
        }
    }
}

fn broadcast_packet(me_eid: i32, id: i64, packet: &[u8]) {
    let audience = client_snapshot();
    let mut shared = None;
    fanout_packet_in(&audience, |c| c.eid != me_eid, id, packet, &mut shared);
}

fn broadcast_seen_packet(eid: i32, id: i64, packet: &[u8]) {
    broadcast_seen_ex_packet(eid, 0, id, packet)
}

fn broadcast_seen_ex_packet(eid: i32, excl: i32, id: i64, packet: &[u8]) {
    let audience = client_snapshot();
    let mut shared = None;
    for client in audience.iter().filter(|c| c.eid != excl) {
        let seen = client.seen.lock().unwrap_or_else(|e| e.into_inner());
        if seen.contains(&eid) {
            if let Ok(mut socket) = client.sock.lock() {
                let _ = send_broadcast_frame(&mut socket, &mut shared, id, packet);
            }
        }
    }
}

fn broadcast<F: Fn(&Client) -> (i64, Vec<u8>)>(me_eid: i32, mk: F) {
    broadcast_in(&client_snapshot(), me_eid, mk)
}

/// Per-client non-window-0 menu stateId counters (e.g. `wid == 2` furnace,
/// `wid == 3` crafting) so open container traffic never mutates window 0's
/// `inv_state_id` (Vanilla `AbstractContainerMenu.stateId` is per-menu).
fn menu_state_ids() -> &'static Mutex<HashMap<(i32, u8), i32>> {
    static IDS: OnceLock<Mutex<HashMap<(i32, u8), i32>>> = OnceLock::new();
    IDS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn active_cursor_menu_wid(me: &Client) -> u8 {
    if me.open_chest.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
        1
    } else if me.open_furnace.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
        2
    } else if *me.open_table.lock().unwrap_or_else(|e| e.into_inner()) {
        3
    } else {
        0
    }
}

fn menu_state_reset(me: &Client, wid: u8) {
    if wid == 0 {
        return;
    }
    menu_state_ids()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert((me.eid, wid), 0);
}

fn menu_state_clear_client(eid: i32) {
    menu_state_ids()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|&(client_eid, _), _| client_eid != eid);
}

fn menu_state_next(me: &Client, wid: u8) -> i32 {
    let target = if wid == 0xff {
        active_cursor_menu_wid(me)
    } else {
        wid
    };
    match target {
        0 | 0xfe => inv_state_next(me),
        1 => {
            let mut sync = me.chest_sync.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(s) = sync.as_mut() {
                s.state_id = (s.state_id + 1) & 0x7fff;
                s.state_id
            } else {
                inv_state_next(me)
            }
        }
        other => {
            let mut map = menu_state_ids().lock().unwrap_or_else(|e| e.into_inner());
            let entry = map.entry((me.eid, other)).or_insert(0);
            *entry = (*entry + 1) & 0x7fff;
            *entry
        }
    }
}

/// The next container stateId for window 0 (`inv_state_id`), wrapping
/// like vanilla `AbstractContainerMenu.incrementStateId` (`& 0x7fff`).
fn inv_state_next(me: &Client) -> i32 {
    (me.inv_state_id.fetch_add(1, Ordering::Relaxed) + 1) & 0x7fff
}

/// Whether the stateId the client echoed on `0x0e` no longer matches the
/// authoritative counter for `wid`. Unknown windows are not validated.
fn container_state_stale(me: &Client, wid: u8, click_state_id: i32) -> bool {
    let expected = match wid {
        0 => me.inv_state_id.load(Ordering::Relaxed),
        1 => me
            .chest_sync
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map_or(0, |sync| sync.state_id),
        2 | 3 => menu_state_ids()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(me.eid, wid))
            .copied()
            .unwrap_or(0),
        _ => return false,
    };
    click_state_id != expected
}

/// The window-0 `0x13` SetContainerContent body `inventoryMenu.sendAllDataToRemote`
/// produces during `placeNewPlayer`: stateId, 46 slots, carried item. Built
/// without a `Client` so the join burst can emit it before registration.
fn container_content_body_zero(
    inv: &HashMap<i16, Stack>,
    cursor: &Stack,
    state_id: i32,
) -> Vec<u8> {
    let empty = Stack::default();
    let mut q = vec![0u8];
    write_varint(&mut q, i64::from(state_id));
    write_varint(&mut q, 46);
    for slot in 0..46i16 {
        q.extend_from_slice(&slot_wire(inv.get(&slot).unwrap_or(&empty)));
    }
    q.extend_from_slice(&slot_wire(cursor));
    q
}

/// Full `0x13` SetContainerContent resync after a stale stateId click: the
/// authoritative counter advances and every slot is resent, so the client and
/// server re-agree instead of drifting apart.
fn resend_container_content(me: &Client, wid: u8) {
    let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let cursor = me.cursor.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let empty = Stack::default();
    let mut q = vec![wid];
    match wid {
        0 => {
            write_varint(&mut q, i64::from(inv_state_next(me)));
            write_varint(&mut q, 46);
            for slot in 0..46i16 {
                q.extend_from_slice(&slot_wire(inv.get(&slot).unwrap_or(&empty)));
            }
        }
        1 => {
            let Some(window) = *me.open_chest.lock().unwrap_or_else(|e| e.into_inner()) else {
                return;
            };
            let slots = chest_window_slots(window);
            let state_id = {
                let mut sync = me.chest_sync.lock().unwrap_or_else(|e| e.into_inner());
                let sync = sync.get_or_insert_with(|| ChestSyncState {
                    window,
                    anchor: None,
                    state_id: 0,
                    last_slots: slots.clone(),
                });
                sync.state_id = (sync.state_id + 1) & 0x7fff;
                sync.last_slots = slots.clone();
                sync.state_id
            };
            write_varint(&mut q, i64::from(state_id));
            write_varint(&mut q, (slots.len() + 36) as i64);
            for stack in &slots {
                q.extend_from_slice(&slot_wire(stack));
            }
            for slot in 9..45i16 {
                q.extend_from_slice(&slot_wire(inv.get(&slot).unwrap_or(&empty)));
            }
        }
        2 => {
            let Some((dim, x, y, z)) = *me.open_furnace.lock().unwrap_or_else(|e| e.into_inner()) else {
                return;
            };
            write_varint(&mut q, i64::from(menu_state_next(me, 2)));
            write_varint(&mut q, 39);
            for stack in furnace_slot_snapshot_dim(dim, (x, y, z)) {
                q.extend_from_slice(&slot_wire(&stack));
            }
            for slot in 3..39i16 {
                q.extend_from_slice(&slot_wire(inv.get(&(slot + 6)).unwrap_or(&empty)));
            }
        }
        3 => {
            let craft9 = me.craft9.lock().unwrap_or_else(|e| e.into_inner()).clone();
            write_varint(&mut q, i64::from(menu_state_next(me, 3)));
            write_varint(&mut q, 46);
            let result = craft3_result(&craft9).unwrap_or_default();
            q.extend_from_slice(&slot_wire(&result));
            for slot in 1..=9i16 {
                q.extend_from_slice(&slot_wire(craft9.get(&slot).unwrap_or(&empty)));
            }
            for slot in 10..46i16 {
                q.extend_from_slice(&slot_wire(inv.get(&(slot - 1)).unwrap_or(&empty)));
            }
        }
        _ => return,
    }
    q.extend_from_slice(&slot_wire(&cursor));
    if let Ok(mut w) = me.sock.lock() {
        let _ = send_packet(&mut w, 0x13, q);
    }
}

/// Click-mode 5 (vanilla drag paint): button 0/4 begins a left/right drag,
/// 1/5 records a painted window slot, 2/6 ends the drag and distributes the
/// carried stack across the recorded slots.
fn drag_paint_click(me: &Client, slot: i16, button: i32) {
    // A drag never paints into a slot that would refuse the stack: a Shulker Box
    // container takes no shulker box (`ShulkerBoxSlot.mayPlace`), so those cells stay
    // out of the drag set. Both reads happen before the drag lock.
    let shulker_rows = (*me.open_chest.lock().unwrap_or_else(|e| e.into_inner()))
        .and_then(open_shulker_window_rows);
    let refuses = match shulker_rows {
        Some(shulker) if slot < shulker => {
            let cursor = me.cursor.lock().unwrap_or_else(|e| e.into_inner());
            cursor.1 > 0 && !shulker_menu_slot_accepts(cursor.0)
        }
        _ => false,
    };
    let mut dr = me.drag.lock().unwrap_or_else(|e| e.into_inner());
    match button {
        0 | 4 => {
            dr.0 = button;
            dr.1.clear();
        }
        1 | 5 => {
            if dr.0 >= 0 && dr.0 + 1 == button && !dr.1.contains(&slot) && !refuses {
                dr.1.push(slot);
            }
        }
        2 | 6 if dr.0 >= 0 && dr.0 + 2 == button => {
            let slots_taken = std::mem::take(&mut dr.1);
            dr.0 = -1;
            drop(dr);
            let mut cur = me.cursor.lock().unwrap_or_else(|e| e.into_inner());
            if cur.1 > 0 && !slots_taken.is_empty() {
                let right = dr_btn_right(button);
                // vanilla right-drag paints exactly 1 item per slot, and can
                // never consume more slots than the cursor holds
                let per = if right {
                    1
                } else {
                    (cur.1 as usize / slots_taken.len()) as u8
                };
                if per > 0 {
                    let slots_taken = if right {
                        slots_taken[..slots_taken.len().min(cur.1 as usize)].to_vec()
                    } else {
                        slots_taken
                    };
                    for wsl in slots_taken {
                        if cur.1 == 0 {
                            break;
                        }
                        paint_slot(me, wsl, per, &mut cur);
                    }
                    if cur.1 == 0 {
                        *cur = (0, 0, Vec::new());
                    }
                }
            }
        }
        _ => {}
    }
}

/// Entity metadata for `Entity.DATA_POSE` (index 6, `Pose`) plus
/// `LivingEntity.DATA_SLEEPING_POS_ID` (index 14, `OptionalBlockPos`). Vanilla
/// broadcasts the full entity data on pose changes; for parity of the sleep
/// animation these two entries suffice.
///
/// The bed row is `OptionalBlockPos`: the presence flag, then the packed
/// position. A `SnifferState` VarInt there reads every following byte of the
/// body at the wrong offset and the 1.21.1 client throws.
fn sleep_meta_pkt(eid: i32, sleeping: bool, bed: (i32, i32, i32)) -> Vec<u8> {
    encode_set_entity_data_checked(
        eid,
        &[
            MetaEntry::new(
                META_INDEX_POSE,
                MetaValue::Pose(if sleeping { POSE_SLEEPING } else { POSE_STANDING }),
            ),
            MetaEntry::new(
                META_INDEX_SLEEPING_POS,
                MetaValue::OptionalBlockPos(sleeping.then_some(bed)),
            ),
        ],
    )
}

fn broadcast_sleep_pose(me: &Client, sleeping: bool, bed: (i32, i32, i32)) {
    let pkt = sleep_meta_pkt(me.eid, sleeping, bed);
    broadcast_seen_packet(me.eid, 0x58, &pkt);
    // A player normally does not track their own entity in `seen`, but the
    // vanilla client still needs its own pose/optional-bed metadata to show
    // the sleeping pose and the Leave Bed button.
    if let Ok(mut sock) = me.sock.lock() {
        let _ = send_packet(&mut sock, 0x58, pkt);
    }
}

/// Toggle the `occupied` block-state property on both halves of a bed and
/// broadcast the block update to dimension trackers.
fn set_bed_occupied(dim: DimId, bed: (i32, i32, i32), occupied: bool) {
    let Some(reg) = block_registry::breg() else {
        return;
    };
    let state = block_at_dim(dim, bed.0, bed.1, bed.2);
    if !is_bed_state(state) {
        return;
    }
    let val = if occupied { "true" } else { "false" };
    if let (Some(part), Some(facing)) = (
        reg.get_prop(state, "part"),
        reg.get_prop(state, "facing"),
    ) {
        if let Some((head, foot)) = bed_head_and_foot(bed.0, bed.1, bed.2, &part, &facing) {
            for (bx, by, bz) in [head, foot] {
                let st = block_at_dim(dim, bx, by, bz);
                if is_bed_state(st) {
                    let nst = reg.with_prop(st, "occupied", val);
                    if nst != st {
                        set_block_dim(dim, bx, by, bz, nst);
                        note_block_update_dim(dim, bx, by, bz, nst);
                    }
                }
            }
            return;
        }
    }
    let nst = reg.with_prop(state, "occupied", val);
    if nst != state {
        set_block_dim(dim, bed.0, bed.1, bed.2, nst);
        note_block_update_dim(dim, bed.0, bed.1, bed.2, nst);
    }
}

/// Protocol 767 S2C `0x03` Animate (`LEAVE_BED` = 2): notify observers and the
/// waking player to leave the bed pose.
fn broadcast_leave_bed_animate(me: &Client) {
    let mut pkt = Vec::with_capacity(6);
    write_varint(&mut pkt, i64::from(me.eid));
    pkt.push(2u8); // LEAVE_BED
    broadcast_seen_packet(me.eid, 0x03, &pkt);
    if let Ok(mut sock) = me.sock.lock() {
        let _ = send_packet(&mut sock, 0x03, pkt);
    }
}

/// Wake the player if they are in a bed: clear the state, unmark bed occupancy,
/// restore the pose, and broadcast `0x03` Animate (`LEAVE_BED`). Returns true
/// when the player was sleeping.
fn wake_if_sleeping(me: &Client) -> bool {
    if let Some(state) = me.sleeping.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
        set_bed_occupied(dim, state.bed, false);
        broadcast_sleep_pose(me, false, state.bed);
        broadcast_leave_bed_animate(me);
        true
    } else {
        false
    }
}

/// Vanilla `ServerLevel.wakeUpAllPlayers` + `advanceWeatherCycle` on the night
/// skip: jump to the next morning, clear rain/thunder and wake every sleeper.
fn skip_night() {
    if !megu_core::world_cycle::VanillaSleepState::can_sleep_through_nights(
        gr_players_sleeping_percentage(),
    ) {
        return;
    }
    let daylight_cycle = gamerule_live_value("doDaylightCycle") != 0;
    let weather_cycle = gamerule_live_value("doWeatherCycle") != 0;
    // `ServerLevel`'s sleep skip is the next multiple of a full day, truncated
    // the way Java's `nextDay - nextDay % 24000L` truncates — gated by
    // `doDaylightCycle`.
    let current = WORLD_TIME.load(Ordering::Relaxed);
    let morning = if daylight_cycle {
        let target = megu_core::world_cycle::VanillaSleepState::sleep_skip_target_time(
            i64::try_from(current).unwrap_or(i64::MAX),
        );
        let next = u64::try_from(target).unwrap_or(current);
        WORLD_TIME.store(next, Ordering::Relaxed);
        next
    } else {
        current
    };
    // `RAINING`/`THUNDERING` count the remaining ticks of weather — cleared
    // only when `doWeatherCycle` is enabled.
    if weather_cycle {
        RAINING.store(0, Ordering::Relaxed);
        THUNDERING.store(0, Ordering::Relaxed);
    }
    let all_clients = client_snapshot();
    let world_age = TICK_IDX.load(Ordering::Relaxed) as i64;
    let mut tm = Vec::with_capacity(16);
    tm.extend_from_slice(&world_age.to_be_bytes());
    tm.extend_from_slice(&(morning as i64).to_be_bytes());
    let mut end_rain = vec![2u8]; // END_RAINING
    end_rain.extend_from_slice(&0f32.to_be_bytes());
    let mut rain_level = vec![7u8]; // RAIN_LEVEL_CHANGE(0.0)
    rain_level.extend_from_slice(&0f32.to_be_bytes());
    let mut thunder_level = vec![8u8]; // THUNDER_LEVEL_CHANGE(0.0)
    thunder_level.extend_from_slice(&0f32.to_be_bytes());
    for c in &all_clients {
        let is_overworld = *c.dim.lock().unwrap_or_else(|e| e.into_inner()) == DimId::Overworld;
        if is_overworld {
            if let Ok(mut w) = c.sock.lock() {
                if daylight_cycle {
                    let _ = send_packet(&mut w, 0x64, tm.clone());
                }
                if weather_cycle {
                    let _ = send_packet(&mut w, 0x22, end_rain.clone());
                    let _ = send_packet(&mut w, 0x22, rain_level.clone());
                    let _ = send_packet(&mut w, 0x22, thunder_level.clone());
                }
            }
        }
        if wake_if_sleeping(c) {
            let line = system_chat(&format!("{} slept through the night", c.name));
            broadcast_packet(-1, 0x6c, &line);
        }
    }
}

/// The Overworld player counts `SleepStatus` reads: how many are lying down
/// with their 100-tick timer elapsed, and how many the dimension holds. Sleeping
/// outside the Overworld is not counted — vanilla's `SleepStatus` is per level,
/// and the nether/end bed rules refuse a bed there in the first place.
fn sleep_status_counts(
    players: impl IntoIterator<Item = (DimId, bool, Option<u32>)>,
) -> (u32, u32) {
    players
        .into_iter()
        .filter(|(dim, spectator, _)| *dim == DimId::Overworld && !spectator)
        .fold((0u32, 0u32), |(sleeping, active), (_, _, ticks)| {
            (
                sleeping + u32::from(ticks.is_some_and(|ticks| ticks >= 100)),
                active + 1,
            )
        })
}

/// `SleepStatus.areEnoughSleeping` + `ServerLevel.canSleepThroughNights` for the
/// counts [`sleep_status_counts`] returns: `playersSleepingPercentage` in
/// `0..=100` needs `max(1, ceil(all * pct / 100))` sleepers, and anything above
/// `100` can never be met, however many players are in bed.
fn sleep_skip_allowed(sleeping: u32, all: u32, percentage: i32) -> bool {
    use megu_core::world_cycle::VanillaSleepState;
    VanillaSleepState::can_sleep_through_nights(percentage)
        && VanillaSleepState::enough_players_sleeping(all, sleeping, percentage)
}

/// `ServerPlayer.startSleepInBed`'s night gate: `!Level.isDay()`, from the live
/// day clock and the storm flags. The audited windows — `12542..=23459` clear,
/// `12010..=23991` raining, any hour while thundering — come from the shared
/// world-cycle rules rather than a literal here, so a bed refuses daylight at
/// exactly the sky-darkening threshold the client renders.
fn sleep_window_open() -> bool {
    megu_core::world_cycle::VanillaSleepState::is_sleep_time(
        i64::try_from(WORLD_TIME.load(Ordering::Relaxed)).unwrap_or(i64::MAX),
        RAINING.load(Ordering::Relaxed) > 0,
        THUNDERING.load(Ordering::Relaxed) > 0,
    )
}

/// One server tick of sleep bookkeeping: wake on fresh damage, age every
/// sleeper, then run vanilla's `SleepStatus.areEnoughSleeping` gate once at
/// least one player has slept for 100 ticks.
fn sleep_tick() {
    let clients = client_snapshot();
    let mut any_ready = false;
    for c in &clients {
        let dim = *c.dim.lock().unwrap_or_else(|e| e.into_inner());
        let mut sl = c.sleeping.lock().unwrap_or_else(|e| e.into_inner());
        let Some(mut state) = *sl else {
            continue;
        };
        let last_hurt = *c.last_hurt.lock().unwrap_or_else(|e| e.into_inner());
        let bed = state.bed;
        let bed_broken = state.had_bed && !is_bed_state(block_at_dim(dim, bed.0, bed.1, bed.2));
        if last_hurt > state.last_hurt || bed_broken {
            *sl = None;
            drop(sl);
            if !bed_broken {
                set_bed_occupied(dim, bed, false);
            }
            broadcast_sleep_pose(c, false, bed);
            broadcast_leave_bed_animate(c);
            continue;
        }
        state.ticks = state.ticks.saturating_add(1);
        if state.ticks >= 100 {
            any_ready = true;
        }
        *sl = Some(state);
    }
    if !any_ready {
        return;
    }
    // Vanilla counts everyone in the Overworld (awake or asleep) in the
    // denominator; `playersSleepingPercentage` > 100 can never be met.
    let (sleeping, all) = sleep_status_counts(clients.iter().map(|c| {
        let dim = *c.dim.lock().unwrap_or_else(|e| e.into_inner());
        let spectator = c.is_spectator();
        let ticks = c.sleeping.lock().unwrap_or_else(|e| e.into_inner()).map(|s| s.ticks);
        (dim, spectator, ticks)
    }));
    if all == 0 {
        return;
    }
    // `0` means a single sleeper can skip the night once they are done lying
    // down; `> 100` disables sleep-skipping entirely.
    if sleep_skip_allowed(sleeping, all, gr_players_sleeping_percentage()) {
        skip_night();
    }
}

/// Bed use at night: vanilla `startSleepInBed` — mark the player sleeping
/// (respawn was already set by the caller) and broadcast the pose change so
/// observers see the lying-down animation. Actual time travel happens in
/// `sleep_tick` after 100 slept ticks.
fn enter_bed(me: &Client, x: i32, y: i32, z: i32) {
    let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
    let had_bed = is_bed_state(block_at_dim(dim, x, y, z));
    if had_bed {
        set_bed_occupied(dim, (x, y, z), true);
    }
    *me.sleeping.lock().unwrap_or_else(|e| e.into_inner()) = Some(Sleeping {
        bed: (x, y, z),
        ticks: 0,
        last_hurt: *me.last_hurt.lock().unwrap_or_else(|e| e.into_inner()),
        had_bed,
    });
    broadcast_sleep_pose(me, true, (x, y, z));
}

type BedBlockPos = (i32, i32, i32);

fn bed_head_and_foot(
    x: i32,
    y: i32,
    z: i32,
    part: &str,
    facing: &str,
) -> Option<(BedBlockPos, BedBlockPos)> {
    let (dx, dz) = match facing {
        "north" => (0, -1),
        "south" => (0, 1),
        "east" => (1, 0),
        "west" => (-1, 0),
        _ => return None,
    };
    let clicked = (x, y, z);
    let other = match part {
        "head" => (x - dx, y, z - dz),
        "foot" => (x + dx, y, z + dz),
        _ => return None,
    };
    Some(if part == "head" {
        (clicked, other)
    } else {
        (other, clicked)
    })
}

/// `Direction`'s horizontal step: north/south/east/west as `(dx, dz)`.
fn horizontal_step(name: &str) -> Option<(i32, i32)> {
    match name {
        "north" => Some((0, -1)),
        "south" => Some((0, 1)),
        "east" => Some((1, 0)),
        "west" => Some((-1, 0)),
        _ => None,
    }
}

/// `Direction.getClockWise()` on the horizontal faces — north→east, east→south,
/// south→west, west→north, which is `(-dz, dx)` on the step.
fn horizontal_clockwise((dx, dz): (i32, i32)) -> (i32, i32) {
    (-dz, dx)
}

/// `Direction.isFacingAngle(float)`: the step has a positive dot product with
/// the yaw's facing vector, so a player looking along `step` faces it.
fn direction_is_facing_angle((dx, dz): (i32, i32), yaw: f32) -> bool {
    let radians = f64::from(yaw) * std::f64::consts::PI / 180.0;
    f64::from(dx) * -radians.sin() + f64::from(dz) * radians.cos() > 0.0
}

/// Whether a state is a bed: the `minecraft:beds` tag, with the `<colour>_bed`
/// name as the fallback while the tag table is not loaded.
fn is_bed_state(state: u32) -> bool {
    block_registry::breg().is_some_and(|registry| {
        registry.in_tag(state, "minecraft:beds") || registry.name_of(state).ends_with("_bed")
    })
}

/// Whether a state is the respawn anchor block (`RespawnAnchorBlock`).
fn is_respawn_anchor_state(state: u32) -> bool {
    block_registry::breg()
        .is_some_and(|registry| registry.name_of(state) == "minecraft:respawn_anchor")
}

/// `Block.isPossibleToRespawnInThis`: a cell that is neither solid nor liquid.
/// "Solid" here is `BlockState.isSolid` (`dtb$a.e`, the shape heuristic the port
/// tables as `is_legacy_solid`), not `blocksMotion`: a sign cell has a collision
/// but is still a legal forced respawn, and vanilla's predicate says so.
fn possible_to_respawn_in_this(state: u32) -> bool {
    block_registry::breg().is_some_and(|registry| {
        !registry.is_legacy_solid(state) && !registry.is_liquid(state)
    })
}

