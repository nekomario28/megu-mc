struct PreplaySession {
    s: TcpStream,
    peer: String,
    name: String,
    uuid: [u8; 16],
    login_skin: Option<(String, String)>,
    authenticated: bool,
    login: connection_limits::LoginGuard,
    compression: Option<usize>,
    rx: RxBuf,
    link: ConfigLink,
    client_view: i32,
    cipher_guard: Option<SocketCipherGuard>,
    compression_registration: Option<LoginCompression>,
}

struct PlaySession {
    s: TcpStream,
    me: Arc<Client>,
    rx: RxBuf,
    compression: Option<usize>,
    retry_chunks: bool,
    view: i32,
    initial_held: i16,
    disconnect_guard: ConnectionCleanupGuard,
    cipher_guard: Option<SocketCipherGuard>,
    compression_registration: Option<LoginCompression>,
    /// Drops this connection's `ClientInformation` entry when the play session
    /// ends, whether the loop broke cleanly or unwound through a panic.
    client_information_lease: ClientInformationLease,
    /// Drops this connection's live magic player state on the same two exits,
    /// so caster attributes, pending spells and status effects cannot be
    /// inherited by the next session under this UUID.
    magic_lease: MagicPlayerLease,
    /// Drops this connection's proximity voice registration on those same two
    /// exits, so a departed session cannot keep a routing entry or keep taking
    /// audio from the `VCR1` relay.
    voice_lease: VoicePlayerLease,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PlayPacketControl {
    Handled,
    Skip,
    Break,
}

struct PlayPacketContext<'a> {
    me: &'a Arc<Client>,
    retry_chunks: &'a mut bool,
    keepalive: &'a mut connection_limits::KeepaliveState,
    keepalive_sent_at: &'a mut Option<Instant>,
    view: &'a mut i32,
    held_slot: &'a mut i16,
    chat_throttle: &'a mut connection_limits::ChatThrottle,
    move_guard: &'a mut ingress_guard::MovementFloodGuard,
}

/// Vanilla `PlayerList.disconnectAllPlayersWithProfile`: every live session
/// carrying this UUID gets the translatable duplicate-login Disconnect and its
/// socket is shut so the play loop unwinds into the normal save+unregister
/// teardown. The client list is snapshotted before any socket write — the W12
/// lock-order rule forbids holding `clients()` across blocking I/O.
fn kick_duplicate_login_sessions(uuid: &[u8; 16]) {
    let matches: Vec<Arc<Client>> = client_snapshot()
        .into_iter()
        .filter(|c| &c.uuid == uuid)
        .collect();
    for c in matches {
        c.clear_play_backlog();
        // Release the socket lock after enqueueing Disconnect so the background
        // play writer flushes `0x1D` before shutting down the socket.
        if let Ok(mut w) = c.sock.lock() {
            play_disconnect_key(&mut w, "multiplayer.disconnect.duplicate_login");
        }
        c.close_play_writer();
    }
}

/// One entry of the status `players.sample`: `MinecraftServer.buildPlayerStatus`
/// (`bG()`) reads `ServerPlayer.allowsListing()` (`aa()`) and substitutes
/// `ANONYMOUS_PLAYER_PROFILE` — `new GameProfile(Util.NIL_UUID,
/// "Anonymous Player")` — for a player who turned server listing off. The
/// sample therefore keeps its length and `players.online` still counts them;
/// only the identity is withheld.
fn status_sample_entry(client: &Client) -> (String, [u8; 16]) {
    if player_allows_listing(client) {
        (client.name.clone(), client.uuid)
    } else {
        ("Anonymous Player".to_owned(), [0u8; 16])
    }
}

/// The `ClientboundCommandsPacket` (`0x11`) body for `level`: the
/// permission-filtered Brigadier tree `run_command_ctx` parses, serialized by
/// `brigadier_wire::commands_payload`. `send_packet` owns the length prefix and
/// the connection's compression state, so the tree travels on the same path
/// every other play packet does — `brigadier_wire::commands_packet` writes the
/// same bytes as an uncompressed frame, which the tests pin.
fn commands_tree_payload(level: u8) -> std::io::Result<Vec<u8>> {
    brigadier_wire::commands_payload(&command_tree_at_level(level)).map_err(std::io::Error::other)
}

fn send_commands_tree(socket: &mut TcpStream, level: u8) -> std::io::Result<()> {
    send_packet(
        socket,
        i64::from(brigadier_wire::CLIENTBOUND_COMMANDS),
        commands_tree_payload(level)?,
    )
}

/// `PlayerList.sendPlayerPermissionLevel`: the op-level entity event
/// (`24 + level`) on the player's own entity, then the permission-filtered
/// tree on `0x11`. Vanilla re-runs that pair whenever a player's level moves —
/// `/op`, `/deop` and a `/reload` that re-reads `ops.json` — so the refresh is
/// one call rather than a re-implementation per command.
pub(crate) fn send_commands_tree_to_player(me: &Client) -> bool {
    let level = client_permission_level(me);
    let mut socket = me.sock.lock().unwrap_or_else(|e| e.into_inner());
    if send_packet(&mut socket, 0x1f, permission_event(me.eid, level)).is_err() {
        return false;
    }
    send_commands_tree(&mut socket, level).is_ok()
}

// ---------------------------------------------------------------------------
// NeoForge loader handshake over the configuration phase
//
// Vanilla 1.21.1 has no loader handshake: the configuration phase is a fixed
// packet sequence and the play phase assumes both sides agree on the payload
// table. NeoForge 21.1 inserts one, and a modded client that is not admitted
// through it *disconnects itself*: `NetworkRegistry.initializeOtherConnection`
// (client) runs when the server's `minecraft:brand` arrives without a prior
// `neoforge:register` query, negotiates the client's own payload table against
// an empty server one, and aborts with
// `neoforge.network.negotiation.failure.vanilla.server.not_supported` as soon
// as a single installed mod registered a required channel.
//
// The order below is the NeoForge patch to
// `ServerConfigurationPacketListenerImpl.startConfiguration` (NeoForge
// 21.1.219 userdev `patches/net/minecraft/server/network/ServerConfigurationPacketListenerImpl.java.patch`;
// 21.1.172 carries the same patch):
//
// 1. `minecraft:unregister` with `getInitialServerUnregisterChannels()`,
// 2. `minecraft:register` with `getInitialListeningChannels()` — the
//    `BUILTIN_PAYLOADS` key set,
// 3. the `neoforge:register` query with an **empty** map,
// 4. `ping` id 0.
//
// All four go out before vanilla's `brand`, so the client has already moved to
// `ConnectionType.NEOFORGE` (and answered the query) by the time it sees the
// brand or `update_enabled_features` and would otherwise fall back to the
// "other" path. After the prologue, `config_neo_wait_prologue` waits briefly
// for either the peer's `neoforge:register` query answer (modded peer) or its
// `pong(0)` reply (vanilla peer), so negotiation finishes before vanilla's
// `select_known_packs` and `config_neo_run_frozen_sync` runs in upstream's
// early-task slot without stalling scripted peers that ignore ping 0.
//
// A peer that never answers the query keeps the plain vanilla sequence: it
// receives four frames vanilla clients already handle — `minecraft:register` /
// `minecraft:unregister` are `DinnerboneProtocolUtils` NUL-terminated channel
// names, and `neoforge:register` is an unknown channel it discards as a
// `DiscardedPayload`.
//
// The codecs and the negotiation algorithm are `megu_proto::neoforge_negotiation`
// (verified against `NetworkRegistry`, `NetworkComponentNegotiator` and the
// payload records of the pinned 21.1.172 sources); this file owns only the
// configuration-phase order and the socket writes.
// ---------------------------------------------------------------------------

/// Configuration clientbound `custom_payload` id in protocol 767: the
/// `(Configuration, Clientbound, "custom_payload", 0x01)` entry of the shared
/// protocol table, the same owner the play-phase id comes from.
const CONFIG_S2C_CUSTOM_PAYLOAD_ID: i64 = 0x01;
/// Configuration clientbound `ping` (`0x05`), whose id the prologue sets to 0.
const CONFIG_S2C_PING_ID: i64 = 0x05;
/// The ping id `startConfiguration` sends.
const CONFIG_NEO_PING_ID: i32 = 0;
/// How long the phase waits after sending the prologue for either the peer's
/// `neoforge:register` query answer or its `pong(0)` reply. Real NeoForge and
/// vanilla clients answer immediately; this bound only applies to scripted
/// peers that ignore both.
const CONFIG_NEO_PROLOGUE_WAIT_MS: u64 = 250;
/// How long the phase waits for the peer's `frozen_registry_sync_completed`
/// before continuing without it. A real NeoForge client answers immediately;
/// the budget bounds one that stops mid-task, and losing the answer costs only
/// the registry remap, never the connection.
const CONFIG_NEO_FROZEN_SYNC_WAIT_MS: u64 = 5_000;

/// `NetworkRegistry.getInitialServerUnregisterChannels()`: the channels the
/// phase forgets before re-registering. Upstream adds every optional
/// serverbound *play* registration; this server registers no mod play payload
/// in the configuration phase, so the vanilla pair is the whole list.
const CONFIG_NEO_INITIAL_UNREGISTER: &[&str] = &["minecraft:register", "minecraft:unregister"];

/// Where one connection's loader handshake stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConfigNeoState {
    /// The prologue went out; the peer's `neoforge:register` answer has not
    /// arrived, so the peer may still be vanilla.
    Querying,
    /// Negotiated: `neoforge:network` carried the accepted setup.
    Accepted,
    /// The frozen-registry task ran and the peer confirmed it.
    Synced,
}

/// One connection's loader handshake: the local payload table the server
/// declares, plus how far the exchange got.
struct ConfigNeoHandshake {
    negotiation: megu_proto::neoforge_negotiation::NeoForgeNegotiation,
    state: ConfigNeoState,
    /// The setup that went out. `NetworkRegistry.hasChannel` reads the same
    /// table back before it runs a configuration task, which is how upstream
    /// decides whether a peer can accept the frozen-registry payloads at all.
    setup: megu_proto::neoforge_negotiation::ModdedNetworkPayload,
}

/// The local payload table: every channel a `mod-suite` JVM registered, plus
/// the `neoforge:frozen_registry*` trio this server always implements. A
/// default build registers no mod channels at all, so the trio is the table.
fn config_neo_local_table() -> Vec<megu_proto::neoforge_negotiation::LocalPayloadRegistration> {
    let mut local = live_mod_loader_payload_registrations();
    #[cfg(feature = "neoforge-events")]
    {
        for (channel, version) in crate::java_compat::s4_play_channels() {
            local.push(
                megu_proto::neoforge_negotiation::LocalPayloadRegistration::optional(
                    channel.as_str(),
                    version.as_str(),
                    megu_proto::neoforge_negotiation::ConnectionProtocol::Play,
                ),
            );
        }
    }
    local.extend(megu_proto::neoforge_negotiation::frozen_registry_sync_registrations());
    local.extend(megu_proto::neoforge_negotiation::neoforge_builtin_config_registrations());
    local
}

/// Build a loader handshake from an explicit local payload table. Returns
/// `None` when the table is empty (0 mods loaded -> plain vanilla sequence) or
/// fails validation.
fn config_neo_begin_with_table(
    table: Vec<megu_proto::neoforge_negotiation::LocalPayloadRegistration>,
) -> Option<ConfigNeoHandshake> {
    if table.is_empty() {
        return None;
    }
    match megu_proto::neoforge_negotiation::NeoForgeNegotiation::new(table) {
        Ok(negotiation) => Some(ConfigNeoHandshake {
            negotiation,
            state: ConfigNeoState::Querying,
            setup: megu_proto::neoforge_negotiation::ModdedNetworkPayload::default(),
        }),
        Err(error) => {
            eprintln!(
                "[spine] loader payload table rejected ({error}); configuration stays vanilla"
            );
            None
        }
    }
}

/// `Some` when mods are active and the local table validates; `None` means the
/// phase keeps the plain vanilla sequence with zero NeoForge prologue stall.
fn config_neo_begin() -> Option<ConfigNeoHandshake> {
    config_neo_begin_with_table(config_neo_local_table())
}

/// Write one configuration `custom_payload` (`0x01`): `VarInt(len) + channel`
/// then the raw payload, the body shape every `custom_payload` in this crate
/// uses. `write_frame` owns the length prefix and compression state, so this
/// rides the same synchronous writer the rest of the phase does.
fn send_config_custom_payload(
    s: &mut TcpStream,
    compression: Option<usize>,
    channel: &str,
    payload: &[u8],
) -> std::io::Result<()> {
    let mut frame = Vec::with_capacity(channel.len() + payload.len() + 12);
    write_varint(&mut frame, CONFIG_S2C_CUSTOM_PAYLOAD_ID);
    write_str(&mut frame, channel);
    frame.extend_from_slice(payload);
    write_frame(s, &frame, compression)
}

/// The `megu:*` channels this server speaks natively. Advertising them in the
/// Configuration phase is how a Megu client learns the server implements them
/// before it opens any GUI; a vanilla client parses none of these names and
/// simply ignores the frame, exactly as it ignores an unknown plugin channel.
const CONFIG_MEGU_REGISTER_CHANNELS: &[&str] = &[
    megu_proto::claims_wire::CHANNEL_MEGU_CLAIMS_V1,
    SEAMLESS_PORTAL_CHANNEL,
    LOD_V1_CHANNEL,
    megu_proto::chunk_hash_sync::CHUNK_HASH_SYNC_CHANNEL,
];

/// Announce [`CONFIG_MEGU_REGISTER_CHANNELS`] with a Configuration
/// `custom_payload` on `minecraft:register`. Vanilla's `ClientInformation` /
/// `MultiPlayerGameMode` treat a registration naming channels they do not know
/// as a no-op, so this frame costs a vanilla peer nothing and is the only way a
/// Megu client can tell a capable server from a plain one.
///
/// `megu:voice_v1` joins the list only when this server actually armed the
/// proximity voice relay (`MEGU_VOICE_PORT`): a default session therefore
/// advertises exactly the channels it did before voice existed, and a client
/// never learns a port the server is not listening on.
fn send_config_megu_channel_register(
    s: &mut TcpStream,
    compression: Option<usize>,
) -> std::io::Result<()> {
    let mut channels = CONFIG_MEGU_REGISTER_CHANNELS.to_vec();
    if voice_bridge_is_enabled() {
        channels.push(megu_proto::voice_relay::VOICE_CONFIG_CHANNEL);
    }
    let body = megu_proto::channel_router::encode_register_payload(&channels)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{error:?}")))?;
    send_config_custom_payload(s, compression, "minecraft:register", &body)
}

/// Split a `custom_payload` body into `(channel, payload)`. The channel length
/// is a protocol VarInt bounded by the frame the caller already size-checked,
/// so a forged length can only reject the frame.
fn decode_config_custom_payload(body: &[u8]) -> Option<(String, Vec<u8>)> {
    let mut rest = body;
    let len = read_protocol_i32(&mut rest).and_then(|n| usize::try_from(n).ok())?;
    if len > rest.len() {
        return None;
    }
    let (channel, payload) = rest.split_at(len);
    Some((
        std::str::from_utf8(channel).ok()?.to_owned(),
        payload.to_vec(),
    ))
}

/// The prologue's `custom_payload` frames, in order: the two channel
/// announcements and the `neoforge:register` query. Split from the writer so the
/// bodies are testable without a socket.
fn config_neo_prologue_frames() -> Result<Vec<(&'static str, Vec<u8>)>, &'static str> {
    use megu_proto::channel_router::encode_register_payload;
    use megu_proto::neoforge_negotiation::{
        ModdedNetworkQueryPayload, BUILTIN_PRE_NEGOTIATION_CHANNELS, NEOFORGE_REGISTER_CHANNEL,
    };

    let forgot =
        encode_register_payload(CONFIG_NEO_INITIAL_UNREGISTER).map_err(|_| "unregister body")?;
    let listening =
        encode_register_payload(BUILTIN_PRE_NEGOTIATION_CHANNELS).map_err(|_| "register body")?;
    let query = ModdedNetworkQueryPayload::default()
        .encode()
        .map_err(|_| "query body")?;
    Ok(vec![
        ("minecraft:unregister", forgot),
        ("minecraft:register", listening),
        (NEOFORGE_REGISTER_CHANNEL, query),
    ])
}

/// The prologue `run_config_exchange` sends before the vanilla stream: the two
/// channel announcements, the `neoforge:register` query and ping id 0.
fn send_config_neo_prologue(s: &mut TcpStream, compression: Option<usize>) -> std::io::Result<()> {
    let frames = config_neo_prologue_frames()
        .map_err(|what| std::io::Error::new(std::io::ErrorKind::InvalidData, what))?;
    for (channel, body) in frames {
        send_config_custom_payload(s, compression, channel, &body)?;
    }
    let mut ping = Vec::new();
    write_varint(&mut ping, CONFIG_S2C_PING_ID);
    ping.extend_from_slice(&CONFIG_NEO_PING_ID.to_be_bytes());
    write_frame(s, &ping, compression)
}

/// Wait for the prologue barrier (`ServerConfigurationPacketListenerImpl`'s
/// ping-0 gate): return as soon as the peer answers `neoforge:register`
/// (accepted -> `true`, rejected/disconnected -> `false`) or answers ping 0
/// without a query reply (vanilla peer -> `true`). Scripted peers that ignore
/// both fall through after `CONFIG_NEO_PROLOGUE_WAIT_MS` as plain vanilla.
fn config_neo_wait_prologue(
    s: &mut TcpStream,
    rx: &mut RxBuf,
    compression: Option<usize>,
    rate: &mut connection_limits::PacketRateLimit,
    link: &mut ConfigLink,
) -> bool {
    if link.neo.is_none() {
        return true;
    }
    s.set_read_timeout(Some(Duration::from_millis(50))).ok();
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_millis(CONFIG_NEO_PROLOGUE_WAIT_MS) {
        if link
            .neo
            .as_ref()
            .is_some_and(|neo| neo.state != ConfigNeoState::Querying)
        {
            return true;
        }
        if link.last_pong == Some(CONFIG_NEO_PING_ID) {
            return true;
        }
        match config_next_frame(s, rx, compression, rate, link) {
            ConfigPoll::Abort => return false,
            ConfigPoll::Frame(..) | ConfigPoll::Serviced => continue,
        }
    }
    true
}

/// `NetworkPayloadSetup.from(results)` keys one group per `ConnectionProtocol`
/// the server has a payload table for, so both phases are named even when no
/// channel survived negotiation. A peer reads the map the same way whether or
/// not the empty groups are present; keeping them matches the reference bytes.
fn config_neo_seed_setup_protocols(
    setup: &mut megu_proto::neoforge_negotiation::ModdedNetworkPayload,
) {
    use megu_proto::neoforge_negotiation::{ConnectionProtocol, ModdedNetworkSetupGroup};
    for protocol in [ConnectionProtocol::Configuration, ConnectionProtocol::Play] {
        if !setup.groups.iter().any(|group| group.protocol == protocol) {
            setup.groups.push(ModdedNetworkSetupGroup {
                protocol,
                channels: Vec::new(),
            });
        }
    }
}

/// Whether `channel` is an optional Fabric or common (`c:*`) configuration
/// channel that clients may send before or outside `neoforge:register`.
fn is_optional_loader_config_channel(channel: &str) -> bool {
    megu_proto::neoforge_negotiation::is_loader_protocol_channel(channel)
        || channel.starts_with("fabric:")
        || channel.starts_with("fabric-")
        || channel.starts_with("c:")
}

/// Answer one serverbound `custom_payload` (`0x02`) inside the configuration
/// phase. Returns `false` when the connection is over (the disconnect was
/// written here), `true` when the phase may continue.
fn config_neo_handle_payload(
    s: &mut TcpStream,
    compression: Option<usize>,
    link: &mut ConfigLink,
    channel: &str,
    payload: &[u8],
) -> bool {
    use megu_proto::neoforge_negotiation::{
        CommonRegisterPayload, CommonVersionPayload, ConnectionProtocol, ModdedNetworkQueryPayload,
        COMMON_REGISTER_CHANNEL, COMMON_VERSION_CHANNEL,
        NEOFORGE_FROZEN_REGISTRY_SYNC_COMPLETED_CHANNEL, NEOFORGE_NETWORK_CHANNEL,
        NEOFORGE_REGISTER_CHANNEL, NEOFORGE_SETUP_FAILED_CHANNEL,
    };

    let Some(neo) = link.neo.as_mut() else {
        // The prologue never went out (0 mods loaded or a local table that
        // failed validation), so no answer is owed and optional client
        // configuration payloads are ignored cleanly.
        return true;
    };
    match channel {
        COMMON_VERSION_CHANNEL => {
            match CommonVersionPayload::decode(payload) {
                Ok(remote) => {
                    if let Err(error) = neo.negotiation.accept_common_version(&remote) {
                        eprintln!(
                            "[spine] ignoring incompatible {COMMON_VERSION_CHANNEL} payload ({error})"
                        );
                    }
                }
                Err(error) => {
                    eprintln!(
                        "[spine] ignoring malformed {COMMON_VERSION_CHANNEL} payload ({error})"
                    );
                }
            }
            true
        }
        COMMON_REGISTER_CHANNEL => {
            if let Err(error) = CommonRegisterPayload::decode(payload) {
                eprintln!("[spine] ignoring malformed {COMMON_REGISTER_CHANNEL} payload ({error})");
            }
            true
        }
        NEOFORGE_REGISTER_CHANNEL => {
            if neo.state != ConfigNeoState::Querying {
                return true;
            }
            let Ok(query) = ModdedNetworkQueryPayload::decode(payload) else {
                send_config_disconnect(s, compression, "Invalid modded network query");
                return false;
            };
            let result = neo.negotiation.negotiate(&query);
            if !result.is_accepted() {
                // Upstream order: the reason payload, then the disconnect, so a
                // NeoForge client can render `ModMismatchDisconnectedScreen`.
                let failures = result.failures.clone().unwrap_or_default();
                if let Ok(body) = failures.encode() {
                    let _ = send_config_custom_payload(
                        s,
                        compression,
                        NEOFORGE_SETUP_FAILED_CHANNEL,
                        &body,
                    );
                }
                let rejected = result.failure_reasons();
                let names: Vec<&str> = rejected.iter().map(|(id, _)| id.as_str()).collect();
                eprintln!(
                    "[spine] loader negotiation rejected this client: it requires {} channel(s) this server does not provide ({})",
                    names.len(),
                    names.join(", ")
                );
                send_config_disconnect(
                    s,
                    compression,
                    "Incompatible client! This server does not provide the mod channels your client requires.",
                );
                return false;
            }
            let mut setup = result.setup.clone();
            config_neo_seed_setup_protocols(&mut setup);
            let Ok(body) = setup.encode() else {
                send_config_disconnect(s, compression, "Invalid modded network setup");
                return false;
            };
            if send_config_custom_payload(s, compression, NEOFORGE_NETWORK_CHANNEL, &body).is_err()
            {
                return false;
            }
            // `initializeNeoForgeConnection` follows the setup with the initial
            // listening channels plus every negotiated configuration channel.
            let mut listening: Vec<String> =
                megu_proto::neoforge_negotiation::BUILTIN_PRE_NEGOTIATION_CHANNELS
                    .iter()
                    .map(|channel| (*channel).to_owned())
                    .collect();
            listening.extend(
                setup
                    .groups
                    .iter()
                    .filter(|group| group.protocol == ConnectionProtocol::Configuration)
                    .flat_map(|group| group.channels.iter().map(|entry| entry.id.clone())),
            );
            let Ok(body) = megu_proto::channel_router::encode_register_payload(&listening) else {
                send_config_disconnect(s, compression, "Invalid modded network setup");
                return false;
            };
            if send_config_custom_payload(s, compression, "minecraft:register", &body).is_err() {
                return false;
            }
            neo.setup = setup;
            neo.state = ConfigNeoState::Accepted;
            true
        }
        NEOFORGE_FROZEN_REGISTRY_SYNC_COMPLETED_CHANNEL => {
            if neo.state == ConfigNeoState::Accepted {
                neo.state = ConfigNeoState::Synced;
            }
            true
        }
        _ => {
            // Vanilla traffic (`minecraft:brand`, `minecraft:register`,
            // `minecraft:unregister`), negotiated configuration channels, and
            // known NeoForge/Fabric common loader channels are accepted
            // silently. Any other optional non-`minecraft:` configuration
            // channel is logged and ignored instead of disconnecting the peer.
            if channel.starts_with("minecraft:")
                || neo
                    .setup
                    .channel_version(ConnectionProtocol::Configuration, channel)
                    .is_some()
                || is_optional_loader_config_channel(channel)
            {
                return true;
            }
            eprintln!(
                "[spine] ignoring unnegotiated configuration payload on channel {channel}"
            );
            true
        }
    }
}

/// Collect any additional custom/modded frozen registries registered by an
/// active mod runtime (excluding `minecraft:item`, which is always seeded from
/// the protocol-767 item table, and `minecraft:block`, whose server table
/// carries blockstate ids rather than block entry ids).
fn config_neo_extra_frozen_registries(
) -> Vec<(String, megu_proto::neoforge_negotiation::RegistrySnapshot)> {
    #[cfg(all(feature = "mod-suite", feature = "neoforge-events"))]
    {
        let Some(runtime) = java_compat::NEOFORGE.get() else {
            return Vec::new();
        };
        let Ok(census) = live_mod_registration_census_from_wire(runtime.registration_census())
        else {
            return Vec::new();
        };
        let mut extra = Vec::new();
        for &registry in &census.order {
            if registry == "minecraft:item" || registry == "minecraft:block" {
                continue;
            }
            let entries = census.entries_for(registry);
            if entries.is_empty() {
                continue;
            }
            let mut ids = std::collections::BTreeMap::new();
            for (index, name) in entries.iter().enumerate() {
                let Ok(id) = i32::try_from(index) else {
                    break;
                };
                ids.insert(id, name.clone());
            }
            extra.push((
                registry.to_owned(),
                megu_proto::neoforge_negotiation::RegistrySnapshot {
                    ids,
                    aliases: std::collections::BTreeMap::new(),
                },
            ));
        }
        extra
    }
    #[cfg(not(all(feature = "mod-suite", feature = "neoforge-events")))]
    {
        Vec::new()
    }
}

/// Build the `SyncRegistries` task bodies in upstream order from
/// `minecraft:item` plus any additional custom/modded registries: one
/// `neoforge:frozen_registry_sync_start` naming the exact registries that
/// follow, one `neoforge:frozen_registry` per registry, then the unit
/// completion marker.
fn encode_frozen_registry_entry(registry: &str, snapshot: &megu_proto::neoforge_negotiation::RegistrySnapshot) -> Option<Vec<u8>> {
    megu_proto::neoforge_negotiation::FrozenRegistryPayload { registry: registry.to_owned(), snapshot: snapshot.clone() }.encode().ok()
}
fn config_neo_frozen_sync_frames_from(
    extra_registries: &[(String, megu_proto::neoforge_negotiation::RegistrySnapshot)],
) -> Vec<(&'static str, Vec<u8>)> {
    use megu_proto::neoforge_negotiation::{
        vanilla_item_registry_snapshot, FrozenRegistryPayload, FrozenRegistrySyncStartPayload,
        NEOFORGE_FROZEN_REGISTRY_CHANNEL, NEOFORGE_FROZEN_REGISTRY_SYNC_COMPLETED_CHANNEL,
        NEOFORGE_FROZEN_REGISTRY_SYNC_START_CHANNEL,
    };
    let mut encoded: Vec<(String, Vec<u8>)> = Vec::with_capacity(1 + extra_registries.len());
    let mut seen: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    let item_registry = "minecraft:item";
    let item_snapshot = FrozenRegistryPayload { registry: item_registry.to_owned(), snapshot: vanilla_item_registry_snapshot() };
    if let Ok(body) = item_snapshot.encode() {
        seen.insert(item_registry);
        encoded.push((item_registry.to_owned(), body));
    }
    for (registry, snapshot) in extra_registries {
        if !seen.insert(registry.as_str()) { continue; }
        if let Some(body) = encode_frozen_registry_entry(registry, snapshot) {
            encoded.push((registry.to_owned(), body));
        } else {
            seen.remove(registry.as_str());
        }
    }

    let start = FrozenRegistrySyncStartPayload {
        registries: encoded.iter().map(|(name, _)| name.clone()).collect(),
    };
    let mut frames = Vec::with_capacity(encoded.len() + 2);
    if let Ok(body) = start.encode() {
        frames.push((NEOFORGE_FROZEN_REGISTRY_SYNC_START_CHANNEL, body));
        for (_, body) in encoded {
            frames.push((NEOFORGE_FROZEN_REGISTRY_CHANNEL, body));
        }
    }
    // `FrozenRegistrySyncCompletedPayload` is `StreamCodec.unit`: an empty body.
    frames.push((NEOFORGE_FROZEN_REGISTRY_SYNC_COMPLETED_CHANNEL, Vec::new()));
    frames
}

/// The `SyncRegistries` task bodies, in upstream order: the sync start naming
/// exactly the registries that follow, one `neoforge:frozen_registry` per
/// registry, then the completion marker.
///
/// Always publishes `minecraft:item` (the protocol-767 item table this server
/// already encodes item stacks with) and appends any additional registered
/// custom/modded registries if present. `minecraft:block` is deliberately
/// absent: this server owns blockstate ids, not block ids, and
/// `RegistrySnapshot` carries registry entry ids (see `FrozenRegistryPayload`'s
/// codec note).
fn config_neo_frozen_sync_frames() -> Vec<(&'static str, Vec<u8>)> {
    let extra = config_neo_extra_frozen_registries();
    config_neo_frozen_sync_frames_from(&extra)
}

/// `NetworkRegistry.hasChannel` over a negotiated setup: `true` when every
/// `neoforge:frozen_registry*` payload was matched for the configuration phase.
fn config_neo_setup_speaks_frozen_sync(
    setup: &megu_proto::neoforge_negotiation::ModdedNetworkPayload,
) -> bool {
    use megu_proto::neoforge_negotiation::{
        ConnectionProtocol, NEOFORGE_FROZEN_REGISTRY_CHANNEL,
        NEOFORGE_FROZEN_REGISTRY_SYNC_COMPLETED_CHANNEL,
        NEOFORGE_FROZEN_REGISTRY_SYNC_START_CHANNEL,
    };

    let Some(group) = setup
        .groups
        .iter()
        .find(|group| group.protocol == ConnectionProtocol::Configuration)
    else {
        return false;
    };
    [
        NEOFORGE_FROZEN_REGISTRY_SYNC_START_CHANNEL,
        NEOFORGE_FROZEN_REGISTRY_CHANNEL,
        NEOFORGE_FROZEN_REGISTRY_SYNC_COMPLETED_CHANNEL,
    ]
    .iter()
    .all(|channel| group.channels.iter().any(|entry| entry.id == *channel))
}

/// Run the early frozen-registry task for a negotiated NeoForge peer: send the
/// three payloads, then wait for the peer's own completion answer.
///
/// A peer that does not answer loses only the registry remap, so the wait is
/// bounded and its expiry is logged rather than fatal; a peer that disconnects
/// mid-task ends the phase as any other disconnect does.
///
/// The task runs where upstream's early task runs — before the known-packs
/// offer — so a loader peer cannot have answered `select_known_packs` yet and
/// this loop never consumes a frame the exchange is still waiting for.
fn config_neo_run_frozen_sync(
    s: &mut TcpStream,
    rx: &mut RxBuf,
    compression: Option<usize>,
    rate: &mut connection_limits::PacketRateLimit,
    link: &mut ConfigLink,
) -> bool {
    let Some(neo) = link.neo.as_ref() else {
        return true;
    };
    if neo.state != ConfigNeoState::Accepted {
        return true;
    }
    if !config_neo_setup_speaks_frozen_sync(&neo.setup) {
        // `ConfigurationInitialization.configureEarlyTasks` runs the task only
        // when the negotiated table carries all three channels. A peer that
        // never advertised them would refuse the payloads as an unaccepted
        // channel, so the remap is skipped rather than forced.
        eprintln!(
            "[spine] loader peer did not negotiate the frozen registry channels; skipping the registry remap"
        );
        return true;
    }
    for (channel, body) in config_neo_frozen_sync_frames() {
        if send_config_custom_payload(s, compression, channel, &body).is_err() {
            return false;
        }
    }
    // The exchange sets this cadence only after the prefix is written, and this
    // task runs inside it, so the wait loop needs its own.
    s.set_read_timeout(Some(Duration::from_millis(250))).ok();
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_millis(CONFIG_NEO_FROZEN_SYNC_WAIT_MS) {
        if link
            .neo
            .as_ref()
            .is_some_and(|neo| neo.state == ConfigNeoState::Synced)
        {
            return true;
        }
        match config_next_frame(s, rx, compression, rate, link) {
            ConfigPoll::Abort => return false,
            ConfigPoll::Frame(..) | ConfigPoll::Serviced => continue,
        }
    }
    eprintln!(
        "[spine] configured loader peer did not confirm the frozen registry sync; continuing without the remap"
    );
    true
}

/// Removes this player's live magic state when the play session ends, whether
/// the loop broke cleanly or unwound through a panic.
///
/// It rides the session struct, so it is bound at registration and released
/// with the rest of the teardown — the guard's logout save and this removal
/// therefore cannot straddle a reconnect, whatever order the fields drop in.
struct MagicPlayerLease([u8; 16]);

impl MagicPlayerLease {
    fn new(uuid: [u8; 16]) -> Self {
        Self(uuid)
    }
}

impl std::ops::Drop for MagicPlayerLease {
    fn drop(&mut self) {
        live_mod_magic_forget_player(self.0);
    }
}

/// Removes this player from the proximity voice relay when the play session
/// ends, whether the loop broke cleanly or unwound through a panic. It rides the
/// session struct like [`MagicPlayerLease`], so a reconnect under the same UUID
/// can never inherit the previous session's voice registration.
struct VoicePlayerLease([u8; 16]);

impl VoicePlayerLease {
    fn new(uuid: [u8; 16]) -> Self {
        Self(uuid)
    }
}

impl std::ops::Drop for VoicePlayerLease {
    fn drop(&mut self) {
        voice_bridge_on_player_leave(self.0);
    }
}

/// Encode a Vanilla Legacy Server List Ping (`0xFF`) kick/status packet:
/// - `modern == false` (Beta 1.8–1.3): `<motd>§<online>§<max>`
/// - `modern == true` (1.4–1.6): `§1\0127\01.21.1\0<motd>\0<online>\0<max>`
///
/// Payload is `0xFF`, 2-byte big-endian UTF-16 code-unit count, then UTF-16BE.
fn encode_legacy_server_list_ping_reply(
    motd: &str,
    online: usize,
    max: usize,
    modern: bool,
) -> Vec<u8> {
    let clean_motd = motd.replace(['\0', '\r', '\n'], " ");
    let text = if modern {
        format!("\u{00a7}1\0127\01.21.1\0{clean_motd}\0{online}\0{max}")
    } else {
        format!("{clean_motd}\u{00a7}{online}\u{00a7}{max}")
    };
    let units: Vec<u16> = text.encode_utf16().collect();
    let len = u16::try_from(units.len()).unwrap_or(u16::MAX);
    let mut out = Vec::with_capacity(3 + usize::from(len) * 2);
    out.push(0xff);
    out.extend_from_slice(&len.to_be_bytes());
    for unit in units.into_iter().take(usize::from(len)) {
        out.extend_from_slice(&unit.to_be_bytes());
    }
    out
}

/// Answer a raw `0xFE` Legacy Server List Ping and close the socket cleanly.
fn handle_handshake_legacy_ping(s: &mut TcpStream, payload: &[u8]) {
    let online = clients().lock().unwrap_or_else(|e| e.into_inner()).len();
    let max = live_max_players();
    let motd = std::env::var("MEGU_MOTD").unwrap_or_else(|_| "megu".to_owned());
    let modern = payload.first().copied() == Some(0x01);
    let reply = encode_legacy_server_list_ping_reply(&motd, online, max, modern);
    let _ = s.write_all(&reply);
    let _ = s.flush();
    let _ = s.shutdown(std::net::Shutdown::Both);
}

/// Read the initial Handshake frame, servicing `0xfe` Legacy Server List Ping
/// before modern VarInt-framed `0x00` intention handshakes.
fn read_handshake_frame(
    s: &mut TcpStream,
    deadline: Instant,
    rate: &mut connection_limits::PacketRateLimit,
) -> Option<(i64, Vec<u8>)> {
    let (id, hs) = read_preplay_frame_with_legacy(s, deadline, None, rate, true)?;
    if id == 0xfe {
        handle_handshake_legacy_ping(s, &hs);
        return None;
    }
    Some((id, hs))
}

/// Opt-in Login-phase cookie exchange (`0x05 cookie_request` S2C ->
/// `0x04 cookie_response` C2S), driven by `;`-delimited keys in
/// `MEGU_LOGIN_COOKIE_REQUEST`. Zero extra traffic when unset.
fn exchange_login_cookies(
    s: &mut TcpStream,
    deadline: Instant,
    compression: Option<usize>,
    rate: &mut connection_limits::PacketRateLimit,
    out: &mut HashMap<String, Option<Vec<u8>>>,
) -> bool {
    let Ok(keys) = std::env::var("MEGU_LOGIN_COOKIE_REQUEST") else {
        return true;
    };
    for raw_key in keys.split(';') {
        let key = raw_key.trim();
        if key.is_empty() {
            continue;
        }
        let mut req = Vec::new();
        write_str(&mut req, key);
        if send_packet(s, 0x05, req).is_err() {
            return false;
        }
        let (cid, cbody) = match read_preplay_frame(s, deadline, compression, rate) {
            Some(frame) => frame,
            None => return false,
        };
        if cid == 0x04 {
            if let Some((resp_key, payload)) = decode_cookie_response(&cbody) {
                if out.contains_key(&resp_key) || out.len() < COOKIE_MAX_PER_PLAYER {
                    out.insert(resp_key, payload);
                }
            }
        } else {
            return false;
        }
    }
    true
}

/// Parse an opt-in `host:port` transfer target for Configuration `0x0b transfer`.
fn parse_config_transfer_target(raw: &str) -> Option<(&str, u16)> {
    let trimmed = raw.trim();
    let (host, port_str) = trimmed.rsplit_once(':')?;
    let host = host.trim();
    if host.is_empty() || host.len() > 255 {
        return None;
    }
    let port: u16 = port_str.trim().parse().ok()?;
    (port > 0).then_some((host, port))
}

/// Opt-in Configuration-phase `0x0b transfer` (`MEGU_CONFIG_TRANSFER=host:port`).
/// Returns `true` when the client was transferred and the session should close.
fn maybe_send_config_transfer(s: &mut TcpStream, compression: Option<usize>) -> bool {
    let Ok(raw) = std::env::var("MEGU_CONFIG_TRANSFER") else {
        return false;
    };
    let Some((host, port)) = parse_config_transfer_target(&raw) else {
        return false;
    };
    let _ = compression;
    let mut body = Vec::new();
    write_str(&mut body, host);
    write_varint(&mut body, i64::from(port));
    let _ = send_packet(s, 0x0b, body);
    let _ = s.flush();
    let _ = s.shutdown(std::net::Shutdown::Both);
    true
}

fn negotiate_preplay_session(mut s: TcpStream) -> Option<PreplaySession> {
    s.set_nodelay(true).ok();
    let mut peer = s
        .peer_addr()
        .map_or_else(|_| "unknown".to_string(), |a| a.ip().to_string());
    // Applied before handshake/login: idle unauthenticated sockets must expire.
    s.set_read_timeout(Some(Duration::from_secs(10))).ok();
    s.set_write_timeout(Some(Duration::from_secs(10))).ok();
    // One wall-clock budget for handshake, login and configuration together.
    let login_deadline = Instant::now() + connection_limits::login_timeout();
    // This budget spans handshake, login and configuration, rather than
    // starting only after the client reaches play state.
    let mut preplay_rate = connection_limits::PacketRateLimit::new(Instant::now());
    let (id, hs) = read_handshake_frame(&mut s, login_deadline, &mut preplay_rate)?;
    if id != 0 {
        return None;
    }
    let (protocol, next) = handshake_parts(&hs)?;
    if protocol != 767 {
        let reason = if protocol < 767 {
            "Outdated client! Please use 1.21.1."
        } else {
            "Outdated server! Please use 1.21.1."
        };
        if next == 1 {
            status_version_mismatch(&mut s, reason, login_deadline);
        } else {
            login_disconnect(&mut s, reason);
        }
        return None;
    }
    if next == 1 {
        if let Some((0, _)) = read_preplay_frame(&mut s, login_deadline, None, &mut preplay_rate) {
            let online_players: Vec<(String, [u8; 16])> = clients()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .map(|c| status_sample_entry(c))
                .collect();
            let max = live_max_players();
            let motd = std::env::var("MEGU_MOTD").unwrap_or_else(|_| "megu".to_owned());
            let json = build_status_json_rich(&motd, max, &online_players, status_favicon());
            let mut pl = Vec::new();
            write_str(&mut pl, &json);
            let _ = send_packet(&mut s, 0, pl);
        }
        if let Some((1, ping)) = read_preplay_frame(&mut s, login_deadline, None, &mut preplay_rate)
        {
            if ping.len() == 8 {
                let _ = send_packet(&mut s, 1, ping);
            }
        }
        return None;
    }
    if next != 2 {
        return None;
    }
    // ---- login ----
    let (lid, lbody) = read_preplay_frame(&mut s, login_deadline, None, &mut preplay_rate)?;
    if lid != 0 {
        return None;
    }
    let (mut name, mut uuid) = login_identity(&lbody)?;
    // W4: identity-bearing login exchanges run before admission, so the ban and
    // whitelist checks judge the *verified* identity — the Velocity-forwarded
    // triple or the Mojang session profile — not whatever the socket claims.
    let mut login_skin = None;
    // `true` once an identity-bearing exchange verified this connection: every
    // privilege decision below may then trust the UUID, not just the claimed name.
    let mut authenticated = false;
    if velocity_forwarding_enabled() {
        match velocity_login(&mut s, login_deadline, &mut preplay_rate) {
            Ok(fwd) => {
                eprintln!(
                    "[spine] {peer} forwarded {} as {}",
                    fwd.forwarded_ip, fwd.username
                );
                peer = fwd.forwarded_ip;
                uuid = fwd.uuid;
                name = fwd.username;
                login_skin = forwarded_skin(&fwd.properties);
                authenticated = true;
            }
            Err(why) => {
                eprintln!("[security] velocity forwarding refused for {name} from {peer}: {why}");
                login_disconnect_text(
                    &mut s,
                    "This server requires connections through the proxy.",
                );
                return None;
            }
        }
    } else if online_mode_enabled() {
        match online_login(&mut s, &name, &peer, login_deadline, &mut preplay_rate) {
            Ok(profile) => {
                uuid = profile.uuid;
                name = profile.name;
                login_skin = forwarded_skin(&profile.properties);
                authenticated = true;
            }
            Err(why) => {
                eprintln!("[security] online-mode login refused for {name} from {peer}: {why}");
                login_disconnect(&mut s, "Failed to verify username!");
                return None;
            }
        }
    }
    // `LoginCompression` only guards the wire entry when a threshold was
    // negotiated; a cipher armed above must not outlive this connection, or a
    // later connection reusing the fd would read a dead keystream.
    let cipher_guard = conn_cipher(&s).map(|_| SocketCipherGuard(socket_key(&s)));
    if let Some(list) = connection_limits::allowlist() {
        if !list.permits(&name, &uuid) {
            eprintln!("[security] login refused for {name} from {peer}: not on the allowlist");
            login_disconnect(&mut s, "You are not white-listed on this server!");
            return None;
        }
    }
    // Vanilla `PlayerList.canPlayerLogin`: IP ban, player ban, whitelist, then
    // the player cap — evaluated before Login Success so the refusal arrives
    // as a Login-state Disconnect like Vanilla's.
    {
        let online = clients().lock().unwrap_or_else(|e| e.into_inner()).len();
        let mut live = live_admission().lock().unwrap_or_else(|e| e.into_inner());
        let live = live.get_or_insert_with(|| LiveAdmission::load(std::path::Path::new(".")));
        // A `/ban`, `/pardon`, `/whitelist` or `/op` issued since the last
        // login — or a file an operator edited by hand — lands on the next
        // admission check, not after a restart.
        live.refresh();
        if let Err(reason) = check_login_admission_verified(
            &name,
            &uuid_text(&uuid),
            &peer,
            online,
            live.max_players,
            &live.ops,
            &live.bans,
            &live.whitelist,
            authenticated,
        ) {
            eprintln!("[security] login refused for {name} from {peer}: {reason}");
            login_disconnect_text(&mut s, &reason);
            return None;
        }
    }
    // Held until this function returns, i.e. through the player's save on
    // logout: a second session under the same identity cannot start from stale
    // saved state or write over this one.
    // Vanilla `PlayerList.disconnectAllPlayersWithProfile`: a second login for
    // a live identity kicks the old session with the translatable
    // `multiplayer.disconnect.duplicate_login` reason and lets the new one in.
    // The kicked session's teardown drops its `LoginGuard` after saving, so
    // the reservation is retried until the old logout completes.
    let mut login = LOGINS.reserve(&name, uuid);
    if login.is_err() {
        kick_duplicate_login_sessions(&uuid);
        for _ in 0..300 {
            login = LOGINS.reserve(&name, uuid);
            if login.is_ok() {
                break;
            }
            std::thread::park_timeout(Duration::from_millis(10));
        }
    }
    let login = match login {
        Ok(g) => g,
        Err(why) => {
            eprintln!("[security] duplicate login refused for {name} from {peer}: {why:?}");
            login_disconnect(
                &mut s,
                "A player with that name or UUID is already logged in.",
            );
            return None;
        }
    };
    // Vanilla 1.21.1 compresses at 256 bytes by default; an explicit `-1`/`0`
    // in the env keeps framing uncompressed. In-process live-TCP fixtures
    // drive `handle` with a raw uncompressed client, so the test build keeps
    // the old disabled default unless the env names a threshold.
    let threshold = connection_limits::compression_threshold_env(|name| std::env::var(name).ok());
    let threshold = if cfg!(test) && std::env::var_os("MEGU_COMPRESSION_THRESHOLD").is_none() {
        -1
    } else {
        threshold
    };
    let Ok(compression_registration) = negotiate_compression(&mut s, threshold) else {
        return None;
    };
    let compression = usize::try_from(threshold).ok();
    let mut login_cookies = HashMap::new();
    if !exchange_login_cookies(
        &mut s,
        login_deadline,
        compression,
        &mut preplay_rate,
        &mut login_cookies,
    ) {
        return None;
    }
    let mut ls = Vec::new();
    ls.extend_from_slice(&uuid);
    write_str(&mut ls, &name);
    write_varint(&mut ls, 0);
    ls.push(0);
    // Login success (`0x02`) ends the login phase; the client answers
    // `login_acknowledged` (`0x03`) and the configuration phase begins.
    if send_packet(&mut s, 2, ls).is_err() {
        return None;
    }
    match read_preplay_frame(&mut s, login_deadline, compression, &mut preplay_rate) {
        Some((3, _)) => {}
        _ => return None,
    }
    // ---- config ----
    let mut client_view: i32 = 8;
    let cfg = load_config_packets();
    if maybe_send_config_transfer(&mut s, compression) {
        return None;
    }
    // The phase runs on the shared exchange: the captured stream replays up
    // to `select_known_packs`, the `0x07`/`0x03` answers are awaited while the
    // `ConfigLink` keep-alive cadence, pong/cookie/pack-response servicing
    // and rate limiting run inline — vanilla's configuration listener, not a
    // bare replay. `rx` buffers partial frames across the poll timeouts.
    let mut rx = RxBuf::new(compression);
    let mut link = ConfigLink::new(client_view);
    link.cookies.extend(login_cookies);
    // The loader prologue and its answers are `run_config_exchange`'s: it owns
    // the phase's order, including where the frozen-registry task runs.
    if !run_config_exchange(
        &mut s,
        &mut rx,
        &cfg,
        compression,
        &mut preplay_rate,
        &mut link,
        false,
    ) {
        return None;
    }
    client_view = link.client_view;
    Some(PreplaySession {
        s,
        peer,
        name,
        uuid,
        login_skin,
        authenticated,
        login,
        compression,
        rx,
        link,
        client_view,
        cipher_guard,
        compression_registration,
    })
}

fn enter_play_session(preplay: PreplaySession, live_eid: Arc<AtomicI32>) -> Option<PlaySession> {
    let PreplaySession {
        mut s,
        peer,
        name,
        uuid,
        login_skin,
        authenticated,
        login,
        compression,
        rx,
        mut link,
        client_view,
        cipher_guard,
        compression_registration,
    } = preplay;
    // ---- play ----
    // P2-3-S4: read the saved dimension BEFORE 0x2b so Join Game and the first chunk
    // window both name the world the player actually logged out in. The 0x2b payload and
    // the camera position must agree or the client asks for chunks from the wrong generator.
    let player_uuid: [u8; 16] = uuid.as_slice().try_into().unwrap();
    let saved_player = saved_players()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&player_uuid)
        .cloned();
    let (saved_dim, sx, sy, sz, syaw, spitch) = saved_player
        .as_ref()
        .map(|save| save.position)
        .or_else(|| {
            pos_store()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&name)
                .copied()
        })
        .unwrap_or_else(|| {
            let w = *WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner());
            let (x, y, z, yaw) = resolve_safe_world_spawn_pos(DimId::Overworld, w);
            (DimId::Overworld, x, y, z, yaw, 0.0)
        });
    let player_eid = NEXT_EID.fetch_add(1, Ordering::SeqCst);
    let initial_gm = if vanilla_properties().force_gamemode {
        default_game_mode()
    } else {
        saved_player
            .as_ref()
            .map_or_else(default_game_mode, |save| save.gamemode)
    };
    let initial_held = saved_player
        .as_ref()
        .map_or(0, |save| save.held.clamp(0, 8));
    if send_packet(&mut s, 0x2b, join_game(saved_dim, initial_gm, player_eid)).is_err() {
        return None;
    }
    // `PlayerList.placeNewPlayer` order (vanilla owner `aur.a(vt,aqv,arj)`):
    // after Join Game come change_difficulty, player_abilities, the held
    // slot, update_recipes, the op-level entity event + commands tree, and
    // the recipe-book init — the whole burst precedes the first level chunk.
    let _ = send_packet(
        &mut s,
        0x0b,
        vec![
            DIFFICULTY.load(Ordering::Relaxed),
            DIFFICULTY_LOCKED.load(Ordering::Relaxed),
        ],
    );
    let _ = send_packet(&mut s, 0x38, player_abilities_payload(initial_gm, false));
    let _ = send_packet(&mut s, 0x53, vec![initial_held as u8]);
    let _ = send_packet(&mut s, 0x77, update_recipes_body());
    let permission_level = verified_permission_level(&uuid_text(&uuid), &name, authenticated);
    // `PlayerList.sendPlayerPermissionLevel`: entity event 24+level on the
    // joining entity, then the permission-filtered Brigadier tree.
    let _ = send_packet(&mut s, 0x1f, permission_event(player_eid, permission_level));
    if send_commands_tree(&mut s, permission_level).is_err() {
        return None;
    }
    {
        // `ServerRecipeBook.sendInitialRecipeBook` (INIT) follows the commands
        // tree; the tab-list header/footer pair stays opt-in.
        let book = player_recipe_book(player_uuid);
        let init = UpdateRecipesBook {
            action: RecipeBookAction::Init,
            settings: book.settings,
            recipes: book.unlocked.iter().cloned().collect(),
            to_highlight: book.to_highlight(),
        };
        let _ = send_packet(&mut s, 0x41, encode_update_recipes_book(&init));
        if let Ok(header) = std::env::var("MEGU_TABLIST_HEADER") {
            let footer = std::env::var("MEGU_TABLIST_FOOTER").unwrap_or_default();
            let _ = send_packet(&mut s, 0x6d, encode_tab_list(&header, &footer));
        }
    }
    {
        let board = scoreboard().lock().unwrap_or_else(|e| e.into_inner());
        for (pkt_id, pkt_body) in encode_join_scoreboard_and_teams_packets(&player_uuid, &board) {
            let _ = send_packet(&mut s, pkt_id, pkt_body);
        }
    }
    let mut teleport = connection_limits::TeleportSync::default();
    let initial_id = teleport.begin();
    send_prepared_teleport(
        &mut s,
        &mut teleport,
        (sx, sy, sz, syaw, spitch),
        initial_id,
    );
    // vanilla `ClientboundServerDataPacket` (MOTD + optional server icon)
    // follows the position sync.
    {
        let motd = std::env::var("MEGU_MOTD").unwrap_or_else(|_| "megu".to_owned());
        let icon = if status_favicon().is_some() {
            std::fs::read("server-icon.png").ok()
        } else {
            None
        };
        let _ = send_packet(
            &mut s,
            0x4b,
            encode_play_server_data(&motd, icon.as_deref()).1,
        );
    }
    // `aea.a(List.of(player))` broadcast to everyone (including the joiner)
    // and `aea.a(this.l)` to the joiner — matching Vanilla `PlayerList.placeNewPlayer`'s
    // two `0x3e` player_info_update packets before level info and the first chunk.
    let others: Vec<Arc<Client>> = client_snapshot();
    {
        let skin = login_skin.clone();
        let self_entry =
            player_info_update_body(&[(&player_uuid, name.as_str(), &skin, initial_gm, true, 0)]);
        for c in &others {
            if let Ok(mut w) = c.sock.lock() {
                let _ = send_packet(&mut w, 0x3e, self_entry.clone());
            }
        }
        let _ = send_packet(&mut s, 0x3e, self_entry.clone());
        if !others.is_empty() {
            let _ = send_packet(&mut s, 0x3e, player_info_update_for_clients(&others));
        } else {
            let _ = send_packet(&mut s, 0x3e, self_entry);
        }
    }
    // Level info (`PlayerList.a(player, level)` / `aur.java:546`): the
    // initialize-border packet leads, then set_time, spawn position and the
    // weather game events — in that order.
    {
        let border = world_border().lock().unwrap_or_else(|e| e.into_inner());
        let now = border_now_ms();
        let mut snapshot = *border;
        snapshot.finish_lerp(now);
        let (id, body) = snapshot.initialize_packet(now);
        let _ = send_packet(&mut s, id, body);
    }
    let mut tm = Vec::new();
    tm.extend_from_slice(&0i64.to_be_bytes());
    let day_time = if gamerule_live_value("doDaylightCycle") != 0 {
        6000i64
    } else {
        -6000i64
    };
    tm.extend_from_slice(&day_time.to_be_bytes());
    let _ = send_packet(&mut s, 0x64, tm);
    let spawn = *WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner());
    let _ = send_packet(&mut s, 0x56, spawn_position_packet(spawn));
    let mut gs = vec![13u8];
    gs.extend_from_slice(&0f32.to_be_bytes());
    let _ = send_packet(&mut s, 0x22, gs);
    if RAINING.load(Ordering::Relaxed) > 0 {
        let mut rp = vec![1u8];
        rp.extend_from_slice(&0f32.to_be_bytes());
        let _ = send_packet(&mut s, 0x22, rp);
        let mut rl = vec![7u8];
        rl.extend_from_slice(&1f32.to_be_bytes());
        let _ = send_packet(&mut s, 0x22, rl);
        if THUNDERING.load(Ordering::Relaxed) > 0 {
            let mut tp = vec![8u8];
            tp.extend_from_slice(&1f32.to_be_bytes());
            let _ = send_packet(&mut s, 0x22, tp);
        }
    }
    // Vanilla `PlayerList.placeNewPlayer` already carries `enableRespawnScreen`
    // (`!doImmediateRespawn`) and `doLimitedCrafting` inside `0x2b` Join Game;
    // game events 11 and 12 are only broadcast on subsequent `/gamerule` changes.
    {
        let ctl = tick_controller().lock().unwrap_or_else(|e| e.into_inner());
        let _ = send_packet(
            &mut s,
            0x71,
            ticking_state_packet(ctl.tick_rate, ctl.frozen),
        );
        let _ = send_packet(
            &mut s,
            0x72,
            ticking_step_packet(ctl.step_remaining + ctl.sprint_remaining),
        );
    }
    let mut vp = Vec::new();
    write_varint(&mut vp, i64::from((sx.floor() as i32).div_euclid(16)));
    write_varint(&mut vp, i64::from((sz.floor() as i32).div_euclid(16)));
    let _ = send_packet(&mut s, 0x54, vp);
    // restore saved inventory for this name — shared by the container packet
    // below and the `Client` registered after the chunk stream.
    let saved_inv = saved_player
        .as_ref()
        .map(|save| save.inventory.clone())
        .or_else(|| {
            inv_store()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&name)
                .cloned()
        });
    // `inventoryMenu.sendAllDataToRemote`: window-0 SetContainerContent whose
    // stateId consumes the first increment (first slot echo carries state 2).
    let join_inv = saved_inv.clone().unwrap_or_default();
    let join_inv_state = AtomicI32::new(0);
    let join_state_id = (join_inv_state.fetch_add(1, Ordering::Relaxed) + 1) & 0x7fff;
    let _ = send_packet(
        &mut s,
        0x13,
        container_content_body_zero(&join_inv, &Stack::default(), join_state_id),
    );
    // The joining player's own entity metadata (`set_entity_data` for self):
    // Vanilla `SynchedEntityData.getNonDefaultValues()` emits non-default
    // entries on initial join — health (index 9) and the client's skin-parts
    // bitmask (index 17, `DATA_PLAYER_MODE_CUSTOMISATION`), plus main hand
    // (index 18) only when non-default (left hand != 1).
    let join_health = saved_player
        .as_ref()
        .map_or_else(|| max_hp_of(&name), |save| save.health);
    let join_client_info = link
        .client_information
        .clone()
        .unwrap_or_else(ClientInformation::unannounced);
    let mut join_meta = vec![MetaEntry::new(
        META_INDEX_HEALTH,
        MetaValue::Float(join_health),
    )];
    if join_client_info.model_customisation != 0 {
        join_meta.push(MetaEntry::new(
            META_INDEX_MODEL_CUSTOMISATION,
            MetaValue::Byte(join_client_info.model_customisation),
        ));
    }
    let join_main_hand = join_client_info.main_hand.wire_id();
    if join_main_hand != 1 {
        join_meta.push(MetaEntry::new(
            META_INDEX_MAIN_HAND,
            MetaValue::Byte(join_main_hand),
        ));
    }
    let _ = send_packet(
        &mut s,
        0x58,
        encode_set_entity_data_checked(player_eid, &join_meta),
    );
    // Vanilla `minecraft:tick` advancement rewards (e.g. `minecraft:crafting_table`
    // from `minecraft:recipes/decorations/crafting_table`) unlock right before
    // `PlayerAdvancements` flushes its first `0x74` packet, sending `0x41` ADD.
    {
        let tick_recipes: Vec<&str> = vanilla_tick_advancements()
            .iter()
            .flat_map(|entry| entry.reward_recipes.iter().copied())
            .collect();
        if !tick_recipes.is_empty() {
            let universe: Vec<String> = recipe_ids()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .cloned()
                .collect();
            let packets: Vec<Vec<u8>> = {
                let mut books = recipe_books().lock().unwrap_or_else(|e| e.into_inner());
                let book = books.entry(player_uuid).or_default();
                tick_recipes
                    .iter()
                    .filter_map(|id| {
                        exec_recipe_command(book, RecipeCommandVerb::Give, &universe, id)
                    })
                    .flat_map(|outcome| outcome.packets)
                    .collect()
            };
            for payload in packets {
                let _ = send_packet(&mut s, 0x41, payload);
            }
        }
    }
    // `PlayerAdvancements` first flush (`akz.b`/`afz` isFirstPacket): only the
    // advancements `AdvancementVisibilityEvaluator` marks visible (plus any
    // `minecraft:tick` join unlocks) are added.
    {
        let mut tracker = player_advancements()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        restore_player_advancements(&mut tracker, &name);
        let (id, body) = tracker.join_advancement_packet_live(&name, advancement_time_ms());
        let _ = send_packet(&mut s, id, body);
    }
    let mut hp = Vec::new();
    hp.extend_from_slice(
        &saved_player
            .as_ref()
            .map_or_else(|| max_hp_of(&name), |save| save.health)
            .to_be_bytes(),
    );
    write_varint(
        &mut hp,
        saved_player.as_ref().map_or(20, |save| save.food) as i64,
    );
    hp.extend_from_slice(
        &saved_player
            .as_ref()
            .map_or(5.0, |save| save.saturation)
            .to_be_bytes(),
    );
    let _ = send_packet(&mut s, 0x5d, hp);
    let mut xp = Vec::new();
    xp.extend_from_slice(
        &saved_player
            .as_ref()
            .map_or(0.0, |save| save.xp_progress)
            .to_be_bytes(),
    );
    write_varint(
        &mut xp,
        saved_player.as_ref().map_or(0, |save| save.xp_level) as i64,
    );
    write_varint(
        &mut xp,
        saved_player.as_ref().map_or(0, |save| save.xp_total),
    );
    let _ = send_packet(&mut s, 0x5c, xp);
    // Live mod suite: the armed `megu:mod_sync_v1` (MSY1) manifest rides
    // the play-phase 0x19 custom payload. No-op unless an operator manifest
    // validated at boot (default builds send nothing new).
    live_mod_sync_on_join(&mut s);
    // Create (`mod-suite`): the current kinetic snapshot rides the same
    // play-phase 0x19 channel so late joiners see spinning wheels/shafts.
    live_create_sync_on_join(&mut s);
    // Live mod suite (`mod-suite`): the dynamic `megu:mod_registry_sync_v1`
    // (`MRS1`) block-state/item registry rides the same channel so clients
    // can name modded ids from the first chunk packet. No-op on vanilla.
    live_mod_registry_sync_on_join(&mut s);
    if let Some(rp) = resource_pack_pkt() {
        let _ = send_packet(&mut s, 0x46, rp);
    }
    // ---- configured session packets (all opt-in; a default server sends
    // none of them) ----
    // `cookie_request`/`store_cookie`: `MEGU_COOKIE_REQUEST` is a `;`-list
    // of keys to query and `MEGU_STORE_COOKIE` a `;`-list of `key=value`
    // pairs to persist — the answers land on the 0x11 cookie_response branch.
    if let Ok(keys) = std::env::var("MEGU_COOKIE_REQUEST") {
        for key in keys.split(';').map(str::trim).filter(|k| !k.is_empty()) {
            if send_play_cookie_request(&mut s, key).is_ok() {
                note_pending_cookie_request(player_eid, key);
            }
        }
    }
    if let Ok(pairs) = std::env::var("MEGU_STORE_COOKIE") {
        for pair in pairs.split(';').map(str::trim).filter(|p| !p.is_empty()) {
            if let Some((key, value)) = pair.split_once('=') {
                let _ = send_play_store_cookie(&mut s, key, value.as_bytes());
            }
        }
    }
    // `custom_report_details` / `server_links` ride the play phase when
    // configured, the same as a mid-session vanilla push.
    if let Ok(details) = std::env::var("MEGU_REPORT_DETAILS") {
        let entries: Vec<(&str, &str)> = details
            .split(';')
            .filter_map(|pair| pair.split_once('='))
            .collect();
        if !entries.is_empty() {
            let (_, payload) = encode_play_custom_report_details(&entries);
            let _ = send_packet(&mut s, 0x7a, payload);
        }
    }
    if let Ok(links) = std::env::var("MEGU_SERVER_LINKS") {
        // `builtin:<id>=<url>` or `<text>=<url>`; text labels ride a component
        // built by the same `text_component_nbt` as /title.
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
            let _ = send_packet(&mut s, 0x7b, payload);
        }
    }
    // Pre-registration chunk stream: the whole `placeNewPlayer` burst above
    // is on the wire before the first level chunk, matching vanilla where
    // `placeNewPlayer` completes before the tick loop's chunk sender runs.
    // This thread owns the login socket outright — `ChunkSock::Raw` borrows
    // it directly for the same per-operation shape the play pump uses.
    let mut sent: std::collections::HashSet<(i32, i32)> = std::collections::HashSet::new();
    let mut gen: GenSources = GenSources::new();
    let view = client_view.clamp(2, live_view_distance());
    // Vanilla `PlayerChunkSender` seeds `desiredChunksPerTick` at 9.0: the
    // first batches trickle at nine chunks a tick until the client's first
    // Chunk Batch Received raises (or lowers) the pace. `set_window` only
    // widens the ceiling — it never lifts the seeded rate.
    let mut chunk_ack = ChunkFeedback::new(VANILLA_SEED_CHUNKS_PER_TICK);
    connection_limits::set_chunk_feedback_window(&mut chunk_ack, window_batch(view));
    let mut chunk_delivery = connection_limits::ChunkDelivery::default();
    let initial_window = initial_chunk_window(sx, sz, view);
    // vanilla: a returning player resumes where they logged out — the chunk window,
    // spawn teleport and authoritative pos all agree. The dimension was read above,
    // before Join Game, and is threaded through the first stream as well. The join
    // lane starts occluded unless the saved position is already underground.
    let initial_occluded = should_occlude_underground(
        saved_dim,
        sy,
        height_at_dim(saved_dim, sx.floor() as i32, sz.floor() as i32),
        initial_gm,
        false,
    );
    {
        let mut csock = ChunkSock::Raw(&mut s);
        stream_chunks(
            &mut csock,
            &mut sent,
            &mut gen,
            &mut chunk_ack,
            saved_dim,
            initial_window,
            false,
            Some(&mut chunk_delivery),
            initial_occluded,
            initial_gm != 3 || gamerule_live_value("spectatorsGenerateChunks") != 0,
        );
    }
    eprintln!(
        "[spine] {} joined from {} (uuid {})",
        name,
        peer,
        hex(&uuid)
    );
    // ---- multiplayer: register self, tell others, learn others ----
    let Ok(writer) = s.try_clone() else {
        return None;
    };
    // The play writer is a second fd on the same socket; the cipher armed on
    // `s` during the encryption handshake must cover it or broadcasts to this
    // client would leave in the clear.
    if let Some(cipher) = conn_cipher(&s) {
        wire_state_or_insert(socket_key(&writer))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cipher = Some(cipher);
    }
    sync_player_flying(player_eid, initial_gm, None);
    let me = Arc::new(Client {
        eid: player_eid,
        uuid: player_uuid,
        name: name.clone(),
        pos: Mutex::new((sx, sy, sz, syaw, spitch, true)),
        teleport: Mutex::new(teleport),
        hp: Mutex::new(saved_player.as_ref().map_or(20.0, |save| save.health)),
        sock: Mutex::new(writer),
        inv: Mutex::new(saved_inv.unwrap_or_default()),
        cursor: Mutex::new((0, 0, Vec::new())),
        drag: Mutex::new((-1, Vec::new())),
        open_chest: Mutex::new(None),
        chest_sync: Mutex::new(None),
        open_furnace: Mutex::new(None),
        craft: Mutex::new(HashMap::new()),
        craft9: Mutex::new(HashMap::new()),
        open_table: Mutex::new(false),
        bow_draw: Mutex::new(None),
        dig: Mutex::new(None),
        eat_start: Mutex::new(None),
        blocking: Mutex::new(false),
        sprinting: Mutex::new(false),
        sneaking: Mutex::new(false),
        last_melee: Mutex::new(Instant::now() - Duration::from_secs(10)),
        fall_fly: Mutex::new(false),
        invulnerable: Mutex::new(0),
        spawn_invulnerable: AtomicI32::new(server_ticks(60) as i32),
        last_hurt: Mutex::new(0.0),
        shield_cd: Mutex::new(Instant::now() - Duration::from_secs(10)),
        absorb: Mutex::new(saved_player.as_ref().map_or(0.0, |save| save.absorption)),
        pearl_cd: Mutex::new(Instant::now() - Duration::from_secs(10)),
        seen: Mutex::new(EntityIntSet::default()),
        chunks: Mutex::new(sent),
        chunk_ack: Mutex::new(chunk_ack),
        gen_sources: Mutex::new(gen),
        xp: Mutex::new(saved_player.as_ref().map_or(0, |save| save.xp_total)),
        gm: Mutex::new(initial_gm),
        fall_from: Mutex::new(sy),
        food: Mutex::new(saved_player.as_ref().map_or(20, |save| save.food)),
        air: Mutex::new(server_ticks(AIR_SUPPLY_GT) as i32),
        armor_pts: Mutex::new(0),
        sat: Mutex::new(saved_player.as_ref().map_or(5.0, |save| save.saturation)),
        walk_acc: Mutex::new(saved_player.as_ref().map_or(0.0, |save| save.exhaustion)),
        lastp: Mutex::new((sx, sy, sz)),
        spawn_pt: Mutex::new(saved_player.as_ref().and_then(|save| {
            save.respawn.map(|point| {
                (
                    point.position.0,
                    point.position.1,
                    point.position.2,
                    point.angle,
                )
            })
        })),
        dim: Mutex::new(saved_dim),
        view: Mutex::new(view),
        spawn_dim: Mutex::new(
            saved_player
                .as_ref()
                .and_then(|save| save.respawn.map(|point| point.dim))
                .unwrap_or(saved_dim),
        ),
        in_portal: Mutex::new(false),
        portal_at: Mutex::new(None),
        skin: Mutex::new(login_skin.clone()),
        held: Mutex::new(initial_held),
        effs: Mutex::new(saved_player.as_ref().map_or_else(Vec::new, |save| {
            save.effects
                .iter()
                .map(|&(id, amp, left)| Eff { id, amp, left })
                .collect()
        })),
        lod_v1_enabled: AtomicBool::new(false),
        underground_revealed: AtomicBool::new(!initial_occluded),
        sleeping: Mutex::new(None),
        inv_state_id: join_inv_state,
        generic_kill_pending: AtomicBool::new(false),
        use_on_resend: Mutex::new(None),
        chunk_warm: Mutex::new(HashMap::new()),
    });
    // Published to the panic cleanup in `handle` before the client list sees
    // the player, so a panic anywhere below still unregisters this eid.
    live_eid.store(me.eid, Ordering::SeqCst);
    if authenticated {
        mark_authenticated(me.eid);
    }
    // Seed `retry_chunks` with the same condition `chunk_send_pass_locked`
    // returns: the initial 3x3 batch drains `chunk_ack.pending` to empty, so
    // checking only `has_pending()` would leave outer rings of `view` unpumped
    // until a 2s idle timeout or a subsequent ack. Lock order: `chunk_ack -> chunks`.
    let full_window = ChunkWindow::at(sx, sz, view);
    let retry_chunks = {
        let ack = me.chunk_ack.lock().unwrap_or_else(|e| e.into_inner());
        let chunks = me.chunks.lock().unwrap_or_else(|e| e.into_inner());
        ack.has_pending() || full_window.unsent(&chunks).next().is_some()
    };
    if !me.enter_play_wire(compression, chunk_delivery) {
        return None;
    }
    // The window-0 SetContainerContent, border init, scoreboard/teams,
    // tab-list info and the first advancement flush all rode the pre-chunk
    // burst above (`placeNewPlayer` order); only the mechanism session still
    // needs registering here.
    {
        player_mechanism_sessions()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                me.eid,
                PlayerMechanismSession {
                    xp_bar: saved_player
                        .as_ref()
                        .map_or((0, 0.0), |save| (save.xp_level, save.xp_progress)),
                    food_timer: 0,
                    menus: Arc::new(LiveMenuConnection {
                        active: Mutex::new(None),
                        next_id: std::sync::atomic::AtomicU8::new(4),
                        enchantment_seed: Mutex::new(
                            saved_player_enchantment_seed(&me.uuid)
                                .unwrap_or_else(|| world_rng::next_u64() as i32),
                        ),
                    }),
                },
            );
    }
    if let Some(save) = saved_player.as_ref() {
        entity_containers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(EntityContainerKey::EnderChest(me.uuid), save.ender_chest.clone());
        for &(id, amp, left) in &save.effects {
            let _ = send_packet(
                &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                0x76,
                entity_effect_pkt(me.eid, id, amp, left),
            );
        }
    }
    // Java sees the login before the tick thread can snapshot this player.
    #[cfg(feature = "neoforge-events")]
    if java_compat::NEOFORGE.get().is_some() {
        let _ = neoforge_event(
            &me,
            java_compat::S1Event::PlayerLogin(me.eid, me.name.clone()),
        );
    }
    {
        // Registry reads happen under `clients()`/`bossbars()`; every socket
        // write runs after both are dropped. A peer that stopped reading must
        // never park the locks login admission and the tick's block-entity
        // path need — the W12 deadlock was exactly this edge (`clients()` held
        // across a blocking `sock` write while the tick held `SAVE_LOCK`
        // waiting on `clients()`). Registration also stays after the initial
        // `stream_chunks` + `enter_play_wire` + `PlayerLogin` handoff so the
        // main tick thread's `chunk_send_tick()` never races with raw-socket
        // streaming or blocks on `me.chunk_ack` during initial worldgen.
        // The tab-list `player_info_update` entries for joiner and online
        // players already rode the pre-chunk burst; the ENTITY spawn stays
        // interest-gated — the sweep sends it only once the other player
        // enters visible range.
        {
            let mut cls = clients().lock().unwrap_or_else(|e| e.into_inner());
            cls.push(me.clone());
        }
        #[cfg(feature = "mod-suite")]
        if let Ok(cid) = u64::try_from(me.eid) {
            let _ = live_mod_emit_season_sync(cid, TICK_IDX.load(Ordering::Relaxed), 0.8);
        }
        // Vanilla dedicated servers do not emit `ClientboundCustomChatCompletionsPacket`
        // (0x18) on join unless custom completions are configured; player names
        // are already carried by `PlayerInfoUpdate` (0x3e).
        if let Ok(raw) = std::env::var("MEGU_CUSTOM_CHAT_COMPLETIONS") {
            let extra: Vec<String> = raw
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if !extra.is_empty() {
                let (_, body) = encode_play_custom_chat_completions(0, &extra);
                let _ = send_packet(
                    &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                    0x18,
                    body,
                );
            }
        }
        // Match bossbar command lock order so a joining member receives one Add.
        let bar_packets: Vec<Vec<u8>> = {
            let bars = bossbars().lock().unwrap_or_else(|e| e.into_inner());
            bars.iter()
                .filter(|(_, bar)| bar.shown_to(&me))
                .map(|(id, bar)| bossbar_pkt(id, 0, Some(bar)))
                .collect()
        };
        for body in bar_packets {
            let _ = send_packet(
                &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                0x0a,
                body,
            );
        }
    }
    // Armed the moment the client is on the online list: the guard's `Drop`
    // runs the whole disconnect teardown when this function's scope ends —
    // a clean `'conn` break and a panic unwind take the same path. `handle`'s
    // `forget_live_client` then sweeps anything a mid-unwind teardown missed.
    let magic_lease = MagicPlayerLease::new(player_uuid);
    // Bound next to the magic lease for the same reason: the voice relay's
    // registration is removed on every exit, before the disconnect teardown
    // below rewrites the online list.
    let voice_lease = VoicePlayerLease::new(player_uuid);
    let disconnect_guard = ConnectionCleanupGuard::new(me.clone(), &peer, login);
    // An operator change can happen during the initial chunk stream, before
    // the client is present in the online list used by /op and /reload.
    if permission_level != client_permission_level(&me) {
        // Best-effort: a socket that already broke ends the play loop, which
        // owns the disconnect path.
        let _ = send_commands_tree_to_player(&me);
    }
    // A forwarded or session-verified skin is already on `me`; only run the
    // offline Mojang lookup when login left the player skinless.
    if login_skin.is_none() {
        kick_skin(name.clone(), &me);
    }
    // refresh armor points from restored inventory
    {
        let iv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        *me.armor_pts.lock().unwrap_or_else(|e| e.into_inner()) = armor_pts_of(&iv);
    }
    // Answers that landed during the configuration phase carry over: a
    // requested cookie response keyed by name and a pong probe keyed by eid,
    // matching how the play-phase `0x11`/`0x27` handlers store them.
    if !link.cookies.is_empty() {
        let mut map = client_cookies()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entry = map.entry(me.eid).or_default();
        for (key, payload) in std::mem::take(&mut link.cookies) {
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
    // Seed the full Configuration `ClientInformation` (0x00) into the Play
    // session table BEFORE any join-time system chat so `HIDDEN` / skin parts /
    // main hand take effect from tick 0; the lease's `Drop` cleans up on both
    // normal exit and panic unwind.
    let client_information_lease = ClientInformationLease::new(me.eid);
    link.seed_play_client_information(me.eid);
    send_attrs(&me);
    // echo restored inventory slots so the client sees them
    {
        let inv = me.inv.lock().unwrap_or_else(|e| e.into_inner());
        for (&slot, st) in inv.iter() {
            let mut p = vec![0u8];
            write_varint(&mut p, i64::from(inv_state_next(&me)));
            p.extend_from_slice(&slot.to_be_bytes());
            p.extend_from_slice(&slot_wire(st));
            let _ = send_packet(
                &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                0x15,
                p,
            );
        }
    }
    {
        let ms = mobs().lock().unwrap_or_else(|e| e.into_inner());
        // mobs/drops stream via interest_tick (distance-gated)
        drop(ms);
        // drops/xp/mobs stream via interest_tick (distance-gated)
    }
    // Opt-in minimap fair-play (`MEGU_FAIR_PLAY` or `/megu policy`
    // `minimap_mode`, default off): the control code goes out once here, on
    // play join. Off by default — nothing is sent unless the operator armed
    // the flag or restricted the map.
    {
        let policy = map_fair_play_policy();
        if policy.fair_play {
            eprintln!(
                "[spine] {} map fair-play on: cave_map={} entity_radar={}",
                me.name, policy.allow_cave_map, policy.allow_entity_radar
            );
        }
        // `ServerPlayer.sendSystemMessage`'s gate: a client that hid chat
        // receives no join-time control lines, and only the hotbar overlay lane
        // survives `HIDDEN`.
        if accepts_chat_delivery(&me, ChatDelivery::SystemMessage { overlay: false }) {
            for chat in map_fair_play_join_chats(&policy) {
                let mut sock = me.sock.lock().unwrap_or_else(|e| e.into_inner());
                let _ = send_packet(&mut sock, 0x6c, chat);
            }
        }
    }
    // `megu:claims_v1`: the player is on the online list and in the world, so
    // their claim snapshot (the dimension's claimed chunks plus the GUI
    // metadata and roster) goes out before the play loop takes over. A vanilla
    // client ignores the unknown plugin channel; nothing else in the join burst
    // depends on this frame.
    send_claims_snapshot_to_client(&me, saved_dim);
    // `megu:voice_v1` (`VCR1`): opt-in proximity voice. The join mints the
    // per-session secret and answers the `VCFG` notice, or `None` when
    // `MEGU_VOICE_PORT` never armed the relay — in which case this join burst
    // is byte-for-byte the vanilla one. A vanilla client ignores the unknown
    // plugin channel exactly as it ignores the claims frames.
    if let Some(vcfg) = voice_bridge_on_player_join(player_uuid, saved_dim, (sx, sy, sz)) {
        let mut body =
            Vec::with_capacity(megu_proto::voice_relay::VOICE_CONFIG_CHANNEL.len() + vcfg.len());
        write_str(&mut body, megu_proto::voice_relay::VOICE_CONFIG_CHANNEL);
        body.extend_from_slice(&vcfg);
        let _ = send_packet(
            &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
            0x19,
            body,
        );
    }
    Some(PlaySession {
        s,
        client_information_lease,
        me,
        rx,
        compression,
        retry_chunks,
        view,
        initial_held,
        voice_lease,
        disconnect_guard,
        cipher_guard,
        compression_registration,
        magic_lease,
    })
}

fn run_play_session(session: PlaySession) {
    let PlaySession {
        mut s,
        me,
        mut rx,
        compression,
        mut retry_chunks,
        mut view,
        initial_held,
        // Bound before the disconnect guard so the guard's teardown runs first:
        // drop order is the reverse of this pattern, and the magic state is
        // removed once the player is off the online list. The voice lease rides
        // the same ordering, so the relay never lists a departed player.
        magic_lease: _magic_lease,
        voice_lease: _voice_lease,
        disconnect_guard: _disconnect_guard,
        cipher_guard: _cipher_guard,
        compression_registration: _compression_registration,
        client_information_lease: _client_information_lease,
    } = session;
    // ---- consume loop ----
    s.set_write_timeout(Some(Duration::from_secs(2))).ok();
    let mut keepalive = connection_limits::KeepaliveState::new(Instant::now());
    let mut next_keepalive_id = 1i64;
    // The instant the outstanding keepalive challenge went out, mirrored so a
    // matching reply can be turned into a round-trip measurement.
    let mut keepalive_sent_at: Option<Instant> = None;
    let mut held_slot: i16 = initial_held;
    // `EntityEquipment.setChanged` baseline: every consumed packet may touch
    // the menu (hotbar switch, armor drag, plugin write), so the loop head
    // diffs the live view and ships one sparse SetEquipment.
    let mut last_equipment = player_equipment(&me);

    // Reuse the configuration-phase reader: a pipelining client can already
    // have play packets buffered behind its `0x03` finish acknowledgement,
    // and a fresh buffer would silently drop them.
    // Play-state packet inactivity is tracked separately from the keep-alive deadline.
    let mut last_rx = Instant::now();
    let mut chat_throttle = connection_limits::ChatThrottle::new(Instant::now());
    let mut packet_rate = connection_limits::PacketRateLimit::new(Instant::now());
    let mut move_guard = ingress_guard::MovementFloodGuard::new();
    let mut read_timeout = None;
    let mut last_chunk_retry_tick = TICK_IDX.load(Ordering::Relaxed);
    'conn: loop {
        drop_player_items_on_death(&me);
        {
            let equipment_now = player_equipment(&me);
            if let Some(packet) =
                encode_set_equipment_changes(me.eid, &last_equipment, &equipment_now)
            {
                last_equipment = equipment_now;
                broadcast_seen_packet(me.eid, 0x5b, &packet);
            }
        }
        use connection_limits::KeepaliveAction;
        match keepalive.tick(Instant::now(), next_keepalive_id) {
            KeepaliveAction::Send(id) => {
                if send_packet(
                    &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                    0x26,
                    id.to_be_bytes().to_vec(),
                )
                .is_err()
                {
                    break 'conn;
                }
                // vanilla `ServerGamePacketListenerImpl.tick` also probes the
                // client with ClientboundPingPacket on its connection-alive
                // cadence; the C2S 0x27 answer lands on `last_client_pongs`.
                if send_packet(
                    &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                    0x35,
                    encode_play_ping(id as i32).1,
                )
                .is_err()
                {
                    break 'conn;
                }
                keepalive_sent_at = Some(Instant::now());
                next_keepalive_id = next_keepalive_id.wrapping_add(1);
            }
            KeepaliveAction::TimedOut => {
                play_disconnect(
                    &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                    "Timed out",
                );
                break 'conn;
            }
            KeepaliveAction::Wait => {}
        }
        // ACKs and movement can wake delivery immediately. An eligible backlog
        // gets another chance on the next tick, even during continuous input.
        let tick = TICK_IDX.load(Ordering::Relaxed);
        if retry_chunks && tick != last_chunk_retry_tick {
            let __p0 = Instant::now();
            retry_chunks = pump_client_chunks(&me, false);
            let __pe = __p0.elapsed();
            if conn_prof() && __pe > std::time::Duration::from_millis(50) {
                eprintln!("[conn-prof] pump_client_chunks {:?}", __pe);
            }
            last_chunk_retry_tick = tick;
        }
        let timeout = if retry_chunks {
            Duration::from_millis(TICK_MS)
        } else {
            Duration::from_secs(2)
        };
        if read_timeout != Some(timeout) {
            s.set_read_timeout(Some(timeout)).ok();
            read_timeout = Some(timeout);
        }
        // A client that stopped answering chunk batches is gone, even on an idle socket.
        if me
            .chunk_ack
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .timed_out(Instant::now())
        {
            eprintln!(
                "[spine] {} disconnected: chunk batch acknowledgement timeout",
                me.name
            );
            break 'conn;
        }
        // A datapack publish that carries synced-registry content re-enters
        // the configuration phase mid-play (`0x69`), the same lane vanilla's
        // `startConfiguration` re-entry takes.
        if reconfigure_pending()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&me.eid)
        {
            eprintln!(
                "[spine] {} re-entering configuration after content revision",
                me.name
            );
            if !play_reconfigure_exchange(
                &me,
                &mut s,
                &mut rx,
                compression,
                &mut packet_rate,
                &mut view,
            ) {
                break 'conn;
            }
            // Vanilla's fresh common listener restarts the keep-alive clock on
            // re-entry; the exchange just consumed every in-flight answer.
            keepalive = connection_limits::KeepaliveState::new(Instant::now());
            keepalive_sent_at = None;
            last_rx = Instant::now();
            read_timeout = None;
        }
        let (pid, b) = match rx.next(&mut s) {
            RxOut::Closed => break 'conn,
            RxOut::Idle => {
                let idle_limit = connection_limits::idle_timeout();
                if !idle_limit.is_zero() && last_rx.elapsed() > idle_limit {
                    eprintln!(
                        "[spine] {} disconnected: no packet for {:?}",
                        me.name, idle_limit
                    );
                    play_disconnect(
                        &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                        "Timed out",
                    );
                    break 'conn;
                }
                // A dimension change initiated by another connection can
                // create a backlog even while this connection is idle.
                let tick = TICK_IDX.load(Ordering::Relaxed);
                if tick != last_chunk_retry_tick {
                    let __p0 = Instant::now();
                    retry_chunks = pump_client_chunks(&me, false);
                    let __pe = __p0.elapsed();
                    if conn_prof() && __pe > std::time::Duration::from_millis(50) {
                        eprintln!("[conn-prof] idle pump_client_chunks {:?}", __pe);
                    }
                    last_chunk_retry_tick = tick;
                }
                continue;
            }
            RxOut::Frame(pid, b) => {
                last_rx = Instant::now();
                (pid, b)
            }
        };
        drop_player_items_on_death(&me);

        // Count every decoded Play packet before any downstream parsing or
        // dispatch: a movement flood otherwise multiplies tracker fanout.
        let received_at = Instant::now();
        if !packet_rate.allow(received_at) {
            if packet_rate.should_disconnect(received_at) {
                eprintln!(
                    "[spine] {} disconnected after {} rate-limited play packets",
                    me.name,
                    packet_rate.dropped()
                );
                play_disconnect(
                    &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                    "Packet rate limit exceeded",
                );
                break 'conn;
            }
            continue 'conn;
        }

        // vanilla refuses a movement update whose position is not finite or is
        // outside the world; letting it through carries the value into worldgen,
        // visibility and every float-to-int conversion behind them.
        if !ingress_guard::valid_movement_frame(pid, &b) {
            eprintln!("[spine] {} disconnected: malformed movement frame", me.name);
            // `handleMovePlayer` answers a bad frame with
            // `multiplayer.disconnect.invalid_player_movement` — a translation
            // key, so the client renders it in its own language.
            play_disconnect_key(
                &mut me.sock.lock().unwrap_or_else(|e| e.into_inner()),
                "multiplayer.disconnect.invalid_player_movement",
            );
            break 'conn;
        }

        let __d1 = Instant::now();
        let control = {
            let mut cx = PlayPacketContext {
                me: &me,
                retry_chunks: &mut retry_chunks,
                keepalive: &mut keepalive,
                keepalive_sent_at: &mut keepalive_sent_at,
                view: &mut view,
                held_slot: &mut held_slot,
                chat_throttle: &mut chat_throttle,
                move_guard: &mut move_guard,
            };
            match pid {
                0x00 => play_c2s_teleport_confirm(&mut cx, &b),
                0x18 => play_c2s_keepalive(&mut cx, &b),
                0x02 => play_c2s_change_difficulty(&mut cx, &b),
                0x08 => play_c2s_chunk_batch_received(&mut cx, &b),
                0x0a => play_c2s_client_information(&mut cx, &b),
                0x0b => {
                    debug_assert_eq!(0x0b, brigadier_wire::SERVERBOUND_COMMAND_SUGGESTION);
                    play_c2s_command_suggestion(&mut cx, &b)
                }
                0x1a | 0x1b => play_c2s_player_movement(&mut cx, pid, &b),
                0x1c => play_c2s_player_rotation(&mut cx, &b),
                0x25 => play_c2s_entity_action(&mut cx, &b),
                0x2f => play_c2s_held_item_slot(&mut cx, &b),
                0x20 => play_c2s_pick_item(&mut cx, &b),
                0x1d => play_c2s_player_flying(&mut cx, &b),
                0x1e => play_c2s_move_vehicle(&mut cx, &b),
                0x1f => play_c2s_paddle_boat(&mut cx, &b),
                0x26 => play_c2s_player_input(&mut cx, &b),
                0x24 => play_c2s_world_interaction(&mut cx, pid, &b),
                0x38 => play_c2s_world_interaction(&mut cx, pid, &b),
                0x36 => play_c2s_arm_animation(&mut cx, &b),
                0x39 => play_c2s_use_item_for_hand(&mut cx, &b),
                0x04 | 0x05 => play_c2s_chat_command(&mut cx, &b),
                0x06 => play_c2s_chat_message(&mut cx, &b),
                0x12 => play_c2s_custom_payload(&mut cx, &b),
                0x16 => play_c2s_use_entity(&mut cx, &b),
                0x28 => play_c2s_recipe_book_change_settings(&mut cx, &b),
                0x29 => play_c2s_recipe_book_seen_recipe(&mut cx, &b),
                0x22 => play_c2s_place_recipe(&mut cx, &b),
                0x09 => play_c2s_client_command(&mut cx, &b),
                0x2b => play_c2s_resource_pack_status(&mut cx, &b),
                0x35 => play_c2s_update_sign(&mut cx, &b),
                0x32 => play_c2s_set_creative_slot(&mut cx, &b),
                0x0d => play_c2s_container_button_click(&mut cx, &b),
                0x2a => play_c2s_anvil_rename(&mut cx, &b),
                0x2d => play_c2s_select_trade(&mut cx, &b),
                0x2e => play_c2s_set_beacon_effect(&mut cx, &b),
                0x0f => play_c2s_close_window(&mut cx, &b),
                0x0e if b.len() >= 6 => play_c2s_window_click(&mut cx, &b),
                0x01 => play_c2s_block_entity_tag_query(&mut cx, &b),
                0x03 => play_c2s_chat_ack(&mut cx, &b),
                0x07 => play_c2s_chat_session_update(&mut cx, &b),
                0x0c => play_c2s_configuration_acknowledged(&mut cx, &b),
                0x10 => play_c2s_container_slot_state_changed(&mut cx, &b),
                0x11 => play_c2s_cookie_response(&mut cx, &b),
                0x13 => play_c2s_debug_sample_subscription(&mut cx, &b),
                0x14 => play_c2s_edit_book(&mut cx, &b),
                0x15 => play_c2s_entity_tag_query(&mut cx, &b),
                0x17 => play_c2s_jigsaw_generate(&mut cx, &b),
                0x19 => play_c2s_lock_difficulty(&mut cx, &b),
                0x21 => play_c2s_ping_request(&mut cx, &b),
                0x23 => play_c2s_player_abilities(&mut cx, &b),
                0x27 => play_c2s_pong(&mut cx, &b),
                0x2c => play_c2s_seen_advancements(&mut cx, &b),
                0x30 => play_c2s_set_command_block(&mut cx, &b),
                0x31 => play_c2s_set_command_minecart(&mut cx, &b),
                0x33 => play_c2s_set_jigsaw_block(&mut cx, &b),
                0x34 => play_c2s_set_structure_block(&mut cx, &b),
                0x37 => play_c2s_teleport_to_entity(&mut cx, &b),
                _ => PlayPacketControl::Handled,
            }
        };
        match control {
            PlayPacketControl::Handled => {}
            PlayPacketControl::Skip => continue,
            PlayPacketControl::Break => break 'conn,
        }
        let __dd = __d1.elapsed();
        if conn_prof() && __dd > std::time::Duration::from_millis(50) {
            eprintln!("[conn-prof] dispatch pid={pid:#x} {:?}", __dd);
        }
        let __d0 = Instant::now();
        apply_queued_block_updates();
        let __de = __d0.elapsed();
        if conn_prof() && __de > std::time::Duration::from_millis(50) {
            eprintln!("[conn-prof] post-dispatch flush pid={pid:#x} {:?}", __de);
        }
    }
    // The `_disconnect_guard` armed at registration runs `disconnect_cleanup`
    // here — and on any panic unwind — so every exit takes the same teardown.
}

#[cfg(test)]
mod set_clientinfo_1_session_tests {
    use super::*;

    /// One uncompressed play frame: `(packet id, body)`.
    fn read_frame(stream: &mut TcpStream) -> Option<(i64, Vec<u8>)> {
        let mut length = 0i64;
        let mut shift = 0;
        loop {
            let mut byte = [0u8; 1];
            stream.read_exact(&mut byte).ok()?;
            length |= i64::from(byte[0] & 0x7f) << shift;
            if byte[0] & 0x80 == 0 {
                break;
            }
            shift += 7;
            if shift > 28 {
                return None;
            }
        }
        let mut body = vec![0u8; usize::try_from(length).ok()?];
        stream.read_exact(&mut body).ok()?;
        let mut rest = body.as_slice();
        let id = read_varint(&mut rest)?;
        Some((id, rest.to_vec()))
    }

    #[test]
    fn commands_tree_payload_is_the_framed_commands_packet_body() {
        let payload = commands_tree_payload(4).expect("the level-4 tree serializes");
        let framed = brigadier_wire::commands_packet(&command_tree_at_level(4))
            .expect("the framed builder accepts the same tree");

        // The framed builder is length prefix + packet id + body; the payload
        // the join burst sends through `send_packet` is that same body.
        let mut rest = framed.as_slice();
        let declared = read_varint(&mut rest).expect("length prefix");
        assert_eq!(
            usize::try_from(declared).expect("a positive frame length"),
            rest.len()
        );
        assert_eq!(
            read_varint(&mut rest).expect("packet id"),
            i64::from(brigadier_wire::CLIENTBOUND_COMMANDS)
        );
        assert_eq!(
            brigadier_wire::CLIENTBOUND_COMMANDS,
            0x11,
            "protocol 767 clientbound commands"
        );
        assert_eq!(rest, payload.as_slice());

        // A Commands body starts with the node count, and a real tree has one.
        let mut nodes = payload.as_slice();
        assert!(read_varint(&mut nodes).expect("node count") > 0);
    }

    #[test]
    fn play_join_sends_a_valid_commands_tree_frame() {
        let (me, mut peer) = effect_tests::client_pair_with_eid(9_200_001);
        {
            let mut socket = me.sock.lock().unwrap_or_else(|e| e.into_inner());
            send_commands_tree(&mut socket, 0).expect("the join burst sends the tree");
        }
        let (id, body) = read_frame(&mut peer).expect("the client receives 0x11");
        assert_eq!(id, 0x11, "ClientboundCommandsPacket");
        assert_eq!(
            body,
            commands_tree_payload(0).expect("the level-0 tree serializes")
        );
    }

    #[test]
    fn permission_refresh_sends_the_event_then_the_tree() {
        let (me, mut peer) = effect_tests::client_pair_with_eid(9_200_011);
        let level = client_permission_level(&me);
        assert!(send_commands_tree_to_player(&me));

        // `PlayerList.sendPlayerPermissionLevel` order: the entity event first.
        let (event_id, event) = read_frame(&mut peer).expect("the permission event");
        assert_eq!(event_id, 0x1f);
        assert_eq!(event.last().copied(), Some(24 + level));

        let (tree_id, tree) = read_frame(&mut peer).expect("the refreshed tree");
        assert_eq!(tree_id, 0x11);
        assert_eq!(
            tree,
            commands_tree_payload(level).expect("the level's tree serializes")
        );
    }

    #[test]
    fn status_sample_withholds_the_identity_of_a_player_who_disabled_listing() {
        let (me, _peer) = effect_tests::client_pair_with_eid(9_200_021);
        assert_eq!(status_sample_entry(&me), (me.name.clone(), me.uuid));

        let hidden = decode_client_information(&{
            let mut body = Vec::new();
            write_str(&mut body, "en_us");
            body.push(8);
            write_varint(&mut body, 0);
            body.push(1);
            body.push(0x7f);
            write_varint(&mut body, 1);
            body.push(0);
            body.push(0);
            body
        })
        .expect("a listing-off body decodes");
        client_information_table()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(me.eid, hidden);

        // Vanilla substitutes `ANONYMOUS_PLAYER_PROFILE`: the nil UUID and the
        // constant name, never the player's own identity.
        assert_eq!(
            status_sample_entry(&me),
            ("Anonymous Player".to_owned(), [0u8; 16])
        );
        forget_client_information(me.eid);
        assert_eq!(status_sample_entry(&me), (me.name.clone(), me.uuid));
    }
}

/// The configuration-phase loader handshake on real sockets: the prologue the
/// phase opens with, the answer pair the query earns, the frozen-registry round
/// trip, and the rejection disconnect a required channel causes.
#[cfg(test)]
mod config_negotiation_session_tests {
    use super::*;
    /// Configuration serverbound `custom_payload` id (`0x02`).
    const CONFIG_C2S_CUSTOM_PAYLOAD_ID: i64 = 0x02;
    use megu_proto::channel_router::decode_register_payload;
    use megu_proto::neoforge_negotiation::{
        ConnectionProtocol, ModdedNetworkQueryComponent, ModdedNetworkQueryGroup,
        ModdedNetworkQueryPayload, NEOFORGE_REGISTER_CHANNEL,
    };

    /// One uncompressed configuration frame: `VarInt(len)` + `VarInt(id)` +
    /// body, the shape `RxBuf` decodes.
    fn config_frame(id: i64, body: &[u8]) -> Vec<u8> {
        let mut payload = Vec::new();
        write_varint(&mut payload, id);
        payload.extend_from_slice(body);
        let mut frame = Vec::new();
        write_varint(&mut frame, payload.len() as i64);
        frame.extend_from_slice(&payload);
        frame
    }

    /// A `custom_payload` (`0x02`) body for `channel`: `VarInt(len) + channel`
    /// then the raw payload.
    fn custom_payload_body(channel: &str, payload: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        write_str(&mut body, channel);
        body.extend_from_slice(payload);
        body
    }

    /// Read one uncompressed frame from `stream` as `(id, body)`.
    fn read_frame(stream: &mut TcpStream) -> Option<(i64, Vec<u8>)> {
        let mut length = 0i64;
        let mut shift = 0;
        loop {
            let mut byte = [0u8; 1];
            stream.read_exact(&mut byte).ok()?;
            length |= i64::from(byte[0] & 0x7f) << shift;
            if byte[0] & 0x80 == 0 {
                break;
            }
            shift += 7;
            if shift > 28 {
                return None;
            }
        }
        let mut body = vec![0u8; usize::try_from(length).ok()?];
        stream.read_exact(&mut body).ok()?;
        let mut rest = body.as_slice();
        let id = read_varint(&mut rest)?;
        Some((id, rest.to_vec()))
    }

    /// Read one clientbound `custom_payload` and split it.
    fn read_custom_payload(peer: &mut TcpStream) -> (String, Vec<u8>) {
        let (id, body) = read_frame(peer).expect("a configuration frame");
        assert_eq!(id, CONFIG_S2C_CUSTOM_PAYLOAD_ID);
        decode_config_custom_payload(&body).expect("a payload body")
    }

    /// A connected loopback pair: `(server-side, peer-side)`.
    fn loopback_pair() -> (TcpStream, TcpStream) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local address");
        let peer = TcpStream::connect(addr).expect("connect");
        let (server, _) = listener.accept().expect("accept");
        server.set_nodelay(true).ok();
        peer.set_nodelay(true).ok();
        peer.set_read_timeout(Some(Duration::from_secs(5))).ok();
        (server, peer)
    }

    /// The peer's `neoforge:register` answer for `components`.
    fn query_answer(components: Vec<ModdedNetworkQueryComponent>) -> Vec<u8> {
        let query = ModdedNetworkQueryPayload {
            groups: vec![ModdedNetworkQueryGroup {
                protocol: ConnectionProtocol::Configuration,
                components,
            }],
        };
        custom_payload_body(
            NEOFORGE_REGISTER_CHANNEL,
            &query.encode().expect("a query body"),
        )
    }

    /// A `ConfigLink` whose prologue went out, plus its poll state.
    fn linked(server: &mut TcpStream) -> (ConfigLink, RxBuf, connection_limits::PacketRateLimit) {
        server
            .set_read_timeout(Some(Duration::from_millis(250)))
            .ok();
        let mut link = ConfigLink::new(8);
        link.neo = config_neo_begin_with_table(
            megu_proto::neoforge_negotiation::frozen_registry_sync_registrations(),
        );
        (
            link,
            RxBuf::new(None),
            connection_limits::PacketRateLimit::new(Instant::now()),
        )
    }

    /// `startConfiguration`'s prologue, frame for frame, before any vanilla
    /// packet: two channel announcements, an empty query and ping 0.
    #[test]
    fn prologue_writes_the_four_upstream_frames() {
        let (mut server, mut peer) = loopback_pair();
        send_config_neo_prologue(&mut server, None).expect("the prologue writes");

        let (channel, body) = read_custom_payload(&mut peer);
        assert_eq!(channel, "minecraft:unregister");
        assert_eq!(
            decode_register_payload(&body).expect("a channel body"),
            CONFIG_NEO_INITIAL_UNREGISTER
                .iter()
                .map(|channel| (*channel).to_owned())
                .collect::<Vec<_>>()
        );

        let (channel, body) = read_custom_payload(&mut peer);
        assert_eq!(channel, "minecraft:register");
        assert_eq!(
            decode_register_payload(&body).expect("a channel body"),
            megu_proto::neoforge_negotiation::BUILTIN_PRE_NEGOTIATION_CHANNELS
                .iter()
                .map(|channel| (*channel).to_owned())
                .collect::<Vec<_>>()
        );

        let (channel, body) = read_custom_payload(&mut peer);
        assert_eq!(channel, NEOFORGE_REGISTER_CHANNEL);
        assert_eq!(
            body,
            vec![0],
            "startConfiguration sends the query with an empty map"
        );

        let (id, body) = read_frame(&mut peer).expect("the prologue ping");
        assert_eq!(id, CONFIG_S2C_PING_ID);
        assert_eq!(body, CONFIG_NEO_PING_ID.to_be_bytes());
    }

    /// The answer pair: the peer's query earns `neoforge:network` plus the
    /// re-registered channel list, and the frozen-registry task then runs and
    /// waits for the peer's own completion.
    #[test]
    fn query_answer_earns_the_setup_and_then_the_frozen_registry_task() {
        let (mut server, mut peer) = loopback_pair();
        let (mut link, mut rx, mut rate) = linked(&mut server);
        let components = super::config_neo_handshake_tests::neo_peer_components();
        peer.write_all(&config_frame(
            CONFIG_C2S_CUSTOM_PAYLOAD_ID,
            &query_answer(components),
        ))
        .expect("the peer's query answer");
        assert!(matches!(
            config_next_frame(&mut server, &mut rx, None, &mut rate, &mut link),
            ConfigPoll::Serviced
        ));

        let (channel, body) = read_custom_payload(&mut peer);
        assert_eq!(
            channel,
            megu_proto::neoforge_negotiation::NEOFORGE_NETWORK_CHANNEL
        );
        let setup = megu_proto::neoforge_negotiation::ModdedNetworkPayload::decode(&body)
            .expect("a setup body");
        assert!(config_neo_setup_speaks_frozen_sync(&setup));
        let (channel, body) = read_custom_payload(&mut peer);
        assert_eq!(channel, "minecraft:register");
        assert!(decode_register_payload(&body)
            .expect("a channel body")
            .iter()
            .any(|channel| {
                channel
                == megu_proto::neoforge_negotiation::NEOFORGE_FROZEN_REGISTRY_SYNC_COMPLETED_CHANNEL
            }));
        assert_eq!(
            link.neo.as_ref().expect("the handshake ran").state,
            ConfigNeoState::Accepted
        );

        // The frozen-registry task: three frames, then the peer's completion.
        let peer_lane = std::thread::spawn(move || {
            let (channel, _) = read_custom_payload(&mut peer);
            assert_eq!(
                channel,
                megu_proto::neoforge_negotiation::NEOFORGE_FROZEN_REGISTRY_SYNC_START_CHANNEL
            );
            let (channel, _) = read_custom_payload(&mut peer);
            assert_eq!(
                channel,
                megu_proto::neoforge_negotiation::NEOFORGE_FROZEN_REGISTRY_CHANNEL
            );
            let (channel, body) = read_custom_payload(&mut peer);
            assert_eq!(
                channel,
                megu_proto::neoforge_negotiation::NEOFORGE_FROZEN_REGISTRY_SYNC_COMPLETED_CHANNEL
            );
            assert!(body.is_empty(), "the completion payload is a unit codec");
            peer.write_all(&config_frame(
                CONFIG_C2S_CUSTOM_PAYLOAD_ID,
                &custom_payload_body(
                    megu_proto::neoforge_negotiation::NEOFORGE_FROZEN_REGISTRY_SYNC_COMPLETED_CHANNEL,
                    &[],
                ),
            ))
            .expect("the peer's completion");
        });
        assert!(config_neo_run_frozen_sync(
            &mut server,
            &mut rx,
            None,
            &mut rate,
            &mut link
        ));
        peer_lane.join().expect("the peer lane finishes");
        assert_eq!(
            link.neo.expect("the handshake ran").state,
            ConfigNeoState::Synced
        );
    }

    /// Graceful degradation for a peer that keeps the vanilla sequence: no query
    /// answer, no frozen-registry task, not one extra byte on the socket.
    #[test]
    fn a_peer_that_never_answered_the_query_gets_no_frozen_sync() {
        let (mut server, mut peer) = loopback_pair();
        let (mut link, mut rx, mut rate) = linked(&mut server);
        assert_eq!(
            link.neo.as_ref().expect("the handshake armed").state,
            ConfigNeoState::Querying
        );
        assert!(config_neo_run_frozen_sync(
            &mut server,
            &mut rx,
            None,
            &mut rate,
            &mut link
        ));
        let mut buf = [0u8; 64];
        assert!(
            peer.read(&mut buf).is_err(),
            "an unnegotiated peer must receive no loader payload"
        );
    }

    /// A peer that requires a channel this server does not implement gets the
    /// failure payload and the configuration disconnect, and its channel is
    /// named so the client's mismatch screen can.
    #[test]
    fn a_required_channel_is_refused_with_the_disconnect() {
        let (mut server, mut peer) = loopback_pair();
        let (mut link, mut rx, mut rate) = linked(&mut server);
        let required = ModdedNetworkQueryComponent::new("create:contraptions", "1");
        peer.write_all(&config_frame(
            CONFIG_C2S_CUSTOM_PAYLOAD_ID,
            &query_answer(vec![required]),
        ))
        .expect("the peer's query answer");
        assert!(matches!(
            config_next_frame(&mut server, &mut rx, None, &mut rate, &mut link),
            ConfigPoll::Abort
        ));

        let (channel, body) = read_custom_payload(&mut peer);
        assert_eq!(
            channel,
            megu_proto::neoforge_negotiation::NEOFORGE_SETUP_FAILED_CHANNEL
        );
        let failures =
            megu_proto::neoforge_negotiation::ModdedNetworkSetupFailedPayload::decode(&body)
                .expect("a failure body");
        assert!(failures
            .failures
            .iter()
            .any(|failure| failure.id == "create:contraptions"));
        let (id, body) = read_frame(&mut peer).expect("the configuration disconnect");
        assert_eq!(id, 0x02, "configuration `disconnect`");
        assert!(!body.is_empty(), "the disconnect carries a component");
    }

    /// Regression for the `run_config_exchange` ordering bug: the prologue
    /// barrier must finish negotiation *before* `select_known_packs`, so a
    /// NeoForge peer receives `neoforge:network`, the re-registered channel
    /// list, and the entire frozen-registry task before `select_known_packs`
    /// (`0x0e`) ever hits the wire.
    #[test]
    fn run_config_exchange_completes_frozen_sync_before_known_packs() {
        let (mut server, mut peer) = loopback_pair();
        peer.set_read_timeout(Some(Duration::from_secs(5))).ok();
        let (mut link, mut rx, mut rate) = linked(&mut server);
        let components = super::config_neo_handshake_tests::neo_peer_components();

        let mut brand_pkt = Vec::new();
        write_varint(&mut brand_pkt, 0x01);
        write_str(&mut brand_pkt, "minecraft:brand");
        write_str(&mut brand_pkt, "megu");
        let mut features_pkt = Vec::new();
        write_varint(&mut features_pkt, 0x0c);
        write_varint(&mut features_pkt, 0);
        let mut known_packs_pkt = Vec::new();
        write_varint(&mut known_packs_pkt, 0x0e);
        write_varint(&mut known_packs_pkt, 0);
        let cfg = vec![
            (0x01_i64, brand_pkt),
            (0x0c_i64, features_pkt),
            (0x0e_i64, known_packs_pkt),
        ];

        let peer_lane = std::thread::spawn(move || {
            // 1. Prologue: unregister, register, query, ping(0).
            assert_eq!(read_custom_payload(&mut peer).0, "minecraft:unregister");
            assert_eq!(read_custom_payload(&mut peer).0, "minecraft:register");
            assert_eq!(read_custom_payload(&mut peer).0, NEOFORGE_REGISTER_CHANNEL);
            let (id, _) = read_frame(&mut peer).expect("prologue ping");
            assert_eq!(id, CONFIG_S2C_PING_ID);

            // 2. Answer the query.
            peer.write_all(&config_frame(
                CONFIG_C2S_CUSTOM_PAYLOAD_ID,
                &query_answer(components),
            ))
            .expect("peer query answer");

            // 3. Read setup, post-setup register, and frozen-registry frames;
            //    none of them may be preceded by `select_known_packs` (0x0e).
            let mut saw_setup = false;
            let mut saw_sync_start = false;
            let mut saw_snapshot = false;
            loop {
                let (id, body) = read_frame(&mut peer).expect("pre-known-packs frame");
                assert_ne!(
                    id, CONFIG_S2C_SELECT_KNOWN_PACKS_767,
                    "frozen registry sync must finish before select_known_packs"
                );
                if id == CONFIG_S2C_CUSTOM_PAYLOAD_ID {
                    let (ch, _) = decode_config_custom_payload(&body).expect("custom payload");
                    match ch.as_str() {
                        megu_proto::neoforge_negotiation::NEOFORGE_NETWORK_CHANNEL => {
                            saw_setup = true;
                        }
                        megu_proto::neoforge_negotiation::NEOFORGE_FROZEN_REGISTRY_SYNC_START_CHANNEL => {
                            assert!(saw_setup, "setup precedes frozen sync");
                            saw_sync_start = true;
                        }
                        megu_proto::neoforge_negotiation::NEOFORGE_FROZEN_REGISTRY_CHANNEL => {
                            assert!(saw_sync_start, "sync start precedes snapshot");
                            saw_snapshot = true;
                        }
                        megu_proto::neoforge_negotiation::NEOFORGE_FROZEN_REGISTRY_SYNC_COMPLETED_CHANNEL => {
                            assert!(saw_snapshot, "snapshot precedes sync completed");
                            break;
                        }
                        _ => {}
                    }
                }
            }

            // 4. Confirm frozen sync, then complete vanilla known-packs + finish.
            peer.write_all(&config_frame(
                CONFIG_C2S_CUSTOM_PAYLOAD_ID,
                &custom_payload_body(
                    megu_proto::neoforge_negotiation::NEOFORGE_FROZEN_REGISTRY_SYNC_COMPLETED_CHANNEL,
                    &[],
                ),
            ))
            .expect("peer sync completed");

            loop {
                let (id, _) = read_frame(&mut peer).expect("known packs");
                if id == CONFIG_S2C_SELECT_KNOWN_PACKS_767 {
                    break;
                }
            }
            peer.write_all(&config_frame(0x07, &[0]))
                .expect("known packs reply");

            loop {
                let (id, _) = read_frame(&mut peer).expect("finish configuration");
                if id == 0x03 {
                    break;
                }
            }
            peer.write_all(&config_frame(0x03, &[]))
                .expect("finish ack");
        });

        assert!(run_config_exchange(
            &mut server,
            &mut rx,
            &cfg,
            None,
            &mut rate,
            &mut link,
            false
        ));
        peer_lane.join().expect("peer lane completes");
        assert_eq!(
            link.neo.expect("handshake ran").state,
            ConfigNeoState::Synced
        );
    }

    /// Even with 0 mods loaded, `run_config_exchange` unconditionally sends the
    /// NeoForge prologue (`minecraft:unregister`, `minecraft:register`,
    /// `neoforge:register`, ping 0) so NeoForge clients can complete
    /// `neoforge:frozen_registry*` sync, while a vanilla peer that answers
    /// ping 0 immediately skips the 250 ms prologue wait and finishes login.
    #[cfg(all(not(feature = "mod-suite"), not(feature = "neoforge-events")))]
    #[test]
    fn run_config_exchange_sends_neoforge_prologue_when_zero_mods() {
        let (mut server, mut peer) = loopback_pair();
        server
            .set_read_timeout(Some(Duration::from_millis(250)))
            .ok();
        peer.set_read_timeout(Some(Duration::from_secs(5))).ok();
        let mut link = ConfigLink::new(8);
        let mut rx = RxBuf::new(None);
        let mut rate = connection_limits::PacketRateLimit::new(Instant::now());

        let mut brand_pkt = Vec::new();
        write_varint(&mut brand_pkt, 0x01);
        write_str(&mut brand_pkt, "minecraft:brand");
        write_str(&mut brand_pkt, "megu");
        let mut known_packs_pkt = Vec::new();
        write_varint(&mut known_packs_pkt, 0x0e);
        write_varint(&mut known_packs_pkt, 0);
        let cfg = vec![(0x01_i64, brand_pkt), (0x0e_i64, known_packs_pkt)];

        let peer_lane = std::thread::spawn(move || {
            // Unconditional NeoForge prologue frames precede vanilla `minecraft:brand`.
            let (ch0, _) = read_custom_payload(&mut peer);
            assert_eq!(ch0, "minecraft:unregister");
            let (ch1, _) = read_custom_payload(&mut peer);
            assert_eq!(ch1, "minecraft:register");
            let (ch2, _) = read_custom_payload(&mut peer);
            assert_eq!(
                ch2,
                megu_proto::neoforge_negotiation::NEOFORGE_REGISTER_CHANNEL
            );
            let (ping_id, ping_body) = read_frame(&mut peer).expect("prologue ping");
            assert_eq!(ping_id, CONFIG_S2C_PING_ID);
            assert_eq!(ping_body, CONFIG_NEO_PING_ID.to_be_bytes());
            // Vanilla peer answers pong(0) without replying to `neoforge:register`.
            peer.write_all(&config_frame(0x05, &CONFIG_NEO_PING_ID.to_be_bytes()))
                .expect("vanilla pong");

            let (channel, _) = read_custom_payload(&mut peer);
            assert_eq!(channel, "minecraft:brand");
            let (megu_reg_channel, megu_reg_body) = read_custom_payload(&mut peer);
            assert_eq!(megu_reg_channel, "minecraft:register");
            let advertised = megu_proto::channel_router::decode_register_payload(&megu_reg_body)
                .expect("post-brand megu channel register payload decodes");
            assert!(
                advertised
                    .iter()
                    .any(|ch| ch == megu_proto::claims_wire::CHANNEL_MEGU_CLAIMS_V1),
                "post-brand minecraft:register must advertise megu:claims_v1: {advertised:?}"
            );
            let (id, _) = read_frame(&mut peer).expect("known packs");
            assert_eq!(id, CONFIG_S2C_SELECT_KNOWN_PACKS_767);
            peer.write_all(&config_frame(0x07, &[0]))
                .expect("known packs reply");
            let (id, _) = read_frame(&mut peer).expect("finish configuration");
            assert_eq!(id, 0x03);
            peer.write_all(&config_frame(0x03, &[]))
                .expect("finish ack");
        });

        let started = Instant::now();
        assert!(run_config_exchange(
            &mut server,
            &mut rx,
            &cfg,
            None,
            &mut rate,
            &mut link,
            false
        ));
        let elapsed = started.elapsed();
        peer_lane.join().expect("peer lane completes");
        assert_eq!(
            link.neo.expect("0-mod login arms NeoForge prologue").state,
            ConfigNeoState::Querying
        );
        assert!(
            elapsed < Duration::from_millis(CONFIG_NEO_PROLOGUE_WAIT_MS),
            "vanilla pong(0) must short-circuit the 250 ms NeoForge prologue wait (took {elapsed:?})"
        );
    }

    /// Real NeoForge and Fabric clients send `c:version`, `c:register`, and
    /// optional Fabric/mod config payloads during configuration; all must be
    /// tolerated without disconnecting the peer.
    #[test]
    fn config_neo_handle_payload_tolerates_common_and_fabric_channels() {
        let (mut server, mut peer) = loopback_pair();
        let (mut link, mut rx, mut rate) = linked(&mut server);

        let version_body = megu_proto::neoforge_negotiation::CommonVersionPayload::supported()
            .encode()
            .expect("common version encodes");
        let register_body = megu_proto::neoforge_negotiation::CommonRegisterPayload::new(
            megu_proto::neoforge_negotiation::ConnectionProtocol::Play,
            vec!["fabric:attachment_sync_v1".to_owned()],
        )
        .expect("common register validates")
        .encode()
        .expect("common register encodes");

        for (channel, payload) in [
            (
                megu_proto::neoforge_negotiation::COMMON_VERSION_CHANNEL,
                version_body,
            ),
            (
                megu_proto::neoforge_negotiation::COMMON_REGISTER_CHANNEL,
                register_body,
            ),
            ("fabric:attachment_sync_v1", vec![1, 2, 3]),
            ("fabric-networking-api-v1:ping", vec![]),
            ("somemod:optional_config", vec![0x42]),
        ] {
            peer.write_all(&config_frame(
                CONFIG_C2S_CUSTOM_PAYLOAD_ID,
                &custom_payload_body(channel, &payload),
            ))
            .expect("peer config payload");
            assert!(
                matches!(
                    config_next_frame(&mut server, &mut rx, None, &mut rate, &mut link),
                    ConfigPoll::Serviced
                ),
                "channel {channel} must be accepted without disconnecting"
            );
        }

        assert_eq!(
            link.neo
                .as_ref()
                .expect("handshake armed")
                .negotiation
                .common_version(),
            Some(1),
            "c:version must record the negotiated common networking version"
        );
    }

    /// Both leases are one code path in both builds; the magic one drops the
    /// session's caster state where a magic runtime exists.
    #[cfg(feature = "mod-suite")]
    #[test]
    fn magic_lease_removes_the_sessions_caster_state() {
        let _guard = crate::world_guard();
        let has_player = |uuid: [u8; 16]| {
            live_magic_state()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .players
                .contains_key(&uuid)
        };
        let uuid = [0x44; 16];
        live_mod_magic_set_attributes(uuid, lmb_magic::MagicAttributes::default())
            .expect("a caster entry is created on demand");
        assert!(has_player(uuid));
        drop(MagicPlayerLease::new(uuid));
        assert!(
            !has_player(uuid),
            "the lease owns the disconnected session's magic state"
        );
    }
}

/// The configuration-phase loader handshake, pinned at the layer that decides
/// the order: the prologue bodies, the frozen-registry frames and the two
/// negotiation outcomes. The codecs themselves are
/// `megu_proto::neoforge_negotiation`'s tests' subject.
#[cfg(test)]
mod config_neo_handshake_tests {
    use super::*;
    use megu_proto::channel_router::decode_register_payload;
    use megu_proto::neoforge_negotiation::{
        frozen_registry_sync_registrations, ConnectionProtocol, FrozenRegistryPayload,
        FrozenRegistrySyncStartPayload, ModdedNetworkPayload, ModdedNetworkQueryComponent,
        ModdedNetworkQueryGroup, ModdedNetworkQueryPayload, NeoForgeNegotiation, PacketFlow,
        BUILTIN_PRE_NEGOTIATION_CHANNELS, NEOFORGE_FROZEN_REGISTRY_CHANNEL,
        NEOFORGE_FROZEN_REGISTRY_SYNC_COMPLETED_CHANNEL,
        NEOFORGE_FROZEN_REGISTRY_SYNC_START_CHANNEL, NEOFORGE_REGISTER_CHANNEL,
    };

    /// One query component mirroring a registration's flow and optionality.
    fn component(
        id: &str,
        flow: Option<PacketFlow>,
        optional: bool,
    ) -> ModdedNetworkQueryComponent {
        let component = ModdedNetworkQueryComponent::new(id, "1");
        let component = match flow {
            Some(flow) => component.with_flow(flow),
            None => component,
        };
        component.optional(optional)
    }

    /// The trio a real NeoForge client advertises in its query answer.
    pub(super) fn neo_peer_components() -> Vec<ModdedNetworkQueryComponent> {
        frozen_registry_sync_registrations()
            .iter()
            .map(|registration| component(&registration.id, registration.flow, true))
            .collect()
    }

    /// `startConfiguration`'s four frames in order, with the two channel bodies
    /// decoding back to the exact upstream channel sets. Vanilla's
    /// `DinnerboneProtocolUtils` writer ends every name with a NUL; its reader
    /// accepts a list with no trailing NUL, which is the form this server writes.
    #[test]
    fn loader_prologue_announces_exactly_the_builtin_channels() {
        let frames = config_neo_prologue_frames().expect("the builtin bodies encode");
        assert_eq!(
            frames
                .iter()
                .map(|(channel, _)| *channel)
                .collect::<Vec<_>>(),
            vec![
                "minecraft:unregister",
                "minecraft:register",
                NEOFORGE_REGISTER_CHANNEL
            ]
        );
        assert_eq!(
            decode_register_payload(&frames[0].1).expect("a register-payload body"),
            CONFIG_NEO_INITIAL_UNREGISTER
                .iter()
                .map(|channel| (*channel).to_owned())
                .collect::<Vec<_>>(),
            "the prologue forgets the vanilla pair"
        );
        assert_eq!(
            decode_register_payload(&frames[1].1).expect("a register-payload body"),
            BUILTIN_PRE_NEGOTIATION_CHANNELS
                .iter()
                .map(|channel| (*channel).to_owned())
                .collect::<Vec<_>>(),
            "the prologue advertises NetworkRegistry.BUILTIN_PAYLOADS"
        );
        assert_eq!(
            ModdedNetworkQueryPayload::decode(&frames[2].1).expect("a query body"),
            ModdedNetworkQueryPayload::default(),
            "startConfiguration sends the query with an empty map"
        );
    }

    /// `SyncRegistries` order, and the snapshot states the protocol-767 item id
    /// space this server already encodes item stacks with — ids ascending from
    /// 0 with no gaps, every value a vanilla entry the client is guaranteed to
    /// know.
    #[test]
    fn frozen_sync_frames_publish_the_item_table_in_id_order() {
        let frames = config_neo_frozen_sync_frames();
        assert_eq!(
            frames
                .iter()
                .map(|(channel, _)| *channel)
                .collect::<Vec<_>>(),
            vec![
                NEOFORGE_FROZEN_REGISTRY_SYNC_START_CHANNEL,
                NEOFORGE_FROZEN_REGISTRY_CHANNEL,
                NEOFORGE_FROZEN_REGISTRY_SYNC_COMPLETED_CHANNEL
            ]
        );
        let start =
            FrozenRegistrySyncStartPayload::decode(&frames[0].1).expect("a sync-start body");
        assert_eq!(start.registries, vec!["minecraft:item".to_owned()]);
        let snapshot = FrozenRegistryPayload::decode(&frames[1].1).expect("a snapshot body");
        assert_eq!(snapshot.registry, start.registries[0]);
        assert!(snapshot.snapshot.aliases.is_empty());
        assert!(
            snapshot.snapshot.ids.len() > 1_000,
            "the item table is the whole vanilla space"
        );
        for (index, (id, name)) in snapshot.snapshot.ids.iter().enumerate() {
            assert_eq!(*id, index as i32, "ids ascend from zero without gaps");
            assert!(
                name.starts_with("minecraft:"),
                "a snapshot may only name entries a vanilla client has, not {name}"
            );
        }
        assert!(
            frames[2].1.is_empty(),
            "FrozenRegistrySyncCompletedPayload is a unit codec"
        );
    }

    /// A modded peer whose own mods register nothing mandatory is admitted: the
    /// optional channels this server does not implement drop out, the
    /// frozen-registry trio survives, and no channel becomes a failure.
    #[test]
    fn negotiation_admits_a_peer_whose_channels_are_all_optional() {
        let negotiation =
            NeoForgeNegotiation::new(frozen_registry_sync_registrations()).expect("valid table");
        let mut components = neo_peer_components();
        components.push(component("somemod:client_side_only", None, true));
        let query = ModdedNetworkQueryPayload {
            groups: vec![
                ModdedNetworkQueryGroup {
                    protocol: ConnectionProtocol::Configuration,
                    components,
                },
                ModdedNetworkQueryGroup {
                    protocol: ConnectionProtocol::Play,
                    components: vec![component(
                        "somemod:cosmetic",
                        Some(PacketFlow::Clientbound),
                        true,
                    )],
                },
            ],
        };
        let result = negotiation.negotiate(&query);
        assert!(result.is_accepted(), "{:?}", result.failure_reasons());
        assert_eq!(
            result.dropped_optional,
            vec![
                "somemod:client_side_only".to_owned(),
                "somemod:cosmetic".to_owned()
            ]
        );
        let configuration = result
            .setup
            .groups
            .iter()
            .find(|group| group.protocol == ConnectionProtocol::Configuration)
            .expect("the configuration group carries the trio");
        assert_eq!(
            configuration
                .channels
                .iter()
                .map(|channel| channel.id.as_str())
                .collect::<Vec<_>>(),
            vec![
                NEOFORGE_FROZEN_REGISTRY_CHANNEL,
                NEOFORGE_FROZEN_REGISTRY_SYNC_COMPLETED_CHANNEL,
                NEOFORGE_FROZEN_REGISTRY_SYNC_START_CHANNEL
            ]
        );
        assert!(
            result
                .setup
                .groups
                .iter()
                .all(|group| group.protocol != ConnectionProtocol::Play),
            "an empty protocol group is added by the seam, not by negotiation"
        );
    }

    /// The graceful-degradation half: a peer that requires a channel this server
    /// does not implement is refused, and the failure names the channel so the
    /// client's mismatch screen can.
    #[test]
    fn negotiation_rejects_a_peer_that_requires_a_missing_channel() {
        let negotiation =
            NeoForgeNegotiation::new(frozen_registry_sync_registrations()).expect("valid table");
        let query = ModdedNetworkQueryPayload {
            groups: vec![ModdedNetworkQueryGroup {
                protocol: ConnectionProtocol::Play,
                components: vec![component(
                    "create:contraptions",
                    Some(PacketFlow::Serverbound),
                    false,
                )],
            }],
        };
        let result = negotiation.negotiate(&query);
        assert!(!result.is_accepted());
        let reasons = result.failure_reasons();
        assert_eq!(
            reasons
                .iter()
                .map(|(id, _)| id.as_str())
                .collect::<Vec<_>>(),
            vec!["create:contraptions"],
            "the failure names the required channel"
        );
        assert!(result.setup.groups.is_empty());
        let failures = result
            .failures
            .expect("the failure payload is what goes back");
        assert_eq!(failures.failures.len(), 1);
        assert!(
            !failures.failures[0].reason_nbt.is_empty(),
            "each reason carries a component"
        );
    }

    /// `NetworkPayloadSetup.from(results)` names one group per protocol, so the
    /// seam adds the two empty groups a `neoforge:network` body carries, and the
    /// result re-decodes as the reference shape.
    #[test]
    fn setup_seeding_names_both_protocols() {
        let negotiation =
            NeoForgeNegotiation::new(frozen_registry_sync_registrations()).expect("valid table");
        let query = ModdedNetworkQueryPayload {
            groups: vec![ModdedNetworkQueryGroup {
                protocol: ConnectionProtocol::Configuration,
                components: neo_peer_components(),
            }],
        };
        let mut setup = negotiation.negotiate(&query).setup;
        config_neo_seed_setup_protocols(&mut setup);
        assert_eq!(
            setup
                .groups
                .iter()
                .map(|group| group.protocol)
                .collect::<Vec<_>>(),
            vec![ConnectionProtocol::Configuration, ConnectionProtocol::Play]
        );
        let body = setup.encode().expect("a setup body");
        // `NetworkPayloadSetup.STREAM_CODEC` writes groups by ascending protocol
        // id, so the decoded map is ordered PLAY then CONFIGURATION while the
        // seam appends the empty play group last.
        let decoded = ModdedNetworkPayload::decode(&body).expect("a setup body");
        assert_eq!(
            decoded
                .groups
                .iter()
                .map(|group| (group.protocol, group.channels.len()))
                .collect::<Vec<_>>(),
            vec![
                (ConnectionProtocol::Play, 0),
                (ConnectionProtocol::Configuration, 3)
            ],
            "both protocols are named and the play group is empty"
        );
        assert_eq!(
            decoded.groups[1]
                .channels
                .iter()
                .map(|channel| (channel.id.as_str(), channel.chosen_version.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (NEOFORGE_FROZEN_REGISTRY_CHANNEL, "1"),
                (NEOFORGE_FROZEN_REGISTRY_SYNC_COMPLETED_CHANNEL, "1"),
                (NEOFORGE_FROZEN_REGISTRY_SYNC_START_CHANNEL, "1"),
            ]
        );
    }

    /// The frozen-registry task is gated on the *negotiated* table, exactly as
    /// `NetworkRegistry.hasChannel` gates `configureEarlyTasks`: a peer that
    /// never advertised the trio must not be sent payloads it would refuse.
    #[test]
    fn frozen_sync_requires_the_negotiated_trio() {
        assert!(!config_neo_setup_speaks_frozen_sync(
            &ModdedNetworkPayload::default()
        ));
        let mut setup = ModdedNetworkPayload {
            groups: vec![megu_proto::neoforge_negotiation::ModdedNetworkSetupGroup {
                protocol: ConnectionProtocol::Configuration,
                channels: vec![megu_proto::neoforge_negotiation::NetworkChannelEntry {
                    id: NEOFORGE_FROZEN_REGISTRY_CHANNEL.to_owned(),
                    chosen_version: "1".to_owned(),
                }],
            }],
        };
        assert!(
            !config_neo_setup_speaks_frozen_sync(&setup),
            "two of three channels is not the gate"
        );
        let negotiation =
            NeoForgeNegotiation::new(frozen_registry_sync_registrations()).expect("valid table");
        setup = negotiation
            .negotiate(&ModdedNetworkQueryPayload {
                groups: vec![ModdedNetworkQueryGroup {
                    protocol: ConnectionProtocol::Configuration,
                    components: neo_peer_components(),
                }],
            })
            .setup;
        assert!(config_neo_setup_speaks_frozen_sync(&setup));
    }

    /// Additional registered custom/modded registries are included after
    /// `minecraft:item` in `FrozenRegistrySyncStartPayload` and as matching
    /// `neoforge:frozen_registry` frames, while duplicate `minecraft:item`
    /// entries are skipped.
    #[test]
    fn frozen_sync_frames_include_additional_custom_registries() {
        let mut custom_ids = std::collections::BTreeMap::new();
        custom_ids.insert(0, "mymod:fireball".to_owned());
        custom_ids.insert(1, "mymod:frostbolt".to_owned());
        let extra = vec![
            (
                "minecraft:item".to_owned(),
                megu_proto::neoforge_negotiation::RegistrySnapshot::default(),
            ),
            (
                "mymod:spells".to_owned(),
                megu_proto::neoforge_negotiation::RegistrySnapshot {
                    ids: custom_ids.clone(),
                    aliases: std::collections::BTreeMap::new(),
                },
            ),
        ];
        let frames = config_neo_frozen_sync_frames_from(&extra);
        assert_eq!(
            frames
                .iter()
                .map(|(channel, _)| *channel)
                .collect::<Vec<_>>(),
            vec![
                NEOFORGE_FROZEN_REGISTRY_SYNC_START_CHANNEL,
                NEOFORGE_FROZEN_REGISTRY_CHANNEL,
                NEOFORGE_FROZEN_REGISTRY_CHANNEL,
                NEOFORGE_FROZEN_REGISTRY_SYNC_COMPLETED_CHANNEL,
            ]
        );
        let start =
            FrozenRegistrySyncStartPayload::decode(&frames[0].1).expect("a sync-start body");
        assert_eq!(
            start.registries,
            vec!["minecraft:item".to_owned(), "mymod:spells".to_owned()]
        );
        let item_snapshot = FrozenRegistryPayload::decode(&frames[1].1).expect("item snapshot");
        assert_eq!(item_snapshot.registry, "minecraft:item");
        let custom_snapshot = FrozenRegistryPayload::decode(&frames[2].1).expect("custom snapshot");
        assert_eq!(custom_snapshot.registry, "mymod:spells");
        assert_eq!(custom_snapshot.snapshot.ids, custom_ids);
        assert!(frames[3].1.is_empty());
    }

    /// A build with no JVM declares the frozen-registry trio plus the NeoForge
    /// 21.1.172 built-in Configuration channels, so the handshake runs on a
    /// plain server too.
    #[cfg(not(feature = "mod-suite"))]
    #[test]
    fn local_table_is_the_frozen_registry_trio_without_a_jvm() {
        let mut table = config_neo_local_table();
        let mut expected = megu_proto::neoforge_negotiation::frozen_registry_sync_registrations();
        expected.extend(megu_proto::neoforge_negotiation::neoforge_builtin_config_registrations());
        assert_eq!(table.len(), expected.len());
        assert_eq!(table.len(), 10);
        assert_eq!(std::mem::take(&mut table), expected);
        assert!(config_neo_begin().is_some());
    }
}

#[cfg(test)]
mod w25_v767_protocol_tests {
    use super::*;

    fn decode_utf16be(bytes: &[u8]) -> String {
        let (chunks, _) = bytes.as_chunks::<2>();
        let units: Vec<u16> = chunks.iter().map(|&c| u16::from_be_bytes(c)).collect();
        String::from_utf16_lossy(&units)
    }

    #[test]
    fn legacy_server_list_ping_encodes_beta_and_modern_utf16be_replies() {
        let beta = encode_legacy_server_list_ping_reply("megu", 2, 20, false);
        assert_eq!(beta[0], 0xff);
        let beta_len = u16::from_be_bytes([beta[1], beta[2]]) as usize;
        assert_eq!(beta.len(), 3 + beta_len * 2);
        assert_eq!(decode_utf16be(&beta[3..]), "megu\u{00a7}2\u{00a7}20");

        let modern = encode_legacy_server_list_ping_reply("megu", 3, 20, true);
        assert_eq!(modern[0], 0xff);
        let modern_len = u16::from_be_bytes([modern[1], modern[2]]) as usize;
        assert_eq!(modern.len(), 3 + modern_len * 2);
        assert_eq!(
            decode_utf16be(&modern[3..]),
            "\u{00a7}1\x00127\x001.21.1\x00megu\x003\x0020"
        );
    }

    #[test]
    fn config_transfer_target_parser_validates_host_and_port() {
        assert_eq!(
            parse_config_transfer_target("play.example.org:25565"),
            Some(("play.example.org", 25565))
        );
        assert_eq!(parse_config_transfer_target("bad:0"), None);
        assert_eq!(parse_config_transfer_target(":25565"), None);
        assert_eq!(parse_config_transfer_target("no_port"), None);
    }
}
