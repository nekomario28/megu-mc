// SPDX-License-Identifier: LGPL-3.0-or-later
// Opt-in `megu:voice_v1` (`VCR1`) proximity voice bridge.
//
// Multiplayer voice chat is, at the transport layer, a UDP relay: a client
// authenticates once with a per-session secret learned over the game
// connection, then streams opaque Opus frames the relay fans out to the players
// within earshot. The `VCR1` codec, the routing rules and the `VCFG`
// advertisement all live in `megu_proto::voice_relay`; this file is the one seam
// that connects them to the live server — the environment knobs that arm the
// relay, the embedded `UdpVoiceRelay` the game tick pumps, and the per-player
// secret plus `VoiceConfigNotice` the Play join sends on `megu:voice_v1`.
//
// Pure-Vanilla default OFF: with `MEGU_VOICE_PORT` unset (or 0) no socket is
// opened, no tick work runs and no frame is sent, so a default server stays
// byte-for-byte the vanilla one. The relay binds loopback unless
// `MEGU_ALLOW_PUBLIC_BIND` opts in — the same fail-closed posture the TCP
// listener and the `megu-voice-relay` sidecar share (`connection_limits::check_bind`).
//
// `VOICE_BRIDGE_ACTIVE` is the tick's fast path: one relaxed load when voice was
// never armed, so the stage costs a branch on a pure-vanilla server.

/// Default UDP bind host: loopback, so proximity voice is a same-host / tunneled
/// feature until the operator opts into a public address.
const VOICE_DEFAULT_BIND: &str = "127.0.0.1";
/// Default earshot for normal speech, in blocks.
const VOICE_DEFAULT_MAX_DISTANCE: f32 = 48.0;
/// Default earshot for whispered frames, in blocks.
const VOICE_DEFAULT_WHISPER_DISTANCE: f32 = 16.0;
/// Admitted `MEGU_VOICE_MAX_DISTANCE` range: below 4 blocks nobody standing in
/// the same room hears anything, above 256 the "proximity" claim is a lie and the
/// fan-out radius would cover a whole render distance.
const VOICE_MAX_DISTANCE_MIN: f32 = 4.0;
const VOICE_MAX_DISTANCE_MAX: f32 = 256.0;
/// Admitted `MEGU_VOICE_WHISPER_DISTANCE` floor: 2 blocks keeps a whisper from
/// collapsing to zero while never exceeding the normal earshot.
const VOICE_WHISPER_DISTANCE_MIN: f32 = 2.0;
/// MicFrames one authenticated sender may forward per second, handed to
/// `VoiceRelayConfig::max_packets_per_window`: one flooder cannot amplify UDP
/// traffic through the fan-out.
const VOICE_MAX_PACKETS_PER_WINDOW: u32 = 64;
/// Datagrams one tick may service before yielding: a saturated socket drains
/// across ticks instead of stalling the game loop inside `poll_once`.
const VOICE_TICK_DATAGRAM_BUDGET: u32 = 64;

/// The environment knobs, resolved and clamped once at boot.
#[derive(Clone, Debug, PartialEq)]
struct VoiceBridgeSettings {
    /// UDP port to bind; `0` only ever appears in a test, where `local_addr`
    /// resolves it to a real ephemeral port before anything is advertised.
    port: u16,
    /// Host to bind, as written by the operator (an IP literal or `localhost`).
    bind: String,
    /// Earshot for normal speech, in blocks.
    max_distance: f32,
    /// Earshot for whispered frames, in blocks.
    whisper_distance: f32,
}

impl VoiceBridgeSettings {
    /// `Ok(None)` is the pure-vanilla answer: `MEGU_VOICE_PORT` absent or `0`.
    /// `Err` is a refused configuration — a malformed port or a non-loopback
    /// bind without `MEGU_ALLOW_PUBLIC_BIND` — which boots with voice disabled
    /// and the reason logged rather than guessing a different address.
    fn from_env(
        env: &dyn Fn(&str) -> Option<String>,
        allow_public_bind: bool,
    ) -> Result<Option<Self>, String> {
        let Some(raw_port) = env("MEGU_VOICE_PORT") else {
            return Ok(None);
        };
        let port = raw_port
            .trim()
            .parse::<u16>()
            .map_err(|_| format!("MEGU_VOICE_PORT {raw_port:?} is not a port (1..=65535)"))?;
        if port == 0 {
            return Ok(None);
        }
        let bind = env("MEGU_VOICE_BIND")
            .map(|raw| raw.trim().to_owned())
            .filter(|raw| !raw.is_empty())
            .unwrap_or_else(|| VOICE_DEFAULT_BIND.to_owned());
        connection_limits::check_bind("the proximity voice relay", &bind, allow_public_bind)?;
        let max_distance = env("MEGU_VOICE_MAX_DISTANCE")
            .and_then(|raw| raw.trim().parse::<f32>().ok())
            .unwrap_or(VOICE_DEFAULT_MAX_DISTANCE)
            .clamp(VOICE_MAX_DISTANCE_MIN, VOICE_MAX_DISTANCE_MAX);
        let whisper_distance = env("MEGU_VOICE_WHISPER_DISTANCE")
            .and_then(|raw| raw.trim().parse::<f32>().ok())
            .unwrap_or(VOICE_DEFAULT_WHISPER_DISTANCE)
            .clamp(VOICE_WHISPER_DISTANCE_MIN, max_distance);
        Ok(Some(Self {
            port,
            bind,
            max_distance,
            whisper_distance,
        }))
    }

    /// The socket address to bind. `localhost` is the one accepted host name;
    /// every other non-IP value is a configuration error, not a silent
    /// fall back to loopback.
    fn socket_addr(&self) -> Result<std::net::SocketAddr, String> {
        let host = self.bind.trim();
        let ip = if host.eq_ignore_ascii_case("localhost") {
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
        } else {
            host.parse::<std::net::IpAddr>().map_err(|_| {
                format!("MEGU_VOICE_BIND {host:?} is not an IP address (use 127.0.0.1, ::1 or an address this host owns)")
            })?
        };
        Ok(std::net::SocketAddr::new(ip, self.port))
    }
}

/// Live `(uuid, dimension, (x, y, z))` snapshot handed to the proximity voice router.
type VoicePlayerPose = ([u8; 16], DimId, (f64, f64, f64));

/// The embedded relay plus the distances its `VCFG` notices advertise. One value
/// per process, owned by `VOICE_BRIDGE`; tests build it directly so nothing
/// touches the global or opens an unexpected port.
struct VoiceServerBridge {
    relay: megu_proto::voice_relay::UdpVoiceRelay,
    settings: VoiceBridgeSettings,
    /// The port `VCFG` advertises: the one the socket actually owns, so `0`
    /// (ephemeral) resolves to the real port before any client hears it.
    udp_port: u16,
}

impl VoiceServerBridge {
    /// Bind the relay on the configured address. The socket is non-blocking, so
    /// this cannot park the boot.
    fn bind(settings: VoiceBridgeSettings) -> Result<Self, String> {
        let addr = settings.socket_addr()?;
        let config = megu_proto::voice_relay::VoiceRelayConfig {
            max_distance: f64::from(settings.max_distance),
            whisper_distance: f64::from(settings.whisper_distance),
            max_packets_per_window: VOICE_MAX_PACKETS_PER_WINDOW,
            allow_groups: true,
        };
        let state = megu_proto::voice_relay::VoiceRelayState::new(config);
        let relay = megu_proto::voice_relay::UdpVoiceRelay::bind(addr, state)
            .map_err(|error| format!("cannot bind {addr}: {error}"))?;
        let udp_port = relay
            .local_addr()
            .map_err(|error| format!("cannot read the bound address of {addr}: {error}"))?
            .port();
        Ok(Self {
            relay,
            settings,
            udp_port,
        })
    }

    /// The address the relay is bound to, for the boot log and for tests.
    fn local_addr(&self) -> Option<std::net::SocketAddr> {
        self.relay.local_addr().ok()
    }

    /// Register the player and answer the `VCFG` notice to send them. The caller
    /// owns the secret (CSPRNG bytes): this layer only publishes it over the game
    /// connection, never over UDP.
    fn join_player(
        &mut self,
        uuid: [u8; 16],
        dim: DimId,
        pos: (f64, f64, f64),
        secret: [u8; 16],
    ) -> Option<Vec<u8>> {
        let mut player = megu_proto::voice_relay::VoicePlayerState::new(uuid, secret);
        player.dimension = dim.dimension_id().to_owned();
        player.pos = [pos.0, pos.1, pos.2];
        self.relay.state_mut().upsert_player(player);
        let notice = megu_proto::voice_relay::VoiceConfigNotice {
            udp_port: self.udp_port,
            secret,
            max_distance: self.settings.max_distance,
            whisper_distance: self.settings.whisper_distance,
        };
        match megu_proto::voice_relay::encode_voice_config(&notice) {
            Ok(bytes) => Some(bytes),
            Err(error) => {
                // Unreachable with the clamped settings above, but a client that
                // never learns the port is silent audio, so the reason is logged
                // instead of the frame vanishing.
                eprintln!("[megu] proximity voice: VCFG encode refused: {error:?}");
                None
            }
        }
    }

    /// Drop the player from the routing table. Their authenticated UDP binding
    /// goes with them, so a stale socket can no longer send or receive.
    fn leave_player(&mut self, uuid: &[u8; 16]) {
        self.relay.state_mut().remove_player(uuid);
    }

    /// Transport the live `(uuid, dimension, position)` snapshot into the router.
    /// The game layer owns position and dimension; the relay owns every byte of
    /// socket state, which is why nothing else is written here.
    fn sync_players(&mut self, players: &[VoicePlayerPose]) {
        let state = self.relay.state_mut();
        for &(uuid, dim, pos) in players {
            let dimension = dim.dimension_id();
            let Some(player) = state.player_mut(&uuid) else {
                // A player the boot never registered (or one removed by its
                // disconnect lease in the same tick): nothing to sync, and
                // registering here would resurrect a departed session.
                continue;
            };
            if player.dimension != dimension {
                player.dimension = dimension.to_owned();
            }
            player.pos = [pos.0, pos.1, pos.2];
        }
    }

    /// Drain the socket, at most `max_datagrams` per tick so a UDP flood cannot
    /// starve the game loop; whatever is left stays queued for the next tick.
    fn pump(&mut self, now: Instant, max_datagrams: u32) -> std::io::Result<u32> {
        let mut total = 0u32;
        while total < max_datagrams {
            let handled = self.relay.poll_once(now)?;
            if handled == 0 {
                break;
            }
            total = total.saturating_add(handled);
        }
        Ok(total)
    }
}

/// The process-wide relay. `None` until boot arms it, and back to `None` on a
/// clean shutdown so a stopped server holds no UDP socket.
static VOICE_BRIDGE: OnceLock<Mutex<Option<VoiceServerBridge>>> = OnceLock::new();
/// The tick's fast path: `false` on every pure-vanilla server.
static VOICE_BRIDGE_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Socket errors the tick swallowed. Logged on the first and then sparsely, so a
/// broken socket is observable without turning the tick into a log flood.
static VOICE_RELAY_ERRORS: AtomicU64 = AtomicU64::new(0);

fn voice_bridge_cell() -> &'static Mutex<Option<VoiceServerBridge>> {
    VOICE_BRIDGE.get_or_init(|| Mutex::new(None))
}

/// `true` when this server armed proximity voice. Consulted before the
/// Configuration-phase channel advertisement, so a default session advertises
/// exactly the channels it did before voice existed.
fn voice_bridge_is_enabled() -> bool {
    VOICE_BRIDGE_ACTIVE.load(Ordering::Relaxed)
}

/// Arm the relay from `MEGU_VOICE_*`. Inert unless `MEGU_VOICE_PORT` is a
/// non-zero port; a refused configuration logs the reason and leaves voice off.
fn voice_bridge_boot() {
    let settings = match VoiceBridgeSettings::from_env(
        &|name: &str| std::env::var(name).ok(),
        connection_limits::public_bind_allowed(),
    ) {
        Ok(Some(settings)) => settings,
        Ok(None) => return,
        Err(why) => {
            eprintln!("[megu] proximity voice (VCR1) disabled: {why}");
            return;
        }
    };
    let Some(configured) = settings.socket_addr().ok() else {
        eprintln!("[megu] proximity voice (VCR1) disabled: invalid bind address");
        return;
    };
    let (max_distance, whisper_distance) = (settings.max_distance, settings.whisper_distance);
    match VoiceServerBridge::bind(settings) {
        Ok(bridge) => {
            let addr = bridge
                .local_addr()
                .map_or_else(|| configured.to_string(), |bound| bound.to_string());
            *voice_bridge_cell()
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(bridge);
            VOICE_BRIDGE_ACTIVE.store(true, Ordering::Release);
            eprintln!(
                "[megu] proximity voice (VCR1) listening on {addr} (max={max_distance}m whisper={whisper_distance}m)"
            );
        }
        Err(why) => eprintln!("[megu] proximity voice (VCR1) disabled: {why}"),
    }
}

/// Register a joining player and answer the `VCFG` notice to send on
/// `megu:voice_v1`, or `None` when voice is off (the pure-vanilla path: no secret
/// is minted, no frame is sent). The session secret is OS CSPRNG bytes.
fn voice_bridge_on_player_join(
    uuid: [u8; 16],
    dim: DimId,
    pos: (f64, f64, f64),
) -> Option<Vec<u8>> {
    if !voice_bridge_is_enabled() {
        return None;
    }
    let mut secret = [0u8; 16];
    if !os_fill_random(&mut secret) {
        eprintln!(
            "[megu] proximity voice: OS entropy unavailable; no session secret issued for {:02x?}",
            &uuid[..4]
        );
        return None;
    }
    let mut cell = voice_bridge_cell()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    cell.as_mut()?.join_player(uuid, dim, pos, secret)
}

/// Drop a player from the relay when their session ends.
fn voice_bridge_on_player_leave(uuid: [u8; 16]) {
    if !voice_bridge_is_enabled() {
        return;
    }
    let mut cell = voice_bridge_cell()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(bridge) = cell.as_mut() {
        bridge.leave_player(&uuid);
    }
}

/// The `voice_bridge` tick stage: transport every live player's position and
/// dimension into the router, then pump the socket once. One relaxed atomic load
/// on a server that never armed voice.
fn voice_bridge_tick() {
    if !VOICE_BRIDGE_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let players: Vec<VoicePlayerPose> = client_snapshot()
        .iter()
        .map(|client| {
            let dim = *client.dim.lock().unwrap_or_else(|e| e.into_inner());
            let pos = *client.pos.lock().unwrap_or_else(|e| e.into_inner());
            (client.uuid, dim, (pos.0, pos.1, pos.2))
        })
        .collect();
    let mut cell = voice_bridge_cell()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(bridge) = cell.as_mut() else {
        return;
    };
    bridge.sync_players(&players);
    if let Err(error) = bridge.pump(Instant::now(), VOICE_TICK_DATAGRAM_BUDGET) {
        let count = VOICE_RELAY_ERRORS.fetch_add(1, Ordering::Relaxed) + 1;
        if count == 1 || count.is_multiple_of(1024) {
            eprintln!("[megu] proximity voice (VCR1) socket error #{count}: {error}");
        }
    }
}

/// Drop the socket on a clean server stop. Idempotent: a second call finds no
/// bridge and only clears the flag.
fn voice_bridge_shutdown() {
    VOICE_BRIDGE_ACTIVE.store(false, Ordering::Release);
    let taken = voice_bridge_cell()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    let Some(bridge) = taken else {
        return;
    };
    let metrics = bridge.relay.metrics();
    eprintln!(
        "[megu] proximity voice (VCR1) closed (rx={} tx={} auth_ok={} auth_rejected={} dropped_malformed={} dropped_rate_limited={})",
        metrics.rx_packets,
        metrics.tx_packets,
        metrics.auth_ok,
        metrics.auth_rejected,
        metrics.dropped_malformed,
        metrics.dropped_rate_limited
    );
}

#[cfg(test)]
mod voice_bridge_tests {
    use super::*;
    use megu_proto::voice_relay::{
        decode_packet, decode_voice_config, encode_packet, RouteReject, VoicePacket,
    };

    /// An environment table, so no test reads or writes the real process env.
    fn env_from(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |name| {
            pairs
                .iter()
                .find(|entry| entry.0 == name)
                .map(|entry| entry.1.to_owned())
        }
    }

    fn loopback_bridge() -> VoiceServerBridge {
        VoiceServerBridge::bind(VoiceBridgeSettings {
            port: 0,
            bind: VOICE_DEFAULT_BIND.to_owned(),
            max_distance: VOICE_DEFAULT_MAX_DISTANCE,
            whisper_distance: VOICE_DEFAULT_WHISPER_DISTANCE,
        })
        .expect("an ephemeral loopback relay binds")
    }

    /// One test voice client: a real UDP socket plus the identity the relay was
    /// told to expect.
    struct UdpClient {
        sock: std::net::UdpSocket,
        uuid: [u8; 16],
        secret: [u8; 16],
    }

    impl UdpClient {
        fn bind(uuid: [u8; 16], secret: [u8; 16]) -> Self {
            Self {
                sock: std::net::UdpSocket::bind("127.0.0.1:0").expect("voice client socket"),
                uuid,
                secret,
            }
        }

        fn send(&self, relay: std::net::SocketAddr, packet: &VoicePacket) {
            let bytes = encode_packet(packet).expect("VCR1 encodes");
            self.sock.send_to(&bytes, relay).expect("VCR1 datagram");
        }

        fn recv(&self, budget_ms: u64) -> Option<VoicePacket> {
            self.sock
                .set_read_timeout(Some(Duration::from_millis(budget_ms)))
                .ok()?;
            let mut buf = [0u8; 2048];
            let (n, _) = self.sock.recv_from(&mut buf).ok()?;
            decode_packet(&buf[..n]).ok()
        }
    }

    /// Drain the relay until its socket stays empty across several polls:
    /// loopback delivery is asynchronous, so one empty drain proves nothing.
    fn drain(bridge: &mut VoiceServerBridge) {
        let mut quiet = 0;
        for _ in 0..500 {
            match bridge.pump(Instant::now(), VOICE_TICK_DATAGRAM_BUDGET) {
                Ok(0) => {
                    quiet += 1;
                    if quiet >= 10 {
                        return;
                    }
                }
                Ok(_) => quiet = 0,
                Err(error) => panic!("relay socket error: {error}"),
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Auth `client` over UDP and drain the relay, as the `VCR1` handshake does.
    fn authenticate(
        bridge: &mut VoiceServerBridge,
        relay: std::net::SocketAddr,
        client: &UdpClient,
    ) {
        client.send(
            relay,
            &VoicePacket::Auth {
                player_uuid: client.uuid,
                secret: client.secret,
            },
        );
        drain(bridge);
        match client.recv(2000) {
            Some(VoicePacket::AuthAck { ok: true }) => {}
            other => panic!("expected AuthAck ok, got {other:?}"),
        }
    }

    #[test]
    fn voice_bridge_is_disabled_by_default() {
        // Unset: the pure-vanilla answer, no socket and no frame.
        assert!(matches!(
            VoiceBridgeSettings::from_env(&|_| None, false),
            Ok(None)
        ));
        // Port 0 is the explicit "disabled" spelling, not a bind on an
        // ephemeral port that nothing can reach.
        let disabled = env_from(&[("MEGU_VOICE_PORT", "0")]);
        assert!(matches!(
            VoiceBridgeSettings::from_env(&disabled, false),
            Ok(None)
        ));
        // Distances alone never arm it either.
        let distances_only = env_from(&[
            ("MEGU_VOICE_MAX_DISTANCE", "64"),
            ("MEGU_VOICE_WHISPER_DISTANCE", "8"),
        ]);
        assert!(matches!(
            VoiceBridgeSettings::from_env(&distances_only, false),
            Ok(None)
        ));
    }

    #[test]
    fn voice_settings_clamp_distances_and_refuse_a_public_bind() {
        let enabled = env_from(&[
            ("MEGU_VOICE_PORT", "24454"),
            ("MEGU_VOICE_MAX_DISTANCE", "9999"),
            ("MEGU_VOICE_WHISPER_DISTANCE", "999"),
        ]);
        let settings = VoiceBridgeSettings::from_env(&enabled, false)
            .expect("a valid configuration parses")
            .expect("an armed port enables voice");
        assert_eq!(settings.port, 24454);
        assert_eq!(
            settings.bind, VOICE_DEFAULT_BIND,
            "the default bind is loopback"
        );
        assert_eq!(settings.max_distance, VOICE_MAX_DISTANCE_MAX);
        assert_eq!(
            settings.whisper_distance, settings.max_distance,
            "a whisper never reaches further than normal speech"
        );

        let port_only = env_from(&[("MEGU_VOICE_PORT", "24454")]);
        let defaults = VoiceBridgeSettings::from_env(&port_only, false)
            .expect("a valid configuration parses")
            .expect("an armed port enables voice");
        assert_eq!(defaults.max_distance, VOICE_DEFAULT_MAX_DISTANCE);
        assert_eq!(defaults.whisper_distance, VOICE_DEFAULT_WHISPER_DISTANCE);
        // The floor holds too: nothing below 4 blocks is admitted.
        let tiny = env_from(&[
            ("MEGU_VOICE_PORT", "24454"),
            ("MEGU_VOICE_MAX_DISTANCE", "0.5"),
        ]);
        let clamped = VoiceBridgeSettings::from_env(&tiny, false)
            .expect("a valid configuration parses")
            .expect("an armed port enables voice");
        assert_eq!(clamped.max_distance, VOICE_MAX_DISTANCE_MIN);

        // A public bind needs the explicit opt-in, exactly like the TCP listener.
        let public = env_from(&[("MEGU_VOICE_PORT", "24454"), ("MEGU_VOICE_BIND", "0.0.0.0")]);
        assert!(
            VoiceBridgeSettings::from_env(&public, false).is_err(),
            "a non-loopback voice bind is refused without MEGU_ALLOW_PUBLIC_BIND"
        );
        let opted_in = VoiceBridgeSettings::from_env(&public, true)
            .expect("the opt-in admits a public bind")
            .expect("an armed port enables voice");
        assert!(
            opted_in.socket_addr().is_ok(),
            "the parsed address is bindable"
        );

        // A malformed port fails closed with a reason instead of guessing.
        let malformed = env_from(&[("MEGU_VOICE_PORT", "not-a-port")]);
        assert!(VoiceBridgeSettings::from_env(&malformed, false).is_err());
        // `localhost` is the one accepted host name.
        let named = env_from(&[
            ("MEGU_VOICE_PORT", "24454"),
            ("MEGU_VOICE_BIND", "localhost"),
        ]);
        let named = VoiceBridgeSettings::from_env(&named, false)
            .expect("localhost is loopback")
            .expect("an armed port enables voice");
        assert_eq!(
            named.socket_addr().expect("host name resolves"),
            std::net::SocketAddr::from(([127, 0, 0, 1], 24454))
        );
    }

    #[test]
    fn voice_join_issues_a_vcfg_notice_for_the_bound_udp_port() {
        let mut bridge = loopback_bridge();
        let uuid = [0x11u8; 16];
        let secret = [0x5au8; 16];
        let pos = (12.5, 64.0, -8.25);
        let bytes = bridge
            .join_player(uuid, DimId::Nether, pos, secret)
            .expect("a VCFG notice encodes");

        let notice = decode_voice_config(&bytes).expect("the notice round-trips");
        assert_eq!(
            notice.udp_port, bridge.udp_port,
            "the advertised port is the one the socket owns"
        );
        assert_ne!(notice.udp_port, 0, "port 0 is never advertised");
        assert_eq!(notice.secret, secret);
        assert_eq!(notice.max_distance, VOICE_DEFAULT_MAX_DISTANCE);
        assert_eq!(notice.whisper_distance, VOICE_DEFAULT_WHISPER_DISTANCE);

        let player = bridge
            .relay
            .state()
            .player(&uuid)
            .expect("the player is registered");
        assert_eq!(player.dimension, "minecraft:the_nether");
        assert_eq!(player.pos, [pos.0, pos.1, pos.2]);
        assert!(
            !player.authenticated,
            "authentication is a UDP handshake; the game channel only carries the secret"
        );
    }

    #[test]
    fn voice_positions_sync_from_the_live_snapshot_and_steer_routing() {
        let mut bridge = loopback_bridge();
        let relay = bridge.local_addr().expect("the relay is bound");
        let alice_uuid = [0xa1u8; 16];
        let bob_uuid = [0xb0u8; 16];
        let alice_secret = [0x01u8; 16];
        let bob_secret = [0x02u8; 16];
        bridge
            .join_player(alice_uuid, DimId::Overworld, (0.0, 64.0, 0.0), alice_secret)
            .expect("alice VCFG");
        bridge
            .join_player(bob_uuid, DimId::Overworld, (0.0, 64.0, 0.0), bob_secret)
            .expect("bob VCFG");
        let alice = UdpClient::bind(alice_uuid, alice_secret);
        let bob = UdpClient::bind(bob_uuid, bob_secret);
        authenticate(&mut bridge, relay, &alice);
        authenticate(&mut bridge, relay, &bob);

        // The game tick's snapshot puts bob out of earshot (200 blocks): his
        // position, not the router, is what silences the fan-out.
        let far = [
            (alice_uuid, DimId::Overworld, (0.0, 64.0, 0.0)),
            (bob_uuid, DimId::Overworld, (0.0, 64.0, 200.0)),
        ];
        bridge.sync_players(&far);
        assert_eq!(
            bridge
                .relay
                .state()
                .player(&bob_uuid)
                .expect("bob still registered")
                .pos,
            [0.0, 64.0, 200.0]
        );
        let opus = b"opus-frame-near";
        alice.send(
            relay,
            &VoicePacket::MicFrame {
                player_uuid: alice_uuid,
                seq: 1,
                whispering: false,
                opus_payload: opus.to_vec(),
            },
        );
        drain(&mut bridge);
        assert!(
            bob.recv(150).is_none(),
            "an out-of-earshot recipient receives nothing"
        );

        // Bob steps to 42 blocks: inside the 48-block earshot, so the same
        // MicFrame now reaches him with the exact squared distance.
        let near = [
            (alice_uuid, DimId::Overworld, (0.0, 64.0, 0.0)),
            (bob_uuid, DimId::Overworld, (0.0, 64.0, 42.0)),
        ];
        bridge.sync_players(&near);
        alice.send(
            relay,
            &VoicePacket::MicFrame {
                player_uuid: alice_uuid,
                seq: 2,
                whispering: false,
                opus_payload: opus.to_vec(),
            },
        );
        drain(&mut bridge);
        match bob.recv(2000) {
            Some(VoicePacket::PlayerSound {
                sender_uuid,
                seq,
                distance_sq,
                group,
                opus_payload,
                ..
            }) => {
                assert_eq!(sender_uuid, alice_uuid);
                assert_eq!(seq, 2);
                assert_eq!(
                    opus_payload,
                    opus.to_vec(),
                    "the payload is relayed verbatim"
                );
                assert_eq!(distance_sq, 42.0 * 42.0);
                assert!(!group, "proximity audio is not a group delivery");
            }
            other => panic!("expected a proxied PlayerSound, got {other:?}"),
        }

        // A dimension change is culled even at zero distance.
        let other_dim = [
            (alice_uuid, DimId::Overworld, (0.0, 64.0, 0.0)),
            (bob_uuid, DimId::Nether, (0.0, 64.0, 0.0)),
        ];
        bridge.sync_players(&other_dim);
        assert_eq!(
            bridge
                .relay
                .state()
                .player(&bob_uuid)
                .expect("bob still registered")
                .dimension,
            "minecraft:the_nether"
        );
        alice.send(
            relay,
            &VoicePacket::MicFrame {
                player_uuid: alice_uuid,
                seq: 3,
                whispering: false,
                opus_payload: opus.to_vec(),
            },
        );
        drain(&mut bridge);
        assert!(
            bob.recv(150).is_none(),
            "proximity audio never crosses a dimension"
        );
    }

    #[test]
    fn voice_leave_drops_the_player_and_its_audio() {
        let mut bridge = loopback_bridge();
        let relay = bridge.local_addr().expect("the relay is bound");
        let alice_uuid = [0xa1u8; 16];
        let bob_uuid = [0xb0u8; 16];
        let alice_secret = [0x01u8; 16];
        let bob_secret = [0x02u8; 16];
        let together = [
            (alice_uuid, DimId::Overworld, (0.0, 64.0, 0.0)),
            (bob_uuid, DimId::Overworld, (0.0, 64.0, 10.0)),
        ];
        bridge
            .join_player(alice_uuid, DimId::Overworld, (0.0, 64.0, 0.0), alice_secret)
            .expect("alice VCFG");
        bridge
            .join_player(bob_uuid, DimId::Overworld, (0.0, 64.0, 10.0), bob_secret)
            .expect("bob VCFG");
        bridge.sync_players(&together);
        let alice = UdpClient::bind(alice_uuid, alice_secret);
        let bob = UdpClient::bind(bob_uuid, bob_secret);
        authenticate(&mut bridge, relay, &alice);
        authenticate(&mut bridge, relay, &bob);

        bridge.leave_player(&bob_uuid);
        assert!(
            bridge.relay.state().player(&bob_uuid).is_none(),
            "the departed player is gone from the routing table"
        );
        assert_eq!(
            bridge
                .relay
                .state_mut()
                .route_mic(&bob_uuid, false, Instant::now()),
            Err(RouteReject::UnknownSender),
            "a removed player can no longer take the microphone"
        );

        // Their live socket is no longer an accepted sender either: the relay
        // does not resurrect the identity from a leftover UDP binding.
        bob.send(
            relay,
            &VoicePacket::MicFrame {
                player_uuid: bob_uuid,
                seq: 9,
                whispering: false,
                opus_payload: b"stale".to_vec(),
            },
        );
        drain(&mut bridge);
        assert!(
            alice.recv(150).is_none(),
            "audio from a departed player never reaches the room"
        );
        assert!(
            bridge.relay.state().player(&alice_uuid).is_some(),
            "the remaining player is untouched"
        );
    }
}
