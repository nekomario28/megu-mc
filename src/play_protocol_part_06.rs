// SPDX-License-Identifier: LGPL-3.0-or-later

/// Per-connection configuration-phase link state. Vanilla runs the
/// configuration stage under the same `CommonListenerCookie` keep-alive
/// machinery the play loop uses; `ConfigLink` carries that state plus the
/// answers that arrive while the phase is open (a late client-information
/// view distance, a resource-pack status, a pong, a stored cookie) so the
/// join and reconfigure paths can merge them into the play-phase stores
/// afterwards.
struct ConfigLink {
    keepalive: connection_limits::KeepaliveState,
    next_keepalive_id: i64,
    client_view: i32,
    /// The whole record the client announced in configuration `0x00`, not just
    /// the view distance. Vanilla keeps it on the cookie (`ars.a(aaa)` stores
    /// `packet.clientInformation()`) and installs it on the `ServerPlayer`, so a
    /// client that never re-announces in play still has its chat visibility,
    /// skin parts and main hand honoured from the first tick.
    client_information: Option<ClientInformation>,
    /// Latest resource-pack status the client reported; when a pack was
    /// pushed the finish packet is held until a *terminal* one (loaded,
    /// declined, failed download, invalid url or failed reload) lands,
    /// matching `ServerResourcePackConfigurationTask` ordering.
    rp_status: Option<i64>,
    last_pong: Option<i32>,
    cookies: HashMap<String, Option<Vec<u8>>>,
    /// The NeoForge loader handshake for this connection: the local payload
    /// table plus how far the exchange got. `None` when the prologue was never
    /// written (a local table that failed validation), which keeps the phase on
    /// the plain vanilla sequence.
    neo: Option<ConfigNeoHandshake>,
}

impl ConfigLink {
    fn new(client_view: i32) -> Self {
        Self {
            keepalive: connection_limits::KeepaliveState::new(Instant::now()),
            next_keepalive_id: 1,
            client_view,
            client_information: None,
            rp_status: None,
            last_pong: None,
            cookies: HashMap::new(),
            neo: None,
        }
    }

    /// Install the configuration-phase record as the play-phase announcement for
    /// `eid`, before the first chunk and before any consumer reads it.
    ///
    /// Vanilla does this once, on the cookie, when the `ServerPlayer` is created;
    /// Megu's store is keyed by entity id, so the handoff happens at the same
    /// point — `play_protocol_session.rs::enter_play_session`, next to the
    /// `link.cookies`/`link.last_pong` merge, immediately after Join Game and
    /// before `accepts_chat_delivery` reads the record:
    ///
    /// ```ignore
    /// link.seed_play_client_information(me.eid);
    /// ```
    ///
    /// `ClientInformationLease` then releases the entry with the session.
    fn seed_play_client_information(&self, eid: i32) {
        let Some(record) = self.client_information.clone() else {
            return;
        };
        client_information_table()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(eid, record);
    }
}

/// Configuration `disconnect` (`0x02`): the reason is a network-NBT chat
/// component — unlike the login-phase JSON string — exactly like play `0x1d`.
fn send_config_disconnect(s: &mut TcpStream, compression: Option<usize>, reason: &str) {
    let mut pkt = Vec::new();
    write_varint(&mut pkt, 0x02);
    pkt.extend_from_slice(&chat_nbt(reason));
    let _ = write_frame(s, &pkt, compression);
}

/// The configuration keep-alive pair vanilla issues on `KEEPALIVE_INTERVAL`:
/// `keep_alive` (`0x04`, the outstanding i64) plus `ping` (`0x05`, the same
/// value truncated to i32) so the client answers both probes.
fn send_config_keepalive(
    s: &mut TcpStream,
    compression: Option<usize>,
    id: i64,
) -> std::io::Result<()> {
    let mut pkt = Vec::new();
    write_varint(&mut pkt, 0x04);
    pkt.extend_from_slice(&id.to_be_bytes());
    write_frame(s, &pkt, compression)?;
    let mut pkt = Vec::new();
    write_varint(&mut pkt, 0x05);
    pkt.extend_from_slice(&(id as i32).to_be_bytes());
    write_frame(s, &pkt, compression)
}

/// Configuration `reset_chat` (`0x06`): no body — the client drops its chat
/// chain, which is why a mid-play `start_configuration` re-entry also clears
/// `chat_ack_offsets` server-side.
fn send_config_reset_chat(s: &mut TcpStream, compression: Option<usize>) -> std::io::Result<()> {
    let mut pkt = Vec::new();
    write_varint(&mut pkt, 0x06);
    write_frame(s, &pkt, compression)
}

/// One keep-alive cadence pass inside a configuration wait loop: on a due
/// interval with no pending challenge the `0x04`/`0x05` pair goes out; an
/// unanswered challenge that ages past the interval ends the phase with a
/// vanilla `Timed out` disconnect.
fn config_keepalive_tick(
    s: &mut TcpStream,
    compression: Option<usize>,
    link: &mut ConfigLink,
) -> bool {
    use connection_limits::KeepaliveAction;
    match link.keepalive.tick(Instant::now(), link.next_keepalive_id) {
        KeepaliveAction::Send(id) => {
            if send_config_keepalive(s, compression, id).is_err() {
                return false;
            }
            link.next_keepalive_id = link.next_keepalive_id.wrapping_add(1);
            true
        }
        KeepaliveAction::TimedOut => {
            send_config_disconnect(s, compression, "Timed out");
            false
        }
        KeepaliveAction::Wait => true,
    }
}

/// One polled configuration read's verdict for the wait loops: `Frame` is a
/// packet the current stage is waiting on, `Serviced` means the async surface
/// was handled inline (keep waiting), `Abort` means the connection is over
/// (EOF, rate-limit or a sent disconnect).
enum ConfigPoll {
    Frame(i64),
    Serviced,
    Abort,
}

/// Poll one inbound frame during configuration. Keep-alive answers (`0x04`)
/// are checked against the outstanding challenge, pongs (`0x05`) are
/// recorded, client-information (`0x00`) stores the whole announced record (view
/// distance and every option), cookie responses (`0x01`) land on the pre-entity store, and
/// resource-pack responses (`0x06`) apply the required/stale-pack policy —
/// including the `remove_resource_pack` (`0x08`, uuid omitted = pop all) a
/// client with an old pack needs when this server advertises none. The ids a
/// stage waits on (`0x07` select_known_packs, `0x03` finish ack) pass through
/// as `Frame`.
fn config_next_frame(
    s: &mut TcpStream,
    rx: &mut RxBuf,
    compression: Option<usize>,
    rate: &mut connection_limits::PacketRateLimit,
    link: &mut ConfigLink,
) -> ConfigPoll {
    let (id, b) = match rx.next(s) {
        RxOut::Closed => return ConfigPoll::Abort,
        RxOut::Idle => {
            return if config_keepalive_tick(s, compression, link) {
                ConfigPoll::Serviced
            } else {
                ConfigPoll::Abort
            };
        }
        RxOut::Frame(id, b) => (id, b),
    };
    let received = Instant::now();
    if !rate.allow(received) {
        if rate.should_disconnect(received) {
            send_config_disconnect(s, compression, "Packet rate limit exceeded");
            return ConfigPoll::Abort;
        }
        return ConfigPoll::Serviced;
    }
    match id {
        0x00 => match record_config_client_information(link, &b) {
            Some(_) => ConfigPoll::Serviced,
            None => {
                send_config_disconnect(s, compression, "Invalid client information");
                ConfigPoll::Abort
            }
        },
        0x01 => {
            if let Some((key, payload)) = decode_cookie_response(&b) {
                if link.cookies.contains_key(&key) || link.cookies.len() < COOKIE_MAX_PER_PLAYER {
                    link.cookies.insert(key, payload);
                }
            }
            ConfigPoll::Serviced
        }
        0x04 => {
            if link.keepalive.reply(&b) {
                ConfigPoll::Serviced
            } else {
                send_config_disconnect(s, compression, "Timed out");
                ConfigPoll::Abort
            }
        }
        0x05 => {
            if let Some(pong) = decode_pong(&b) {
                link.last_pong = Some(pong);
            }
            ConfigPoll::Serviced
        }
        0x06 => {
            let mut p = &b[..];
            link.rp_status = read_varint(&mut p);
            if pack_info().is_none() && link.rp_status.is_some() {
                let mut pkt = Vec::new();
                write_varint(&mut pkt, 0x08);
                pkt.push(0);
                let _ = write_frame(s, &pkt, compression);
            }
            if resource_pack_status_disconnects(link.rp_status) {
                send_config_disconnect(
                    s,
                    compression,
                    "This server requires the configured resource pack.",
                );
                return ConfigPoll::Abort;
            }
            ConfigPoll::Serviced
        }
        0x02 => {
            // The loader handshake's answers: the `neoforge:register` query
            // reply, and the frozen-registry completion. `config_neo_handle_payload`
            // owns the reply bodies and the rejection disconnect.
            match decode_config_custom_payload(&b) {
                Some((channel, payload)) => {
                    if config_neo_handle_payload(s, compression, link, &channel, &payload) {
                        ConfigPoll::Serviced
                    } else {
                        ConfigPoll::Abort
                    }
                }
                None => ConfigPoll::Serviced,
            }
        }
        _ => ConfigPoll::Frame(id),
    }
}

/// `MEGU_SERVER_LINKS` parsed entries: `(builtin id | custom label NBT, url)`.
type ParsedServerLinks<'a> = Vec<(Option<u32>, Option<Vec<u8>>, &'a str)>;

/// `MEGU_SERVER_LINKS`/`MEGU_REPORT_DETAILS` in their configuration-phase
/// slots: vanilla writes `server_links` (`0x10`) and `custom_report_details`
/// (`0x0f`) immediately after the brand custom-payload, before
/// `feature_flags`. The bodies are shared with the play-phase refresh the
/// post-join burst sends.
fn send_config_links_and_reports(s: &mut TcpStream, compression: Option<usize>) {
    if let Ok(links) = std::env::var("MEGU_SERVER_LINKS") {
        // The post-join burst's convention: `builtin:<id>=<url>` or
        // `<text>=<url>`; text labels ride the same `text_component_nbt`.
        let mut parsed: ParsedServerLinks<'_> = Vec::new();
        for entry in links.split(';').map(str::trim).filter(|e| !e.is_empty()) {
            let Some((label, url)) = entry.split_once('=') else {
                continue;
            };
            if let Some(builtin) = label
                .strip_prefix("builtin:")
                .and_then(|v| v.trim().parse::<u32>().ok())
            {
                parsed.push((Some(builtin), None, url));
            } else {
                parsed.push((None, Some(text_component_nbt(label)), url));
            }
        }
        if !parsed.is_empty() {
            let wire: Vec<(PlayServerLinkLabel<'_>, &str)> = parsed
                .iter()
                .filter_map(|(builtin, custom, url)| match (builtin, custom) {
                    (Some(builtin), _) => Some((PlayServerLinkLabel::BuiltIn(*builtin), *url)),
                    (_, Some(nbt)) => Some((PlayServerLinkLabel::Custom(nbt.as_slice()), *url)),
                    _ => None,
                })
                .collect();
            let (_, payload) = encode_play_server_links(&wire);
            let mut pkt = Vec::new();
            write_varint(&mut pkt, 0x10);
            pkt.extend_from_slice(&payload);
            let _ = write_frame(s, &pkt, compression);
        }
    }
    if let Ok(details) = std::env::var("MEGU_REPORT_DETAILS") {
        let entries: Vec<(&str, &str)> = details
            .split(';')
            .filter_map(|e| e.split_once('='))
            .collect();
        if !entries.is_empty() {
            let (_, payload) = encode_play_custom_report_details(&entries);
            let mut pkt = Vec::new();
            write_varint(&mut pkt, 0x0f);
            pkt.extend_from_slice(&payload);
            let _ = write_frame(s, &pkt, compression);
        }
    }
}

/// The opt-in session packets vanilla delivers through the configuration
/// task queue: `store_cookie` (`0x0a`), `cookie_request` (`0x00`) and
/// `resource_pack_push` (`0x09`) — the same `MEGU_*`-gated features the
/// post-join burst refreshes. Returns true when a resource pack went out,
/// in which case the caller holds the finish until a terminal `0x06`
/// status arrives.
///
/// `transfer` (`0x0b`) is deliberately absent: this server never redirects a
/// client during configuration. The supported redirect is the play-phase
/// `/transfer` (`0x73`); see "Clientbound packets this server never sends" in
/// `docs/operator-guide.md`.
fn send_config_cookie_and_pack(s: &mut TcpStream, compression: Option<usize>) -> bool {
    if let Ok(list) = std::env::var("MEGU_STORE_COOKIE") {
        for pair in list.split(';').map(str::trim).filter(|p| !p.is_empty()) {
            let Some((key, value)) = pair.split_once('=') else {
                continue;
            };
            let Some((_, payload)) = encode_play_store_cookie(key, value.as_bytes()) else {
                continue;
            };
            let mut pkt = Vec::new();
            write_varint(&mut pkt, 0x0a);
            pkt.extend_from_slice(&payload);
            let _ = write_frame(s, &pkt, compression);
        }
    }
    if let Ok(list) = std::env::var("MEGU_COOKIE_REQUEST") {
        for key in list.split(';').map(str::trim).filter(|k| !k.is_empty()) {
            let (_, payload) = encode_play_cookie_request(key);
            let mut pkt = Vec::new();
            write_varint(&mut pkt, 0x00);
            pkt.extend_from_slice(&payload);
            let _ = write_frame(s, &pkt, compression);
        }
    }
    let mut pushed = false;
    if let Some(payload) = resource_pack_pkt() {
        let mut pkt = Vec::new();
        write_varint(&mut pkt, 0x09);
        pkt.extend_from_slice(&payload);
        let _ = write_frame(s, &pkt, compression);
        pushed = true;
    }
    pushed
}

/// The full configuration exchange shared by initial login and the mid-play
/// `start_configuration` re-entry: replay the captured stream up to
/// `select_known_packs`, wait for the client's `0x07` answer, send the rest
/// plus the operator session packets, then `finish_configuration` (`0x03`)
/// and its acknowledgement. Throughout, the `ConfigLink` keep-alive cadence,
/// pong/cookie/pack-response servicing and rate limiting run inline — the
/// phase is connection management, not a bare replay.
fn run_config_exchange(
    s: &mut TcpStream,
    rx: &mut RxBuf,
    cfg: &[(i64, Vec<u8>)],
    compression: Option<usize>,
    rate: &mut connection_limits::PacketRateLimit,
    link: &mut ConfigLink,
    reset_chat_chain: bool,
) -> bool {
    // The NeoForge loader prologue goes out before vanilla's first frame when
    // mods are active, which is what makes a modded client answer the query
    // (and become NEOFORGE) before it sees the brand it would otherwise treat
    // as a vanilla server. When 0 mods are loaded `config_neo_begin()` returns
    // `None`, skipping the prologue and its 250 ms wait for vanilla logins.
    if link.neo.is_none() {
        link.neo = config_neo_begin();
    }
    if link.neo.is_some() {
        link.last_pong = None;
        if send_config_neo_prologue(s, compression).is_err() {
            return false;
        }
        if !config_neo_wait_prologue(s, rx, compression, rate, link) {
            return false;
        }
    }
    for (pid, pkt) in cfg {
        if *pid == CONFIG_S2C_SELECT_KNOWN_PACKS_767 {
            // `ConfigurationInitialization.configureEarlyTasks` queues
            // `SyncRegistries` *before* vanilla's `SynchronizeRegistriesTask`, so
            // the frozen registry snapshots reach a negotiated loader peer ahead
            // of the known-packs offer and of every Registry Data frame. A
            // vanilla peer never answered the query, so this returns at once.
            if !config_neo_run_frozen_sync(s, rx, compression, rate, link) {
                return false;
            }
            for sync_pkt in live_mod_config_registry_sync_packets() {
                if write_frame(s, &sync_pkt, compression).is_err() {
                    return false;
                }
            }
        }
        if write_frame(s, pkt, compression).is_err() {
            return false;
        }
        if *pid == 0x01 {
            // Vanilla's order: brand, then server_links/report_details,
            // then feature_flags and the task queue.
            send_config_links_and_reports(s, compression);
            // The Megu channel advertisement rides the same post-brand slot: a
            // vanilla peer ignores the names it does not implement, and a Megu
            // client learns the server's `megu:*` capabilities before its first
            // GUI opens. Failure to write it is not fatal — the client falls
            // back to the vanilla channels only.
            let _ = send_config_megu_channel_register(s, compression);
        }
        if *pid == 0x0e {
            break;
        }
    }
    if !cfg.iter().any(|(id, _)| *id == 0x0e) {
        return false;
    }
    s.set_read_timeout(Some(Duration::from_millis(250))).ok();
    let t0 = Instant::now();
    let mut got_selpacks = false;
    while t0.elapsed() < Duration::from_secs(15) {
        match config_next_frame(s, rx, compression, rate, link) {
            ConfigPoll::Frame(0x07) => {
                got_selpacks = true;
                break;
            }
            ConfigPoll::Frame(..) | ConfigPoll::Serviced => continue,
            ConfigPoll::Abort => return false,
        }
    }
    if !got_selpacks {
        return false;
    }
    for (pid, pkt) in cfg {
        if matches!(*pid, 0x01 | 0x0c | 0x0e | 0x03) {
            continue;
        }
        if write_frame(s, pkt, compression).is_err() {
            return false;
        }
    }
    if reset_chat_chain && send_config_reset_chat(s, compression).is_err() {
        return false;
    }
    let pack_pushed = send_config_cookie_and_pack(s, compression);
    if pack_pushed {
        // `ServerResourcePackConfigurationTask`: the task queue — and with it
        // the finish — waits for a terminal pack status. A client that never
        // answers is reaped by the keep-alive timeout.
        let t0 = Instant::now();
        while !matches!(link.rp_status, Some(0 | 1 | 2 | 5 | 6)) {
            if t0.elapsed() > Duration::from_secs(60) {
                return false;
            }
            match config_next_frame(s, rx, compression, rate, link) {
                ConfigPoll::Abort => return false,
                _ => continue,
            }
        }
    }
    let mut fin = Vec::new();
    write_varint(&mut fin, 0x03);
    if write_frame(s, &fin, compression).is_err() {
        return false;
    }
    let t0 = Instant::now();
    loop {
        if t0.elapsed() > Duration::from_secs(15) {
            return false;
        }
        match config_next_frame(s, rx, compression, rate, link) {
            ConfigPoll::Frame(0x03) => return true,
            ConfigPoll::Frame(..) | ConfigPoll::Serviced => continue,
            ConfigPoll::Abort => return false,
        }
    }
}

/// Mid-play `start_configuration` (`0x69`): the registry-resync lane. Vanilla
/// re-enters the configuration phase when synced content has to reach a live
/// client; the client answers with play `0x0c` and the phase repeats. Here,
/// `play_content_revision_sync` marks connections whose content revision
/// carries registry data and this drives the exchange on the owning thread:
/// send `0x69`, wait for the ack, take the player off the online list while
/// their client decodes configuration frames (play-phase traffic mid-flip is
/// a desync — the same reason vanilla `removePlayerFromWorld`s first), run
/// the shared config engine, then rejoin through the respawn+chunk+teleport
/// lane the dimension switch uses. The other clients' world view is kept:
/// the player entity never leaves their screens, matching the tab entry that
/// stays listed.
fn play_reconfigure_exchange(
    me: &Arc<Client>,
    s: &mut TcpStream,
    rx: &mut RxBuf,
    compression: Option<usize>,
    rate: &mut connection_limits::PacketRateLimit,
    view: &mut i32,
) -> bool {
    let mut start = Vec::new();
    write_varint(&mut start, 0x69);
    if write_frame(s, &start, compression).is_err() {
        return false;
    }
    clients()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|c| c.eid != me.eid);
    s.set_read_timeout(Some(Duration::from_millis(250))).ok();
    let t0 = Instant::now();
    loop {
        if t0.elapsed() > Duration::from_secs(15) {
            return false;
        }
        match rx.next(s) {
            RxOut::Closed => return false,
            RxOut::Idle => continue,
            RxOut::Frame(0x0c, _) => break,
            // Play packets that crossed the flip are legal to drop; the
            // client's `0x0c` is the only awaited answer.
            RxOut::Frame(..) => continue,
        }
    }
    reconfigure_acked()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(me.eid);
    // The chat chain does not survive a phase re-entry: `reset_chat` inside
    // the exchange tells the client, and the acknowledged-offset window goes
    // with it — a fresh `chat_session_update` arrives after the rejoin.
    chat_ack_offsets()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&me.eid);
    let cfg = load_config_packets();
    let mut link = ConfigLink::new(*view);
    if !run_config_exchange(s, rx, &cfg, compression, rate, &mut link, true) {
        return false;
    }
    // Configuration-phase answers merge into the play stores: a resent
    // client-information view distance, cookie responses, a pong probe.
    if link.client_view != *view {
        *view = link.client_view;
        *me.view.lock().unwrap_or_else(|e| e.into_inner()) = link.client_view;
    }
    if !link.cookies.is_empty() {
        let mut map = client_cookies()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entry = map.entry(me.eid).or_default();
        for (key, payload) in link.cookies {
            if entry.contains_key(&key) || entry.len() < COOKIE_MAX_PER_PLAYER {
                entry.insert(key, payload);
            }
        }
    }
    if let Some(pong) = link.last_pong {
        last_client_pongs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(me.eid, pong);
    }
    // Rejoin `returnToWorld`-style: rebuild the tab list both ways (the
    // re-entering client's list was reset by the phase flip), refresh the
    // name-completion sets, then let the respawn+chunk+teleport lane rebuild
    // the world view. Registry reads happen under `clients()`; every socket
    // write runs after it is dropped — a stalled peer must not park the
    // lock login admission and the tick's block-entity path need.
    {
        let cls_snapshot = {
            let cls = clients().lock().unwrap_or_else(|e| e.into_inner());
            cls.iter().cloned().collect::<Vec<_>>()
        };
        let pi = player_info_add(me);
        for c in cls_snapshot.iter() {
            let _ = send_packet(&mut me.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x3e, player_info_add(c));
            let _ = send_packet(&mut c.sock.lock().unwrap_or_else(|e| e.into_inner()), 0x3e, pi.clone());
        }
        {
            let mut cls = clients().lock().unwrap_or_else(|e| e.into_inner());
            cls.push(me.clone());
        }
    }
    let (dim, pos) = (
        *me.dim.lock().unwrap_or_else(|e| e.into_inner()),
        *me.pos.lock().unwrap_or_else(|e| e.into_inner()),
    );
    switch_client_dimension(me, dim, (pos.0, pos.1, pos.2, pos.3, pos.4), *view);
    true
}

/// Vanilla `PlayerChunkSender` seeds `desiredChunksPerTick` at 9.0: a fresh
/// `ChunkFeedback` starts at this pace and `set_window` only widens the
/// ceiling — the client's first Chunk Batch Received then sets the real rate.
const VANILLA_SEED_CHUNKS_PER_TICK: usize = 9;

/// The number of chunks the current view window can hold: the exact count of
/// the vanilla rounded-square tracking region (d=2 → 45, not 25).
fn window_batch(view: i32) -> usize {
    ChunkWindow::at(0.0, 0.0, view)
        .unsent(&HashSet::new())
        .count()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ChunkWindow {
    center: (i32, i32),
    radius: i32,
}

impl ChunkWindow {
    fn at(x: f64, z: f64, radius: i32) -> Self {
        Self {
            center: (spatial_chunk_coord(x), spatial_chunk_coord(z)),
            radius,
        }
    }

    fn contains(self, (x, z): (i32, i32)) -> bool {
        // A radius-zero window is the centre chunk and its 3x3 ring: the shape a
        // caller asks for when only the spawn column and its neighbours matter.
        // The login burst asks for [`LOGIN_BURST_RADIUS`] instead, and
        // negotiated player views are clamped to at least two.
        if self.radius == 0 {
            return (i64::from(x) - i64::from(self.center.0)).abs() <= 1
                && (i64::from(z) - i64::from(self.center.1)).abs() <= 1;
        }
        // Vanilla 1.21.1 `ChunkTrackingView.Positioned`: the tracked region
        // is a rounded square, not a Chebyshev square — for view distance d
        // the bounding box is (2d+3)² with the four far corners cut, so
        // d=2 tracks 45 chunks (rows 5,7,7,7,7,7,5), not 25.
        let dx = (i64::from(x) - i64::from(self.center.0))
            .abs()
            .saturating_sub(1)
            .max(0);
        let dz = (i64::from(z) - i64::from(self.center.1))
            .abs()
            .saturating_sub(1)
            .max(0);
        let lo = dx.min(dz);
        let hi = dx.max(dz).saturating_sub(1).max(0);
        lo * lo + hi * hi < i64::from(self.radius) * i64::from(self.radius)
    }

    fn leaving(self, _previous: Option<Self>, sent: &HashSet<(i32, i32)>) -> Vec<(i32, i32)> {
        sent.iter()
            .copied()
            .filter(|&c| !self.contains(c))
            .collect()
    }

    fn unsent(self, sent: &HashSet<(i32, i32)>) -> impl Iterator<Item = (i32, i32)> + '_ {
        let (cx, cz) = self.center;
        // Vanilla bounding box extends one chunk past the nominal radius.
        let r = self.radius + 1;
        (cx.saturating_sub(r)..=cx.saturating_add(r))
            .flat_map(move |x| (cz.saturating_sub(r)..=cz.saturating_add(r)).map(move |z| (x, z)))
            .filter(move |c| self.contains(*c) && !sent.contains(c))
    }
}

/// Explicit bound for a connection's `sent` chunk set: the bounding box of
/// one full window at `radius` (the delivery scan extends one chunk past the
/// nominal radius, so the side is `2*radius + 3`). The `leaving` prune in
/// `stream_chunks` keeps the set exactly at the window on every call; this
/// bound is the invariant a future insert path must also respect.
fn sent_chunks_bound(radius: i32) -> usize {
    let side = (2 * radius.max(0) + 3) as usize;
    side * side
}

