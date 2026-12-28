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
/// Vanilla `Container.getMaxStackSize()` default for a plain slot; the
/// `paint_stack_into_slot` helper bounds every painted cell by
/// `slot_max.min(item_max)`.
const VANILLA_SLOT_MAX: i64 = 64;
#[derive(Default, Clone)]
struct QuickCraftState { status: i32, kind: i32, slots: Vec<i16> }
fn can_item_quick_replace(slot: Option<&Stack>, carried: &Stack, ignore_count: bool) -> bool {
    match slot {
        None => true,
        Some(st) if st.1 == 0 => true,
        Some(st) => st.0 == carried.0 && st.2 == carried.2
            && i64::from(st.1) + if ignore_count { 0 } else { i64::from(carried.1) } <= stack_max_of(carried),
    }
}
fn quickcraft_place_count(slots_len: usize, kind: i32, stack: &Stack) -> i64 {
    match kind {
        0 if slots_len > 0 => (f64::from(stack.1) / slots_len as f64).floor() as i64,
        1 => 1,
        2 => stack_max_of(stack),
        _ => i64::from(stack.1),
    }
}
fn quickcraft_header(button: i32) -> i32 { button & 3 }
fn quickcraft_type(button: i32) -> i32 { (button >> 2) & 3 }
fn live_valid_quickcraft_type(kind: i32, creative: bool) -> bool {
    matches!(kind, 0 | 1) || (kind == 2 && creative)
}
fn legacy_slot_may_place(me: &Client, wsl: i16, stack: &Stack) -> bool {
    if wsl < 0 { return false; }
    if let Some(open) = *me.open_chest.lock().unwrap_or_else(|e| e.into_inner()) {
        let rows = chest_window_slot_count(open);
        if wsl >= rows + 36 { return false; }
        return !(wsl < rows && open_shulker_window_rows(open).is_some_and(|s| wsl < s)
            && !shulker_menu_slot_accepts(stack.0));
    }
    if me.open_furnace.lock().unwrap_or_else(|e| e.into_inner()).is_some() { return (3..39).contains(&wsl); }
    if *me.open_table.lock().unwrap_or_else(|e| e.into_inner()) { return (1..=45).contains(&wsl); }
    (9..=45).contains(&wsl) || (1..=4).contains(&wsl)
        || ((5..=8).contains(&wsl) && armor_slot_for(stack.0) == wsl)
}
fn drag_paint_click(me: &Client, slot: i16, button: i32) {
    let (header, kind) = (quickcraft_header(button), quickcraft_type(button));
    let carried = me.cursor.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut dr = me.drag.lock().unwrap_or_else(|e| e.into_inner());
    match header {
        0 => { dr.1.clear(); dr.0 = if carried.1 == 0 || kind > 1 { -1 } else { button }; }
        1 => {
            let active = dr.0 >= 0 && quickcraft_header(dr.0) == 0 && quickcraft_type(dr.0) == kind;
            if active && !dr.1.contains(&slot) && carried.1 > 0
                && (kind == 2 || i32::from(carried.1) > dr.1.len() as i32)
                && legacy_slot_may_place(me, slot, &carried)
            {
                let existing = open_window_slot_stack(me, slot);
                if existing.is_some() && can_item_quick_replace(existing.as_ref(), &carried, true) { dr.1.push(slot); }
            }
        }
        2 => {
            let active = dr.0 >= 0 && quickcraft_header(dr.0) == 0 && quickcraft_type(dr.0) == kind;
            let painted = std::mem::take(&mut dr.1);
            dr.0 = -1;
            drop(dr);
            if !active || carried.1 == 0 || painted.is_empty() { return; }
            let mut cur = me.cursor.lock().unwrap_or_else(|e| e.into_inner());
            if cur.1 == 0 { return; }
            let painted_len = painted.len();
            if kind != 2 && i64::from(cur.1) < painted_len as i64 { return; }
            let per = quickcraft_place_count(painted_len, kind, &cur).clamp(0, 255) as u8;
            if per == 0 { return; }
            for wsl in painted {
                if cur.1 == 0 { break; }
                let Some(existing) = open_window_slot_stack(me, wsl) else { continue; };
                if !can_item_quick_replace(Some(&existing), &cur, true) || !legacy_slot_may_place(me, wsl, &cur) { continue; }
                paint_slot(me, wsl, per, &mut cur);
            }
            if cur.1 == 0 { *cur = (0, 0, Vec::new()); }
        }
        _ => {}
    }
}
#[derive(Default)]
struct LiveSlotEffects {
    brewing: bool, crafter: bool, container: bool, horse: Option<(i32, Stack)>,
    offer: bool, wear_anvil: bool, anvil_used: bool, crafted: Vec<Stack>,
}
fn live_slot_update<R>(
    session: &mut LiveMenuSession, slot: i16, slots: i16, fx: &mut LiveSlotEffects,
    f: impl FnOnce(&mut Stack) -> (bool, R),
) -> Option<R> {
    let idx = usize::try_from(slot).ok()?;
    if idx >= slots as usize { return None; }
    let anchor = session.anchor;
    let mut inputs = session.menu.input_slots();
    if let Some(target) = inputs.get_mut(idx) { let (_, r) = f(&mut **target); return Some(r); }
    drop(inputs);
    match &mut session.menu {
        LiveMenu::Brewing => {
            let mut store = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner());
            let (changed, r) = f(store.brewing_stand_mut(anchor?)?.menu.slots.get_mut(idx)?);
            if changed { fx.brewing = true; }
            Some(r)
        }
        LiveMenu::Crafter => {
            let mut store = live_block_entities().lock().unwrap_or_else(|e| e.into_inner());
            let (_, LiveBlockEntity::Crafter(crafter, _)) = store.entries.get_mut(&anchor?)? else { return None; };
            if idx >= 9 || crafter.disabled[idx] || crafter.loot_table.is_some() { return None; }
            let mut target = crafter.slots().get(idx).and_then(|i| i.as_ref()).and_then(BlockEntityItem::to_stack).unwrap_or_default();
            let (changed, r) = f(&mut target);
            if changed && crafter.set_slot(idx, BlockEntityItem::from_stack(&target)) { fx.crafter = true; }
            Some(r)
        }
        LiveMenu::Container(menu) => {
            let (dim, x, y, z) = anchor?;
            let menu = *menu;
            container_menu_with_slots_mut(dim, (x, y, z), menu, |stacks| {
                let (changed, r) = f(stacks.get_mut(idx)?);
                if changed { fx.container = true; }
                Some(r)
            }).flatten()
        }
        LiveMenu::Horse { entity_id, is_llama } => {
            let (eid, llama) = (*entity_id, *is_llama);
            if idx == 0 && !llama {
                let mut target = if is_mob_saddled(eid) { name_to_item("saddle").map_or_else(Stack::default, |id| (id, 1, Vec::new())) } else { Stack::default() };
                let (changed, r) = f(&mut target);
                if changed {
                    let now = target.1 > 0;
                    let mut s = saddled_mobs().lock().unwrap_or_else(|e| e.into_inner());
                    if now { s.insert(eid); } else { s.remove(&eid); }
                    drop(s);
                    if let Some(NativeUtilityState::Equine(eq)) = live_native_utility_states().lock().unwrap_or_else(|e| e.into_inner()).get_mut(&eid) { eq.saddled = now; }
                }
                Some(r)
            } else if idx == 1 {
                let mut target = live_wolf_body_armor(eid).unwrap_or_default();
                let (changed, r) = f(&mut target);
                if changed {
                    let mut worn = wolf_body_armor().lock().unwrap_or_else(|e| e.into_inner());
                    if target.1 > 0 { worn.insert(eid, target.clone()); } else { worn.remove(&eid); }
                    drop(worn);
                    fx.horse = Some((eid, target));
                }
                Some(r)
            } else { None }
        }
        _ => None,
    }
}
fn live_slot_stack(session: &mut LiveMenuSession, slot: i16, slots: i16) -> Option<Stack> {
    let mut fx = LiveSlotEffects::default();
    let mut out = None;
    live_slot_update(session, slot, slots, &mut fx, |st| { out = Some(st.clone()); (false, ()) });
    out
}
fn live_slot_limit(session: &LiveMenuSession, slot: i16, slots: i16, output: i16, stack: &Stack) -> u8 {
    if slot < 0 || slot == output { return 0; }
    let idx = slot as usize;
    if idx >= slots as usize { return 0; }
    match &session.menu {
        LiveMenu::Brewing => match idx {
            0..=2 => u8::from(matches!(item_to_name(stack.0), Some("potion" | "splash_potion" | "lingering_potion" | "glass_bottle"))),
            3 => u8::from(item_to_name(stack.0).and_then(BrewingIngredient::from_item).is_some()) * stack_max_of(stack).min(VANILLA_SLOT_MAX) as u8,
            4 => u8::from(item_to_name(stack.0) == Some("blaze_powder")) * stack_max_of(stack).min(VANILLA_SLOT_MAX) as u8,
            _ => 0,
        },
        LiveMenu::Crafter => {
            let Some(key) = session.anchor else { return 0; };
            let store = live_block_entities().lock().unwrap_or_else(|e| e.into_inner());
            let Some((_, LiveBlockEntity::Crafter(crafter, _))) = store.entries.get(&key) else { return 0; };
            if idx >= 9 || crafter.disabled[idx] || crafter.loot_table.is_some() || BlockEntityItem::from_stack(stack).is_none() { return 0; }
            stack_max_of(stack).min(VANILLA_SLOT_MAX) as u8
        }
        LiveMenu::Container(menu) => if idx < menu.container_slots().unwrap_or(0) as usize { stack_max_of(stack).min(VANILLA_SLOT_MAX) as u8 } else { 0 },
        _ => live_input_limit(&session.menu, idx, stack),
    }
}
fn live_result_preview(c: &Client, session: &mut LiveMenuSession) -> Stack {
    let creative = *c.gm.lock().unwrap_or_else(|e| e.into_inner()) == 1;
    let (anchor, window) = (session.anchor, session.id);
    match &mut session.menu {
        LiveMenu::Anvil(menu) => {
            let name = anvil_hover_name(&menu.left);
            menu.result_with_cost(&name, creative).1.map_or_else(|_| Stack::default(), |r| r.stack)
        }
        LiveMenu::Smithing(menu) => live_smithing_result(&menu.template, &menu.base, &menu.addition).unwrap_or_default(),
        LiveMenu::Stonecutter(menu) => live_stonecutter_result(menu),
        LiveMenu::Grindstone(menu) => menu.compute().map_or_else(Stack::default, |(r, _)| r),
        LiveMenu::Loom(menu) => live_loom_result(menu),
        LiveMenu::Cartography(menu) => {
            menu.map_state = live_map_state_existing(&menu.map);
            menu.preview().map_or_else(Stack::default, |(mut r, state)| { comp_set_varint(&mut r.2, COMP_MAP_ID, state.map_id); r })
        }
        LiveMenu::Merchant(id, menu) => live_merchant_offers(*id, window).and_then(|merchant| {
            menu.active_offer(&merchant.offers, &MerchantItems(&merchant_item_comps)).map(|i| merchant.offers[i].result.clone())
        }).unwrap_or_default(),
        LiveMenu::Crafter => {
            let Some(key) = anchor else { return Stack::default(); };
            let store = live_block_entities().lock().unwrap_or_else(|e| e.into_inner());
            let Some((_, LiveBlockEntity::Crafter(crafter, _))) = store.entries.get(&key) else { return Stack::default(); };
            live_crafter_recipe(crafter.slots()).and_then(|(result, _)| result.to_stack()).unwrap_or_default()
        }
        _ => Stack::default(),
    }
}
#[derive(Default)]
struct LiveResultTake {
    output: Option<Stack>, inventory: Option<HashMap<i16, Stack>>, offer: bool,
    wear_anvil: bool, anvil_used: bool, grind_xp: i64, carto_state: Option<MapState>,
    crafted: Vec<Stack>,
}
fn live_take_result_raw(
    c: &Client, session: &mut LiveMenuSession, inventory: &HashMap<i16, Stack>,
    quick_move: bool, receive: &mut dyn FnMut(&Stack) -> bool,
) -> LiveResultTake {
    let mut out = LiveResultTake::default();
    match &mut session.menu {
        LiveMenu::Anvil(menu) => {
            let name = anvil_hover_name(&menu.left);
            let creative = *c.gm.lock().unwrap_or_else(|e| e.into_inner()) == 1;
            let _ = send_player_xp(c, |xp| {
                if let Some(result) = menu.take_result(&name, xp, creative, |r| receive(r), || Some((world_rng::next_u64() >> 40) as f32 / 16_777_216.0)) {
                    out.wear_anvil = result.damage_anvil;
                    out.anvil_used = true;
                    out.crafted.push(result.output.clone());
                    out.output = Some(result.output);
                }
                Ok(())
            });
        }
        LiveMenu::Smithing(menu) => {
            out.output = live_smithing_take(menu, |r| receive(r));
            if let Some(t) = &out.output { out.crafted.push(t.clone()); }
        }
        LiveMenu::Stonecutter(menu) => if quick_move {
            let (mut trial, mut crafted) = (inventory.clone(), None);
            while menu.input.1 > 0 {
                let result = live_stonecutter_result(menu);
                if result.1 == 0 { break; }
                let (mut next_trial, mut remainder) = (trial.clone(), result);
                if !move_item_stack_to(&mut next_trial, &mut remainder, LIVE_PLAYER_SLOTS, true) || remainder.1 != 0 { break; }
                let Some(taken) = live_stonecutter_take(menu) else { break; };
                trial = next_trial;
                out.crafted.push(taken.clone());
                crafted = Some(taken);
            }
            if crafted.is_some() { out.inventory = Some(trial); }
            out.output = crafted;
        } else {
            let result = live_stonecutter_result(menu);
            if result.1 != 0 && receive(&result) {
                out.output = live_stonecutter_take(menu);
                if let Some(t) = &out.output { out.crafted.push(t.clone()); }
            }
        },
        LiveMenu::Grindstone(menu) => if let Some((result, _)) = menu.compute() {
            if receive(&result) {
                let roll = (world_rng::next_u64() >> 11) as f64 / 9_007_199_254_740_992.0;
                if let Some((output, xp)) = menu.take_result(roll) {
                    out.grind_xp = xp;
                    out.crafted.push(output.clone());
                    out.output = Some(output);
                }
            }
        },
        LiveMenu::Loom(menu) => {
            let result = live_loom_result(menu);
            if result.1 != 0 && receive(&result) {
                if let Some((mut output, layers)) = menu.take_result() {
                    comp_set(&mut output.2, COMP_BANNER_PATTERNS, live_banner_patterns_data(&layers));
                    out.crafted.push(output.clone());
                    out.output = Some(output);
                }
            }
        }
        LiveMenu::Cartography(menu) => {
            menu.map_state = live_map_state_existing(&menu.map);
            if let Some((result, _)) = menu.preview() {
                if receive(&result) {
                    let new_map_id = if item_to_name(menu.addition.0) == Some("paper") { live_next_map_id() } else { -1 };
                    if let Some((output, state)) = menu.take_result(new_map_id) {
                        out.carto_state = Some(state);
                        out.crafted.push(output.clone());
                        out.output = Some(output);
                    }
                }
            }
        }
        LiveMenu::Merchant(id, menu) => {
            let mut traders = live_wandering_traders().lock().unwrap_or_else(|e| e.into_inner());
            let items = MerchantItems(&merchant_item_comps);
            let result = if let Some(trader) = traders.get_mut(id) {
                menu.active_offer(&trader.offers, &items).and_then(|index| {
                    let offer = &mut trader.offers[index];
                    if trader.customer != Some(c.uuid) || !receive(&offer.result) { return None; }
                    offer.take(&mut menu.payments, &items).ok()?;
                    Some(offer.result.clone())
                })
            } else {
                drop(traders);
                let mut villagers = live_villagers().lock().unwrap_or_else(|e| e.into_inner());
                villagers.get_mut(id).and_then(|villager| {
                    let index = menu.active_offer(&villager.offers, &items)?;
                    receive(&villager.offers[index].result).then_some(())?;
                    villager.trade(c.uuid, menu, &items).map(|trade| trade.result)
                })
            };
            out.offer = result.is_some();
            out.output = result;
        }
        _ => {}
    }
    out
}
fn apply_live_result_world(c: &Client, session: &LiveMenuSession, grind_xp: i64, carto_state: Option<&MapState>) {
    if grind_xp > 0 {
        let (dim, x, y, z) = if let Some((dim, bx, by, bz)) = session.anchor {
            (dim, f64::from(bx) + 0.5, f64::from(by) + 0.5, f64::from(bz) + 0.5)
        } else {
            let (dim, px, py, pz, ..) = client_dim_pos(c);
            (dim, px, py, pz)
        };
        xp_spawn_dim(dim, x, y, z, grind_xp.min(i64::from(i16::MAX)) as i16);
    }
    if let Some(state) = carto_state {
        live_map_states().lock().unwrap_or_else(|e| e.into_inner()).insert(state.map_id, state.clone());
    }
}
fn take_live_result_into_effects(
    c: &Client, session: &mut LiveMenuSession, inventory: &HashMap<i16, Stack>, fx: &mut LiveSlotEffects,
) -> Option<Stack> {
    let mut receive = |_: &Stack| true;
    let take = live_take_result_raw(c, session, inventory, false, &mut receive);
    fx.offer |= take.offer;
    fx.wear_anvil |= take.wear_anvil;
    fx.anvil_used |= take.anvil_used;
    fx.crafted.extend(take.crafted.iter().cloned());
    apply_live_result_world(c, session, take.grind_xp, take.carto_state.as_ref());
    take.output
}
fn live_window_slot_count(session: &LiveMenuSession, slots: i16) -> i16 {
    slots + if matches!(session.menu, LiveMenu::Crafter) { 37 } else { 36 }
}
fn live_window_stack(
    session: &mut LiveMenuSession, inventory: &HashMap<i16, Stack>,
    slot: i16, slots: i16, output: i16,
) -> Option<Stack> {
    if slot < 0 { return None; }
    if slot >= slots && slot < slots + 36 {
        return Some(inventory.get(&(slot - slots + 9)).cloned().unwrap_or_default());
    }
    if output >= 0 && slot == output { return Some(Stack::default()); }
    if slot < slots { return live_slot_stack(session, slot, slots); }
    None
}
fn live_quick_craft(
    c: &Client, session: &mut LiveMenuSession, inventory: &mut HashMap<i16, Stack>,
    cursor: &mut Stack, slot: i16, button: i8, slots: i16, output: i16,
) -> LiveSlotEffects {
    let mut fx = LiveSlotEffects::default();
    let creative = *c.gm.lock().unwrap_or_else(|e| e.into_inner()) == 1;
    let (old, header, kind) = (session.quickcraft.status, quickcraft_header(i32::from(button)), quickcraft_type(i32::from(button)));
    session.quickcraft.status = header;
    if !((old == 1 && header == 2) || old == header) || cursor.1 == 0 {
        session.quickcraft.status = 0;
        session.quickcraft.slots.clear();
        return fx;
    }
    if header == 0 {
        session.quickcraft.kind = kind;
        session.quickcraft.status = if live_valid_quickcraft_type(kind, creative) { 1 } else { 0 };
        session.quickcraft.slots.clear();
        return fx;
    }
    if header == 1 {
        let Some(existing) = live_window_stack(session, inventory, slot, slots, output) else { return fx; };
        let limit = if slot >= slots && slot < slots + 36 { stack_max_of(cursor).min(VANILLA_SLOT_MAX) as u8 }
            else { live_slot_limit(session, slot, slots, output, cursor) };
        if can_item_quick_replace(Some(&existing), cursor, true) && limit > 0
            && (kind == 2 || i32::from(cursor.1) > session.quickcraft.slots.len() as i32)
            && !session.quickcraft.slots.contains(&slot) { session.quickcraft.slots.push(slot); }
        return fx;
    }
    let (painted, kind) = (std::mem::take(&mut session.quickcraft.slots), session.quickcraft.kind);
    session.quickcraft.status = 0;
    if painted.is_empty() { return fx; }
    let (copy, painted_len) = (cursor.clone(), painted.len());
    if painted_len == 1 {
        if kind > 1 { return fx; }
        let wsl = painted[0];
        let Some(existing) = live_window_stack(session, inventory, wsl, slots, output) else { return fx; };
        if !can_item_quick_replace(Some(&existing), cursor, true) { return fx; }
        if wsl >= slots && wsl < slots + 36 { click_slot(inventory, cursor, wsl - slots + 9, kind as i8); return fx; }
        let limit = live_slot_limit(session, wsl, slots, output, cursor);
        if limit == 0 { return fx; }
        live_slot_update(session, wsl, slots, &mut fx, |st| {
            let before = st.clone();
            click_live_input(st, cursor, kind as i8, limit);
            (st.clone() != before, ())
        });
        return fx;
    }
    let per = quickcraft_place_count(painted_len, kind, &copy);
    if per <= 0 { return fx; }
    let mut remaining = i64::from(copy.1);
    for wsl in painted {
        let Some(existing) = live_window_stack(session, inventory, wsl, slots, output) else { continue; };
        if !can_item_quick_replace(Some(&existing), &copy, true) { continue; }
        let player = wsl >= slots && wsl < slots + 36;
        let limit = if player { stack_max_of(&copy) } else { i64::from(live_slot_limit(session, wsl, slots, output, &copy)) };
        if limit <= 0 || (kind != 2 && i64::from(copy.1) < painted_len as i64) { continue; }
        let cap = limit.min(stack_max_of(&copy)).min(VANILLA_SLOT_MAX);
        let place = (per + i64::from(existing.1)).min(cap);
        let add = place - i64::from(existing.1);
        if add <= 0 { continue; }
        let new_stack = (copy.0, place.clamp(0, 255) as u8, copy.2.clone());
        if player { inventory.insert(wsl - slots + 9, new_stack); }
        else { live_slot_update(session, wsl, slots, &mut fx, move |st| { *st = new_stack; (true, ()) }); }
        remaining -= add;
    }
    *cursor = if remaining > 0 { (copy.0, remaining.min(255) as u8, copy.2.clone()) } else { (0, 0, Vec::new()) };
    fx
}
fn live_swap_clone_throw(
    c: &Client, session: &mut LiveMenuSession, slots: i16, output: i16,
    inventory: &mut HashMap<i16, Stack>, cursor: &mut Stack, slot: i16,
    click: ClickType, button: i8, creative: bool, selected: i16, drop_item: &mut dyn FnMut(Stack),
) -> LiveSlotEffects {
    let mut fx = LiveSlotEffects::default();
    let total = live_window_slot_count(session, slots);
    if !(0..total).contains(&slot) { return fx; }
    let (player, result) = (slot >= slots && slot < slots + 36, output >= 0 && slot == output);
    if click == ClickType::Clone {
        let target = if player { inventory.get(&(slot - slots + 9)).cloned().unwrap_or_default() }
            else if result { live_result_preview(c, session) }
            else { live_slot_stack(session, slot, slots).unwrap_or_default() };
        if creative && cursor.1 == 0 && target.1 > 0 { *cursor = (target.0, stack_max_of(&target).clamp(1, 99) as u8, target.2); }
        return fx;
    }
    if click == ClickType::Throw {
        if cursor.1 != 0 { return fx; }
        if result {
            if let Some(out) = take_live_result_into_effects(c, session, inventory, &mut fx) {
                let n = if button == 0 { 1.min(out.1) } else { out.1 };
                if n > 0 { drop_item((out.0, n, out.2)); }
            }
        } else if player {
            let inv_slot = slot - slots + 9;
            if let Some(st) = inventory.get(&inv_slot).cloned() {
                if st.1 > 0 {
                    let n = if button == 0 { 1.min(st.1) } else { st.1 };
                    if n == st.1 { inventory.remove(&inv_slot); } else { inventory.insert(inv_slot, (st.0, st.1 - n, st.2.clone())); }
                    drop_item((st.0, n, st.2));
                }
            }
        } else {
            live_slot_update(session, slot, slots, &mut fx, |st| {
                if st.1 == 0 { return (false, ()); }
                let n = if button == 0 { 1.min(st.1) } else { st.1 };
                let taken = (st.0, n, st.2.clone());
                st.1 -= n;
                if st.1 == 0 { *st = Stack::default(); }
                drop_item(taken);
                (true, ())
            });
        }
        return fx;
    }
    let Some(src) = swap_source_slot(button) else { return fx; };
    if result {
        if inventory.get(&src).is_some_and(|st| st.1 != 0) { return fx; }
        if let Some(out) = take_live_result_into_effects(c, session, inventory, &mut fx) { if out.1 > 0 { inventory.insert(src, out); } }
        return fx;
    }
    if player {
        let inv_slot = slot - slots + 9;
        let mut target = inventory.get(&inv_slot).cloned().unwrap_or_default();
        let source = inventory.get(&src).cloned().unwrap_or_default();
        let limit = stack_max_of(&source).clamp(0, VANILLA_SLOT_MAX) as u8;
        if live_slot_click(&mut target, cursor, inventory, click, button, limit, creative, selected, drop_item) && src != inv_slot {
            if target.1 == 0 { inventory.remove(&inv_slot); } else { inventory.insert(inv_slot, target); }
        }
        return fx;
    }
    let source = inventory.get(&src).cloned().unwrap_or_default();
    let limit = if source.1 > 0 { live_slot_limit(session, slot, slots, output, &source).min(VANILLA_SLOT_MAX as u8) } else { 0 };
    live_slot_update(session, slot, slots, &mut fx, |target| {
        let changed = live_slot_click(target, cursor, inventory, click, button, limit, creative, selected, drop_item);
        (changed, changed)
    });
    fx
}
fn live_pickup_all_live(
    c: &Client, session: &mut LiveMenuSession, slots: i16, output: i16,
    inventory: &mut HashMap<i16, Stack>, cursor: &mut Stack, slot: i16, button: i8,
) -> LiveSlotEffects {
    let mut fx = LiveSlotEffects::default();
    if matches!(session.menu, LiveMenu::Merchant(..)) || cursor.1 == 0 { return fx; }
    let total = live_window_slot_count(session, slots);
    if !(0..total).contains(&slot) { return fx; }
    let (player, result) = (slot >= slots && slot < slots + 36, output >= 0 && slot == output);
    let clicked = if player { inventory.get(&(slot - slots + 9)).cloned().unwrap_or_default() }
        else if result { live_result_preview(c, session) }
        else { live_slot_stack(session, slot, slots).unwrap_or_default() };
    if clicked.1 > 0 { return fx; }
    let cap = stack_max_of(cursor);
    let result_allowed = !matches!(session.menu, LiveMenu::Smithing(_) | LiveMenu::Stonecutter(_) | LiveMenu::Cartography(_));
    let order: Vec<i16> = if button == 0 { (0..total).collect() } else { (0..total).rev().collect() };
    for pass in 0..2 {
        let full_pass = pass == 1;
        if i64::from(cursor.1) >= cap { break; }
        for &wsl in &order {
            if i64::from(cursor.1) >= cap { break; }
            let (is_player, is_result) = (wsl >= slots && wsl < slots + 36, output >= 0 && wsl == output);
            if is_result {
                if !result_allowed { continue; }
                let preview = live_result_preview(c, session);
                if preview.1 == 0 || preview.0 != cursor.0 || preview.2 != cursor.2 || (!full_pass && i64::from(preview.1) >= stack_max_of(&preview)) { continue; }
                let room = cap - i64::from(cursor.1);
                if room <= 0 { break; }
                if let Some(out) = take_live_result_into_effects(c, session, inventory, &mut fx) {
                    if out.0 == cursor.0 && out.2 == cursor.2 { cursor.1 += out.1.min(room.min(i64::from(u8::MAX)) as u8); }
                }
            } else if is_player {
                let inv_slot = wsl - slots + 9;
                let mut remove = false;
                if let Some(st) = inventory.get_mut(&inv_slot) {
                    if st.1 == 0 || st.0 != cursor.0 || st.2 != cursor.2 || (!full_pass && i64::from(st.1) >= stack_max_of(st)) { continue; }
                    let room = cap - i64::from(cursor.1);
                    if room <= 0 { break; }
                    let n = st.1.min(room.min(i64::from(u8::MAX)) as u8);
                    if n == 0 { continue; }
                    cursor.1 += n;
                    st.1 -= n;
                    remove = st.1 == 0;
                }
                if remove { inventory.remove(&inv_slot); }
            } else if (0..slots).contains(&wsl) {
                live_slot_update(session, wsl, slots, &mut fx, |st| {
                    if st.1 == 0 || st.0 != cursor.0 || st.2 != cursor.2 || (!full_pass && i64::from(st.1) >= stack_max_of(st)) { return (false, ()); }
                    let room = cap - i64::from(cursor.1);
                    if room <= 0 { return (false, ()); }
                    let n = st.1.min(room.min(i64::from(u8::MAX)) as u8);
                    if n == 0 { return (false, ()); }
                    cursor.1 += n;
                    st.1 -= n;
                    if st.1 == 0 { *st = Stack::default(); }
                    (true, ())
                });
            }
        }
    }
    fx
}
#[cfg(test)]
fn player_has_correct_tool_for_drops(block: i64, held: &Stack) -> bool {
    let Some(reg) = block_registry::breg() else { return true; };
    if reg.can_harvest(block as u32, -1) { return true; }
    if let Some(tool) = tool_component_for(held) {
        tool_component_correct(&tool, block as u32, reg)
    } else {
        reg.can_harvest(block as u32, held.0)
    }
}
fn emit_enchant_table_use(dim: DimId, x: i32, y: i32, z: i32) {
    let rng = (world_rng::next_u64() >> 40) as f32 / 16_777_216.0;
    play_world_sound(dim, "block.enchantment_table.use", SOUND_SOURCE_BLOCKS,
        f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5, 1.0, rng * 0.1 + 0.9);
}
fn emit_live_anvil_take_event(dim: DimId, x: i32, y: i32, z: i32, damage: bool) {
    let broke = damage && wear_live_anvil(dim, x, y, z);
    sync_local_world_event(dim, x, y, z, if broke { 1029 } else { 1030 }, 0, -1);
}
fn live_quick_move_try_inputs(menu: &LiveMenu) -> bool {
    !matches!(menu, LiveMenu::Grindstone(m) if m.top.1 != 0 && m.bottom.1 != 0)
}
fn live_quick_move_fallback(menu: &LiveMenu, source: &Stack, attempted: bool) -> bool {
    match menu {
        LiveMenu::Anvil(_) | LiveMenu::Enchanting(_) => false,
        LiveMenu::Grindstone(_) => !attempted,
        LiveMenu::Smithing(_) => !(0..3).any(|index| live_input_limit(menu, index, source) > 0),
        _ => true,
    }
}
fn window0_swap_click(me: &Arc<Client>, slot: i16, hand_slot: i16) -> bool {
    if slot == hand_slot || !(0..=45).contains(&slot) { return false; }
    let creative = *me.gm.lock().unwrap_or_else(|e| e.into_inner()) == 1;
    let selected = *me.held.lock().unwrap_or_else(|e| e.into_inner());
    let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
    let mut grid = me.craft.lock().unwrap_or_else(|e| e.into_inner());
    let (result_slot, armor_slot, grid_slot) = (slot == 0, (5..=8).contains(&slot), (1..=4).contains(&slot));
    let mut target = if result_slot { craft_result(&grid).unwrap_or_default() }
        else if grid_slot { grid.get(&slot).cloned().unwrap_or_default() }
        else { inv.get(&slot).cloned().unwrap_or_default() };
    let mut source = inv.get(&hand_slot).cloned().unwrap_or_default();
    if source.1 == 0 && target.1 == 0 { return false; }
    let may_pickup = !armor_slot || !armor_removal_blocked(slot, Some(&target), creative);
    let may_place_source = !result_slot && (!armor_slot || armor_slot_for(source.0) == slot);
    let max = if armor_slot { 1 } else { stack_max_of(&source).min(VANILLA_SLOT_MAX) as u8 };
    let (mut drops, mut crafted, mut changed) = (Vec::new(), None, false);
    if source.1 == 0 {
        if may_pickup && target.1 > 0 {
            inv.insert(hand_slot, target.clone());
            if result_slot {
                for mut remainder in consume_crafting_grid(&mut grid, 1..=4) {
                    pickup_into_inventory(&mut inv, selected, false, &mut remainder);
                    if remainder.1 > 0 { drops.push(remainder); }
                }
                crafted = Some((target.0, target.1));
            } else if grid_slot { grid.remove(&slot); target = Stack::default(); }
            else { inv.remove(&slot); target = Stack::default(); }
            changed = true;
        }
    } else if target.1 == 0 {
        if may_place_source {
            target = if source.1 > max {
                let placed = (source.0, max, source.2.clone());
                source.1 -= max;
                inv.insert(hand_slot, source);
                placed
            } else { inv.remove(&hand_slot); source.clone() };
            changed = true;
        }
    } else if may_pickup && may_place_source {
        if source.1 > max {
            let placed = (source.0, max, source.2.clone());
            source.1 -= max;
            inv.insert(hand_slot, source);
            let mut leftover = target;
            target = placed;
            pickup_into_inventory(&mut inv, selected, false, &mut leftover);
            if leftover.1 > 0 { drops.push(leftover); }
        } else { inv.insert(hand_slot, target); target = source; }
        changed = true;
    }
    if changed && !result_slot {
        if grid_slot { if target.1 == 0 { grid.remove(&slot); } else { grid.insert(slot, target); } }
        else if target.1 == 0 { inv.remove(&slot); } else { inv.insert(slot, target); }
        *me.armor_pts.lock().unwrap_or_else(|e| e.into_inner()) = armor_pts_of(&inv);
    }
    drop(grid);
    drop(inv);
    if changed {
        if result_slot || grid_slot {
            let grid = me.craft.lock().unwrap_or_else(|e| e.into_inner()).clone();
            resync_slot(me, 0, 0, &craft_result(&grid).unwrap_or_default());
            for index in 1..=4i16 { resync_slot(me, 0, index, &grid.get(&index).cloned().unwrap_or_default()); }
        } else {
            let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
            resync_slot(me, 0, slot, &inv.get(&slot).cloned().unwrap_or_default());
        }
        let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner()).clone();
        resync_slot(me, 0, hand_slot, &inv.get(&hand_slot).cloned().unwrap_or_default());
        for asl in 5..=8i16 { resync_slot(me, 0, asl, &inv.get(&asl).cloned().unwrap_or_default()); }
    }
    if !drops.is_empty() {
        let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
        let (px, py, pz, ..) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
        for stack in drops { drop_live_stack_dim(dim, (px, py + 1.3, pz), stack); }
    }
    if let Some((item, count)) = crafted {
        crafted_take_stats_and_unlock(me, item, count);
        crafted_take_triggers(me);
    }
    changed
}
fn window0_quick_move_slot(inv: &mut HashMap<i16, Stack>, grid: &mut HashMap<i16, Stack>, slot: i16) {
    if (1..=4).contains(&slot) {
        if let Some(stack) = grid.remove(&slot) {
            let rem = move_to_slots_retry(inv, 9..=44, stack);
            if rem.1 > 0 { grid.insert(slot, rem); }
        }
        return;
    }
    if (5..=8).contains(&slot) {
        if let Some(stack) = inv.remove(&slot) {
            let rem = move_to_slots_retry(inv, 9..=44, stack);
            if rem.1 > 0 { inv.insert(slot, rem); }
        }
        return;
    }
    if !(9..=45).contains(&slot) { return; }
    let Some(stack) = inv.remove(&slot) else { return; };
    if stack.1 == 0 { return; }
    let armor = armor_slot_for(stack.0);
    if armor >= 0 && !inv.contains_key(&armor) { inv.insert(armor, stack); return; }
    if slot != 45 && item_to_name(stack.0).and_then(item_equipment_slot) == Some("offhand") && !inv.contains_key(&45) {
        let rem = move_to_slots_retry(inv, 45..=45, stack);
        if rem.1 > 0 { inv.insert(slot, rem); }
        return;
    }
    let range = if (9..=35).contains(&slot) { player_hotbar_menu_slots() } else if (36..=44).contains(&slot) { 9..=35 } else { 9..=44 };
    let rem = move_to_slots_retry(inv, range, stack);
    if rem.1 > 0 { inv.insert(slot, rem); }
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

#[cfg(all(test, megu_vanilla_data))]
mod lane_3_fix_6_tests {
    use super::*;
    fn item(name: &str) -> i64 { name_to_item(name).expect(name) }
    fn stack(name: &str, count: u8) -> Stack { (item(name), count, Vec::new()) }
    #[test]
    fn dig_seconds_uses_no_correct_tool_gate_for_soft_blocks() {
        let _guard = crate::world_guard();
        let reg = breg().unwrap();
        let stone = reg.state_of("minecraft:stone", None);
        let dirt = reg.state_of("minecraft:dirt", None);
        let mut data = Vec::new();
        write_varint(&mut data, 1);
        write_varint(&mut data, 2);
        write_varint(&mut data, i64::from(reg.block_id_of(stone).unwrap()));
        data.push(1);
        data.extend_from_slice(&32.0f32.to_be_bytes());
        data.push(1);
        data.push(1);
        data.extend_from_slice(&1.0f32.to_be_bytes());
        write_varint(&mut data, 1);
        let fast = (item("stick"), 1, vec![(COMP_TOOL, data)]);
        assert!(player_has_correct_tool_for_drops(stone as i64, &fast));
        assert!(player_has_correct_tool_for_drops(dirt as i64, &fast));
        let expect_stone = block_hardness(stone as i64) * 1.5 / 32.0;
        let expect_dirt = block_hardness(dirt as i64) * 1.5 / 1.0;
        assert!((dig_seconds(stone as i64, &fast).unwrap() - expect_stone).abs() < 1e-4);
        assert!((dig_seconds(dirt as i64, &fast).unwrap() - expect_dirt).abs() < 1e-4);
    }
    #[test]
    fn quick_craft_live_distributes_and_legacy_caps_painted_slots() {
        let _guard = crate::world_guard();
        let (client, _peer) = crate::effect_tests::client_pair();
        let client = Arc::new(client);
        let mut session = LiveMenuSession { id: 4, state_id: 0, anchor: None,
            menu: LiveMenu::Anvil(AnvilMenu::default()), sent_container: Vec::new(),
            quickcraft: QuickCraftState::default() };
        let (mut inv, mut cursor) = (HashMap::new(), stack("stone", 7));
        live_quick_craft(&client, &mut session, &mut inv, &mut cursor, -999, 0, 3, 2);
        live_quick_craft(&client, &mut session, &mut inv, &mut cursor, 0, 1, 3, 2);
        live_quick_craft(&client, &mut session, &mut inv, &mut cursor, 1, 1, 3, 2);
        live_quick_craft(&client, &mut session, &mut inv, &mut cursor, -999, 2, 3, 2);
        let LiveMenu::Anvil(menu) = &session.menu else { panic!("anvil") };
        assert_eq!((menu.left.1, menu.right.1, cursor.1), (3, 3, 1));
        let (dirt, _peer) = crate::effect_tests::client_pair();
        *dirt.cursor.lock().unwrap_or_else(|e| e.into_inner()) = stack("stone", 2);
        drag_paint_click(&dirt, -999, 0);
        for slot in [9i16, 10, 11] { drag_paint_click(&dirt, slot, 1); }
        drag_paint_click(&dirt, -999, 2);
        let inv = dirt.inv.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!((inv.get(&9).map(|s| s.1), inv.get(&10).map(|s| s.1), inv.get(&11).map(|s| s.1)), (Some(1), Some(1), None));
        drop(inv);
        assert_eq!(dirt.cursor.lock().unwrap_or_else(|e| e.into_inner()).1, 0);
    }
    #[test]
    fn window0_swap_and_quick_move_cover_armor_offhand_and_result() {
        let _guard = crate::world_guard();
        let (me, _peer) = crate::effect_tests::client_pair();
        let me = Arc::new(me);
        {
            let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
            inv.insert(36, stack("diamond_helmet", 1));
            inv.insert(9, stack("shield", 1));
        }
        assert!(window0_swap_click(&me, 5, 36));
        assert_eq!(me.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&5).map(|s| s.0), Some(item("diamond_helmet")));
        {
            let mut inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
            let mut grid = me.craft.lock().unwrap_or_else(|e| e.into_inner());
            window0_quick_move_slot(&mut inv, &mut grid, 9);
        }
        {
            let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(inv.get(&45).map(|s| s.0), Some(item("shield")));
            assert!(!inv.contains_key(&9));
        }
        me.craft.lock().unwrap_or_else(|e| e.into_inner()).insert(1, stack("oak_log", 1));
        assert!(window0_swap_click(&me, 0, 36));
        assert_eq!(me.inv.lock().unwrap_or_else(|e| e.into_inner()).get(&36).map(|s| s.0), Some(item("oak_planks")));
        assert!(me.craft.lock().unwrap_or_else(|e| e.into_inner()).is_empty());
    }
    #[test]
    fn anvil_wear_reports_only_the_break_to_air() {
        let _guard = crate::world_guard();
        let Some(reg) = breg() else { return; };
        let (x, y, z, dim) = (31_401, 70, 31_401, DimId::Overworld);
        set_block_dim(dim, x, y, z, reg.state_of("minecraft:anvil", None));
        assert!(!wear_live_anvil(dim, x, y, z));
        assert_eq!(reg.name_of(block_at_dim(dim, x, y, z)), "minecraft:chipped_anvil");
        set_block_dim(dim, x, y, z, reg.state_of("minecraft:damaged_anvil", None));
        assert!(wear_live_anvil(dim, x, y, z));
        assert_eq!(reg.name_of(block_at_dim(dim, x, y, z)), "minecraft:air");
    }
}
