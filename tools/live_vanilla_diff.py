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
       registry id + every entry id + per-entry payload digest), update_tags
       (0x0d: every tag's entry id set), feature_flags (0x0c),
       finish_configuration (0x03) acknowledge
    -> play join burst, in wire order up to the first level chunk: login
       (0x2b), change_difficulty (0x0b), player_abilities (0x38),
       set_carried_item (0x53), update_recipes (0x77), entity_event (0x1f),
       commands (0x11: node count, root children names, structure digest),
       recipe book (0x41), player_position (0x40), server_data (0x4b),
       player_info (0x3e), initialize_border (0x25), set_time (0x64),
       set_default_spawn_position (0x56), game_event (0x22),
       ticking_state/step (0x71/0x72), set_chunk_cache_center (0x54),
       container_set_content (0x13), set_entity_data (0x58),
       update_advancements (0x74), set_health (0x5d), set_experience (0x5c)
    -> chunks: every level_chunk_with_light (0x27) inside a fixed radius
       around the world spawn, decoded into per-section block-state digests,
       biome palette digests, heightmap digests, light array digests and
       block-entity (type, position) sets
    -> entities: add_entity (0x01) type/position/velocity sets and
       set_entity_data (0x58) metadata index sets per entity type, over a
       bounded listen window
    -> the command roundtrips /seed, /gamerule and /scoreboard (0x5e
       set_objective + 0x61 set_score feedback).

Every invariant that either server should produce is compared field by field.
An invariant that NEITHER server produced is still a diff for the mandatory
join packets: a missing observation is a failure, never a skip. Packets
vanilla only sends when something changes (set_simulation_distance,
set_chunk_cache_radius, tab_list, player_info) are compared by presence, so
"absent on both" passes and "present on one" is a diff.

Vanilla randomizes exactly two things in the compared window, and this tool
records their values instead of requiring equality (the rest of the burst is
set-compared or required):

  * the player's spawn scatter (`adjustSpawnLocation`), which moves the first
    player_position and the set_chunk_cache_center it causes;
  * the order of entries inside update_recipes (a map iteration order) and
    update_advancements, which is why the recipe list is compared by count and
    body length and the advancement list by entry-id keyed sets;
  * `add_entity` membership: vanilla spawns mobs from per-tick randomness, so
    the entity set is not stable across two boots either (measured: 147 vs 160
    entities in the same join window).

Measured caveat for the chunk category: two boots of the pinned server.jar
with the SAME seed and the SAME server.properties are not bit-identical in the
feature-placed cells. Three measured boots produced 1913 differing block cells
in one spawn-area chunk (deepslate/tuff/sculk patches and dark oak leaves, i.e.
feature placement plus leaf updates), and 18 of 25 spawn-radius chunks differed
in at least one section. Terrain, biomes and the world spawn did not move. A
chunk digest row is therefore a real difference but a lower bound on one: a
lane fixing chunk parity should compare against a *saved* reference world, and
should read the row as "Megu's sections differ" rather than as an exact cell
count. This tool reports it as measured instead of hiding it.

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
import re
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

# Play phase S2C, protocol 767 (mirrored from proto/src/data_v767.rs, which is
# the canonical in-repo id table; `packet_name_table` reads that file so the
# report and the burst-order rows use the same names).
PLAY_S2C_ADD_ENTITY = 0x01
PLAY_S2C_CHANGE_DIFFICULTY = 0x0B
PLAY_S2C_CHUNK_BATCH_FINISHED = 0x0C
PLAY_S2C_CHUNK_BATCH_START = 0x0D
PLAY_S2C_COMMANDS = 0x11
PLAY_S2C_CONTAINER_SET_CONTENT = 0x13
PLAY_S2C_DISCONNECT = 0x1D
PLAY_S2C_ENTITY_EVENT = 0x1F
PLAY_S2C_GAME_EVENT = 0x22
PLAY_S2C_INITIALIZE_BORDER = 0x25
PLAY_S2C_KEEP_ALIVE = 0x26
PLAY_S2C_LEVEL_CHUNK_WITH_LIGHT = 0x27
PLAY_S2C_LOGIN = 0x2B
PLAY_S2C_PING = 0x35
PLAY_S2C_PLAYER_ABILITIES = 0x38
PLAY_S2C_PLAYER_INFO_UPDATE = 0x3E
PLAY_S2C_PLAYER_POSITION = 0x40
PLAY_S2C_RECIPE_BOOK = 0x41
PLAY_S2C_RESET_SCORE = 0x44
PLAY_S2C_SERVER_DATA = 0x4B
PLAY_S2C_SET_CARRIED_ITEM = 0x53
PLAY_S2C_SET_CHUNK_CACHE_CENTER = 0x54
PLAY_S2C_SET_CHUNK_CACHE_RADIUS = 0x55
PLAY_S2C_SET_DEFAULT_SPAWN_POSITION = 0x56
PLAY_S2C_SET_ENTITY_DATA = 0x58
PLAY_S2C_SET_EXPERIENCE = 0x5C
PLAY_S2C_SET_HEALTH = 0x5D
PLAY_S2C_SET_OBJECTIVE = 0x5E
PLAY_S2C_SET_SCORE = 0x61
PLAY_S2C_SET_SIMULATION_DISTANCE = 0x62
PLAY_S2C_SET_TIME = 0x64
PLAY_S2C_SYSTEM_CHAT = 0x6C
PLAY_S2C_TAB_LIST = 0x6D
PLAY_S2C_TICKING_STATE = 0x71
PLAY_S2C_TICKING_STEP = 0x72
PLAY_S2C_UPDATE_ADVANCEMENTS = 0x74
PLAY_S2C_UPDATE_RECIPES = 0x77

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
DEFAULT_CHUNK_RADIUS = 2
DEFAULT_ENTITY_LISTEN = 3.0

# Join-burst packets vanilla 1.21.1 always sends before the first level chunk.
# A packet in this set that neither server produced is a diff (fail closed);
# the same packet absent on one side only is always a diff. Provenance: the
# ordered burst this tool measured on the pinned server.jar (documented in the
# module docstring).
MANDATORY_BURST = (
    "change_difficulty",
    "player_abilities",
    "set_carried_item",
    "commands",
    "recipe",
    "player_position",
    "server_data",
    "initialize_border",
    "ticking_state",
    "ticking_step",
    "set_chunk_cache_center",
    "container_set_content",
    "update_advancements",
    "set_health",
    "set_experience",
)
# Packets vanilla only sends when the underlying state changes; presence is the
# invariant, so "absent on both servers" passes.
OPTIONAL_BURST = (
    "update_recipes",
    "entity_event",
    "player_info_update",
    "set_chunk_cache_radius",
    "set_simulation_distance",
    "tab_list",
    "set_entity_data",
)
# Fields inside the burst whose exact value vanilla randomizes per session.
RANDOMIZED_BURST_FIELDS = (
    "player_position",
    "set_chunk_cache_center",
)
CHUNK_SECTIONS = 24
CHUNK_DATA_SECTIONS = 24
CHUNK_BIOME_ENTRIES = 64
CHUNK_STATE_ENTRIES = 4096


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


def read_typed_nbt(reader, depth=0):
    """Network NBT keeping every node's tag type: `(tag, value)` all the way down.

    `read_nbt` returns bare Python values, which is enough for a heightmap but
    not for a registry payload: a synced registry entry's NBT tag *is* the
    vanilla codec's type, so `TAG_Float 0.5` against `TAG_Double 0.5` (or
    `TAG_Int 18000` against `TAG_Long 18000`) is a wire difference even when the
    numbers are equal. Compound values stay `{key: (tag, value)}`, lists become
    `(element tag, [(tag, value), ...])`, arrays keep their scalar tag.
    """
    if depth > MAX_NBT_DEPTH:
        raise WireError("nbt nesting too deep")
    tag = reader.number("B")
    return tag, _typed_nbt_payload(reader, tag, depth)


def _typed_nbt_payload(reader, tag, depth):
    if tag == 0:
        return None
    if tag in (1, 2, 3, 4, 5, 6):
        return _nbt_payload(reader, tag, depth)
    if tag == 7:
        return reader.take(_nbt_length(reader))
    if tag == 8:
        return reader.take(reader.number(">H")).decode("utf-8", "replace")
    if tag == 9:
        element = reader.number("B")
        return (element, [(element, _typed_nbt_payload(reader, element, depth + 1))
                          for _ in range(_nbt_length(reader))])
    if tag == 10:
        out = {}
        while True:
            child = reader.number("B")
            if child == 0:
                return out
            name = reader.take(reader.number(">H")).decode("utf-8", "replace")
            out[name] = (child, _typed_nbt_payload(reader, child, depth + 1))
        # unreachable; the tag-0 child ends the compound
    if tag in (11, 12):
        return _nbt_payload(reader, tag, depth)
    raise WireError("unknown nbt tag " + str(tag))


def typed_nbt_digest(tag_and_value):
    """sha1 of one typed NBT node: order-independent, type-exact."""
    return hashlib.sha1(_canonical_typed_nbt(*tag_and_value)).hexdigest()


def _canonical_typed_nbt(tag, value):
    if tag == 0 or value is None:
        return b"0;"
    if tag == 10:
        return (b"c" + str(len(value)).encode() + b"{"
                + b"".join(key.encode("utf-8", "replace") + b"="
                           + _canonical_typed_nbt(*value[key])
                           for key in sorted(value))
                + b"}")
    if tag == 9:
        element, items = value
        return (b"l" + str(element).encode() + b"[" + b"".join(
            _canonical_typed_nbt(*item) for item in items) + b"]")
    if tag == 5:
        return b"F" + struct.pack(">f", value)
    if tag == 6:
        return b"D" + struct.pack(">d", value)
    if tag == 1:
        return b"B" + struct.pack(">b", value)
    if tag == 2:
        return b"S" + struct.pack(">h", value)
    if tag == 3:
        return b"I" + struct.pack(">i", value)
    if tag == 4:
        return b"L" + struct.pack(">q", value)
    if tag == 7:
        return b"b" + str(len(value)).encode() + b":" + value + b";"
    if tag == 8:
        raw = value.encode("utf-8", "replace")
        return b"s" + str(len(raw)).encode() + b":" + raw + b";"
    if tag == 11:
        return (b"i[" + b"".join(struct.pack(">i", n) for n in value) + b"]")
    if tag == 12:
        return (b"q[" + b"".join(struct.pack(">q", n) for n in value) + b"]")
    raise WireError("unknown nbt tag " + str(tag))


def nbt_digest(tag, value):
    """sha1 of one anonymous NBT value in a canonical, order-independent form.

    Registry entry payloads and chunk heightmaps are the only NBT this tool
    compares, and both are compounds of scalars, arrays and lists, so the form
    is: a type letter, then the payload, with compound keys sorted and floats
    written as their IEEE-754 bytes (never their decimal repr).
    """
    return hashlib.sha1(_canonical_nbt(tag, value)).hexdigest()


def _canonical_nbt(tag, value):
    if tag == 0 or value is None:
        return b"0;"
    if isinstance(value, bytes):
        return b"b" + str(len(value)).encode() + b":" + value + b";"
    if isinstance(value, str):
        raw = value.encode("utf-8", "replace")
        return b"s" + str(len(raw)).encode() + b":" + raw + b";"
    if isinstance(value, list):
        return (b"l" + str(len(value)).encode() + b"["
                + b"".join(_canonical_nbt(None, item) for item in value)
                + b"]")
    if isinstance(value, dict):
        return (b"c" + str(len(value)).encode() + b"{"
                + b"".join(key.encode("utf-8", "replace") + b"="
                           + _canonical_nbt(None, value[key])
                           for key in sorted(value))
                + b"}")
    if isinstance(value, float):
        return b"f" + struct.pack(">d", value)
    if isinstance(value, bool):
        return b"z" + (b"1" if value else b"0")
    if isinstance(value, int):
        return b"i" + str(value).encode() + b";"
    return b"?" + repr(value).encode() + b";"


def read_paletted_container(reader, entry_count, indirect_max=8):
    """One 1.21.1 `PalettedContainer` from the wire, as a content digest.

    Wire form: `bits` byte, the palette (`VarInt` single value when bits is 0,
    otherwise `VarInt count` + `VarInt` entries while bits <= `indirect_max`,
    otherwise the entries are global ids and no palette is sent), then the
    packed long array as `VarInt count` + longs. A single-valued container
    still writes its (empty) long array, so the trailing `VarInt 0` is part of
    the format.

    The digest is taken over the *expanded* values, not the raw bytes: vanilla
    picks the storage width from the palette size, and two encodings of the
    same section must compare equal. `digest` is therefore a content digest.
    """
    if entry_count <= 0 or entry_count > 1 << 16:
        raise WireError("paletted container entry count out of range")
    bits = reader.number("B")
    if bits == 0:
        single = reader.varint()
        if reader.varint() != 0:
            raise WireError("single-valued container carries a long array")
        value = _varint_bytes(single, 4) * entry_count
        return {"bits": 0, "palette": 1, "longs": 0, "direct": False,
                "digest": hashlib.sha1(value).hexdigest()}
    if bits > 16:
        raise WireError("paletted container width " + str(bits) + " out of range")
    palette = None
    if bits <= indirect_max:
        count = reader.count(1 << 16)
        if count < 1 or count > 1 << bits:
            raise WireError("palette size " + str(count) + " exceeds "
                            + str(bits) + " bits")
        palette = [reader.varint() for _ in range(count)]
    per_word = 64 // bits
    expected = (entry_count + per_word - 1) // per_word
    long_count = reader.count(1 << 20)
    if long_count != expected:
        raise WireError("paletted container holds " + str(long_count)
                        + " longs, expected " + str(expected))
    longs = struct.unpack(f">{long_count}Q", reader.take(8 * long_count))
    mask = (1 << bits) - 1
    resolved = ([_varint_bytes(value, 4) for value in palette]
                if palette is not None else {})
    direct_cache = {}
    digest = hashlib.sha1()
    remaining = entry_count
    for word in longs:
        take = min(per_word, remaining)
        parts = []
        for step in range(take):
            value = (word >> (bits * step)) & mask
            if palette is not None:
                parts.append(resolved[value])
            else:
                encoded = direct_cache.get(value)
                if encoded is None:
                    encoded = direct_cache[value] = _varint_bytes(value, 4)
                parts.append(encoded)
        digest.update(b"".join(parts))
        remaining -= take
        if not remaining:
            break
    return {"bits": bits, "palette": len(palette) if palette is not None else None,
            "longs": long_count, "direct": bits > indirect_max,
            "digest": digest.hexdigest()}


def _varint_bytes(value, width):
    return (value & 0xFFFFFFFF).to_bytes(width, "big")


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


def typed_nbt_field_digests(tag_and_value):
    """One type-exact digest per top-level compound key, so a diff names a field.

    A single digest per entry answers "does this registry match"; the per-key
    digests answer "which fact moved", which is what a parity fix needs. The
    digest keeps the NBT tag, because a registry entry's tag is the vanilla
    codec's type: `ambient_light` is a float and `fixed_time` a long, and a
    double/int carrying the same number is still a wire difference.
    """
    tag, value = tag_and_value
    if tag != 10 or not isinstance(value, dict):
        return {"": typed_nbt_digest((tag, value))}
    return {key: typed_nbt_digest(value[key]) for key in value}


def parse_registry_data(body):
    """0x07 registry_data: registry id, entry count, then (entry id, has data, NBT).

    Every entry payload is reduced to a sha1 of its canonical NBT form, so a
    registry whose contents Megu claims to match is compared entry by entry
    instead of only by id list.
    """
    reader = Reader(body)
    registry = reader.string(256)
    entry_count = reader.count()
    entries = []
    digests = []
    with_data = 0
    for _ in range(entry_count):
        entries.append(reader.string(256))
        if reader.boolean():
            with_data += 1
            digests.append(typed_nbt_field_digests(read_typed_nbt(reader)))
        else:
            digests.append(None)
    return {
        "registry": registry,
        "entry_count": entry_count,
        "entries": entries,
        "entry_digests": digests,
        "payload_sha": _payload_sha(entries, digests),
        "entries_with_data": with_data,
        "trailing_bytes": reader.remaining(),
    }


def _payload_sha(entries, digests):
    """One digest over (entry id, payload digest) pairs, sorted by id.

    Sorted so the digest does not depend on the registry's iteration order,
    which vanilla randomizes for the registries it builds from a map.
    """
    lines = []
    for name, digest in sorted(zip(entries, digests)):
        if digest is None:
            lines.append(name + "=-")
            continue
        for key in sorted(digest):
            lines.append(name + "/" + key + "=" + digest[key])
    return hashlib.sha1("\n".join(lines).encode()).hexdigest()


def parse_update_tags(body, registry_entries=None, fallback_names=None):
    """0x0d update_tags: per registry, every tag name and its entry id set.

    Entry ids are resolved through `registry_entries` (the id lists the same
    connection sent in 0x07), so the comparison is over names, not over the
    index positions one server happened to assign. A registry vanilla does not
    sync (block, item, entity_type) falls back to the pinned in-repo registry
    tables; anything else keeps its index, marked `#n`.
    """
    reader = Reader(body)
    registries = {}
    contents = {}
    order = []
    total = 0
    unresolved = 0
    for _ in range(reader.count(1024)):
        registry = reader.string(256)
        names = (registry_entries or {}).get(registry)
        if names is None:
            names = (fallback_names or {}).get(registry)
        tag_count = reader.count(1 << 16)
        registry_contents = {}
        for _ in range(tag_count):
            tag = reader.string(256)
            count = reader.count(1 << 16)
            indexes = [reader.varint() for _ in range(count)]
            if names is None:
                unresolved += 1
                ids = ["#" + str(index) for index in indexes]
            else:
                ids = [names[index] if 0 <= index < len(names)
                       else "#out-of-range:" + str(index) for index in indexes]
            registry_contents[tag] = ids
        registries[registry] = tag_count
        contents[registry] = registry_contents
        order.append(registry)
        total += tag_count
    return {"registries": registries, "order": order, "total_tags": total,
            "contents": contents, "unresolved_tags": unresolved,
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
    """0x27 level_chunk_with_light: position, heightmaps, sections, light.

    The chunk data buffer interleaves one block-state container per section
    with that section's 4x4x4 biome container, each block section prefixed by
    its non-air block count (`short`). Both containers are reduced to content
    digests (see `read_paletted_container`), and the heightmaps, the four light
    masks and both light array lists get their own digests, so a chunk can be
    compared category by category without shipping the section bytes.
    """
    reader = Reader(body)
    chunk_x = reader.number(">i")
    chunk_z = reader.number(">i")
    heightmap_tag, heightmaps = read_nbt(reader)
    data_size = reader.count(MAX_FRAME)
    data = Reader(reader.take(data_size))
    state_digests = []
    biome_digests = []
    non_air = []
    for _ in range(CHUNK_DATA_SECTIONS):
        non_air.append(data.number(">h"))
        state_digests.append(read_paletted_container(data, CHUNK_STATE_ENTRIES))
        biome_digests.append(read_paletted_container(data, CHUNK_BIOME_ENTRIES, 3))
    section_trailing = data.remaining()
    block_entities = []
    for _ in range(reader.count(1 << 16)):
        xz = reader.number("B")
        y = reader.number(">h")
        kind = reader.varint()
        read_nbt(reader)
        block_entities.append([xz, y, kind])
    sky_longs, sky_bits = read_bit_set(reader)
    block_longs, block_bits = read_bit_set(reader)
    _empty_sky_longs, empty_sky_bits = read_bit_set(reader)
    _empty_block_longs, empty_block_bits = read_bit_set(reader)
    sky_sha, sky_arrays = _read_light_arrays(reader, sky_bits, "sky")
    block_sha, block_arrays = _read_light_arrays(reader, block_bits, "block")
    return {
        "chunk_x": chunk_x,
        "chunk_z": chunk_z,
        "data_bytes": data_size,
        "block_entities": len(block_entities),
        "block_entity_set": sorted(block_entities),
        "sky_light_bits": sky_bits,
        "block_light_bits": block_bits,
        "empty_sky_light_bits": empty_sky_bits,
        "empty_block_light_bits": empty_block_bits,
        "sky_light_arrays": sky_arrays,
        "block_light_arrays": block_arrays,
        "sky_light_longs": sky_longs,
        "block_light_longs": block_longs,
        "sky_light_sha": sky_sha,
        "block_light_sha": block_sha,
        "heightmaps_sha": nbt_digest(heightmap_tag, heightmaps),
        "heightmap_keys": sorted(heightmaps) if isinstance(heightmaps, dict) else None,
        "state_sha": [item["digest"] for item in state_digests],
        "state_bits": [item["bits"] for item in state_digests],
        "biome_sha": [item["digest"] for item in biome_digests],
        "non_air": non_air,
        "section_trailing_bytes": section_trailing,
        "lights_parsed": True,
        "trailing_bytes": reader.remaining(),
    }


def _read_light_arrays(reader, mask_bits, kind):
    """Read one light array list; returns (digest of the arrays, array count).

    `mask_bits` is the number of set bits in the matching mask, which is
    exactly how many 2048-byte nibble arrays follow.
    """
    count = reader.count(1 << 10)
    if count != mask_bits:
        raise WireError(kind + " light array count " + str(count)
                        + " does not match its mask (" + str(mask_bits) + ")")
    digest = hashlib.sha1()
    for _ in range(count):
        length = reader.count(4096)
        if length != 2048:
            raise WireError(kind + " light array length " + str(length))
        digest.update(reader.take(length))
    return digest.hexdigest(), count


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
    relative = reader.number("B")   # relative flags
    return {"teleport_id": reader.varint(), "relative_flags": relative}


def signed_varint(value):
    """A VarInt's 32-bit two's complement value (the protocol's signed form)."""
    return value - (1 << 32) if value >= 1 << 31 else value


def parse_change_difficulty(body):
    reader = Reader(body)
    return {"difficulty": reader.number("B"), "locked": reader.boolean()}


def parse_player_abilities(body):
    reader = Reader(body)
    return {"flags": reader.number("B"),
            "flying_speed": reader.number(">f"),
            "walking_speed": reader.number(">f")}


def parse_initialize_border(body):
    reader = Reader(body)
    return {"x": reader.number(">d"), "z": reader.number(">d"),
            "old_diameter": reader.number(">d"),
            "new_diameter": reader.number(">d"),
            "lerp_ms": reader.varlong(),
            "portal_boundary": reader.varint(),
            "warning_blocks": reader.varint(),
            "warning_time": reader.varint()}


def parse_set_health(body):
    reader = Reader(body)
    return {"health": reader.number(">f"), "food": reader.varint(),
            "saturation": reader.number(">f")}


def parse_set_experience(body):
    reader = Reader(body)
    return {"bar": reader.number(">f"), "level": reader.varint(),
            "total": reader.varint()}


def parse_ticking_state(body):
    reader = Reader(body)
    return {"tick_rate": reader.number(">f"), "frozen": reader.boolean()}


def parse_ticking_step(body):
    return {"steps": Reader(body).varint()}


def parse_chunk_cache_center(body):
    reader = Reader(body)
    return {"x": signed_varint(reader.varint()),
            "z": signed_varint(reader.varint())}


def parse_server_data(body):
    """0x4b server_data: the MOTD component plus an optional favicon."""
    reader = Reader(body)
    _tag, motd = read_nbt(reader)
    icon = None
    if reader.boolean():
        icon = reader.count(MAX_FRAME)
        reader.take(icon)
    return {"motd": component_text(motd), "icon_bytes": icon}


def parse_container_set_content(body):
    """0x13 container_set_content: window, state id, slot list, carried slot.

    Slots are reduced to a digest: the count prefix is a VarInt, and a non-empty
    slot continues with an item id and its component payloads, which this
    reader does not decode (an empty inventory has none). An unreadable slot
    therefore ends the walk and leaves `parsed` false, which is compared too.
    """
    reader = Reader(body)
    window = reader.number("B")
    state_id = reader.varint()
    count = reader.count(1 << 16)
    slots = []
    parsed = True
    for _ in range(count):
        try:
            slots.append(_empty_slot(reader))
        except WireError:
            parsed = False
            break
    carried = None
    if parsed and reader.remaining():
        carried = _empty_slot(reader)
    return {"window": window, "state_id": state_id, "slot_count": count,
            "empty_slots": sum(1 for slot in slots if slot), "carried": carried,
            "slots_sha": hashlib.sha1(repr(slots).encode()).hexdigest(),
            "parsed": parsed, "trailing_bytes": reader.remaining()}


def _empty_slot(reader):
    """True for an empty `Slot`, False otherwise; raises when it cannot skip."""
    if reader.varint() == 0:
        return True
    raise WireError("non-empty slot")


def parse_recipe_book(body):
    """0x41 recipe book: action, eight page flags, recipe list, highlight list."""
    reader = Reader(body)
    action = reader.varint()
    settings = [reader.boolean() for _ in range(8)]
    recipes = [reader.string(256) for _ in range(reader.count(1 << 17))]
    highlight = []
    if action == 0 and reader.remaining():
        highlight = [reader.string(256) for _ in range(reader.count(1 << 17))]
    return {"action": action,
            "settings": [1 if flag else 0 for flag in settings],
            "recipes": sorted(recipes), "to_highlight": sorted(highlight),
            "recipe_count": len(recipes),
            "trailing_bytes": reader.remaining()}


def parse_update_recipes(body):
    """0x77 update_recipes: recipe count, then per recipe id + serializer + payload.

    Only the count is read: every entry continues with a serializer-specific
    payload (the recipe stream codecs) that this tool does not decode, and
    vanilla writes the entries in map iteration order, so the body digest is
    recorded for drill-down but not compared. The count and the body length
    are the wire invariants.
    """
    reader = Reader(body)
    return {"recipe_count": reader.count(1 << 20), "bytes": len(body),
            "sha": hashlib.sha1(body).hexdigest()}


def parse_commands(body):
    """0x11 commands: node count, root children names, whole-body digest.

    Node order is breadth-first, so the root's children are nodes 1..N and are
    all literals: their names and child counts are readable without decoding
    any argument node's parser payloads. The structure digest covers the whole
    body, i.e. every node, child edge, redirect, parser id and suggestion
    provider, so a tree difference can never be missed even though this reader
    stops at the first argument node.
    """
    reader = Reader(body)
    node_count = reader.count(1 << 24)
    names = []
    child_counts = []
    if node_count:
        flags = reader.number("B")
        if flags & 0x03 not in (0x00, 0x01, 0x02):
            raise WireError("root node has an invalid type")
        children = [reader.varint() for _ in range(reader.count(1 << 16))]
        if flags & 0x08:
            reader.varint()
        for _ in children:
            node_flags = reader.number("B")
            count = reader.count(1 << 16)
            [reader.varint() for _ in range(count)]
            if node_flags & 0x08:
                reader.varint()
            if not node_flags & 0x01:
                break       # an argument node carries parser payloads: stop here
            names.append(reader.string(256))
            child_counts.append(count)
    return {"node_count": node_count, "root_children": names,
            "root_child_counts": child_counts, "bytes": len(body),
            "structure_sha": hashlib.sha1(body).hexdigest()}


def parse_update_advancements(body):
    """0x74 update_advancements: reset flag, then the first packet's summary.

    Every entry is decoded down to its id, parent, requirements and telemetry
    flag; an entry whose display carries a non-empty item slot stops the walk
    (component payloads are unbounded here) and `opaque` records that. Vanilla
    writes the entries in map order, so the entries are compared as an id
    keyed map, never as an ordered list.
    """
    reader = Reader(body)
    reset = reader.boolean()
    count = reader.count(1 << 16)
    added = {}
    opaque = False
    for _ in range(count):
        try:
            name = reader.string(256)
            parent = reader.string(256) if reader.boolean() else None
            display = _read_advancement_display(reader)
            requirements = []
            for _ in range(reader.count(1 << 10)):
                requirements.append([reader.string(256)
                                     for _ in range(reader.count(1 << 10))])
            telemetry = reader.boolean()
        except WireError:
            opaque = True
            break
        added[name] = {"parent": parent, "display": display,
                       "requirements": requirements, "telemetry": telemetry}
    removed = []
    progress = {}
    if not opaque:
        removed = [reader.string(256) for _ in range(reader.count(1 << 16))]
        for _ in range(reader.count(1 << 16)):
            name = reader.string(256)
            criteria = {}
            for _ in range(reader.count(1 << 10)):
                criterion = reader.string(256)
                if reader.boolean():
                    reader.number(">q")   # wall-clock instant: not comparable
                    criteria[criterion] = True
                else:
                    criteria[criterion] = False
            progress[name] = criteria
    return {"reset": reset, "added_count": count, "added": added,
            "removed": sorted(removed), "progress": progress,
            "opaque": opaque, "bytes": len(body),
            "trailing_bytes": reader.remaining()}


def _read_advancement_display(reader):
    """Advancement display, or None; raises WireError on a non-empty icon."""
    if not reader.boolean():
        return None
    title_tag, title = read_nbt(reader)
    description_tag, description = read_nbt(reader)
    if reader.varint() != 0:
        raise WireError("advancement icon carries an item stack")
    frame = reader.varint()
    flags = reader.number(">i")
    background = reader.string(256) if flags & 0x01 else None
    return {"title": component_text(title), "title_tag": title_tag,
            "description": component_text(description),
            "description_tag": description_tag, "frame": frame,
            "flags": flags, "background": background,
            "x": reader.number(">f"), "y": reader.number(">f")}


def parse_add_entity(body):
    """0x01 add_entity: entity id, uuid, type, position, angles, velocity."""
    reader = Reader(body)
    return {"entity_id": reader.varint(), "uuid": reader.take(16).hex(),
            "type": reader.varint(),
            "x": reader.number(">d"), "y": reader.number(">d"),
            "z": reader.number(">d"),
            "pitch": reader.number("b"), "yaw": reader.number("b"),
            "head_yaw": reader.number("b"),
            "data": reader.varint(),
            "vx": reader.number(">h"), "vy": reader.number(">h"),
            "vz": reader.number(">h"),
            "trailing_bytes": reader.remaining()}


def parse_entity_event(body):
    """0x1f entity_event: a fixed i32 entity id and a status byte.

    Vanilla sends the joining player's op level as status 24 + level, so the
    status is the comparable invariant and the entity id is per-session.
    """
    reader = Reader(body)
    return {"entity_id": reader.number(">i"), "status": reader.number("b")}


def parse_player_info_update(body):
    """0x3e player_info_update: the action bitset and the entry count.

    Entry payloads are per-action and per-session (uuids, latencies), so only
    the action bitset and the number of entries are compared.
    """
    reader = Reader(body)
    actions = reader.number("B")
    count = reader.count(1 << 16)
    return {"actions": actions, "entries": count}


def parse_tab_list(body):
    reader = Reader(body)
    header_tag, header = read_nbt(reader)
    footer_tag, footer = read_nbt(reader)
    return {"header": component_text(header), "header_tag": header_tag,
            "footer": component_text(footer), "footer_tag": footer_tag}


_TAG_NAMES_BY_ROOT = {}


def tag_entry_names(repo_root=None):
    """{registry id: [entry name]} for the tag registries vanilla does not sync.

    `ClientboundRegistryDataPacket` only carries the synced registries, so a
    `minecraft:block` tag's `VarInt` entries arrive without a name table on the
    wire. The canonical in-repo tables in `proto/src/data_v767.rs` carry the
    block, item and entity_type registry order, so those three tag registries
    resolve to names; anything else keeps its registry index, marked `#n`.
    """
    root = Path(repo_root) if repo_root else Path(__file__).resolve().parents[1]
    key = str(root)
    if key in _TAG_NAMES_BY_ROOT:
        return _TAG_NAMES_BY_ROOT[key]
    table_path = root / "proto" / "src" / "data_v767.rs"
    try:
        text = table_path.read_text(encoding="utf-8")
    except OSError:
        _TAG_NAMES_BY_ROOT[key] = {}
        return {}
    names = {}
    for registry, symbol in (("minecraft:block", "V767_BLOCKS"),
                             ("minecraft:item", "V767_ITEMS"),
                             ("minecraft:entity_type", "V767_ENTITY_TYPES")):
        start = text.find("static " + symbol + ":")
        if start < 0:
            continue
        open_bracket = text.find("[", text.find("=", start))
        close = text.find("];", open_bracket)
        if open_bracket < 0 or close < 0:
            continue
        values = re.findall(r'"([^"]+)"', text[open_bracket:close])
        if values:
            names[registry] = values
    _TAG_NAMES_BY_ROOT[key] = names
    return names


# Names for the join-burst report. `proto/src/data_v767.rs` is the canonical
# in-repo id table, so it is read instead of duplicated here; when it is not
# reachable the report falls back to the bare hex id, which never changes what
# is compared (the diff is keyed by id).
_PACKET_NAMES = {}


def packet_name_table(repo_root=None):
    """{protocol_id: resource_name} for clientbound play packets."""
    global _PACKET_NAMES
    if _PACKET_NAMES:
        return _PACKET_NAMES
    root = Path(repo_root) if repo_root else Path(__file__).resolve().parents[1]
    table_path = root / "proto" / "src" / "data_v767.rs"
    names = {}
    try:
        text = table_path.read_text(encoding="utf-8")
    except OSError:
        text = ""
    for line in text.splitlines():
        line = line.strip()
        if not line.startswith("(PacketPhase::Play, PacketDir::Clientbound"):
            continue
        try:
            name = line.split('"')[1]
            packet_id = int(line.rstrip("),").rsplit(",", 1)[1].strip(), 16)
        except (IndexError, ValueError):
            continue
        names[packet_id] = name
    if names:
        _PACKET_NAMES = names
    return names


def packet_name(packet_id, repo_root=None):
    return packet_name_table(repo_root).get(packet_id, f"0x{packet_id:02x}")


# Entity-metadata serializer ids of protocol 767 (`EntityDataSerializers`).
# Payload sizes are the wire format, not content: (0, 8) are one byte, the
# numeric/holder types are one VarInt, and the bounded composite types are
# skipped by size. Types whose payload is unbounded here end the walk, which
# the observation records.
META_BYTE = (0, 8)
META_VARINT = (1, 12, 14, 15, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31)
META_FLOAT = (3,)
META_STRING = (4,)
META_COMPONENT = (5, 16)
META_OPTIONAL_COMPONENT = (6,)
META_BLOCK_POS = (10,)
META_OPTIONAL_BLOCK_POS = (11,)
META_OPTIONAL_UUID = (13,)
META_VILLAGER = (19,)
META_OPTIONAL_VARINT = (20,)
META_VECTOR3 = (9, 32)
META_QUATERNION = (33,)
META_LONG = (2,)
META_SLOT = (7,)


def parse_set_entity_data(body):
    """0x58 set_entity_data: entity id plus its (index, serializer) pairs.

    Only the index set is kept; values are stepped over by serializer size.
    `complete` is false when a value carries a payload this reader cannot
    bound (an item stack's components), so a partial walk is visible.
    """
    reader = Reader(body)
    entity_id = reader.varint()
    indexes = []
    complete = True
    while reader.remaining():
        index = reader.number("B")
        if index == 0xFF:
            break
        serializer = reader.varint()
        if not _skip_metadata_value(reader, serializer):
            complete = False
            break
        indexes.append(index)
    return {"entity_id": entity_id, "indexes": sorted(set(indexes)),
            "serializers": indexes, "complete": complete,
            "trailing_bytes": reader.remaining()}


def _skip_metadata_value(reader, serializer):
    if serializer in META_BYTE:
        reader.take(1)
    elif serializer in META_VARINT:
        reader.varint()
    elif serializer in META_LONG:
        reader.varlong()
    elif serializer in META_FLOAT:
        reader.take(4)
    elif serializer in META_STRING:
        reader.take(reader.varint())
    elif serializer in META_COMPONENT:
        read_nbt(reader)
    elif serializer in META_OPTIONAL_COMPONENT:
        if reader.boolean():
            read_nbt(reader)
    elif serializer in META_BLOCK_POS:
        reader.take(8)
    elif serializer in META_OPTIONAL_BLOCK_POS:
        if reader.boolean():
            reader.take(8)
    elif serializer in META_OPTIONAL_UUID:
        if reader.boolean():
            reader.take(16)
    elif serializer in META_VILLAGER:
        reader.varint()
        reader.varint()
        reader.varint()
    elif serializer in META_OPTIONAL_VARINT:
        reader.varint()
    elif serializer in META_VECTOR3:
        reader.take(12)
    elif serializer in META_QUATERNION:
        reader.take(16)
    elif serializer in META_SLOT:
        count = reader.varint()
        if count == 0:
            return True
        reader.varint()  # item_id
        added = reader.varint()
        removed = reader.varint()
        return added == 0 and removed == 0
    else:
        return False
    return True


# One parsed record per join-burst packet, keyed by protocol id. Every parser
# here reads a packet vanilla sends once inside the burst; repeated packets
# (player_position, player_info_update, entity_event) are folded by
# `_observe_play` into their own observation lists.
BURST_PARSERS = {
    PLAY_S2C_CHANGE_DIFFICULTY: parse_change_difficulty,
    PLAY_S2C_PLAYER_ABILITIES: parse_player_abilities,
    PLAY_S2C_SET_CARRIED_ITEM: lambda body: {"slot": Reader(body).number("b")},
    PLAY_S2C_COMMANDS: parse_commands,
    PLAY_S2C_UPDATE_RECIPES: parse_update_recipes,
    PLAY_S2C_RECIPE_BOOK: parse_recipe_book,
    PLAY_S2C_SERVER_DATA: parse_server_data,
    PLAY_S2C_INITIALIZE_BORDER: parse_initialize_border,
    PLAY_S2C_SET_HEALTH: parse_set_health,
    PLAY_S2C_SET_EXPERIENCE: parse_set_experience,
    PLAY_S2C_TICKING_STATE: parse_ticking_state,
    PLAY_S2C_TICKING_STEP: parse_ticking_step,
    PLAY_S2C_SET_CHUNK_CACHE_CENTER: parse_chunk_cache_center,
    PLAY_S2C_SET_CHUNK_CACHE_RADIUS: lambda body: {"radius": Reader(body).varint()},
    PLAY_S2C_SET_SIMULATION_DISTANCE: lambda body: {"distance": Reader(body).varint()},
    PLAY_S2C_TAB_LIST: parse_tab_list,
    PLAY_S2C_CONTAINER_SET_CONTENT: parse_container_set_content,
    PLAY_S2C_UPDATE_ADVANCEMENTS: parse_update_advancements,
    PLAY_S2C_ADD_ENTITY: parse_add_entity,
    PLAY_S2C_SET_ENTITY_DATA: parse_set_entity_data,
    PLAY_S2C_ENTITY_EVENT: parse_entity_event,
    PLAY_S2C_PLAYER_POSITION: parse_player_position,
    PLAY_S2C_PLAYER_INFO_UPDATE: parse_player_info_update,
}


# ---------------------------------------------------------------------------
# Probe client
# ---------------------------------------------------------------------------


class ProbeClient:
    """One protocol-767 connection driven sequentially, phase by phase.

    Every wait is bounded by a timeout and every packet the server expects an
    answer to (keep alive, teleport, ping, chunk batch) is answered, so the run
    is driven by what arrived rather than by sleeps.
    """

    def __init__(self, endpoint, name=PROBE_NAME, timeout=DEFAULT_PROBE_TIMEOUT,
                 tag_names=None):
        self.endpoint = endpoint
        self.tag_names = tag_names or {}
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
            "entry_digests": {},
            "payload_sha": {},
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
                observation["entry_digests"][name] = registry["entry_digests"]
                observation["payload_sha"][name] = registry["payload_sha"]
                observation["entries_with_data"][name] = (
                    registry["entries_with_data"])
                observation["registry_bytes"][name] = len(body)
                observation["registry_order"].append(name)
            elif packet_id == CONFIG_S2C_UPDATE_TAGS:
                # Tag contents are compared by entry name, so the registry id
                # lists this connection already sent resolve each VarInt index.
                observation["tags"] = parse_update_tags(
                    body, observation["registry_entries"], self.tag_names)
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

    def play_start(self, chunk_goal=1, chunk_radius=DEFAULT_CHUNK_RADIUS,
                   entity_listen=DEFAULT_ENTITY_LISTEN, quiet=5.0):
        """Read play packets through the join burst and the spawn-area chunks.

        The observation has three layers: `burst` (every packet id in wire order
        up to the first level chunk, plus one parsed record per join packet),
        `chunks` (every level chunk within `chunk_radius` of the world spawn)
        and `entities` (add_entity / set_entity_data seen during the join and
        the `entity_listen` grace window after the spawn-area chunks arrived).

        Nothing here decides what is *required*: a packet neither server sends
        simply stays absent and the diff reports it. The loop ends as soon as
        the spawn-area chunk set is complete plus the grace window, or when the
        stream goes `quiet` seconds without a packet (a server that sends fewer
        chunks must not hang the probe).
        """
        observation = {
            "login": None,
            "chunks": [],
            "chunk_count": 0,
            "chunks_seen": [],
            "set_time": None,
            "game_event": None,
            "spawn_position": None,
            "burst": {"order": [], "names": [], "counts": {}, "fields": {},
                      "first_chunk_index": None,
                      "first_chunk_batch_index": None},
            "entity_events": [],
            "entities": {},
            "entity_metadata": {},
            "chunk_batch": {"start": 0, "finished": 0},
            "game_events": [],
            "player_positions": [],
            "player_info": [],
            "entity_data_incomplete": 0,
        }
        expected = None
        deadline = time.monotonic() + self.timeout
        last_progress = time.monotonic()
        entity_deadline = None
        chunk_arrivals = []
        first_chunk_at = None
        full_window_at = None
        for _ in range(200000):
            now = time.monotonic()
            complete = expected is not None and expected <= set(
                observation["chunks_seen"])
            if complete and entity_deadline is None:
                entity_deadline = now + entity_listen
            if entity_deadline is not None and now >= entity_deadline:
                break
            if now >= deadline:
                break
            if now - last_progress >= quiet and observation["chunks"]:
                break
            try:
                packet_id, body = self.read(timeout=0.25)
            except socket.timeout:
                continue
            except WireError as exc:
                if "end of stream" in str(exc) and observation["chunks"]:
                    break
                raise
            last_progress = time.monotonic()
            arrived = time.monotonic()
            if packet_id == PLAY_S2C_LEVEL_CHUNK_WITH_LIGHT:
                chunk_arrivals.append(arrived)
                if first_chunk_at is None:
                    first_chunk_at = arrived
            self._answer_play(packet_id, body)
            self._observe_play(observation, packet_id, body, chunk_radius)
            if full_window_at is None and expected is not None and \
                    expected <= set(observation["chunks_seen"]):
                full_window_at = arrived
            if observation["spawn_position"] is not None and expected is None:
                spawn = observation["spawn_position"]
                center = (spawn["x"] >> 4, spawn["z"] >> 4)
                expected = {(center[0] + dx, center[1] + dz)
                            for dx in range(-chunk_radius, chunk_radius + 1)
                            for dz in range(-chunk_radius, chunk_radius + 1)}
            if expected is None and observation["login"] is not None and \
                    observation["chunk_count"] >= chunk_goal:
                # No spawn position yet: fall back to the first chunk's area so
                # the probe still finishes even if 0x56 never arrived.
                first = observation["chunks"][0]
                center = (first["chunk_x"], first["chunk_z"])
                expected = {(center[0] + dx, center[1] + dz)
                            for dx in range(-chunk_radius, chunk_radius + 1)
                            for dz in range(-chunk_radius, chunk_radius + 1)}
        if observation["login"] is None or \
                observation["chunk_count"] < chunk_goal:
            raise ProbeError("play login or spawn chunk never arrived")
        # Chunk-stream pacing: the widest silence between two level chunks and
        # the time from the first chunk to the complete spawn window. A sender
        # that stalls mid-burst reports its gap here even when the quiet
        # cutoff ended the observation before the window filled: while the
        # window is incomplete the trailing silence after the last chunk is
        # part of the gap. A complete one-chunk window has no inter-chunk pair,
        # so its widest gap is zero rather than an unobserved invariant.
        gaps = [later - earlier
                for earlier, later in zip(chunk_arrivals, chunk_arrivals[1:])]
        if full_window_at is None and chunk_arrivals:
            gaps.append(time.monotonic() - chunk_arrivals[-1])
        observation["chunk_stream"] = {
            "chunks": len(chunk_arrivals),
            "max_gap_s": round(max(gaps), 3) if gaps else 0.0,
            "time_to_full_window": (
                round(full_window_at - first_chunk_at, 3)
                if full_window_at is not None and first_chunk_at is not None
                else None),
        }
        return observation

    def _observe_play(self, observation, packet_id, body, chunk_radius):
        """Fold one play packet into the observation (never raises on content)."""
        burst = observation["burst"]
        if burst["first_chunk_index"] is None:
            burst["order"].append(packet_id)
        burst["counts"][str(packet_id)] = burst["counts"].get(str(packet_id), 0) + 1
        name = packet_name(packet_id)
        if packet_id == PLAY_S2C_CHUNK_BATCH_START and \
                burst["first_chunk_batch_index"] is None:
            burst["first_chunk_batch_index"] = len(burst["order"]) - 1
        if packet_id == PLAY_S2C_LEVEL_CHUNK_WITH_LIGHT:
            if burst["first_chunk_index"] is None:
                burst["first_chunk_index"] = len(burst["order"]) - 1
            chunk = parse_level_chunk_with_light(body)
            observation["chunks_seen"].append((chunk["chunk_x"], chunk["chunk_z"]))
            spawn = observation["spawn_position"]
            center = ((spawn["x"] >> 4, spawn["z"] >> 4) if spawn is not None
                      else (chunk["chunk_x"], chunk["chunk_z"]))
            if (abs(chunk["chunk_x"] - center[0]) <= chunk_radius
                    and abs(chunk["chunk_z"] - center[1]) <= chunk_radius):
                observation["chunks"].append(chunk)
            observation["chunk_count"] = len(observation["chunks_seen"])
            burst["names"].append(name)
            return
        if burst["first_chunk_index"] is None:
            burst["names"].append(name)
        if packet_id == PLAY_S2C_LOGIN:
            observation["login"] = parse_login_play(body)
        elif packet_id == PLAY_S2C_SET_DEFAULT_SPAWN_POSITION and \
                observation["spawn_position"] is None:
            observation["spawn_position"] = parse_spawn_position(body)
        elif packet_id == PLAY_S2C_SET_TIME and observation["set_time"] is None:
            observation["set_time"] = parse_set_time(body)
        elif packet_id == PLAY_S2C_GAME_EVENT:
            event = parse_game_event(body)
            observation["game_events"].append([event["event"], event["value"]])
            if observation["game_event"] is None:
                observation["game_event"] = event
        elif packet_id == PLAY_S2C_CHUNK_BATCH_START:
            observation["chunk_batch"]["start"] += 1
        elif packet_id == PLAY_S2C_CHUNK_BATCH_FINISHED:
            observation["chunk_batch"]["finished"] += 1
        elif packet_id == PLAY_S2C_ADD_ENTITY:
            entity = parse_add_entity(body)
            observation["entities"][str(entity["entity_id"])] = entity
        elif packet_id == PLAY_S2C_SET_ENTITY_DATA:
            data = parse_set_entity_data(body)
            if not data["complete"]:
                observation["entity_data_incomplete"] += 1
            key = str(data["entity_id"])
            previous = observation["entity_metadata"].get(key) or []
            observation["entity_metadata"][key] = sorted(
                set(previous) | set(data["indexes"]))
        else:
            parser = BURST_PARSERS.get(packet_id)
            if parser is None:
                return
            try:
                parsed = parser(body)
            except (WireError, struct.error) as exc:
                burst["fields"].setdefault(name, {})["error"] = str(exc)
                return
            if packet_id == PLAY_S2C_PLAYER_POSITION:
                observation["player_positions"].append(parsed)
                return
            if packet_id == PLAY_S2C_PLAYER_INFO_UPDATE:
                observation["player_info"].append(parsed)
                return
            if packet_id == PLAY_S2C_ENTITY_EVENT:
                observation["entity_events"].append(parsed)
                return
            burst["fields"][name] = parsed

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
                      command_timeout=DEFAULT_COMMAND_TIMEOUT,
                      chunk_radius=DEFAULT_CHUNK_RADIUS,
                      entity_listen=DEFAULT_ENTITY_LISTEN,
                      repo_root=None):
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
        with ProbeClient(endpoint, name, timeout,
                         tag_entry_names(repo_root)) as client:
            observation["login"] = client.login()
            observation["configuration"] = client.configuration()
            observation["play"] = client.play_start(
                chunk_radius=chunk_radius, entity_listen=entity_listen)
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

    def compare_sets_named(self, section, field, reference, candidate):
        """Set comparison for ordered-but-session-variable lists (packet ids)."""
        self.compared += 1
        missing = sorted(set(reference) - set(candidate))
        extra = sorted(set(candidate) - set(reference))
        if missing or extra:
            self.rows.append({"section": section, "field": field,
                              "reference": missing, "candidate": extra,
                              "reason": "present in one burst only (the burst"
                                        " stops at the first level chunk)"})

    def compare_presence(self, section, field, reference, candidate):
        """Optional packet: absent on both passes, present on one is a diff."""
        self.compared += 1
        if reference is None and candidate is None:
            return
        if candidate is None:
            self.rows.append(_row(section, field, reference, candidate,
                                  "not observed on the candidate server"))
        elif reference is None:
            self.rows.append(_row(section, field, reference, candidate,
                                  "not observed on the reference server"))
        elif reference != candidate:
            self.rows.append(_row(section, field, reference, candidate,
                                  "value differs"))

    def compare_presence_only(self, section, field, reference, candidate):
        """A field vanilla randomizes: only "was it sent" is an invariant."""
        self.compared += 1
        has_reference = reference is not None
        has_candidate = candidate is not None
        if has_reference != has_candidate:
            self.rows.append(_row(
                section, field, has_reference, has_candidate,
                "present on one server only (values are session-random)"))

    def compare_aggregate(self, section, field, differences, total, reason,
                          reference_example=None, candidate_example=None):
        """One row per category: how many members differed, plus one example.

        `differences` is the list of members that differed and `total` the
        number compared, so a category with no difference still counts towards
        the invariant total without producing a row.
        """
        self.compared += 1
        if not differences:
            return
        self.rows.append({
            "section": section, "field": field,
            "reference": {"differing": len(differences), "compared": total,
                          "example": reference_example},
            "candidate": {"differing": len(differences), "compared": total,
                          "example": candidate_example},
            "reason": reason})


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
        _compare_tag_contents(
            diff, name,
            (reference_tags.get("contents") or {}).get(name),
            (candidate_tags.get("contents") or {}).get(name))

    diff.compare("configuration", "feature_flags",
                 _section(reference, "configuration", "feature_flags"),
                 _section(candidate, "configuration", "feature_flags"))
    # Registry entry payloads: one digest per registry over every entry's
    # canonical NBT, so "Megu claims to match this registry" is measured on the
    # contents, not only on the id list. The tag index->name mapping makes the
    # entry order irrelevant, and `_payload_sha` sorts by id for the same
    # reason vanilla's own map order is not an invariant.
    for name in names:
        diff.compare("configuration", name + ".entries_with_data",
                     _section(reference, "configuration", "entries_with_data",
                              name),
                     _section(candidate, "configuration", "entries_with_data",
                              name))
        reference_payload = _section(reference, "configuration",
                                     "payload_sha", name)
        candidate_payload = _section(candidate, "configuration",
                                     "payload_sha", name)
        if reference_payload is None and candidate_payload is None:
            diff.compare("configuration", name + ".entry_payloads",
                         reference_payload, candidate_payload)
            continue
        diff.compared += 1
        if reference_payload != candidate_payload:
            diff.rows.append({
                "section": "configuration",
                "field": name + ".entry_payloads",
                "reference": {"sha": reference_payload,
                              "differing": _differing_entries(reference,
                                                              candidate, name,
                                                              "reference")},
                "candidate": {"sha": candidate_payload,
                              "differing": _differing_entries(reference,
                                                              candidate, name,
                                                              "candidate")},
                "reason": "registry entry payload digests differ"})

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

    _diff_burst(diff, reference.get("play") or {},
                candidate.get("play") or {})
    _diff_chunks(diff, reference.get("play") or {},
                 candidate.get("play") or {})
    _diff_entities(diff, reference.get("play") or {},
                   candidate.get("play") or {})

    for field in COMMAND_INVARIANTS:
        diff.compare("commands", field,
                     _section(reference, "commands", field),
                     _section(candidate, "commands", field))
    diff.compare("commands", "scoreboard",
                 _section(reference, "commands", "scoreboard"),
                 _section(candidate, "commands", "scoreboard"))
    return diff


def _differing_entries(reference, candidate, registry, side):
    """Up to three entries whose payload moved, with the keys that moved.

    Each payload digest is per top-level NBT key, so the report can say
    "minecraft:the_nether: ambient_light, fixed_time" instead of only "this
    registry differs".
    """
    def field_map(observation):
        names = _section(observation, "configuration", "registry_entries",
                         registry) or []
        digests = _section(observation, "configuration", "entry_digests",
                           registry) or []
        return {name: (digests[index] if index < len(digests) else None)
                for index, name in enumerate(names)}

    reference_map = field_map(reference)
    candidate_map = field_map(candidate)
    differing = {}
    for name in sorted(set(reference_map) | set(candidate_map)):
        left = reference_map.get(name)
        right = candidate_map.get(name)
        if left == right:
            continue
        if not isinstance(left, dict) or not isinstance(right, dict):
            differing[name] = "payload present on one side only"
            continue
        keys = [key for key in sorted(set(left) | set(right))
                if left.get(key) != right.get(key)]
        differing[name] = keys[:4]
    chosen = dict(list(differing.items())[:3])
    if len(differing) > 3:
        chosen[f"(+{len(differing) - 3} more)"] = len(differing)
    return chosen


def _compare_tag_contents(diff, registry, reference, candidate):
    """Compare every tag's entry id set inside one registry.

    One row per registry: the count of differing tags plus the first three
    tags named with the entries present on only one side. The full per-tag
    detail is in the observation JSON, and reporting it as one row per tag
    would bury the rest of the report under a registry that is broadly wrong.
    """
    diff.compared += 1
    if reference is None and candidate is None:
        diff.rows.append(_row("configuration", registry + ".tag_contents",
                              reference, candidate,
                              "tag contents not observed by either server"))
        return
    reference = reference or {}
    candidate = candidate or {}
    examples = []
    differing = 0
    for tag in sorted(set(reference) | set(candidate)):
        left = sorted(set(reference.get(tag) or ()))
        right = sorted(set(candidate.get(tag) or ()))
        if left == right:
            continue
        differing += 1
        if len(examples) < 3:
            examples.append({"tag": tag,
                             "missing": sorted(set(left) - set(right))[:4],
                             "extra": sorted(set(right) - set(left))[:4]})
    if differing:
        diff.rows.append({
            "section": "configuration", "field": registry + ".tag_contents",
            "reference": {"differing": differing, "tags": len(reference),
                          "examples": examples},
            "candidate": {"differing": differing, "tags": len(candidate)},
            "reason": "tag entry sets differ (ids resolved through the synced"
                      " registry entry list, else the pinned in-repo registry"
                      " tables)"})


def _diff_burst(diff, reference, candidate):
    """The ordered join burst and every parsed field inside it."""
    reference_burst = reference.get("burst") or {}
    candidate_burst = candidate.get("burst") or {}
    reference_order = list(reference_burst.get("order") or ())
    candidate_order = list(candidate_burst.get("order") or ())

    diff.compared += 1
    if reference_order != candidate_order:
        first = 0
        for index, (left, right) in enumerate(zip(reference_order,
                                                  candidate_order)):
            if left != right:
                first = index
                break
        else:
            first = min(len(reference_order), len(candidate_order))
        diff.rows.append({
            "section": "play.burst", "field": "order",
            "reference": reference_order[first:first + 8],
            "candidate": candidate_order[first:first + 8],
            "reason": "burst order differs from index " + str(first)
                      + " (" + str(len(reference_order)) + " vs "
                      + str(len(candidate_order)) + " packets)"})

    reference_names = list(reference_burst.get("names") or ())
    candidate_names = list(candidate_burst.get("names") or ())
    diff.compare_sets_named("play.burst", "packets", reference_names,
                            candidate_names)
    diff.compare("play.burst", "counts", reference_burst.get("counts"),
                 candidate_burst.get("counts"))

    reference_fields = reference_burst.get("fields") or {}
    candidate_fields = candidate_burst.get("fields") or {}
    for name in MANDATORY_BURST:
        if name in RANDOMIZED_BURST_FIELDS:
            diff.compare_presence_only("play.burst", name,
                                       reference_fields.get(name),
                                       candidate_fields.get(name))
            continue
        diff.compare("play.burst", name, reference_fields.get(name),
                     candidate_fields.get(name))
    for name in OPTIONAL_BURST:
        left_val = reference_fields.get(name)
        right_val = candidate_fields.get(name)
        if name == "update_recipes":
            # `parse_update_recipes` records `sha` for drill-down only; vanilla
            # emits entries in map iteration order, so `recipe_count` and
            # `bytes` are the wire invariants.
            if isinstance(left_val, dict):
                left_val = {k: v for k, v in left_val.items() if k != "sha"}
            if isinstance(right_val, dict):
                right_val = {k: v for k, v in right_val.items() if k != "sha"}
        diff.compare_presence("play.burst", name, left_val, right_val)

    # 0x1f op level: vanilla sends the joining player's permission level as
    # status 24 + level, so that status is the invariant. Entity ids are
    # per-session and every other entity event in the window is mob animation
    # noise, so only the events addressed to the joining player are compared.
    def self_statuses(play):
        self_id = (play.get("login") or {}).get("entity_id")
        return sorted(item["status"] for item in play.get("entity_events") or ()
                      if item.get("entity_id") == self_id)

    diff.compare("play.burst", "entity_event_status",
                 self_statuses(reference), self_statuses(candidate))

    # Game events are compared as a sorted set: the same event can be emitted
    # at a different point of the tick.
    reference_events = sorted(tuple(event) for event in
                              reference.get("game_events") or ())
    candidate_events = sorted(tuple(event) for event in
                              candidate.get("game_events") or ())
    diff.compare("play.burst", "game_events", reference_events,
                 candidate_events)

    # The chunk batch brackets the chunk burst: 0x0d before the first 0x27 and
    # 0x0c after the last one, which is what a client's loading screen reads.
    diff.compare("play.burst", "chunk_batch", reference.get("chunk_batch"),
                 candidate.get("chunk_batch"))
    diff.compare("play.burst", "chunk_batch_start_before_first_chunk",
                 reference_burst.get("first_chunk_batch_index") is not None
                 and reference_burst.get("first_chunk_index") is not None
                 and reference_burst["first_chunk_batch_index"]
                 <= reference_burst["first_chunk_index"],
                 candidate_burst.get("first_chunk_batch_index") is not None
                 and candidate_burst.get("first_chunk_index") is not None
                 and candidate_burst["first_chunk_batch_index"]
                 <= candidate_burst["first_chunk_index"])
    # Chunk-stream pacing rows: vanilla's PlayerChunkSender streams
    # continuously, so the widest inter-chunk silence and the time to a full
    # spawn window are the metrics a stalled sender cannot hide behind the
    # probe's quiet cutoff.
    reference_stream = reference.get("chunk_stream") or {}
    candidate_stream = candidate.get("chunk_stream") or {}
    diff.compare("chunk_stream", "max_gap_s",
                 reference_stream.get("max_gap_s"),
                 candidate_stream.get("max_gap_s"))
    diff.compare("chunk_stream", "time_to_full_window",
                 reference_stream.get("time_to_full_window"),
                 candidate_stream.get("time_to_full_window"))
    # The teleport target is where `adjustSpawnLocation` scattered the player,
    # so only "was a teleport sent" and its relative flags are invariants.
    diff.compared += 1
    reference_flags = sorted({item["relative_flags"]
                              for item in reference.get("player_positions") or ()})
    candidate_flags = sorted({item["relative_flags"]
                              for item in candidate.get("player_positions") or ()})
    if reference_flags != candidate_flags:
        diff.rows.append(_row("play.burst", "player_position.relative_flags",
                              reference_flags, candidate_flags,
                              "teleport relative flags differ"))


def _diff_chunks(diff, reference, candidate):
    """Every chunk inside the spawn radius, compared category by category."""
    reference_chunks = {(chunk["chunk_x"], chunk["chunk_z"]): chunk
                        for chunk in reference.get("chunks") or ()}
    candidate_chunks = {(chunk["chunk_x"], chunk["chunk_z"]): chunk
                        for chunk in candidate.get("chunks") or ()}
    diff.compared += 1
    missing = sorted(set(reference_chunks) - set(candidate_chunks))
    extra = sorted(set(candidate_chunks) - set(reference_chunks))
    if missing or extra:
        diff.rows.append({"section": "play.chunks", "field": "positions",
                          "reference": missing[:8], "candidate": extra[:8],
                          "reason": "chunk set inside the spawn radius differs"
                                    + " (" + str(len(missing)) + " only on the"
                                    " reference, " + str(len(extra))
                                    + " only on the candidate)"})
    common = sorted(set(reference_chunks) & set(candidate_chunks))

    categories = {name: []
                  for name in ("block_states", "biomes", "light_sky",
                               "light_block", "heightmaps", "section_non_air",
                               "block_entities", "decode_trailing")}
    for position in common:
        left = reference_chunks[position]
        right = candidate_chunks[position]
        for index, (left_sha, right_sha) in enumerate(
                zip(left.get("state_sha") or (), right.get("state_sha") or ())):
            if left_sha != right_sha:
                categories["block_states"].append(
                    (position, index, left_sha, right_sha,
                     (left.get("non_air") or [None] * 24)[index],
                     (right.get("non_air") or [None] * 24)[index]))
        for index, (left_sha, right_sha) in enumerate(
                zip(left.get("biome_sha") or (), right.get("biome_sha") or ())):
            if left_sha != right_sha:
                categories["biomes"].append(
                    (position, index, left_sha, right_sha, None, None))
        for index, (left_count, right_count) in enumerate(
                zip(left.get("non_air") or (), right.get("non_air") or ())):
            if left_count != right_count:
                categories["section_non_air"].append(
                    (position, index, left_count, right_count, None, None))
        for name, left_sha, right_sha in (
                ("light_sky", left.get("sky_light_sha"),
                 right.get("sky_light_sha")),
                ("light_block", left.get("block_light_sha"),
                 right.get("block_light_sha")),
                ("heightmaps", left.get("heightmaps_sha"),
                 right.get("heightmaps_sha"))):
            if left_sha != right_sha:
                categories[name].append(
                    (position, None, left_sha, right_sha, None, None))
        if (left.get("block_entity_set") or []) != \
                (right.get("block_entity_set") or []):
            categories["block_entities"].append(
                (position, None, left.get("block_entity_set"),
                 right.get("block_entity_set"), None, None))
        if left.get("trailing_bytes") or right.get("trailing_bytes") or \
                left.get("section_trailing_bytes") or \
                right.get("section_trailing_bytes"):
            categories["decode_trailing"].append(
                (position, None, left.get("trailing_bytes"),
                 right.get("trailing_bytes"),
                 left.get("section_trailing_bytes"),
                 right.get("section_trailing_bytes")))

    reasons = {
        "block_states": "block-state section digests differ (vanilla's own"
                        " fresh-world boots also vary in a few feature-placed"
                        " cells; see the module docstring)",
        "biomes": "biome section digests differ",
        "light_sky": "sky light array digests differ (a block difference moves"
                     " the light too)",
        "light_block": "block light array digests differ",
        "heightmaps": "heightmap digests differ (a feature-placed block moves"
                      " the heightmap too)",
        "section_non_air": "section non-air block counts differ",
        "block_entities": "block entity (position, type) sets differ",
        "decode_trailing": "chunk packet has undecoded trailing bytes",
    }
    for name, differences in categories.items():
        if not differences:
            diff.compare_aggregate("play.chunks", name, [], len(common), "")
            continue
        position, index, left_value, right_value, left_extra, right_extra = \
            differences[0]
        diff.compare_aggregate(
            "play.chunks", name, differences, len(common), reasons[name],
            reference_example={"chunk": list(position), "section": index,
                               "value": left_value, "extra": left_extra},
            candidate_example={"chunk": list(position), "section": index,
                               "value": right_value, "extra": right_extra})
    if not common:
        diff.compare("play.chunks", "compared_chunks", None, None)


def _diff_entities(diff, reference, candidate):
    """add_entity identity sets and per-entity-type metadata index sets."""
    def entity_set(play):
        return sorted((entity["type"], round(entity["x"], 4),
                       round(entity["y"], 4), round(entity["z"], 4),
                       entity["vx"], entity["vy"], entity["vz"])
                      for entity in (play.get("entities") or {}).values())

    def metadata_by_type(play):
        types = {str(key): entity["type"]
                 for key, entity in (play.get("entities") or {}).items()}
        login = play.get("login") or {}
        if login.get("entity_id") is not None:
            types[str(login["entity_id"])] = "self"
        grouped = {}
        for key, indexes in (play.get("entity_metadata") or {}).items():
            entity_type = types.get(str(key), "unattributed")
            grouped.setdefault(str(entity_type), set()).update(indexes)
        return {name: sorted(indexes) for name, indexes in grouped.items()}

    reference_entities = entity_set(reference)
    candidate_entities = entity_set(candidate)
    diff.compare_sets("play.entities", "add_entity",
                      reference_entities, candidate_entities)
    diff.compare("play.entities", "metadata_indexes",
                 metadata_by_type(reference), metadata_by_type(candidate))
    diff.compare_presence_only("play.entities", "metadata",
                               reference.get("entity_metadata") or None,
                               candidate.get("entity_metadata") or None)
    diff.compare("play.entities", "metadata_unparsed",
                 reference.get("entity_data_incomplete"),
                 candidate.get("entity_data_incomplete"))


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
    payloads = _section(observation, "configuration", "payload_sha") or {}
    login = _section(observation, "play", "login") or {}
    play = observation.get("play") or {}
    chunks = play.get("chunks") or []
    chunk = first_chunk(observation) or {}
    burst = play.get("burst") or {}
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
        ("configuration.registry_payloads",
         bool(payloads) and all(payloads.values()),
         "every registry entry payload reduced to a digest"),
        ("configuration.tag_contents",
         bool(tags.get("contents")),
         ("every tag's entry set observed (ids resolve through the synced"
          " registry entry list, else the pinned registry tables, else"
          " #index)")),
        ("play.burst.observed",
         bool(burst.get("order")),
         "the join burst was recorded in wire order"),
        ("play.burst.commands",
         isinstance((burst.get("fields") or {}).get("commands"), dict)
         and (burst["fields"]["commands"].get("root_children") or []),
         "0x11 commands tree carries root children names"),
        ("play.burst.container",
         isinstance((burst.get("fields") or {}).get("container_set_content"),
                    dict),
         "0x13 container_set_content decoded"),
        ("play.burst.advancements",
         isinstance((burst.get("fields") or {}).get("update_advancements"),
                    dict),
         "0x74 update_advancements decoded"),
        ("play.chunks.decoded",
         bool(chunks) and all(len(item.get("state_sha") or ()) == CHUNK_SECTIONS
                              and len(item.get("biome_sha") or ())
                              == CHUNK_SECTIONS
                              and item.get("lights_parsed")
                              and not item.get("trailing_bytes")
                              and not item.get("section_trailing_bytes")
                              for item in chunks),
         "every spawn-area chunk decoded to section, biome and light digests"),
        ("play.chunks.block_states",
         any(any(item.get("non_air") or ()) for item in chunks),
         "at least one chunk section reports non-air blocks"),
        # Known Megu gap as of this tool revision: Megu sends no 0x58 for the
        # joining player, while vanilla always does. The check stays, so
        # --megu-only reports the gap without needing the reference server.
        ("play.entities.metadata",
         bool(play.get("entity_metadata")),
         "0x58 set_entity_data decoded for the joining player"),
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
WORLDGEN_FALLBACK_MARKERS = (b"biome tree unavailable", b"flat generator",
                             b"spawn_target is malformed")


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
                "(0x07 registry_data + entry payload digests, 0x0d update_tags "
                "+ tag contents, 0x0c feature_flags, 0x0e known packs, 0x03 "
                "finish) -> play join burst in wire order (0x11 commands, 0x41 "
                "recipe book, 0x77 update_recipes, 0x13 container, 0x74 "
                "advancements, 0x25 border, 0x4b server_data, 0x38 abilities, "
                "0x1f entity_event, ...) -> chunks in a radius of "
                + str(args.chunk_radius) + " around the world spawn (section, "
                "biome, heightmap, light and block-entity digests) -> entities "
                "(0x01, 0x58) over " + str(args.entity_listen) + "s -> "
                "/seed, /gamerule, /scoreboard")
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
                args.command_timeout, args.chunk_radius, args.entity_listen,
                args.repo_root)
        observations["megu"] = probe_observation(
            megu_endpoint, "megu", args.name, args.probe_timeout,
            args.command_timeout, args.chunk_radius, args.entity_listen,
            args.repo_root)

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
    parser.add_argument("--chunk-radius", type=int, default=DEFAULT_CHUNK_RADIUS,
                        help="compare every chunk this many chunks around the "
                             "world spawn (Chebyshev radius)")
    parser.add_argument("--entity-listen", type=float,
                        default=DEFAULT_ENTITY_LISTEN,
                        help="seconds to keep collecting add_entity and "
                             "set_entity_data after the spawn chunks arrived")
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
