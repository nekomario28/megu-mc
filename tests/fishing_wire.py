#!/usr/bin/env python3
"""Live protocol-767 cast/reel check for the fishing rod."""
import json
import math
import os
from pathlib import Path
import struct
import sys
import time

from protocol767 import (Client, ContractFailure, Reader, local_server,
                         position, require, string, vint)

ROOT = Path(__file__).resolve().parents[1]
BOBBER_ENTITY_TYPE = 129
FISH_ITEMS = {935, 936, 937, 938}


def air_click(sequence, hand=0):
    """Protocol-767 block_place air-use sentinel for a held item."""
    return (vint(hand) + position(-1, 255, -1) + vint(0xFFFFFFFF)
            + struct.pack(">fff?", 0.5, 0.5, 0.5, False) + b"\x00"
            + vint(sequence))


def spawned_entity(body):
    """Return (entity id, type id, x, y, z) from an add-entity packet."""
    reader = Reader(body)
    entity_id = reader.varint()
    reader.take(16)  # UUID
    entity_type = reader.varint()
    x, y, z = (reader.number(">d"), reader.number(">d"), reader.number(">d"))
    reader.take(3)   # pitch/yaw/head yaw
    reader.varint()  # object data
    reader.take(6)   # velocity
    require(reader.pos == len(body), "spawn-entity-complete")
    return entity_id, entity_type, x, y, z


def slot_item(body):
    """Read the item id from a nonempty clientbound Set Slot packet."""
    reader = Reader(body)
    reader.number("B")  # window id
    reader.varint()      # state id
    slot = reader.number(">h")
    count = reader.varint()
    if count == 0:
        return slot, None
    return slot, reader.varint()


class FishingClient(Client):
    def __init__(self, game, name="FishingWire"):
        super().__init__(game, name)
        self.entity_id = None
        self.entities = {}
        self.slot_items = []
        self.sound_events = []
        self.particle_events = []
        self.entity_positions = {}

    def read(self, timeout):
        packet, body = super().read(timeout)
        if self.phase != "play":
            return packet, body
        if packet == 0x2B:
            self.entity_id = struct.unpack(">i", body[:4])[0]
        elif packet == 0x01:
            entity_id, entity_type, x, y, z = spawned_entity(body)
            self.entities[entity_id] = entity_type
            self.entity_positions.setdefault(entity_id, []).append((x, y, z))
        elif packet == 0x15:
            self.slot_items.append(slot_item(body))
        elif packet in (0x2E, 0x2F):
            # entity_position(_and_rotation): the wire layer rewrites absolute
            # 0x70 teleports into i16/4096 relative moves like vanilla
            # ServerEntity#sendChanges. Accumulate onto the last position.
            reader = Reader(body)
            eid = reader.varint()
            dx, dy, dz = (reader.number(">h") / 4096.0,
                          reader.number(">h") / 4096.0,
                          reader.number(">h") / 4096.0)
            if packet == 0x2F:
                reader.take(3)
            else:
                reader.take(1)
            prev = self.entity_positions.get(eid, [(0.0, 0.0, 0.0)])[-1]
            self.entity_positions.setdefault(eid, []).append(
                (prev[0] + dx, prev[1] + dy, prev[2] + dz))
        elif packet == 0x68:
            # sound_effect: holder varint (0 = inline identifier + range flag).
            reader = Reader(body)
            holder = reader.varint()
            name = None
            if holder == 0:
                name = reader.string()
                if reader.number("B"):
                    reader.number(">f")
            self.sound_events.append((holder, name))
        elif packet == 0x29:
            # level_particles: force u8, x/y/z f64, delta+speed f32,
            # count i32, then the trailing particle-id varint.
            reader = Reader(body)
            reader.take(1 + 24 + 16)
            reader.number(">i")
            self.particle_events.append(reader.varint())
        elif packet == 0x70:
            # entity_teleport: id varint + x/y/z doubles.
            reader = Reader(body)
            eid = reader.varint()
            x, y, z = reader.number(">d"), reader.number(">d"), reader.number(">d")
            self.entity_positions.setdefault(eid, []).append((x, y, z))
        return packet, body


def command(client, text):
    client.send(0x04, string(text.lstrip("/")))
    time.sleep(0.16)  # Keep below the command chat throttle.


def creative_slot(client, slot, item_id):
    client.send(0x32, struct.pack(">h", slot)
                + vint(1) + vint(item_id) + vint(0) + vint(0))
    client.until(lambda *_: (slot, item_id) in client.slot_items,
                 "fishing-rod-inventory")


def use_rod(client, sequence, air_click_packet=True):
    if air_click_packet:
        client.send(0x38, air_click(sequence))
    else:
        client.send(0x39, vint(0) + vint(sequence))


def live(game):
    summary = {
        "protocol": 767,
        "ok": False,
        "stages": {},
        "skipped": {},
    }
    client = FishingClient(game)
    with client:
        client.login()
        if client.pos is None:
            client.until_id(0x40, "spawn-position")
        require(client.entity_id is not None, "join-entity-id")
        command(client, "gamemode creative")

        sx, sy, sz = client.pos
        pool_y = math.floor(sy) - 1
        px, pz = math.floor(sx), math.floor(sz)
        # Make an open 9x9 pond at the player's feet minus one block, then aim
        # down into its center. The surrounding water is exposed to sky.
        command(client, f"fill {px - 4} {pool_y - 1} {pz - 4} "
                        f"{px + 4} {pool_y - 1} {pz + 4} stone")
        command(client, f"fill {px - 4} {pool_y} {pz - 4} "
                        f"{px + 4} {pool_y} {pz + 4} water")
        command(client, f"tp @s {px + 0.5} {pool_y + 1} {pz + 0.5} 0 65")
        client.until_id(0x40, "pond-teleport")

        creative_slot(client, 36, 931)  # fishing_rod
        summary["stages"]["rod"] = "verified: creative inventory slot update"
        use_rod(client, 101, air_click_packet=True)
        # Server `0x38` (`use_item_on`) handles the 1.21+ air-use sentinel
        # `{-1, 255, -1}, face = -1` directly via `use_air_item_from_hand`;
        # require it without falling back to `0x39`.
        client.until(lambda *_: BOBBER_ENTITY_TYPE in client.entities.values(),
                     "bobber-spawn-0x38")
        bobber_id = next(eid for eid, kind in client.entities.items()
                         if kind == BOBBER_ENTITY_TYPE)
        summary["stages"]["cast"] = {
            "status": "verified: bobber spawn packet",
            "cast_packet": "0x38",
            "entity_id": bobber_id,
            "entity_type": BOBBER_ENTITY_TYPE,
        }

        # A bite is observable on wire three ways: the bobber's dipped
        # teleport, a `fishing` particle burst (id 30), and the inline-named
        # `entity.fishing_bobber.splash` sound. The bite roll opens after the
        # 3.75s settle window. The dip must be distinguished from the flight
        # arc: it is a y drop that happens after the bobber has already
        # reported one stable (repeated) y.
        # Wait briefly for the bobber to finish its cast arc and settle on the
        # water surface (the bite window only opens after 3.75s), then record
        # its resting surface y so we can detect the -0.25 bite submerge on the
        # very first dip tick while `b.bit` is still true (waiting for the
        # restore tick would miss the catch because `b.bit` clears when `b.dip`
        # reaches 0).
        settle_until = time.monotonic() + 2.5
        while time.monotonic() < settle_until:
            try:
                client.read(min(0.2, settle_until - time.monotonic()))
            except (TimeoutError, OSError):
                break
        surface_ys = [p[1] for p in client.entity_positions.get(bobber_id, [])]
        surface_y = surface_ys[-1] if surface_ys else None

        def saw_dip():
            ys = [p[1] for p in client.entity_positions.get(bobber_id, [])]
            if not ys:
                return False
            ref = surface_y if surface_y is not None else ys[0]
            return any(ref - y > 0.15 for y in ys[len(surface_ys):])

        client.until(
            lambda *_: saw_dip()
            or 30 in client.particle_events
            or any(n == "minecraft:entity.fishing_bobber.splash"
                   for _, n in client.sound_events),
            "bite-signal")
        # The three signals emit on the same tick in separate packets — drain
        # at most 0.15s (3 ticks) so we verify all three while `b.dip > 0`
        # (6 ticks = 0.30s) and `b.bit` is still open for the reel-in!
        drain_until = time.monotonic() + 0.15
        while time.monotonic() < drain_until and not (
                saw_dip()
                and 30 in client.particle_events
                and any(n == "minecraft:entity.fishing_bobber.splash"
                        for _, n in client.sound_events)):
            try:
                client.read(min(0.05, drain_until - time.monotonic()))
            except (TimeoutError, OSError):
                break
        dipped = saw_dip()
        splash = any(n == "minecraft:entity.fishing_bobber.splash"
                     for _, n in client.sound_events)
        particles = 30 in client.particle_events
        summary["stages"]["bite_signal"] = {
            "submerge_teleport": dipped,
            "splash_sound": splash,
            "fishing_particles": particles,
        }
        # Server `tick_environment_bobbers` emits all three bite signals
        # (`b.dip` submerge/restore, `entity.fishing_bobber.splash` sound 0x68,
        # and particle id 30 on 0x29). Fail closed if any signal is missing.
        require(
            dipped and splash and particles,
            f"bite-signal-incomplete-dip={dipped}-splash={splash}-particles={particles}",
        )

        before = len(client.slot_items)
        use_rod(client, 102, air_click_packet=False)
        client.until(lambda *_: any(item in FISH_ITEMS
                                    for _, item in client.slot_items[before:]),
                     "fishing-catch-inventory")
        fish_slot, fish_item = next(
            (slot, item) for slot, item in client.slot_items[before:]
            if item in FISH_ITEMS)
        summary["stages"]["reel"] = "verified: rod use sent"
        summary["stages"]["catch"] = {
            "status": "verified: fish item inventory update",
            "slot": fish_slot,
            "item_id": fish_item,
        }
        summary["ok"] = True
    return summary


def main():
    os.environ.setdefault("MC_PROBE_DEADLINE", "60")
    summary = {"protocol": 767, "ok": False, "stages": {}, "skipped": {}}
    try:
        binary = Path(sys.argv[1] if len(sys.argv) > 1
                      else ROOT / "target/release/megu").resolve()
        require(binary.is_file(), "server-binary-missing")
        with local_server(binary, extra_env={
                "MEGU_ALLOW_PLAYER_ADMIN_COMMANDS": "1"}) as game:
            summary = live(game)
    except Exception as error:
        summary["failure"] = (error.code if isinstance(error, ContractFailure)
                              else f"{type(error).__name__}: {error}")
    print(json.dumps(summary, sort_keys=True))
    if not summary["ok"]:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
