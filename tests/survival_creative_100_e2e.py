#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Live Protocol 767 Survival + Creative end-to-end harness for Megu.

Vanilla 1.21.1 owners this harness measures (client-visible behaviour):

* `ServerLoginPacketListenerImpl` / `ServerConfigurationPacketListenerImpl` --
  the login -> configuration -> play transition, `select_known_packs`,
  `registry_data`, `update_tags`, `finish_configuration`;
* `PlayerList.placeNewPlayer` -- `login` (0x2b), `change_difficulty`,
  `player_abilities`, the held slot, `update_recipes` (0x77), the permission
  packet, the commands tree, `ServerRecipeBook.sendInitialRecipeBook` (0x41
  INIT), `PlayerAdvancements`' first flush (0x74), then the chunk stream;
* `ServerPlayerGameMode` -- `handleSetCreativeModeSlot` (0x32),
  `handleBlockBreakAction` START_DESTROY_BLOCK (0x24) with the creative
  insta-mine arm, `handleContainerClick` (0x0e) on the player menu's 2x2 grid
  and its `ResultSlot` (`checkTakeAchievements`: crafted statistic, recipe
  unlock, the `inventory_changed` / `recipe_crafted` triggers);
* `ServerGamePacketListenerImpl.handleClientCommand` (action 1 ->
  `ClientboundAwardStatsPacket` 0x04);
* `IntegratedServer.setPaused` -- a paused singleplayer world runs no
  `tickChildren`, so `ClientboundSetTimePacket` (0x64) stops while the
  connection itself stays serviced.

Megu owners of the same behaviour:

* `src/play_protocol_session.rs` -- the join burst order;
* `src/play_protocol.rs` (`update_recipes_body`, `player_abilities_payload`,
  the block-break seam) and `src/recipes_and_stats.rs`
  (`encode_update_recipes_book`, `crafted_take_stats_and_unlock`);
* `src/play_protocol_inventory.rs` (`play_c2s_set_creative_slot`,
  `play_c2s_window_click_mode0`);
* `src/world_mechanisms.rs` (`UPDATE_ADVANCEMENTS_PACKET_ID`,
  `AdvancementDelta`);
* `src/main.rs` (`game_tick`'s `should_suspend_world_tick` arm and the
  `__megu_sp_pause` stdin line).

Protocol facts are read, never retyped: packet ids, item ids and custom-stat
ids all come from `proto/src/data_v767.rs`, and the expected recipe and
advancement identities come from the datapack the server actually loads. A
renumbered protocol table or a changed datapack therefore changes what this
harness asserts instead of silently passing.

Usage:

    python3 tests/survival_creative_100_e2e.py --self-test
    python3 tests/survival_creative_100_e2e.py --bin path/to/megu \\
        [--json-out report.json] [--datapacks DIR] [--assets-dir DIR]

`--datapacks` (default: this checkout's `datapacks/`) is the recipe and
advancement source the sandbox world loads; `--assets-dir` is only needed when
the binary was built from a different checkout than the one running this test
(the server resolves pinned `assets/` data from its own `CARGO_MANIFEST_DIR`).

The spawned server runs in a throwaway working directory with
`MEGU_ONLINE_MODE=0`, `MEGU_SINGLEPLAYER_INTEGRATED=1`,
`MEGU_ALLOW_PLAYER_ADMIN_COMMANDS=1` and an ephemeral loopback port; the play
connection is a pure-Python Protocol 767 client. Nothing is built and no
binary is downloaded.

Exit status: 0 when every executed check passes or the run skips with a
printed reason; 1 on any FAIL; 2 on usage errors.
"""

import argparse
import hashlib
import json
import os
import re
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
from pathlib import Path

PROTOCOL_VERSION = 767
PLAYER_NAME = "SurvivalPlayer"
DEFAULT_VIEW_DISTANCE = 3
WORLD_SEED = "12026"

# Terrain proof: a view distance of 3 already yields whole chunk columns.
MIN_PLAY_CHUNKS = 9

READY_TIMEOUT = 240.0
LOGIN_TIMEOUT = 60.0
PLAY_TIMEOUT = 240.0
STEP_TIMEOUT = 25.0
SHUTDOWN_TIMEOUT = 90.0

MAX_PACKET_BYTES = 16 * 1024 * 1024
MAX_STRING_BYTES = 32767
MAX_NBT_COLLECTION = 1_048_576
MAX_NBT_DEPTH = 512
MAX_LIGHT_MASK_LONGS = 8  # 384/16 + 2 light sections fit in two words
MAX_LIST_ENTRIES = 1_000_000

# Vanilla `InventoryMenu` menu indices: the result slot is 0, the 2x2 grid
# 1..4, armor 5..8, storage 9..35, hotbar 36..44 and the offhand 45.
MENU_RESULT_SLOT = 0
MENU_CRAFT_GRID = (1, 2, 3, 4)
MENU_HOTBAR_FIRST = 36
MENU_WINDOW_PLAYER = 0

# `ServerboundContainerClickPacket` modes and buttons the click steps use.
CLICK_MODE_PICKUP = 0
CLICK_MODE_QUICK_MOVE = 1
BUTTON_LEFT = 0
BUTTON_RIGHT = 1

# `ServerboundPlayerActionPacket` status for START_DESTROY_BLOCK.
ACTION_START_DESTROY_BLOCK = 0

# `ServerboundClientCommandPacket` action 1 = REQUEST_STATS.
CLIENT_COMMAND_REQUEST_STATS = 1

# `ClientboundGameEventPacket` ids this harness reads. CHANGE_GAME_MODE is 3 in
# 1.21.1; its value carries the new `GameType` ordinal as a float.
GAME_EVENT_CHANGE_GAME_MODE = 3

# `ClientboundPlayerAbilitiesPacket` flag bits (`Abilities`).
ABILITY_INVULNERABLE = 0x01
ABILITY_FLYING = 0x02
ABILITY_MAY_FLY = 0x04
ABILITY_INSTABUILD = 0x08

GAMEMODE_SURVIVAL = 0
GAMEMODE_CREATIVE = 1

# `RecipeBookAction` ordinals on the 0x41 `recipe` packet.
RECIPE_BOOK_INIT = 0
RECIPE_BOOK_ADD = 1

# `StatCategory` registry ids (`Stats.MINED` .. `Stats.CUSTOM`), matching
# `src/recipes_and_stats.rs::StatCategory::from_id`.
STAT_CRAFTED = 1
STAT_CUSTOM = 8

# The stdin line the integrated server consumes for the singleplayer pause
# channel (`src/main.rs::SINGLEPLAYER_PAUSE_COMMAND`). It is not a command and
# it is never answered.
PAUSE_LINE_ON = "__megu_sp_pause 1"
PAUSE_LINE_OFF = "__megu_sp_pause 0"

# Payload of the play-phase latency probe (`ping_request` -> `pong_response`).
PING_PAYLOAD = 0x5EED_BEEF

# Stderr text that must never appear during a clean session. Megu's clean
# shutdown summary prints `panicked=0`, so the markers match real panic reports
# rather than the bare substring.
FATAL_STDERR_MARKERS = (
    "panicked at",
    "panic:",
    "fatal runtime error",
    "world save failed",
    "configuration exchange not ready",
    "segmentation fault",
    "stack overflow",
)

TABLE_SOURCE = Path("proto") / "src" / "data_v767.rs"


class ProtocolError(Exception):
    """A wire payload violated Protocol 767 framing or a packet body."""


class SessionError(Exception):
    """The session could not reach the state a scenario requires."""


class TableError(Exception):
    """The pinned protocol table could not be read or did not parse."""


# ---------------------------------------------------------------------------
# Protocol facts, read from the repository's own table
# ---------------------------------------------------------------------------


PACKET_ROW = re.compile(
    r"\(PacketPhase::(\w+),\s*PacketDir::(\w+),\s*\"([a-z0-9_]+)\",\s*(0x[0-9a-fA-F]+)\)"
)
RUST_STRING = re.compile(r'"((?:[^"\\]|\\.)*)"')
PHASES = {
    "Handshake": "handshake",
    "Status": "status",
    "Login": "login",
    "Configuration": "configuration",
    "Play": "play",
}
DIRECTIONS = {"Serverbound": "serverbound", "Clientbound": "clientbound"}


def _rust_array_body(text, source, name):
    """The body of `name: [&str; N] = [ ... ];` in a Rust source."""
    match = re.search(
        r"(?:pub(?:\(crate\))?\s+)?(?:static|const)\s+" + re.escape(name)
        + r"\s*:\s*\[[^\]]*\]\s*=\s*\[",
        text,
    )
    if match is None:
        raise TableError(f"{source}: no array declaration for {name}")
    begin = match.end()
    end = text.find("];", begin)
    if end < 0:
        raise TableError(f"{source}: array {name} is not terminated")
    return text[begin:end]


class ProtocolTable:
    """Protocol 767 packet ids plus the item and custom-stat registries."""

    def __init__(self, packets, items, custom_stats, source):
        self.packets = packets
        self.items = items
        self.custom_stats = custom_stats
        self.source = source

    def packet(self, phase, direction, name):
        ids = self.packets.get((phase, direction))
        if ids is None:
            raise TableError(f"{self.source}: no {phase}/{direction} packet table")
        if name not in ids:
            raise TableError(f"{self.source}: no {phase}/{direction} packet {name!r}")
        return ids[name]

    def play(self, direction, name):
        return self.packet("play", direction, name)

    def s2c(self, name):
        return self.play("clientbound", name)

    def c2s(self, name):
        return self.play("serverbound", name)

    def item_id(self, name):
        bare = name.split(":", 1)[-1]
        for candidate in (f"minecraft:{bare}", name):
            if candidate in self.items:
                return self.items.index(candidate)
        raise TableError(f"{self.source}: no item {name!r}")

    def item_name(self, item_id):
        if 0 <= item_id < len(self.items):
            return self.items[item_id]
        raise TableError(f"{self.source}: item id {item_id} is out of range")

    def custom_stat_id(self, name):
        bare = name.split(":", 1)[-1]
        for candidate in (f"minecraft:{bare}", name):
            if candidate in self.custom_stats:
                return self.custom_stats.index(candidate)
        raise TableError(f"{self.source}: no custom statistic {name!r}")

    def phase_ids(self, phase, direction):
        return dict(self.packets.get((phase, direction), {}))


def parse_protocol_table(text, source="<memory>"):
    """Parse one `data_v767.rs` body into a `ProtocolTable`."""
    packets = {}
    for phase, direction, name, raw in PACKET_ROW.findall(text):
        key = (PHASES.get(phase, phase.lower()),
               DIRECTIONS.get(direction, direction.lower()))
        ids = packets.setdefault(key, {})
        if name in ids:
            raise TableError(f"{source}: duplicate packet {name} in {key}")
        ids[name] = int(raw, 16)
    if not packets:
        raise TableError(f"{source}: no packet rows found")
    items = RUST_STRING.findall(_rust_array_body(text, source, "V767_ITEMS"))
    custom_stats = RUST_STRING.findall(
        _rust_array_body(text, source, "V767_CUSTOM_STATS")
    )
    if not items or not custom_stats:
        raise TableError(f"{source}: the item or custom-stat table is empty")
    return ProtocolTable(packets, items, custom_stats, source)


_PROTOCOL = None


def repo_path(relative):
    """A path inside this checkout, from the test file's own location."""
    return Path(__file__).resolve().parents[1] / relative


def protocol(table_source=None):
    """The loaded `ProtocolTable`, parsed once per process."""
    global _PROTOCOL
    if _PROTOCOL is None:
        source = Path(table_source) if table_source else repo_path(TABLE_SOURCE)
        try:
            text = source.read_text(encoding="utf-8")
        except OSError as error:
            raise TableError(f"cannot read {source}: {error}") from None
        _PROTOCOL = parse_protocol_table(text, str(source))
    return _PROTOCOL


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


def peek_varint(data, pos=0):
    """Decode one VarInt from a possibly incomplete buffer, or return `None`."""
    value = 0
    for index in range(5):
        if pos + index >= len(data):
            return None
        byte = data[pos + index]
        value |= (byte & 0x7F) << (7 * index)
        if not byte & 0x80:
            if index == 4 and byte > 0x0F:
                raise ProtocolError("VarInt overflows 32 bits")
            return value, index + 1
    raise ProtocolError("oversized VarInt")


def encode_string(text):
    raw = text.encode("utf-8")
    if len(raw) > MAX_STRING_BYTES:
        raise ProtocolError(f"string too long: {len(raw)} bytes")
    return varint(len(raw)) + raw


def frame(packet_id, body=b"", threshold=-1):
    """Length-prefix one packet, honouring negotiated compression."""
    packet = varint(packet_id) + body
    if threshold < 0:
        inner = packet
    elif len(packet) < threshold:
        inner = varint(0) + packet
    else:
        inner = varint(len(packet)) + zlib.compress(packet)
    return varint(len(inner)) + inner


def unframe(payload, threshold=-1):
    """Inverse of `frame` for one received frame (length prefix removed)."""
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

    def i16(self):
        return self.number(">h")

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
            self.take(self._collection(self.i32(), 0))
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


EMPTY_STACK = {"item": 0, "count": 0, "components": False}


def slot_wire(stack):
    """One `ItemStack.STREAM_CODEC` body for a component-free stack."""
    count = stack.get("count", 0)
    out = varint(count)
    if count:
        out += varint(stack["item"]) + varint(0) + varint(0)
    return out


def read_stack(reader):
    """Read one `ItemStack.STREAM_CODEC` body.

    The added-component payload depends on each component's own codec, so a
    stack that carries components is reported and the reader is left where the
    component list started; every caller tolerates that rather than guessing a
    component's length.
    """
    count = reader.varint()
    if count == 0:
        return dict(EMPTY_STACK)
    if count > 127:
        raise ProtocolError(f"item stack count {count} is out of range")
    item = reader.varint()
    added = reader.varint()
    removed = reader.varint()
    if added > 1024 or removed > 1024:
        raise ProtocolError(f"component list of {added}/{removed} entries")
    return {"item": item, "count": count, "components": bool(added or removed)}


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
    """Best-effort text of a Disconnect body (a bare network-NBT component)."""
    reader = Reader(body)
    try:
        tag = reader.u8()
        if tag == 8:
            # A TAG_String payload is a big-endian u16 length, not a VarInt.
            length = reader.u16()
            return reader.take(length).decode("utf-8", "replace")
        return f"<{len(body)}-byte component>"
    except ProtocolError:
        return f"<{len(body)}-byte component>"


def sign_extend(value, bits):
    """Reinterpret `bits` low bits of `value` as a signed two's-complement int."""
    if value & (1 << (bits - 1)):
        return value - (1 << bits)
    return value


def decode_block_pos(data):
    """Decode one packed `BlockPos` (`x << 38 | z << 12 | y`)."""
    if len(data) < 8:
        raise ProtocolError("truncated block position")
    value = struct.unpack(">q", data[:8])[0]
    x = sign_extend((value >> 38) & 0x3FFFFFF, 26)
    z = sign_extend((value >> 12) & 0x3FFFFFF, 26)
    y = sign_extend(value & 0xFFF, 12)
    return (x, y, z)


def encode_block_pos(x, y, z):
    """Pack one `BlockPos` exactly as `write_pos` does."""
    packed = ((x & 0x3FFFFFF) << 38) | ((z & 0x3FFFFFF) << 12) | (y & 0xFFF)
    if packed > 0x7FFFFFFFFFFFFFFF:
        packed -= 1 << 64
    return struct.pack(">q", packed)


# ---------------------------------------------------------------------------
# Clientbound packet decoders
# ---------------------------------------------------------------------------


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
    """Structural decode of one `level_chunk_with_light` (0x27) body."""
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


def decode_position(body):
    """`player_position` (0x40) body, Protocol 767 `ClientboundPlayerPositionPacket`."""
    reader = Reader(body)
    x = reader.number(">d")
    y = reader.number(">d")
    z = reader.number(">d")
    yaw = reader.f32()
    pitch = reader.f32()
    relatives = reader.u8()
    teleport_id = reader.varint()
    reader.end()
    return {
        "teleport_id": teleport_id,
        "x": x,
        "y": y,
        "z": z,
        "delta": (0.0, 0.0, 0.0),
        "yaw": yaw,
        "pitch": pitch,
        "relatives": relatives,
    }


def decode_set_time(body):
    """`set_time` (0x64) body: world age, then the time of day."""
    reader = Reader(body)
    age = reader.i64()
    day_time = reader.i64()
    reader.end()
    return {"age": age, "day_time": day_time}


def decode_game_event(body):
    """`game_event` (0x22) body: the event byte and its float value."""
    reader = Reader(body)
    event = reader.u8()
    value = reader.f32()
    reader.end()
    return {"event": event, "value": value}


def decode_player_abilities(body):
    """`player_abilities` (0x38) body: flags, then the two speeds."""
    reader = Reader(body)
    flags = reader.u8()
    fly_speed = reader.f32()
    walking_speed = reader.f32()
    reader.end()
    return {
        "flags": flags,
        "invulnerable": bool(flags & ABILITY_INVULNERABLE),
        "flying": bool(flags & ABILITY_FLYING),
        "may_fly": bool(flags & ABILITY_MAY_FLY),
        "instabuild": bool(flags & ABILITY_INSTABUILD),
        "fly_speed": fly_speed,
        "walking_speed": walking_speed,
    }


def decode_set_health(body):
    """`set_health` (0x5d) body: health, food, saturation."""
    reader = Reader(body)
    health = reader.f32()
    food = reader.varint()
    saturation = reader.f32()
    reader.end()
    return {"health": health, "food": food, "saturation": saturation}


def decode_block_update(body):
    """`block_update` (0x09) body: the packed position, then the block state."""
    reader = Reader(body)
    position = decode_block_pos(reader.take(8))
    state = reader.varint()
    reader.end()
    return {"position": position, "state": state}


def decode_container_set_slot(body):
    """`container_set_slot` (0x15) body."""
    reader = Reader(body)
    window = reader.u8()
    state_id = reader.varint()
    slot = reader.i16()
    stack = read_stack(reader)
    if not stack["components"]:
        reader.end()
    return {"window": window, "state_id": state_id, "slot": slot, "stack": stack}


def decode_container_set_content(body):
    """`container_set_content` (0x13) body."""
    reader = Reader(body)
    window = reader.u8()
    state_id = reader.varint()
    count = reader.varint()
    if count > 65536:
        raise ProtocolError(f"container of {count} slots")
    slots = [read_stack(reader) for _ in range(count)]
    carried = read_stack(reader)
    if not any(stack["components"] for stack in slots + [carried]):
        reader.end()
    return {
        "window": window,
        "state_id": state_id,
        "slots": slots,
        "carried": carried,
    }


def decode_award_stats(body):
    """`award_stats` (0x04) body: VarInt count, then `(category, stat, value)`."""
    reader = Reader(body)
    count = reader.varint()
    if count > 65536:
        raise ProtocolError(f"statistics packet of {count} entries")
    entries = []
    for _ in range(count):
        category = reader.varint()
        stat = reader.varint()
        value = reader.varint()
        entries.append((category, stat, value))
    reader.end()
    return entries


def decode_recipe_book(body):
    """`recipe` (0x41) body: action, four page toggles, then the id lists.

    Vanilla `ClientboundRecipePacket`: state, the `RecipeBookSettings`
    open/filter pair for each of the four book categories, the recipe ids, and
    (INIT only) the highlighted ids.
    """
    reader = Reader(body)
    action = reader.varint()
    if action > 2:
        raise ProtocolError(f"recipe book action {action} is out of range")
    settings = [(reader.boolean(), reader.boolean()) for _ in range(4)]
    count = reader.varint()
    if count > MAX_LIST_ENTRIES:
        raise ProtocolError(f"recipe book lists {count} recipes")
    recipes = [reader.string() for _ in range(count)]
    to_highlight = []
    if action == RECIPE_BOOK_INIT:
        highlight_count = reader.varint()
        if highlight_count > MAX_LIST_ENTRIES:
            raise ProtocolError(f"recipe book highlights {highlight_count} recipes")
        to_highlight = [reader.string() for _ in range(highlight_count)]
    reader.end()
    return {
        "action": action,
        "settings": settings,
        "recipes": recipes,
        "to_highlight": to_highlight,
    }


def skip_advancement_display(reader):
    """Skip one `DisplayInfo`: title, description, icon, frame, flags, x/y."""
    reader.skip_nbt()                              # title component
    reader.skip_nbt()                              # description component
    for _ in range(4):                             # ItemStack icon
        reader.varint()
    reader.varint()                                # frame type
    flags = reader.i32()                           # flags (bit 0 = has background texture)
    if flags & 0x01:
        reader.string()                            # optional background texture
    reader.take(8)                                 # tree x / y


def decode_update_advancements(body):
    """`update_advancements` (0x74) body (`AdvancementDelta::into_packet`)."""
    reader = Reader(body)
    reset = reader.boolean()
    added = []
    count = reader.varint()
    if count > MAX_LIST_ENTRIES:
        raise ProtocolError(f"advancement packet adds {count} entries")
    for _ in range(count):
        identifier = reader.string()
        parent = None
        if reader.boolean():
            parent = reader.string()
        if reader.boolean():
            skip_advancement_display(reader)
        groups = reader.varint()
        if groups > MAX_LIST_ENTRIES:
            raise ProtocolError(f"advancement {identifier} declares {groups} groups")
        requirements = []
        for _ in range(groups):
            members = reader.varint()
            if members > MAX_LIST_ENTRIES:
                raise ProtocolError(f"advancement group of {members} criteria")
            requirements.append([reader.string() for _ in range(members)])
        reader.boolean()                           # sends telemetry
        added.append({"id": identifier, "parent": parent,
                      "requirements": requirements})
    removed_count = reader.varint()
    if removed_count > MAX_LIST_ENTRIES:
        raise ProtocolError(f"advancement packet removes {removed_count} entries")
    removed = [reader.string() for _ in range(removed_count)]
    progress_count = reader.varint()
    if progress_count > MAX_LIST_ENTRIES:
        raise ProtocolError(f"advancement packet progresses {progress_count} entries")
    progress = {}
    for _ in range(progress_count):
        identifier = reader.string()
        criteria_count = reader.varint()
        if criteria_count > MAX_LIST_ENTRIES:
            raise ProtocolError(f"advancement {identifier} inlines {criteria_count}")
        achieved = {}
        for _ in range(criteria_count):
            criterion = reader.string()
            done = reader.boolean()
            if done:
                reader.take(8)                     # achievement instant (ms)
            achieved[criterion] = done
        progress[identifier] = achieved
    reader.end()
    return {
        "reset": reset,
        "added": added,
        "removed": removed,
        "progress": progress,
    }


def decode_update_recipes_head(body):
    """The declared entry count of one `update_recipes` (0x77) body.

    Each entry's payload is that recipe serializer's own codec, so the harness
    reads the count and then searches the raw body for the recipe ids it
    expects instead of re-implementing every serializer.
    """
    reader = Reader(body)
    count = reader.varint()
    if count == 0:
        raise ProtocolError("update_recipes declares no recipes")
    if count > MAX_LIST_ENTRIES:
        raise ProtocolError(f"update_recipes declares {count} recipes")
    return count


def body_carries_strings(body, names):
    """The subset of `names` that is not present as a length-prefixed string."""
    return [name for name in names if encode_string(name) not in body]


# ---------------------------------------------------------------------------
# Serverbound packet encoders
# ---------------------------------------------------------------------------


def chat_command_body(command):
    """`chat_command` (0x04) body.

    Vanilla `ServerboundChatCommandPacket` carries the command text followed by
    the signed-argument envelope (timestamp, salt, argument signatures, message
    count, acknowledged bitset). The envelope is written here so the server sees
    a real client's body shape rather than a truncated one; Megu's decoder reads
    the leading string (`decode_chat_command_text`) and ignores the rest.
    """
    return (
        encode_string(command)
        + struct.pack(">q", 0)      # timestamp
        + struct.pack(">q", 0)      # salt
        + varint(0)                 # argument signatures
        + varint(0)                 # message count
        + bytes([0, 0, 0])          # acknowledged (20-bit bitset, 3 bytes)
    )


def container_click_body(window, state_id, slot, button, mode, carried=None):
    """`container_click` (0x0e) body with an empty changed-slot list."""
    return (
        bytes([window & 0xFF])
        + varint(state_id)
        + struct.pack(">h", slot)
        + struct.pack(">b", button)
        + varint(mode)
        + varint(0)                       # changed slots
        + slot_wire(carried or EMPTY_STACK)
    )


def creative_slot_body(slot, stack):
    """`set_creative_mode_slot` (0x32) body."""
    return struct.pack(">h", slot) + slot_wire(stack)


def player_action_body(status, position, face=0, sequence=0):
    """`player_action` (0x24) body."""
    return (
        varint(status)
        + encode_block_pos(*position)
        + struct.pack(">b", face)
        + varint(sequence)
    )


# ---------------------------------------------------------------------------
# Datapack facts (the recipe and advancement identities the server serves)
# ---------------------------------------------------------------------------


def _json_load(path):
    try:
        return json.loads(Path(path).read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return None


def datapack_root(path):
    """The `vanilla` pack directory inside a `datapacks/` root, or `None`."""
    if path is None:
        return None
    root = Path(path)
    if (root / "vanilla" / "data").is_dir():
        return root / "vanilla"
    if (root / "data").is_dir():
        return root
    return None


def recipe_ids_for_result(pack, item_name):
    """Recipe ids (as `ns:path`) whose JSON `result` is `item_name`.

    Mirrors `unlock_recipes_for_item_and_sync`, which unlocks the recipes that
    produce the taken item, and `rbs_recipe_id`, which names a recipe after its
    `data/<ns>/recipe/**/*.json` path.
    """
    found = set()
    bare_item = item_name.split(":", 1)[-1]
    data = pack / "data"
    if not data.is_dir():
        return found
    for namespace in sorted(data.iterdir()):
        if not namespace.is_dir():
            continue
        for kind in ("recipe", "recipes"):
            base = namespace / kind
            if not base.is_dir():
                continue
            for path in sorted(base.rglob("*.json")):
                body = _json_load(path)
                if not isinstance(body, dict):
                    continue
                result = body.get("result")
                if isinstance(result, dict):
                    identifier = result.get("id") or result.get("item")
                elif isinstance(result, str):
                    identifier = result
                else:
                    continue
                if not isinstance(identifier, str):
                    continue
                if identifier.split(":", 1)[-1] != bare_item:
                    continue
                relative = path.relative_to(base).with_suffix("").as_posix()
                found.add(f"{namespace.name}:{relative}")
    return found


def advancement_definition(pack, identifier):
    """One advancement's JSON body from the loaded pack, or `None`."""
    namespace, _, relative = identifier.partition(":")
    path = pack / "data" / namespace / "advancement" / (relative + ".json")
    body = _json_load(path)
    return body if isinstance(body, dict) else None


def advancement_ids(pack):
    """Every advancement id the loaded pack defines."""
    found = set()
    data = pack / "data"
    if not data.is_dir():
        return found
    for namespace in sorted(data.iterdir()):
        base = namespace / "advancement"
        if not base.is_dir():
            continue
        for path in sorted(base.rglob("*.json")):
            found.add(
                f"{namespace.name}:{path.relative_to(base).with_suffix('').as_posix()}"
            )
    return found


def advancement_triggers(pack, identifier):
    """`(criterion names, trigger names)` declared by one advancement."""
    body = advancement_definition(pack, identifier)
    if not body:
        return ([], [])
    criteria = body.get("criteria")
    if not isinstance(criteria, dict):
        return ([], [])
    triggers = sorted({
        str(entry.get("trigger", "")).split(":", 1)[-1]
        for entry in criteria.values()
        if isinstance(entry, dict)
    })
    return (sorted(criteria), triggers)


# ---------------------------------------------------------------------------
# Sandbox
# ---------------------------------------------------------------------------


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def make_sandbox(root, datapacks, assets_dir=None):
    """Build the throwaway server working directory.

    The world directory *is* the process working directory: `save_v2` writes
    `world_overlay.bin`, `commands_core` reads `ops.json` and `server_config`
    reads `server.toml` all by relative path. The `datapacks` directory is
    linked rather than copied: the server only reads it, and the vanilla pack is
    tens of megabytes.
    """
    root = Path(root)
    root.mkdir(parents=True, exist_ok=True)
    world = root / "world"
    world.mkdir(exist_ok=True)
    link = root / "datapacks"
    link.mkdir(exist_ok=True)
    target = datapack_root(datapacks)
    if target is not None:
        pack_link = link / target.name
        if not pack_link.exists():
            try:
                pack_link.symlink_to(target.resolve(), target_is_directory=True)
            except OSError:
                shutil.copytree(target, pack_link)
    return {
        "root": root,
        "world": world,
        "datapacks": link,
        "pack": target,
        "assets_dir": assets_dir,
    }


def server_environment(port, world, assets_dir=None):
    """Child environment for one boot.

    Every inherited `MEGU_*` override is dropped first, so a developer's ambient
    configuration cannot decide what this session proves.
    """
    env = {key: value for key, value in os.environ.items()
           if not key.startswith("MEGU_")}
    env.update({
        "MEGU_BIND_ADDR": "127.0.0.1",
        "MEGU_PORT": str(port),
        "MEGU_SEED": WORLD_SEED,
        "MEGU_ONLINE_MODE": "0",
        "MEGU_RESOURCE_PACK_URL": "",
        "MEGU_SINGLEPLAYER_INTEGRATED": "1",
        # The sandbox's operator path: `allow_unsafe_player_admin` makes the
        # connected client level 4, which /gamemode, /setblock need.
        "MEGU_ALLOW_PLAYER_ADMIN_COMMANDS": "1",
        "MEGU_WORLD_DIR": str(world),
    })
    if assets_dir:
        env["MEGU_ASSETS_DIR"] = str(assets_dir)
        env["MEGU_VERSION_DIR"] = str(assets_dir)
    return env


# ---------------------------------------------------------------------------
# Client
# ---------------------------------------------------------------------------


class PlaySession:
    """Protocol 767 client: handshake, login, configuration, play."""

    def __init__(self, port, name=PLAYER_NAME, view_distance=DEFAULT_VIEW_DISTANCE,
                 login_timeout=LOGIN_TIMEOUT):
        self.port = port
        self.name = name
        self.view_distance = view_distance
        self.login_timeout = login_timeout
        self.sock = None
        self.buffer = bytearray()
        self.compression = -1
        self.registries = []
        self.registry_packets = 0
        self.tag_packets = 0
        self.known_pack_offers = 0
        self.finish_packets = 0
        self.join_game = None
        self.chunks = {}
        self.chunk_batches = 0
        self.keep_alives = 0
        self.teleports = 0
        self.unknown = {}
        self.position = None
        self.health = None
        self.abilities = None
        self.state_id = 0
        self.slots = {}
        self.cursor = dict(EMPTY_STACK)
        self.contents = []
        self.award_stats = []
        self.recipe_head = None
        self.recipes_body = b""
        self.recipe_book = []
        self.advancements = []
        self.game_events = []
        self.set_times = []
        self.block_updates = []
        self.acks = []
        self.damage_events = 0
        self.hurt_animations = 0
        self.pongs = []
        self.system_chats = []
        self.disconnects = []
        self.component_slots = 0

    # -- transport ---------------------------------------------------------

    def open(self):
        self.sock = socket.create_connection(("127.0.0.1", self.port),
                                             timeout=self.login_timeout)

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

    def _fill(self, deadline):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("no packet before the deadline")
        self.sock.settimeout(remaining)
        try:
            chunk = self.sock.recv(65536)
        except socket.timeout:      # an OSError subclass below 3.10
            raise TimeoutError("no packet before the deadline") from None
        if not chunk:
            raise SessionError("the server closed the connection")
        self.buffer.extend(chunk)

    def _need(self, count, deadline):
        while len(self.buffer) < count:
            self._fill(deadline)

    def recv_frame(self, deadline):
        """One length-prefixed frame body, buffered so a timeout loses nothing."""
        while True:
            head = peek_varint(self.buffer)
            if head is not None:
                length, used = head
                if length <= 0 or length > MAX_PACKET_BYTES:
                    raise SessionError(f"invalid frame length {length}")
                if len(self.buffer) >= used + length:
                    payload = bytes(self.buffer[used:used + length])
                    del self.buffer[:used + length]
                    return payload
            self._need(len(self.buffer) + 1, deadline)

    def send(self, packet_id, body=b""):
        self.sock.sendall(frame(packet_id, body, self.compression))

    def recv(self, deadline=None):
        deadline = deadline or (time.monotonic() + self.login_timeout)
        packet = unframe(self.recv_frame(deadline), self.compression)
        return split_packet(packet)

    # -- phases ------------------------------------------------------------

    def handshake(self):
        table = protocol()
        self.send(
            table.packet("handshake", "serverbound", "handshake"),
            varint(PROTOCOL_VERSION)
            + encode_string("localhost")
            + struct.pack(">H", self.port)
            + varint(2),
        )

    def login(self):
        table = protocol()
        self.handshake()
        self.send(
            table.packet("login", "serverbound", "login_start"),
            encode_string(self.name) + offline_uuid(self.name),
        )
        deadline = time.monotonic() + self.login_timeout
        packet_id, body = self.recv(deadline)
        if packet_id == table.packet("login", "clientbound", "set_compression"):
            threshold, pos = read_varint(body, 0)
            if pos != len(body):
                raise SessionError("malformed set compression body")
            self.compression = threshold
            packet_id, body = self.recv(deadline)
        if packet_id == table.packet("login", "clientbound", "login_disconnect"):
            raise SessionError(f"login refused: {decode_reason(body)}")
        if packet_id != table.packet("login", "clientbound", "login_success"):
            raise SessionError(f"expected login success 0x02, got 0x{packet_id:02x}")
        self.send(table.packet("login", "serverbound", "login_acknowledged"))

    def configure(self):
        """Run the configuration exchange to `finish_configuration`."""
        table = protocol()
        sent_information = False
        deadline = time.monotonic() + self.login_timeout
        while True:
            packet_id, body = self.recv(deadline)
            if packet_id == table.packet("configuration", "clientbound",
                                         "select_known_packs"):
                self.known_pack_offers += 1
                if not sent_information:
                    self.send(
                        table.packet("configuration", "serverbound",
                                     "client_information"),
                        client_information(self.view_distance),
                    )
                    sent_information = True
                self.send(
                    table.packet("configuration", "serverbound", "select_known_packs"),
                    varint(0),
                )
            elif packet_id == table.packet("configuration", "clientbound",
                                           "registry_data"):
                self.registry_packets += 1
                self._note_registry(body)
            elif packet_id == table.packet("configuration", "clientbound",
                                           "update_tags"):
                self.tag_packets += 1
            elif packet_id == table.packet("configuration", "clientbound", "ping"):
                self.send(table.packet("configuration", "serverbound", "pong"), body)
            elif packet_id == table.packet("configuration", "clientbound", "keep_alive"):
                self.send(table.packet("configuration", "serverbound", "keep_alive"),
                          body)
            elif packet_id == table.packet("configuration", "clientbound",
                                           "finish_configuration"):
                self.finish_packets += 1
                self.send(table.packet("configuration", "serverbound",
                                       "finish_configuration"))
                return
            elif packet_id == table.packet("configuration", "clientbound", "disconnect"):
                raise SessionError(f"configuration refused: {decode_reason(body)}")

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

    # -- play --------------------------------------------------------------

    def join(self, min_chunks=MIN_PLAY_CHUNKS):
        """Read the play stream until the world is live under the player."""
        deadline = time.monotonic() + PLAY_TIMEOUT
        while len(self.chunks) < min_chunks or self.position is None:
            if time.monotonic() > deadline:
                raise SessionError(
                    f"{len(self.chunks)} chunk(s) and position="
                    f"{self.position is not None} after {PLAY_TIMEOUT:.0f}s; "
                    f"unknown play packets: {self.unknown}"
                )
            self.dispatch(*self.recv(deadline))
        return len(self.chunks)

    def pump(self, seconds, until=None):
        """Read for `seconds`, answering acks; stop early when `until` holds."""
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            if until is not None and until():
                return True
            try:
                self.dispatch(*self.recv(deadline))
            except TimeoutError:
                break
        return until() if until is not None else True

    def settle(self, quiet=0.4, limit=STEP_TIMEOUT):
        """Read until the server has been silent for `quiet` seconds."""
        deadline = time.monotonic() + limit
        last = time.monotonic()
        while time.monotonic() < deadline:
            remaining = min(quiet, max(0.05, deadline - time.monotonic()))
            try:
                self.dispatch(*self.recv(time.monotonic() + remaining))
            except TimeoutError:
                if time.monotonic() - last >= quiet:
                    return
                continue
            last = time.monotonic()

    def dispatch(self, packet_id, body):
        table = protocol()
        if packet_id == table.s2c("login"):
            self.join_game = decode_join_game(body)
        elif packet_id == table.s2c("level_chunk_with_light"):
            envelope = decode_chunk_envelope(body)
            self.chunks[(envelope["x"], envelope["z"])] = envelope
        elif packet_id == table.s2c("chunk_batch_finished"):
            self.chunk_batches += 1
            self.send(table.c2s("chunk_batch_received"), struct.pack(">f", 30.0))
        elif packet_id == table.s2c("chunk_batch_start"):
            pass
        elif packet_id == table.s2c("keep_alive"):
            self.keep_alives += 1
            self.send(table.c2s("keep_alive"), body)
        elif packet_id == table.s2c("player_position"):
            self.position = decode_position(body)
            self.send(table.c2s("accept_teleportation"),
                      varint(self.position["teleport_id"]))
            self.teleports += 1
        elif packet_id == table.s2c("disconnect"):
            reason = decode_reason(body)
            self.disconnects.append(reason)
            raise SessionError(f"disconnected in play: {reason}")
        elif packet_id == table.s2c("update_recipes"):
            self.recipe_head = decode_update_recipes_head(body)
            self.recipes_body = body
        elif packet_id == table.s2c("recipe"):
            self.recipe_book.append(decode_recipe_book(body))
        elif packet_id == table.s2c("update_advancements"):
            self.advancements.append(decode_update_advancements(body))
        elif packet_id == table.s2c("container_set_slot"):
            packet = decode_container_set_slot(body)
            self.state_id = packet["state_id"]
            if packet["slot"] < 0:
                # `-1` is the carried stack, not a menu slot.
                self.cursor = packet["stack"]
            elif packet["stack"]["count"]:
                self.slots[packet["slot"]] = packet["stack"]
            else:
                self.slots.pop(packet["slot"], None)
            if packet["stack"]["components"]:
                self.component_slots += 1
        elif packet_id == table.s2c("container_set_content"):
            packet = decode_container_set_content(body)
            self.state_id = packet["state_id"]
            self.cursor = packet["carried"]
            self.contents.append(packet)
            for index, stack in enumerate(packet["slots"]):
                if stack["count"]:
                    self.slots[index] = stack
                else:
                    self.slots.pop(index, None)
            if any(stack["components"] for stack in packet["slots"]):
                self.component_slots += 1
        elif packet_id == table.s2c("award_stats"):
            self.award_stats.append(decode_award_stats(body))
        elif packet_id == table.s2c("game_event"):
            self.game_events.append(decode_game_event(body))
        elif packet_id == table.s2c("player_abilities"):
            self.abilities = decode_player_abilities(body)
        elif packet_id == table.s2c("set_time"):
            self.set_times.append(decode_set_time(body))
        elif packet_id == table.s2c("block_update"):
            self.block_updates.append(decode_block_update(body))
        elif packet_id == table.s2c("block_changed_ack"):
            self.acks.append(Reader(body).varint())
        elif packet_id == table.s2c("set_health"):
            self.health = decode_set_health(body)
        elif packet_id == table.s2c("damage_event"):
            self.damage_events += 1
        elif packet_id == table.s2c("hurt_animation"):
            self.hurt_animations += 1
        elif packet_id == table.s2c("pong_response"):
            self.pongs.append(Reader(body).i64())
        elif packet_id == table.s2c("system_chat"):
            self.system_chats.append(body)
        else:
            self.unknown[packet_id] = self.unknown.get(packet_id, 0) + 1

    # -- actions -----------------------------------------------------------

    def command(self, text):
        """Send one command over `chat_command` (0x04), without the slash."""
        self.send(protocol().c2s("chat_command"), chat_command_body(text))

    def click(self, slot, button=BUTTON_LEFT, mode=CLICK_MODE_PICKUP,
              window=MENU_WINDOW_PLAYER, carried=None):
        self.send(
            protocol().c2s("container_click"),
            container_click_body(window, self.state_id, slot, button, mode, carried),
        )

    def creative_slot(self, slot, item, count):
        self.send(
            protocol().c2s("set_creative_mode_slot"),
            creative_slot_body(slot, {"item": item, "count": count}),
        )

    def start_destroy(self, position, sequence=0):
        self.send(
            protocol().c2s("player_action"),
            player_action_body(ACTION_START_DESTROY_BLOCK, position, 0, sequence),
        )

    def request_stats(self):
        self.send(protocol().c2s("client_command"),
                  varint(CLIENT_COMMAND_REQUEST_STATS))

    def ping(self, value=PING_PAYLOAD):
        """Ask for one `pong_response` round trip (the play-phase latency probe)."""
        self.send(protocol().c2s("ping_request"), struct.pack(">q", value))

    # -- queries -----------------------------------------------------------

    def find_slot(self, item, min_count=1):
        """The lowest menu slot holding at least `min_count` of `item`."""
        for slot in sorted(self.slots):
            stack = self.slots[slot]
            if stack["item"] == item and stack["count"] >= min_count:
                return slot
        return None

    def last_game_mode(self):
        for event in reversed(self.game_events):
            if event["event"] == GAME_EVENT_CHANGE_GAME_MODE:
                return round(event["value"])
        return None

    def recipe_book_ids(self, action):
        found = set()
        for packet in self.recipe_book:
            if packet["action"] == action:
                found.update(packet["recipes"])
        return found

    def advancement_progress(self):
        """Every achieved criterion seen, as `id -> set(criterion)`."""
        achieved = {}
        for packet in self.advancements:
            for identifier, criteria in packet["progress"].items():
                done = {name for name, hit in criteria.items() if hit}
                if done:
                    achieved.setdefault(identifier, set()).update(done)
        return achieved

    def advancement_added(self):
        found = set()
        for packet in self.advancements:
            found.update(entry["id"] for entry in packet["added"])
        return found

    def stats_entries(self):
        merged = {}
        for packet in self.award_stats:
            for category, stat, value in packet:
                merged[(category, stat)] = value
        return merged


# ---------------------------------------------------------------------------
# Server process
# ---------------------------------------------------------------------------


class ServerProcess:
    """One `megu` process pinned to a loopback port and a sandbox world."""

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
            options["start_new_session"] = True
        elif hasattr(subprocess, "CREATE_NEW_PROCESS_GROUP"):
            options["creationflags"] = subprocess.CREATE_NEW_PROCESS_GROUP
        self.proc = subprocess.Popen(
            [str(self.binary)],
            cwd=str(self.cwd),
            env=self.env,
            # A piped stdin is the integrated server's pause channel and the
            # console `/stop` path. stdout is not a terminal, so the server
            # stays on the plain console loop instead of the dashboard.
            stdin=subprocess.PIPE,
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

    def write_line(self, line):
        """Write one console line to the server's stdin."""
        if self.proc is None or self.proc.stdin is None:
            raise SessionError("the server has no stdin console")
        try:
            self.proc.stdin.write(line + "\n")
            self.proc.stdin.flush()
        except (BrokenPipeError, OSError) as error:
            raise SessionError(f"the stdin console refused {line!r}: {error}") from None

    def stderr_text(self):
        return "\n".join(self.lines)

    def stderr_tail(self, count=25):
        return "\n".join(self.lines[-count:])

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
        raise SessionError(
            f"the server never listened; stderr tail:\n{self.stderr_tail()}"
        )

    def stop(self, timeout=SHUTDOWN_TIMEOUT):
        """Ask the console for a clean shutdown, then report the exit code.

        `/stop` runs vanilla's `MinecraftServer.stopServer` path (players saved,
        world saved), which is the state the reload scenario needs; a second
        request and then SIGKILL keep a wedged build from hanging the harness.
        """
        if self.proc is None:
            return None
        if self.proc.poll() is None:
            try:
                self.write_line("stop")
            except SessionError:
                pass
        try:
            code = self.proc.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            try:
                self.write_line("stop")
            except SessionError:
                pass
            try:
                code = self.proc.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                self._kill()
                return None
        self._join_reader()
        return code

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
        if self.proc is not None and self.proc.stdin is not None:
            try:
                self.proc.stdin.close()
            except OSError:
                pass
        if self.proc is not None and self.proc.stderr is not None:
            self.proc.stderr.close()


# ---------------------------------------------------------------------------
# Report
# ---------------------------------------------------------------------------


class Report:
    """PASS/FAIL/SKIP rows with per-check detail and an optional JSON export."""

    def __init__(self):
        self.rows = []

    def pass_(self, name):
        self.rows.append(("PASS", name, []))
        return True

    def fail(self, name, detail):
        details = detail if isinstance(detail, list) else [str(detail)]
        self.rows.append(("FAIL", name, details))
        return False

    def skip(self, name, detail):
        self.rows.append(("SKIP", name, [str(detail)]))
        return True

    def require(self, name, condition, detail):
        if condition:
            return self.pass_(name)
        return self.fail(name, detail)

    def failures(self):
        return sum(1 for status, _, _ in self.rows if status == "FAIL")

    def skipped(self):
        return sum(1 for status, _, _ in self.rows if status == "SKIP")

    def passed(self):
        return sum(1 for status, _, _ in self.rows if status == "PASS")

    def emit(self, label):
        for status, name, details in self.rows:
            print(f"{status:4} {name}")
            for detail in details:
                print(f"      - {detail}")
        print(f"{label}: {self.passed()} passed, {self.skipped()} skipped, "
              f"{self.failures()} failed")
        return 1 if self.failures() else 0

    def to_json(self, label):
        return {
            "label": label,
            "passed": self.passed(),
            "skipped": self.skipped(),
            "failed": self.failures(),
            "checks": [
                {"status": status, "name": name, "details": details}
                for status, name, details in self.rows
            ],
        }


def write_json_report(path, report, label):
    body = report.to_json(label)
    target = Path(path)
    if not target.parent.exists():
        target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(json.dumps(body, indent=2, sort_keys=True) + "\n",
                      encoding="utf-8")
    return target


def stderr_fatal_lines(text):
    hits = []
    for line in text.splitlines():
        low = line.lower()
        marker = any(marker in low for marker in FATAL_STDERR_MARKERS)
        panic_count = "panicked=" in low and "panicked=0" not in low
        if marker or panic_count:
            hits.append(line)
    return hits


# ---------------------------------------------------------------------------
# Live scenarios
# ---------------------------------------------------------------------------


def player_block(position):
    """The block cell the player stands in, from a synchronised position."""
    return (
        int(position["x"] // 1),
        int(position["y"] // 1),
        int(position["z"] // 1),
    )


def scenario_join(report, session, facts):
    """Scenario 1: login -> configuration -> play bootstrap."""
    report.require(
        "join/configuration-stream",
        session.known_pack_offers >= 1 and session.finish_packets >= 1
        and session.registry_packets >= 10 and session.tag_packets >= 1,
        f"known-pack offers {session.known_pack_offers}, finish "
        f"{session.finish_packets}, registry packets {session.registry_packets} "
        f"(want >= 10), update tags {session.tag_packets}",
    )
    join = session.join_game
    report.require(
        "join/login-0x2b",
        join is not None and join["dimension_name"] == "minecraft:overworld"
        and join["game_mode"] in (GAMEMODE_SURVIVAL, GAMEMODE_CREATIVE),
        f"login packet: {join}",
    )
    report.require(
        "join/position-0x40",
        session.position is not None and session.teleports >= 1,
        f"player_position seen={session.position is not None}; confirm teleport "
        f"sent {session.teleports}",
    )
    report.require(
        "join/chunks-0x27",
        len(session.chunks) >= MIN_PLAY_CHUNKS,
        f"{len(session.chunks)} chunk(s) with light (want >= {MIN_PLAY_CHUNKS})",
    )
    report.require(
        "join/abilities-0x38",
        session.abilities is not None,
        "no player_abilities packet",
    )
    report.require(
        "join/recipes-0x77",
        session.recipe_head is not None and session.recipe_head > 0,
        f"update_recipes declared {session.recipe_head} entries",
    )
    init = [packet for packet in session.recipe_book
            if packet["action"] == RECIPE_BOOK_INIT]
    report.require(
        "join/recipe-book-init-0x41",
        bool(init),
        "recipe book packets seen="
        f"{[(p['action'], len(p['recipes'])) for p in session.recipe_book]}",
    )
    report.require(
        "join/advancements-0x74",
        bool(session.advancements)
        and any(packet["added"] for packet in session.advancements),
        f"update_advancements packets={len(session.advancements)}",
    )
    report.require(
        "join/no-disconnect",
        not session.disconnects,
        f"disconnects: {session.disconnects}",
    )
    # The recipe stream is the datapack's own recipe universe, so the recipes
    # the sandbox pack defines must appear inside the 0x77 body.
    sample = sorted(facts["recipes"])[:3]
    if sample:
        missing = body_carries_strings(session.recipes_body, sample)
        report.require(
            "join/recipes-0x77-carries-datapack-ids",
            not missing,
            f"recipe ids absent from the 0x77 body: {missing}",
        )
    else:
        report.skip("join/recipes-0x77-carries-datapack-ids",
                    "the sandbox pack defines no recipes")


def scenario_survival_crafting(report, session, facts):
    """Scenario 2: creative seed -> survival craft -> unlock, advancement, stats."""
    table = facts["table"]
    pack = facts["pack"]
    logs = table.item_id("minecraft:oak_log")
    planks_id = table.item_id("minecraft:oak_planks")
    table_id = table.item_id("minecraft:crafting_table")

    session.command("gamemode creative")
    session.pump(
        10.0,
        until=lambda: session.last_game_mode() == GAMEMODE_CREATIVE
        and session.abilities is not None and session.abilities["instabuild"],
    )
    report.require(
        "survival/gamemode-creative-0x22",
        session.last_game_mode() == GAMEMODE_CREATIVE,
        f"game events: {session.game_events}",
    )
    report.require(
        "survival/creative-abilities-0x38",
        session.abilities is not None and session.abilities["instabuild"]
        and session.abilities["invulnerable"] and session.abilities["may_fly"],
        f"abilities: {session.abilities}",
    )

    session.creative_slot(MENU_HOTBAR_FIRST, logs, 4)
    session.pump(10.0, until=lambda: session.slots.get(
        MENU_HOTBAR_FIRST, {}).get("item") == logs)
    seeded = session.slots.get(MENU_HOTBAR_FIRST)
    report.require(
        "survival/set-creative-mode-slot-0x32",
        seeded is not None and seeded["item"] == logs and seeded["count"] == 4,
        f"slot {MENU_HOTBAR_FIRST} after 0x32: {seeded}",
    )

    session.command("gamemode survival")
    session.pump(
        10.0,
        until=lambda: session.last_game_mode() == GAMEMODE_SURVIVAL
        and session.abilities is not None
        and not session.abilities["instabuild"],
    )
    report.require(
        "survival/gamemode-survival-0x22",
        session.last_game_mode() == GAMEMODE_SURVIVAL,
        f"game events: {session.game_events}",
    )
    report.require(
        "survival/survival-abilities-0x38",
        session.abilities is not None
        and not session.abilities["instabuild"]
        and not session.abilities["invulnerable"],
        f"abilities: {session.abilities}",
    )

    # Vanilla survival loop: pick the logs up, put one in the 2x2 grid, put the
    # rest back, then shift-click the result so the craft lands in the inventory
    # -- the shape `ResultSlot.checkTakeAchievements` awards the crafted
    # statistic, the recipe unlock and the advancement triggers against.
    session.click(MENU_HOTBAR_FIRST)
    session.settle()
    session.click(MENU_CRAFT_GRID[0], button=BUTTON_RIGHT)
    session.settle()
    session.click(MENU_HOTBAR_FIRST)
    session.settle()
    result = session.slots.get(MENU_RESULT_SLOT)
    report.require(
        "survival/craft-result-oak-planks",
        result is not None and result["item"] == planks_id and result["count"] == 4,
        f"craft result slot after one log in the grid: {result} "
        f"(oak_planks id {planks_id})",
    )
    session.click(MENU_RESULT_SLOT, mode=CLICK_MODE_QUICK_MOVE)
    session.settle()
    planks_slot = session.find_slot(planks_id, 4)
    report.require(
        "survival/crafted-planks-into-inventory-0x15",
        planks_slot is not None,
        f"no inventory slot holds 4 oak_planks; slots {session.slots}",
    )
    report.require(
        "survival/result-slot-cleared-0x15",
        session.slots.get(MENU_RESULT_SLOT) is None,
        f"result slot after the take: {session.slots.get(MENU_RESULT_SLOT)}",
    )

    # Four planks on the cursor: one per grid slot, then shift-click the table.
    if planks_slot is not None:
        session.click(planks_slot)
        session.settle()
    for slot in MENU_CRAFT_GRID:
        session.click(slot, button=BUTTON_RIGHT)
        session.settle()
    result = session.slots.get(MENU_RESULT_SLOT)
    report.require(
        "survival/craft-result-crafting-table",
        result is not None and result["item"] == table_id and result["count"] == 1,
        f"craft result slot after four planks: {result} "
        f"(crafting_table id {table_id})",
    )
    session.click(MENU_RESULT_SLOT, mode=CLICK_MODE_QUICK_MOVE)
    session.settle()
    table_slot = session.find_slot(table_id, 1)
    report.require(
        "survival/crafted-table-into-inventory-0x15",
        table_slot is not None,
        f"no inventory slot holds the crafting_table; slots {session.slots}",
    )

    expected_planks = recipe_ids_for_result(pack, "minecraft:oak_planks")
    expected_table = recipe_ids_for_result(pack, "minecraft:crafting_table")
    unlocked = session.recipe_book_ids(RECIPE_BOOK_ADD)
    report.require(
        "survival/recipe-book-add-0x41",
        bool(unlocked),
        "no 0x41 ADD packet unlocked a recipe after crafting",
    )
    if expected_planks:
        report.require(
            "survival/recipe-book-add-covers-crafted-item",
            bool(unlocked & expected_planks),
            f"ADD ids {sorted(unlocked)[:8]} miss the oak_planks recipes "
            f"{sorted(expected_planks)}",
        )
    else:
        report.skip("survival/recipe-book-add-covers-crafted-item",
                    "the pack defines no oak_planks recipe")
    if expected_table:
        report.require(
            "survival/unlock-covers-crafting-table",
            bool((unlocked | session.recipe_book_ids(RECIPE_BOOK_INIT))
                 & expected_table),
            f"unlocked ids miss {sorted(expected_table)}; ADD ids "
            f"{sorted(unlocked)[:8]}",
        )
    else:
        report.skip("survival/unlock-covers-crafting-table",
                    "the pack defines no crafting_table recipe")

    story = "minecraft:story/root"
    criteria, triggers = advancement_triggers(pack, story)
    seen = session.advancement_added() | set(session.advancement_progress())
    if criteria:
        report.require(
            "survival/advancement-definition-is-data",
            "inventory_changed" in triggers,
            f"{story} triggers {triggers} (want the inventory_changed trigger the "
            "crafted-take seam fires)",
        )
        achieved = session.advancement_progress().get(story, set())
        report.require(
            "survival/advancement-progress-0x74",
            bool(achieved & set(criteria)),
            f"{story} achieved criteria {sorted(achieved)} (want one of "
            f"{criteria}); advancement packets={len(session.advancements)}",
        )
        stray = sorted(seen - advancement_ids(pack))
        report.require(
            "survival/advancement-ids-are-datapack-ids",
            not stray,
            f"ids the pack does not define were sent: {stray}",
        )
    else:
        report.skip("survival/advancement-progress-0x74",
                    f"the pack defines no {story} advancement")

    session.request_stats()
    play_time = table.custom_stat_id("minecraft:play_time")
    session.pump(STEP_TIMEOUT, until=lambda: bool(session.stats_entries()))
    stats = session.stats_entries()
    report.require(
        "survival/client-command-request-stats-0x09",
        bool(stats),
        "no award_stats packet answered client_command action 1",
    )
    crafted = {stat: value for (category, stat), value in stats.items()
               if category == STAT_CRAFTED}
    report.require(
        "survival/crafted-stat-0x04",
        crafted.get(planks_id, 0) >= 4 and crafted.get(table_id, 0) >= 1,
        f"crafted counters {crafted} (want oak_planks >= 4, crafting_table >= 1)",
    )
    custom = {stat: value for (category, stat), value in stats.items()
              if category == STAT_CUSTOM}
    report.require(
        "survival/custom-stat-0x04",
        custom.get(play_time, 0) > 0,
        f"custom counters {custom}; play_time id {play_time}",
    )
    report.require(
        "survival/no-disconnect",
        not session.disconnects,
        f"disconnects: {session.disconnects}",
    )


def scenario_creative(report, session, facts):
    """Scenario 3: creative abilities, creative slot, instant break, no damage."""
    table = facts["table"]
    stone = table.item_id("minecraft:stone")

    session.command("gamemode creative")
    session.pump(
        10.0,
        until=lambda: session.last_game_mode() == GAMEMODE_CREATIVE
        and session.abilities is not None and session.abilities["instabuild"],
    )
    report.require(
        "creative/game-event-change-mode-0x22",
        session.last_game_mode() == GAMEMODE_CREATIVE,
        f"game events: {session.game_events}",
    )
    report.require(
        "creative/abilities-0x38",
        session.abilities is not None and session.abilities["invulnerable"]
        and session.abilities["may_fly"] and session.abilities["instabuild"],
        f"abilities: {session.abilities}",
    )

    session.creative_slot(MENU_HOTBAR_FIRST, stone, 64)
    session.pump(10.0, until=lambda: session.slots.get(
        MENU_HOTBAR_FIRST, {}).get("item") == stone)
    seeded = session.slots.get(MENU_HOTBAR_FIRST)
    report.require(
        "creative/set-creative-mode-slot-0x32",
        seeded is not None and seeded["item"] == stone and seeded["count"] == 64,
        f"slot {MENU_HOTBAR_FIRST} after 0x32: {seeded}",
    )

    position = session.position
    if position is None:
        report.fail("creative/instant-break-0x24", "no synchronised position")
        return
    feet = player_block(position)
    target = (feet[0] + 2, feet[1] + 1, feet[2])

    # Place a block that never occurs naturally in terrain so `setblock` is
    # guaranteed to mutate the cell and broadcast a `0x09` block_update.
    session.command(
        f"setblock {target[0]} {target[1]} {target[2]} minecraft:diamond_block replace"
    )
    session.pump(
        STEP_TIMEOUT,
        until=lambda: any(update["position"] == target and update["state"] != 0
                          for update in session.block_updates),
    )
    placed = [update for update in session.block_updates if update["position"] == target]
    report.require(
        "creative/setblock-0x09",
        bool(placed) and placed[-1]["state"] != 0,
        f"block updates at {target}: {placed}",
    )
    state_before = placed[-1]["state"] if placed else 0

    session.start_destroy(target, sequence=1)
    session.pump(
        STEP_TIMEOUT,
        until=lambda: any(update["position"] == target and update["state"] == 0
                          for update in session.block_updates),
    )
    after = [update for update in session.block_updates if update["position"] == target]
    report.require(
        "creative/instant-break-0x24",
        bool(after) and after[-1]["state"] == 0 and state_before != 0,
        f"block updates at {target} after START_DESTROY_BLOCK: {after} "
        f"(was state {state_before})",
    )
    report.require(
        "creative/block-changed-ack-0x05",
        bool(session.acks),
        f"block_changed_ack sequences: {session.acks}",
    )

    # Vanilla: a creative player is invulnerable, so standing in fire deals no
    # damage and plays no hurt animation.
    session.command(f"setblock {feet[0]} {feet[1]} {feet[2]} minecraft:fire replace")
    session.pump(4.0)
    health = session.health["health"] if session.health else None
    report.require(
        "creative/burning-without-damage-0x5d",
        health == 20.0 and session.damage_events == 0 and session.hurt_animations == 0,
        f"health {health}, damage events {session.damage_events}, hurt animations "
        f"{session.hurt_animations} while standing in fire as a creative player",
    )
    session.start_destroy(feet, sequence=2)
    session.settle()
    report.require(
        "creative/no-disconnect",
        not session.disconnects,
        f"disconnects: {session.disconnects}",
    )


def scenario_pause(report, session, server):
    """Scenario 4: `__megu_sp_pause` stops and resumes the world clock."""
    session.pump(6.0, until=lambda: bool(session.set_times))
    if not session.set_times:
        report.fail("pause/set-time-before-pause-0x64",
                    "no set_time packet before the pause")
        return
    report.pass_("pause/set-time-before-pause-0x64")
    session.settle(quiet=0.5, limit=4.0)      # drain frames already in flight

    try:
        server.write_line(PAUSE_LINE_ON)
    except SessionError as error:
        report.fail("pause/stdin-channel", str(error))
        return
    report.pass_("pause/stdin-channel")
    # A set_time the server sent before it saw the pause line may still be in
    # flight; drain it before the baseline so the clock check measures the
    # paused world rather than the wire delay around the transition.
    session.settle(quiet=0.5, limit=4.0)

    before = session.set_times[-1]["age"]
    seen = len(session.set_times)
    keep_alives = session.keep_alives
    try:
        session.pump(3.0)
    except (SessionError, ProtocolError):
        pass                      # recorded through `session.disconnects` below
    # The connection itself stays serviced while the world clock is stopped: a
    # latency probe sent during the pause must still come back.
    session.ping()
    answered = False
    try:
        answered = session.pump(5.0, until=lambda: PING_PAYLOAD in session.pongs)
    except (SessionError, ProtocolError):
        pass
    paused_times = session.set_times[seen:]
    report.require(
        "pause/world-clock-stops-0x64",
        not paused_times,
        f"{len(paused_times)} set_time packet(s) arrived while paused: "
        f"{paused_times[:4]}",
    )
    report.require(
        "pause/connection-survives",
        not session.disconnects and session.sock is not None,
        f"disconnects while paused: {session.disconnects}",
    )
    report.require(
        "pause/keep-alives-answered",
        session.keep_alives >= keep_alives,
        f"keep-alives before {keep_alives}, after {session.keep_alives}",
    )
    report.require(
        "pause/ping-answered-0x36",
        answered and PING_PAYLOAD in session.pongs,
        f"pong payloads seen: {session.pongs}",
    )

    try:
        server.write_line(PAUSE_LINE_OFF)
    except SessionError as error:
        report.fail("pause/resume-line", str(error))
        return
    resumed = False
    try:
        resumed = session.pump(
            12.0,
            until=lambda: any(packet["age"] > before for packet in session.set_times),
        )
    except (SessionError, ProtocolError):
        pass
    after = session.set_times[-1]["age"] if session.set_times else None
    report.require(
        "pause/world-clock-resumes-0x64",
        bool(resumed) and after is not None and after > before,
        f"world age before {before}, after {after}",
    )
    report.require(
        "pause/no-disconnect",
        not session.disconnects,
        f"disconnects: {session.disconnects}",
    )


def scenario_persistence(report, first, second, facts):
    """Scenario 5: the saved world and player survive a clean restart."""
    table = facts["table"]
    table_id = table.item_id("minecraft:crafting_table")
    join = second.join_game
    report.require(
        "persist/login-0x2b",
        join is not None and join["game_mode"] == GAMEMODE_CREATIVE,
        f"game mode after reload: {join['game_mode'] if join else None} "
        f"(want the persisted creative mode {GAMEMODE_CREATIVE})",
    )
    report.require(
        "persist/chunks-0x27",
        len(second.chunks) >= MIN_PLAY_CHUNKS,
        f"{len(second.chunks)} chunk(s) after reload",
    )
    table_slot = second.find_slot(table_id, 1)
    report.require(
        "persist/inventory-0x15",
        table_slot is not None,
        f"no inventory slot holds the crafting_table after reload; slots "
        f"{second.slots}",
    )
    if first.position and second.position:
        moved = max(
            abs(first.position["x"] - second.position["x"]),
            abs(first.position["y"] - second.position["y"]),
            abs(first.position["z"] - second.position["z"]),
        )
        report.require(
            "persist/position-0x40",
            moved <= 2.0,
            f"position moved {moved:.3f} blocks across the restart: "
            f"({first.position['x']}, {first.position['y']}, "
            f"{first.position['z']}) -> ({second.position['x']}, "
            f"{second.position['y']}, {second.position['z']})",
        )
    else:
        report.fail("persist/position-0x40", "no synchronised position on one boot")

    expected_planks = recipe_ids_for_result(facts["pack"], "minecraft:oak_planks")
    expected_table = recipe_ids_for_result(facts["pack"], "minecraft:crafting_table")
    init = second.recipe_book_ids(RECIPE_BOOK_INIT)
    wanted = expected_planks | expected_table
    if wanted:
        report.require(
            "persist/recipe-book-init-0x41",
            bool(init & wanted),
            f"initial recipe book {sorted(init)[:8]} misses the crafted recipes "
            f"{sorted(wanted)}",
        )
    else:
        report.skip("persist/recipe-book-init-0x41",
                    "the pack defines no crafted recipe")
    story = "minecraft:story/root"
    criteria, _triggers = advancement_triggers(facts["pack"], story)
    if criteria:
        achieved = second.advancement_progress().get(story, set())
        report.require(
            "persist/advancements-0x74",
            bool(achieved & set(criteria)),
            f"{story} after reload achieved {sorted(achieved)} "
            f"(want one of {criteria})",
        )
    else:
        report.skip("persist/advancements-0x74",
                    f"the pack defines no {story} advancement")
    report.require(
        "persist/no-disconnect",
        not second.disconnects,
        f"disconnects: {second.disconnects}",
    )


def live_input_problems(binary, datapacks):
    problems = []
    if not binary:
        problems.append("--bin was not given")
    else:
        path = Path(binary)
        if not path.is_file():
            problems.append(f"--bin does not name a file: {binary}")
        elif path.stat().st_size == 0:
            problems.append(f"--bin names an empty file: {binary}")
    if datapack_root(datapacks) is None:
        problems.append(
            f"no datapack pack under {datapacks or '<unset>'}; the recipe and "
            "advancement scenarios need the pack the server loads "
            "(pass --datapacks)"
        )
    return problems


def open_session(port):
    """Connect and run login -> configuration -> play."""
    session = PlaySession(port)
    try:
        session.open()
        session.login()
        session.configure()
        session.join()
    except Exception:
        session.close()
        raise
    return session


def run_scenario(report, name, step, *args):
    """Run one scenario, recording an abort instead of hiding later scenarios."""
    try:
        step(report, *args)
    except (SessionError, ProtocolError, OSError, TimeoutError, TableError) as error:
        report.fail(f"{name}/aborted", f"{type(error).__name__}: {error}")


def run_live(binary, json_out=None, sandbox=None, keep=False, datapacks=None,
             assets_dir=None):
    """Boot, play the five scenarios, restart, and report."""
    report = Report()
    problems = live_input_problems(binary, datapacks)
    if problems:
        for problem in problems:
            print(f"FAIL: {problem}")
        return 1
    try:
        table = protocol()
    except TableError as error:
        print(f"FAIL: {error}")
        return 1

    root = Path(sandbox) if sandbox else Path(tempfile.mkdtemp(prefix="megu-e2e-"))
    root.mkdir(parents=True, exist_ok=True)
    assets = Path(assets_dir) if assets_dir else None
    paths = make_sandbox(root / "tree", datapacks, assets)
    pack = paths["pack"]
    facts = {
        "table": table,
        "pack": pack,
        "recipes": recipe_ids_for_result(pack, "minecraft:oak_planks")
        | recipe_ids_for_result(pack, "minecraft:crafting_table"),
    }
    first = None
    second = None
    boots = []
    try:
        # ---- boot 1 ------------------------------------------------------
        port = free_port()
        server = ServerProcess(binary,
                              server_environment(port, paths["world"], assets),
                              paths["world"])
        boots.append(server)
        try:
            server.start()
            server.wait_listening()
            first = open_session(port)
            run_scenario(report, "join", scenario_join, first, facts)
            run_scenario(report, "survival", scenario_survival_crafting, first, facts)
            run_scenario(report, "creative", scenario_creative, first, facts)
            run_scenario(report, "pause", scenario_pause, first, server)
        except (SessionError, ProtocolError, OSError, TimeoutError, TableError) as error:
            report.fail("boot1/session", f"{type(error).__name__}: {error}")
        finally:
            if first is not None:
                first.close()
            code = server.stop()
            report.require("boot1/clean-shutdown", code == 0, f"exit code {code}")
            fatal = stderr_fatal_lines(server.stderr_text())
            report.require("boot1/no-fatal-stderr", not fatal, fatal or "clean")

        # ---- boot 2: the same world, a fresh process ---------------------
        port = free_port()
        server = ServerProcess(binary,
                              server_environment(port, paths["world"], assets),
                              paths["world"])
        boots.append(server)
        try:
            server.start()
            server.wait_listening()
            second = open_session(port)
            if first is not None:
                run_scenario(report, "persist", scenario_persistence,
                             first, second, facts)
            else:
                report.fail("persist/session", "boot1 never produced a session")
        except (SessionError, ProtocolError, OSError, TimeoutError, TableError) as error:
            report.fail("boot2/session", f"{type(error).__name__}: {error}")
        finally:
            if second is not None:
                second.close()
            code = server.stop()
            report.require("boot2/clean-shutdown", code == 0, f"exit code {code}")
            fatal = stderr_fatal_lines(server.stderr_text())
            report.require("boot2/no-fatal-stderr", not fatal, fatal or "clean")
    finally:
        for server in boots:
            if server.proc is not None and server.proc.poll() is None:
                server.terminate()

    if json_out:
        print(f"report: {write_json_report(json_out, report, 'survival_creative_100_e2e')}")
    status = report.emit("survival+creative e2e")
    if keep:
        print(f"sandbox: {paths['root']}")
    elif not sandbox:
        shutil.rmtree(root, ignore_errors=True)
    return status


# ---------------------------------------------------------------------------
# Hermetic self-test
# ---------------------------------------------------------------------------


def expect(condition, message):
    if not condition:
        raise AssertionError(message)


def expect_raises(callable_, message, error=ProtocolError):
    try:
        callable_()
    except error:
        return
    raise AssertionError(message)


SYNTHETIC_TABLE = """
pub(crate) static V767_PACKETS: [(PacketPhase, PacketDir, &str, u32); 4] = [
    (PacketPhase::Login, PacketDir::Serverbound, "login_start", 0x00),
    (PacketPhase::Play, PacketDir::Clientbound, "login", 0x2b),
    (PacketPhase::Play, PacketDir::Clientbound, "recipe", 0x41),
    (PacketPhase::Play, PacketDir::Serverbound, "container_click", 0x0e),
];

/// minecraft:item names, index = protocol id.
pub static V767_ITEMS: [&str; 3] = [
    "minecraft:air", "minecraft:oak_log", "minecraft:oak_planks",
];

/// minecraft:custom_stat names, index = protocol id.
pub const V767_CUSTOM_STATS: [&str; 2] = [
    "minecraft:leave_game", "minecraft:play_time",
];
"""


def nbt_compound(name_value_pairs):
    """Encode one network-NBT compound holding string entries."""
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
    body += nbt_compound([("MOTION_BLOCKING", "abc")])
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
    body += bytes([0, 1, 0])                # reduced debug, respawn, limited
    body += varint(0) + encode_string(dimension)
    body += struct.pack(">q", 12026)        # hashed seed
    body += bytes([0]) + struct.pack(">b", -1)
    body += bytes([0, 0])                   # debug, flat
    body += bytes([0])                      # no death location
    body += varint(0)                       # portal cooldown
    body += bytes([0])                      # enforces secure chat
    return bytes(body)


def synthetic_position_body(teleport_id=7, x=8.5, y=64.0, z=-3.5):
    return (
        struct.pack(">dddffB", x, y, z, 90.0, 0.0, 0)
        + varint(teleport_id)
    )


def synthetic_advancement_body(identifier="minecraft:story/root"):
    """One 0x74 body: one added advancement with a display, plus progress."""
    body = bytearray()
    body += bytes([0])                                  # reset
    body += varint(1)                                   # added count
    body += encode_string(identifier)
    body += bytes([0])                                  # no parent
    body += bytes([1])                                  # has display
    body += nbt_compound([("translate", "title")])       # title
    body += nbt_compound([("translate", "description")])
    body += varint(1) + varint(1) + varint(0) + varint(0)   # icon stack
    body += varint(0)                                   # frame
    body += struct.pack(">i", 1)                        # flags: background
    body += encode_string("minecraft:textures/block/stone.png")
    body += struct.pack(">ff", 0.0, 0.0)
    body += varint(1) + varint(1) + encode_string("crafting_table")
    body += bytes([0])                                  # sends telemetry
    body += varint(0)                                   # removed
    body += varint(1)                                   # progress count
    body += encode_string(identifier)
    body += varint(1) + encode_string("crafting_table") + bytes([1]) \
        + struct.pack(">q", 1700000000000)
    return bytes(body)


def write_datapack_fixture(root):
    """A miniature datapack with one recipe and one advancement."""
    root = Path(root)
    recipes = root / "data" / "minecraft" / "recipe"
    recipes.mkdir(parents=True, exist_ok=True)
    (recipes / "oak_planks.json").write_text(
        json.dumps({"type": "minecraft:crafting_shapeless",
                    "result": {"id": "minecraft:oak_planks", "count": 4}}),
        encoding="utf-8",
    )
    advancements = root / "data" / "minecraft" / "advancement" / "story"
    advancements.mkdir(parents=True, exist_ok=True)
    (advancements / "root.json").write_text(
        json.dumps({
            "criteria": {
                "crafting_table": {
                    "conditions": {"items": [{"items": "minecraft:crafting_table"}]},
                    "trigger": "minecraft:inventory_changed",
                }
            },
            "requirements": [["crafting_table"]],
        }),
        encoding="utf-8",
    )
    return root


def self_test():
    """Hermetic suite: table, codec, packet bodies, datapack facts, entry."""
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

    # -- protocol table ----------------------------------------------------

    @check("table/parses-a-source")
    def _table_parse():
        table = parse_protocol_table(SYNTHETIC_TABLE, "<synthetic>")
        expect(table.packet("login", "serverbound", "login_start") == 0x00,
               "login_start id did not parse")
        expect(table.s2c("login") == 0x2B, "the play login id did not parse")
        expect(table.s2c("recipe") == 0x41, "the recipe book id did not parse")
        expect(table.c2s("container_click") == 0x0E,
               "container_click did not parse")
        expect(table.item_id("minecraft:oak_log") == 1, "oak_log id did not parse")
        expect(table.item_id("oak_planks") == 2, "a bare item name did not normalize")
        expect(table.item_name(0) == "minecraft:air", "item_name did not round-trip")
        expect(table.custom_stat_id("minecraft:play_time") == 1,
               "the custom stat id did not parse")
        expect_raises(lambda: table.s2c("no_such_packet"),
                      "an unknown packet id resolved", TableError)
        expect_raises(lambda: table.item_id("minecraft:nope"),
                      "an unknown item resolved", TableError)
        expect_raises(lambda: table.item_name(99), "an out-of-range item resolved",
                      TableError)

    @check("table/rejects-malformed-sources")
    def _table_rejects():
        expect_raises(lambda: parse_protocol_table("", "<empty>"),
                      "an empty source parsed", TableError)
        expect_raises(
            lambda: parse_protocol_table(
                SYNTHETIC_TABLE.replace("V767_CUSTOM_STATS", "NOPE"), "<broken>"),
            "a missing custom-stat array parsed",
            TableError,
        )
        expect_raises(
            lambda: parse_protocol_table(
                SYNTHETIC_TABLE.replace("minecraft:oak_log", "minecraft:oak_log",
                                        ).replace("V767_ITEMS", "NOPE_ITEMS"),
                "<broken>"),
            "a missing item array parsed",
            TableError,
        )

    @check("table/real-repository-table")
    def _real_table():
        table = protocol()
        ids = table.phase_ids("play", "clientbound")
        expect(len(ids) > 100, f"the play table carries only {len(ids)} ids")
        expect(sorted(ids.values()) == list(range(len(ids))),
               "the clientbound play ids are not a dense range")
        serverbound = table.phase_ids("play", "serverbound")
        expect(sorted(serverbound.values()) == list(range(len(serverbound))),
               "the serverbound play ids are not a dense range")
        expect(table.s2c("update_advancements") == 0x74,
               "update_advancements is not 0x74, which "
               "src/world_mechanisms.rs::UPDATE_ADVANCEMENTS_PACKET_ID sends")
        expect(table.s2c("update_recipes") == 0x77, "update_recipes is not 0x77")
        expect(table.s2c("recipe") == 0x41, "the recipe book packet is not 0x41")
        expect(table.c2s("set_creative_mode_slot") == 0x32,
               "set_creative_mode_slot is not 0x32")
        expect(table.c2s("player_action") == 0x24, "player_action is not 0x24")
        expect(table.c2s("client_command") == 0x09, "client_command is not 0x09")
        expect(table.c2s("chat_command") == 0x04, "chat_command is not 0x04")
        expect(len(table.items) > 1000, f"only {len(table.items)} items parsed")
        expect(table.item_name(0) == "minecraft:air",
               "the item table does not start at air")
        expect(table.custom_stat_id("minecraft:play_time") > 0,
               "play_time is not a custom statistic")
        expect(table.item_id("minecraft:oak_log") > 0, "oak_log is not an item")

    @check("table/lookup-is-directional")
    def _directionality():
        table = protocol()
        expect(table.packet("configuration", "clientbound", "keep_alive") == 0x04,
               "configuration keep_alive (clientbound) is not 0x04")
        expect(table.packet("configuration", "serverbound", "keep_alive") == 0x04,
               "configuration keep_alive (serverbound) is not 0x04")
        expect(table.packet("play", "clientbound", "keep_alive") == 0x26,
               "play keep_alive (clientbound) is not 0x26")
        expect(table.packet("play", "serverbound", "keep_alive") == 0x18,
               "play keep_alive (serverbound) is not 0x18")

    # -- codec -------------------------------------------------------------

    @check("codec/varint-roundtrip")
    def _varint_roundtrip():
        for value in (0, 1, 2, 127, 128, 255, 2097151, 2147483647, 4294967295):
            encoded = varint(value)
            decoded, pos = read_varint(encoded)
            expect(decoded == value, f"{value} round-tripped as {decoded}")
            expect(pos == len(encoded), f"{value} left {len(encoded) - pos} byte(s)")
        expect(varint(0) == b"\x00", "VarInt(0) is one zero byte")
        expect(varint(127) == b"\x7f", "VarInt(127) is one byte")
        expect(varint(128) == b"\x80\x01", "VarInt(128) is two bytes")

    @check("codec/varint-bounds")
    def _varint_bounds():
        expect_raises(lambda: varint(-1), "a negative VarInt was accepted")
        expect_raises(lambda: varint(1 << 32), "an oversized VarInt was accepted")
        expect_raises(lambda: varint(True), "a boolean VarInt was accepted")
        expect_raises(lambda: read_varint(b"\x80\x80\x80\x80\x80\x01"),
                      "a six-byte VarInt was accepted")
        expect(peek_varint(b"\x80") is None, "an incomplete VarInt looked complete")
        expect(peek_varint(b"\xac\x02") == (300, 2), "a two-byte peek decoded wrong")

    @check("codec/framing-uncompressed")
    def _framing_plain():
        packet = frame(0x2B, b"\x01\x02\x03")
        length, pos = read_varint(packet)
        expect(length == len(packet) - pos, "uncompressed length prefix mismatch")
        expect(split_packet(packet[pos:]) == (0x2B, b"\x01\x02\x03"),
               "packet id/body did not survive the round trip")
        expect(unframe(packet[pos:]) == varint(0x2B) + b"\x01\x02\x03",
               "unframe is not the identity without compression")

    @check("codec/framing-compressed")
    def _framing_compressed():
        for threshold in (256, 0, 1):
            body = bytes(range(256)) * 4
            packet = frame(0x27, body, threshold)
            length, pos = read_varint(packet)
            payload = packet[pos:]
            expect(length == len(payload), "compressed length prefix mismatch")
            packet_id, decoded = split_packet(unframe(payload, threshold))
            expect(packet_id == 0x27 and decoded == body,
                   f"threshold {threshold} lost payload bytes")
        small = frame(0x02, b"", 256)
        payload = small[read_varint(small)[1]:]
        expect(payload[0] == 0, "a packet under the threshold must send data_len 0")
        large = frame(0x27, bytes(1024), 256)
        payload = large[read_varint(large)[1]:]
        data_length, _pos = read_varint(payload)
        expect(data_length == len(varint(0x27)) + 1024,
               f"the declared decompressed length {data_length} is wrong")

    @check("codec/framing-rejects-corruption")
    def _framing_corruption():
        expect_raises(lambda: unframe(varint(0) + bytes(300), 256),
                      "an uncompressed frame above the threshold was accepted")
        expect_raises(lambda: unframe(varint(10) + b"not-zlib!!", 256),
                      "an invalid zlib body was accepted")
        expect_raises(lambda: unframe(varint(999) + zlib.compress(b"abc"), 256),
                      "a decompressed length mismatch was accepted")

    @check("codec/nbt-bounds")
    def _nbt_bounds():
        reader = Reader(nbt_compound([("k", "v")]))
        reader.skip_nbt()
        reader.end()
        expect_raises(lambda: Reader(b"\x0a\x08\x00\x01k").skip_nbt(),
                      "a truncated compound was skipped")
        expect_raises(lambda: Reader(b"\x63").skip_nbt(),
                      "an unknown tag was skipped")

    @check("codec/block-pos-roundtrip")
    def _block_pos():
        for position in ((0, 0, 0), (8, 64, -3), (-1200, 320, 900), (-30000000, 0, 5)):
            expect(decode_block_pos(encode_block_pos(*position)) == position,
                   f"{position} did not round-trip")
        expect_raises(lambda: decode_block_pos(b"\x00"),
                      "a short block position decoded")

    # -- clientbound bodies ------------------------------------------------

    @check("decode/join-game")
    def _join_game():
        decoded = decode_join_game(synthetic_join_game_body())
        expect(decoded["dimension_name"] == "minecraft:overworld",
               f"the dimension decoded as {decoded['dimension_name']}")
        expect(decoded["view_distance"] == 2, "the view distance did not decode")
        expect(decoded["dimensions"] == ["minecraft:overworld",
                                         "minecraft:the_nether"],
               "the dimension list did not decode")
        expect_raises(lambda: decode_join_game(synthetic_join_game_body()[:-1]),
                      "a truncated login packet was accepted")

    @check("decode/chunk-envelope")
    def _chunk_envelope():
        for coords in ((0, 0), (-3, 7)):
            decoded = decode_chunk_envelope(synthetic_chunk_body(*coords))
            expect((decoded["x"], decoded["z"]) == coords,
                   f"the coordinates decoded as {(decoded['x'], decoded['z'])}")
            expect(decoded["light_masks"][0] == 0b111, "the sky light mask was lost")
        expect_raises(lambda: decode_chunk_envelope(synthetic_chunk_body()[:-16]),
                      "a truncated chunk body was accepted")

    @check("decode/position-body")
    def _position():
        decoded = decode_position(synthetic_position_body())
        expect(decoded["teleport_id"] == 7, "the teleport id was lost")
        expect(decoded["x"] == 8.5 and decoded["z"] == -3.5,
               "the coordinates were lost")
        expect_raises(lambda: decode_position(synthetic_position_body()[:-3]),
                      "a truncated position body was accepted")

    @check("decode/set-time-body")
    def _set_time():
        body = struct.pack(">qq", 1234, 6000)
        expect(decode_set_time(body) == {"age": 1234, "day_time": 6000},
               "set_time did not decode")
        expect_raises(lambda: decode_set_time(body + b"\x00"),
                      "trailing bytes in set_time were accepted")

    @check("decode/game-event-body")
    def _game_event():
        body = bytes([GAME_EVENT_CHANGE_GAME_MODE]) + struct.pack(">f", 1.0)
        expect(decode_game_event(body)["value"] == 1.0, "the game event value was lost")
        expect_raises(lambda: decode_game_event(bytes([3])), "a short event decoded")

    @check("decode/player-abilities-body")
    def _abilities():
        flags = ABILITY_INVULNERABLE | ABILITY_MAY_FLY | ABILITY_INSTABUILD
        decoded = decode_player_abilities(flags.to_bytes(1, "big")
                                          + struct.pack(">ff", 0.05, 0.1))
        expect(decoded["invulnerable"] and decoded["may_fly"]
               and decoded["instabuild"], "the creative abilities were lost")
        expect(not decoded["flying"], "a flying bit appeared from nowhere")
        expect_raises(lambda: decode_player_abilities(bytes([0x08])),
                      "a short abilities body decoded")

    @check("decode/set-health-body")
    def _set_health():
        body = struct.pack(">f", 20.0) + varint(20) + struct.pack(">f", 5.0)
        decoded = decode_set_health(body)
        expect(decoded["health"] == 20.0 and decoded["food"] == 20,
               "the health packet lost its fields")

    @check("decode/block-update-body")
    def _block_update():
        body = encode_block_pos(8, 64, -3) + varint(42)
        decoded = decode_block_update(body)
        expect(decoded["position"] == (8, 64, -3), "the block position was lost")
        expect(decoded["state"] == 42, "the block state was lost")
        expect_raises(lambda: decode_block_update(body + b"\x00"),
                      "trailing bytes in block_update were accepted")

    @check("decode/container-set-slot")
    def _set_slot():
        body = (bytes([0]) + varint(3) + struct.pack(">h", 36)
                + varint(4) + varint(1) + varint(0) + varint(0))
        decoded = decode_container_set_slot(body)
        expect(decoded["slot"] == 36 and decoded["state_id"] == 3,
               "the slot or state id was lost")
        expect(decoded["stack"]["item"] == 1 and decoded["stack"]["count"] == 4,
               "the stack was lost")
        empty = bytes([0]) + varint(0) + struct.pack(">h", -1) + varint(0)
        expect(decode_container_set_slot(empty)["stack"]["count"] == 0,
               "an empty stack decoded as occupied")
        with_components = (bytes([0]) + varint(0) + struct.pack(">h", 5)
                           + varint(1) + varint(1) + varint(1) + varint(0) + b"\xaa")
        expect(decode_container_set_slot(with_components)["stack"]["components"],
               "a component-bearing stack was not flagged")
        expect_raises(lambda: decode_container_set_slot(body + b"\x00"),
                      "trailing bytes in container_set_slot were accepted")

    @check("decode/container-set-content")
    def _set_content():
        body = (bytes([0]) + varint(9) + varint(2)
                + varint(1) + varint(1) + varint(0) + varint(0)
                + varint(0)
                + varint(0))
        decoded = decode_container_set_content(body)
        expect(len(decoded["slots"]) == 2, "the slot count was lost")
        expect(decoded["slots"][0]["count"] == 1, "the slot contents were lost")
        expect(decoded["carried"]["count"] == 0, "the carried stack was lost")
        expect_raises(lambda: decode_container_set_content(bytes([0, 0])),
                      "a truncated container body was accepted")

    @check("decode/award-stats")
    def _award_stats():
        body = (varint(2) + varint(STAT_CRAFTED) + varint(5) + varint(4)
                + varint(STAT_CUSTOM) + varint(1) + varint(20))
        entries = decode_award_stats(body)
        expect((STAT_CRAFTED, 5, 4) in entries, "the crafted counter was lost")
        expect((STAT_CUSTOM, 1, 20) in entries, "the custom counter was lost")
        expect_raises(lambda: decode_award_stats(body + b"\x00"),
                      "trailing bytes in award_stats were accepted")

    @check("decode/recipe-book")
    def _recipe_book():
        init = (varint(RECIPE_BOOK_INIT) + bytes([1, 0, 0, 1, 1, 0, 0, 1])
                + varint(2) + encode_string("minecraft:oak_planks")
                + encode_string("minecraft:stick")
                + varint(1) + encode_string("minecraft:stick"))
        decoded = decode_recipe_book(init)
        expect(decoded["action"] == RECIPE_BOOK_INIT, "the action was lost")
        expect(decoded["settings"][0] == (True, False),
               "the page toggles were lost")
        expect(decoded["recipes"] == ["minecraft:oak_planks", "minecraft:stick"],
               "the recipe ids were lost")
        expect(decoded["to_highlight"] == ["minecraft:stick"],
               "the highlighted ids were lost")
        add = (varint(RECIPE_BOOK_ADD) + bytes([0] * 8) + varint(1)
               + encode_string("minecraft:crafting_table"))
        expect(decode_recipe_book(add)["to_highlight"] == [],
               "a non-INIT packet read a highlight list")
        expect_raises(lambda: decode_recipe_book(varint(9) + bytes([0] * 8)),
                      "an out-of-range action was accepted")
        expect_raises(lambda: decode_recipe_book(add[:-1]),
                      "a truncated recipe book packet was accepted")

    @check("decode/update-advancements")
    def _advancements():
        decoded = decode_update_advancements(synthetic_advancement_body())
        expect(len(decoded["added"]) == 1, "the added advancement was lost")
        expect(decoded["added"][0]["id"] == "minecraft:story/root",
               "the advancement id was lost")
        expect(decoded["added"][0]["requirements"] == [["crafting_table"]],
               "the requirement groups were lost")
        expect(decoded["progress"]["minecraft:story/root"]["crafting_table"],
               "the achieved criterion was lost")
        expect_raises(
            lambda: decode_update_advancements(synthetic_advancement_body()[:-2]),
            "a truncated advancement body was accepted",
        )

    @check("decode/update-recipes-head")
    def _update_recipes():
        body = varint(2) + encode_string("minecraft:oak_planks") + varint(0)
        expect(decode_update_recipes_head(body) == 2, "the recipe count was lost")
        expect_raises(lambda: decode_update_recipes_head(varint(0)),
                      "an empty recipe list decoded")
        expect(body_carries_strings(body, ["minecraft:oak_planks"]) == [],
               "a present recipe id was reported missing")
        expect(body_carries_strings(body, ["minecraft:stick"]) == ["minecraft:stick"],
               "a missing recipe id was reported present")

    # -- serverbound bodies ------------------------------------------------

    @check("encode/chat-command")
    def _chat_command():
        body = chat_command_body("gamemode creative")
        reader = Reader(body)
        expect(reader.string() == "gamemode creative", "the command text is wrong")
        expect(reader.remaining() == 8 + 8 + 1 + 1 + 3,
               f"the signed envelope is {reader.remaining()} bytes, not 21")

    @check("encode/container-click")
    def _container_click():
        body = container_click_body(0, 12, 36, BUTTON_RIGHT, CLICK_MODE_PICKUP)
        reader = Reader(body)
        expect(reader.u8() == 0, "the window id is wrong")
        expect(reader.varint() == 12, "the state id is wrong")
        expect(reader.i16() == 36, "the slot is wrong")
        expect(reader.i8() == BUTTON_RIGHT, "the button is wrong")
        expect(reader.varint() == CLICK_MODE_PICKUP, "the mode is wrong")
        expect(reader.varint() == 0, "the changed-slot list is not empty")
        expect(read_stack(reader)["count"] == 0, "the carried stack is not empty")
        reader.end()

    @check("encode/creative-slot")
    def _creative_slot():
        body = creative_slot_body(36, {"item": 5, "count": 64})
        reader = Reader(body)
        expect(reader.i16() == 36, "the slot is wrong")
        stack = read_stack(reader)
        expect(stack["item"] == 5 and stack["count"] == 64, "the stack is wrong")
        reader.end()
        expect(creative_slot_body(36, EMPTY_STACK)[2:] == b"\x00",
               "an empty creative slot is not a single zero byte")

    @check("encode/player-action")
    def _player_action():
        body = player_action_body(ACTION_START_DESTROY_BLOCK, (8, 64, -3), 0, 5)
        reader = Reader(body)
        expect(reader.varint() == ACTION_START_DESTROY_BLOCK, "the status is wrong")
        expect(decode_block_pos(reader.take(8)) == (8, 64, -3),
               "the position is wrong")
        expect(reader.i8() == 0, "the face is wrong")
        expect(reader.varint() == 5, "the sequence is wrong")
        reader.end()

    # -- client state ------------------------------------------------------

    @check("client/dispatch-accumulates-state")
    def _dispatch():
        table = protocol()
        session = PlaySession(1)
        session.dispatch(table.s2c("set_time"), struct.pack(">qq", 10, 20))
        session.dispatch(table.s2c("set_time"), struct.pack(">qq", 11, 21))
        session.dispatch(
            table.s2c("game_event"),
            bytes([GAME_EVENT_CHANGE_GAME_MODE]) + struct.pack(">f", 1.0),
        )
        session.dispatch(table.s2c("block_update"),
                         encode_block_pos(1, 2, 3) + varint(0))
        expect(session.set_times[-1]["age"] == 11, "set_time was not recorded")
        expect(session.last_game_mode() == GAMEMODE_CREATIVE,
               "the game mode was not recorded")
        expect(session.block_updates[-1]["position"] == (1, 2, 3),
               "the block update was not recorded")
        session.dispatch(
            table.s2c("container_set_slot"),
            bytes([0]) + varint(1) + struct.pack(">h", 9) + varint(2) + varint(1)
            + varint(0) + varint(0),
        )
        expect(session.slots[9]["count"] == 2, "the slot was not recorded")
        session.dispatch(
            table.s2c("container_set_slot"),
            bytes([0]) + varint(1) + struct.pack(">h", 9) + varint(0),
        )
        expect(9 not in session.slots, "an emptied slot stayed occupied")
        session.dispatch(
            table.s2c("container_set_slot"),
            bytes([0xFF]) + varint(2) + struct.pack(">h", -1) + varint(3) + varint(7)
            + varint(0) + varint(0),
        )
        expect(session.cursor["count"] == 3 and session.cursor["item"] == 7,
               f"the carried stack was not recorded separately: {session.cursor}")
        expect(-1 not in session.slots, "the carried stack landed in the slot map")
        session.dispatch(
            table.s2c("award_stats"),
            varint(1) + varint(STAT_CRAFTED) + varint(5) + varint(4),
        )
        expect(session.stats_entries()[(STAT_CRAFTED, 5)] == 4,
               "the statistic was not recorded")
        session.dispatch(
            table.s2c("recipe"),
            varint(RECIPE_BOOK_ADD) + bytes([0] * 8) + varint(1)
            + encode_string("minecraft:crafting_table"),
        )
        expect(session.recipe_book_ids(RECIPE_BOOK_ADD) == {"minecraft:crafting_table"},
               "the recipe book ids were not recorded")
        session.close()

    @check("client/disconnect-is-an-error")
    def _disconnect():
        body = bytes([8]) + struct.pack(">H", 3) + b"bye"
        expect(decode_reason(body) == "bye", "the disconnect reason did not decode")
        session = PlaySession(1)
        expect_raises(
            lambda: session.dispatch(protocol().s2c("disconnect"), body),
            "a disconnect did not raise",
            SessionError,
        )
        expect(session.disconnects == ["bye"], "the disconnect was not recorded")

    @check("client/unknown-packets-are-counted")
    def _unknown():
        session = PlaySession(1)
        for _ in range(3):
            session.dispatch(0x7BC, b"")
        expect(session.unknown == {0x7BC: 3}, f"unknown counter: {session.unknown}")

    @check("client/latency-probe")
    def _ping():
        table = protocol()
        expect(table.c2s("ping_request") != table.s2c("pong_response"),
               "the ping and pong ids must be distinct")
        session = PlaySession(1)
        session.dispatch(table.s2c("pong_response"), struct.pack(">q", PING_PAYLOAD))
        expect(session.pongs == [PING_PAYLOAD], f"pong payloads: {session.pongs}")
        expect_raises(
            lambda: session.dispatch(table.s2c("pong_response"), b"\x00"),
            "a truncated pong body was accepted",
        )

    @check("client/buffered-reader-reassembles-frames")
    def _buffered_reader():
        client_end, server_end = socket.socketpair()
        session = PlaySession(1)
        session.sock = client_end
        try:
            payload = frame(0x64, struct.pack(">qq", 5, 6))
            server_end.sendall(payload[:3])
            expect_raises(
                lambda: session.recv(time.monotonic() + 0.05),
                "a partial frame was returned",
                TimeoutError,
            )
            server_end.sendall(payload[3:])
            packet_id, body = session.recv(time.monotonic() + 2.0)
            expect(packet_id == 0x64, f"the reassembled id is {packet_id:#x}")
            expect(decode_set_time(body)["age"] == 5,
                   "the reassembled body lost its contents")
            coalesced = (frame(0x64, struct.pack(">qq", 7, 8))
                         + frame(0x64, struct.pack(">qq", 9, 10)))
            server_end.sendall(coalesced)
            ages = [decode_set_time(session.recv(time.monotonic() + 2.0)[1])["age"]
                    for _ in range(2)]
            expect(ages == [7, 9], f"two coalesced frames decoded as {ages}")
        finally:
            session.close()
            server_end.close()

    # -- datapack facts ----------------------------------------------------

    @check("datapack/recipe-and-advancement-facts")
    def _datapack_facts():
        with tempfile.TemporaryDirectory(prefix="megu-facts-") as tmp:
            pack = write_datapack_fixture(tmp)
            expect(recipe_ids_for_result(pack, "minecraft:oak_planks")
                   == {"minecraft:oak_planks"}, "the recipe id was not derived")
            expect(recipe_ids_for_result(pack, "oak_planks")
                   == {"minecraft:oak_planks"},
                   "a bare item name did not normalize")
            expect(recipe_ids_for_result(pack, "minecraft:stick") == set(),
                   "a recipe that does not exist was reported")
            expect(advancement_ids(pack) == {"minecraft:story/root"},
                   "the advancement id was not derived")
            criteria, triggers = advancement_triggers(pack, "minecraft:story/root")
            expect(criteria == ["crafting_table"], f"criteria parsed as {criteria}")
            expect(triggers == ["inventory_changed"],
                   f"triggers parsed as {triggers}")
            expect(advancement_triggers(pack, "minecraft:story/nope") == ([], []),
                   "a missing advancement produced criteria")

    @check("datapack/root-resolution")
    def _datapack_root():
        with tempfile.TemporaryDirectory(prefix="megu-pack-") as tmp:
            root = Path(tmp)
            (root / "vanilla" / "data").mkdir(parents=True)
            expect(datapack_root(root) == root / "vanilla",
                   "a nested pack was missed")
            expect(datapack_root(root / "missing") is None,
                   "a missing root resolved")
            expect(datapack_root(None) is None, "None resolved to a pack")

    # -- sandbox / environment ---------------------------------------------

    @check("sandbox/world-is-the-working-directory")
    def _sandbox():
        with tempfile.TemporaryDirectory(prefix="megu-sandbox-") as tmp:
            pack = write_datapack_fixture(Path(tmp) / "source" / "vanilla")
            paths = make_sandbox(Path(tmp) / "tree", pack.parent)
            expect(paths["world"].is_dir(), "the world directory was not created")
            expect(paths["pack"] == pack, f"the pack resolved to {paths['pack']}")
            expect(paths["datapacks"].exists(), "the datapack link was not created")
            expect((paths["datapacks"] / "vanilla" / "data" / "minecraft").is_dir(),
                   "the linked datapack does not expose data/")

    @check("sandbox/child-environment-is-hermetic")
    def _child_env():
        env = server_environment(25565, "/tmp/world")
        expect(env["MEGU_BIND_ADDR"] == "127.0.0.1",
               "the bind address is not loopback")
        expect(env["MEGU_PORT"] == "25565", "the port was not carried")
        expect(env["MEGU_ONLINE_MODE"] == "0", "online mode is not off")
        expect(env["MEGU_SINGLEPLAYER_INTEGRATED"] == "1",
               "the pause channel would not be armed")
        expect(env["MEGU_ALLOW_PLAYER_ADMIN_COMMANDS"] == "1",
               "the sandbox has no operator path")
        expect("MEGU_SAFE_SPAWN" not in env,
               "an ambient MEGU_* override leaked into the sandbox")
        with_assets = server_environment(1, "/tmp/world", "/tmp/assets")
        expect(with_assets["MEGU_ASSETS_DIR"] == "/tmp/assets",
               "the assets override was not carried")

    @check("entry/fails-on-missing-inputs")
    def _input_problems():
        problems = live_input_problems(None, None)
        expect(len(problems) == 2, f"two unset inputs reported as {problems}")
        expect(any("--bin" in problem for problem in problems),
               "the missing binary was not named")
        expect(any("datapack" in problem for problem in problems),
               "the missing datapack was not named")

    # -- report / CLI ------------------------------------------------------

    @check("report/rows-and-json")
    def _report():
        local = Report()
        local.pass_("a")
        local.skip("b", "reason")
        local.fail("c", "detail")
        expect(local.passed() == 1 and local.skipped() == 1
               and local.failures() == 1, "the counters are wrong")
        body = local.to_json("label")
        expect(body["failed"] == 1 and len(body["checks"]) == 3,
               "the JSON export lost rows")
        with tempfile.TemporaryDirectory(prefix="megu-json-") as tmp:
            target = write_json_report(Path(tmp) / "nested" / "report.json", local, "l")
            expect(json.loads(target.read_text(encoding="utf-8"))["label"] == "l",
                   "the written report is not readable JSON")

    @check("entry/skips-live-mode-without-a-binary")
    def _skip_live():
        result = subprocess.run(
            [sys.executable, str(Path(__file__).resolve())],
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=300,
            check=False,
        )
        expect(result.returncode == 0,
               f"a bare run exited {result.returncode}: {result.stdout[:400]}")
        expect("SKIP: --bin" in result.stdout,
               f"no observable SKIP reason: {result.stdout[:400]!r}")

    @check("entry/fails-on-an-invalid-binary")
    def _invalid_binary():
        result = subprocess.run(
            [sys.executable, str(Path(__file__).resolve()), "--bin", os.devnull],
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=300,
            check=False,
        )
        expect(result.returncode == 1,
               f"an empty binary exited {result.returncode}, not 1")
        expect("FAIL:" in result.stdout and "SKIP" not in result.stdout,
               f"an invalid binary was skipped: {result.stdout[:400]!r}")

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
                        help="run the hermetic codec/decoder/datapack suite")
    parser.add_argument("--bin", dest="binary", default=os.environ.get("MEGU_E2E_BIN"),
                        help="the megu server binary to drive (live mode)")
    parser.add_argument("--json-out", type=Path, default=None,
                        help="write the PASS/FAIL rows to this JSON file")
    parser.add_argument("--sandbox", type=Path, default=None,
                        help="use this directory as the sandbox root")
    parser.add_argument("--datapacks", type=Path, default=None,
                        help="the datapacks/ root the server loads "
                             "(default: this checkout's)")
    parser.add_argument("--assets-dir", type=Path, default=None,
                        help="assets/ to pass as MEGU_ASSETS_DIR/MEGU_VERSION_DIR")
    parser.add_argument("--keep", action="store_true",
                        help="keep the sandbox directory for inspection")
    args = parser.parse_args(argv)
    if args.self_test:
        return self_test()
    if not args.binary:
        print("SKIP: --bin (or MEGU_E2E_BIN) was not given; live mode needs a "
              "compiled megu server binary. --self-test needs none.")
        return 0
    datapacks = args.datapacks
    if datapacks is None:
        candidate = repo_path("datapacks")
        datapacks = candidate if candidate.is_dir() else None
    return run_live(
        args.binary,
        json_out=args.json_out,
        sandbox=args.sandbox,
        keep=args.keep,
        datapacks=datapacks,
        assets_dir=args.assets_dir,
    )


if __name__ == "__main__":
    sys.exit(main())
