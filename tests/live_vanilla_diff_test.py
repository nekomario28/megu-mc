#!/usr/bin/env python3
"""Tests for tools/live_vanilla_diff.py (megu-live-vanilla-diff/1).

Three layers, all offline and hermetic:

  * Codec layer: VarInt/VarLong literals, compression framing in both modes
    (including the malformed frames a real server must never send), the
    anonymous-NBT reader, chat-component fingerprints, and every packet parser
    the probe relies on.
  * Live probe layer: a loopback Protocol 767 mock server that speaks the real
    handshake -> login -> configuration (0x07 registry_data, 0x0d update_tags,
    0x0e known packs, 0x03 finish) -> play (0x2b login, 0x27 chunk, 0x64
    set_time) sequence plus the /seed, /gamerule and /scoreboard answers. The
    probe must reconstruct every field from those bytes, with and without
    negotiated compression.
  * Differential layer: two identical mocks must PASS (rc=0); one changed 0x07
    registry entry, one changed Play is_flat flag, a missing 0x0d, or a fixture
    that omits registry data entirely must all fail closed with a specific
    field diff (rc=1). A missing vanilla server jar must exit 4, and
    --allow-missing must turn exactly that case into an explicit SKIP.
"""
import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest import mock

REPO = Path(__file__).resolve().parents[1]
TOOL = REPO / "tools" / "live_vanilla_diff.py"

_SPEC = importlib.util.spec_from_file_location("live_vanilla_diff", TOOL)
lvd = importlib.util.module_from_spec(_SPEC)
sys.modules["live_vanilla_diff"] = lvd
_SPEC.loader.exec_module(lvd)

# Inputs the tool discovers from the environment; a real jar or binary on the
# machine under test must never leak into these cases.
DISCOVERY_ENV = ("MEGU_VANILLA_SERVER_JAR", "MEGU_SERVER_BIN", "MEGU_BIN")


# ---------------------------------------------------------------------------
# NBT writer (network NBT: no root name, and every child carries one)
# ---------------------------------------------------------------------------


def nbt_tag(tag, name, payload):
    return bytes([tag]) + struct.pack(">H", len(name)) + name.encode() + payload


def nbt_string(name, value):
    raw = value.encode()
    return nbt_tag(8, name, struct.pack(">H", len(raw)) + raw)


def nbt_int(name, value):
    return nbt_tag(3, name, struct.pack(">i", value))


def nbt_double(name, value):
    return nbt_tag(6, name, struct.pack(">d", value))


def nbt_compound(name, entries):
    return nbt_tag(10, name, b"".join(entries) + b"\x00")


def nbt_list(name, element_tag, payloads):
    return nbt_tag(9, name, bytes([element_tag]) + struct.pack(">i", len(payloads))
                   + b"".join(payloads))


def nbt_value(name, value):
    if isinstance(value, str):
        return nbt_string(name, value)
    if isinstance(value, int):
        return nbt_int(name, value)
    if isinstance(value, float):
        return nbt_double(name, value)
    raise AssertionError("unsupported nbt fixture value " + repr(value))


def root_compound(entries):
    """An anonymous root TAG_Compound, the form registry/chunk data uses."""
    return b"\x0a" + b"".join(entries) + b"\x00"


def component_object(component):
    """Payload of one compound chat component (no tag byte, no terminator)."""
    parts = []
    for key in sorted(component):
        value = component[key]
        if isinstance(value, str):
            parts.append(nbt_string(key, value))
        elif isinstance(value, list):
            parts.append(nbt_list(key, 10,
                                  [component_object(item) + b"\x00"
                                   for item in value]))
        else:
            parts.append(nbt_value(key, value))
    return b"".join(parts)


def system_chat_body(component, overlay=False):
    return (b"\x0a" + component_object(component) + b"\x00"
            + (b"\x01" if overlay else b"\x00"))


# ---------------------------------------------------------------------------
# Protocol 767 fixture server
# ---------------------------------------------------------------------------


def bitset(mask):
    return lvd.vint(1) + struct.pack(">q", mask)


def bitset_from_sections(sections):
    """A light mask BitSet whose set bits are `sections`."""
    mask = 0
    for section in sections:
        mask |= 1 << section
    return bitset(mask)


def paletted_single(value):
    """A single-valued 1.21.1 PalettedContainer: value plus its empty long array."""
    return b"\x00" + lvd.vint(value) + lvd.vint(0)


def paletted_indirect(values, bits=None):
    """An indirect PalettedContainer: palette in insertion order plus packed longs."""
    palette = []
    indexes = []
    for value in values:
        if value not in palette:
            palette.append(value)
        indexes.append(palette.index(value))
    if bits is None:
        bits = max(1, (len(palette) - 1).bit_length())
    per_word = 64 // bits
    longs = []
    for start in range(0, len(indexes), per_word):
        word = 0
        for offset, index in enumerate(indexes[start:start + per_word]):
            word |= index << (bits * offset)
        longs.append(word)
    out = bytes([bits]) + lvd.vint(len(palette))
    for value in palette:
        out += lvd.vint(value)
    out += lvd.vint(len(longs))
    return out + struct.pack(f">{len(longs)}Q", *longs)


def paletted_direct(values, bits=9):
    """A direct (global-palette) PalettedContainer: no palette, raw ids."""
    per_word = 64 // bits
    longs = []
    for start in range(0, len(values), per_word):
        word = 0
        for offset, value in enumerate(values[start:start + per_word]):
            word |= value << (bits * offset)
        longs.append(word)
    return bytes([bits]) + lvd.vint(len(longs)) + struct.pack(
        f">{len(longs)}Q", *longs)


def default_sections(seed=0):
    """24 (non-air, block container, biome container) triples.

    Section 0 uses an indirect palette and section 1 a direct one so both
    container encodings are exercised by the same fixture; the rest are
    single-valued. `seed` shifts every value so two chunks differ.
    """
    sections = []
    for index in range(24):
        biome = paletted_single(1 + (seed + index) % 3)
        if index == 0:
            container = paletted_indirect([1, 2, 1, 3] * 1024)
            non_air = 4096
        elif index == 1:
            container = paletted_direct([1 + (seed % 4)] * 4096)
            non_air = 4096
        else:
            container = paletted_single((index + seed) % 7)
            non_air = 0 if index > 20 else 4096
        sections.append((non_air, container, biome))
    return sections


def chunk_body(chunk):
    body = struct.pack(">ii", chunk["x"], chunk["z"])
    body += b"\x0a\x00"  # empty heightmaps compound
    data = b"".join(struct.pack(">h", non_air) + container + biome
                    for non_air, container, biome in chunk["sections"])
    body += lvd.vint(len(data)) + data
    entities = chunk.get("block_entities") or []
    body += lvd.vint(len(entities))
    for xz, y, kind in entities:
        body += bytes([xz]) + struct.pack(">h", y) + lvd.vint(kind)
        body += b"\x0a\x00"  # empty block entity nbt
    body += bitset_from_sections(chunk["sky_sections"])
    body += bitset_from_sections(chunk["block_sections"])
    body += bitset_from_sections(chunk["empty_sky_sections"])
    body += bitset_from_sections(chunk["empty_block_sections"])
    for sections, nibble in ((chunk["sky_sections"], chunk["sky_nibble"]),
                             (chunk["block_sections"], chunk["block_nibble"])):
        body += lvd.vint(len(sections))
        for _ in sections:
            array = bytes([nibble]) * 2048
            body += lvd.vint(len(array)) + array
    return body


def update_recipes_body(burst):
    """0x77 body: the recipe count then opaque per-serializer payload bytes."""
    count = burst["recipe_count"]
    return lvd.vint(count) + bytes([0xA5]) * count


def commands_body(children):
    """0x11 body: a root whose children are all literals, then the root index."""
    body = lvd.vint(len(children) + 1)
    body += bytes([0x00]) + lvd.vint(len(children))
    for index in range(len(children)):
        body += lvd.vint(index + 1)
    for name in children:
        body += bytes([0x01]) + lvd.vint(0) + lvd.mc_string(name)
    body += lvd.vint(0)
    return body


def recipe_book_body(book):
    body = lvd.vint(book["action"])
    body += bytes(1 if flag else 0 for flag in book["settings"])
    for key in ("recipes", "to_highlight"):
        values = book[key]
        body += lvd.vint(len(values))
        for value in values:
            body += lvd.mc_string(value)
    return body


def container_body(container):
    body = bytes([container["window"]]) + lvd.vint(container["state_id"])
    body += lvd.vint(container["slots"])
    body += b"\x00" * container["slots"]
    body += b"\x00" if container.get("carried") else b"\x01\x00"
    return body


def advancements_body(advancements):
    body = bytes([1 if advancements["reset"] else 0])
    added = advancements["added"]
    body += lvd.vint(len(added))
    for name, parent, requirements, telemetry in added:
        body += lvd.mc_string(name)
        body += (b"\x01" + lvd.mc_string(parent)) if parent else b"\x00"
        body += b"\x00"  # no display
        body += lvd.vint(len(requirements))
        for group in requirements:
            body += lvd.vint(len(group))
            for criterion in group:
                body += lvd.mc_string(criterion)
        body += bytes([1 if telemetry else 0])
    body += lvd.vint(len(advancements["removed"]))
    for name in advancements["removed"]:
        body += lvd.mc_string(name)
    progress = advancements["progress"]
    body += lvd.vint(len(progress))
    for name, criteria in progress.items():
        body += lvd.mc_string(name) + lvd.vint(len(criteria))
        for criterion, achieved in criteria.items():
            body += lvd.mc_string(criterion)
            body += (b"\x01" + struct.pack(">q", 1234)) if achieved else b"\x00"
    return body


def add_entity_body(entity):
    kind, x, y, z, vx, vy, vz = entity
    return (lvd.vint(900) + lvd.offline_uuid("DiffProbe") + lvd.vint(kind)
            + struct.pack(">ddd", x, y, z) + bytes([0, 0, 0]) + lvd.vint(0)
            + struct.pack(">hhh", vx, vy, vz))


def login_play_body(login):
    body = (struct.pack(">i", login["entity_id"])
            + bytes([login["hardcore"]]))
    body += lvd.vint(len(login["dimensions"]))
    for name in login["dimensions"]:
        body += lvd.mc_string(name)
    body += lvd.vint(login["max_players"])
    body += lvd.vint(login["view_distance"])
    body += lvd.vint(login["simulation_distance"])
    body += bytes([login["reduced_debug"], login["respawn_screen"],
                   login["is_debug"]])
    body += lvd.vint(login["dim_type"])
    body += lvd.mc_string(login["dimension"])
    body += struct.pack(">q", login["seed_hash"])
    body += bytes([login["gamemode"]])
    body += struct.pack(">b", login["previous_gamemode"])
    body += bytes([login["spawn_is_debug"], login["is_flat"], 0])
    body += lvd.vint(0)  # portal cooldown
    body += bytes([login["secure_chat"]])
    return body


def registry_body(registry_id, entries):
    body = lvd.mc_string(registry_id) + lvd.vint(len(entries))
    for entry_id, data in entries:
        body += lvd.mc_string(entry_id)
        if data is None:
            body += b"\x00"
        else:
            body += b"\x01" + root_compound([nbt_value(key, value)
                                            for key, value in data.items()])
    return body


def tags_body(tags):
    body = lvd.vint(len(tags))
    for registry_id, registry_tags in tags:
        body += lvd.mc_string(registry_id) + lvd.vint(len(registry_tags))
        for name, entries in registry_tags:
            body += lvd.mc_string(name) + lvd.vint(len(entries))
            for entry in entries:
                body += lvd.vint(entry)
    return body


def feature_flags_body(flags):
    body = lvd.vint(len(flags))
    for flag in flags:
        body += lvd.mc_string(flag)
    return body


def known_packs_body(packs):
    body = lvd.vint(len(packs))
    for namespace, pack_id, version in packs:
        body += lvd.mc_string(namespace) + lvd.mc_string(pack_id)
        body += lvd.mc_string(version)
    return body


class MockProtocolServer:
    """One loopback Protocol 767 server that serves a scripted fixture.

    Answers the server-list ping on one connection and the full
    login/configuration/play sequence on the next, exactly like a real 1.21.1
    server: the client ACKs configuration, the server then pushes the play
    login, the spawn chunk and the command feedback.
    """

    def __init__(self, spec):
        self.spec = spec
        self.problems = []
        self.sessions = 0
        self.listener = socket.socket()
        self.listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.listener.bind(("127.0.0.1", 0))
        self.listener.listen(8)
        self.endpoint = self.listener.getsockname()
        self.endpoint_text = lvd.format_endpoint(self.endpoint)
        self._thread = threading.Thread(target=self._accept_loop, daemon=True)

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, *exc):
        self.close()

    def close(self):
        with contextlib.suppress(OSError):
            self.listener.shutdown(socket.SHUT_RDWR)
        with contextlib.suppress(OSError):
            self.listener.close()
        self._thread.join(timeout=5)

    # -- transport ---------------------------------------------------------

    def _accept_loop(self):
        while True:
            try:
                conn, _addr = self.listener.accept()
            except OSError:
                return
            self.sessions += 1
            try:
                self._session(conn)
            except (lvd.WireError, OSError) as exc:
                if "end of stream" not in str(exc):
                    self.problems.append(str(exc))
            finally:
                with contextlib.suppress(OSError):
                    conn.close()

    def _session(self, conn):
        link = Link(conn, -1)
        packet_id, body = link.read()
        if packet_id != 0x00:
            raise lvd.WireError("expected handshake, got 0x%02x" % packet_id)
        reader = lvd.Reader(body)
        protocol = reader.varint()
        reader.string()
        reader.number(">H")
        next_state = reader.varint()
        if protocol != lvd.PROTOCOL:
            raise lvd.WireError("handshake protocol " + str(protocol))
        if next_state == 1:
            self._status(link)
        elif next_state == 2:
            self._login(link)
        else:
            raise lvd.WireError("unsupported next_state " + str(next_state))

    def _status(self, link):
        link.read()
        payload = json.dumps({
            "version": {"name": "1.21.1", "protocol": self.spec["protocol"]},
            "players": {"max": 8, "online": 0},
            "description": {"text": "mock"},
        })
        link.send(0x00, lvd.mc_string(payload))
        with contextlib.suppress(lvd.WireError, OSError):
            link.read()

    def _login(self, link):
        packet_id, body = link.read()
        if packet_id != lvd.LOGIN_C2S_LOGIN_START:
            raise lvd.WireError("expected login_start, got 0x%02x" % packet_id)
        if lvd.Reader(body).string() != "DiffProbe":
            raise lvd.WireError("unexpected login name")
        ich = self.spec.get("compression")
        if ich is not None:
            link.send(lvd.LOGIN_S2C_SET_COMPRESSION, lvd.vint(ich))
            link.compression = ich
        link.send(lvd.LOGIN_S2C_LOGIN_SUCCESS,
                  lvd.offline_uuid("DiffProbe") + lvd.mc_string("DiffProbe")
                  + lvd.vint(0))
        packet_id, _body = link.read()
        if packet_id != lvd.LOGIN_C2S_LOGIN_ACKNOWLEDGED:
            raise lvd.WireError("expected login_acknowledged, got 0x%02x"
                                % packet_id)
        packet_id, _body = link.read()
        if packet_id != lvd.CONFIG_C2S_CLIENT_INFORMATION:
            raise lvd.WireError("expected client_information, got 0x%02x"
                                % packet_id)
        if "known_packs" in self.spec:
            link.send(lvd.CONFIG_S2C_SELECT_KNOWN_PACKS,
                      known_packs_body(self.spec["known_packs"]))
            packet_id, _body = link.read()
            if packet_id != lvd.CONFIG_C2S_SELECT_KNOWN_PACKS:
                raise lvd.WireError("expected select_known_packs reply, got 0x%02x"
                                    % packet_id)
        omitted = self.spec.get("omit") or ()
        if "registry_data" not in omitted:
            for registry_id, entries in self.spec["registries"]:
                link.send(lvd.CONFIG_S2C_REGISTRY_DATA,
                          registry_body(registry_id, entries))
        if "feature_flags" in self.spec:
            link.send(lvd.CONFIG_S2C_FEATURE_FLAGS,
                      feature_flags_body(self.spec["feature_flags"]))
        if "update_tags" not in omitted:
            link.send(lvd.CONFIG_S2C_UPDATE_TAGS, tags_body(self.spec["tags"]))
        link.send(lvd.CONFIG_S2C_FINISH_CONFIGURATION)
        packet_id, _body = link.read()
        if packet_id != lvd.CONFIG_C2S_FINISH_CONFIGURATION:
            raise lvd.WireError("expected finish ack, got 0x%02x" % packet_id)
        self._play(link)

    def _play(self, link):
        """One fixture join burst, in the order a 1.21.1 server emits it.

        The burst stops at the first level chunk (that is what the tool's
        burst-order invariant covers); the chunk batch, the block entities and
        the command roundtrips follow. Every packet is built from `self.spec`
        so a single overridden field produces exactly one diff row.
        """
        spec = self.spec
        burst = spec["burst"]
        omitted_burst = set(spec.get("omit_burst") or ())

        def send(packet_id, body=b""):
            if lvd.packet_name(packet_id) not in omitted_burst:
                link.send(packet_id, body)

        link.send(lvd.PLAY_S2C_LOGIN, login_play_body(spec["login"]))
        send(lvd.PLAY_S2C_CHANGE_DIFFICULTY,
                  bytes([burst["difficulty"][0], burst["difficulty"][1]]))
        send(lvd.PLAY_S2C_PLAYER_ABILITIES,
                  bytes([burst["abilities"][0]])
                  + struct.pack(">ff", burst["abilities"][1],
                                burst["abilities"][2]))
        send(lvd.PLAY_S2C_SET_CARRIED_ITEM, bytes([burst["carried"]]))
        send(lvd.PLAY_S2C_UPDATE_RECIPES, update_recipes_body(burst))
        send(lvd.PLAY_S2C_ENTITY_EVENT,
                  struct.pack(">ib", spec["login"]["entity_id"],
                              burst["op_level_status"]))
        send(lvd.PLAY_S2C_COMMANDS, commands_body(burst["commands"]))
        send(lvd.PLAY_S2C_RECIPE_BOOK, recipe_book_body(burst["recipe_book"]))
        send(lvd.PLAY_S2C_PLAYER_POSITION,
                  struct.pack(">dddffB", 8.0, 70.0, 8.0, 0.0, 0.0,
                              burst["relative_flags"]) + lvd.vint(1))
        send(lvd.PLAY_S2C_SERVER_DATA,
                  b"\x08\x00\x0b" + b"mock server" + b"\x00")
        send(lvd.PLAY_S2C_PLAYER_INFO_UPDATE, b"\x3f\x00")
        send(lvd.PLAY_S2C_INITIALIZE_BORDER,
                  struct.pack(">dddd", 0.0, 0.0, 59999968.0, 59999968.0)
                  + lvd.varlong(0) + lvd.vint(29999984) + lvd.vint(5)
                  + lvd.vint(15))
        spawn = spec.get("spawn", (8, 70, 8))
        if spawn is not None:
            x, y, z = spawn
            packed = ((x & 0x3FFFFFF) << 38) | ((z & 0x3FFFFFF) << 12) | (y & 0xFFF)
            send(lvd.PLAY_S2C_SET_DEFAULT_SPAWN_POSITION,
                  struct.pack(">qf",
                              packed - (1 << 64) if packed >> 63 else packed,
                              0.0))
        send(lvd.PLAY_S2C_SET_TIME, struct.pack(">qq", 1200, 6000))
        send(lvd.PLAY_S2C_GAME_EVENT, b"\x0d" + struct.pack(">f", 0.5))
        send(lvd.PLAY_S2C_TICKING_STATE, struct.pack(">fB", 20.0, 0))
        send(lvd.PLAY_S2C_TICKING_STEP, lvd.vint(0))
        send(lvd.PLAY_S2C_SET_CHUNK_CACHE_CENTER,
                  lvd.vint(burst["cache_center"][0] & 0xFFFFFFFF)
                  + lvd.vint(burst["cache_center"][1] & 0xFFFFFFFF))
        send(lvd.PLAY_S2C_CONTAINER_SET_CONTENT,
                  container_body(burst["container"]))
        send(lvd.PLAY_S2C_SET_ENTITY_DATA,
                  bytes([spec["login"]["entity_id"]]) + burst["entity_data"])
        send(lvd.PLAY_S2C_UPDATE_ADVANCEMENTS,
                  advancements_body(burst["advancements"]))
        send(lvd.PLAY_S2C_SET_HEALTH,
                  struct.pack(">f", 20.0) + lvd.vint(20) + struct.pack(">f", 5.0))
        send(lvd.PLAY_S2C_SET_EXPERIENCE,
                  struct.pack(">f", 0.0) + lvd.vint(0) + lvd.vint(0))
        for entity in burst["entities"]:
            send(lvd.PLAY_S2C_ADD_ENTITY, add_entity_body(entity))
        send(lvd.PLAY_S2C_CHUNK_BATCH_START)
        for chunk in spec["chunks"]:
            send(lvd.PLAY_S2C_LEVEL_CHUNK_WITH_LIGHT, chunk_body(chunk))
        send(lvd.PLAY_S2C_CHUNK_BATCH_FINISHED, lvd.vint(len(spec["chunks"])))
        while True:
            try:
                packet_id, body = link.read(timeout=5.0)
            except socket.timeout:
                continue
            if packet_id == lvd.PLAY_C2S_CHAT_COMMAND:
                self._command(link, lvd.Reader(body).string())
            elif packet_id == lvd.PLAY_C2S_KEEP_ALIVE:
                continue
            elif packet_id == lvd.PLAY_C2S_ACCEPT_TELEPORTATION:
                continue

    def _command(self, link, text):
        spec = self.spec
        mute = spec.get("mute") or ()
        if "seed" in mute and text == "seed":
            return
        if "scoreboard" in mute and text.startswith("scoreboard"):
            return
        if text == "seed":
            link.send(lvd.PLAY_S2C_SYSTEM_CHAT,
                      system_chat_body(spec["seed_feedback"]))
        elif text.startswith("gamerule doDaylightCycle false"):
            link.send(lvd.PLAY_S2C_SYSTEM_CHAT,
                      system_chat_body(spec["gamerule_set"]))
        elif text.startswith("gamerule doDaylightCycle"):
            link.send(lvd.PLAY_S2C_SYSTEM_CHAT,
                      system_chat_body(spec["gamerule_query"]))
        elif text.startswith("scoreboard objectives setdisplay "):
            # Vanilla only emits objective/score packets for objectives bound
            # to a display slot, so the fixture answers on setdisplay like the
            # real server does — `objectives add` alone stays silent.
            objective = text.split()[-1]
            link.send(lvd.PLAY_S2C_SET_OBJECTIVE,
                      lvd.mc_string(objective) + b"\x00")
        elif text.startswith("scoreboard players set "):
            objective = text.split()[-2]
            link.send(lvd.PLAY_S2C_SET_SCORE,
                      lvd.mc_string(spec["scoreboard"]["owner"])
                      + lvd.mc_string(objective) + lvd.vint(7))


class Link:
    """One mock-side connection with the negotiated compression threshold."""

    def __init__(self, sock, compression):
        self.sock = sock
        self.compression = compression

    def read(self, timeout=10.0):
        return lvd.read_frame(self.sock, self.compression, timeout)

    def send(self, packet_id, body=b""):
        self.sock.sendall(lvd.frame_packet(lvd.vint(packet_id) + body,
                                          self.compression))


def mock_chunk(x, z, seed=0):
    """One fixture chunk: 24 decoded sections, light on two section lists."""
    return {"x": x, "z": z, "sections": default_sections(seed),
            "sky_sections": [0, 2], "block_sections": [],
            "empty_sky_sections": [22], "empty_block_sections": [22],
            "sky_nibble": 0x10 + seed, "block_nibble": 0x00,
            "block_entities": [(0, 64, 1)]}


def mock_spec(**overrides):
    """A complete protocol-767 fixture; `overrides` mutate one observation."""
    spec = {
        "protocol": lvd.PROTOCOL,
        "compression": None,
        "registries": [
            ("minecraft:test/dimension_type",
             [("minecraft:test_overworld", {"height": 384, "min_y": -64})]),
            ("minecraft:test/worldgen/biome",
             [("minecraft:test_plains", {"depth": 0.125}),
              ("minecraft:test_forest", {"depth": 0.25})]),
        ],
        "tags": [
            ("minecraft:test/worldgen/biome",
             [("minecraft:test_a", [0]), ("minecraft:test_b", [1])]),
        ],
        "feature_flags": ["minecraft:vanilla"],
        "known_packs": [("minecraft", "core", "1.21.1")],
        "login": {
            "entity_id": 41,
            "hardcore": 0,
            "dimensions": ["minecraft:test_overworld"],
            "max_players": 8,
            "view_distance": 6,
            "simulation_distance": 6,
            "reduced_debug": 0,
            "respawn_screen": 1,
            "is_debug": 0,
            "dim_type": 0,
            "dimension": "minecraft:test_overworld",
            "seed_hash": 12345,
            "gamemode": 1,
            "previous_gamemode": -1,
            "spawn_is_debug": 0,
            "is_flat": 0,
            "secure_chat": 0,
        },
        "chunks": [mock_chunk(0, 0, 0)],
        "burst": {
            "difficulty": (1, 0),
            "abilities": (0, 0.05, 0.1),
            "carried": 0,
            "recipe_count": 3,
            "op_level_status": 28,
            "commands": ["alpha", "beta", "gamma"],
            "recipe_book": {"action": 0, "settings": [0] * 8,
                            "recipes": [], "to_highlight": []},
            "relative_flags": 0,
            "cache_center": (0, 0),
            "container": {"window": 0, "state_id": 1, "slots": 46,
                          "carried": True},
            "entity_data": b"\x09\x03" + struct.pack(">f", 20.0)
                            + b"\x11\x00\x00\xff",
            "advancements": {
                "reset": True,
                "added": [("minecraft:test/a", None, [["c1"]], False),
                          ("minecraft:test/b", "minecraft:test/a", [["c2"]],
                           False)],
                "removed": [],
                "progress": {"minecraft:test/b": {"c2": True}},
            },
            "entities": [],
        },
        "seed_feedback": {"translate": "commands.seed.success",
                          "with": [{"text": "12345"}]},
        "gamerule_set": {"translate": "commands.gamerule.set",
                         "with": [{"text": "doDaylightCycle"},
                                  {"text": "false"}]},
        "gamerule_query": {"translate": "commands.gamerule.query",
                           "with": [{"text": "doDaylightCycle"},
                                    {"text": "false"}]},
        "scoreboard": {"owner": "DiffProbe"},
    }
    spec.update(overrides)
    return spec


def strip_frame(frame):
    """Split a framed packet into its inner bytes (the length prefix is a VarInt)."""
    reader = lvd.Reader(frame)
    reader.varint()
    return reader.take(reader.remaining())


def run_main(arguments):
    """Call the tool's main() in-process and capture (rc, stdout, stderr)."""
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = lvd.main([str(item) for item in arguments])
    return code, out.getvalue(), err.getvalue()


class ServerCase(unittest.TestCase):
    """Base: hermetic environment, temp repo root, no discovery leaks."""

    def setUp(self):
        self.env = mock.patch.dict(os.environ, {key: "" for key in DISCOVERY_ENV})
        self.env.start()
        self.addCleanup(self.env.stop)
        self.temp = tempfile.TemporaryDirectory(prefix="live-vanilla-diff-test-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

    def mock_server(self, spec):
        server = MockProtocolServer(spec)
        server.__enter__()
        self.addCleanup(server.close)
        return server

    # The probe's chunk radius and entity window are CLI knobs, so the fixture
    # runs with the smallest window that still exercises the collection code.
    PROBE_ARGS = ("--chunk-radius", "0", "--entity-listen", "0.1")

    def dual(self, reference_spec, candidate_spec, extra=()):
        reference = self.mock_server(reference_spec)
        candidate = self.mock_server(candidate_spec)
        return run_main(["--vanilla-endpoint", reference.endpoint_text,
                         "--megu-endpoint", candidate.endpoint_text,
                         "--repo-root", self.root,
                         "--probe-timeout", "4",
                         "--command-timeout", "4", *self.PROBE_ARGS, *extra])


# ---------------------------------------------------------------------------
# Codec layer
# ---------------------------------------------------------------------------


class VarIntTest(unittest.TestCase):
    def test_varint_byte_literals(self):
        cases = {
            0: b"\x00",
            1: b"\x01",
            2: b"\x02",
            127: b"\x7f",
            128: b"\x80\x01",
            255: b"\xff\x01",
            300: b"\xac\x02",
            25565: b"\xdd\xc7\x01",
            2097151: b"\xff\xff\x7f",
            2147483647: b"\xff\xff\xff\xff\x07",
        }
        for value, expected in cases.items():
            with self.subTest(value=value):
                self.assertEqual(lvd.vint(value), expected)
                self.assertEqual(lvd.Reader(expected).varint(), value)

    def test_negative_varint_is_two_complement_32(self):
        self.assertEqual(lvd.vint(-1), b"\xff\xff\xff\xff\x0f")
        self.assertEqual(lvd.Reader(b"\xff\xff\xff\xff\x0f").varint(), 0xFFFFFFFF)

    def test_varlong_roundtrip(self):
        for value in (0, 127, 128, 1 << 40, (1 << 63) - 1):
            with self.subTest(value=value):
                self.assertEqual(lvd.Reader(lvd.varlong(value)).varlong(), value)

    def test_oversized_varint_is_rejected(self):
        with self.assertRaises(lvd.WireError):
            lvd.Reader(b"\xff\xff\xff\xff\xff\x01").varint()

    def test_mc_string_is_length_prefixed_utf8(self):
        self.assertEqual(lvd.mc_string("en_us"), b"\x05en_us")
        self.assertEqual(lvd.Reader(b"\x05en_us").string(), "en_us")

    def test_boolean_rejects_non_binary_byte(self):
        self.assertTrue(lvd.Reader(b"\x01").boolean())
        self.assertFalse(lvd.Reader(b"\x00").boolean())
        with self.assertRaises(lvd.WireError):
            lvd.Reader(b"\x02").boolean()

    def test_count_rejects_out_of_range_length(self):
        with self.assertRaises(lvd.WireError):
            lvd.Reader(lvd.vint(64)).count(8)


class FramingTest(unittest.TestCase):
    def test_uncompressed_frame_literal(self):
        raw = b"\x00abc"
        self.assertEqual(lvd.frame_packet(raw, -1), b"\x04\x00abc")
        self.assertEqual(lvd.unframe_packet(b"\x00abc", -1), raw)

    def test_below_threshold_uses_zero_data_length(self):
        raw = b"\x00abc"
        frame = lvd.frame_packet(raw, 256)
        self.assertEqual(frame, b"\x05\x00\x00abc")
        self.assertEqual(lvd.unframe_packet(strip_frame(frame), 256), raw)

    def test_at_threshold_compresses(self):
        raw = b"\x00" + b"a" * 64
        frame = lvd.frame_packet(raw, 16)
        reader = lvd.Reader(frame)
        frame_length = reader.varint()
        inner = reader.take(reader.remaining())
        self.assertEqual(frame_length, len(inner))
        self.assertLess(len(inner), len(raw))  # the run of 'a' compresses
        self.assertEqual(lvd.Reader(inner).varint(), len(raw))
        self.assertEqual(lvd.unframe_packet(inner, 16), raw)

    def test_roundtrip_across_sizes(self):
        for threshold, size in ((16, 0), (16, 15), (16, 16), (16, 4096)):
            raw = b"\x01" + bytes(range(256)) * (size // 256) + b"x" * (size % 256)
            with self.subTest(threshold=threshold, size=size):
                frame = lvd.frame_packet(raw, threshold)
                self.assertEqual(
                    lvd.unframe_packet(strip_frame(frame), threshold), raw)

    def test_uncompressed_packet_above_threshold_is_rejected(self):
        with self.assertRaises(lvd.WireError):
            lvd.unframe_packet(b"\x00" + b"a" * 32, 16)

    def test_broken_zlib_stream_is_rejected(self):
        with self.assertRaises(lvd.WireError):
            lvd.unframe_packet(b"\x40" + b"not zlib at all", 16)

    def test_decompressed_length_mismatch_is_rejected(self):
        import zlib as _zlib
        payload = _zlib.compress(b"\x01" + b"a" * 32)
        with self.assertRaises(lvd.WireError):
            lvd.unframe_packet(lvd.vint(999) + payload, 16)


class NbtAndComponentTest(unittest.TestCase):
    def test_nbt_compound_roundtrip(self):
        body = root_compound([nbt_string("type", "minecraft:test"),
                              nbt_int("height", 384),
                              nbt_double("depth", 0.125),
                              nbt_compound("nested", [nbt_string("k", "v")]),
                              nbt_list("with", 10, [component_object(
                                  {"text": "a"}) + b"\x00"])])
        tag, value = lvd.read_nbt(lvd.Reader(body))
        self.assertEqual(tag, 10)
        self.assertEqual(value["type"], "minecraft:test")
        self.assertEqual(value["height"], 384)
        self.assertAlmostEqual(value["depth"], 0.125)
        self.assertEqual(value["nested"], {"k": "v"})
        self.assertEqual(value["with"], [{"text": "a"}])

    def test_nbt_rejects_truncated_payload(self):
        with self.assertRaises(lvd.WireError):
            lvd.read_nbt(lvd.Reader(b"\x08\x00\x10short"))

    def test_component_fingerprint_is_structural(self):
        self.assertEqual(lvd.component_text({"text": "hi"}), "text:hi")
        self.assertEqual(
            lvd.component_text({"translate": "commands.seed.success",
                                "with": [{"text": "12345"}]}),
            "translate:commands.seed.success(text:12345)")
        self.assertEqual(lvd.component_text([{"text": "a"}, {"text": "b"}]),
                         "[text:a,text:b]")
        self.assertEqual(lvd.component_text({"text": "a",
                                             "extra": [{"text": "b"}]}),
                         "text:a+text:b")


class ParserTest(unittest.TestCase):
    def test_registry_data_parses_ids_counts_and_nbt(self):
        body = registry_body("minecraft:test/registry",
                             [("minecraft:test_a", {"height": 384}),
                              ("minecraft:test_b", None)])
        parsed = lvd.parse_registry_data(body)
        self.assertEqual(parsed["registry"], "minecraft:test/registry")
        self.assertEqual(parsed["entry_count"], 2)
        self.assertEqual(parsed["entries"],
                         ["minecraft:test_a", "minecraft:test_b"])
        self.assertEqual(parsed["entries_with_data"], 1)
        self.assertEqual(parsed["trailing_bytes"], 0)

    def test_update_tags_parses_counts(self):
        parsed = lvd.parse_update_tags(tags_body(
            [("minecraft:test/block", [("minecraft:test_a", [0, 1]),
                                       ("minecraft:test_b", [2])]),
             ("minecraft:test/item", [("minecraft:test_c", [3])])]))
        self.assertEqual(parsed["registries"],
                         {"minecraft:test/block": 2, "minecraft:test/item": 1})
        self.assertEqual(parsed["total_tags"], 3)
        self.assertEqual(parsed["order"],
                         ["minecraft:test/block", "minecraft:test/item"])

    def test_login_play_parses_every_invariant(self):
        parsed = lvd.parse_login_play(login_play_body(mock_spec()["login"]))
        self.assertEqual(parsed["max_players"], 8)
        self.assertEqual(parsed["view_distance"], 6)
        self.assertEqual(parsed["simulation_distance"], 6)
        self.assertEqual(parsed["dimension"], "minecraft:test_overworld")
        self.assertEqual(parsed["dimension_names"], ["minecraft:test_overworld"])
        self.assertEqual(parsed["seed_hash"], 12345)
        self.assertEqual(parsed["gamemode"], 1)
        self.assertEqual(parsed["previous_gamemode"], -1)
        self.assertFalse(parsed["is_flat"])
        self.assertEqual(parsed["secure_chat"], False)
        self.assertEqual(parsed["trailing_bytes"], 0)

    def test_chunk_parses_position_and_light_masks(self):
        parsed = lvd.parse_level_chunk_with_light(
            chunk_body(mock_spec()["chunks"][0]))
        self.assertEqual(parsed["chunk_x"], 0)
        self.assertEqual(parsed["chunk_z"], 0)
        self.assertEqual(parsed["sky_light_bits"], 2)
        self.assertEqual(parsed["block_light_bits"], 0)
        self.assertEqual(parsed["sky_light_arrays"], 2)
        self.assertEqual(parsed["block_light_arrays"], 0)
        self.assertEqual(parsed["empty_sky_light_bits"], 1)
        self.assertTrue(parsed["lights_parsed"])
        self.assertEqual(parsed["trailing_bytes"], 0)
        self.assertEqual(parsed["section_trailing_bytes"], 0)
        self.assertEqual(len(parsed["state_sha"]), lvd.CHUNK_SECTIONS)
        self.assertEqual(len(parsed["biome_sha"]), lvd.CHUNK_SECTIONS)
        self.assertEqual(parsed["non_air"][0], 4096)
        self.assertEqual(parsed["block_entity_set"], [[0, 64, 1]])
        self.assertEqual(parsed["heightmap_keys"], [])

    def test_section_digest_is_palette_encoding_independent(self):
        """The same block layout in a different container encoding digests equal."""
        values = [1, 2, 3, 1] * 1024
        indirect = lvd.parse_level_chunk_with_light(chunk_body({
            **mock_chunk(0, 0), "sections": [(4096, paletted_indirect(values),
                                              paletted_single(1))]
            + default_sections(0)[1:]}))
        direct = lvd.parse_level_chunk_with_light(chunk_body({
            **mock_chunk(0, 0), "sections": [
                (4096, paletted_direct(values, bits=9), paletted_single(1))]
            + default_sections(0)[1:]}))
        self.assertEqual(indirect["state_sha"][0], direct["state_sha"][0])

    def test_registry_entry_payloads_are_digested_per_entry(self):
        parsed = lvd.parse_registry_data(registry_body(
            "minecraft:test/registry",
            [("minecraft:test_a", {"height": 384}),
             ("minecraft:test_b", {"height": 384}),
             ("minecraft:test_c", None)]))
        self.assertEqual(parsed["entries_with_data"], 2)
        self.assertEqual(parsed["entry_digests"][0], parsed["entry_digests"][1])
        self.assertIsNone(parsed["entry_digests"][2])
        self.assertEqual(len(parsed["payload_sha"]), 40)

    def test_registry_entry_digests_keep_the_nbt_tag(self):
        """A payload's NBT tag is the vanilla codec's type, so value equality
        is not payload equality: float 0.5 vs double 0.5 and int 18000 vs
        long 18000 both digest differently."""
        def payload(tag, body):
            return (lvd.mc_string("minecraft:test/registry") + lvd.vint(1)
                    + lvd.mc_string("minecraft:test_a") + b"\x01"
                    + root_compound([nbt_tag(tag, "ambient_light", body)]))

        as_float = lvd.parse_registry_data(payload(5, struct.pack(">f", 0.5)))
        as_double = lvd.parse_registry_data(payload(6, struct.pack(">d", 0.5)))
        as_int = lvd.parse_registry_data(payload(3, struct.pack(">i", 18000)))
        as_long = lvd.parse_registry_data(payload(4, struct.pack(">q", 18000)))
        self.assertNotEqual(as_float["entry_digests"],
                            as_double["entry_digests"])
        self.assertNotEqual(as_int["entry_digests"], as_long["entry_digests"])
        self.assertNotEqual(as_float["payload_sha"], as_double["payload_sha"])
        # The same tag with the same value still digests equal.
        again = lvd.parse_registry_data(payload(5, struct.pack(">f", 0.5)))
        self.assertEqual(as_float["payload_sha"], again["payload_sha"])

    def test_tag_contents_resolve_entry_ids_through_the_registry(self):
        parsed = lvd.parse_update_tags(
            tags_body([("minecraft:test/block",
                        [("minecraft:test_a", [0, 1])])]),
            {"minecraft:test/block": ["minecraft:one", "minecraft:two"]})
        self.assertEqual(parsed["contents"]["minecraft:test/block"]
                         ["minecraft:test_a"], ["minecraft:one", "minecraft:two"])
        self.assertEqual(parsed["unresolved_tags"], 0)
        unresolved = lvd.parse_update_tags(
            tags_body([("minecraft:test/block",
                        [("minecraft:test_a", [0])])]))
        self.assertEqual(unresolved["unresolved_tags"], 1)

    def test_commands_parses_root_children_and_digests_the_body(self):
        parsed = lvd.parse_commands(commands_body(["alpha", "beta"]))
        self.assertEqual(parsed["node_count"], 3)
        self.assertEqual(parsed["root_children"], ["alpha", "beta"])
        self.assertEqual(parsed["root_child_counts"], [0, 0])
        changed = lvd.parse_commands(commands_body(["alpha", "gamma"]))
        self.assertNotEqual(parsed["structure_sha"], changed["structure_sha"])

    def test_recipe_book_parses_the_page_flags_and_recipe_list(self):
        parsed = lvd.parse_recipe_book(recipe_book_body(
            {"action": 0, "settings": [1, 0, 0, 1, 0, 0, 0, 0],
             "recipes": ["minecraft:test"], "to_highlight": []}))
        self.assertEqual(parsed["action"], 0)
        self.assertEqual(parsed["settings"], [1, 0, 0, 1, 0, 0, 0, 0])
        self.assertEqual(parsed["recipes"], ["minecraft:test"])
        self.assertEqual(parsed["trailing_bytes"], 0)

    def test_container_set_content_reads_an_empty_inventory(self):
        parsed = lvd.parse_container_set_content(container_body(
            {"window": 0, "state_id": 1, "slots": 46, "carried": True}))
        self.assertEqual(parsed["window"], 0)
        self.assertEqual(parsed["state_id"], 1)
        self.assertEqual(parsed["slot_count"], 46)
        self.assertEqual(parsed["empty_slots"], 46)
        self.assertTrue(parsed["parsed"])
        self.assertEqual(parsed["trailing_bytes"], 0)

    def test_update_advancements_keys_entries_by_id(self):
        parsed = lvd.parse_update_advancements(advancements_body(
            mock_spec()["burst"]["advancements"]))
        self.assertTrue(parsed["reset"])
        self.assertEqual(parsed["added_count"], 2)
        self.assertEqual(sorted(parsed["added"]), ["minecraft:test/a",
                                                   "minecraft:test/b"])
        self.assertEqual(parsed["added"]["minecraft:test/b"]["parent"],
                         "minecraft:test/a")
        self.assertEqual(parsed["progress"]["minecraft:test/b"],
                         {"c2": True})
        self.assertFalse(parsed["opaque"])

    def test_set_entity_data_indexes_survive_a_value_walk(self):
        parsed = lvd.parse_set_entity_data(
            b"\x07" + mock_spec()["burst"]["entity_data"])
        self.assertEqual(parsed["entity_id"], 7)
        self.assertEqual(parsed["indexes"], [9, 17])
        self.assertTrue(parsed["complete"])

    def test_chunk_cache_center_sign_extends_its_varints(self):
        body = lvd.vint(5) + lvd.vint(-3 & 0xFFFFFFFF)
        self.assertEqual(lvd.parse_chunk_cache_center(body), {"x": 5, "z": -3})

    def test_system_chat_fingerprints_a_translatable_component(self):
        parsed = lvd.parse_system_chat(system_chat_body(
            {"translate": "commands.seed.success", "with": [{"text": "12345"}]}))
        self.assertEqual(lvd.component_text(parsed["component"]),
                         "translate:commands.seed.success(text:12345)")
        self.assertFalse(parsed["overlay"])


class ServerPropertiesTest(unittest.TestCase):
    def test_only_the_port_line_differs_between_the_two_servers(self):
        reference = lvd.server_properties(25565, 12345, "normal")
        candidate = lvd.server_properties(25599, 12345, "normal")
        differing = [(left, right) for left, right in
                     zip(reference.splitlines(), candidate.splitlines())
                     if left != right]
        self.assertEqual(differing, [("server-port=25565", "server-port=25599")])

    def test_world_shape_is_pinned_identical(self):
        body = lvd.server_properties(25565, 12345, "flat")
        self.assertIn("online-mode=false", body)
        self.assertIn("server-ip=127.0.0.1", body)
        self.assertIn("level-seed=12345", body)
        self.assertIn("level-type=minecraft\\:flat", body)

    def test_offline_uuid_is_stable_and_v3_shaped(self):
        raw = lvd.offline_uuid("DiffProbe")
        self.assertEqual(lvd.offline_uuid("DiffProbe"), raw)
        self.assertEqual(raw[6] >> 4, 3)
        self.assertIn("-", lvd.dashed_uuid(raw))
        self.assertEqual(len(lvd.dashed_uuid(raw)), 36)
        self.assertIn(lvd.dashed_uuid(raw), lvd.ops_json("DiffProbe"))


class OpsJsonTest(unittest.TestCase):
    """The ops.json body seeded into both server temp dirs."""

    def test_ops_json_pins_the_probe_offline_v3_uuid_at_level_4(self):
        # MD5("OfflinePlayer:DiffProbe") with the v3 version nibble and the
        # RFC 4122 variant bits — the exact identity both servers see when
        # the probe logs in with online-mode=false.
        self.assertEqual(lvd.dashed_uuid(lvd.offline_uuid("DiffProbe")),
                         "0f5250cd-5043-3823-aef8-eceffef3df80")
        self.assertEqual(
            lvd.ops_json("DiffProbe"),
            '[{"uuid": "0f5250cd-5043-3823-aef8-eceffef3df80", '
            '"name": "DiffProbe", "level": 4, '
            '"bypassesPlayerLimit": false}]')
        entries = json.loads(lvd.ops_json("DiffProbe"))
        self.assertEqual(len(entries), 1)
        self.assertEqual(entries[0]["name"], "DiffProbe")
        self.assertEqual(entries[0]["level"], 4)
        self.assertIs(entries[0]["bypassesPlayerLimit"], False)


class PathResolutionTest(ServerCase):
    """Launch inputs become absolute before any server boots in a temp dir."""

    def _chdir(self, path):
        previous = os.getcwd()
        os.chdir(path)
        self.addCleanup(os.chdir, previous)

    def _fake_binary(self, *parts):
        binary = self.root.joinpath(*parts)
        binary.parent.mkdir(parents=True, exist_ok=True)
        binary.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
        binary.chmod(0o755)
        return binary

    def test_relative_megu_bin_flag_resolves_against_invoking_cwd(self):
        binary = self._fake_binary("dist", "megu")
        self._chdir(self.root)
        resolved = lvd.resolve_megu_bin("dist/megu", self.root)
        self.assertTrue(resolved.is_absolute())
        self.assertEqual(resolved, binary.resolve())

    def test_relative_env_megu_bin_resolves_against_invoking_cwd(self):
        binary = self._fake_binary("envbin", "megu")
        self._chdir(self.root)
        with mock.patch.dict(os.environ,
                             {"MEGU_SERVER_BIN": "envbin/megu"}):
            resolved = lvd.resolve_megu_bin(None, self.root)
        self.assertTrue(resolved.is_absolute())
        self.assertEqual(resolved, binary.resolve())

    def test_relative_vanilla_jar_flag_resolves_against_invoking_cwd(self):
        jar = self._fake_binary("libs", "server.jar")
        self._chdir(self.root)
        resolved = lvd.resolve_vanilla_jar("libs/server.jar")
        self.assertTrue(resolved.is_absolute())
        self.assertEqual(resolved, jar.resolve())

    def test_main_resolves_relative_repo_root_for_discovery(self):
        target = self._fake_binary("target", "debug", "megu")
        self._chdir(self.root)
        code, out, _err = run_main(["--megu-only", "--dry-run",
                                    "--repo-root", ".", "--json"])
        self.assertEqual(code, lvd.EXIT_PASS)
        report = json.loads(out)
        self.assertEqual(report["status"], "PLAN")
        self.assertTrue(report["ready"])
        self.assertIn("megu: " + str(target.resolve()), report["plan"])

    def test_relative_megu_bin_flag_reaches_the_plan_as_absolute(self):
        binary = self._fake_binary("dist", "megu")
        self._chdir(self.root)
        code, out, _err = run_main(["--megu-only", "--dry-run",
                                    "--megu-bin", "dist/megu",
                                    "--repo-root", self.root, "--json"])
        self.assertEqual(code, lvd.EXIT_PASS)
        report = json.loads(out)
        self.assertTrue(report["ready"])
        self.assertIn("megu: " + str(binary.resolve()), report["plan"])

    def test_missing_binary_error_reports_the_resolved_path(self):
        self._chdir(self.root)
        code, _out, err = run_main(["--megu-bin", "dist/nope",
                                    "--repo-root", self.root])
        self.assertEqual(code, lvd.EXIT_MISSING)
        self.assertIn(str((self.root / "dist" / "nope").resolve()), err)


class SpawnPositionTest(unittest.TestCase):
    def test_packed_block_pos_sign_extends_every_axis(self):
        for x, y, z in [(0, 0, 0), (-1, -64, -1), (33554431, 2047, -33554432),
                        (88, 71, -40)]:
            packed = ((x & 0x3FFFFFF) << 38) | ((z & 0x3FFFFFF) << 12) | (y & 0xFFF)
            if packed >> 63:
                packed -= 1 << 64
            body = struct.pack(">qf", packed, 0.0)
            self.assertEqual(lvd.parse_spawn_position(body),
                             {"x": x, "y": y, "z": z, "angle": 0.0})

    def test_spawn_chunk_picks_the_chunk_holding_the_spawn(self):
        play = {"spawn_position": {"x": -20, "y": 64, "z": 40, "angle": 0.0},
                "chunks": [{"chunk_x": 0, "chunk_z": 0},
                           {"chunk_x": -2, "chunk_z": 2}]}
        self.assertEqual(lvd.spawn_chunk(play), {"chunk_x": -2, "chunk_z": 2})
        play["chunks"].pop()
        self.assertIsNone(lvd.spawn_chunk(play))


class BootDirTest(ServerCase):
    """boot_vanilla/boot_megu seed the same files into their temp dirs."""

    def _capture_boot(self, boot, *args, log_line=None, **kwargs):
        captured = {}

        class FakeProc:
            def poll(self):
                return None

            def wait(self, timeout=None):
                return 0

            def terminate(self):
                pass

            def kill(self):
                pass

        def fake_popen(cmd, **kwargs):
            root = Path(kwargs["cwd"])
            captured["ops.json"] = (root / "ops.json").read_text(
                encoding="utf-8")
            captured["server.properties"] = (root / "server.properties") \
                .read_text(encoding="utf-8")
            captured["cmd"] = cmd
            captured["env"] = kwargs.get("env")
            if log_line is not None:
                kwargs["stdout"].write(log_line)
                kwargs["stdout"].flush()
            return FakeProc()

        with mock.patch.object(lvd.subprocess, "Popen",
                               side_effect=fake_popen), \
                mock.patch.object(lvd, "wait_ready", return_value={}):
            with boot(*args, **kwargs):
                pass
        return captured

    @staticmethod
    def _without_port(body):
        return [line for line in body.splitlines()
                if not line.startswith("server-port=")]

    def test_both_servers_seed_identical_ops_json(self):
        vanilla = self._capture_boot(lvd.boot_vanilla, "/x/server.jar",
                                     7, "flat")
        megu = self._capture_boot(lvd.boot_megu, "/x/megu", self.root,
                                  7, "flat")
        self.assertEqual(vanilla["ops.json"], megu["ops.json"])
        self.assertEqual(json.loads(vanilla["ops.json"]),
                         json.loads(lvd.ops_json(lvd.PROBE_NAME)))
        self.assertEqual(self._without_port(vanilla["server.properties"]),
                         self._without_port(megu["server.properties"]))

    def test_megu_gets_the_reference_jar_and_must_report_vanilla_worldgen(self):
        megu = self._capture_boot(
            lvd.boot_megu, "/x/megu", self.root, 7, "normal",
            vanilla_jar="/x/server.jar",
            log_line=lvd.WORLDGEN_ACTIVE_MARKER + b" (seed 7)\n")
        self.assertEqual(megu["env"]["MEGU_VANILLA_JAR"], "/x/server.jar")
        with self.assertRaises(lvd.ProbeError):
            self._capture_boot(
                lvd.boot_megu, "/x/megu", self.root, 7, "normal",
                vanilla_jar="/x/server.jar",
                log_line=b"[wg] worldgen datapack missing - flat generator.\n")
        with self.assertRaises(lvd.ProbeError):
            self._capture_boot(
                lvd.boot_megu, "/x/megu", self.root, 7, "normal",
                vanilla_jar="/x/server.jar",
                log_line=b"[wg] overworld biome tree unavailable; using fallback\n"
                + lvd.WORLDGEN_ACTIVE_MARKER + b"\n")


# ---------------------------------------------------------------------------
# Live probe against a loopback Protocol 767 server
# ---------------------------------------------------------------------------


class LiveProbeTest(ServerCase):
    def probe(self, **overrides):
        server = self.mock_server(mock_spec(**overrides))
        observation = lvd.probe_observation(server.endpoint, "mock",
                                            timeout=4, command_timeout=4,
                                            chunk_radius=0, entity_listen=0.1)
        return server, observation

    def test_full_sequence_reconstructs_every_field(self):
        server, observation = self.probe()
        self.assertIsNone(observation["error"])
        self.assertEqual(observation["status"]["protocol"], lvd.PROTOCOL)
        self.assertEqual(observation["login"]["name"], "DiffProbe")
        self.assertEqual(observation["login"]["compression_threshold"], -1)

        configuration = observation["configuration"]
        self.assertEqual(
            configuration["registries"],
            {"minecraft:test/dimension_type": 1,
             "minecraft:test/worldgen/biome": 2})
        self.assertEqual(
            configuration["registry_entries"]["minecraft:test/worldgen/biome"],
            ["minecraft:test_plains", "minecraft:test_forest"])
        self.assertEqual(configuration["entries_with_data"],
                         {"minecraft:test/dimension_type": 1,
                          "minecraft:test/worldgen/biome": 2})
        self.assertEqual(configuration["tags"]["total_tags"], 2)
        self.assertEqual(configuration["known_packs_offered"],
                         [{"namespace": "minecraft", "id": "core",
                           "version": "1.21.1"}])
        self.assertEqual(configuration["known_packs_sent"], [])
        self.assertTrue(configuration["finished"])

        play = observation["play"]
        self.assertEqual(play["login"]["max_players"], 8)
        self.assertEqual(play["login"]["dimension"], "minecraft:test_overworld")
        self.assertEqual(play["chunk_count"], 1)
        self.assertEqual(play["chunks"][0]["sky_light_bits"], 2)
        self.assertEqual(play["chunks"][0]["block_light_bits"], 0)
        self.assertEqual(len(play["chunks"][0]["state_sha"]), 24)
        self.assertEqual(play["set_time"]["day_time"], 6000)
        self.assertEqual(play["game_event"]["event"], 0x0D)
        self.assertEqual(play["spawn_position"],
                         {"x": 8, "y": 70, "z": 8, "angle": 0.0})
        self.assertEqual(play["game_events"], [[0x0D, 0.5]])
        self.assertEqual(play["chunk_batch"], {"start": 1, "finished": 1})
        self.assertEqual(play["entity_events"], [{"entity_id": 41,
                                                  "status": 28}])
        self.assertEqual(play["entity_metadata"], {"41": [9, 17]})
        fields = play["burst"]["fields"]
        self.assertEqual(fields["change_difficulty"],
                         {"difficulty": 1, "locked": False})
        self.assertEqual(fields["commands"]["root_children"],
                         ["alpha", "beta", "gamma"])
        self.assertEqual(fields["recipe"]["recipe_count"], 0)
        self.assertEqual(fields["container_set_content"]["slot_count"], 46)
        self.assertEqual(fields["update_advancements"]["added_count"], 2)
        self.assertEqual(fields["update_recipes"]["recipe_count"], 3)
        self.assertEqual(fields["set_carried_item"], {"slot": 0})
        self.assertEqual(fields["server_data"]["motd"], "text:mock server")
        self.assertEqual(fields["initialize_border"]["portal_boundary"],
                         29999984)
        self.assertEqual(play["burst"]["names"][0], "login")
        self.assertEqual(play["burst"]["order"][0], lvd.PLAY_S2C_LOGIN)
        self.assertEqual(play["burst"]["order"][-1],
                         lvd.PLAY_S2C_LEVEL_CHUNK_WITH_LIGHT)

        commands = observation["commands"]
        self.assertEqual(commands["seed"],
                         "translate:commands.seed.success(text:12345)")
        self.assertEqual(commands["gamerule_set"],
                         "translate:commands.gamerule.set"
                         "(text:doDaylightCycle,text:false)")
        self.assertEqual(commands["scoreboard"],
                         {"objective": "difficulty_probe", "mode": 0,
                          "owner": "DiffProbe", "value": 7})
        self.assertEqual(server.problems, [])
        self.assertGreaterEqual(server.sessions, 2)  # status ping + login

    def test_compressed_session_frames_both_directions(self):
        server, observation = self.probe(compression=64)
        self.assertIsNone(observation["error"])
        self.assertEqual(observation["login"]["compression_threshold"], 64)
        self.assertEqual(observation["configuration"]["registries"]
                         ["minecraft:test/worldgen/biome"], 2)
        self.assertEqual(observation["play"]["chunk_count"], 1)
        self.assertEqual(observation["commands"]["scoreboard"]["value"], 7)
        self.assertEqual(server.problems, [])

    def test_probe_records_a_connection_failure_instead_of_raising(self):
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        observation = lvd.probe_observation(("127.0.0.1", port), "dead",
                                           timeout=0.5, command_timeout=0.5)
        self.assertIsNotNone(observation["error"])
        self.assertIsNone(observation["login"])

    def test_status_probe_reads_the_pinned_protocol(self):
        server = self.mock_server(mock_spec())
        status = lvd.status_probe(server.endpoint, timeout=5)
        self.assertEqual(status["protocol"], lvd.PROTOCOL)
        self.assertEqual(status["version"], "1.21.1")


# ---------------------------------------------------------------------------
# Differential layer
# ---------------------------------------------------------------------------


class DifferentialTest(ServerCase):
    def test_identical_servers_pass(self):
        code, out, err = self.dual(mock_spec(), mock_spec())
        self.assertEqual(err, "")
        self.assertIn("RESULT: PASS", out)
        self.assertEqual(code, lvd.EXIT_PASS)

    def test_identical_servers_pass_in_json(self):
        code, out, _err = self.dual(mock_spec(), mock_spec(), extra=("--json",))
        self.assertEqual(code, lvd.EXIT_PASS)
        report = json.loads(out)
        self.assertEqual(report["schema"], lvd.SCHEMA)
        self.assertEqual(report["status"], "PASS")
        self.assertEqual(report["diffs"], [])
        self.assertGreater(report["invariants"], 20)
        self.assertIn("vanilla", report["observations"])
        self.assertIn("megu", report["observations"])
        self.assertEqual(report["seed"], lvd.DEFAULT_SEED)

    def test_one_missing_registry_entry_fails_with_a_field_diff(self):
        broken = mock_spec(registries=[
            ("minecraft:test/dimension_type",
             [("minecraft:test_overworld", {"height": 384, "min_y": -64})]),
            ("minecraft:test/worldgen/biome",
             [("minecraft:test_plains", {"depth": 0.125})]),
        ])
        code, out, _err = self.dual(mock_spec(), broken, extra=("--json",))
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        self.assertEqual(report["status"], "DIFF")
        rows = [row for row in report["diffs"]
                if row["field"] == "minecraft:test/worldgen/biome.entries"]
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["reference"], ["minecraft:test_forest"])
        self.assertEqual(rows[0]["candidate"], [])
        self.assertEqual(rows[0]["reason"], "entry set differs")

    def test_entry_count_mismatch_is_reported_separately(self):
        broken = mock_spec(registries=[
            ("minecraft:test/dimension_type",
             [("minecraft:test_overworld", {"height": 384, "min_y": -64})]),
            ("minecraft:test/worldgen/biome",
             [("minecraft:test_plains", {"depth": 0.125}),
              ("minecraft:test_forest", {"depth": 0.25}),
              ("minecraft:test_desert", {"depth": 0.3})]),
        ])
        code, out, _err = self.dual(mock_spec(), broken, extra=("--json",))
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        counts = [row for row in report["diffs"]
                  if row["field"] == "minecraft:test/worldgen/biome.entry_count"]
        self.assertEqual(len(counts), 1)
        self.assertEqual((counts[0]["reference"], counts[0]["candidate"]), (2, 3))

    def test_wrong_play_is_flat_flag_fails(self):
        login = dict(mock_spec()["login"], is_flat=1)
        broken = mock_spec(login=login)
        code, out, _err = self.dual(mock_spec(), broken, extra=("--json",))
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        rows = [row for row in report["diffs"]
                if row["field"] == "is_flat" and row["section"] == "play.login"]
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["reference"], False)
        self.assertEqual(rows[0]["candidate"], True)
        self.assertIn("is_flat", out)

    def test_missing_update_tags_fails_closed(self):
        broken = mock_spec(omit=("update_tags",))
        code, out, _err = self.dual(mock_spec(), broken, extra=("--json",))
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        rows = [row for row in report["diffs"] if row["field"] == "tag_total"]
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["reference"], 2)
        self.assertIsNone(rows[0]["candidate"])
        self.assertIn("not observed", rows[0]["reason"])

    def test_registry_data_missing_on_both_servers_is_still_a_failure(self):
        omitted = mock_spec(omit=("registry_data",))
        code, out, _err = self.dual(omitted, omitted, extra=("--json",))
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        rows = [row for row in report["diffs"] if row["field"] == "registry_count"]
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["reason"], "not observed by either server")

    def test_status_protocol_mismatch_fails(self):
        broken = mock_spec(protocol=766)
        code, out, _err = self.dual(mock_spec(), broken, extra=("--json",))
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        rows = [row for row in report["diffs"] if row["field"] == "protocol"]
        self.assertEqual(len(rows), 1)
        self.assertEqual((rows[0]["reference"], rows[0]["candidate"]),
                         (lvd.PROTOCOL, 766))

    def test_missing_command_answer_fails_closed(self):
        broken = mock_spec(seed_feedback={"text": "not a seed message"})
        code, out, _err = self.dual(mock_spec(), broken,
                                    extra=("--json", "--command-timeout", "1"))
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        rows = [row for row in report["diffs"] if row["field"] == "seed"]
        self.assertEqual(len(rows), 1)
        self.assertIsNone(rows[0]["candidate"])

    def test_tag_entry_set_difference_is_reported_per_registry(self):
        broken = mock_spec(tags=[
            ("minecraft:test/worldgen/biome", [("minecraft:test_a", [0])])])
        code, out, _err = self.dual(mock_spec(), broken, extra=("--json",))
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        rows = [row for row in report["diffs"]
                if row["field"] == "minecraft:test/worldgen/biome.tag_contents"]
        self.assertEqual(len(rows), 1)
        self.assertTrue(rows[0]["reason"].startswith("tag entry sets differ"))
        self.assertEqual(rows[0]["reference"]["differing"], 1)
        self.assertEqual(rows[0]["reference"]["examples"][0]["tag"],
                         "minecraft:test_b")
        self.assertEqual(rows[0]["reference"]["examples"][0]["missing"],
                         ["minecraft:test_forest"])
        self.assertEqual(rows[0]["reference"]["examples"][0]["extra"], [])

    def test_registry_entry_payload_difference_names_the_entries(self):
        broken = mock_spec(registries=[
            ("minecraft:test/dimension_type",
             [("minecraft:test_overworld", {"height": 256, "min_y": -64})]),
            ("minecraft:test/worldgen/biome",
             [("minecraft:test_plains", {"depth": 0.125}),
              ("minecraft:test_forest", {"depth": 0.25})]),
        ])
        code, out, _err = self.dual(mock_spec(), broken, extra=("--json",))
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        rows = [row for row in report["diffs"]
                if row["field"] == "minecraft:test/dimension_type.entry_payloads"]
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["reference"]["differing"],
                         {"minecraft:test_overworld":
                          rows[0]["reference"]["differing"][
                              "minecraft:test_overworld"]})
        self.assertIn("minecraft:test_overworld", rows[0]["candidate"]["differing"])
        biome_rows = [row for row in report["diffs"]
                      if row["field"] == "minecraft:test/worldgen/biome.entry_payloads"]
        self.assertEqual(biome_rows, [])

    def test_registry_payload_row_names_the_changed_keys(self):
        broken = mock_spec(registries=[
            ("minecraft:test/dimension_type",
             [("minecraft:test_overworld", {"height": 256, "min_y": -64})]),
            ("minecraft:test/worldgen/biome",
             [("minecraft:test_plains", {"depth": 0.125}),
              ("minecraft:test_forest", {"depth": 0.25})]),
        ])
        code, out, _err = self.dual(mock_spec(), broken, extra=("--json",))
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        row = next(row for row in report["diffs"]
                   if row["field"]
                   == "minecraft:test/dimension_type.entry_payloads")
        self.assertEqual(row["reference"]["differing"],
                         {"minecraft:test_overworld": ["height"]})
        self.assertEqual(row["candidate"]["differing"],
                         {"minecraft:test_overworld": ["height"]})

    def test_tag_entry_names_come_from_the_pinned_registry_tables(self):
        """Block/item/entity_type tags resolve via data_v767.rs, not a table."""
        names = lvd.tag_entry_names()
        self.assertIn("minecraft:block", names)
        self.assertEqual(names["minecraft:block"][0], "minecraft:air")
        items = names["minecraft:item"]
        self.assertEqual(len(items), len(set(items)))
        # The table is read from the repo, so a repo without it degrades to
        # index labels instead of guessing names.
        self.assertEqual(lvd.tag_entry_names(str(self.root)), {})

    def test_feature_flags_difference_is_reported(self):
        broken = mock_spec(feature_flags=["minecraft:vanilla", "minecraft:test"])
        code, out, _err = self.dual(mock_spec(), broken, extra=("--json",))
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        rows = [row for row in report["diffs"]
                if row["field"] == "feature_flags"]
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["candidate"],
                         ["minecraft:vanilla", "minecraft:test"])

    def test_burst_order_difference_is_reported_separately(self):
        broken = mock_spec(omit_burst=("set_carried_item",))
        code, out, _err = self.dual(mock_spec(), broken, extra=("--json",))
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        order = [row for row in report["diffs"] if row["field"] == "order"]
        self.assertEqual(len(order), 1)
        self.assertIn("burst order differs", order[0]["reason"])
        missing = [row for row in report["diffs"]
                   if row["field"] == "set_carried_item"]
        self.assertEqual(len(missing), 1)
        self.assertIsNone(missing[0]["candidate"])
        self.assertIn("not observed", missing[0]["reason"])

    def test_missing_packet_is_named_in_the_packet_set_row(self):
        broken = mock_spec(omit_burst=("commands",))
        code, out, _err = self.dual(mock_spec(), broken, extra=("--json",))
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        rows = [row for row in report["diffs"] if row["field"] == "packets"]
        self.assertEqual(len(rows), 1)
        self.assertIn("commands", rows[0]["reference"])
        self.assertEqual(rows[0]["candidate"], [])
        self.assertIn("burst", rows[0]["reason"])

    def test_container_content_difference_is_reported(self):
        broken = mock_spec()
        broken["burst"] = dict(broken["burst"],
                               container={"window": 0, "state_id": 1,
                                          "slots": 45, "carried": True})
        code, out, _err = self.dual(mock_spec(), broken, extra=("--json",))
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        rows = [row for row in report["diffs"]
                if row["field"] == "container_set_content"]
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["reference"]["slot_count"], 46)
        self.assertEqual(rows[0]["candidate"]["slot_count"], 45)

    def test_update_recipes_count_difference_is_reported(self):
        broken = mock_spec()
        broken["burst"] = dict(broken["burst"], recipe_count=4)
        code, out, _err = self.dual(mock_spec(), broken, extra=("--json",))
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        rows = [row for row in report["diffs"] if row["field"] == "update_recipes"]
        self.assertEqual(len(rows), 1)
        self.assertEqual((rows[0]["reference"]["recipe_count"],
                          rows[0]["candidate"]["recipe_count"]), (3, 4))

    def test_advancement_entry_difference_is_reported_by_id(self):
        broken = mock_spec()
        advancements = json.loads(json.dumps(broken["burst"]["advancements"]))
        advancements["progress"] = {"minecraft:test/b": {"c2": False}}
        broken["burst"] = dict(broken["burst"], advancements=advancements)
        code, out, _err = self.dual(mock_spec(), broken, extra=("--json",))
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        rows = [row for row in report["diffs"]
                if row["field"] == "update_advancements"]
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["candidate"]["progress"],
                         {"minecraft:test/b": {"c2": False}})

    def test_entity_event_status_ignores_mob_events(self):
        """Only the joining player's 0x1f status is the op-level invariant."""
        reference = {"play": {"login": {"entity_id": 11}, "entity_events": [
            {"entity_id": 11, "status": 28}, {"entity_id": 21, "status": 19}]}}
        candidate = {"play": {"login": {"entity_id": 99}, "entity_events": [
            {"entity_id": 99, "status": 28}, {"entity_id": 5, "status": 19}]}}
        diff = lvd.diff_observations(reference, candidate)
        self.assertEqual([row for row in diff.rows
                          if row["field"] == "entity_event_status"], [])

    def test_entity_event_status_reports_an_extra_self_status(self):
        reference = {"play": {"login": {"entity_id": 11}, "entity_events": [
            {"entity_id": 11, "status": 28}]}}
        candidate = {"play": {"login": {"entity_id": 11}, "entity_events": [
            {"entity_id": 11, "status": 23},
            {"entity_id": 11, "status": 28}]}}
        diff = lvd.diff_observations(reference, candidate)
        rows = [row for row in diff.rows
                if row["field"] == "entity_event_status"]
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["reference"], [28])
        self.assertEqual(rows[0]["candidate"], [23, 28])

    def test_entity_metadata_index_difference_is_reported(self):
        broken = mock_spec()
        broken["burst"] = dict(
            broken["burst"],
            entity_data=b"\x11\x00\x00\xff")   # index 9 (health) dropped
        code, out, _err = self.dual(mock_spec(), broken, extra=("--json",))
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        rows = [row for row in report["diffs"]
                if row["field"] == "metadata_indexes"]
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["reference"], {"self": [9, 17]})
        self.assertEqual(rows[0]["candidate"], {"self": [17]})

    def test_extra_add_entity_is_reported_as_a_set_difference(self):
        broken = mock_spec()
        broken["burst"] = dict(broken["burst"], entities=[(7, 8.0, 70.0, 8.0,
                                                          0, 0, 0)])
        code, out, _err = self.dual(mock_spec(), broken, extra=("--json",))
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        rows = [row for row in report["diffs"] if row["field"] == "add_entity"]
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["reference"], [])
        self.assertEqual(rows[0]["candidate"], [[7, 8.0, 70.0, 8.0, 0, 0, 0]])

    def test_optional_packet_passes_when_absent_on_both(self):
        """A packet vanilla only sends on change is not required on both sides."""
        reference = {"play": {"burst": {"fields": {}}}}
        candidate = {"play": {"burst": {"fields": {}}}}
        diff = lvd.diff_observations(reference, candidate)
        self.assertEqual([row for row in diff.rows
                          if row["field"] in lvd.OPTIONAL_BURST], [])

    def test_optional_packet_present_on_one_side_is_reported(self):
        reference = {"play": {"burst": {"fields": {}}}}
        candidate = {"play": {"burst": {"fields": {
            "tab_list": {"header": "text:x"}}}}}
        diff = lvd.diff_observations(reference, candidate)
        rows = [row for row in diff.rows if row["field"] == "tab_list"]
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["reason"],
                         "not observed on the reference server")

    def test_randomized_cache_center_values_do_not_fail(self):
        broken = mock_spec()
        broken["burst"] = dict(broken["burst"], cache_center=(9, -4))
        code, out, _err = self.dual(mock_spec(), broken, extra=("--json",))
        self.assertEqual(code, lvd.EXIT_PASS, out)
        report = json.loads(out)
        self.assertEqual(report["diffs"], [])

    def test_chunk_section_digest_difference_is_summarized(self):
        broken = mock_spec(chunks=[mock_chunk(0, 0, 3)])
        code, out, _err = self.dual(mock_spec(), broken, extra=("--json",))
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        rows = [row for row in report["diffs"] if row["field"] == "block_states"]
        self.assertEqual(len(rows), 1)
        # Section 0 is the same in both fixtures: only the seeded sections move.
        self.assertEqual(rows[0]["reference"]["differing"], 23)
        self.assertEqual(rows[0]["reference"]["compared"], 1)
        self.assertEqual(rows[0]["reference"]["example"]["chunk"], [0, 0])

    def test_chunk_light_digest_difference_is_summarized(self):
        chunk = mock_chunk(0, 0)
        chunk["sky_nibble"] = 0x77
        code, out, _err = self.dual(mock_spec(), mock_spec(chunks=[chunk]),
                                    extra=("--json",))
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        rows = [row for row in report["diffs"] if row["field"] == "light_sky"]
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["reference"]["differing"], 1)

    def test_chunk_set_difference_is_reported(self):
        # Radius 1 puts the candidate's (1, 0) chunk inside the compared area.
        code, out, _err = self.dual(
            mock_spec(), mock_spec(chunks=[mock_chunk(1, 0)]),
            extra=("--json", "--chunk-radius", "1", "--entity-listen", "0.1"))
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        rows = [row for row in report["diffs"] if row["field"] == "positions"]
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["reference"], [[0, 0]])
        self.assertEqual(rows[0]["candidate"], [[1, 0]])

    def test_block_entity_difference_is_reported(self):
        chunk = mock_chunk(0, 0)
        chunk["block_entities"] = [(0, 64, 1), (1, 64, 1)]
        code, out, _err = self.dual(mock_spec(), mock_spec(chunks=[chunk]),
                                    extra=("--json",))
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        # The spawn chunk's own 0x27 summary compares the count, and the
        # radius-wide category compares the (position, type) sets.
        rows = [row for row in report["diffs"]
                if row["field"] == "block_entities"
                and row["section"] == "play.chunks"]
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["reference"]["example"]["value"], [[0, 64, 1]])
        self.assertEqual(rows[0]["candidate"]["example"]["value"],
                         [[0, 64, 1], [1, 64, 1]])
        rows = [row for row in report["diffs"]
                if row["field"] == "block_entities"
                and row["section"] == "play.chunks"]
        self.assertEqual(len(rows), 1)

    def test_probe_error_is_reported_not_hidden(self):
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        code, out, _err = run_main(
            ["--vanilla-endpoint", "127.0.0.1:" + str(port),
             "--megu-endpoint", self.mock_server(mock_spec()).endpoint_text,
             "--repo-root", self.root, "--probe-timeout", "0.5",
             "--command-timeout", "0.5"])
        self.assertEqual(code, lvd.EXIT_DIFF)
        self.assertIn("PROBE ERROR [vanilla]", out)
        self.assertIn("RESULT: DIFF", out)


# ---------------------------------------------------------------------------
# --megu-only: pinned 1.21.1 structure, no vanilla jar
# ---------------------------------------------------------------------------


class MeguOnlyTest(ServerCase):
    def test_complete_fixture_satisfies_every_expectation(self):
        server = self.mock_server(mock_spec())
        code, out, err = run_main(["--megu-only", "--megu-endpoint",
                                   server.endpoint_text, "--repo-root",
                                   self.root, "--probe-timeout", "5",
                                   "--command-timeout", "5", "--json"])
        self.assertEqual(err, "")
        self.assertEqual(code, lvd.EXIT_PASS)
        report = json.loads(out)
        self.assertEqual(report["status"], "PASS")
        self.assertTrue(report["expectations"])
        failed = [item for item in report["expectations"] if not item["ok"]]
        self.assertEqual(failed, [])
        names = {item["name"] for item in report["expectations"]}
        for expected in ("status.protocol", "configuration.registry_ids",
                         "play.chunk", "commands.scoreboard"):
            self.assertIn(expected, names)

    def test_missing_known_packs_fails_the_expectation(self):
        spec = mock_spec()
        del spec["known_packs"]
        server = self.mock_server(spec)
        code, out, _err = run_main(["--megu-only", "--megu-endpoint",
                                    server.endpoint_text, "--repo-root",
                                    self.root, "--probe-timeout", "5",
                                    "--command-timeout", "5", "--json"])
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        failed = {item["name"] for item in report["expectations"]
                  if not item["ok"]}
        self.assertEqual(failed, {"configuration.known_packs"})

    def test_missing_scoreboard_answer_fails_the_expectation(self):
        server = self.mock_server(mock_spec(mute=("seed", "scoreboard")))
        code, out, _err = run_main(["--megu-only", "--megu-endpoint",
                                    server.endpoint_text, "--repo-root",
                                    self.root, "--probe-timeout", "5",
                                    "--command-timeout", "1", "--json"])
        self.assertEqual(code, lvd.EXIT_DIFF)
        report = json.loads(out)
        failed = {item["name"] for item in report["expectations"]
                  if not item["ok"]}
        self.assertEqual(failed, {"commands.seed", "commands.scoreboard"})


# ---------------------------------------------------------------------------
# Fail-closed inputs, dry run, and the script entry point
# ---------------------------------------------------------------------------


class FailClosedTest(ServerCase):
    def test_missing_vanilla_server_jar_exits_4(self):
        server = self.mock_server(mock_spec())
        code, out, err = run_main(["--vanilla-server-jar",
                                   str(self.root / "absent-server.jar"),
                                   "--megu-endpoint", server.endpoint_text,
                                   "--repo-root", self.root])
        self.assertEqual(code, lvd.EXIT_MISSING)
        self.assertEqual(out, "")
        self.assertIn("absent-server.jar", err)
        self.assertIn("--allow-missing", err)

    def test_missing_megu_binary_exits_4(self):
        server = self.mock_server(mock_spec())
        code, _out, err = run_main(["--megu-bin", str(self.root / "absent-megu"),
                                    "--vanilla-endpoint", server.endpoint_text,
                                    "--repo-root", self.root])
        self.assertEqual(code, lvd.EXIT_MISSING)
        self.assertIn("absent-megu", err)

    def test_discovery_finds_nothing_and_fails_closed(self):
        code, _out, err = run_main(["--repo-root", self.root])
        self.assertEqual(code, lvd.EXIT_MISSING)
        self.assertIn("megu server binary not found", err)

    def test_unreadable_jar_path_exits_4_with_the_path(self):
        jar = self.root / "not-a-file.jar"
        jar.mkdir()
        code, _out, err = run_main(["--vanilla-server-jar", str(jar),
                                    "--megu-endpoint",
                                    self.mock_server(mock_spec()).endpoint_text,
                                    "--repo-root", self.root])
        self.assertEqual(code, lvd.EXIT_MISSING)
        self.assertIn("not-a-file.jar", err)

    def test_allow_missing_reports_an_explicit_skip(self):
        code, out, _err = run_main(["--vanilla-server-jar",
                                    str(self.root / "absent-server.jar"),
                                    "--megu-bin", str(self.root / "absent-megu"),
                                    "--repo-root", self.root,
                                    "--allow-missing", "--json"])
        self.assertEqual(code, lvd.EXIT_PASS)
        report = json.loads(out)
        self.assertEqual(report["status"], "SKIP")
        self.assertTrue(report["missing"])
        self.assertEqual(report["observations"], {})
        code, out, _err = run_main(["--vanilla-server-jar",
                                    str(self.root / "absent-server.jar"),
                                    "--megu-bin", str(self.root / "absent-megu"),
                                    "--repo-root", self.root, "--allow-missing"])
        self.assertEqual(code, lvd.EXIT_PASS)
        self.assertIn("RESULT: SKIP", out)
        self.assertIn("NOT VERIFIED", out)

    def test_dry_run_plans_without_booting(self):
        server = self.mock_server(mock_spec())
        code, out, err = run_main(["--dry-run", "--megu-endpoint",
                                   server.endpoint_text, "--vanilla-endpoint",
                                   "127.0.0.1:1", "--repo-root", self.root])
        self.assertEqual(err, "")
        self.assertEqual(code, lvd.EXIT_PASS)
        self.assertIn("RESULT: PLAN  ready=True", out)
        self.assertIn("launch plan:", out)
        self.assertIn("level-seed=12345", out)
        self.assertIn("megu: attach " + server.endpoint_text, out)
        self.assertEqual(server.sessions, 0)

    def test_dry_run_missing_input_fails_closed(self):
        code, out, _err = run_main(["--dry-run", "--repo-root", self.root])
        self.assertEqual(code, lvd.EXIT_MISSING)
        self.assertIn("RESULT: PLAN  ready=False", out)

    def test_megu_only_rejects_a_vanilla_endpoint(self):
        code, _out, err = run_main(["--megu-only", "--vanilla-endpoint",
                                    "127.0.0.1:1"])
        self.assertEqual(code, lvd.EXIT_ERROR)
        self.assertIn("--megu-only", err)


class ScriptEntryPointTest(ServerCase):
    def test_script_runs_against_a_loopback_server(self):
        server = self.mock_server(mock_spec())
        env = {key: value for key, value in os.environ.items()
               if key not in DISCOVERY_ENV}
        result = subprocess.run(
            [sys.executable, str(TOOL), "--megu-only", "--megu-endpoint",
             server.endpoint_text, "--repo-root", str(self.root),
             "--probe-timeout", "5", "--command-timeout", "5", "--json"],
            capture_output=True, text=True, timeout=120, env=env, check=False)
        self.assertEqual(result.returncode, lvd.EXIT_PASS, result.stderr)
        report = json.loads(result.stdout)
        self.assertEqual(report["status"], "PASS")
        self.assertEqual(report["mode"], "megu-only")

    def test_script_exits_4_when_the_jar_is_absent(self):
        env = {key: value for key, value in os.environ.items()
               if key not in DISCOVERY_ENV}
        result = subprocess.run(
            [sys.executable, str(TOOL), "--vanilla-server-jar",
             str(self.root / "absent.jar"), "--megu-bin",
             str(self.root / "absent-megu"), "--repo-root", str(self.root)],
            capture_output=True, text=True, timeout=120, env=env, check=False)
        self.assertEqual(result.returncode, lvd.EXIT_MISSING)
        self.assertIn("MISSING prerequisites", result.stderr)


if __name__ == "__main__":
    unittest.main(verbosity=2)
