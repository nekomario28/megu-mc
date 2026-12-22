#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Zero-setup Protocol 767 singleplayer E2E harness.

Vanilla reference owners named by this harness (server side, `megu`):

* the configuration exchange (`ServerConfigurationPacketListenerImpl`): the
  `select_known_packs` offer, one `registry_data` packet per synced registry,
  `update_tags`, and the `finish_configuration` handshake;
* `PlayerList.placeNewPlayer`: `login` (0x2b) then the chunk stream
  (`level_chunk_with_light` 0x27) paced by `chunk_batch_finished` (0x0c);
* `ServerLevel.save`: the durable overlay members plus their snapshot index.

Megu owners of the same behavior:

* `src/play_protocol.rs::synthesize_vanilla_config_packets` builds the whole
  configuration stream from the resolved vanilla datapack when no
  `config_packets.bin` capture exists;
* `src/block_registry.rs::BReg::load_paths` synthesizes every physical fact
  column from `blocks_1211.json` when the rest of the version pack is absent;
* `src/save_v2.rs::publish_world_snapshot` writes `world_overlay.bin` and
  `world_snapshot_manifest.bin`.

This harness proves one specific claim: a player can boot, join, receive
chunks, save, and reload a singleplayer world using **only** a vanilla 1.21.1
JAR and `blocks_1211.json` -- no `config_packets.bin`, no `datapacks/vanilla`,
no `assets/block_states_1211.json`, and no Python/Java runtime generation step.

It consumes prebuilt inputs and never builds anything (no cargo, no rustc, no
java, no downloader). A missing input skips observably; a provided-but-invalid
input is a failure, never a skip.

Configuration (all three, or none):

    MEGU_ZERO_SETUP_BIN          prebuilt `megu` server binary
    MEGU_ZERO_SETUP_JAR          vanilla 1.21.1 server JAR (bundler output)
    MEGU_ZERO_SETUP_BLOCKS_JSON  generated assets/blocks_1211.json

The spawned server receives `MEGU_VANILLA_JAR`, `MEGU_VERSION_DIR` and
`MEGU_WORLD_DIR` pointing into a throwaway sandbox tree whose only asset is
`assets/blocks_1211.json`; every other runtime input is deliberately absent so
the zero-setup path is the one under test.

Usage:

    python3 tests/zero_setup_singleplayer_test.py --self-test   # hermetic
    MEGU_ZERO_SETUP_BIN=... MEGU_ZERO_SETUP_JAR=... \\
        MEGU_ZERO_SETUP_BLOCKS_JSON=... \\
        python3 tests/zero_setup_singleplayer_test.py           # live

Exit status: 0 when every executed check passes or the run skips with a
printed reason; 1 on any FAIL; 2 on usage errors.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import zlib

PROTOCOL_VERSION = 767
PLAYER_NAME = "ZeroSetupPlayer"
DEFAULT_VIEW_DISTANCE = 2
WORLD_SEED = "12026"

MIN_REGISTRY_PACKETS = 10
MIN_PLAY_CHUNKS = 25

# How long one chunk batch ask may be answered with, in chunks per tick.
CHUNK_BATCH_DESIRED = 30.0

MAX_PACKET_BYTES = 16 * 1024 * 1024
MAX_STRING_BYTES = 32767
MAX_NBT_COLLECTION = 1_048_576
MAX_NBT_DEPTH = 512
MAX_LIGHT_MASK_LONGS = 8  # 384/16 + 2 light sections fit in two words

READY_TIMEOUT = 120.0
LOGIN_TIMEOUT = 60.0
PLAY_TIMEOUT = 180.0
SHUTDOWN_TIMEOUT = 30.0

# ---------------------------------------------------------------------------
# Protocol 767 (Minecraft 1.21.1) packet ids
#
# Only the ids this harness must answer or observe are named; anything else is
# counted as unknown instead of being guessed at.
# ---------------------------------------------------------------------------

LOGIN_S2C_DISCONNECT = 0x00
LOGIN_S2C_SUCCESS = 0x02
LOGIN_S2C_SET_COMPRESSION = 0x03
LOGIN_C2S_START = 0x00
LOGIN_C2S_ACKNOWLEDGED = 0x03

CONFIG_S2C_CUSTOM_PAYLOAD = 0x01
CONFIG_S2C_DISCONNECT = 0x02
CONFIG_S2C_FINISH = 0x03
CONFIG_S2C_KEEP_ALIVE = 0x04
CONFIG_S2C_PING = 0x05
CONFIG_S2C_REGISTRY_DATA = 0x07
CONFIG_S2C_UPDATE_TAGS = 0x0D
CONFIG_S2C_SELECT_KNOWN_PACKS = 0x0E
CONFIG_C2S_CLIENT_INFORMATION = 0x00
CONFIG_C2S_FINISH_ACKNOWLEDGED = 0x03
CONFIG_C2S_KEEP_ALIVE = 0x04
CONFIG_C2S_PONG = 0x05
CONFIG_C2S_SELECT_KNOWN_PACKS = 0x07

PLAY_C2S_CONFIRM_TELEPORT = 0x00
PLAY_C2S_CHUNK_BATCH_RECEIVED = 0x08
PLAY_C2S_KEEP_ALIVE = 0x18
PLAY_S2C_CHUNK_BATCH_FINISHED = 0x0C
PLAY_S2C_CHUNK_BATCH_START = 0x0D
PLAY_S2C_DISCONNECT = 0x1D
PLAY_S2C_KEEP_ALIVE = 0x26
PLAY_S2C_LEVEL_CHUNK_WITH_LIGHT = 0x27
PLAY_S2C_LOGIN = 0x2B
PLAY_S2C_SYNCHRONIZE_POSITION = 0x40

HANDSHAKE_NEXT_STATE_LOGIN = 2

# ---------------------------------------------------------------------------
# Zero-setup sandbox contract
# ---------------------------------------------------------------------------

SANDBOX_ASSET = "assets/blocks_1211.json"
SANDBOX_FORBIDDEN_PATHS = (
    "config_packets.bin",
    "datapacks",
    "assets/block_states_1211.json",
)

# Markers the server prints only when it runs the zero-setup paths. They are
# the observable evidence that the test measured synthesis, not a leftover
# generated artifact from a previous build.
ZERO_SETUP_REGISTRY_MARKER = "synthesized block-state facts"
ZERO_SETUP_CONFIG_MARKER = "configuration stream synthesised from the datapack"
ZERO_SETUP_JAR_MARKER = "vanilla datapack data loaded from"
ZERO_SETUP_WORLDGEN_MARKER = "vanilla datapack worldgen active"

# `MinecraftServer.setInitialSpawn` is only reached while the Overworld overlay
# is absent (`fresh_world`), so a second boot that still names one of these has
# not loaded the world boot 1 saved.
FRESH_WORLD_SPAWN_MARKERS = (
    "vanilla world spawn at",
    "safe world spawn at",
)

# Stderr text that must never appear during a clean session. Note that Megu's
# clean listener-shutdown summary prints `panicked=0`; we match actual panic
# reports and non-zero panic counters instead of the bare substring `panic`.
FATAL_STDERR_MARKERS = (
    "panicked at",
    "panic:",
    "fatal runtime error",
    "world save failed",
    "configuration exchange not ready",
    "missing config_packets.bin and no complete vanilla datapack stream",
    "segmentation fault",
    "stack overflow",
)


class ProtocolError(Exception):
    """A wire payload violated the Protocol 767 framing or a packet body."""


class SessionError(Exception):
    """The session could not reach the state the scenario requires."""


class SandboxError(Exception):
    """The sandbox tree carries artifacts the zero-setup claim excludes."""


# ---------------------------------------------------------------------------
# Wire codec
# ---------------------------------------------------------------------------


def varint(value):
    """Encode one protocol VarInt (unsigned 32-bit range)."""
    if not isinstance(value, int) or isinstance(value, bool):
        raise ProtocolError(f"VarInt needs an int, got {type(value).__name__}")
    if value < 0 or value > 0xFFFFFFFF:
        raise ProtocolError(f"VarInt out of range: {value}")
    out = bytearray()
    while True:
        byte = value & 0x7F
        value >>= 7
        if value:
            out.append(byte | 0x80)
        else:
            out.append(byte)
            return bytes(out)


def read_varint(data, pos=0):
    """Decode one protocol VarInt, returning `(value, next_pos)`."""
    value = 0
    for index in range(5):
        if pos >= len(data):
            raise ProtocolError("truncated VarInt")
        byte = data[pos]
        pos += 1
        value |= (byte & 0x7F) << (7 * index)
        if not byte & 0x80:
            if index == 4 and byte > 0x0F:
                raise ProtocolError("VarInt overflows 32 bits")
            return value, pos
    raise ProtocolError("oversized VarInt")


def encode_string(text):
    raw = text.encode("utf-8")
    if len(raw) > MAX_STRING_BYTES:
        raise ProtocolError(f"string too long: {len(raw)} bytes")
    return varint(len(raw)) + raw


def frame(packet_id, body=b"", threshold=-1):
    """Length-prefix one packet for the wire, honouring negotiated compression.

    `threshold` is the value from `Set Compression`; a negative threshold means
    compression was never negotiated and every frame is a bare packet.
    """
    packet = varint(packet_id) + body
    if threshold < 0:
        inner = packet
    elif len(packet) < threshold:
        inner = varint(0) + packet
    else:
        inner = varint(len(packet)) + zlib.compress(packet)
    return varint(len(inner)) + inner


def unframe(payload, threshold=-1):
    """Inverse of `frame` for one received frame (its length prefix removed)."""
    if threshold < 0:
        return payload
    data_length, pos = read_varint(payload, 0)
    rest = payload[pos:]
    if data_length == 0:
        if len(rest) >= threshold:
            raise ProtocolError("uncompressed frame meets the compression threshold")
        return rest
    if not threshold <= data_length <= MAX_PACKET_BYTES:
        raise ProtocolError(f"invalid decompressed length {data_length}")
    try:
        packet = zlib.decompress(rest)
    except zlib.error as error:
        raise ProtocolError(f"invalid zlib frame body: {error}") from None
    if len(packet) != data_length:
        raise ProtocolError(
            f"decompressed length {len(packet)} != declared {data_length}"
        )
    return packet


def split_packet(packet):
    """Split one decoded frame into `(packet_id, body)`."""
    packet_id, pos = read_varint(packet, 0)
    return packet_id, packet[pos:]


class Reader:
    """Bounds-checked reader over one packet body."""

    __slots__ = ("data", "pos")

    def __init__(self, data, pos=0):
        self.data = data
        self.pos = pos

    def remaining(self):
        return len(self.data) - self.pos

    def end(self):
        if self.pos != len(self.data):
            raise ProtocolError(f"{self.remaining()} unparsed trailing byte(s)")

    def take(self, count):
        if count < 0 or count > self.remaining():
            raise ProtocolError(f"truncated field: want {count}, have {self.remaining()}")
        part = self.data[self.pos:self.pos + count]
        self.pos += count
        return part

    def number(self, layout):
        return struct.unpack(layout, self.take(struct.calcsize(layout)))[0]

    def u8(self):
        return self.number(">B")

    def i8(self):
        return self.number(">b")

    def u16(self):
        return self.number(">H")

    def i32(self):
        return self.number(">i")

    def i64(self):
        return self.number(">q")

    def u64(self):
        return self.number(">Q")

    def f32(self):
        return self.number(">f")

    def boolean(self):
        value = self.u8()
        if value > 1:
            raise ProtocolError(f"boolean byte {value} is not 0 or 1")
        return bool(value)

    def varint(self):
        value, self.pos = read_varint(self.data, self.pos)
        return value

    def string(self, limit=MAX_STRING_BYTES):
        length = self.varint()
        if length > limit:
            raise ProtocolError(f"string of {length} bytes exceeds {limit}")
        raw = self.take(length)
        try:
            return raw.decode("utf-8")
        except UnicodeDecodeError:
            raise ProtocolError("string is not valid UTF-8") from None

    def skip_nbt(self):
        """Skip one network-NBT tag: a type byte followed by its payload."""
        self.skip_nbt_payload(self.u8(), 0)

    def skip_nbt_payload(self, tag, depth):
        if depth > MAX_NBT_DEPTH:
            raise ProtocolError("NBT nesting limit exceeded")
        if tag == 0:
            return
        fixed = {1: 1, 2: 2, 3: 4, 4: 8, 5: 4, 6: 8}.get(tag)
        if fixed is not None:
            self.take(fixed)
            return
        if tag == 7:
            self.take(self.i32())
            return
        if tag == 8:
            self.take(self.u16())
            return
        if tag == 9:
            child = self.u8()
            for _ in range(self._collection(self.i32(), 0)):
                self.skip_nbt_payload(child, depth + 1)
            return
        if tag == 10:
            while True:
                child = self.u8()
                if child == 0:
                    return
                self.take(self.u16())
                self.skip_nbt_payload(child, depth + 1)
        if tag == 11:
            self.take(4 * self._collection(self.i32(), 4))
            return
        if tag == 12:
            self.take(8 * self._collection(self.i32(), 8))
            return
        raise ProtocolError(f"unknown NBT tag {tag}")

    def _collection(self, count, element_bytes):
        if not 0 <= count <= MAX_NBT_COLLECTION:
            raise ProtocolError(f"NBT collection length {count} out of range")
        if count * element_bytes > self.remaining() and element_bytes:
            raise ProtocolError("NBT collection longer than the packet body")
        return count


def client_information(view_distance):
    """Configuration `client_information` (0x00) body, vanilla field order."""
    return (
        encode_string("en_us")
        + struct.pack(">b", view_distance)
        + bytes([0])          # chat mode: full
        + bytes([1])          # chat colors
        + bytes([127])        # displayed skin parts
        + bytes([1])          # main hand: right
        + bytes([0])          # text filtering off
        + bytes([1])          # allow server listings
    )


def offline_uuid(name):
    """Offline-mode UUID: MD5 of `OfflinePlayer:<name>` with v3/variant bits."""
    digest = bytearray(hashlib.md5(("OfflinePlayer:" + name).encode()).digest())
    digest[6] = (digest[6] & 0x0F) | 0x30
    digest[8] = (digest[8] & 0x3F) | 0x80
    return bytes(digest)


def decode_reason(body):
    """Best-effort text of a Disconnect body (a bare JSON text component)."""
    reader = Reader(body)
    try:
        tag = reader.u8()
        if tag == 8:
            return reader.string(MAX_NBT_COLLECTION)
        return f"<{len(body)}-byte component>"
    except ProtocolError:
        return f"<{len(body)}-byte component>"


def decode_join_game(body):
    """`login` (0x2b) body, vanilla `ClientboundLoginPacket` field order."""
    reader = Reader(body)
    entity_id = reader.i32()
    hardcore = reader.boolean()
    dimension_count = reader.varint()
    if dimension_count > 65536:
        raise ProtocolError(f"dimension count {dimension_count} out of range")
    dimensions = [reader.string() for _ in range(dimension_count)]
    max_players = reader.varint()
    view_distance = reader.varint()
    simulation_distance = reader.varint()
    reduced_debug = reader.boolean()
    respawn_screen = reader.boolean()
    limited_crafting = reader.boolean()
    dimension_type = reader.varint()
    dimension_name = reader.string()
    hashed_seed = reader.i64()
    game_mode = reader.u8()
    previous_game_mode = reader.i8()
    is_debug = reader.boolean()
    is_flat = reader.boolean()
    if reader.boolean():
        reader.string()   # death dimension name
        reader.take(8)    # death location
    portal_cooldown = reader.varint()
    enforces_secure_chat = reader.boolean()
    reader.end()
    return {
        "entity_id": entity_id,
        "hardcore": hardcore,
        "dimensions": dimensions,
        "max_players": max_players,
        "view_distance": view_distance,
        "simulation_distance": simulation_distance,
        "reduced_debug": reduced_debug,
        "respawn_screen": respawn_screen,
        "limited_crafting": limited_crafting,
        "dimension_type": dimension_type,
        "dimension_name": dimension_name,
        "hashed_seed": hashed_seed,
        "game_mode": game_mode,
        "previous_game_mode": previous_game_mode,
        "is_debug": is_debug,
        "is_flat": is_flat,
        "portal_cooldown": portal_cooldown,
        "enforces_secure_chat": enforces_secure_chat,
    }


def decode_chunk_envelope(body):
    """Structural decode of one `level_chunk_with_light` (0x27) body.

    The block-state palettes themselves are not re-derived here; what is checked
    is the container vanilla and megu agree on: coordinates, heightmaps NBT, the
    section byte blob, the block-entity list, and four light masks with light
    arrays whose lengths match their masks.
    """
    reader = Reader(body)
    x = reader.i32()
    z = reader.i32()
    heightmaps = reader.u8()
    if heightmaps not in (0, 10):
        raise ProtocolError(f"heightmaps tag {heightmaps} is not a compound")
    reader.skip_nbt_payload(heightmaps, 0)
    data_length = reader.varint()
    if data_length > MAX_PACKET_BYTES:
        raise ProtocolError(f"chunk section blob of {data_length} bytes")
    reader.take(data_length)
    block_entities = reader.varint()
    if block_entities > 65536:
        raise ProtocolError(f"block entity count {block_entities} out of range")
    for _ in range(block_entities):
        reader.take(3)   # packed local x/z and signed y
        reader.varint()  # block entity type
        reader.skip_nbt()
    masks = []
    for _ in range(4):
        words = reader.varint()
        if words > MAX_LIGHT_MASK_LONGS:
            raise ProtocolError(f"light mask of {words} long(s) is out of range")
        mask = 0
        for index in range(words):
            mask |= reader.u64() << (64 * index)
        masks.append(mask)
    if masks[0] & masks[2] or masks[1] & masks[3]:
        raise ProtocolError("light masks overlap their empty counterparts")
    for mask in masks[:2]:
        length = reader.varint()
        if length != bin(mask).count("1"):
            raise ProtocolError(
                f"light array count {length} does not match mask popcount "
                f"{bin(mask).count('1')}"
            )
        for _ in range(length):
            nibbles = reader.varint()
            if nibbles != 2048:
                raise ProtocolError(f"light array nibble count {nibbles} != 2048")
            reader.take(nibbles)
    reader.end()
    return {
        "x": x,
        "z": z,
        "section_bytes": data_length,
        "block_entities": block_entities,
        "light_masks": masks,
    }


# ---------------------------------------------------------------------------
# Zero-setup sandbox contract
# ---------------------------------------------------------------------------


def blocks_json_problems(path):
    """Mirror `block_registry::validate_synthesized_blocks` on one JSON file.

    The server only synthesizes its physical fact columns when the block list
    itself is complete: state ids start at 0, are contiguous, and the default
    state of every block lies inside its own range. A fixture that fails this
    would send the server down a different path than the one under test.
    """
    problems = []
    try:
        raw = Path(path).read_text(encoding="utf-8")
    except OSError as error:
        return [f"{path}: unreadable: {error}"]
    try:
        blocks = json.loads(raw)
    except json.JSONDecodeError as error:
        return [f"{path}: invalid JSON: {error}"]
    if not isinstance(blocks, list) or not blocks:
        return [f"{path}: expected a non-empty block list"]
    next_state = 0
    names = set()
    for index, block in enumerate(blocks):
        if not isinstance(block, dict):
            problems.append(f"{path}: entry {index} is not an object")
            break
        name = block.get("name")
        if not isinstance(name, str) or not name:
            problems.append(f"{path}: entry {index} has no name")
            break
        if index == 0 and name != "air":
            problems.append(f"{path}: the first block is {name!r}, not 'air'")
            break
        if name in names:
            problems.append(f"{path}: duplicate block name {name!r}")
            break
        names.add(name)
        low = block.get("minStateId")
        high = block.get("maxStateId")
        default = block.get("defaultState", low)
        if not all(isinstance(value, int) for value in (low, high, default)):
            problems.append(f"{path}: block {name!r} lacks integer state ids")
            break
        if low != next_state or not low <= default <= high or high > 65535:
            problems.append(
                f"{path}: block {name!r} occupies {low}..{high} "
                f"(default {default}) where {next_state} was expected"
            )
            break
        next_state = high + 1
    if problems:
        return problems
    if next_state == 0:
        return [f"{path}: the block list declares no block states"]
    return []


def validate_zero_setup_tree(root):
    """Fail-closed check that a sandbox tree carries the zero-setup inputs only.

    Returns the list of problems. An empty list is the only acceptable result:
    a present-but-unreadable asset, a stray generated table, or a datapack all
    mean the session would prove nothing about the zero-setup path.
    """
    root = Path(root)
    problems = []
    if not root.is_dir():
        return [f"the sandbox root {root} is not a directory"]
    for relative in SANDBOX_FORBIDDEN_PATHS:
        candidate = root / relative
        if candidate.exists() or candidate.is_symlink():
            problems.append(f"{relative} must not exist in a zero-setup tree")
    asset = root / SANDBOX_ASSET
    if not asset.is_file():
        problems.append(f"{SANDBOX_ASSET} is missing")
    else:
        if asset.is_symlink():
            problems.append(
                f"{SANDBOX_ASSET} is a symlink; a shared assets/ tree would "
                "reintroduce every generated table this tree must lack"
            )
        problems.extend(blocks_json_problems(asset))
    assets_dir = root / "assets"
    if assets_dir.is_dir():
        unexpected = sorted(
            path.name for path in assets_dir.iterdir() if path.name != asset.name
        )
        if unexpected:
            problems.append(
                "assets/ must hold only blocks_1211.json, found "
                + ", ".join(unexpected)
            )
    return problems


def make_sandbox(root, blocks_source):
    """Build the throwaway zero-setup tree and return its paths.

    Raises `SandboxError` when the copied asset would let the session prove
    something other than the zero-setup path.
    """
    root = Path(root)
    assets = root / "assets"
    world = root / "world"
    assets.mkdir(parents=True, exist_ok=True)
    world.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(Path(blocks_source), assets / "blocks_1211.json")
    problems = validate_zero_setup_tree(root)
    if problems:
        raise SandboxError("\n  ".join(problems))
    return {"root": root, "assets": assets, "world": world, "version_dir": assets}


# ---------------------------------------------------------------------------
# Client
# ---------------------------------------------------------------------------


class Protocol767Client:
    """Minimal Protocol 767 client: handshake, login, configuration, play."""

    def __init__(self, port, name=PLAYER_NAME, view_distance=DEFAULT_VIEW_DISTANCE,
                 login_timeout=LOGIN_TIMEOUT, play_timeout=PLAY_TIMEOUT):
        self.port = port
        self.name = name
        self.view_distance = view_distance
        self.login_timeout = login_timeout
        self.play_timeout = play_timeout
        self.sock = None
        self.compression = -1
        self.registries = []
        self.registry_packets = 0
        self.tag_packets = 0
        self.known_pack_offers = 0
        self.finish_packets = 0
        self.custom_payloads = 0
        self.join_game = None
        self.chunks = {}
        self.chunk_batches = 0
        self.keep_alives = 0
        self.teleports = 0
        self.unknown = {}

    # -- transport ---------------------------------------------------------

    def open(self):
        self.sock = socket.create_connection(("127.0.0.1", self.port),
                                             timeout=self.login_timeout)
        self.sock.settimeout(self.login_timeout)

    def close(self):
        if self.sock is None:
            return
        try:
            self.sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        try:
            self.sock.close()
        finally:
            self.sock = None

    def __enter__(self):
        return self

    def __exit__(self, *exc_info):
        self.close()

    def _recv_exact(self, count):
        buf = bytearray()
        while len(buf) < count:
            chunk = self.sock.recv(count - len(buf))
            if not chunk:
                raise SessionError("the server closed the connection")
            buf.extend(chunk)
        return bytes(buf)

    def _recv_varint(self):
        value = 0
        for index in range(5):
            byte = self._recv_exact(1)[0]
            value |= (byte & 0x7F) << (7 * index)
            if not byte & 0x80:
                return value
        raise SessionError("oversized VarInt in a frame length")

    def _recv_frame(self):
        length = self._recv_varint()
        if length <= 0 or length > MAX_PACKET_BYTES:
            raise SessionError(f"invalid frame length {length}")
        return self._recv_exact(length)

    def send(self, packet_id, body=b""):
        self.sock.sendall(frame(packet_id, body, self.compression))

    def recv(self):
        packet = unframe(self._recv_frame(), self.compression)
        return split_packet(packet)

    # -- phases ------------------------------------------------------------

    def handshake(self):
        self.send(
            LOGIN_C2S_START,
            varint(PROTOCOL_VERSION)
            + encode_string("localhost")
            + struct.pack(">H", self.port)
            + varint(HANDSHAKE_NEXT_STATE_LOGIN),
        )

    def login(self):
        self.handshake()
        self.send(LOGIN_C2S_START, encode_string(self.name) + offline_uuid(self.name))
        packet_id, body = self.recv()
        if packet_id == LOGIN_S2C_SET_COMPRESSION:
            threshold, pos = read_varint(body, 0)
            if pos != len(body):
                raise SessionError("malformed set compression body")
            self.compression = threshold
            packet_id, body = self.recv()
        if packet_id == LOGIN_S2C_DISCONNECT:
            raise SessionError(f"login refused: {decode_reason(body)}")
        if packet_id != LOGIN_S2C_SUCCESS:
            raise SessionError(
                f"expected login success 0x02, got 0x{packet_id:02x}"
            )
        self.send(LOGIN_C2S_ACKNOWLEDGED)

    def configure(self):
        """Run the configuration exchange to `finish_configuration`."""
        sent_information = False
        deadline = time.monotonic() + self.login_timeout
        while True:
            if time.monotonic() > deadline:
                raise SessionError("the configuration phase timed out")
            packet_id, body = self.recv()
            if packet_id == CONFIG_S2C_SELECT_KNOWN_PACKS:
                self.known_pack_offers += 1
                if not sent_information:
                    self.send(CONFIG_C2S_CLIENT_INFORMATION,
                              client_information(self.view_distance))
                    sent_information = True
                # Vanilla answers the offer with the packs it carries; this
                # client carries none, so the server must synthesize the stream.
                self.send(CONFIG_C2S_SELECT_KNOWN_PACKS, varint(0))
            elif packet_id == CONFIG_S2C_REGISTRY_DATA:
                self.registry_packets += 1
                self._note_registry(body)
            elif packet_id == CONFIG_S2C_UPDATE_TAGS:
                self.tag_packets += 1
            elif packet_id == CONFIG_S2C_PING:
                self.send(CONFIG_C2S_PONG, body)
            elif packet_id in (CONFIG_S2C_KEEP_ALIVE, CONFIG_S2C_DISCONNECT) \
                    and len(body) == 8:
                # Vanilla's configuration keep-alive is 0x04. Some builds spell
                # it 0x02; an 8-byte body distinguishes it from a Disconnect
                # (whose body is a text component) without guessing.
                self.send(CONFIG_C2S_KEEP_ALIVE, body)
            elif packet_id == CONFIG_S2C_DISCONNECT:
                raise SessionError(f"configuration refused: {decode_reason(body)}")
            elif packet_id == CONFIG_S2C_CUSTOM_PAYLOAD:
                # NeoForge negotiation prologue; a vanilla peer ignores it.
                self.custom_payloads += 1
            elif packet_id == CONFIG_S2C_FINISH:
                self.finish_packets += 1
                self.send(CONFIG_C2S_FINISH_ACKNOWLEDGED)
                return
            else:
                self.unknown[packet_id] = self.unknown.get(packet_id, 0) + 1

    def _note_registry(self, body):
        reader = Reader(body)
        name = reader.string()
        count = reader.varint()
        if count > 65536:
            raise ProtocolError(f"registry {name} declares {count} entries")
        for _ in range(count):
            reader.string()
            if reader.boolean():
                reader.skip_nbt()
        reader.end()
        self.registries.append(name)

    def play(self, min_chunks=MIN_PLAY_CHUNKS):
        """Read play packets until `min_chunks` chunks are held, answering acks."""
        deadline = time.monotonic() + self.play_timeout
        while len(self.chunks) < min_chunks:
            if time.monotonic() > deadline:
                raise SessionError(
                    f"only {len(self.chunks)} chunk(s) of {min_chunks} arrived; "
                    f"unknown play packets: {self.unknown}"
                )
            packet_id, body = self.recv()
            self._play_packet(packet_id, body)
        return len(self.chunks)

    def _play_packet(self, packet_id, body):
        if packet_id == PLAY_S2C_LOGIN:
            self.join_game = decode_join_game(body)
        elif packet_id == PLAY_S2C_LEVEL_CHUNK_WITH_LIGHT:
            envelope = decode_chunk_envelope(body)
            self.chunks[(envelope["x"], envelope["z"])] = envelope
        elif packet_id == PLAY_S2C_CHUNK_BATCH_FINISHED:
            self.chunk_batches += 1
            self.send(PLAY_C2S_CHUNK_BATCH_RECEIVED,
                      struct.pack(">f", CHUNK_BATCH_DESIRED))
        elif packet_id == PLAY_S2C_CHUNK_BATCH_START:
            pass  # the start marker carries no size; only the finished one is acked
        elif packet_id == PLAY_S2C_KEEP_ALIVE:
            self.keep_alives += 1
            self.send(PLAY_C2S_KEEP_ALIVE, body)
        elif packet_id == PLAY_S2C_SYNCHRONIZE_POSITION:
            self.teleports += 1
            self.send(PLAY_C2S_CONFIRM_TELEPORT, varint(Reader(body).varint()))
        elif packet_id == PLAY_S2C_DISCONNECT:
            raise SessionError(f"disconnected in play: {decode_reason(body)}")
        else:
            self.unknown[packet_id] = self.unknown.get(packet_id, 0) + 1


# ---------------------------------------------------------------------------
# Server process
# ---------------------------------------------------------------------------


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


class ServerProcess:
    """One `megu` process pinned to a loopback port and a sandbox world dir."""

    def __init__(self, binary, env, cwd):
        self.binary = Path(binary)
        self.env = env
        self.cwd = Path(cwd)
        self.proc = None
        self.lines = []
        self._reader = None

    def start(self):
        options = {}
        if os.name == "posix":
            # One process group, so shutdown reaches every thread-owned child.
            options["start_new_session"] = True
        elif hasattr(subprocess, "CREATE_NEW_PROCESS_GROUP"):
            options["creationflags"] = subprocess.CREATE_NEW_PROCESS_GROUP
        self.proc = subprocess.Popen(
            [str(self.binary)],
            cwd=str(self.cwd),
            env=self.env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
            bufsize=1,
            **options,
        )
        self._reader = threading.Thread(target=self._drain, daemon=True)
        self._reader.start()

    def _drain(self):
        stream = self.proc.stderr
        if stream is None:
            return
        for line in stream:
            self.lines.append(line.rstrip("\n"))

    def stderr_text(self):
        return "\n".join(self.lines)

    def wait_listening(self, timeout=READY_TIMEOUT):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if self.proc.poll() is not None:
                raise SessionError(
                    f"the server exited before listening (code {self.proc.returncode})"
                    f"; stderr tail:\n{self.stderr_tail()}"
                )
            try:
                with socket.create_connection(
                        ("127.0.0.1", int(self.env["MEGU_PORT"])), timeout=2):
                    return
            except OSError:
                time.sleep(0.2)
        raise SessionError(f"the server never listened; stderr tail:\n{self.stderr_tail()}")

    def stderr_tail(self, count=20):
        return "\n".join(self.lines[-count:])

    def terminate(self, timeout=SHUTDOWN_TIMEOUT):
        """SIGTERM the process group and return the exit code."""
        if self.proc is None:
            return None
        if self.proc.poll() is None:
            try:
                if os.name == "posix":
                    os.killpg(os.getpgid(self.proc.pid), signal.SIGTERM)
                else:
                    self.proc.terminate()
            except (ProcessLookupError, OSError):
                pass
        try:
            code = self.proc.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            self._kill()
            return None
        self._join_reader()
        return code

    def _kill(self):
        try:
            if os.name == "posix":
                os.killpg(os.getpgid(self.proc.pid), signal.SIGKILL)
            else:
                self.proc.kill()
        except (ProcessLookupError, OSError):
            pass
        try:
            self.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            pass
        self._join_reader()

    def _join_reader(self):
        if self._reader is not None:
            self._reader.join(timeout=5)
            self._reader = None
        for stream in (self.proc.stdout, self.proc.stderr):
            if stream is not None:
                stream.close()


def server_environment(port, jar, version_dir, world_dir):
    """Child environment for one zero-setup boot.

    Every inherited `MEGU_*` override is dropped first: the sandbox must decide
    the whole configuration, or a developer's ambient setup could supply the
    very artifacts this harness checks are absent.

    `MEGU_WG=old` is deliberately NOT set. That switch installs the legacy
    generator and skips `worldgen::init_overworld`, so it would let the run
    pass while the claim under test - that a 1.21.1 JAR alone supplies worldgen
    - stayed unproven. The default path installs vanilla datapack worldgen and
    prints `ZERO_SETUP_WORLDGEN_MARKER`; a build that cannot build the
    generator from the JAR exits 2 with the reason on stderr, which is the
    failure this harness must surface rather than mask.
    """
    env = {key: value for key, value in os.environ.items()
           if not key.startswith("MEGU_")}
    env.update({
        "MEGU_BIND_ADDR": "127.0.0.1",
        "MEGU_PORT": str(port),
        "MEGU_SEED": WORLD_SEED,
        "MEGU_RESOURCE_PACK_URL": "",
        "MEGU_VANILLA_JAR": str(jar),
        "MEGU_VERSION_DIR": str(version_dir),
        "MEGU_WORLD_DIR": str(world_dir),
    })
    return env


# ---------------------------------------------------------------------------
# Check reporting
# ---------------------------------------------------------------------------


class Report:
    """PASS/FAIL/SKIP lines with per-check detail, in installer_e2e's shape."""

    def __init__(self):
        self.rows = []

    def pass_(self, name):
        self.rows.append(("PASS", name, []))

    def fail(self, name, detail):
        details = detail if isinstance(detail, list) else [str(detail)]
        self.rows.append(("FAIL", name, details))

    def require(self, name, condition, detail):
        """Record PASS/FAIL from one condition, so a run reports every check."""
        if condition:
            self.pass_(name)
            return True
        self.fail(name, detail)
        return False

    def failures(self):
        return sum(1 for status, _, _ in self.rows if status == "FAIL")

    def emit(self, label):
        for status, name, details in self.rows:
            print(f"{status:4} {name}")
            for detail in details:
                print(f"      - {detail}")
        passed = sum(1 for status, _, _ in self.rows if status == "PASS")
        skipped = sum(1 for status, _, _ in self.rows if status == "SKIP")
        failed = self.failures()
        print(f"{label}: {passed} passed, {skipped} skipped, {failed} failed")
        return 1 if failed else 0


def stderr_fatal_lines(text):
    hits = []
    for line in text.splitlines():
        low = line.lower()
        if any(marker in low for marker in FATAL_STDERR_MARKERS):
            hits.append(line)
            continue
        if "panicked=" in low and "panicked=0" not in low:
            hits.append(line)
    return hits


def missing_zero_setup_markers(text):
    return [f"no observable synthesis marker: {marker!r}"
            for marker in (
                ZERO_SETUP_REGISTRY_MARKER,
                ZERO_SETUP_CONFIG_MARKER,
                ZERO_SETUP_JAR_MARKER,
                ZERO_SETUP_WORLDGEN_MARKER,
            ) if marker not in text]


# ---------------------------------------------------------------------------
# Live run
# ---------------------------------------------------------------------------


def _input_problems(binary, jar, blocks_json):
    problems = []
    for env_name, value in (
        ("MEGU_ZERO_SETUP_BIN", binary),
        ("MEGU_ZERO_SETUP_JAR", jar),
        ("MEGU_ZERO_SETUP_BLOCKS_JSON", blocks_json),
    ):
        if not value:
            problems.append(f"{env_name} is not set")
            continue
        path = Path(value)
        if not path.is_file():
            problems.append(f"{env_name} does not name a file: {value}")
        elif path.stat().st_size == 0:
            problems.append(f"{env_name} names an empty file: {value}")
    return problems


def _boot_round(paths, binary, jar, report, label):
    """One full boot: spawn, drive Protocol 767 to chunks, SIGTERM, collect."""
    port = free_port()
    outcome = {"error": None, "session": None, "exit_code": None, "stderr": ""}
    server = ServerProcess(
        binary,
        server_environment(port, jar, paths["version_dir"], paths["world"]),
        paths["world"],
    )
    session = Protocol767Client(port)
    try:
        server.start()
        server.wait_listening()
        session.open()
        session.login()
        session.configure()
        session.play(MIN_PLAY_CHUNKS)
        outcome["session"] = session
    except (SessionError, ProtocolError, OSError) as error:
        outcome["error"] = f"{type(error).__name__}: {error}"
    finally:
        session.close()
        outcome["exit_code"] = server.terminate()
        outcome["stderr"] = server.stderr_text()
        outcome["stderr_tail"] = server.stderr_tail()
    report.require(f"{label}/session", outcome["error"] is None,
                   outcome["error"] or "session completed")
    return outcome


def _session_checks(report, label, outcome):
    session = outcome["session"]
    if session is None:
        for suffix in ("configuration-stream", "join-game", "chunk-stream"):
            report.fail(f"{label}/{suffix}", "no session reached this phase")
        return
    report.require(
        f"{label}/configuration-stream",
        session.known_pack_offers >= 1
        and session.finish_packets >= 1
        and session.registry_packets >= MIN_REGISTRY_PACKETS
        and session.tag_packets >= 1,
        f"known-pack offers {session.known_pack_offers}, finish "
        f"{session.finish_packets}, registry packets {session.registry_packets} "
        f"(want >= {MIN_REGISTRY_PACKETS}), update tags {session.tag_packets}",
    )
    join = session.join_game
    report.require(
        f"{label}/join-game",
        join is not None
        and join["dimension_name"] == "minecraft:overworld"
        and join["view_distance"] >= 1,
        "no 0x2b login packet"
        if join is None
        else f"0x2b login: dimension_type={join['dimension_type']} "
             f"dimension={join['dimension_name']} "
             f"view_distance={join['view_distance']} "
             f"game_mode={join['game_mode']}",
    )
    report.require(
        f"{label}/chunk-stream",
        len(session.chunks) >= MIN_PLAY_CHUNKS and session.chunk_batches >= 1,
        f"{len(session.chunks)} chunk(s) of {MIN_PLAY_CHUNKS} required, "
        f"{session.chunk_batches} chunk batch ack(s), "
        f"{session.keep_alives} keep-alive(s), {session.teleports} teleport(s)",
    )


def _world_checks(report, label, outcome, world):
    overlay = Path(world) / "world_overlay.bin"
    manifest = Path(world) / "world_snapshot_manifest.bin"
    report.require(
        f"{label}/clean-exit",
        outcome["exit_code"] == 0,
        f"exit code {outcome['exit_code']} after SIGTERM; "
        f"stderr tail:\n{outcome.get('stderr_tail', '')}",
    )
    fatal = stderr_fatal_lines(outcome["stderr"])
    report.require(
        f"{label}/stderr-clean",
        not fatal,
        fatal[:8] or "clean",
    )
    missing = []
    for path in (overlay, manifest):
        if not path.is_file():
            missing.append(f"{path.name} is missing in the world directory")
        elif path.stat().st_size == 0:
            missing.append(f"{path.name} is empty")
    report.require(f"{label}/save-artifacts", not missing, missing or "written")


def _reload_checks(report, first, second):
    """Prove boot 2 loaded the saved world instead of starting a fresh one.

    Only judged when boot 1 actually took a fresh-world spawn decision, so the
    check is a real difference between the two boots and never a guess about
    which log lines a build emits.
    """
    first_lines = [line for line in first["stderr"].splitlines()
                   if any(marker in line for marker in FRESH_WORLD_SPAWN_MARKERS)]
    if not first_lines:
        return
    second_lines = [line for line in second["stderr"].splitlines()
                    if any(marker in line for marker in FRESH_WORLD_SPAWN_MARKERS)]
    report.require(
        "boot-2/loaded-not-fresh",
        not second_lines,
        [f"the reloaded world still took a fresh-world spawn decision: "
         f"{line!r}" for line in second_lines]
        or "loaded",
    )


def run_live(binary, jar, blocks_json, sandbox=None, keep=False):
    """Live two-boot proof: fresh world, then reload of the saved world."""
    if not any((binary, jar, blocks_json)):
        print(
            "SKIP: MEGU_ZERO_SETUP_BIN is not set - the harness consumes a "
            "prebuilt megu binary and never builds one. Set "
            "MEGU_ZERO_SETUP_BIN, MEGU_ZERO_SETUP_JAR and "
            "MEGU_ZERO_SETUP_BLOCKS_JSON to run."
        )
        return 0
    problems = _input_problems(binary, jar, blocks_json)
    if problems:
        print("FAIL: the live run's inputs are incomplete:\n  "
              + "\n  ".join(problems))
        return 1

    own_sandbox = sandbox is None
    root = Path(sandbox) if sandbox else Path(
        tempfile.mkdtemp(prefix="megu-zero-setup-")
    )
    root.mkdir(parents=True, exist_ok=True)
    report = Report()
    try:
        try:
            paths = make_sandbox(root, blocks_json)
        except SandboxError as error:
            report.fail("sandbox-tree/fresh", str(error).splitlines())
            return report.emit("zero-setup-singleplayer")
        report.pass_("sandbox-tree/fresh")

        first = _boot_round(paths, binary, jar, report, "boot-1")
        _session_checks(report, "boot-1", first)
        _world_checks(report, "boot-1", first, paths["world"])
        after_first = validate_zero_setup_tree(paths["root"])
        report.require("sandbox-tree/after-boot-1", not after_first,
                       after_first or "still zero-setup")
        first_markers = (missing_zero_setup_markers(first["stderr"])
                         if first["stderr"] else ["no stderr captured"])
        if first["session"] is None:
            first_markers.append(
                "the session never completed, so the login-time synthesis "
                "markers could not have been printed"
            )
        report.require("boot-1/zero-setup-synthesis", not first_markers,
                       first_markers)

        manifest = paths["world"] / "world_snapshot_manifest.bin"
        before = _snapshot_state(manifest)
        if first["exit_code"] != 0 or not manifest.is_file():
            report.fail("boot-2/reload",
                        "boot 1 did not leave a saved world to reload")
            return report.emit("zero-setup-singleplayer")

        second = _boot_round(paths, binary, jar, report, "boot-2")
        _session_checks(report, "boot-2", second)
        _world_checks(report, "boot-2", second, paths["world"])
        _reload_checks(report, first, second)
        after_second = validate_zero_setup_tree(paths["root"])
        report.require("sandbox-tree/after-boot-2", not after_second,
                       after_second or "still zero-setup")
        rewritten = _snapshot_state(manifest)
        report.require(
            "boot-2/reload-saved-world",
            rewritten["mtime_ns"] > before["mtime_ns"]
            and rewritten["bytes"] != before["bytes"],
            f"manifest before={before['mtime_ns']} after={rewritten['mtime_ns']} "
            f"changed={rewritten['bytes'] != before['bytes']} "
            "(a save from the reloaded world must publish a new generation)",
        )
        return report.emit("zero-setup-singleplayer")
    finally:
        if own_sandbox and not keep:
            shutil.rmtree(root, ignore_errors=True)
        elif keep:
            print(f"sandbox kept at {root}")


def _snapshot_state(manifest):
    try:
        stat = manifest.stat()
    except OSError:
        return {"mtime_ns": 0, "bytes": b""}
    return {"mtime_ns": stat.st_mtime_ns, "bytes": manifest.read_bytes()}


# ---------------------------------------------------------------------------
# Self-test (hermetic: synthetic fixtures only)
# ---------------------------------------------------------------------------


SYNTHETIC_BLOCKS = [
    {"id": 0, "name": "air", "minStateId": 0, "maxStateId": 0,
     "defaultState": 0, "boundingBox": "empty", "transparent": True},
    {"id": 1, "name": "bedrock", "minStateId": 1, "maxStateId": 1,
     "defaultState": 1, "boundingBox": "block", "transparent": False},
    {"id": 2, "name": "stone", "minStateId": 2, "maxStateId": 3,
     "defaultState": 2, "boundingBox": "block", "transparent": False},
]


def _expect(condition, message):
    if not condition:
        raise AssertionError(message)


def _expect_raises(callable_, message, error=ProtocolError):
    try:
        callable_()
    except error:
        return
    raise AssertionError(message)


def _nbt_compound(name_value_pairs):
    """Encode one network-NBT compound holding string/int entries."""
    out = bytearray([10])
    for key, value in name_value_pairs:
        raw_key = key.encode("utf-8")
        out.append(8)
        out += struct.pack(">H", len(raw_key)) + raw_key
        raw_value = value.encode("utf-8")
        out += struct.pack(">H", len(raw_value)) + raw_value
    out.append(0)
    return bytes(out)


def synthetic_chunk_body(x=0, z=0, sky_mask=0b111):
    """A structurally valid `level_chunk_with_light` body for decode tests."""
    body = bytearray()
    body += struct.pack(">ii", x, z)
    body += _nbt_compound([("MOTION_BLOCKING", "abc")])
    sections = b"\x00\x00" * 4
    body += varint(len(sections)) + sections
    body += varint(0)                       # no block entities
    words = (sky_mask.bit_length() + 63) // 64
    body += varint(words) + struct.pack(">Q", sky_mask)
    body += varint(0)                       # block light mask
    body += varint(0)                       # empty sky light mask
    body += varint(0)                       # empty block light mask
    body += varint(bin(sky_mask).count("1"))
    for _ in range(bin(sky_mask).count("1")):
        body += varint(2048) + bytes(2048)
    body += varint(0)                       # block light arrays
    return bytes(body)


def synthetic_join_game_body(dimension="minecraft:overworld", view=2):
    body = bytearray()
    body += struct.pack(">i", 1)            # entity id
    body += bytes([0])                      # hardcore
    body += varint(2) + encode_string("minecraft:overworld") \
        + encode_string("minecraft:the_nether")
    body += varint(20)                      # max players
    body += varint(view) + varint(10)       # view / simulation distance
    body += bytes([0, 1, 0])                # reduced debug, respawn screen, limited
    body += varint(0) + encode_string(dimension)
    body += struct.pack(">q", 12026)        # hashed seed
    body += bytes([0]) + struct.pack(">b", -1)
    body += bytes([0, 0])                   # debug, flat
    body += bytes([0])                      # no death location
    body += varint(0)                       # portal cooldown
    body += bytes([0])                      # enforces secure chat
    return bytes(body)


def write_synthetic_blocks(path, blocks=None):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(SYNTHETIC_BLOCKS if blocks is None else blocks),
                    encoding="utf-8")
    return path


def _sandbox_fixture(base, blocks=None):
    root = Path(base) / "tree"
    write_synthetic_blocks(root / SANDBOX_ASSET, blocks)
    (root / "world").mkdir(parents=True, exist_ok=True)
    return root


def self_test():
    """Hermetic suite: codec, packet bodies, sandbox validator, skip behavior."""
    report = Report()

    def check(name):
        def register(function):
            try:
                function()
            except AssertionError as error:
                report.fail(name, str(error) or "assertion failed")
            except Exception as error:  # noqa: BLE001 - report, never abort
                report.fail(name, f"{type(error).__name__}: {error}")
            else:
                report.pass_(name)
            return function
        return register

    # -- VarInt ------------------------------------------------------------

    @check("codec/varint-roundtrip")
    def _varint_roundtrip():
        for value in (0, 1, 2, 127, 128, 255, 2097151, 2147483647, 4294967295):
            encoded = varint(value)
            decoded, pos = read_varint(encoded)
            _expect(decoded == value, f"{value} round-tripped as {decoded}")
            _expect(pos == len(encoded), f"{value} left {len(encoded) - pos} byte(s)")
        _expect(varint(0) == b"\x00", "VarInt(0) is one zero byte")
        _expect(varint(127) == b"\x7f", "VarInt(127) is one byte")
        _expect(varint(128) == b"\x80\x01", "VarInt(128) is two bytes")

    @check("codec/varint-bounds")
    def _varint_bounds():
        _expect_raises(lambda: varint(-1), "negative VarInt accepted")
        _expect_raises(lambda: varint(1 << 32), "oversized VarInt accepted")
        _expect_raises(lambda: varint(True), "boolean VarInt accepted")
        _expect_raises(lambda: read_varint(b"\x80\x80\x80\x80\x80\x01"),
                       "six-byte VarInt accepted")

    # -- framing -----------------------------------------------------------

    @check("codec/framing-uncompressed")
    def _framing_plain():
        packet = frame(0x2B, b"\x01\x02\x03")
        length, pos = read_varint(packet)
        _expect(length == len(packet) - pos, "uncompressed length prefix mismatch")
        _expect(split_packet(packet[pos:]) == (0x2B, b"\x01\x02\x03"),
                "packet id/body did not survive the round trip")
        _expect(unframe(packet[pos:]) == varint(0x2B) + b"\x01\x02\x03",
                "unframe is not the identity without compression")

    @check("codec/framing-compressed")
    def _framing_compressed():
        for threshold in (256, 0, 1):
            body = bytes(range(256)) * 4
            packet = frame(0x27, body, threshold)
            length, pos = read_varint(packet)
            payload = packet[pos:]
            _expect(length == len(payload), "compressed length prefix mismatch")
            packet_id, decoded = split_packet(unframe(payload, threshold))
            _expect(packet_id == 0x27 and decoded == body,
                    f"threshold {threshold} lost payload bytes")
        small = frame(0x02, b"", 256)
        payload = small[read_varint(small)[1]:]
        _expect(payload[0] == 0, "a packet under the threshold must send data_len 0")
        large = frame(0x27, bytes(1024), 256)
        payload = large[read_varint(large)[1]:]
        data_length, pos = read_varint(payload)
        _expect(data_length == len(varint(0x27)) + 1024,
                f"declared decompressed length {data_length} is wrong")

    @check("codec/framing-rejects-corruption")
    def _framing_corruption():
        _expect_raises(lambda: unframe(varint(0) + bytes(300), 256),
                       "uncompressed frame above the threshold accepted")
        _expect_raises(lambda: unframe(varint(10) + b"not-zlib!!", 256),
                       "invalid zlib body accepted")
        _expect_raises(lambda: unframe(varint(999) + zlib.compress(b"abc"), 256),
                       "decompressed length mismatch accepted")

    # -- packet bodies -----------------------------------------------------

    @check("codec/handshake-body")
    def _handshake_body():
        body = (varint(PROTOCOL_VERSION) + encode_string("localhost")
                + struct.pack(">H", 25565) + varint(HANDSHAKE_NEXT_STATE_LOGIN))
        reader = Reader(body)
        _expect(reader.varint() == 767, "protocol version is not 767")
        _expect(reader.string() == "localhost", "host did not round-trip")
        _expect(reader.u16() == 25565, "port did not round-trip")
        _expect(reader.varint() == 2, "next state is not login")
        reader.end()

    @check("codec/join-game-body")
    def _join_game_body():
        decoded = decode_join_game(synthetic_join_game_body())
        _expect(decoded["dimension_name"] == "minecraft:overworld",
                f"dimension decoded as {decoded['dimension_name']}")
        _expect(decoded["view_distance"] == 2, "view distance did not decode")
        _expect(decoded["max_players"] == 20, "max players did not decode")
        _expect(decoded["dimensions"] == ["minecraft:overworld",
                                          "minecraft:the_nether"],
                "the dimension name list did not decode")
        _expect_raises(
            lambda: decode_join_game(synthetic_join_game_body()[:-1]),
            "a truncated login packet was accepted")

    @check("codec/chunk-envelope-body")
    def _chunk_envelope_body():
        for coords in ((0, 0), (-3, 7)):
            decoded = decode_chunk_envelope(
                synthetic_chunk_body(coords[0], coords[1]))
            _expect((decoded["x"], decoded["z"]) == coords,
                    f"coordinates decoded as {(decoded['x'], decoded['z'])}")
            _expect(decoded["block_entities"] == 0, "phantom block entities")
            _expect(decoded["light_masks"][0] == 0b111, "sky light mask lost")
        broken = bytearray(synthetic_chunk_body())
        broken[-len(varint(2048)) - 2048] = 0x00  # nibble count 2048 -> 2048&0x7f
        _expect_raises(lambda: decode_chunk_envelope(bytes(broken) + b"\x00"),
                       "trailing bytes in a chunk body were accepted")
        short = synthetic_chunk_body()[:-16]
        _expect_raises(lambda: decode_chunk_envelope(short),
                       "a truncated chunk body was accepted")

    @check("codec/registry-data-body")
    def _registry_body():
        body = (encode_string("minecraft:dimension_type") + varint(2)
                + encode_string("minecraft:overworld") + bytes([1])
                + _nbt_compound([("min_y", "0")])
                + encode_string("minecraft:the_nether") + bytes([0]))
        reader = Reader(body)
        _expect(reader.string() == "minecraft:dimension_type",
                "registry name did not round-trip")
        _expect(reader.varint() == 2, "entry count did not round-trip")
        reader.string()
        _expect(reader.boolean() is True, "optional-NBT flag lost")
        reader.skip_nbt()
        reader.string()
        _expect(reader.boolean() is False, "absent-NBT flag lost")
        reader.end()

    @check("codec/nbt-skip-bounds")
    def _nbt_bounds():
        reader = Reader(_nbt_compound([]))
        reader.skip_nbt()
        reader.end()
        _expect_raises(lambda: Reader(b"\x0a\x08\x00").skip_nbt(),
                       "an unterminated compound was accepted")
        _expect_raises(lambda: Reader(b"\x0b\xff\xff\xff\xff").skip_nbt(),
                       "an out-of-range int-array length was accepted")

    # -- sandbox validator -------------------------------------------------

    @check("sandbox/accepts-zero-setup-tree")
    def _sandbox_clean():
        with tempfile.TemporaryDirectory(prefix="zero-setup-self-") as tmp:
            root = _sandbox_fixture(tmp)
            problems = validate_zero_setup_tree(root)
            _expect(not problems, f"a clean tree was rejected: {problems}")
            _expect(not blocks_json_problems(root / SANDBOX_ASSET),
                    "the synthetic block list failed its own contract")

    @check("sandbox/rejects-every-sabotage-class")
    def _sandbox_sabotage():
        sabotages = (
            ("config_packets.bin", lambda root: (root / "config_packets.bin")
             .write_bytes(b"\x00")),
            ("datapacks", lambda root: (root / "datapacks" / "vanilla").mkdir(
                parents=True)),
            ("block_states", lambda root: (
                root / "assets" / "block_states_1211.json").write_text("{}")),
            ("asset-stray", lambda root: (
                root / "assets" / "block_predicates_1211.bin").write_bytes(b"\x00")),
            ("asset-missing", lambda root: (root / SANDBOX_ASSET).unlink()),
        )
        with tempfile.TemporaryDirectory(prefix="zero-setup-self-") as tmp:
            for name, sabotage in sabotages:
                root = _sandbox_fixture(Path(tmp) / name)
                sabotage(root)
                problems = validate_zero_setup_tree(root)
                _expect(problems, f"sabotage {name} was not detected")

    @check("sandbox/rejects-symlinked-asset")
    def _sandbox_symlink():
        with tempfile.TemporaryDirectory(prefix="zero-setup-self-") as tmp:
            root = _sandbox_fixture(tmp)
            target = Path(tmp) / "outside-blocks.json"
            write_synthetic_blocks(target)
            (root / SANDBOX_ASSET).unlink()
            try:
                os.symlink(target, root / SANDBOX_ASSET)
            except (OSError, NotImplementedError):
                return  # platform without symlinks: the case cannot arise
            problems = validate_zero_setup_tree(root)
            _expect(any("symlink" in problem for problem in problems),
                    f"a symlinked asset was accepted: {problems}")

    @check("sandbox/blocks-json-contract")
    def _blocks_contract():
        with tempfile.TemporaryDirectory(prefix="zero-setup-self-") as tmp:
            cases = (
                ([{"name": "stone", "minStateId": 0, "maxStateId": 0}],
                 "first block is"),
                ([{"name": "air", "minStateId": 0, "maxStateId": 0},
                  {"name": "stone", "minStateId": 5, "maxStateId": 5}],
                 "where 1 was expected"),
                ([{"name": "air", "minStateId": 0, "maxStateId": 0},
                  {"name": "air", "minStateId": 1, "maxStateId": 1}],
                 "duplicate block name"),
                ([{"name": "air", "minStateId": 0, "maxStateId": 2,
                   "defaultState": 9}], "default 9"),
            )
            for index, (blocks, needle) in enumerate(cases):
                path = Path(tmp) / f"case-{index}.json"
                path.write_text(json.dumps(blocks), encoding="utf-8")
                problems = blocks_json_problems(path)
                _expect(problems and any(needle in problem for problem in problems),
                        f"case {index} was accepted or misreported: {problems}")

    @check("sandbox/make-sandbox-fails-closed")
    def _make_sandbox_fails_closed():
        with tempfile.TemporaryDirectory(prefix="zero-setup-self-") as tmp:
            bad = Path(tmp) / "bad.json"
            bad.write_text("[]", encoding="utf-8")
            try:
                make_sandbox(Path(tmp) / "tree", bad)
            except SandboxError as error:
                _expect("non-empty block list" in str(error),
                        f"the failure did not name the cause: {error}")
                return
            raise AssertionError("an empty block list produced a sandbox tree")

    # -- skip / fail-closed entry point ------------------------------------

    @check("entry/skips-when-inputs-are-unset")
    def _skip_behavior():
        env = {key: value for key, value in os.environ.items()
               if not key.startswith("MEGU_ZERO_SETUP_")}
        result = subprocess.run(
            [sys.executable, str(Path(__file__).resolve())],
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            timeout=120,
            check=False,
        )
        _expect(result.returncode == 0,
                f"unset inputs exited {result.returncode}: {result.stderr[:400]}")
        _expect("SKIP: MEGU_ZERO_SETUP_BIN" in result.stdout,
                f"no observable SKIP reason: {result.stdout[:400]!r}")

    @check("entry/fails-on-provided-but-invalid-inputs")
    def _partial_inputs():
        env = {key: value for key, value in os.environ.items()
               if not key.startswith("MEGU_ZERO_SETUP_")}
        env["MEGU_ZERO_SETUP_BIN"] = str(Path(tempfile.gettempdir()) / "no-such-megu")
        result = subprocess.run(
            [sys.executable, str(Path(__file__).resolve())],
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            timeout=120,
            check=False,
        )
        _expect(result.returncode == 1,
                f"an invalid input exited {result.returncode}, not 1")
        _expect("FAIL:" in result.stdout and "SKIP" not in result.stdout,
                f"an invalid input was skipped: {result.stdout[:400]!r}")

    # -- live-mode contract (no processes spawned) -------------------------

    @check("live/child-environment-is-sandboxed")
    def _child_env():
        env = server_environment(25565, "/tmp/jar", "/tmp/pack", "/tmp/world")
        _expect(env["MEGU_BIND_ADDR"] == "127.0.0.1", "bind address is not loopback")
        _expect(env["MEGU_PORT"] == "25565", "port was not carried")
        _expect(env["MEGU_VERSION_DIR"] == "/tmp/pack", "version dir was not carried")
        _expect(env["MEGU_WORLD_DIR"] == "/tmp/world", "world dir was not carried")
        _expect(env["MEGU_VANILLA_JAR"] == "/tmp/jar", "jar was not carried")
        _expect("MEGU_SAFE_SPAWN" not in env,
                "an ambient MEGU_* override leaked into the sandbox")

    @check("live/missing-input-report")
    def _input_report():
        problems = _input_problems(None, None, None)
        _expect(len(problems) == 3, f"three unset inputs reported as {problems}")
        _expect(any("MEGU_ZERO_SETUP_JAR" in problem for problem in problems),
                "the jar input was not named")

    return report.emit("self-test")


# ---------------------------------------------------------------------------
# Entry point
# ---------------------------------------------------------------------------


def main(argv=None):
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8", errors="replace")
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--self-test", action="store_true",
                        help="run the hermetic codec/validator suite")
    parser.add_argument("--keep", action="store_true",
                        help="keep the sandbox directory for inspection")
    parser.add_argument("--sandbox", type=Path, default=None,
                        help="use this directory as the sandbox root")
    args = parser.parse_args(argv)
    if args.self_test:
        return self_test()
    return run_live(
        os.environ.get("MEGU_ZERO_SETUP_BIN"),
        os.environ.get("MEGU_ZERO_SETUP_JAR"),
        os.environ.get("MEGU_ZERO_SETUP_BLOCKS_JSON"),
        args.sandbox,
        args.keep,
    )


if __name__ == "__main__":
    sys.exit(main())
