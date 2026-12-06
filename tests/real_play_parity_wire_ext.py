#!/usr/bin/env python3
"""Extended protocol-767 real-play parity regression probes for Wave 10 fixes.

Each probe drives headless wire bot(s) against an isolated live server using
`tests/protocol767.py` and `tests/real_play_parity_wire.py` helpers.

Usage:
    TMPDIR=/data/tmp python3 tests/real_play_parity_wire_ext.py \
        --server-bin target/debug/megu --probe all
    TMPDIR=/data/tmp python3 tests/real_play_parity_wire_ext.py \
        --server-bin target/debug/megu --probe same_dim_respawn_chunks
"""
from __future__ import annotations

import argparse
import json
import math
import os
from pathlib import Path
import struct
import sys
import time

TESTS_DIR = Path(__file__).resolve().parent
if str(TESTS_DIR) not in sys.path:
    sys.path.insert(0, str(TESTS_DIR))

from protocol767 import (
    ROOT,
    Reader,
    local_server,
    parse_respawn,
    require,
    vint,
)
from real_play_parity_wire import (
    ITEM_OAK_LOG,
    ProbeClient,
    S2C_RESPAWN,
    block_state_info,
    is_air,
    is_water_source,
    state_has_prop,
)

# Protocol-767 C2S packet IDs
C2S_CLIENT_COMMAND = 0x09

# Protocol-767 S2C packet IDs
S2C_ADD_ENTITY = 0x01
S2C_ANIMATE = 0x03
S2C_GAME_EVENT = 0x22
S2C_SET_HEALTH = 0x5D
S2C_SET_TIME = 0x64

# Protocol-767 constants
ENTITY_TYPE_ITEM = 58
ANIMATE_LEAVE_BED = 2
GAME_EVENT_END_RAINING = 2
GAME_EVENT_RAIN_LEVEL_CHANGE = 7
GAME_EVENT_THUNDER_LEVEL_CHANGE = 8


class ExtProbeClient(ProbeClient):
    """Protocol-767 wire bot tracking respawn, time, weather, animate, health, and drops."""

    def __init__(self, game: int, name: str = "ExtParityProbe"):
        super().__init__(game, name)
        self.respawns: list[tuple[int, str]] = []
        self.time_updates: list[tuple[int, int]] = []
        self.game_events: list[tuple[int, float]] = []
        self.animations: list[tuple[int, int]] = []
        self.spawned_entities: list[tuple[int, int, float, float, float]] = []
        self.health_updates: list[float] = []

    def read(self, timeout: float):
        pid, body = super().read(timeout)
        if self.phase != "play":
            return pid, body
        if pid == S2C_RESPAWN:
            self.respawns.append(parse_respawn(body))
        elif pid == S2C_SET_TIME and len(body) == 16:
            world_age, day_time = struct.unpack(">qq", body)
            self.time_updates.append((world_age, day_time))
        elif pid == S2C_GAME_EVENT and len(body) == 5:
            event_id, value = struct.unpack(">Bf", body)
            self.game_events.append((event_id, value))
        elif pid == S2C_ANIMATE:
            r = Reader(body)
            eid = r.varint()
            anim = r.number("B")
            self.animations.append((eid, anim))
        elif pid == S2C_ADD_ENTITY:
            r = Reader(body)
            eid = r.varint()
            r.take(16)  # uuid
            entity_type = r.varint()
            ex = r.number(">d")
            ey = r.number(">d")
            ez = r.number(">d")
            self.spawned_entities.append((eid, entity_type, ex, ey, ez))
        elif pid == S2C_SET_HEALTH and len(body) >= 4:
            health = struct.unpack(">f", body[:4])[0]
            self.health_updates.append(health)
        return pid, body

    def perform_respawn(self):
        self.send(C2S_CLIENT_COMMAND, vint(0))


def probe_waterlogged_place_and_double_slab(binary: Path) -> dict:
    """Placing oak_stairs and oak_slab into water[level=0] sets waterlogged=true;
    merging a second oak_slab onto it yields type=double,waterlogged=false."""
    with local_server(binary, None, {"MEGU_ALLOW_PLAYER_ADMIN_COMMANDS": "1"}) as game:
        with ExtProbeClient(game, "WaterlogProbe") as c:
            x, y, z = c.enter(view=2)
            c.command("gamemode survival")

            stairs_pos = (x + 2, y, z)
            stairs_floor = (x + 2, y - 1, z)
            slab_pos = (x + 2, y, z + 1)
            slab_floor = (x + 2, y - 1, z + 1)

            # Build an enclosed stone basin so water sources stay contained.
            for dx in range(1, 4):
                for dz in range(-1, 3):
                    c.command(f"setblock {x + dx} {y - 1} {z + dz} stone", settle=0.02)
            for bx, bz in (
                (x + 1, z),
                (x + 3, z),
                (x + 2, z - 1),
                (x + 1, z + 1),
                (x + 3, z + 1),
                (x + 2, z + 2),
            ):
                c.command(f"setblock {bx} {y} {bz} stone", settle=0.02)

            c.setblock_wait(
                stairs_pos,
                "water[level=0]",
                "stairs-water-source",
                predicate=is_water_source,
            )
            c.setblock_wait(
                slab_pos,
                "water[level=0]",
                "slab-water-source",
                predicate=is_water_source,
            )

            # 1. Place oak_stairs into water[level=0] -> waterlogged=true.
            c.give_hotbar0("oak_stairs", count=1, label="give-oak-stairs")
            seq = c.use_on(stairs_floor, face=1)
            c.wait_ack(seq, "oak-stairs-place-ack")
            c.until(
                lambda *_: state_has_prop(c.block(*stairs_pos), "oak_stairs", "waterlogged", "true"),
                f"oak-stairs-waterlogged:got={block_state_info(c.block(*stairs_pos))}",
            )

            # 2. Place first oak_slab into water[level=0] -> waterlogged=true.
            c.give_hotbar0("oak_slab", count=2, label="give-oak-slabs")
            seq = c.use_on(slab_floor, face=1)
            c.wait_ack(seq, "oak-slab-place-ack")
            c.until(
                lambda *_: state_has_prop(c.block(*slab_pos), "oak_slab", "waterlogged", "true"),
                f"oak-slab-waterlogged:got={block_state_info(c.block(*slab_pos))}",
            )

            # 3. Merge second oak_slab onto the bottom slab -> type=double, waterlogged=false.
            seq = c.use_on(slab_pos, face=1, cursor=(0.5, 0.5, 0.5))
            c.wait_ack(seq, "oak-slab-merge-ack")
            c.until(
                lambda *_: (
                    state_has_prop(c.block(*slab_pos), "oak_slab", "type", "double")
                    and state_has_prop(c.block(*slab_pos), "oak_slab", "waterlogged", "false")
                ),
                f"oak-slab-double-unwaterlogged:got={block_state_info(c.block(*slab_pos))}",
            )

            return {
                "stairs": block_state_info(c.block(*stairs_pos)),
                "double_slab": block_state_info(c.block(*slab_pos)),
            }


def probe_same_dim_respawn_chunks(binary: Path) -> dict:
    """Dying in Overworld and sending 0x09 ClientCommand Respawn returns 0x47 Respawn
    plus fresh Overworld chunks with a decoded non-air block underfoot."""
    with local_server(binary, None, {"MEGU_ALLOW_PLAYER_ADMIN_COMMANDS": "1"}) as game:
        with ExtProbeClient(game, "RespawnProbe") as c:
            c.enter(view=2)
            c.command("gamemode survival")
            c.drain(0.2)

            respawns_before = len(c.respawns)
            c.health_updates.clear()
            c.command("kill @s", settle=0.1)
            c.until(
                lambda *_: any(h <= 0.0 for h in c.health_updates),
                f"death-health-zero:health={c.health_updates[-5:]}",
            )

            c.perform_respawn()
            c.until(
                lambda *_: len(c.respawns) > respawns_before,
                "same-dim-respawn-0x47",
            )
            _, dim_name = c.respawns[-1]
            require(dim_name == "minecraft:overworld", f"respawn-expected-overworld:{dim_name}")

            c.pos = None
            c.until(
                lambda *_: c.pos is not None and len(c.chunks) > 0,
                "same-dim-respawn-pos-and-chunks",
            )
            rx, ry, rz = (math.floor(v) for v in c.pos)
            rcx, rcz = math.floor(rx / 16), math.floor(rz / 16)
            c.until_chunks({(rcx, rcz)}, "same-dim-respawn-local-chunk")
            require(len(c.chunks) > 0, "respawn-chunks-nonempty")

            solid_y = next(
                (yy for yy in range(ry - 1, c.min_y - 1, -1) if not is_air(c.block(rx, yy, rz))),
                None,
            )
            require(
                solid_y is not None,
                f"respawn-underfoot-void:pos={(rx, ry, rz)}",
            )
            underfoot = block_state_info(c.block(rx, solid_y, rz))

            return {
                "respawn_dim": dim_name,
                "chunks_received": len(c.chunks),
                "respawn_pos": [rx, ry, rz],
                "ground_y": solid_y,
                "underfoot": underfoot,
            }


def probe_sleep_skip_night_sync(binary: Path) -> dict:
    """Two Overworld clients at night with rain: client A enters bed -> BOTH sleeping
    client A and awake client B receive 0x64 morning time (live world_age), 0x22 rain
    clear, and 0x03 LEAVE_BED."""
    with local_server(binary, None, {"MEGU_ALLOW_PLAYER_ADMIN_COMMANDS": "1"}) as game:
        with ExtProbeClient(game, "SleeperA") as a, ExtProbeClient(game, "AwakeB") as b:
            ax, ay, az = a.enter(view=2)
            b.enter(view=2)

            a.command("gamemode survival")
            b.command("gamemode survival")
            a.command("gamerule playersSleepingPercentage 50")
            a.command("gamerule doDaylightCycle true")
            a.command("gamerule doWeatherCycle true")
            # Keep AwakeB nearby so AwakeB tracks SleeperA for 0x03 Animate as well.
            b.command(f"tp @s {ax + 3}.5 {ay}.0 {az}.5", settle=0.2)
            a.command("time set 14000", settle=0.1)
            a.command("weather rain", settle=0.1)

            foot_pos = (ax + 2, ay, az)
            head_pos = (ax + 2, ay, az - 1)
            a.command(f"setblock {foot_pos[0]} {ay - 1} {foot_pos[2]} stone", settle=0.05)
            a.command(f"setblock {head_pos[0]} {ay - 1} {head_pos[2]} stone", settle=0.05)
            a.setblock_wait(
                foot_pos,
                "red_bed[part=foot,facing=north]",
                "bed-foot-placed",
                predicate=lambda st: state_has_prop(st, "red_bed", "part", "foot"),
            )
            a.setblock_wait(
                head_pos,
                "red_bed[part=head,facing=north]",
                "bed-head-placed",
                predicate=lambda st: state_has_prop(st, "red_bed", "part", "head"),
            )
            a.drain(0.25)
            b.drain(0.25)

            a_time_idx = len(a.time_updates)
            b_time_idx = len(b.time_updates)
            a_evt_idx = len(a.game_events)
            b_evt_idx = len(b.game_events)
            a_anim_idx = len(a.animations)
            b_anim_idx = len(b.animations)

            seq = a.use_on(head_pos, face=1)
            a.wait_ack(seq, "bed-enter-ack")

            def _synced(cli: ExtProbeClient, t_i: int, e_i: int) -> bool:
                morning = any(
                    age > 0 and (day % 24000) < 2000
                    for age, day in cli.time_updates[t_i:]
                )
                evts = cli.game_events[e_i:]
                end_rain = any(ev == GAME_EVENT_END_RAINING for ev, _ in evts)
                rain_zero = any(
                    ev == GAME_EVENT_RAIN_LEVEL_CHANGE and abs(val) < 1e-4
                    for ev, val in evts
                )
                thunder_zero = any(
                    ev == GAME_EVENT_THUNDER_LEVEL_CHANGE and abs(val) < 1e-4
                    for ev, val in evts
                )
                return morning and end_rain and rain_zero and thunder_zero

            deadline = time.monotonic() + float(os.environ.get("MC_PROBE_DEADLINE", "20"))
            while time.monotonic() < deadline:
                a.drain(0.1)
                b.drain(0.1)
                a_leave = any(anim == ANIMATE_LEAVE_BED for _, anim in a.animations[a_anim_idx:])
                if _synced(a, a_time_idx, a_evt_idx) and _synced(b, b_time_idx, b_evt_idx) and a_leave:
                    break
            else:
                require(
                    False,
                    (
                        f"sleep-sync-timeout:a_time={a.time_updates[a_time_idx:]}:"
                        f"b_time={b.time_updates[b_time_idx:]}:"
                        f"a_evt={a.game_events[a_evt_idx:]}:b_evt={b.game_events[b_evt_idx:]}:"
                        f"a_anim={a.animations[a_anim_idx:]}:b_anim={b.animations[b_anim_idx:]}"
                    ),
                )

            return {
                "a_time": a.time_updates[a_time_idx:][-1],
                "b_time": b.time_updates[b_time_idx:][-1],
                "a_leave_bed_seen": any(
                    anim == ANIMATE_LEAVE_BED for _, anim in a.animations[a_anim_idx:]
                ),
                "b_leave_bed_seen": any(
                    anim == ANIMATE_LEAVE_BED for _, anim in b.animations[b_anim_idx:]
                ),
            }


def probe_nether_explosion_drops(binary: Path) -> dict:
    """Exploding a bed in the Nether spawns dropped item entities in the Nether
    and does NOT teleport drops into the Overworld."""
    with local_server(binary, None, {"MEGU_ALLOW_PLAYER_ADMIN_COMMANDS": "1"}) as game:
        with ExtProbeClient(game, "NetherBoom") as n, ExtProbeClient(game, "OverworldWatch") as ow:
            _, oy, _ = ow.enter(view=2)
            n.enter(view=2)
            ow.command("gamemode creative")
            n.command("gamemode creative")

            # Position Overworld observer at (0, oy, 0) to catch any cross-dim leak.
            ow.command(f"tp @s 0.5 {oy}.0 0.5", settle=0.2)
            ow.drain(0.2)

            # Move NetherBoom into the Nether at (0, 64, 0).
            n.command("execute in minecraft:the_nether run tp @s 0.5 64.0 0.5", settle=0.05)
            body = n.until_id(S2C_RESPAWN, "nether-boom-respawn")
            _, dim_name = parse_respawn(body)
            require(dim_name == "minecraft:the_nether", f"expected-nether:{dim_name}")
            n.pos = None
            n.until(lambda *_: n.pos is not None and bool(n.chunks), "nether-boom-chunks")
            nx, ny, nz = (math.floor(v) for v in n.pos)
            n.until_chunks({(math.floor(nx / 16), math.floor(nz / 16))}, "nether-boom-local-chunk")

            # Build a breakable dirt/cobblestone surround around a Nether bed.
            for dx in range(1, 5):
                for dz in range(-2, 3):
                    n.command(f"setblock {nx + dx} {ny - 1} {nz + dz} dirt", settle=0.02)
            for dx in (1, 3, 4):
                n.command(f"setblock {nx + dx} {ny} {nz} dirt", settle=0.02)
                n.command(f"setblock {nx + dx} {ny} {nz - 1} dirt", settle=0.02)

            foot_pos = (nx + 2, ny, nz)
            head_pos = (nx + 2, ny, nz - 1)
            n.setblock_wait(
                foot_pos,
                "red_bed[part=foot,facing=north]",
                "nether-bed-foot",
                predicate=lambda st: state_has_prop(st, "red_bed", "part", "foot"),
            )
            n.setblock_wait(
                head_pos,
                "red_bed[part=head,facing=north]",
                "nether-bed-head",
                predicate=lambda st: state_has_prop(st, "red_bed", "part", "head"),
            )
            n.drain(0.2)
            ow.drain(0.2)

            n_spawn_idx = len(n.spawned_entities)
            ow_spawn_idx = len(ow.spawned_entities)

            seq = n.use_on(head_pos, face=1)
            n.wait_ack(seq, "nether-bed-explode-ack")
            n.until(
                lambda *_: any(
                    etype == ENTITY_TYPE_ITEM
                    and abs(ex - head_pos[0]) < 12.0
                    and abs(ez - head_pos[2]) < 12.0
                    for _, etype, ex, _, ez in n.spawned_entities[n_spawn_idx:]
                ),
                f"nether-explosion-item-drops:spawns={n.spawned_entities[n_spawn_idx:]}",
            )
            ow.drain(0.5)

            nether_drops = [
                (eid, round(ex, 2), round(ey, 2), round(ez, 2))
                for eid, etype, ex, ey, ez in n.spawned_entities[n_spawn_idx:]
                if etype == ENTITY_TYPE_ITEM
            ]
            nether_eids = {eid for eid, _, _, _ in nether_drops}
            ow_drops = [
                (eid, round(ex, 2), round(ey, 2), round(ez, 2))
                for eid, etype, ex, ey, ez in ow.spawned_entities[ow_spawn_idx:]
                if etype == ENTITY_TYPE_ITEM
                and (
                    eid in nether_eids
                    or (
                        abs(ex - head_pos[0]) < 12.0
                        and abs(ey - head_pos[1]) < 12.0
                        and abs(ez - head_pos[2]) < 12.0
                    )
                )
            ]
            require(len(nether_drops) > 0, "nether-drops-expected")
            require(len(ow_drops) == 0, f"nether-drops-leaked-to-overworld:{ow_drops}")

            return {
                "nether_drop_count": len(nether_drops),
                "overworld_drop_count": len(ow_drops),
                "sample_drop": nether_drops[0],
            }


def probe_dropper_comparator_update(binary: Path) -> dict:
    """Powering a dropper pointing into a chest with an adjacent comparator updates
    the comparator's `powered` blockstate over the wire."""
    with local_server(binary, None, {"MEGU_ALLOW_PLAYER_ADMIN_COMMANDS": "1"}) as game:
        with ExtProbeClient(game, "DropperCompProbe") as c:
            x, y, z = c.enter(view=2)
            c.command("gamemode survival")

            dropper_pos = (x + 1, y, z)
            chest_pos = (x + 2, y, z)
            comp_pos = (x + 3, y, z)
            lever_pos = (x + 1, y, z + 1)

            for dx in range(0, 5):
                for dz in range(-1, 3):
                    c.command(f"setblock {x + dx} {y - 1} {z + dz} stone", settle=0.02)
            for pos in (dropper_pos, chest_pos, comp_pos, lever_pos):
                c.command(f"setblock {pos[0]} {pos[1]} {pos[2]} air", settle=0.02)

            c.setblock_wait(
                chest_pos,
                "chest[facing=north,type=single]",
                "dropper-target-chest",
                predicate=lambda st: block_state_info(st)[0] == "chest",
            )
            c.setblock_wait(
                dropper_pos,
                "dropper[facing=east,triggered=false]",
                "dropper-placed",
                predicate=lambda st: state_has_prop(st, "dropper", "facing", "east"),
            )
            c.setblock_wait(
                comp_pos,
                "comparator[facing=west,mode=compare,powered=false]",
                "comparator-placed",
                predicate=lambda st: state_has_prop(st, "comparator", "powered", "false"),
            )
            c.setblock_wait(
                lever_pos,
                "lever[face=floor,facing=north,powered=false]",
                "lever-placed",
                predicate=lambda st: state_has_prop(st, "lever", "powered", "false"),
            )

            # Deposit an item into the dropper via its 3x3 container screen.
            c.give_hotbar0("oak_log", count=1, expected_item_id=ITEM_OAK_LOG, label="give-dropper-log")
            menus_before = len(c.menus)
            seq = c.use_on(dropper_pos, face=1)
            c.wait_ack(seq, "dropper-open-ack")
            c.until(lambda *_: len(c.menus) > menus_before, "dropper-open-screen-0x33")
            window_id, _ = c.menus[-1]
            c.until(lambda *_: window_id in c.window_contents, "dropper-initial-contents-0x13")
            # GENERIC_3X3 layout: 9 dropper slots + 27 inventory + 9 hotbar => hotbar 0 is slot 36.
            c.click(window_id, 36)
            c.until(
                lambda *_: c.slot_updates.get((255, -1)) == (ITEM_OAK_LOG, 1),
                f"dropper-lift-item:cursor={c.slot_updates.get((255, -1))}",
            )
            c.click(window_id, 0)
            c.until(
                lambda *_: c.slot_updates.get((window_id, 0)) == (ITEM_OAK_LOG, 1),
                f"dropper-deposit-slot0:slot0={c.slot_updates.get((window_id, 0))}",
            )
            c.close_window(window_id)
            c.drain(0.2)

            require(
                state_has_prop(c.block(*comp_pos), "comparator", "powered", "false"),
                f"comparator-must-start-unpowered:got={block_state_info(c.block(*comp_pos))}",
            )

            # Flip the lever to power the dropper into the chest.
            seq = c.use_on(lever_pos, face=1)
            c.wait_ack(seq, "lever-flip-ack")
            c.until(
                lambda *_: state_has_prop(c.block(*comp_pos), "comparator", "powered", "true"),
                f"comparator-powered-after-dropper:got={block_state_info(c.block(*comp_pos))}",
            )

            return {
                "comparator_after": block_state_info(c.block(*comp_pos)),
                "dropper_after": block_state_info(c.block(*dropper_pos)),
            }


def probe_falling_concrete_bubble_column(binary: Path) -> dict:
    """Dropping white_concrete_powder into water turns it into white_concrete;
    placing soul_sand beneath a water column turns the column into bubble_column."""
    with local_server(binary, None, {"MEGU_ALLOW_PLAYER_ADMIN_COMMANDS": "1"}) as game:
        with ExtProbeClient(game, "ConcreteProbe") as c:
            x, y, z = c.enter(view=2)
            c.command("gamemode survival")

            # Part A: white_concrete_powder falling into water -> white_concrete.
            water_pos = (x + 2, y, z)
            drop_pos = (x + 2, y + 2, z)
            side_support = (x + 3, y + 2, z)

            for dx in range(1, 4):
                for dz in range(-1, 2):
                    c.command(f"setblock {x + dx} {y - 1} {z + dz} stone", settle=0.02)
            for bx, bz in ((x + 1, z), (x + 3, z), (x + 2, z - 1), (x + 2, z + 1)):
                c.command(f"setblock {bx} {y} {bz} stone", settle=0.02)
            c.command(f"setblock {water_pos[0]} {y + 1} {water_pos[2]} air", settle=0.02)
            c.command(f"setblock {drop_pos[0]} {drop_pos[1]} {drop_pos[2]} air", settle=0.02)
            c.setblock_wait(
                side_support,
                "stone",
                "concrete-side-support",
                predicate=lambda st: block_state_info(st)[0] == "stone",
            )
            c.setblock_wait(
                water_pos,
                "water[level=0]",
                "concrete-water-basin",
                predicate=is_water_source,
            )

            # Place white_concrete_powder against the west face (face=4) of side_support.
            c.give_hotbar0("white_concrete_powder", count=1, label="give-concrete-powder")
            seq = c.use_on(side_support, face=4)
            c.wait_ack(seq, "concrete-powder-place-ack")
            c.until(
                lambda *_: block_state_info(c.block(*water_pos))[0] == "white_concrete",
                f"concrete-powder-solidified:got={block_state_info(c.block(*water_pos))}",
            )

            # Part B: soul_sand under water column -> bubble_column.
            col_x, col_z = x + 4, z + 2
            soul_pos = (col_x, y - 1, col_z)
            col_lo = (col_x, y, col_z)
            col_hi = (col_x, y + 1, col_z)

            for bx, bz in (
                (col_x - 1, col_z),
                (col_x + 1, col_z),
                (col_x, col_z - 1),
                (col_x, col_z + 1),
            ):
                c.command(f"setblock {bx} {y} {bz} stone", settle=0.02)
                c.command(f"setblock {bx} {y + 1} {bz} stone", settle=0.02)
            c.setblock_wait(
                soul_pos,
                "stone",
                "bubble-base-stone",
                predicate=lambda st: block_state_info(st)[0] == "stone",
            )
            c.setblock_wait(col_lo, "water[level=0]", "bubble-water-lo", predicate=is_water_source)
            c.setblock_wait(col_hi, "water[level=0]", "bubble-water-hi", predicate=is_water_source)

            c.setblock_wait(
                soul_pos,
                "soul_sand",
                "bubble-soul-sand",
                predicate=lambda st: block_state_info(st)[0] == "soul_sand",
            )
            c.until(
                lambda *_: block_state_info(c.block(*col_lo))[0] == "bubble_column",
                f"bubble-column-lo:got={block_state_info(c.block(*col_lo))}",
            )
            c.until(
                lambda *_: block_state_info(c.block(*col_hi))[0] == "bubble_column",
                f"bubble-column-hi:got={block_state_info(c.block(*col_hi))}",
            )

            return {
                "concrete_block": block_state_info(c.block(*water_pos)),
                "bubble_lo": block_state_info(c.block(*col_lo)),
                "bubble_hi": block_state_info(c.block(*col_hi)),
            }


PROBES = {
    "waterlogged_place_and_double_slab": probe_waterlogged_place_and_double_slab,
    "same_dim_respawn_chunks": probe_same_dim_respawn_chunks,
    "sleep_skip_night_sync": probe_sleep_skip_night_sync,
    "nether_explosion_drops": probe_nether_explosion_drops,
    "dropper_comparator_update": probe_dropper_comparator_update,
    "falling_concrete_bubble_column": probe_falling_concrete_bubble_column,
}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--server-bin",
        default=str(ROOT / "target/debug/megu"),
        help="Path to the compiled megu server binary",
    )
    parser.add_argument(
        "--probe",
        default="all",
        choices=("all", *PROBES.keys()),
        help="Single probe name to execute, or 'all' to run sequentially",
    )
    args = parser.parse_args()

    os.environ.setdefault("MC_PROBE_DEADLINE", "20")
    binary = Path(args.server_bin).resolve()
    selected = list(PROBES.keys()) if args.probe == "all" else [args.probe]

    summary = {
        "protocol": 767,
        "server_bin": str(binary),
        "probes": {},
        "success": False,
    }
    if not binary.is_file():
        summary["error"] = f"missing-server-binary:{binary}"
        print(json.dumps(summary, sort_keys=True))
        return 1

    all_ok = True
    for name in selected:
        t0 = time.monotonic()
        try:
            detail = PROBES[name](binary)
            summary["probes"][name] = {
                "status": "PASS",
                "elapsed_s": round(time.monotonic() - t0, 3),
                "detail": detail,
            }
        except (AssertionError, OSError, TimeoutError, ValueError) as exc:
            all_ok = False
            summary["probes"][name] = {
                "status": "FAIL",
                "elapsed_s": round(time.monotonic() - t0, 3),
                "error": f"{type(exc).__name__}: {exc}",
            }

    summary["success"] = all_ok
    print(json.dumps(summary, sort_keys=True))
    return 0 if all_ok else 1


if __name__ == "__main__":
    sys.exit(main())
