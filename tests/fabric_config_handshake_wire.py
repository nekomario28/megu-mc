#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Fabric 1.21.1 configuration-phase handshake over protocol 767.

A Fabric 1.21.1 client (Fabric Loader + Fabric Networking API v1 + Common
Networking `c:*`) does not reply to `neoforge:register`. Instead, during the
configuration phase it:

1. Receives the server's four-frame configuration prologue
   (`minecraft:unregister`, `minecraft:register`, `neoforge:register`,
   `ping` id 0),
2. Sends `minecraft:brand` (`"fabric"`), `minecraft:register` with its
   Fabric/common channels (`c:version`, `c:register`, `fabric:registry/sync`,
   `fabric-networking-api-v1:early_registration`), `c:version`, `c:register`,
   and optional `fabric:*` payloads,
3. Answers `pong(0)` (`0x04`) to clear the prologue barrier cleanly,
4. Completes vanilla configuration (`select_known_packs` -> `registry_data` ->
   `update_tags` -> `finish_configuration`) and enters Play (`0x2B`).

Two cases, both driven over a real socket:

* `standard`  — a Fabric 1.21.1 peer sends `fabric` brand, `minecraft:register`,
                `c:version`, `c:register`, an optional `fabric:*` payload, and
                `pong(0)`; no NeoForge setup or frozen-registry packets are
                sent, and the peer reaches Play (`0x2B`).
* `tolerant`  — a Fabric peer sending malformed `c:version`/`c:register` and an
                unnegotiated optional channel is tolerated (not disconnected)
                and still reaches Play (`0x2B`).

Usage: python3 tests/fabric_config_handshake_wire.py [server_binary]
"""

import socket
import struct
import sys
from pathlib import Path

from protocol767 import (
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
CFG_S2C_UPDATE_TAGS = 0x0D
CFG_S2C_SELECT_KNOWN_PACKS = 0x0E
CFG_C2S_CLIENT_INFORMATION = 0x00
CFG_C2S_CUSTOM_PAYLOAD = 0x02
CFG_C2S_FINISH = 0x03
CFG_C2S_PONG = 0x04
CFG_C2S_SELECT_KNOWN_PACKS = 0x07
PLAY_S2C_JOIN_GAME = 0x2B

# Channel names.
CH_BRAND = "minecraft:brand"
CH_UNREGISTER = "minecraft:unregister"
CH_REGISTER = "minecraft:register"
CH_COMMON_VERSION = "c:version"
CH_COMMON_REGISTER = "c:register"
CH_NEO_QUERY = "neoforge:register"
CH_NEO_SETUP = "neoforge:network"
CH_NEO_SYNC_START = "neoforge:frozen_registry_sync_start"
CH_FABRIC_REGISTRY_SYNC = "fabric:registry/sync"
CH_FABRIC_EARLY_REG = "fabric-networking-api-v1:early_registration"
CH_FABRIC_ATTACHMENTS = "fabric:attachment_sync"

BUILTIN_CHANNELS = [
    CH_REGISTER,
    CH_UNREGISTER,
    CH_COMMON_VERSION,
    CH_COMMON_REGISTER,
    CH_NEO_QUERY,
    CH_NEO_SETUP,
    "neoforge:modded_network_setup_failed",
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


def encode_register(channels):
    """`DinnerboneProtocolUtils` NUL-separated channel list."""
    return b"\x00".join(ch.encode("utf-8") for ch in channels)


def encode_common_version(versions):
    """`c:version` — `CommonVersionPayload`: VarInt count + VarInt versions."""
    out = bytearray(vint(len(versions)))
    for ver in versions:
        out += vint(ver)
    return bytes(out)


def encode_common_register(version, protocol_name, channels):
    """`c:register` — `CommonRegisterPayload`: version | protocol | channels."""
    ordered = sorted(channels)
    out = bytearray(vint(version))
    out += string(protocol_name)
    out += vint(len(ordered))
    for ch in ordered:
        out += string(ch)
    return bytes(out)


class FabricHandshakeClient:
    """Minimal protocol-767 client speaking Fabric 1.21.1 configuration."""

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

    def send_payload(self, channel, payload=b""):
        self.send(CFG_C2S_CUSTOM_PAYLOAD, string(channel) + payload)

    def login(self):
        uid = bytearray((self.name.encode() * 16)[:16])
        self.send(0, vint(767) + string("localhost") + struct.pack(">H", 25565) + vint(2))
        self.send(0, string(self.name) + bytes(uid))
        pid, body = read_frame(self.socket, self.threshold)
        if pid == 0x03:
            self.threshold = Reader(body).varint()
            pid, body = read_frame(self.socket, self.threshold)
        require(pid == 0x02, "login-success")
        self.send(0x03)  # login acknowledged -> configuration phase opens

    def read_until(self, wanted):
        """Read frames until `wanted(pid, body)` accepts one, recording the rest."""
        while True:
            pid, body = read_frame(self.socket, self.threshold)
            self.seen.append((pid, body))
            require(pid != CFG_S2C_DISCONNECT, "unexpected-config-disconnect")
            if wanted(pid, body):
                return pid, body

    def seen_ids(self):
        return [pid for pid, _ in self.seen]

    def seen_channels(self):
        channels = []
        for pid, body in self.seen:
            if pid == CFG_S2C_CUSTOM_PAYLOAD:
                channels.append(custom_payload(body)[0])
        return channels


def assert_prologue(client):
    """Verify the configuration prologue (4-frame NeoForge prologue when mods are
    active, or plain vanilla `minecraft:brand` when 0 mods are loaded).
    Returns True if the NeoForge prologue (with ping 0) was sent."""
    _, body = client.read_until(lambda pid, _: pid == CFG_S2C_CUSTOM_PAYLOAD)
    channel, payload = custom_payload(body)
    if channel == CH_BRAND:
        return False
    require(channel == CH_UNREGISTER, f"prologue-first-{channel}")
    require(
        payload.split(b"\x00") == [CH_REGISTER.encode(), CH_UNREGISTER.encode()],
        f"unregister-channels-{payload!r}",
    )

    _, body = client.read_until(lambda pid, _: pid == CFG_S2C_CUSTOM_PAYLOAD)
    channel, payload = custom_payload(body)
    require(channel == CH_REGISTER, f"prologue-second-{channel}")
    require(
        payload.split(b"\x00") == [c.encode() for c in BUILTIN_CHANNELS],
        f"register-channels-{payload!r}",
    )

    _, body = client.read_until(lambda pid, _: pid == CFG_S2C_CUSTOM_PAYLOAD)
    channel, payload = custom_payload(body)
    require(channel == CH_NEO_QUERY, f"prologue-third-{channel}")
    require(payload == b"\x00", f"query-must-be-an-empty-map-{payload!r}")

    _, body = client.read_until(lambda pid, _: pid == CFG_S2C_PING)
    require(
        int.from_bytes(body, "big") == 0,
        f"prologue-ping-id-must-be-0-{int.from_bytes(body, 'big')}",
    )
    return True


def finish_vanilla_configuration(client):
    """Complete vanilla configuration packets and verify Play Join Game."""
    client.read_until(lambda pid, _: pid == CFG_S2C_SELECT_KNOWN_PACKS)
    client.send(CFG_C2S_CLIENT_INFORMATION, settings(2))
    client.send(CFG_C2S_SELECT_KNOWN_PACKS, vint(0))
    client.read_until(lambda pid, _: pid == CFG_S2C_REGISTRY_DATA)
    client.read_until(lambda pid, _: pid == CFG_S2C_UPDATE_TAGS)
    require(
        client.seen_ids().index(CFG_S2C_REGISTRY_DATA)
        < client.seen_ids().index(CFG_S2C_UPDATE_TAGS),
        "registry-data-precedes-update-tags",
    )
    client.read_until(lambda pid, _: pid == CFG_S2C_FINISH)
    # A Fabric peer that never answered `neoforge:register` must never receive
    # NeoForge network setup or frozen-registry payloads.
    channels = client.seen_channels()
    require(CH_NEO_SETUP not in channels, "fabric-peer-must-not-receive-neoforge-setup")
    require(
        CH_NEO_SYNC_START not in channels,
        "fabric-peer-must-not-receive-neoforge-frozen-registry",
    )
    client.send(CFG_C2S_FINISH)
    client.read_until(lambda pid, _: pid == PLAY_S2C_JOIN_GAME)


def case_fabric_standard(binary, root):
    """Standard Fabric 1.21.1 peer completes configuration and reaches Play."""
    with local_server(binary, root) as game, FabricHandshakeClient(game, "FabricPeer") as client:
        client.login()
        had_prologue = assert_prologue(client)

        client.send_payload(CH_BRAND, string("fabric"))
        client.send_payload(
            CH_REGISTER,
            encode_register([
                CH_COMMON_VERSION,
                CH_COMMON_REGISTER,
                CH_FABRIC_REGISTRY_SYNC,
                CH_FABRIC_EARLY_REG,
            ]),
        )
        client.send_payload(CH_COMMON_VERSION, encode_common_version([1]))
        client.send_payload(
            CH_COMMON_REGISTER,
            encode_common_register(1, "configuration", [CH_FABRIC_REGISTRY_SYNC]),
        )
        client.send_payload(CH_FABRIC_ATTACHMENTS, b"")
        if had_prologue:
            client.send(CFG_C2S_PONG, struct.pack(">i", 0))

        finish_vanilla_configuration(client)


def case_fabric_malformed_common_payload_tolerated(binary, root):
    """Malformed optional `c:version`/`c:register` and unknown channels do not disconnect."""
    with local_server(binary, root) as game, FabricHandshakeClient(game, "FabricLax") as client:
        client.login()
        had_prologue = assert_prologue(client)

        client.send_payload(CH_BRAND, string("fabric"))
        # Malformed `c:version` (declared 2 entries, truncated after 1).
        client.send_payload(CH_COMMON_VERSION, vint(2) + vint(1))
        # Malformed `c:register` (unknown protocol name).
        client.send_payload(CH_COMMON_REGISTER, vint(1) + string("bogus") + vint(0))
        # Unknown optional non-minecraft channel.
        client.send_payload("somemod:optional_cfg", b"\x01\x02")
        if had_prologue:
            client.send(CFG_C2S_PONG, struct.pack(">i", 0))

        finish_vanilla_configuration(client)


def main():
    binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug/megu").resolve()
    case_fabric_standard(binary, None)
    print("fabric config handshake: standard case PASS")
    case_fabric_malformed_common_payload_tolerated(binary, None)
    print("fabric config handshake: malformed-common-tolerant case PASS")
    print("fabric config handshake: PASS")


if __name__ == "__main__":
    main()
