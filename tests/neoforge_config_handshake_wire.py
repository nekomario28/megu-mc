#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""NeoForge loader handshake in the protocol-767 configuration phase.

A NeoForge 21.1 client admitted by a plain server needs four things before
vanilla's `brand` frame reaches it, or it disconnects itself with
`neoforge.network.negotiation.failure.vanilla.server.not_supported` as soon as
one installed mod registered a required channel:

1. `minecraft:unregister`  (configuration `0x01` custom payload),
2. `minecraft:register`    (the `NetworkRegistry.BUILTIN_PAYLOADS` key set),
3. `neoforge:register`     (the query, with an *empty* protocol map),
4. `ping` id 0             (configuration `0x05`).

The client answers the query with its own `neoforge:register` (serverbound
`0x02`), the server negotiates and answers `neoforge:network` with the accepted
setup, then runs the early frozen-registry task
(`neoforge:frozen_registry_sync_start` → `neoforge:frozen_registry` →
`neoforge:frozen_registry_sync_completed`) before vanilla's registry data, and
waits for the client's own completion answer.

Two cases, both driven over a real socket:

* `admitted`  — a modded peer whose channels are all optional is negotiated in,
                receives the setup, completes the frozen-registry task, and
                reaches play.
* `rejected`  — a peer that requires a mod channel this server does not provide
                gets `neoforge:modded_network_setup_failed` and a
                configuration-phase disconnect (`0x02`, NBT component).

Usage: python3 tests/neoforge_config_handshake_wire.py [server_binary]

Wire citations (NeoForge 21.1.172 pinned sources / 21.1.219 userdev patch in
`compat/neoforge-events/dependencies.json`'s environment):

* `NetworkRegistry` — `initializeNeoForgeConnection`, `getInitialListeningChannels`,
  `getInitialServerUnregisterChannels`, `onConfigurationFinished`.
* `ServerConfigurationPacketListenerImpl.java.patch` — the four-frame prologue
  and the pong gate; `handleCustomPayload` answering the query.
* `payload/ModdedNetworkQueryPayload` (id `neoforge:register`,
  `Map<ConnectionProtocol, Set<ModdedNetworkQueryComponent>>`),
  `payload/ModdedNetworkPayload` (`neoforge:network`),
  `payload/ModdedNetworkSetupFailedPayload` (`neoforge:modded_network_setup_failed`),
  `payload/FrozenRegistry*`, `registries/RegistrySnapshot`,
  `configuration/SyncRegistries`, `payload/DinnerboneProtocolUtils`.
"""

import socket
import struct
import sys
from pathlib import Path

from protocol767 import (
    ContractFailure,
    Reader,
    frame_packet,
    local_server,
    recv_exact,
    recv_vint,
    require,
    settings,
    string,
    unframe_packet,
    vint,
)

# Configuration phase packet ids, protocol 767.
CFG_S2C_CUSTOM_PAYLOAD = 0x01
CFG_S2C_DISCONNECT = 0x02
CFG_S2C_FINISH = 0x03
CFG_S2C_PING = 0x05
CFG_S2C_REGISTRY_DATA = 0x07
CFG_S2C_UPDATE_ENABLED_FEATURES = 0x0C
CFG_S2C_UPDATE_TAGS = 0x0D
CFG_S2C_SELECT_KNOWN_PACKS = 0x0E
CFG_C2S_CLIENT_INFORMATION = 0x00
CFG_C2S_CUSTOM_PAYLOAD = 0x02
CFG_C2S_FINISH = 0x03
CFG_C2S_SELECT_KNOWN_PACKS = 0x07

# NeoForge channel names, from the payload records' `ResourceLocation`.
CH_UNREGISTER = "minecraft:unregister"
CH_REGISTER = "minecraft:register"
CH_QUERY = "neoforge:register"
CH_SETUP = "neoforge:network"
CH_SETUP_FAILED = "neoforge:modded_network_setup_failed"
CH_SYNC_START = "neoforge:frozen_registry_sync_start"
CH_FROZEN_REGISTRY = "neoforge:frozen_registry"
CH_SYNC_COMPLETED = "neoforge:frozen_registry_sync_completed"

# `NetworkRegistry.BUILTIN_PAYLOADS`: the channels the prologue advertises.
BUILTIN_CHANNELS = [
    CH_REGISTER,
    CH_UNREGISTER,
    "c:version",
    "c:register",
    CH_QUERY,
    CH_SETUP,
    CH_SETUP_FAILED,
]

# `ConnectionProtocol` ordinals (HANDSHAKING, PLAY, STATUS, LOGIN, CONFIGURATION).
PROTOCOL_PLAY = 1
PROTOCOL_CONFIGURATION = 4
# `PacketFlow` ordinals: SERVERBOUND 0, CLIENTBOUND 1.
FLOW_SERVERBOUND = 0
FLOW_CLIENTBOUND = 1

# The `neoforge:frozen_registry*` registrations `NetworkInitialization` declares
# with `registrar("1").optional()`: two `configurationToClient`, one
# `configurationBidirectional` (no flow). A server that runs the task must match
# them or the client refuses the payloads as an unaccepted channel.
FROZEN_REGISTRY_COMPONENTS = [
    (CH_SYNC_START, "1", FLOW_CLIENTBOUND, True),
    (CH_FROZEN_REGISTRY, "1", FLOW_CLIENTBOUND, True),
    (CH_SYNC_COMPLETED, "1", None, True),
]


def read_frame(sock, threshold, timeout=15.0):
    """One configuration/session frame: `(packet id, body bytes)`."""
    sock.settimeout(timeout)
    length = recv_vint(sock)
    raw = unframe_packet(recv_exact(sock, length), threshold)
    reader = Reader(raw)
    pid = reader.varint()
    return pid, raw[reader.pos:]


def custom_payload(body):
    """`(channel, payload)` of a configuration `0x01`/`0x02` custom payload."""
    reader = Reader(body)
    return reader.string(), body[reader.pos:]


def query_body(components):
    """`neoforge:register` — `Map<ConnectionProtocol, Set<Component>>`."""
    groups = {}
    for protocol, channel, version, flow, optional in components:
        groups.setdefault(protocol, []).append((channel, version, flow, optional))
    body = bytearray(vint(len(groups)))
    for protocol in sorted(groups):
        entries = sorted(groups[protocol])
        body += vint(protocol)
        body += vint(len(entries))
        for channel, version, flow, optional in entries:
            body += string(channel)
            body += string(version)
            if flow is None:
                body += b"\x00"
            else:
                body += b"\x01" + vint(flow)
            body += b"\x01" if optional else b"\x00"
    return bytes(body)


def decode_setup(body):
    """`neoforge:network` — `Map<ConnectionProtocol, Map<RL, NetworkChannel>>`.

    `NetworkChannel(ResourceLocation id, String chosenVersion)` writes the
    version as a plain UTF-8 string (not an `Optional`), unlike the query's
    component record.
    """
    reader = Reader(body)
    groups = {}
    for _ in range(reader.varint()):
        protocol = reader.varint()
        channels = {}
        for _ in range(reader.varint()):
            channel = reader.string()
            channels[channel] = reader.string()
        groups[protocol] = channels
    require(reader.pos == len(body), "setup-trailing-bytes")
    return groups


def decode_sync_start(body):
    reader = Reader(body)
    registries = [reader.string() for _ in range(reader.varint())]
    require(reader.pos == len(body), "sync-start-trailing-bytes")
    return registries


def decode_snapshot(body):
    """`neoforge:frozen_registry`: registry name then `RegistrySnapshot`."""
    reader = Reader(body)
    registry = reader.string()
    ids = {}
    for _ in range(reader.varint()):
        entry_id = reader.varint()
        ids[entry_id] = reader.string()
    aliases = {}
    for _ in range(reader.varint()):
        aliases[reader.string()] = reader.string()
    require(reader.pos == len(body), "snapshot-trailing-bytes")
    return registry, ids, aliases


def decode_disconnect(body):
    """Configuration `0x02`: a network-NBT chat component, not a JSON string."""
    require(body, "disconnect-without-component")
    # `chat_nbt` writes one complete anonymous NBT tag; the first byte is the tag
    # type (string 0x08 or compound 0x0a).
    require(body[0] in (0x08, 0x0A), f"disconnect-tag-{body[0]}")
    return body


class HandshakeClient:
    """Minimal configuration-phase client that speaks the loader handshake."""

    def __init__(self, game, name):
        self.socket = socket.create_connection(("127.0.0.1", game), timeout=15)
        self.threshold = -1
        self.name = name
        self.seen = []

    def __enter__(self):
        return self

    def __exit__(self, *args):
        self.socket.close()

    def send(self, pid, body=b""):
        self.socket.sendall(frame_packet(vint(pid) + body, self.threshold))

    def login(self):
        uid = bytearray((self.name.encode() * 16)[:16])
        self.send(0, vint(767) + string("localhost") + struct.pack(">H", 25565) + vint(2))
        self.send(0, string(self.name) + bytes(uid))
        pid, body = read_frame(self.socket, self.threshold)
        if pid == 0x03:
            self.threshold = Reader(body).varint()
            pid, body = read_frame(self.socket, self.threshold)
        require(pid == 0x02, "login-success")
        self.send(0x03)  # login acknowledged → the configuration phase opens

    def read_until(self, wanted):
        """Read frames until `wanted(pid, body)` accepts one, recording the rest."""
        while True:
            pid, body = read_frame(self.socket, self.threshold)
            self.seen.append((pid, body))
            if wanted(pid, body):
                return pid, body

    def seen_ids(self):
        return [pid for pid, _ in self.seen]


def assert_prologue(client):
    """The four prologue frames, in order, ahead of vanilla's `brand`."""
    pid, body = client.read_until(lambda pid, _: pid == CFG_S2C_CUSTOM_PAYLOAD)
    channel, payload = custom_payload(body)
    require(channel == CH_UNREGISTER, f"prologue-first-{channel}")
    require(
        payload.split(b"\x00") == [CH_REGISTER.encode(), CH_UNREGISTER.encode()],
        f"unregister-channels-{payload!r}",
    )

    pid, body = client.read_until(lambda pid, _: pid == CFG_S2C_CUSTOM_PAYLOAD)
    channel, payload = custom_payload(body)
    require(channel == CH_REGISTER, f"prologue-second-{channel}")
    require(
        payload.split(b"\x00") == [c.encode() for c in BUILTIN_CHANNELS],
        f"register-channels-{payload!r}",
    )

    pid, body = client.read_until(lambda pid, _: pid == CFG_S2C_CUSTOM_PAYLOAD)
    channel, payload = custom_payload(body)
    require(channel == CH_QUERY, f"prologue-third-{channel}")
    require(payload == b"\x00", f"query-must-be-an-empty-map-{payload!r}")

    pid, body = client.read_until(lambda pid, _: pid == CFG_S2C_PING)
    require(
        int.from_bytes(body, "big") == 0,
        f"prologue-ping-id-must-be-0-{int.from_bytes(body, 'big')}",
    )


def case_admitted(binary, root):
    """A modded peer with no required channels is negotiated in and reaches play."""
    with local_server(binary, root) as game, HandshakeClient(game, "NeoPeer") as client:
        client.login()
        assert_prologue(client)

        # The client's answer: its own optional channels plus the trio it really
        # registers, in both phases, exactly as `onNetworkQuery` sends them.
        query = query_body(
            [(PROTOCOL_CONFIGURATION, channel, version, flow, optional)
             for channel, version, flow, optional in FROZEN_REGISTRY_COMPONENTS]
            + [
                (PROTOCOL_CONFIGURATION, "somemod:client_side_only", "1", None, True),
                (PROTOCOL_PLAY, "somemod:cosmetic", "1", FLOW_CLIENTBOUND, True),
            ]
        )
        client.send(CFG_C2S_CUSTOM_PAYLOAD, string(CH_QUERY) + query)

        # `initializeNeoForgeConnection` answers with the setup …
        pid, body = client.read_until(
            lambda pid, body: pid == CFG_S2C_CUSTOM_PAYLOAD
            and custom_payload(body)[0] == CH_SETUP
        )
        setup = decode_setup(custom_payload(body)[1])
        require(PROTOCOL_CONFIGURATION in setup, "setup-lacks-configuration-group")
        require(
            set(setup[PROTOCOL_CONFIGURATION]) == {CH_SYNC_START, CH_FROZEN_REGISTRY, CH_SYNC_COMPLETED},
            f"setup-configuration-channels-{sorted(setup[PROTOCOL_CONFIGURATION])}",
        )
        require(
            PROTOCOL_PLAY in setup and setup[PROTOCOL_PLAY] == {},
            "setup-must-name-the-play-protocol",
        )
        for channel, version in setup[PROTOCOL_CONFIGURATION].items():
            require(version == "1", f"negotiated-version-{channel}-{version}")

        # … then re-registers the initial listening set for the peer.
        pid, body = client.read_until(
            lambda pid, body: pid == CFG_S2C_CUSTOM_PAYLOAD
            and custom_payload(body)[0] == CH_REGISTER
        )
        channels = custom_payload(body)[1].split(b"\x00")
        require(
            [c.encode() for c in BUILTIN_CHANNELS] == channels[: len(BUILTIN_CHANNELS)],
            f"post-setup-register-{channels[:len(BUILTIN_CHANNELS)]!r}",
        )
        require(CH_SYNC_COMPLETED.encode() in channels, "post-setup-register-lacks-sync")

        # The early frozen-registry task: start, one snapshot, completed — all
        # ahead of the known-packs offer, which is where
        # `configureEarlyTasks` queues `SyncRegistries`.
        pid, body = client.read_until(
            lambda pid, body: pid == CFG_S2C_CUSTOM_PAYLOAD
            and custom_payload(body)[0] == CH_SYNC_START
        )
        registries = decode_sync_start(custom_payload(body)[1])
        require(registries == ["minecraft:item"], f"sync-start-registries-{registries}")

        pid, body = client.read_until(
            lambda pid, body: pid == CFG_S2C_CUSTOM_PAYLOAD
            and custom_payload(body)[0] == CH_FROZEN_REGISTRY
        )
        registry, ids, aliases = decode_snapshot(custom_payload(body)[1])
        require(registry == registries[0], f"snapshot-registry-{registry}")
        require(aliases == {}, f"snapshot-aliases-{aliases}")
        require(len(ids) > 1000, f"snapshot-too-small-{len(ids)}")
        require(
            sorted(ids) == list(range(len(ids))),
            "snapshot ids must be the contiguous protocol-767 item space",
        )
        require(
            all(name.startswith("minecraft:") for name in ids.values()),
            "a frozen snapshot may only name entries a vanilla client has",
        )

        pid, body = client.read_until(
            lambda pid, body: pid == CFG_S2C_CUSTOM_PAYLOAD
            and custom_payload(body)[0] == CH_SYNC_COMPLETED
        )
        require(custom_payload(body)[1] == b"", "sync-completed-must-be-a-unit-payload")
        require(
            CFG_S2C_SELECT_KNOWN_PACKS not in client.seen_ids(),
            "the frozen registry task runs before the known-packs offer",
        )

        # The client applies the snapshot and answers the completion.
        client.send(CFG_C2S_CUSTOM_PAYLOAD, string(CH_SYNC_COMPLETED))

        # Vanilla's own registry sync and the finish still follow, in order.
        client.read_until(lambda pid, _: pid == CFG_S2C_SELECT_KNOWN_PACKS)
        client.send(CFG_C2S_CLIENT_INFORMATION, settings(2))
        client.send(CFG_C2S_SELECT_KNOWN_PACKS, vint(0))
        client.read_until(lambda pid, _: pid == CFG_S2C_REGISTRY_DATA)
        client.read_until(lambda pid, _: pid == CFG_S2C_UPDATE_TAGS)
        require(
            client.seen_ids().index(CFG_S2C_REGISTRY_DATA)
            < client.seen_ids().index(CFG_S2C_UPDATE_TAGS),
            "registry data precedes update_tags",
        )
        client.read_until(lambda pid, _: pid == CFG_S2C_FINISH)
        client.send(CFG_C2S_FINISH)
        # Join Game (`0x2b`) is the proof the phase closed.
        client.read_until(lambda pid, _: pid == 0x2B)


def case_rejected(binary, root):
    """A peer that requires a channel this server lacks is refused, not stalled."""
    with local_server(binary, root) as game, HandshakeClient(game, "NeoRequires") as client:
        client.login()
        assert_prologue(client)

        query = query_body(
            [(PROTOCOL_CONFIGURATION, channel, version, flow, optional)
             for channel, version, flow, optional in FROZEN_REGISTRY_COMPONENTS]
            + [(PROTOCOL_PLAY, "create:contraptions", "1", FLOW_SERVERBOUND, False)]
        )
        client.send(CFG_C2S_CUSTOM_PAYLOAD, string(CH_QUERY) + query)

        # `ModdedNetworkSetupFailedPayload`: `Map<ResourceLocation, Component>`.
        pid, body = client.read_until(
            lambda pid, body: pid == CFG_S2C_CUSTOM_PAYLOAD
            and custom_payload(body)[0] == CH_SETUP_FAILED
        )
        payload = custom_payload(body)[1]
        reader = Reader(payload)
        reasons = {}
        for _ in range(reader.varint()):
            channel = reader.string()
            require(reader.number("B") in (0x08, 0x0A), f"failure-reason-tag-{channel}")
            reasons[channel] = True
        require(
            "create:contraptions" in reasons,
            f"failure-must-name-the-required-channel-{sorted(reasons)}",
        )

        # Then the configuration-phase disconnect the client renders.
        pid, body = client.read_until(lambda pid, _: pid == CFG_S2C_DISCONNECT)
        decode_disconnect(body)
        # And the socket ends rather than stalling the login thread.
        try:
            rest = client.socket.recv(1)
        except socket.timeout as err:
            raise ContractFailure("rejection-must-close-the-socket") from err
        require(rest == b"", f"rejection-trailing-bytes-{rest!r}")

        require(
            not any(p == CFG_S2C_FINISH for p, _ in client.seen),
            "a rejected peer must never see finish_configuration",
        )


def main():
    binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug/megu").resolve()
    case_admitted(binary, None)
    print("neoforge config handshake: admitted case PASS")
    case_rejected(binary, None)
    print("neoforge config handshake: rejected case PASS")
    print("neoforge config handshake: PASS")


if __name__ == "__main__":
    main()
