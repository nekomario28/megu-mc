#!/usr/bin/env python3
"""live_vanilla_diff.py -- live dual-server Protocol 767 differential runner.

Boots the SAME world configuration on TWO servers side by side and compares
what each one puts on the wire:

  * reference -- an official 1.21.1 Mojang bundler `server.jar`, launched as
    `java -Xmx1G -jar <jar> nogui` inside a throwaway directory; or an already
    running server attached with --vanilla-endpoint.
  * candidate -- Megu's server binary; or an already running server attached
    with --megu-endpoint.

Both boot inside their own `tempfile.TemporaryDirectory` with the identical
`server.properties` body (the ephemeral `server-port` is the only differing
line), `online-mode=false`, loopback `server-ip=127.0.0.1`, an explicit
`level-seed` and the same `level-type`, so a world difference cannot come from
configuration drift.

One self-contained Protocol 767 probe client then walks the real wire against
each server:

    handshake(767, next_state=2) -> login_start -> login_success
    -> login_acknowledged
    -> configuration: select_known_packs (0x0e echo), registry_data (0x07:
       registry id + every entry id + entry count), update_tags (0x0d),
       feature_flags (0x0c), finish_configuration (0x03) acknowledge
    -> play: login (0x2b: dimension, max players, is_flat, seed hash),
       level_chunk_with_light (0x27: chunk position, light masks), set_time
       (0x64), game_event (0x22), and the command roundtrips /seed, /gamerule
       and /scoreboard (0x5e set_objective + 0x61 set_score feedback).

Every invariant that either server should produce is compared field by field.
An invariant that NEITHER server produced is still a diff: a missing
observation is a failure, never a skip.

Clean-room: no server jar, Mojang artifact or generated vanilla file is copied
into the repository. The jar is only executed inside a temporary directory that
is removed on exit; the `eula=true` line the launcher demands lives in that
temporary directory only. Pure Python 3 stdlib, no `shell=True`.

Exit codes:
  0  PASS     every invariant matched, or --allow-missing skipped a missing input
  1  DIFF     at least one invariant differed or was not observed
  2  ERROR    usage error, or a server failed to boot
  4  MISSING  a required input is absent (fail closed; --allow-missing opts out)

CLI:
  python3 tools/live_vanilla_diff.py --megu-bin ./target/release/megu \\
      [--vanilla-server-jar /path/to/server.jar] [--seed 12345] \\
      [--world-type normal|flat] [--json] [--allow-missing] [--dry-run]
  python3 tools/live_vanilla_diff.py --megu-only --megu-bin ./target/release/megu
  python3 tools/live_vanilla_diff.py --megu-endpoint 127.0.0.1:25565 \\
      --vanilla-endpoint 127.0.0.1:25566

Inputs are resolved from, in order: the flag, the environment
(MEGU_VANILLA_SERVER_JAR, MEGU_SERVER_BIN / MEGU_BIN), then the local default
locations probe_candidates() lists. --megu-only probes Megu alone against the
pinned 1.21.1 protocol-767 structure and needs no vanilla jar.
"""

import argparse
import contextlib
import hashlib
import json
import os
from pathlib import Path
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
import zlib

SCHEMA = "megu-live-vanilla-diff/1"
PROTOCOL = 767
DEFAULT_SEED = 12345
DEFAULT_WORLD_TYPE = "normal"
PROBE_NAME = "DiffProbe"

EXIT_PASS = 0
EXIT_DIFF = 1
EXIT_ERROR = 2
EXIT_MISSING = 4

MAX_STRING = 1 << 20
MAX_COLLECTION = 1 << 20
MAX_NBT_DEPTH = 64
MAX_FRAME = 16 * 1024 * 1024
DEFAULT_BOOT_TIMEOUT = 240.0
DEFAULT_PROBE_TIMEOUT = 20.0
DEFAULT_COMMAND_TIMEOUT = 10.0

# Configuration S2C / C2S, protocol 767.
CONFIG_S2C_COOKIE_REQUEST = 0x00
CONFIG_S2C_DISCONNECT = 0x02
CONFIG_S2C_FINISH_CONFIGURATION = 0x03
CONFIG_S2C_KEEP_ALIVE = 0x04
CONFIG_S2C_PING = 0x05
CONFIG_S2C_REGISTRY_DATA = 0x07
CONFIG_S2C_RESOURCE_PACK_PUSH = 0x09
CONFIG_S2C_FEATURE_FLAGS = 0x0C
CONFIG_S2C_UPDATE_TAGS = 0x0D
CONFIG_S2C_SELECT_KNOWN_PACKS = 0x0E

CONFIG_C2S_CLIENT_INFORMATION = 0x00
CONFIG_C2S_COOKIE_RESPONSE = 0x01
CONFIG_C2S_FINISH_CONFIGURATION = 0x03
CONFIG_C2S_KEEP_ALIVE = 0x04
CONFIG_C2S_PONG = 0x05
CONFIG_C2S_RESOURCE_PACK_RESPONSE = 0x06
CONFIG_C2S_SELECT_KNOWN_PACKS = 0x07

# Login phase, protocol 767.
LOGIN_C2S_LOGIN_START = 0x00
LOGIN_C2S_LOGIN_ACKNOWLEDGED = 0x03
LOGIN_C2S_LOGIN_PLUGIN_RESPONSE = 0x02
LOGIN_S2C_LOGIN_DISCONNECT = 0x00
LOGIN_S2C_ENCRYPTION_REQUEST = 0x01
LOGIN_S2C_LOGIN_SUCCESS = 0x02
LOGIN_S2C_SET_COMPRESSION = 0x03
LOGIN_S2C_LOGIN_PLUGIN_REQUEST = 0x04

# Play phase S2C, protocol 767 (mirrored from proto/src/data_v767.rs).
PLAY_S2C_CHUNK_BATCH_FINISHED = 0x0C
PLAY_S2C_DISCONNECT = 0x1D
PLAY_S2C_GAME_EVENT = 0x22
PLAY_S2C_KEEP_ALIVE = 0x26
PLAY_S2C_LEVEL_CHUNK_WITH_LIGHT = 0x27
PLAY_S2C_LOGIN = 0x2B
PLAY_S2C_PING = 0x35
PLAY_S2C_PLAYER_POSITION = 0x40
PLAY_S2C_RESET_SCORE = 0x44
PLAY_S2C_SET_OBJECTIVE = 0x5E
PLAY_S2C_SET_SCORE = 0x61
PLAY_S2C_SET_DEFAULT_SPAWN_POSITION = 0x56
PLAY_S2C_SET_TIME = 0x64
PLAY_S2C_SYSTEM_CHAT = 0x6C

PLAY_C2S_ACCEPT_TELEPORTATION = 0x00
PLAY_C2S_CHAT_COMMAND = 0x04
PLAY_C2S_CHUNK_BATCH_RECEIVED = 0x08
PLAY_C2S_KEEP_ALIVE = 0x18
PLAY_C2S_PONG = 0x27

# Login (play) fields both sides have to agree on before a client renders the
# same world: the dimension it starts in and every spawn-info flag.
LOGIN_INVARIANTS = (
    "hardcore",
    "dimension",
    "dim_type",
    "max_players",
    "view_distance",
    "simulation_distance",
    "reduced_debug",
    "respawn_screen",
    "is_debug",
    "spawn_is_debug",
    "is_flat",
    "gamemode",
    "previous_gamemode",
    "seed_hash",
    "secure_chat",
)
# Light geometry of the first chunk: the client builds its light texture from
# these four masks, so a mask difference is a visible lighting difference.
CHUNK_INVARIANTS = (
    "chunk_x",
    "chunk_z",
    "sky_light_bits",
    "block_light_bits",
    "empty_sky_light_bits",
    "empty_block_light_bits",
    "sky_light_arrays",
    "block_light_arrays",
    "block_entities",
)
COMMAND_INVARIANTS = ("seed", "gamerule_set", "gamerule_query")


class WireError(Exception):
    """A frame or a packet field did not match protocol 767."""


class ProbeError(Exception):
    """The probe could not finish the sequence it needed (timeout or kick)."""


class MissingPrerequisites(Exception):
    """A required launch input is absent -> exit 4 unless --allow-missing."""

    def __init__(self, missing):
        self.missing = list(missing)
        super().__init__("; ".join(self.missing))


# ---------------------------------------------------------------------------
# Wire codec
# ---------------------------------------------------------------------------


def vint(value):
    """VarInt: 7 payload bits per byte, little end first, 0x80 continuation."""
    out = bytearray()
    value &= 0xFFFFFFFF
    while True:
        byte = value & 0x7F
        value >>= 7
        out.append(byte | (0x80 if value else 0))
        if not value:
            return bytes(out)


def varlong(value):
    out = bytearray()
    value &= 0xFFFFFFFFFFFFFFFF
    while True:
        byte = value & 0x7F
        value >>= 7
        out.append(byte | (0x80 if value else 0))
        if not value:
            return bytes(out)


def mc_string(text):
    raw = text.encode("utf-8")
    return vint(len(raw)) + raw


def pack_position(x, y, z):
    return ((x & 0x3FFFFFF) << 38) | ((z & 0x3FFFFFF) << 12) | (y & 0xFFF)


def unpack_position(packed):
    return (_sign(packed >> 38, 26), _sign(packed & 0xFFF, 12),
            _sign((packed >> 12) & 0x3FFFFFF, 26))


def _sign(value, bits):
    return value - (1 << bits) if value >= (1 << (bits - 1)) else value


def frame_packet(raw, threshold=-1):
    """Length-prefix one packet (`raw` = VarInt packet id + body) for the wire.

    With a negotiated compression threshold every frame carries an inner VarInt
    data length: 0 means "this packet sits below the threshold and is stored
    verbatim", otherwise it is the uncompressed length followed by the zlib
    stream.
    """
    if threshold >= 0:
        if len(raw) < threshold:
            inner = vint(0) + raw
        else:
            inner = vint(len(raw)) + zlib.compress(raw)
    else:
        inner = raw
    return vint(len(inner)) + inner


def unframe_packet(frame_data, threshold=-1):
    """Inverse of frame_packet for one received frame (length prefix removed)."""
    if threshold < 0:
        return frame_data
    reader = Reader(frame_data)
    data_len = reader.varint()
    rest = reader.take(reader.remaining())
    if data_len == 0:
        if len(rest) >= threshold:
            raise WireError("uncompressed packet meets the compression threshold")
        return rest
    if not 0 < data_len <= MAX_FRAME:
        raise WireError("invalid compressed data length")
    try:
        packet = zlib.decompress(rest)
    except zlib.error as exc:
        raise WireError("invalid zlib stream: " + str(exc)) from exc
    if len(packet) != data_len:
        raise WireError("decompressed length mismatch")
    return packet


class Reader:
    """Cursor over one unframed packet body."""

    def __init__(self, data):
        self.data = data
        self.pos = 0

    def remaining(self):
        return len(self.data) - self.pos

    def take(self, count):
        if not 0 <= count <= self.remaining():
            raise WireError("truncated field")
        part = self.data[self.pos:self.pos + count]
        self.pos += count
        return part

    def number(self, fmt):
        return struct.unpack(fmt, self.take(struct.calcsize(fmt)))[0]

    def boolean(self):
        value = self.number("B")
        if value not in (0, 1):
            raise WireError("non-boolean byte " + str(value))
        return bool(value)

    def _var(self, limit):
        value = 0
        for shift in range(limit):
            byte = self.number("B")
            value |= (byte & 0x7F) << (7 * shift)
            if not byte & 0x80:
                return value
        raise WireError("oversized variable integer")

    def varint(self):
        return self._var(5)

    def varlong(self):
        return self._var(10)

    def count(self, limit=MAX_COLLECTION):
        value = self.varint()
        if value < 0 or value > limit:
            raise WireError("collection length " + str(value) + " out of range")
        return value

    def string(self, limit=MAX_STRING):
        raw = self.take(self.varint())
        if len(raw) > limit:
            raise WireError("oversized string")
        return raw.decode("utf-8", "replace")


def read_bit_set(reader):
    """BitSet: VarInt long count followed by the raw longs. Returns (longs, bits)."""
    count = reader.count(1024)
    raw = reader.take(8 * count)
    bits = 0
    for index in range(count):
        chunk = struct.unpack(">q", raw[index * 8:index * 8 + 8])[0]
        bits += bin(chunk & 0xFFFFFFFFFFFFFFFF).count("1")
    return count, bits


def read_nbt(reader, depth=0):
    """Network NBT: one tag byte then an anonymous payload. Returns (tag, value)."""
    if depth > MAX_NBT_DEPTH:
        raise WireError("nbt nesting too deep")
    tag = reader.number("B")
    return tag, _nbt_payload(reader, tag, depth)


def _nbt_payload(reader, tag, depth):
    if tag == 0:
        return None
    if tag == 1:
        return reader.number(">b")
    if tag == 2:
        return reader.number(">h")
    if tag == 3:
        return reader.number(">i")
    if tag == 4:
        return reader.number(">q")
    if tag == 5:
        return reader.number(">f")
    if tag == 6:
        return reader.number(">d")
    if tag == 7:
        return reader.take(_nbt_length(reader))
    if tag == 8:
        return reader.take(reader.number(">H")).decode("utf-8", "replace")
    if tag == 9:
        element = reader.number("B")
        return [_nbt_payload(reader, element, depth + 1)
                for _ in range(_nbt_length(reader))]
    if tag == 10:
        out = {}
        while True:
            child = reader.number("B")
            if child == 0:
                return out
            name = reader.take(reader.number(">H")).decode("utf-8", "replace")
            out[name] = _nbt_payload(reader, child, depth + 1)
    if tag == 11:
        return [reader.number(">i") for _ in range(_nbt_length(reader))]
    if tag == 12:
        return [reader.number(">q") for _ in range(_nbt_length(reader))]
    raise WireError("unknown nbt tag " + str(tag))


def _nbt_length(reader):
    """NBT array/list lengths are a signed big-endian i32, not a VarInt."""
    length = reader.number(">i")
    if length < 0 or length > reader.remaining() + MAX_FRAME:
        raise WireError("nbt length " + str(length) + " out of range")
    return length


def component_text(component):
    """Render a chat component to a comparable string, without a translations table.

    A structural fingerprint is what both servers have to agree on: the literal
    text, the translation key and every argument. Resolving the key to en_us is
    a client concern and would put a hand-maintained content table in this tool.
    """
    if component is None:
        return "null"
    if isinstance(component, bool):
        return "true" if component else "false"
    if isinstance(component, (int, float)):
        return str(component)
    if isinstance(component, bytes):
        return "bytes:" + component.hex()
    if isinstance(component, str):
        return "text:" + component
    if isinstance(component, list):
        return "[" + ",".join(component_text(item) for item in component) + "]"
    if isinstance(component, dict):
        if "translate" in component:
            args = component.get("with") or []
            return ("translate:" + str(component["translate"])
                    + "(" + ",".join(component_text(arg) for arg in args) + ")")
        if "text" in component:
            text = "text:" + str(component["text"])
        elif "keybind" in component:
            text = "keybind:" + str(component["keybind"])
        elif "selector" in component:
            text = "selector:" + str(component["selector"])
        elif "score" in component:
            text = "score:" + json.dumps(component["score"], sort_keys=True)
        else:
            text = "component:" + json.dumps(
                {key: component[key] for key in sorted(component)
                 if key != "extra"}, sort_keys=True, default=str)
        for item in component.get("extra") or []:
            text += "+" + component_text(item)
        return text
    return "unknown:" + repr(component)


def offline_uuid(name):
    raw = bytearray(hashlib.md5(("OfflinePlayer:" + name).encode()).digest())
    raw[6] = (raw[6] & 0x0F) | 0x30
    raw[8] = (raw[8] & 0x3F) | 0x80
    return bytes(raw)


def dashed_uuid(raw):
    text = raw.hex()
    return "-".join((text[:8], text[8:12], text[12:16], text[16:20], text[20:]))


def _recv_exact(sock, count):
    out = bytearray()
    while len(out) < count:
        chunk = sock.recv(count - len(out))
        if not chunk:
            raise WireError("unexpected end of stream")
        out.extend(chunk)
    return bytes(out)


def recv_vint(sock):
    value = 0
    for shift in range(5):
        byte = _recv_exact(sock, 1)[0]
        value |= (byte & 0x7F) << (7 * shift)
        if not byte & 0x80:
            return value
    raise WireError("oversized frame VarInt")


def read_frame(sock, threshold=-1, timeout=None):
    """Read one (packet id, body) pair from an open connection."""
    if timeout is not None:
        sock.settimeout(timeout)
    frame = _recv_exact(sock, recv_vint(sock))
    reader = Reader(unframe_packet(frame, threshold))
    return reader.varint(), reader.take(reader.remaining())


# ---------------------------------------------------------------------------
# Packet parsers (protocol 767)
# ---------------------------------------------------------------------------


def parse_status(text):
    """Status JSON reduced to the invariants this runner compares."""
    payload = json.loads(text)
    if not isinstance(payload, dict):
        raise WireError("status response is not an object")
    version = payload.get("version") or {}
    players = payload.get("players") or {}
    return {
        "protocol": version.get("protocol"),
        "version": version.get("name"),
        "max_players": players.get("max"),
        "online_players": players.get("online"),
    }


def parse_registry_data(body):
    """0x07 registry_data: registry id, entry count, then (entry id, has data, NBT)."""
    reader = Reader(body)
    registry = reader.string(256)
    entry_count = reader.count()
    entries = []
    with_data = 0
    for _ in range(entry_count):
        entries.append(reader.string(256))
        if reader.boolean():
            with_data += 1
            read_nbt(reader)
    return {
        "registry": registry,
        "entry_count": entry_count,
        "entries": entries,
        "entries_with_data": with_data,
        "trailing_bytes": reader.remaining(),
    }


def parse_update_tags(body):
    """0x0d update_tags: per registry, a tag name and a VarInt list of entry ids."""
    reader = Reader(body)
    registries = {}
    order = []
    total = 0
    for _ in range(reader.count(1024)):
        registry = reader.string(256)
        tag_count = reader.count(1 << 16)
        for _ in range(tag_count):
            reader.string(256)
            for _ in range(reader.count(1 << 16)):
                reader.varint()
        registries[registry] = tag_count
        order.append(registry)
        total += tag_count
    return {"registries": registries, "order": order, "total_tags": total,
            "trailing_bytes": reader.remaining()}


def parse_select_known_packs(body):
    """0x0e select_known_packs: (namespace, id, version) triples."""
    reader = Reader(body)
    return [{"namespace": reader.string(256), "id": reader.string(256),
             "version": reader.string(256)}
            for _ in range(reader.count(1024))]


def parse_feature_flags(body):
    reader = Reader(body)
    return [reader.string(256) for _ in range(reader.count(1024))]


def parse_login_play(body):
    """0x2b login: where the player starts and how the client must render it."""
    reader = Reader(body)
    out = {"entity_id": reader.number(">i"), "hardcore": reader.boolean()}
    out["dimension_names"] = [reader.string(256)
                              for _ in range(reader.count(256))]
    out["max_players"] = reader.varint()
    out["view_distance"] = reader.varint()
    out["simulation_distance"] = reader.varint()
    out["reduced_debug"] = reader.boolean()
    out["respawn_screen"] = reader.boolean()
    out["is_debug"] = reader.boolean()
    out["dim_type"] = reader.varint()
    out["dimension"] = reader.string(256)
    out["seed_hash"] = reader.number(">q")
    out["gamemode"] = reader.number("B")
    out["previous_gamemode"] = reader.number(">b")
    out["spawn_is_debug"] = reader.boolean()
    out["is_flat"] = reader.boolean()
    out["has_death_location"] = reader.boolean()
    if out["has_death_location"]:
        out["death_dimension"] = reader.string(256)
        out["death_position"] = list(unpack_position(reader.number(">Q")))
    out["portal_cooldown"] = reader.varint() if reader.remaining() else None
    out["secure_chat"] = reader.boolean() if reader.remaining() else None
    out["trailing_bytes"] = reader.remaining()
    return out


def parse_level_chunk_with_light(body):
    """0x27 level_chunk_with_light: position, heightmaps, sections, light masks."""
    reader = Reader(body)
    chunk_x = reader.number(">i")
    chunk_z = reader.number(">i")
    read_nbt(reader)  # heightmaps
    data_size = reader.count(MAX_FRAME)
    reader.take(data_size)
    block_entities = reader.count(1 << 16)
    for _ in range(block_entities):
        reader.number("B")   # packed chunk-relative xz
        reader.number(">h")  # y
        reader.varint()      # block entity type
        read_nbt(reader)
    sky_longs, sky_bits = read_bit_set(reader)
    block_longs, block_bits = read_bit_set(reader)
    _empty_sky_longs, empty_sky_bits = read_bit_set(reader)
    _empty_block_longs, empty_block_bits = read_bit_set(reader)
    sky_arrays = reader.count(1 << 10)
    for _ in range(sky_arrays):
        reader.take(reader.count(4096))
    block_arrays = reader.count(1 << 10)
    for _ in range(block_arrays):
        reader.take(reader.count(4096))
    return {
        "chunk_x": chunk_x,
        "chunk_z": chunk_z,
        "data_bytes": data_size,
        "block_entities": block_entities,
        "sky_light_bits": sky_bits,
        "block_light_bits": block_bits,
        "empty_sky_light_bits": empty_sky_bits,
        "empty_block_light_bits": empty_block_bits,
        "sky_light_arrays": sky_arrays,
        "block_light_arrays": block_arrays,
        "sky_light_longs": sky_longs,
        "block_light_longs": block_longs,
        "lights_parsed": True,
        "trailing_bytes": reader.remaining(),
    }


def parse_game_event(body):
    reader = Reader(body)
    return {"event": reader.number("B"), "value": reader.number(">f")}


def parse_spawn_position(body):
    """0x56 set_default_spawn_position: a packed BlockPos plus the angle."""
    reader = Reader(body)
    packed = reader.number(">q")
    def signed(value, bits):
        return value - (1 << bits) if value >> (bits - 1) else value

    x = packed >> 38
    y = signed(packed & 0xFFF, 12)
    z = signed((packed >> 12) & 0x3FFFFFF, 26)
    return {"x": x, "y": y, "z": z, "angle": reader.number(">f")}


def parse_set_time(body):
    reader = Reader(body)
    return {"world_age": reader.number(">q"), "day_time": reader.number(">q")}


def parse_system_chat(body):
    """0x6c system_chat: an NBT component plus the overlay flag."""
    reader = Reader(body)
    tag, value = read_nbt(reader)
    overlay = reader.boolean() if reader.remaining() else None
    return {"tag": tag, "component": value, "overlay": overlay}


def parse_set_objective(body):
    reader = Reader(body)
    return {"name": reader.string(64), "mode": reader.number("B")}


def parse_set_score(body):
    reader = Reader(body)
    return {"owner": reader.string(256), "objective": reader.string(64),
            "value": reader.varint()}


def parse_player_position(body):
    reader = Reader(body)
    reader.take(24 + 8)  # three doubles + two floats
    reader.number("B")   # relative flags
    return {"teleport_id": reader.varint()}


# ---------------------------------------------------------------------------
# Probe client
# ---------------------------------------------------------------------------


class ProbeClient:
    """One protocol-767 connection driven sequentially, phase by phase.

    Every wait is bounded by a timeout and every packet the server expects an
    answer to (keep alive, teleport, ping, chunk batch) is answered, so the run
    is driven by what arrived rather than by sleeps.
    """

    def __init__(self, endpoint, name=PROBE_NAME, timeout=DEFAULT_PROBE_TIMEOUT):
        self.endpoint = endpoint
        self.name = name
        self.timeout = timeout
        self.compression = -1
        self.socket = socket.create_connection(endpoint, timeout=timeout)
        self.socket.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()

    def close(self):
        with contextlib.suppress(OSError):
            self.socket.shutdown(socket.SHUT_RDWR)
        with contextlib.suppress(OSError):
            self.socket.close()

    def send(self, packet_id, body=b""):
        self.socket.sendall(frame_packet(vint(packet_id) + body,
                                         self.compression))

    def read(self, timeout=None):
        return read_frame(self.socket, self.compression,
                          self.timeout if timeout is None else timeout)

    def login(self):
        """Handshake + login_start -> login_success, recording compression."""
        host = self.endpoint[0].encode()
        self.send(0x00, vint(PROTOCOL) + vint(len(host)) + host
                  + struct.pack(">H", self.endpoint[1]) + vint(2))
        self.send(LOGIN_C2S_LOGIN_START,
                  mc_string(self.name) + offline_uuid(self.name))
        for _ in range(16):
            packet_id, body = self.read()
            if packet_id == LOGIN_S2C_SET_COMPRESSION:
                threshold = Reader(body).varint()
                if not 0 <= threshold <= (1 << 21):
                    raise WireError("invalid compression threshold")
                self.compression = threshold
                continue
            if packet_id == LOGIN_S2C_LOGIN_DISCONNECT:
                raise ProbeError("disconnect in login: "
                                 + _safe_component(body))
            if packet_id == LOGIN_S2C_ENCRYPTION_REQUEST:
                raise ProbeError("server requested encryption; online-mode must "
                                 "be false for this probe")
            if packet_id == LOGIN_S2C_LOGIN_PLUGIN_REQUEST:
                message = Reader(body).varint()
                self.send(LOGIN_C2S_LOGIN_PLUGIN_RESPONSE,
                          vint(message) + b"\x00")
                continue
            if packet_id == LOGIN_S2C_LOGIN_SUCCESS:
                reader = Reader(body)
                uuid = reader.take(16)
                return {"uuid": dashed_uuid(uuid), "name": reader.string(64),
                        "compression_threshold": self.compression}
            raise ProbeError("unexpected login packet 0x%02x" % packet_id)
        raise ProbeError("login_success never arrived")

    def configuration(self):
        """login_acknowledged -> registry/tag/known-pack collection -> finish ack."""
        self.send(LOGIN_C2S_LOGIN_ACKNOWLEDGED)
        self.send(CONFIG_C2S_CLIENT_INFORMATION, client_information())
        observation = {
            "registries": {},
            "registry_entries": {},
            "entries_with_data": {},
            "registry_bytes": {},
            "registry_order": [],
            "tags": None,
            "known_packs_offered": None,
            "known_packs_sent": None,
            "feature_flags": None,
            "finished": False,
        }
        answered_packs = False
        for _ in range(4096):
            packet_id, body = self.read()
            if packet_id == CONFIG_S2C_DISCONNECT:
                raise ProbeError("disconnect in configuration: "
                                 + _safe_component(body))
            if packet_id == CONFIG_S2C_REGISTRY_DATA:
                registry = parse_registry_data(body)
                name = registry["registry"]
                observation["registries"][name] = registry["entry_count"]
                observation["registry_entries"][name] = registry["entries"]
                observation["entries_with_data"][name] = (
                    registry["entries_with_data"])
                observation["registry_bytes"][name] = len(body)
                observation["registry_order"].append(name)
            elif packet_id == CONFIG_S2C_UPDATE_TAGS:
                observation["tags"] = parse_update_tags(body)
            elif packet_id == CONFIG_S2C_SELECT_KNOWN_PACKS:
                packs = parse_select_known_packs(body)
                if observation["known_packs_offered"] is None:
                    observation["known_packs_offered"] = packs
                if not answered_packs:
                    # Claim nothing: the server then sends every registry in
                    # full, which is exactly what this probe has to observe.
                    self.send(CONFIG_C2S_SELECT_KNOWN_PACKS, vint(0))
                    observation["known_packs_sent"] = []
                    answered_packs = True
            elif packet_id == CONFIG_S2C_FEATURE_FLAGS:
                observation["feature_flags"] = parse_feature_flags(body)
            elif packet_id == CONFIG_S2C_COOKIE_REQUEST:
                key = Reader(body).string(256)
                self.send(CONFIG_C2S_COOKIE_RESPONSE, mc_string(key) + b"\x00")
            elif packet_id == CONFIG_S2C_KEEP_ALIVE:
                self.send(CONFIG_C2S_KEEP_ALIVE, body)
            elif packet_id == CONFIG_S2C_PING:
                self.send(CONFIG_C2S_PONG, body)
            elif packet_id == CONFIG_S2C_RESOURCE_PACK_PUSH:
                self.send(CONFIG_C2S_RESOURCE_PACK_RESPONSE,
                          _uuid_bytes(body) + vint(3))
            elif packet_id == CONFIG_S2C_FINISH_CONFIGURATION:
                self.send(CONFIG_C2S_FINISH_CONFIGURATION)
                observation["finished"] = True
                break
        if not observation["finished"]:
            raise ProbeError("finish_configuration never arrived")
        return observation

    def play_start(self, chunk_goal=1):
        """Read play packets until the login and `chunk_goal` chunks arrived.

        The mandatory part is the login plus the spawn chunk. The initial
        `set_time` is collected while the budget lasts: a server that never
        sends it still yields an observation, which the diff then reports as a
        missing invariant instead of a probe failure.
        """
        observation = {"login": None, "chunks": [], "chunk_count": 0,
                       "set_time": None, "game_event": None,
                       "spawn_position": None}
        deadline = time.monotonic() + self.timeout
        for _ in range(20000):
            complete = observation["login"] is not None and \
                observation["chunk_count"] >= chunk_goal
            if complete and observation["set_time"] is not None and \
                    spawn_chunk(observation) is not None:
                return observation
            left = deadline - time.monotonic()
            if left <= 0:
                break
            try:
                packet_id, body = self.read(timeout=max(0.05, left))
            except socket.timeout:
                break
            except WireError as exc:
                if complete and "end of stream" in str(exc):
                    break
                raise
            self._answer_play(packet_id, body)
            if packet_id == PLAY_S2C_LOGIN:
                observation["login"] = parse_login_play(body)
            elif packet_id == PLAY_S2C_LEVEL_CHUNK_WITH_LIGHT:
                observation["chunks"].append(parse_level_chunk_with_light(body))
                observation["chunk_count"] = len(observation["chunks"])
            elif packet_id == PLAY_S2C_SET_DEFAULT_SPAWN_POSITION and \
                    observation["spawn_position"] is None:
                observation["spawn_position"] = parse_spawn_position(body)
            elif packet_id == PLAY_S2C_SET_TIME and observation["set_time"] is None:
                observation["set_time"] = parse_set_time(body)
            elif packet_id == PLAY_S2C_GAME_EVENT and \
                    observation["game_event"] is None:
                observation["game_event"] = parse_game_event(body)
        if observation["login"] is None or \
                observation["chunk_count"] < chunk_goal:
            raise ProbeError("play login or spawn chunk never arrived")
        return observation

    def _answer_play(self, packet_id, body):
        try:
            if packet_id == PLAY_S2C_KEEP_ALIVE:
                self.send(PLAY_C2S_KEEP_ALIVE, body)
            elif packet_id == PLAY_S2C_PLAYER_POSITION:
                self.send(PLAY_C2S_ACCEPT_TELEPORTATION,
                          vint(parse_player_position(body)["teleport_id"]))
            elif packet_id == PLAY_S2C_PING:
                self.send(PLAY_C2S_PONG, body)
            elif packet_id == PLAY_S2C_CHUNK_BATCH_FINISHED:
                self.send(PLAY_C2S_CHUNK_BATCH_RECEIVED, struct.pack(">f", 30.0))
            elif packet_id == PLAY_S2C_DISCONNECT:
                raise ProbeError("disconnect in play: " + _safe_component(body))
        except OSError as exc:
            raise ProbeError("server closed the connection: " + str(exc)) from exc

    def command_probe(self, objective="difficulty_probe",
                      command_timeout=DEFAULT_COMMAND_TIMEOUT):
        """Command roundtrips: /seed, /gamerule, /scoreboard (0x5e + 0x61)."""
        observation = {"seed": None, "gamerule_set": None,
                       "gamerule_query": None, "system_chat_count": 0,
                       "scoreboard": None, "objective_packet": None,
                       "score_packet": None}

        def run(text):
            # Protocol 767 ServerboundChatCommandPacket (0x04) omits the leading '/'.
            self.send(PLAY_C2S_CHAT_COMMAND, mc_string(text.lstrip("/")))

        def collect(needle, timeout):
            """Read until a packet matching `needle` (or a scoreboard one) arrives."""
            deadline = time.monotonic() + timeout
            while True:
                left = deadline - time.monotonic()
                if left <= 0:
                    return None
                try:
                    packet_id, body = self.read(timeout=left)
                except socket.timeout:
                    return None  # no answer for this command: a missing field
                except OSError as exc:
                    raise ProbeError(
                        "connection lost while awaiting command feedback: "
                        + str(exc)) from exc
                self._answer_play(packet_id, body)
                if packet_id == PLAY_S2C_SYSTEM_CHAT:
                    parsed = parse_system_chat(body)
                    observation["system_chat_count"] += 1
                    text = component_text(parsed["component"])
                    if needle and needle in text:
                        return text
                elif packet_id == PLAY_S2C_SET_OBJECTIVE and \
                        observation["objective_packet"] is None:
                    observation["objective_packet"] = parse_set_objective(body)
                    if needle == "scoreboard":
                        return "objective"
                elif packet_id == PLAY_S2C_SET_SCORE and \
                        observation["score_packet"] is None:
                    observation["score_packet"] = parse_set_score(body)
                    if needle == "scoreboard":
                        return "score"

        run("/seed")
        observation["seed"] = collect("commands.seed", command_timeout)
        run("/gamerule doDaylightCycle false")
        observation["gamerule_set"] = collect("commands.gamerule", command_timeout)
        run("/gamerule doDaylightCycle")
        observation["gamerule_query"] = collect("commands.gamerule",
                                                command_timeout)
        run("/scoreboard objectives add " + objective + " dummy")
        # Vanilla `ServerScoreboard` only tracks — and therefore only sends
        # 0x5e/0x61 for — objectives bound to a display slot
        # (`startTrackingObjective` runs from `setDisplayObjective`). Without
        # this step both servers correctly emit nothing.
        run("/scoreboard objectives setdisplay sidebar " + objective)
        run("/scoreboard players set " + self.name + " " + objective + " 7")
        deadline = time.monotonic() + command_timeout
        while observation["objective_packet"] is None or \
                observation["score_packet"] is None:
            left = deadline - time.monotonic()
            if left <= 0:
                break
            collect("scoreboard", left)
        if observation["objective_packet"] is not None and \
                observation["score_packet"] is not None:
            observation["scoreboard"] = {
                "objective": observation["objective_packet"]["name"],
                "mode": observation["objective_packet"]["mode"],
                "owner": observation["score_packet"]["owner"],
                "value": observation["score_packet"]["value"],
            }
        with contextlib.suppress(OSError, ProbeError):
            run("/scoreboard objectives remove " + objective)
        return observation


def _uuid_bytes(body):
    return body[:16] if len(body) >= 16 else b"\x00" * 16


def _safe_component(body):
    try:
        return component_text(parse_system_chat(body)["component"])[:300]
    except (WireError, struct.error):
        return body[:64].decode("utf-8", "replace")


def client_information(view_distance=8):
    """Configuration C2S 0x00 client_information body (locale, view, chat, skin)."""
    return (mc_string("en_us") + struct.pack("b", view_distance) + vint(0)
            + b"\x01" + bytes([0x7F]) + vint(1) + b"\x00\x01")


# ---------------------------------------------------------------------------
# Status probe
# ---------------------------------------------------------------------------


def status_probe(endpoint, timeout=5.0):
    """Server-list ping: proves the listener speaks protocol 767 before login."""
    with socket.create_connection(endpoint, timeout=timeout) as sock:
        host = endpoint[0].encode()
        sock.sendall(frame_packet(
            vint(0x00) + vint(PROTOCOL) + vint(len(host)) + host
            + struct.pack(">H", endpoint[1]) + vint(1)))
        sock.sendall(frame_packet(vint(0x00)))
        packet_id, body = read_frame(sock, -1, timeout)
        if packet_id != 0x00:
            raise WireError("status response id 0x%02x" % packet_id)
        return parse_status(Reader(body).string())


# ---------------------------------------------------------------------------
# Observations and the differential
# ---------------------------------------------------------------------------


def probe_observation(endpoint, label, name=PROBE_NAME,
                      timeout=DEFAULT_PROBE_TIMEOUT,
                      command_timeout=DEFAULT_COMMAND_TIMEOUT):
    """Everything one live server told this probe, as JSON-ready data.

    A probe failure is recorded in `error` instead of being raised: the diff
    then reports the missing invariants, so a broken connection can never look
    like a passing comparison.
    """
    observation = {
        "label": label,
        "endpoint": format_endpoint(endpoint),
        "protocol": PROTOCOL,
        "name": name,
        "status": None,
        "login": None,
        "configuration": None,
        "play": None,
        "commands": None,
        "error": None,
    }
    try:
        observation["status"] = status_probe(endpoint, timeout)
        with ProbeClient(endpoint, name, timeout) as client:
            observation["login"] = client.login()
            observation["configuration"] = client.configuration()
            observation["play"] = client.play_start()
            observation["commands"] = client.command_probe(
                "difficulty_probe", command_timeout)
    except (WireError, ProbeError, OSError, ValueError, struct.error) as exc:
        observation["error"] = type(exc).__name__ + ": " + str(exc)
    return observation


class InvariantDiff:
    """Field-by-field comparison of two observations, fail closed.

    `compare` counts every invariant it looked at, so the report can state how
    many invariants PASS covered instead of only how many failed. A field one
    side never produced is a diff (`not observed`), and a field BOTH sides
    failed to produce is reported too: a missing observation is never a skip.
    """

    def __init__(self):
        self.rows = []
        self.compared = 0

    def compare(self, section, field, reference, candidate):
        self.compared += 1
        if reference is None and candidate is None:
            self.rows.append(_row(section, field, reference, candidate,
                                  "not observed by either server"))
        elif candidate is None:
            self.rows.append(_row(section, field, reference, candidate,
                                  "not observed on the candidate server"))
        elif reference is None:
            self.rows.append(_row(section, field, reference, candidate,
                                  "not observed on the reference server"))
        elif reference != candidate:
            self.rows.append(_row(section, field, reference, candidate,
                                  "value differs"))

    def compare_sets(self, section, field, reference, candidate):
        self.compared += 1
        if reference is None or candidate is None:
            self.rows.append(_row(section, field, reference, candidate,
                                  "registry not observed"))
            return
        missing = sorted(set(reference) - set(candidate))
        extra = sorted(set(candidate) - set(reference))
        if missing or extra:
            self.rows.append({"section": section, "field": field,
                              "reference": missing, "candidate": extra,
                              "reason": "entry set differs"})


def _row(section, field, reference, candidate, reason):
    return {"section": section, "field": field, "reference": reference,
            "candidate": candidate, "reason": reason}


def _section(observation, *path):
    """Walk a nested observation path, returning None when anything is absent."""
    node = observation
    for key in path:
        if not isinstance(node, dict) or key not in node:
            return None
        node = node[key]
    return node


def diff_observations(reference, candidate):
    """Every invariant two live observations have to agree on."""
    diff = InvariantDiff()
    diff.compare("status", "protocol", _section(reference, "status", "protocol"),
                 _section(candidate, "status", "protocol"))
    diff.compare("login", "completed", bool(reference.get("login")),
                 bool(candidate.get("login")))
    diff.compare("login", "compresses",
                 _section(reference, "login", "compression_threshold") is not None,
                 _section(candidate, "login", "compression_threshold") is not None)

    reference_registries = _section(reference, "configuration", "registries")
    candidate_registries = _section(candidate, "configuration", "registries")
    diff.compare("configuration", "registry_count",
                 len(reference_registries) if reference_registries else None,
                 len(candidate_registries) if candidate_registries else None)
    names = sorted(set(reference_registries or ()) | set(candidate_registries or ()))
    for name in names:
        diff.compare("configuration", name + ".entry_count",
                     (reference_registries or {}).get(name),
                     (candidate_registries or {}).get(name))
        diff.compare_sets(
            "configuration", name + ".entries",
            _section(reference, "configuration", "registry_entries", name),
            _section(candidate, "configuration", "registry_entries", name))

    reference_tags = _section(reference, "configuration", "tags") or {}
    candidate_tags = _section(candidate, "configuration", "tags") or {}
    diff.compare("configuration", "tag_total", reference_tags.get("total_tags"),
                 candidate_tags.get("total_tags"))
    for name in sorted(set(reference_tags.get("registries") or ())
                       | set(candidate_tags.get("registries") or ())):
        diff.compare("configuration", name + ".tags",
                     (reference_tags.get("registries") or {}).get(name),
                     (candidate_tags.get("registries") or {}).get(name))

    diff.compare("configuration", "known_packs",
                 _section(reference, "configuration", "known_packs_offered"),
                 _section(candidate, "configuration", "known_packs_offered"))
    diff.compare("configuration", "finish_configuration",
                 _section(reference, "configuration", "finished"),
                 _section(candidate, "configuration", "finished"))

    for field in LOGIN_INVARIANTS:
        diff.compare("play.login", field,
                     _section(reference, "play", "login", field),
                     _section(candidate, "play", "login", field))
    # Vanilla fills `MinecraftServer.levels` from the LevelStem registry's
    # key set, whose iteration order follows identity hash codes and changes
    # from boot to boot, so only the set of dimension names is an invariant.
    diff.compare_sets("play.login", "dimension_names",
                      _section(reference, "play", "login", "dimension_names"),
                      _section(candidate, "play", "login", "dimension_names"))
    diff.compare("play.login", "trailing_bytes",
                 _section(reference, "play", "login", "trailing_bytes"),
                 _section(candidate, "play", "login", "trailing_bytes"))

    diff.compare("play", "chunk_arrived",
                 (_section(reference, "play", "chunk_count") or 0) > 0,
                 (_section(candidate, "play", "chunk_count") or 0) > 0)
    for field in ("x", "y", "z", "angle"):
        diff.compare("play.spawn_position", field,
                     _section(reference, "play", "spawn_position", field),
                     _section(candidate, "play", "spawn_position", field))
    # The player's own chunk follows `adjustSpawnLocation`'s unseeded scatter,
    # so the light invariants are read from the world-spawn chunk instead.
    reference_chunk = spawn_chunk(reference.get("play") or {})
    candidate_chunk = spawn_chunk(candidate.get("play") or {})
    for field in CHUNK_INVARIANTS:
        diff.compare("play.chunk", field,
                     (reference_chunk or {}).get(field),
                     (candidate_chunk or {}).get(field))
    diff.compare("play", "set_time_observed",
                 _section(reference, "play", "set_time") is not None,
                 _section(candidate, "play", "set_time") is not None)

    for field in COMMAND_INVARIANTS:
        diff.compare("commands", field,
                     _section(reference, "commands", field),
                     _section(candidate, "commands", field))
    diff.compare("commands", "scoreboard",
                 _section(reference, "commands", "scoreboard"),
                 _section(candidate, "commands", "scoreboard"))
    return diff


def first_chunk(observation):
    chunks = _section(observation, "play", "chunks") or []
    return chunks[0] if chunks else None


def spawn_chunk(play):
    """The chunk holding the world spawn, or the first chunk without a spawn."""
    chunks = play.get("chunks") or []
    spawn = play.get("spawn_position")
    if spawn is None:
        return chunks[0] if chunks else None
    want = (spawn["x"] >> 4, spawn["z"] >> 4)
    for chunk in chunks:
        if (chunk.get("chunk_x"), chunk.get("chunk_z")) == want:
            return chunk
    return None


def pinned_expectations(observation):
    """The 1.21.1 protocol-767 structure Megu alone must satisfy.

    These are shape invariants, not content tables: every registry has a
    namespaced id and at least one entry, the configuration handshake finished,
    the play login describes a renderable world, a spawn chunk with decodable
    light masks arrived, and every command the probe ran was answered.
    """
    registries = _section(observation, "configuration", "registries") or {}
    entries = _section(observation, "configuration", "registry_entries") or {}
    tags = _section(observation, "configuration", "tags") or {}
    login = _section(observation, "play", "login") or {}
    chunk = first_chunk(observation) or {}
    commands = _section(observation, "commands") or {}
    checks = (
        ("status.protocol",
         _section(observation, "status", "protocol") == PROTOCOL,
         "server-list ping answers protocol " + str(PROTOCOL)),
        ("login.completed",
         observation.get("login") is not None,
         "login_start accepted and login_success returned"),
        ("configuration.registry_count",
         len(registries) > 0,
         "at least one 0x07 registry_data packet"),
        ("configuration.registry_ids",
         bool(registries) and all(":" in name for name in registries),
         "every registry id is namespaced"),
        ("configuration.registry_entries",
         bool(entries) and all(len(ids) > 0 for ids in entries.values()),
         "every registry carries at least one entry"),
        ("configuration.tags",
         bool(tags.get("total_tags")),
         "0x0d update_tags carries at least one tag"),
        ("configuration.known_packs",
         _section(observation, "configuration", "known_packs_offered") is not None,
         "0x0e select_known_packs observed"),
        ("configuration.finished",
         _section(observation, "configuration", "finished") is True,
         "0x03 finish_configuration acknowledged"),
        ("play.login",
         bool(login),
         "0x2b login received"),
        ("play.login.dimension",
         ":" in str(login.get("dimension") or ""),
         "login names a namespaced dimension"),
        ("play.login.max_players",
         isinstance(login.get("max_players"), int)
         and login.get("max_players") >= 1,
         "max players is a positive VarInt"),
        ("play.login.view_distance",
         isinstance(login.get("view_distance"), int)
         and 2 <= login.get("view_distance") <= 32,
         "view distance inside the client's supported range"),
        ("play.login.gamemode",
         login.get("gamemode") in (0, 1, 2, 3),
         "gamemode is one of the four protocol values"),
        ("play.chunk",
         (_section(observation, "play", "chunk_count") or 0) > 0,
         "0x27 level_chunk_with_light arrived for the spawn chunk"),
        ("play.chunk.lights",
         chunk.get("lights_parsed") is True,
         "chunk light masks decoded"),
        ("play.set_time",
         _section(observation, "play", "set_time") is not None,
         "0x64 set_time observed"),
        ("commands.seed",
         commands.get("seed") is not None,
         "/seed answered on 0x6c system_chat"),
        ("commands.gamerule",
         commands.get("gamerule_set") is not None
         and commands.get("gamerule_query") is not None,
         "/gamerule set and query answered"),
        ("commands.scoreboard",
         commands.get("scoreboard") is not None,
         "0x5e set_objective and 0x61 set_score roundtrip"),
    )
    return [{"name": name, "ok": bool(ok), "detail": detail}
            for name, ok, detail in checks]


# ---------------------------------------------------------------------------
# Server lifecycle
# ---------------------------------------------------------------------------


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def format_endpoint(endpoint):
    return str(endpoint[0]) + ":" + str(endpoint[1])


def parse_endpoint(text):
    host, _, port = str(text).rpartition(":")
    if not host or not port.isdigit():
        raise ValueError("endpoint must be HOST:PORT, got " + repr(text))
    return (host, int(port))


def server_properties(port, seed, world_type):
    """The properties body both servers boot with.

    `server-port` is the only line that can differ between the two temporary
    directories; everything that shapes the world is byte-identical, so a world
    difference cannot be blamed on configuration drift.
    """
    level_type = "minecraft\\:flat" if world_type == "flat" else "minecraft\\:normal"
    return (
        "# written by tools/live_vanilla_diff.py; identical for both servers\n"
        "online-mode=false\n"
        "server-ip=127.0.0.1\n"
        "server-port=" + str(port) + "\n"
        "level-seed=" + str(seed) + "\n"
        "level-type=" + level_type + "\n"
        "spawn-protection=0\n"
        "enable-command-block=true\n"
        "enforce-secure-profile=false\n"
        "view-distance=6\n"
        "simulation-distance=6\n"
        "max-players=8\n"
        "sync-chunk-writes=false\n"
        "motd=live vanilla diff\n"
    )


def ops_json(name):
    """Operator entry so the probe may run /seed, /gamerule and /scoreboard.

    Level 4 under the probe's exact offline v3 UUID: both servers boot with
    `online-mode=false`, so the name-only lookup resolves to this entry and the
    command gate sees a level-4 source. `bypassesPlayerLimit` stays false —
    the world has eight slots and one player, so the flag changes nothing.
    """
    return json.dumps([{"uuid": dashed_uuid(offline_uuid(name)),
                        "name": name, "level": 4,
                        "bypassesPlayerLimit": False}])


def log_tail(path, limit=4000):
    try:
        data = Path(path).read_bytes()
    except OSError:
        return "(no server log)"
    return data[-limit:].decode("utf-8", "replace")


def wait_ready(endpoint, proc, deadline, log_path):
    """Poll the listener until the status ping reports a live protocol-767 server."""
    last = None
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            raise ProbeError("server exited during boot (rc="
                             + str(proc.returncode) + ")\n" + log_tail(log_path))
        try:
            return status_probe(endpoint, timeout=3.0)
        except (OSError, WireError, ValueError) as exc:
            last = exc
            time.sleep(0.2)
    raise ProbeError("server listener never became ready: " + str(last)
                     + "\n" + log_tail(log_path))


def terminate(proc, graceful=10.0):
    if proc is None:
        return
    if proc.poll() is None:
        with contextlib.suppress(OSError):
            proc.terminate()
    try:
        proc.wait(timeout=graceful)
    except subprocess.TimeoutExpired:
        with contextlib.suppress(OSError):
            proc.kill()
        with contextlib.suppress(subprocess.TimeoutExpired):
            proc.wait(timeout=5)


def vanilla_command(jar, java="java"):
    """The launch line the pinned Mojang bundler jar expects."""
    return [java, "-Xmx1G", "-jar", str(jar), "nogui"]


@contextlib.contextmanager
def boot_vanilla(jar, seed, world_type, java="java",
                 deadline=DEFAULT_BOOT_TIMEOUT):
    """Run the official server in a throwaway directory; yield its endpoint."""
    endpoint = ("127.0.0.1", free_port())
    with tempfile.TemporaryDirectory(prefix="live-vanilla-diff-vanilla-") as tmp:
        root = Path(tmp)
        (root / "eula.txt").write_text("eula=true\n", encoding="utf-8")
        (root / "server.properties").write_text(
            server_properties(endpoint[1], seed, world_type), encoding="utf-8")
        (root / "ops.json").write_text(ops_json(PROBE_NAME), encoding="utf-8")
        log_path = root / "server.log"
        with log_path.open("w+b") as log:
            proc = subprocess.Popen(
                vanilla_command(jar, java), cwd=str(root),
                stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT)
            try:
                wait_ready(endpoint, proc, time.monotonic() + deadline, log_path)
                yield endpoint
            finally:
                terminate(proc)


WORLDGEN_ACTIVE_MARKER = b"[wg] vanilla datapack worldgen active"
# Boot lines that name a non-vanilla substitute for a vanilla worldgen input.
WORLDGEN_FALLBACK_MARKERS = (b"biome tree unavailable", b"flat generator")


def require_megu_vanilla_worldgen(log_path):
    """Fail closed when Megu booted on its legacy non-vanilla terrain.

    Without the vanilla data Megu still answers every packet, but its chunks
    come from the built-in fallback generator, so a chunk or spawn comparison
    against the official server would measure the fallback, not the port.
    """
    try:
        data = Path(log_path).read_bytes()
    except OSError:
        data = b""
    fallbacks = [m.decode() for m in WORLDGEN_FALLBACK_MARKERS if m in data]
    if WORLDGEN_ACTIVE_MARKER not in data or fallbacks:
        raise ProbeError("megu booted without complete vanilla datapack "
                         "worldgen (" + (", ".join(fallbacks) or "legacy terrain")
                         + "); the comparison would be invalid\n"
                         + log_tail(log_path))


@contextlib.contextmanager
def boot_megu(binary, repo_root, seed, world_type, deadline=DEFAULT_BOOT_TIMEOUT,
              vanilla_jar=None):
    """Run Megu in a throwaway directory with the same properties body.

    `vanilla_jar` is handed over as `MEGU_VANILLA_JAR`, the same data the
    reference server runs on, and Megu must then report vanilla worldgen.
    """
    endpoint = ("127.0.0.1", free_port())
    with tempfile.TemporaryDirectory(prefix="live-vanilla-diff-megu-") as tmp:
        root = Path(tmp)
        for name in ("assets", "config_packets.bin"):
            source = Path(repo_root) / name
            if source.exists():
                (root / name).symlink_to(source,
                                         target_is_directory=source.is_dir())
        # The exported vanilla pack carries the climate tree vanilla builds in
        # code; Megu's pack reader does not follow a symlinked pack root, so
        # the pack is copied.
        pack = Path(repo_root) / "datapacks" / "vanilla"
        if pack.is_dir():
            shutil.copytree(pack, root / "datapacks" / "vanilla")
        (root / "server.properties").write_text(
            server_properties(endpoint[1], seed, world_type), encoding="utf-8")
        (root / "ops.json").write_text(ops_json(PROBE_NAME), encoding="utf-8")
        env = dict(os.environ,
                   MEGU_PORT=str(endpoint[1]),
                   MEGU_BIND_ADDR="127.0.0.1",
                   MEGU_ONLINE_MODE="false",
                   MEGU_RESOURCE_PACK_URL="",
                   MEGU_ANTICHEAT="off",
                   # Anti-xray and anti-fullbright rewrite chunk blocks and
                   # light on the wire; vanilla has neither.
                   MEGU_ANTI_XRAY="false",
                   MEGU_ANTI_XRAY_UNDERGROUND="false",
                   MEGU_ANTI_FULLBRIGHT="false")
        if vanilla_jar is not None:
            env["MEGU_VANILLA_JAR"] = str(vanilla_jar)
        for key in ("MEGU_RCON_PORT", "MEGU_RCON_PASS", "MEGU_ENABLE_QUERY"):
            env.pop(key, None)
        log_path = root / "server.log"
        with log_path.open("w+b") as log:
            proc = subprocess.Popen([str(binary)], cwd=str(root), env=env,
                                    stdin=subprocess.DEVNULL, stdout=log,
                                    stderr=subprocess.STDOUT)
            try:
                wait_ready(endpoint, proc, time.monotonic() + deadline, log_path)
                if vanilla_jar is not None:
                    require_megu_vanilla_worldgen(log_path)
                yield endpoint
            finally:
                terminate(proc)


def probe_candidates(name, repo_root=None):
    """Local default locations for a launch input, in preference order."""
    root = Path(repo_root) if repo_root else Path(__file__).resolve().parents[1]
    home = Path.home()
    if name == "megu":
        return [root / "target" / "release" / "megu",
                root / "target" / "debug" / "megu",
                home / ".cache" / "megu" / "megu"]
    return [root / "server.jar",
            root / "server-files" / "server.jar",
            home / ".cache" / "megu-audit" / "load" / "vanilla" / "server.jar",
            home / ".cache" / "megu-audit" / "load" / "server.jar",
            home / ".cache" / "megu" / "vanilla" / "1.21.1" / "server.jar"]


def resolve_vanilla_jar(explicit=None):
    """--vanilla-server-jar, MEGU_VANILLA_SERVER_JAR, then local candidates."""
    if explicit:
        return Path(explicit).expanduser().resolve()
    env = os.environ.get("MEGU_VANILLA_SERVER_JAR")
    if env:
        return Path(env).expanduser().resolve()
    for candidate in probe_candidates("server.jar"):
        if candidate.is_file():
            return candidate
    return None


def resolve_megu_bin(explicit=None, repo_root=None):
    """--megu-bin, MEGU_SERVER_BIN / MEGU_BIN, then the workspace target dirs."""
    if explicit:
        return Path(explicit).expanduser().resolve()
    for key in ("MEGU_SERVER_BIN", "MEGU_BIN"):
        env = os.environ.get(key)
        if env:
            return Path(env).expanduser().resolve()
    for candidate in probe_candidates("megu", repo_root):
        if candidate.is_file():
            return candidate
    return None


def check_launch_inputs(args):
    """Fail-closed resolution of what a run needs; returns (jar, binary, missing)."""
    missing = []
    jar = None
    binary = None
    if args.mode == "dual" and not args.vanilla_endpoint:
        jar = resolve_vanilla_jar(args.vanilla_server_jar)
        if jar is None:
            missing.append(
                "vanilla 1.21.1 server jar not found: pass --vanilla-server-jar, "
                "set MEGU_VANILLA_SERVER_JAR, or attach --vanilla-endpoint")
        elif not jar.exists():
            missing.append("vanilla server jar does not exist: " + str(jar))
            jar = None
        elif not jar.is_file() or not os.access(jar, os.R_OK):
            missing.append("vanilla server jar is not a readable file: " + str(jar))
            jar = None
    if not args.megu_endpoint:
        binary = resolve_megu_bin(args.megu_bin, args.repo_root)
        if binary is None:
            missing.append(
                "megu server binary not found: pass --megu-bin, set "
                "MEGU_SERVER_BIN, build target/release/megu, or attach "
                "--megu-endpoint")
        elif not binary.exists():
            missing.append("megu server binary does not exist: " + str(binary))
            binary = None
        elif not binary.is_file() or not os.access(binary, os.X_OK):
            missing.append("megu server binary is not executable: " + str(binary))
            binary = None
    return jar, binary, missing


# ---------------------------------------------------------------------------
# Report
# ---------------------------------------------------------------------------


def _clip(value, width=54):
    if isinstance(value, list):
        text = ", ".join(str(item) for item in value) if value else "(none)"
    elif isinstance(value, dict):
        text = json.dumps(value, sort_keys=True, default=str)
    elif value is None:
        text = "(not observed)"
    else:
        text = str(value)
    return text if len(text) <= width else text[:width - 1] + "~"


def _failed_rows(report):
    if report["mode"] == "dual":
        return report["diffs"]
    return [{"section": "expectation", "field": item["name"],
             "reference": "present", "candidate": "FAIL", "reason": item["detail"]}
            for item in report["expectations"] if not item["ok"]]


def render_table(report):
    lines = ["live vanilla diff  schema=" + report["schema"]
             + "  mode=" + report["mode"]
             + "  protocol=" + str(report["protocol"]),
             "  seed=" + str(report["seed"])
             + "  world-type=" + report["world_type"]]
    for label, source in report["sources"].items():
        lines.append("  " + label.ljust(9) + " : " + str(source))
    for observation in report["observations"].values():
        if observation.get("error"):
            lines.append("  PROBE ERROR [" + str(observation.get("label")) + "] "
                         + str(observation["error"]))
    rows = _failed_rows(report)
    if rows:
        headers = ("SECTION", "FIELD", "REFERENCE", "CANDIDATE", "REASON")
        table = [[row["section"], row["field"], _clip(row["reference"]),
                  _clip(row["candidate"]), row.get("reason", "")]
                 for row in rows]
        widths = [max([len(headers[index])] + [len(line[index]) for line in table])
                  for index in range(5)]
        lines.append("")
        lines.append("  ".join(headers[index].ljust(widths[index])
                               for index in range(5)))
        lines.append("  ".join("-" * width for width in widths))
        for line in table:
            lines.append("  ".join(line[index].ljust(widths[index])
                                   for index in range(5)))
    lines.append("")
    if report["status"] == "PASS":
        lines.append("RESULT: PASS  " + str(report["invariants"])
                     + " invariants matched")
    elif report["status"] == "DIFF":
        lines.append("RESULT: DIFF  " + str(len(rows)) + " of "
                     + str(report["invariants"])
                     + " invariants failed (--json carries every value in full)")
    elif report["status"] == "SKIP":
        lines.append("RESULT: SKIP (--allow-missing)  NOT VERIFIED: "
                     + "; ".join(report["missing"]))
    else:
        lines.append("RESULT: PLAN  ready=" + str(report.get("ready")))
    return "\n".join(lines)


def render_plan_table(report):
    lines = [render_table(report), "", "launch plan:"]
    for line in report["plan"]:
        lines.append("  " + line)
    if report["plan_server_properties"]:
        lines.append("  server.properties (identical for both servers except "
                     "server-port):")
        for line in report["plan_server_properties"].splitlines():
            lines.append("    " + line)
    return "\n".join(lines)


# ---------------------------------------------------------------------------
# Runner
# ---------------------------------------------------------------------------


def build_report(args, status, observations=None, diff=None, expectations=None,
                 missing=None, plan=None, ready=None, properties_body=""):
    report = {
        "schema": SCHEMA,
        "mode": args.mode,
        "protocol": PROTOCOL,
        "seed": args.seed,
        "world_type": args.world_type,
        "status": status,
        "invariants": 0,
        "diffs": [],
        "expectations": expectations or [],
        "missing": missing or [],
        "sources": {
            "reference": args.vanilla_endpoint or args.vanilla_server_jar or "",
            "candidate": args.megu_endpoint or args.megu_bin or "",
        },
        "observations": observations or {},
    }
    if not report["sources"]["reference"]:
        report["sources"]["reference"] = "(auto-discovered vanilla server jar)"
    if not report["sources"]["candidate"]:
        report["sources"]["candidate"] = "(auto-discovered megu binary)"
    if args.mode == "megu-only":
        # No reference server runs in this mode; the pinned structure is.
        report["sources"]["reference"] = "(pinned protocol 767 structure)"
    if diff is not None:
        report["diffs"] = diff.rows
        report["invariants"] = diff.compared
    elif expectations is not None:
        report["invariants"] = len(expectations)
    if plan is not None:
        report["plan"] = plan
        report["plan_server_properties"] = properties_body
        report["ready"] = ready
    return report


def build_plan(args, jar, binary):
    """The dry-run plan: what would be launched, from where, and probed how."""
    plan = ["mode: " + args.mode,
            "java: " + args.java,
            "seed: " + str(args.seed) + "  world-type: " + args.world_type]
    if args.mode == "dual":
        if args.vanilla_endpoint:
            plan.append("vanilla: attach " + args.vanilla_endpoint)
        else:
            plan.append("vanilla: " + (" ".join(vanilla_command(
                str(jar), args.java)) if jar else "(not resolved)"))
            plan.append("vanilla cwd: fresh temp dir (eula=true, "
                        "online-mode=false, ops.json)")
    if args.megu_endpoint:
        plan.append("megu: attach " + args.megu_endpoint)
    else:
        plan.append("megu: " + (str(binary) if binary else "(not resolved)"))
        plan.append("megu cwd: fresh temp dir (assets/ + config_packets.bin "
                    "symlinked, MEGU_PORT/MEGU_BIND_ADDR set)")
    plan.append("probes: handshake(767) -> login -> configuration "
                "(0x07 registry_data, 0x0d update_tags, 0x0e known packs, "
                "0x03 finish) -> play (0x2b login, 0x27 chunk, 0x64 set_time, "
                "0x22 game_event) -> /seed, /gamerule, /scoreboard")
    return plan


def run(args):
    """Probe, diff, and return the report plus the exit code."""
    properties_body = server_properties(25565, args.seed, args.world_type)
    jar, binary, missing = check_launch_inputs(args)
    if args.dry_run:
        report = build_report(args, "PLAN", missing=missing,
                              plan=build_plan(args, jar, binary),
                              ready=not missing, properties_body=properties_body)
        if missing and not args.allow_missing:
            return report, EXIT_MISSING
        return report, EXIT_PASS
    if missing and not args.allow_missing:
        raise MissingPrerequisites(missing)
    if missing:
        return build_report(args, "SKIP", missing=missing), EXIT_PASS

    observations = {}
    with contextlib.ExitStack() as stack:
        vanilla_endpoint = None
        if args.mode == "dual":
            vanilla_endpoint = (
                parse_endpoint(args.vanilla_endpoint) if args.vanilla_endpoint
                else stack.enter_context(boot_vanilla(
                    jar, args.seed, args.world_type, args.java,
                    args.boot_timeout)))
        megu_endpoint = (
            parse_endpoint(args.megu_endpoint) if args.megu_endpoint
            else stack.enter_context(boot_megu(binary, args.repo_root,
                                               args.seed, args.world_type,
                                               args.boot_timeout,
                                               vanilla_jar=jar)))
        if vanilla_endpoint is not None:
            observations["vanilla"] = probe_observation(
                vanilla_endpoint, "vanilla", args.name, args.probe_timeout,
                args.command_timeout)
        observations["megu"] = probe_observation(
            megu_endpoint, "megu", args.name, args.probe_timeout,
            args.command_timeout)

    if args.mode == "megu-only":
        expectations = pinned_expectations(observations["megu"])
        ok = all(item["ok"] for item in expectations)
        report = build_report(args, "PASS" if ok else "DIFF",
                              observations=observations,
                              expectations=expectations)
        return report, EXIT_PASS if ok else EXIT_DIFF

    diff = diff_observations(observations["vanilla"], observations["megu"])
    report = build_report(args, "DIFF" if diff.rows else "PASS",
                          observations=observations, diff=diff)
    return report, EXIT_DIFF if diff.rows else EXIT_PASS


def build_parser():
    parser = argparse.ArgumentParser(
        prog="live_vanilla_diff.py",
        description="Live dual-server Protocol 767 differential runner: one "
                    "probe client, one official 1.21.1 server, one Megu server, "
                    "and a field-by-field diff of every observed invariant.")
    parser.add_argument("--megu-bin", default=None,
                        help="Megu server binary (else MEGU_SERVER_BIN, "
                             "MEGU_BIN, target/release/megu, target/debug/megu)")
    parser.add_argument("--vanilla-server-jar", default=None,
                        help="official 1.21.1 bundler server.jar (else "
                             "MEGU_VANILLA_SERVER_JAR, then local candidates)")
    parser.add_argument("--megu-endpoint", default=None, metavar="HOST:PORT",
                        help="attach to an already running Megu instead of booting")
    parser.add_argument("--vanilla-endpoint", default=None, metavar="HOST:PORT",
                        help="attach to an already running reference server")
    parser.add_argument("--megu-only", action="store_true",
                        help="probe Megu alone against the pinned 1.21.1 "
                             "structure; no vanilla jar needed")
    parser.add_argument("--dry-run", action="store_true",
                        help="print the resolved launch plan and probe sequence, "
                             "boot nothing")
    parser.add_argument("--allow-missing", action="store_true",
                        help="exit 0 with an explicit SKIP when an input is "
                             "absent instead of failing closed with rc=4")
    parser.add_argument("--json", action="store_true",
                        help="emit the structured report as JSON")
    parser.add_argument("--seed", type=int, default=DEFAULT_SEED,
                        help="level-seed written into both server.properties")
    parser.add_argument("--world-type", choices=("normal", "flat"),
                        default=DEFAULT_WORLD_TYPE,
                        help="level-type both servers boot with")
    parser.add_argument("--name", default=PROBE_NAME,
                        help="probe player name (op level 4, offline UUID)")
    parser.add_argument("--java", default="java", help="java executable")
    parser.add_argument("--repo-root", default=None,
                        help="workspace root for target/ discovery and the "
                             "assets/ + config_packets.bin symlinks")
    parser.add_argument("--boot-timeout", type=float,
                        default=DEFAULT_BOOT_TIMEOUT,
                        help="seconds to wait for a server to answer the status ping")
    parser.add_argument("--probe-timeout", type=float,
                        default=DEFAULT_PROBE_TIMEOUT,
                        help="socket timeout for one probe read")
    parser.add_argument("--command-timeout", type=float,
                        default=DEFAULT_COMMAND_TIMEOUT,
                        help="seconds to wait for one command roundtrip")
    return parser


def main(argv=None):
    args = build_parser().parse_args(argv)
    # Launch inputs must be absolute before any server boots: the servers run
    # with cwd inside a TemporaryDirectory, so a relative --megu-bin or
    # --vanilla-server-jar would resolve against the wrong directory there.
    args.repo_root = str(Path(
        args.repo_root or Path(__file__).resolve().parents[1]
    ).expanduser().resolve())
    args.mode = "megu-only" if args.megu_only else "dual"
    if args.mode == "megu-only" and args.vanilla_endpoint:
        print("ERROR: --megu-only does not take --vanilla-endpoint",
              file=sys.stderr)
        return EXIT_ERROR
    try:
        report, code = run(args)
    except MissingPrerequisites as exc:
        print("MISSING prerequisites (fail closed, rc=" + str(EXIT_MISSING) + "):",
              file=sys.stderr)
        for line in exc.missing:
            print("  - " + line, file=sys.stderr)
        print("  pass --allow-missing to skip with an explicit SKIP result",
              file=sys.stderr)
        return EXIT_MISSING
    except (ProbeError, OSError) as exc:
        print("ERROR: " + str(exc), file=sys.stderr)
        return EXIT_ERROR
    if args.json:
        print(json.dumps(report, indent=2, sort_keys=True, default=str))
    elif args.dry_run:
        print(render_plan_table(report))
    else:
        print(render_table(report))
    return code


if __name__ == "__main__":
    sys.exit(main())
