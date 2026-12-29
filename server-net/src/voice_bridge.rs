// SPDX-License-Identifier: LGPL-3.0-or-later
//! Opt-in `megu:voice_v1` (`VCR1`) proximity voice bridge core.
//!
//! Pure-Vanilla default OFF: with `MEGU_VOICE_PORT` unset (or 0) no socket is
//! opened, no tick work runs and no frame is sent. The relay binds loopback
//! unless `MEGU_ALLOW_PUBLIC_BIND` opts in (`connection_limits::check_bind`).

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use megu_core::MutexExt;
use megu_proto::voice_relay::{
    encode_voice_config, UdpVoiceRelay, VoiceConfigNotice, VoicePlayerState, VoiceRelayConfig,
    VoiceRelayState,
};
use megu_worldgen::worldgen::DimId;

use crate::connection_limits;

/// Default UDP bind host: loopback.
pub const VOICE_DEFAULT_BIND: &str = "127.0.0.1";
/// Default earshot for normal speech, in blocks.
pub const VOICE_DEFAULT_MAX_DISTANCE: f32 = 48.0;
/// Default earshot for whispered frames, in blocks.
pub const VOICE_DEFAULT_WHISPER_DISTANCE: f32 = 16.0;
/// Admitted `MEGU_VOICE_MAX_DISTANCE` range.
pub const VOICE_MAX_DISTANCE_MIN: f32 = 4.0;
pub const VOICE_MAX_DISTANCE_MAX: f32 = 256.0;
/// Admitted `MEGU_VOICE_WHISPER_DISTANCE` floor.
pub const VOICE_WHISPER_DISTANCE_MIN: f32 = 2.0;
/// MicFrames one authenticated sender may forward per second.
pub const VOICE_MAX_PACKETS_PER_WINDOW: u32 = 64;
/// Datagrams one tick may service before yielding.
pub const VOICE_TICK_DATAGRAM_BUDGET: u32 = 64;

/// The environment knobs, resolved and clamped once at boot.
#[derive(Clone, Debug, PartialEq)]
pub struct VoiceBridgeSettings {
    /// UDP port to bind; `0` only ever appears in a test.
    pub port: u16,
    /// Host to bind (an IP literal or `localhost`).
    pub bind: String,
    /// Earshot for normal speech, in blocks.
    pub max_distance: f32,
    /// Earshot for whispered frames, in blocks.
    pub whisper_distance: f32,
}

impl VoiceBridgeSettings {
    /// `Ok(None)` is the pure-vanilla answer: `MEGU_VOICE_PORT` absent or `0`.
    pub fn from_env(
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

    /// The socket address to bind. `localhost` is the one accepted host name.
    pub fn socket_addr(&self) -> Result<SocketAddr, String> {
        let host = self.bind.trim();
        let ip = if host.eq_ignore_ascii_case("localhost") {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        } else {
            host.parse::<IpAddr>().map_err(|_| {
                format!(
                    "MEGU_VOICE_BIND {host:?} is not an IP address (use 127.0.0.1, ::1 or an address this host owns)"
                )
            })?
        };
        Ok(SocketAddr::new(ip, self.port))
    }
}

/// Live `(uuid, dimension, (x, y, z))` snapshot handed to the proximity voice router.
pub type VoicePlayerPose = ([u8; 16], DimId, (f64, f64, f64));

/// The embedded relay plus the distances its `VCFG` notices advertise.
pub struct VoiceServerBridge {
    pub relay: UdpVoiceRelay,
    pub settings: VoiceBridgeSettings,
    /// The port `VCFG` advertises (resolved from ephemeral port `0` after bind).
    pub udp_port: u16,
}

impl VoiceServerBridge {
    /// Bind the relay on the configured address. The socket is non-blocking.
    pub fn bind(settings: VoiceBridgeSettings) -> Result<Self, String> {
        let addr = settings.socket_addr()?;
        let config = VoiceRelayConfig {
            max_distance: f64::from(settings.max_distance),
            whisper_distance: f64::from(settings.whisper_distance),
            max_packets_per_window: VOICE_MAX_PACKETS_PER_WINDOW,
            allow_groups: true,
        };
        let state = VoiceRelayState::new(config);
        let relay = UdpVoiceRelay::bind(addr, state)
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
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.relay.local_addr().ok()
    }

    /// Register the player and answer the `VCFG` notice to send them.
    pub fn join_player(
        &mut self,
        uuid: [u8; 16],
        dim: DimId,
        pos: (f64, f64, f64),
        secret: [u8; 16],
    ) -> Option<Vec<u8>> {
        let mut player = VoicePlayerState::new(uuid, secret);
        player.dimension = dim.dimension_id().to_owned();
        player.pos = [pos.0, pos.1, pos.2];
        self.relay.state_mut().upsert_player(player);
        let notice = VoiceConfigNotice {
            udp_port: self.udp_port,
            secret,
            max_distance: self.settings.max_distance,
            whisper_distance: self.settings.whisper_distance,
        };
        match encode_voice_config(&notice) {
            Ok(bytes) => Some(bytes),
            Err(error) => {
                eprintln!("[megu] proximity voice: VCFG encode refused: {error:?}");
                None
            }
        }
    }

    /// Drop the player from the routing table along with their UDP binding.
    pub fn leave_player(&mut self, uuid: &[u8; 16]) {
        self.relay.state_mut().remove_player(uuid);
    }

    /// Transport the live `(uuid, dimension, position)` snapshot into the router.
    pub fn sync_players(&mut self, players: &[VoicePlayerPose]) {
        let state = self.relay.state_mut();
        for &(uuid, dim, pos) in players {
            let dimension = dim.dimension_id();
            let Some(player) = state.player_mut(&uuid) else {
                continue;
            };
            if player.dimension != dimension {
                player.dimension = dimension.to_owned();
            }
            player.pos = [pos.0, pos.1, pos.2];
        }
    }

    /// Drain the socket, at most `max_datagrams` per tick.
    pub fn pump(&mut self, now: Instant, max_datagrams: u32) -> std::io::Result<u32> {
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

/// The tick's fast path: `false` on every pure-vanilla server.
static VOICE_BRIDGE_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Socket errors the tick swallowed (logged sparsely).
static VOICE_RELAY_ERRORS: AtomicU64 = AtomicU64::new(0);

/// `true` when this server armed proximity voice.
pub fn voice_bridge_is_enabled() -> bool {
    VOICE_BRIDGE_ACTIVE.load(Ordering::Relaxed)
}

/// Arm the relay from `MEGU_VOICE_*` into `cell`.
pub fn voice_bridge_boot_into(cell: &Mutex<Option<VoiceServerBridge>>) {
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
    let Ok(configured) = settings.socket_addr() else {
        eprintln!("[megu] proximity voice (VCR1) disabled: invalid bind address");
        return;
    };
    let (max_distance, whisper_distance) = (settings.max_distance, settings.whisper_distance);
    match VoiceServerBridge::bind(settings) {
        Ok(bridge) => {
            let addr = bridge
                .local_addr()
                .map_or_else(|| configured.to_string(), |bound| bound.to_string());
            *cell.lock_unpoison() = Some(bridge);
            VOICE_BRIDGE_ACTIVE.store(true, Ordering::Release);
            eprintln!(
                "[megu] proximity voice (VCR1) listening on {addr} (max={max_distance}m whisper={whisper_distance}m)"
            );
        }
        Err(why) => eprintln!("[megu] proximity voice (VCR1) disabled: {why}"),
    }
}

/// Register a joining player and answer the `VCFG` notice, or `None` when voice is off.
pub fn voice_bridge_on_player_join_into(
    cell: &Mutex<Option<VoiceServerBridge>>,
    uuid: [u8; 16],
    dim: DimId,
    pos: (f64, f64, f64),
    fill_random: impl FnOnce(&mut [u8]) -> bool,
) -> Option<Vec<u8>> {
    if !voice_bridge_is_enabled() {
        return None;
    }
    let mut secret = [0u8; 16];
    if !fill_random(&mut secret) {
        eprintln!(
            "[megu] proximity voice: OS entropy unavailable; no session secret issued for {:02x?}",
            &uuid[..4]
        );
        return None;
    }
    let mut guard = cell.lock_unpoison();
    guard.as_mut()?.join_player(uuid, dim, pos, secret)
}

/// Drop a player from the relay when their session ends.
pub fn voice_bridge_on_player_leave_into(
    cell: &Mutex<Option<VoiceServerBridge>>,
    uuid: [u8; 16],
) {
    if !voice_bridge_is_enabled() {
        return;
    }
    let mut guard = cell.lock_unpoison();
    if let Some(bridge) = guard.as_mut() {
        bridge.leave_player(&uuid);
    }
}

/// The `voice_bridge` tick stage: sync positions and pump the socket.
/// `players` is only called when voice is armed.
pub fn voice_bridge_tick_into(
    cell: &Mutex<Option<VoiceServerBridge>>,
    players: impl FnOnce() -> Vec<VoicePlayerPose>,
) {
    if !VOICE_BRIDGE_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let snapshot = players();
    let mut guard = cell.lock_unpoison();
    let Some(bridge) = guard.as_mut() else {
        return;
    };
    bridge.sync_players(&snapshot);
    if let Err(error) = bridge.pump(Instant::now(), VOICE_TICK_DATAGRAM_BUDGET) {
        let count = VOICE_RELAY_ERRORS.fetch_add(1, Ordering::Relaxed) + 1;
        if count == 1 || count.is_multiple_of(1024) {
            eprintln!("[megu] proximity voice (VCR1) socket error #{count}: {error}");
        }
    }
}

/// Drop the socket on a clean server stop. Idempotent.
pub fn voice_bridge_shutdown_into(cell: &Mutex<Option<VoiceServerBridge>>) {
    VOICE_BRIDGE_ACTIVE.store(false, Ordering::Release);
    let taken = cell.lock_unpoison().take();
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
    use std::time::Duration;

    use megu_proto::voice_relay::{
        decode_packet, decode_voice_config, encode_packet, RouteReject, VoicePacket,
    };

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

        fn send(&self, relay: SocketAddr, packet: &VoicePacket) {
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

    fn authenticate(bridge: &mut VoiceServerBridge, relay: SocketAddr, client: &UdpClient) {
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
        assert!(matches!(
            VoiceBridgeSettings::from_env(&|_| None, false),
            Ok(None)
        ));
        let disabled = env_from(&[("MEGU_VOICE_PORT", "0")]);
        assert!(matches!(
            VoiceBridgeSettings::from_env(&disabled, false),
            Ok(None)
        ));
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
        assert_eq!(settings.bind, VOICE_DEFAULT_BIND);
        assert_eq!(settings.max_distance, VOICE_MAX_DISTANCE_MAX);
        assert_eq!(settings.whisper_distance, settings.max_distance);

        let port_only = env_from(&[("MEGU_VOICE_PORT", "24454")]);
        let defaults = VoiceBridgeSettings::from_env(&port_only, false)
            .expect("a valid configuration parses")
            .expect("an armed port enables voice");
        assert_eq!(defaults.max_distance, VOICE_DEFAULT_MAX_DISTANCE);
        assert_eq!(defaults.whisper_distance, VOICE_DEFAULT_WHISPER_DISTANCE);

        let tiny = env_from(&[
            ("MEGU_VOICE_PORT", "24454"),
            ("MEGU_VOICE_MAX_DISTANCE", "0.5"),
        ]);
        let clamped = VoiceBridgeSettings::from_env(&tiny, false)
            .expect("a valid configuration parses")
            .expect("an armed port enables voice");
        assert_eq!(clamped.max_distance, VOICE_MAX_DISTANCE_MIN);

        let public = env_from(&[("MEGU_VOICE_PORT", "24454"), ("MEGU_VOICE_BIND", "0.0.0.0")]);
        assert!(VoiceBridgeSettings::from_env(&public, false).is_err());
        let opted_in = VoiceBridgeSettings::from_env(&public, true)
            .expect("the opt-in admits a public bind")
            .expect("an armed port enables voice");
        assert!(opted_in.socket_addr().is_ok());

        let malformed = env_from(&[("MEGU_VOICE_PORT", "not-a-port")]);
        assert!(VoiceBridgeSettings::from_env(&malformed, false).is_err());
        let named = env_from(&[
            ("MEGU_VOICE_PORT", "24454"),
            ("MEGU_VOICE_BIND", "localhost"),
        ]);
        let named = VoiceBridgeSettings::from_env(&named, false)
            .expect("localhost is loopback")
            .expect("an armed port enables voice");
        assert_eq!(
            named.socket_addr().expect("host name resolves"),
            SocketAddr::from(([127, 0, 0, 1], 24454))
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
        assert_eq!(notice.udp_port, bridge.udp_port);
        assert_ne!(notice.udp_port, 0);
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
        assert!(!player.authenticated);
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
        assert!(bob.recv(150).is_none());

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
                assert_eq!(opus_payload, opus.to_vec());
                assert_eq!(distance_sq, 42.0 * 42.0);
                assert!(!group);
            }
            other => panic!("expected a proxied PlayerSound, got {other:?}"),
        }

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
        assert!(bob.recv(150).is_none());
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
        assert!(bridge.relay.state().player(&bob_uuid).is_none());
        assert_eq!(
            bridge
                .relay
                .state_mut()
                .route_mic(&bob_uuid, false, Instant::now()),
            Err(RouteReject::UnknownSender),
        );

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
        assert!(alice.recv(150).is_none());
        assert!(bridge.relay.state().player(&alice_uuid).is_some());
    }
}
