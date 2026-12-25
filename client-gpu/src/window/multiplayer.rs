// SPDX-License-Identifier: LGPL-3.0-or-later
//! Server list, direct join/invite, friends allowlist, friend hosting and guest links.

use super::*;

/// Friend-relay session timeout (register, join, revoke round-trips).
pub(in crate::window) const FRIEND_TIMEOUT: Duration = Duration::from_secs(10);

/// `FRL3-FRIEND` host-share poll cadence: the relay link's read timeout
/// doubles as the worker's event poll, so allowlist refreshes (friend
/// removal kicks) apply within about this window.
pub(in crate::window) const FRIEND_SHARE_TIMEOUT: Duration = Duration::from_secs(3);

/// Commands the UI thread hands the friend-share worker.
pub(in crate::window) enum FriendShareCommand {
    /// Rebuild the session allowlist — removed friends are kicked
    /// (their streams terminated) inside `update_allowlist`.
    ApplyAllowlist(FriendAllowlist),
    /// Revoke the invite and end the pump.
    Stop,
}

/// The worker's view back to the UI thread: the registered invite code,
/// currently open guest streams, and a sticky error when the relay
/// drops the session underneath us.
#[derive(Default)]
pub(in crate::window) struct FriendShareShared {
    invite_code: Option<megu_proto::InviteCode>,
    /// `stream_id` → `(guest_name, verified guest megu-id)`.
    guests: BTreeMap<u32, (String, Option<String>)>,
    stopped: bool,
    last_error: Option<String>,
}

/// The `FRL3-FRIEND` host-share pump running on its own thread:
/// `FriendHostSession::recv_event` only returns per relay packet or per
/// `FRIEND_SHARE_TIMEOUT` read window, so between polls the worker
/// drains [`FriendShareCommand`]s and pumps guest↔world bytes over the
/// per-stream loopback TCP pipes it opens to the integrated server.
pub(in crate::window) struct FriendShareWorker {
    commands: mpsc::Sender<FriendShareCommand>,
    shared: Arc<Mutex<FriendShareShared>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// A minted 128-bit one-off [`Frl3GuestToken`] bound to a friend's
/// static key — admits exactly that guest key with that token while the
/// grant lives (share-mode admission still applies to the key itself:
/// `allowlist.allows` checks key *and* token).
pub(in crate::window) struct GuestLinkGrant {
    friend_pk: [u8; 32],
    token: Frl3GuestToken,
}

/// The friend-share pump. `recv_event` returns once per relay packet or
/// per `FRIEND_SHARE_TIMEOUT` read window; between windows the worker
/// drains UI commands (allowlist refresh = instant friend kicks, Stop)
/// and forwards each guest stream to a loopback TCP pipe into the
/// integrated server — the relay only ever sees AEAD records.
pub(in crate::window) fn run_friend_share_worker(
    mut host: FriendHostSession,
    world_addr: SocketAddr,
    shared: Arc<Mutex<FriendShareShared>>,
    commands: mpsc::Receiver<FriendShareCommand>,
) {
    let mut pipes: BTreeMap<u32, TcpStream> = BTreeMap::new();
    let mut stop = false;
    while !stop {
        match host.recv_event() {
            Ok(FriendHostEvent::GuestOpened {
                stream_id,
                guest_name,
            }) => {
                let friend_id = host.guest_friend_id(stream_id);
                match TcpStream::connect_timeout(&world_addr, FRIEND_SHARE_TIMEOUT) {
                    Ok(tcp) => {
                        let _ = tcp.set_nonblocking(true);
                        pipes.insert(stream_id, tcp);
                    }
                    Err(_) => {
                        let _ = host.close_stream(stream_id, "local world unreachable");
                    }
                }
                if let Ok(mut s) = shared.lock() {
                    s.guests.insert(stream_id, (guest_name, friend_id));
                }
            }
            Ok(FriendHostEvent::GameData { stream_id, payload }) => {
                let dead = pipes
                    .get_mut(&stream_id)
                    .is_some_and(|tcp| tcp.write_all(&payload).is_err());
                if dead {
                    pipes.remove(&stream_id);
                    let _ = host.close_stream(stream_id, "local link closed");
                }
            }
            Ok(FriendHostEvent::GuestClosed { stream_id, .. }) => {
                pipes.remove(&stream_id);
                if let Ok(mut s) = shared.lock() {
                    s.guests.remove(&stream_id);
                }
            }
            // A timed-out poll keeps partial frames buffered inside the
            // link — retrying loses nothing.
            Err(err) if err.contains("timed out") => {}
            Err(err) => {
                if let Ok(mut s) = shared.lock() {
                    s.last_error = Some(err);
                }
                break;
            }
        }
        while let Ok(command) = commands.try_recv() {
            match command {
                FriendShareCommand::ApplyAllowlist(allowlist) => {
                    if let Err(err) = host.update_allowlist(allowlist) {
                        if let Ok(mut s) = shared.lock() {
                            s.last_error = Some(err);
                        }
                    }
                }
                FriendShareCommand::Stop => stop = true,
            }
        }
        // World → guest: each pipe is nonblocking; a dead pipe closes
        // the stream so a crashed world can never wedge a guest.
        let mut dead = Vec::new();
        for (stream_id, tcp) in pipes.iter_mut() {
            let mut buf = [0u8; 8192];
            match tcp.read(&mut buf) {
                Ok(0) => dead.push(*stream_id),
                Ok(n) => {
                    if host.send_game_bytes(*stream_id, &buf[..n]).is_err() {
                        dead.push(*stream_id);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => dead.push(*stream_id),
            }
        }
        for stream_id in dead {
            pipes.remove(&stream_id);
            let _ = host.close_stream(stream_id, "local link closed");
        }
    }
    let _ = host.revoke();
    if let Ok(mut s) = shared.lock() {
        s.stopped = true;
        s.guests.clear();
    }
}

/// One status-line line's worth of `text` — char-boundary safe, so a
/// pasted `megu-friend:` link or `megu-id:` never splits mid-grapheme.
pub(in crate::window) fn truncate_for_status(text: &str) -> &str {
    const LIMIT: usize = 64;
    if text.len() <= LIMIT {
        return text;
    }
    let mut end = LIMIT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Crockford Base32 — the same alphabet `InviteCode` and `megu-id:`
/// render with — for the 128-bit token segment of `megu-friend:` links.
pub(in crate::window) const GUEST_LINK_B32: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

pub(in crate::window) fn guest_link_b32_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity((bytes.len() * 8).div_ceil(5));
    let mut acc = 0u32;
    let mut bits = 0u32;
    for &b in bytes {
        acc = (acc << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(GUEST_LINK_B32[((acc >> bits) & 31) as usize]));
        }
    }
    if bits > 0 {
        out.push(char::from(
            GUEST_LINK_B32[((acc << (5 - bits)) & 31) as usize],
        ));
    }
    out
}

pub(in crate::window) fn guest_link_b32_decode(text: &str) -> Result<Vec<u8>, String> {
    let mut acc = 0u64;
    let mut bits = 0u32;
    let mut out = Vec::with_capacity(text.len() * 5 / 8);
    for raw in text.bytes() {
        // Homoglyph normalization matches `InviteCode::parse`.
        let digit = match raw.to_ascii_uppercase() {
            b'O' => b'0',
            b'I' | b'L' => b'1',
            d => d,
        };
        let Some(v) = GUEST_LINK_B32.iter().position(|&c| c == digit) else {
            return Err("invalid base32 character in guest link".to_owned());
        };
        acc = (acc << 5) | v as u64;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}

/// `megu-friend:megu-id:<58>:MEGU-XXXX-XXXX:<26>` — host static id +
/// invite code + 128-bit one-off token, `:`-separated so the embedded
/// `megu-id:`/`MEGU-…` hyphens can't confuse the split. Fail-closed:
/// every segment is re-validated (id checksum, code shape, token size).
pub(in crate::window) fn parse_guest_link(
    link: &str,
) -> Result<([u8; 32], String, megu_proto::InviteCode, Frl3GuestToken), String> {
    let segs: Vec<&str> = link.trim().split(':').collect();
    if segs.len() != 5
        || !segs[0].eq_ignore_ascii_case("megu-friend")
        || !segs[1].eq_ignore_ascii_case("megu-id")
    {
        return Err("expected megu-friend:megu-id:<id>:<code>:<token>".to_owned());
    }
    let host_id = format!("megu-id:{}", segs[2]);
    let host_pk = parse_friend_id(&host_id).map_err(|e| format!("host id: {e}"))?;
    let code = megu_proto::InviteCode::parse(segs[3]).map_err(|e| format!("invite code: {e}"))?;
    let token = guest_link_b32_decode(segs[4])?;
    let token: [u8; 16] = token
        .try_into()
        .map_err(|_| "guest token must be 128 bits".to_owned())?;
    Ok((host_pk, host_id, code, Frl3GuestToken::from_bytes(token)))
}

/// The 40-bit value inside an [`megu_proto::InviteCode`], matching
/// `InviteCode`'s private `value()` — `as_bytes` is the code big-endian.
pub(in crate::window) fn invite_code_value(code: &megu_proto::InviteCode) -> u64 {
    let b = code.as_bytes();
    u64::from_be_bytes([0, 0, 0, b[0], b[1], b[2], b[3], b[4]])
}

/// Entropy for the friend-host session secret: `/dev/urandom` where it
/// exists, with the same pid/ASLR/monotonic-jitter mixer the relay crate
/// falls back to when it does not.
pub(in crate::window) fn host_secret_bytes() -> [u8; 16] {
    let mut buf = [0u8; 16];
    #[cfg(unix)]
    {
        use std::io::Read;
        if std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut buf))
            .is_ok()
        {
            return buf;
        }
    }
    let marker = Box::new(0u8);
    let mut x = (u64::from(std::process::id()) << 32)
        ^ (&*marker as *const u8 as usize) as u64
        ^ 0x9E37_79B9_7F4A_7C15;
    let t0 = Instant::now();
    for chunk in buf.chunks_mut(8) {
        x ^= t0.elapsed().as_nanos() as u64;
        x ^= x >> 30;
        x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x ^= x >> 27;
        x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^= x >> 31;
        chunk.copy_from_slice(&x.to_le_bytes()[..chunk.len()]);
    }
    buf
}

/// `UiAction::OpenUrl` — hand the link to the platform's URL handler and
/// report spawn failures back through the status line (the UI only emits
/// configured `https?` links).
pub(in crate::window) fn open_url(url: &str) -> Result<(), String> {
    let spawn = |program: &str, args: &[&str]| {
        std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("{program}: {e}"))
    };
    #[cfg(target_os = "macos")]
    {
        return spawn("open", &[url]);
    }
    #[cfg(target_os = "windows")]
    {
        return spawn("rundll32", &["url.dll,FileProtocolHandler", url]);
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        spawn("xdg-open", &[url])
    }
}

pub(in crate::window) fn retained_chat_on_reconnect(retain: bool, chat: &[String]) -> Vec<String> {
    if retain {
        chat.to_vec()
    } else {
        Vec::new()
    }
}

impl GpuApp {
    /// Spawn a session against `host:port` and switch the UI into gameplay.
    pub(in crate::window) fn connect_to(&mut self, host: String, port: u16) {
        let endpoint = format!("{host}:{port}");
        if self.last_server_address.as_deref() != Some(endpoint.as_str()) {
            self.session_paths.server_mods_dir = None;
        }
        self.last_server_address = Some(endpoint);
        let retained_chat = retained_chat_on_reconnect(
            self.ui.settings.qol.retain_chat_on_reconnect,
            &self.ui.hud.chat_lines,
        );
        let live = LiveSession::connect_with_paths_and_auth(
            host,
            port,
            self.config.username.clone(),
            self.config.mc_version.clone(),
            self.session_paths.clone(),
            self.config.access_token.clone(),
            self.config.uuid.clone(),
            self.ui.settings.video.view_distance as i8,
            client_information_options_from_ui(&self.ui.settings),
        );
        // Windowed path: the dedicated real-time `AudioMixThread` owns the
        // cpal stream; gameplay code enqueues `AudioCmd`s non-blocking.
        // (`attach_live` test fixtures intentionally keep the synchronous
        // `pump()` fallback.)
        // Windowed sessions hand their sink to the real-time mix thread
        // lazily in `render_frame` (first live frame): `AudioMixCore`
        // construction is heavy enough that running it on small test
        // threads overflows their stack, and headless/test sessions keep
        // the synchronous `pump()` path by design.
        self.live = Some(live);
        self.on_live_attached();
        self.ui.screen = Screen::InGameHud;
        self.ui.hud = megu_ui::state::HudState::default();
        // `HudState::default()` is a *survival* panel, and the survival layout's
        // vitals gate reads this copy. The session is the authority for
        // `game_mode` (it mirrors `game_event` 3 and `respawn`), so a creative
        // attach paints creative's empty vitals from the first frame instead of
        // survival hearts/food/armour/XP until the next HUD revision — and a
        // reconnect cannot resurrect them either, because
        // `LiveSession::sync_hud_to` re-asserts the mode on every frame.
        if let Some(live) = &self.live {
            self.ui.hud.game_mode = live.game_mode;
        }
        if !retained_chat.is_empty() {
            self.ui.hud.chat_lines = retained_chat;
            if let Some(live) = &mut self.live {
                live.clear_chat_log();
                live.set_chat_history_limit(self.ui.settings.qol.chat_history_lines);
                for line in self.ui.hud.chat_lines.iter().cloned() {
                    live.push_chat_line(line);
                }
            }
        }
        self.paused = false;
        self.maybe_regrab();
    }

    /// The Multiplayer screen's server-list store under `<gameDir>`
    /// (`.` when `--gameDir` is unset) — loaded fresh for every refresh
    /// and every mutation so `SaveServer`/`DeleteServer` always persist
    /// through the store's atomic commit instead of a stale snapshot.
    fn server_list_store(&self) -> Result<ServerListStore, String> {
        let dir = self
            .config
            .game_dir
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        ServerListStore::load(dir)
    }

    /// Repopulate `ui.multiplayer.servers` from the store on screen open
    /// and after every mutation; store failures land in the screen's
    /// status banner rather than dropping silently.
    pub(in crate::window) fn refresh_multiplayer_servers(&mut self) {
        let loaded = self.server_list_store();
        let multiplayer: &mut MultiplayerScreenState = &mut self.ui.multiplayer;
        match loaded {
            Ok(store) => {
                multiplayer.servers = store
                    .entries()
                    .iter()
                    .map(|entry| MultiplayerServerEntry {
                        name: entry.name.clone(),
                        address: entry.address.clone(),
                        port: entry.port,
                    })
                    .collect();
                if multiplayer
                    .selected
                    .is_some_and(|index| index >= multiplayer.servers.len())
                {
                    multiplayer.selected = None;
                }
            }
            Err(err) => {
                multiplayer.status = Some(err.clone());
                self.status_line(format!("Multiplayer: {err}"));
            }
        }
    }

    /// `UiAction::SaveServer`: append the direct-connect endpoint through
    /// the store (validation + atomic persistence inside), then refresh
    /// the visible rows so the UI mirrors exactly what was committed.
    pub(in crate::window) fn save_server_entry(&mut self, name: &str, address: &str, port: u16) -> Result<(), String> {
        let mut store = self.server_list_store()?;
        store.add(ServerEntry {
            name: name.to_owned(),
            address: address.to_owned(),
            port,
        })?;
        self.refresh_multiplayer_servers();
        self.ui.multiplayer.status = Some(format!("Saved {name}"));
        Ok(())
    }

    /// `UiAction::EditServer`: update row `index` through the store, then
    /// refresh the visible rows so the UI mirrors what was committed.
    pub(in crate::window) fn edit_server_entry(
        &mut self,
        index: usize,
        name: &str,
        address: &str,
        port: u16,
    ) -> Result<(), String> {
        let mut store = self.server_list_store()?;
        store.update(
            index,
            ServerEntry {
                name: name.to_owned(),
                address: address.to_owned(),
                port,
            },
        )?;
        self.refresh_multiplayer_servers();
        self.ui.multiplayer.status = Some(format!("Updated {name}"));
        Ok(())
    }

    /// `UiAction::DeleteServer`: remove row `index` through the store,
    /// then refresh; a stale row selection clears itself on rebuild.
    pub(in crate::window) fn delete_server_entry(&mut self, index: usize) -> Result<(), String> {
        let mut store = self.server_list_store()?;
        let removed = store.remove(index)?;
        self.refresh_multiplayer_servers();
        self.ui.multiplayer.status = Some(format!("Deleted {}", removed.name));
        Ok(())
    }

    /// Surface a server-list/store failure on the Multiplayer screen's
    /// status banner (and the global status line for logs/chat).
    pub(in crate::window) fn multiplayer_error(&mut self, err: &str) {
        self.ui.multiplayer.status = Some(err.to_owned());
        self.status_line(format!("Multiplayer: {err}"));
    }

    /// Title Multiplayer: connect to the configured server target.
    pub(in crate::window) fn join_multiplayer(&mut self) -> Result<(), String> {
        let (host, port) = self.config.connect.clone().ok_or_else(|| {
            "no server configured — pass --connect host:port or \
             --quickPlayMultiplayer host:port"
                .to_owned()
        })?;
        self.connect_to(host, port);
        Ok(())
    }

    /// Friends "join with code": bind a [`FriendGuestBridge`] to the
    /// configured relay, then run the normal session over its loopback
    /// endpoint — exactly the headless client's relay path.
    pub(in crate::window) fn join_with_code(&mut self, code_value: u64) -> Result<(), String> {
        let relay = self.friend_relay_addr()?;
        let display = invite_code_display(code_value);
        let code = megu_proto::InviteCode::parse(&display)
            .map_err(|e| format!("invite code {display}: {e}"))?;
        let bridge =
            FriendGuestBridge::start(&relay, &code, &self.config.username, FRIEND_TIMEOUT)?;
        let addr = bridge.local_addr();
        self.friend_bridge = Some(bridge);
        self.connect_to(addr.ip().to_string(), addr.port());
        Ok(())
    }

    /// Host side of "Play with Friends": register a live invite code on
    /// the relay while the integrated world is running. The session secret
    /// comes from the disk lane (`DrawHostSecrets`), because `/dev/urandom` is
    /// a file read that has no business on the frame thread.
    fn generate_invite(&mut self, secret: [u8; 16]) -> Result<(), String> {
        if self.singleplayer_server.is_none() {
            return Err("friend invites need a hosted world — start singleplayer first".to_owned());
        }
        let relay = self
            .config
            .relay
            .clone()
            .ok_or_else(|| "friend invites need --relay host:port".to_owned())?;
        let protocol = self.config.mc_version.parse::<i32>().unwrap_or(767);
        let world = self
            .config
            .quick_play_singleplayer
            .clone()
            .unwrap_or_else(|| "New World".to_owned());
        let session =
            FriendHostSession::register(&relay, protocol, &world, 8, secret, FRIEND_TIMEOUT)?;
        let code = session.invite_code();
        let value = invite_code_value(&code);
        self.friend_host = Some(session);
        self.ui.active_invite = Some(value);
        Ok(())
    }

    /// Finish a queued invite once the lane hands back the session secret.
    pub(in crate::window) fn finish_invite_request(&mut self, secrets: &[[u8; 16]]) {
        let Some(secret) = secrets.first().copied() else {
            self.status_line("Invite: entropy request returned no bytes");
            return;
        };
        match self.generate_invite(secret) {
            Ok(()) => self.status_line(format!("Invite ready: {}", self.ui.invite_display())),
            Err(err) => self.status_line(format!("Invite: {err}")),
        }
    }

    // ------------------------------------------------------------------
    // FRL3 friends: identity, allowlist store, host-share worker
    // ------------------------------------------------------------------

    /// `<gameDir>` or `.` — where `megu-identity.key`/`megu-friends.toml`
    /// (and every other launcher-scoped file) live.
    fn game_dir_path(&self) -> std::path::PathBuf {
        self.config
            .game_dir
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
    }

    /// Load `megu-identity.key` + `megu-friends.toml` and mirror them
    /// into `ui.friends`. Runs at boot and every time the Friends or
    /// Multiplayer screens open so a hand-edited toml is picked up; a
    /// corrupt file is reported, never silently replaced.
    pub(in crate::window) fn load_friends_state(&mut self) {
        let dir = self.game_dir_path();
        match load_or_create_identity(&dir) {
            Ok(identity) => self.frl_identity = Some(identity),
            Err(err) => self.status_line(format!("FRL3 identity: {err}")),
        }
        match FriendsStore::load(&dir) {
            Ok(mut store) => {
                if let Some(identity) = &self.frl_identity {
                    store.bind_identity(identity);
                }
                self.friends_store = Some(store);
            }
            Err(err) => self.status_line(format!("megu-friends.toml: {err}")),
        }
        self.refresh_friends_ui();
    }

    /// Mirror `friends_store` + the live share session into
    /// `ui.friends` after every mutation — the screen only ever shows
    /// what is persisted. Text fields the player is typing in are left
    /// alone (relay field check mirrors the address-field pattern).
    fn refresh_friends_ui(&mut self) {
        let ui_friends: &mut FriendsScreenState = &mut self.ui.friends;
        ui_friends.my_friend_id = self
            .frl_identity
            .as_ref()
            .map(Frl3Identity::friend_id)
            .unwrap_or_default();
        let mut rows = Vec::new();
        if let Some(store) = &self.friends_store {
            ui_friends.share_mode = match store.share_mode {
                StoreShareMode::Off => UiShareMode::Off,
                StoreShareMode::FriendsOnly => UiShareMode::FriendsOnly,
                StoreShareMode::SelectedFriends => UiShareMode::SelectedFriends,
            };
            if !ui_friends.relay_field_active() {
                ui_friends.relay_addr_text = store.relay_addr.clone().unwrap_or_default();
            }
            rows = store
                .friends
                .iter()
                .map(|f| FriendListEntry {
                    name: f.name.clone(),
                    friend_id: f.friend_id.clone(),
                    selected_for_share: f.selected_for_share,
                    connected: false,
                    sas_code: f.verified_sas,
                })
                .collect();
        }
        // Live guest streams mark the row of the friend the handshake
        // actually verified — the claim comes from `guest_friend_id`,
        // never the spoofable `guest_name`.
        if let Some(worker) = &self.friend_share {
            if let Ok(shared) = worker.shared.lock() {
                for (_, friend_id) in shared.guests.values() {
                    if let Some(friend_id) = friend_id {
                        if let Some(row) = rows.iter_mut().find(|r| &r.friend_id == friend_id) {
                            row.connected = true;
                        }
                    }
                }
            }
        }
        // The guest-side SAS lands on the joined host's row.
        if let Some((friend_id, sas)) = &self.friend_join_sas {
            if let Some(row) = rows.iter_mut().find(|r| &r.friend_id == friend_id) {
                row.sas_code = Some(*sas);
            }
        }
        ui_friends.friends = rows;
        if ui_friends
            .selected
            .is_some_and(|i| i >= ui_friends.friends.len())
        {
            ui_friends.selected = None;
        }
        ui_friends.scroll = ui_friends
            .scroll
            .min(ui_friends.friends.len().saturating_sub(1));
        ui_friends.sharing_active = self.friend_share.is_some();
    }

    /// The relay `host:port` joins and sharing bind to: an explicit
    /// `--relay` wins, the saved `megu-friends.toml` address is the
    /// fallback — so a saved relay never needs the CLI flag.
    pub(in crate::window) fn friend_relay_addr(&self) -> Result<String, String> {
        if let Some(relay) = &self.config.relay {
            return Ok(relay.clone());
        }
        self.friends_store
            .as_ref()
            .and_then(|store| store.relay_addr.clone())
            .ok_or_else(|| "set a relay address on the Friends screen (or pass --relay)".to_owned())
    }

    /// The allowlist the share session enforces right now: the store's
    /// mode-driven set plus the live 128-bit guest-link grant (a
    /// token-bound entry admits that one guest key with that token).
    pub(in crate::window) fn current_allowlist(&self) -> FriendAllowlist {
        let mut allowlist = self
            .friends_store
            .as_ref()
            .map(FriendsStore::active_allowlist)
            .unwrap_or_default();
        if let Some(grant) = &self.guest_link_grant {
            allowlist.add_with_token(grant.friend_pk, grant.token);
        }
        allowlist
    }

    /// Persist the store, then push the rebuilt allowlist into the live
    /// share worker — `update_allowlist` inside terminates the streams
    /// of friends that fell out of the set.
    fn commit_friends_store(&mut self) -> Result<(), String> {
        let Some(store) = &self.friends_store else {
            return Err("friends store not loaded".to_owned());
        };
        store
            .save(&self.game_dir_path())
            .map_err(|e| format!("megu-friends.toml save: {e}"))?;
        if let Some(worker) = &self.friend_share {
            let _ = worker
                .commands
                .send(FriendShareCommand::ApplyAllowlist(self.current_allowlist()));
        }
        Ok(())
    }

    /// `UiAction::AddFriend` — the store validates fail-closed (checksum,
    /// duplicate key, self-key); rejections land on the inline error
    /// line, never the void.
    pub(in crate::window) fn add_friend(&mut self, name: &str, friend_id: &str) {
        let Some(store) = &mut self.friends_store else {
            self.ui.friends.add_error = Some("friends store not loaded".to_owned());
            return;
        };
        match store.add_friend(name, friend_id) {
            Err(err) => self.ui.friends.add_error = Some(err),
            Ok(entry) => {
                let fid = entry.friend_id.clone();
                match self.commit_friends_store() {
                    Ok(()) => {
                        self.ui.friends.add_error = None;
                        self.ui.friends.add_name_text.clear();
                        self.ui.friends.add_id_text.clear();
                        self.ui.friends.status = Some(format!("Added {fid}"));
                    }
                    Err(err) => self.ui.friends.add_error = Some(err),
                }
            }
        }
        self.refresh_friends_ui();
    }

    /// `UiAction::RemoveFriend` — instant revoke: persists the removal,
    /// then the worker's allowlist refresh terminates any live guest
    /// stream for that key within one `FRIEND_SHARE_TIMEOUT` poll.
    pub(in crate::window) fn remove_friend(&mut self, friend_id: &str) {
        let Some(store) = &mut self.friends_store else {
            self.ui.friends.status = Some("friends store not loaded".to_owned());
            return;
        };
        if !store.remove_friend(friend_id) {
            self.ui.friends.status = Some("friend not in the allowlist".to_owned());
        } else {
            match self.commit_friends_store() {
                Ok(()) => {
                    self.ui.friends.status =
                        Some(format!("Removed {friend_id} — kicked from your world"))
                }
                Err(err) => self.ui.friends.status = Some(err),
            }
        }
        self.refresh_friends_ui();
    }

    /// `UiAction::SetFriendShareMode` — persist the mode, then start or
    /// stop the E2EE share session to match. `Off` revokes; an active
    /// mode registers when a world is hosted (or re-pushes the
    /// allowlist into a running session).
    pub(in crate::window) fn set_friend_share_mode(&mut self, mode: UiShareMode) {
        let store_mode = match mode {
            UiShareMode::Off => StoreShareMode::Off,
            UiShareMode::FriendsOnly => StoreShareMode::FriendsOnly,
            UiShareMode::SelectedFriends => StoreShareMode::SelectedFriends,
        };
        if let Some(store) = &mut self.friends_store {
            store.share_mode = store_mode;
        }
        if let Err(err) = self.commit_friends_store() {
            self.ui.friends.status = Some(err);
        }
        match mode {
            UiShareMode::Off => self.stop_friend_share(),
            _ => {
                if self.friend_share.is_none() && self.singleplayer_server.is_some() {
                    match self.start_friend_share() {
                        Ok(()) => {
                            self.ui.friends.status = Some("Sharing live".to_owned());
                        }
                        Err(err) => {
                            self.ui.friends.status = Some(format!("Sharing: {err}"));
                        }
                    }
                } else if self.friend_share.is_none() {
                    self.ui.friends.status =
                        Some("Sharing armed — starts when you host a world".to_owned());
                }
            }
        }
        self.refresh_friends_ui();
    }

    /// `UiAction::SetFriendSelected` — persist the row's
    /// `selected_for_share` flag and refresh the live allowlist.
    pub(in crate::window) fn set_friend_selected(&mut self, friend_id: &str, selected: bool) {
        let Some(store) = &mut self.friends_store else {
            return;
        };
        if store.set_selected(friend_id, selected) {
            if let Err(err) = self.commit_friends_store() {
                self.ui.friends.status = Some(err);
            }
        }
        self.refresh_friends_ui();
    }

    /// Verify a 6-digit E2EE Short Authentication String (`000000..=999999`)
    /// for the active session with `friend_id`. Persists `verified_sas` to
    /// `megu-friends.toml` on match; reports a mismatch without persisting.
    pub fn verify_friend_sas(
        &mut self,
        friend_id: &str,
        expected_sas: &str,
    ) -> Result<bool, String> {
        let expected = parse_sas_code(expected_sas)?;
        let target_pk =
            parse_friend_id(friend_id).map_err(|e| format!("invalid friend id '{friend_id}': {e}"))?;
        let observed = self
            .friend_join_sas
            .as_ref()
            .and_then(|(active_id, sas)| {
                parse_friend_id(active_id)
                    .ok()
                    .filter(|pk| *pk == target_pk)
                    .map(|_| *sas)
            })
            .ok_or_else(|| format!("no active E2EE session SAS for '{friend_id}'"))?;
        if !verify_sas_code(observed, expected) {
            self.ui.friends.status = Some(format!(
                "SAS mismatch: expected {}, observed {}",
                format_sas_code(expected),
                format_sas_code(observed),
            ));
            self.refresh_friends_ui();
            return Ok(false);
        }
        if let Some(store) = &mut self.friends_store {
            store.record_sas_verification(friend_id, observed)?;
            self.commit_friends_store()?;
        }
        self.ui.friends.status = Some(format!(
            "SAS {} verified for {friend_id}",
            format_sas_code(observed),
        ));
        self.refresh_friends_ui();
        Ok(true)
    }

    /// Apply CLI `FRL3` friend-share overrides (`--friend-share` /
    /// `--friend-allow`) to the in-game Friends store and live 1-hop allowlist.
    /// No-op (zero cost) when both arguments are empty/`None`.
    pub fn apply_cli_friend_overrides(
        &mut self,
        share_mode: Option<StoreShareMode>,
        extra_allow_ids: &[String],
    ) -> Result<usize, String> {
        if share_mode.is_none() && extra_allow_ids.is_empty() {
            return Ok(0);
        }
        if self.friends_store.is_none() {
            self.load_friends_state();
        }
        let Some(store) = &mut self.friends_store else {
            return Err("friends store not loaded".to_owned());
        };
        let mut added = 0usize;
        for raw_id in extra_allow_ids {
            let pk = parse_friend_id(raw_id)
                .map_err(|e| format!("invalid friend id '{raw_id}': {e}"))?;
            if let Some(existing) = store.friends.iter_mut().find(|f| f.public_key == pk) {
                existing.selected_for_share = true;
            } else {
                let label = format!("CLI-{}", added + 1);
                store.add_friend(&label, raw_id)?;
                let _ = store.set_selected(raw_id, true);
                added += 1;
            }
        }
        if let Some(mode) = share_mode {
            store.share_mode = mode;
        }
        self.commit_friends_store()?;
        self.refresh_friends_ui();
        Ok(added)
    }

    /// `UiAction::SaveRelayAddr` — persist the typed `host:port`; `""`
    /// clears. Joins and sharing read it back through
    /// [`Self::friend_relay_addr`].
    pub(in crate::window) fn save_relay_addr(&mut self, addr: &str) {
        let Some(store) = &mut self.friends_store else {
            self.ui.friends.status = Some("friends store not loaded".to_owned());
            return;
        };
        store.relay_addr = if addr.is_empty() {
            None
        } else {
            Some(addr.to_owned())
        };
        match self.commit_friends_store() {
            Ok(()) => {
                self.ui.friends.status = Some(if addr.is_empty() {
                    "Relay address cleared".to_owned()
                } else {
                    format!("Relay saved: {addr}")
                });
            }
            Err(err) => self.ui.friends.status = Some(err),
        }
        self.refresh_friends_ui();
    }

    /// Register the E2EE host-share session on the relay and spawn the
    /// pump thread. No-op when sharing already runs.
    fn start_friend_share(&mut self) -> Result<(), String> {
        if self.friend_share.is_some() {
            return Ok(());
        }
        let server = self
            .singleplayer_server
            .as_ref()
            .ok_or_else(|| "start a world first (Singleplayer)".to_owned())?;
        let identity = self
            .frl_identity
            .clone()
            .ok_or_else(|| "no FRL3 identity (megu-identity.key)".to_owned())?;
        // One-click publish goes through `friend_session`'s consent plan:
        // the player's Friends-screen toggle is the explicit
        // `PublishToFriends` consent, and the plan orders every transport
        // it allows. Port mapping is not requested, so the plan is
        // `[ProbeStunAndPunch, OpenRelayTunnel]`; the relay tunnel is the
        // implemented step today and the plan is validated before it.
        let policy = megu_proto::friend_session::FriendPublishPolicy::default();
        let plan = megu_proto::friend_session::plan_publish(
            &policy,
            megu_proto::friend_session::PublishConsent::PublishToFriends {
                allow_port_mapping: false,
            },
        )
        .map_err(|e| format!("publish plan: {e}"))?;
        if !plan.iter().any(|step| {
            matches!(
                step,
                megu_proto::friend_session::PublishStep::OpenRelayTunnel
            )
        }) {
            return Err("publish plan has no reachable transport".to_owned());
        }
        let relay = self.friend_relay_addr()?;
        let protocol = self.config.mc_version.parse::<i32>().unwrap_or(767);
        let world = self
            .config
            .quick_play_singleplayer
            .clone()
            .unwrap_or_else(|| "New World".to_owned());
        let host = FriendHostSession::register_e2ee_friends(
            &relay,
            protocol,
            &world,
            8,
            identity,
            self.current_allowlist(),
            FRIEND_SHARE_TIMEOUT,
        )?;
        let invite_code = host.invite_code();
        let shared = Arc::new(Mutex::new(FriendShareShared {
            invite_code: Some(invite_code),
            ..FriendShareShared::default()
        }));
        let (commands, inbox) = mpsc::channel();
        let worker_shared = Arc::clone(&shared);
        let world_addr = server.addr();
        let thread = std::thread::Builder::new()
            .name("friend-share".to_owned())
            .spawn(move || run_friend_share_worker(host, world_addr, worker_shared, inbox))
            .map_err(|e| format!("friend share worker: {e}"))?;
        self.friend_share = Some(FriendShareWorker {
            commands,
            shared,
            thread: Some(thread),
        });
        self.status_line(format!("Friend sharing live: {invite_code}"));
        Ok(())
    }

    /// Revoke the share session and join the pump thread (bounded by
    /// `FRIEND_SHARE_TIMEOUT` per pending relay read).
    pub(in crate::window) fn stop_friend_share(&mut self) {
        if let Some(mut worker) = self.friend_share.take() {
            let _ = worker.commands.send(FriendShareCommand::Stop);
            if let Some(thread) = worker.thread.take() {
                let _ = thread.join();
            }
        }
        self.guest_link_grant = None;
        self.ui.friends.guest_link = None;
        self.ui.friends.sharing_active = false;
    }

    /// Start sharing when the persisted mode is armed and a world is
    /// hosted — called after a singleplayer world attaches so the
    /// toggle survives restarts like vanilla's "Open to LAN".
    pub(in crate::window) fn maybe_start_friend_share(&mut self) {
        let armed = self
            .friends_store
            .as_ref()
            .is_some_and(|store| store.share_mode != StoreShareMode::Off);
        if armed && self.friend_share.is_none() && self.singleplayer_server.is_some() {
            if let Err(err) = self.start_friend_share() {
                self.status_line(format!("Friend sharing: {err}"));
            }
            self.refresh_friends_ui();
        }
    }

    /// Reap a worker that exited on its own (relay drop, fatal link
    /// error) and refresh the guest-connected row flags — polled from
    /// the event loop next to the other background workers.
    pub(in crate::window) fn poll_friend_share(&mut self) {
        let dead = self.friend_share.as_ref().is_some_and(|worker| {
            worker
                .shared
                .lock()
                .map(|shared| shared.stopped)
                .unwrap_or(false)
        });
        if dead {
            let mut last_error = None;
            if let Some(mut worker) = self.friend_share.take() {
                if let Ok(shared) = worker.shared.lock() {
                    last_error = shared.last_error.clone();
                }
                if let Some(thread) = worker.thread.take() {
                    let _ = thread.join();
                }
            }
            self.guest_link_grant = None;
            self.ui.friends.guest_link = None;
            self.ui.friends.sharing_active = false;
            match last_error {
                Some(err) => self.status_line(format!("Friend sharing stopped: {err}")),
                None => self.status_line("Friend sharing stopped"),
            }
            self.refresh_friends_ui();
        } else if self.friend_share.is_some() && self.ui.screen == Screen::Friends {
            self.refresh_friends_ui();
        }
    }

    /// `UiAction::GenerateGuestLink` — mint a 128-bit token bound to the
    /// selected friend's key, push it into the live allowlist, and
    /// compose the shareable `megu-friend:` link (host id + invite code
    /// + token).
    pub(in crate::window) fn generate_guest_link(&mut self, friend_id: &str) {
        match self.build_guest_link(friend_id) {
            Ok(link) => {
                self.ui.friends.guest_link = Some(link);
                self.ui.friends.status = Some("Guest link ready".to_owned());
            }
            Err(err) => self.ui.friends.status = Some(format!("Guest link: {err}")),
        }
        self.refresh_friends_ui();
    }

    fn build_guest_link(&mut self, friend_id: &str) -> Result<String, String> {
        let friend_pk = parse_friend_id(friend_id).map_err(|e| format!("friend id: {e}"))?;
        let token = Frl3GuestToken::generate();
        self.guest_link_grant = Some(GuestLinkGrant { friend_pk, token });
        let worker = self
            .friend_share
            .as_ref()
            .ok_or_else(|| "turn Sharing on first".to_owned())?;
        worker
            .commands
            .send(FriendShareCommand::ApplyAllowlist(self.current_allowlist()))
            .map_err(|_| "share worker is gone".to_owned())?;
        let invite_code = worker
            .shared
            .lock()
            .ok()
            .and_then(|shared| shared.invite_code)
            .ok_or_else(|| "no invite code yet".to_owned())?;
        let host_id = self
            .frl_identity
            .as_ref()
            .map(FriendsStore::my_friend_id)
            .ok_or_else(|| "no FRL3 identity".to_owned())?;
        Ok(format!(
            "megu-friend:{host_id}:{invite_code}:{}",
            guest_link_b32_encode(&token.as_bytes())
        ))
    }

    /// `UiAction::JoinFriendWorld` — 1-click E2EE join of a friend-hosted
    /// world row: the row's pinned `megu-id:` becomes the expected host
    /// key, its invite code + relay address come from the presence feed.
    pub(in crate::window) fn join_friend_world(&mut self, index: usize) -> Result<(), String> {
        let entry = self
            .ui
            .multiplayer
            .friend_worlds
            .get(index)
            .cloned()
            .ok_or_else(|| "friend world no longer listed".to_owned())?;
        let host_pk = parse_friend_id(&entry.friend_id)
            .map_err(|e| format!("friend id '{}': {e}", entry.friend_id))?;
        let code = megu_proto::InviteCode::parse(&entry.invite_code)
            .map_err(|e| format!("invite code {}: {e}", entry.invite_code))?;
        let relay = if entry.relay_addr.is_empty() {
            self.friend_relay_addr()?
        } else {
            entry.relay_addr.clone()
        };
        let identity = self
            .frl_identity
            .clone()
            .ok_or_else(|| "no FRL3 identity — open the Friends screen once".to_owned())?;
        let bridge = FriendGuestBridge::start_e2ee_friend(
            &relay,
            &code,
            &self.config.username,
            &identity,
            &host_pk,
            FRIEND_TIMEOUT,
        )?;
        if let Some(sas) = bridge.sas_code() {
            self.friend_join_sas = Some((entry.friend_id.clone(), sas));
            self.status_line(format!(
                "Friend join SAS {sas:06} — compare it with {}",
                entry.friend_name
            ));
        }
        let addr = bridge.local_addr();
        self.friend_bridge = Some(bridge);
        self.connect_to(addr.ip().to_string(), addr.port());
        Ok(())
    }

    /// `UiAction::JoinGuestLink` — parse the pasted `megu-friend:` link
    /// (host id + invite code + 128-bit token) and open the E2EE join
    /// with `start_e2ee_friend_with_token`.
    pub(in crate::window) fn join_guest_link(&mut self, link: &str) -> Result<(), String> {
        let (host_pk, host_id, code, token) = parse_guest_link(link)?;
        let relay = self.friend_relay_addr()?;
        let identity = self
            .frl_identity
            .clone()
            .ok_or_else(|| "no FRL3 identity — open the Friends screen once".to_owned())?;
        let bridge = FriendGuestBridge::start_e2ee_friend_with_token(
            &relay,
            &code,
            &self.config.username,
            &identity,
            &host_pk,
            token,
            FRIEND_TIMEOUT,
        )?;
        if let Some(sas) = bridge.sas_code() {
            self.friend_join_sas = Some((host_id, sas));
            self.status_line(format!(
                "Friend join SAS {sas:06} — compare it with your friend"
            ));
        }
        let addr = bridge.local_addr();
        self.friend_bridge = Some(bridge);
        self.connect_to(addr.ip().to_string(), addr.port());
        Ok(())
    }
}
