#!/usr/bin/env python3
"""chunk_delivery_trace.py -- per-packet arrival timeline of one play session.

`live_vanilla_diff.py` answers "what invariants does the join burst carry"; it
deliberately stops reading after `quiet` seconds without a packet so a server
that streams fewer chunks cannot hang the run. That truncation hides *when*
packets arrive, which is exactly what a chunk/entity delivery investigation
needs: a server that streams 201 chunks over 90 s and one that streams them
over 0.7 s produce the same inventory of chunk packets but very different
timelines.

This probe reuses `live_vanilla_diff.py`'s framing and parsers (one protocol
implementation, no drift) and records the arrival time of every play packet,
answering keep-alives, teleports, pings and chunk-batch acknowledgements the
same way the differential probe does. It ends on `--listen` seconds of silence
(default 20, well past the differential probe's 2 s) or `--total` seconds.

    tools/chunk_delivery_trace.py 127.0.0.1:25565 --listen 30 --out trace.json
    tools/chunk_delivery_trace.py 127.0.0.1:25565 --total 120 \
        --command "gamerule doMobSpawning false"

Output (stdout, and `--out` when given):

  * `counts`: packet name -> count for the whole session.
  * `events`: `[packet name, detail, arrival seconds since login, size]`,
    where the detail is `[x, z]` for a level chunk and
    `[entity id, x, y, z, type id]` for add_entity, and the batch size for a
    chunk_batch_finished.
  * a rendered timeline: every chunk frame with its arrival time, every batch
    bracket, every add_entity / light_update / remove_entities, and every
    inter-packet gap of 0.4 s or more.
"""
import argparse
import importlib.util
import json
import socket
import sys
import time
from pathlib import Path

_TOOLS = Path(__file__).resolve().parent


def _load_diff_module():
    """Import the sibling differential runner as a module (same wire code)."""
    spec = importlib.util.spec_from_file_location(
        "live_vanilla_diff", _TOOLS / "live_vanilla_diff.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


lvd = _load_diff_module()

# Packet name table for the trace: the ids decoded from the repo's pinned
# protocol assets, so a renamed/renumbered packet shows up as itself.
_NAMES = {}


def packet_names(repo_root):
    if not _NAMES:
        _NAMES.update({int(k): v for k, v in
                       lvd.packet_name_table(repo_root).items()})
    return _NAMES


def parse_endpoint(text):
    host, _, port = str(text).rpartition(":")
    host = host or "127.0.0.1"
    if not port.isdigit():
        raise SystemExit("endpoint must be HOST:PORT, got " + repr(text))
    return (host, int(port))


def run(endpoint, listen, total, name, repo_root, command=None):
    """Drive one session and return the timeline observation."""
    names = packet_names(repo_root)
    events = []
    with lvd.ProbeClient(endpoint, name, 20.0, {}) as client:
        started = time.monotonic()
        login = client.login()
        client.configuration()
        # An op answer rides the play-phase command packet; a probe that logs
        # in as a level-4 operator can flip a gamerule before the burst.
        if command:
            client.send(lvd.PLAY_C2S_CHAT_COMMAND,
                        lvd.mc_string(command.lstrip("/")))
        play_start = time.monotonic()
        last_packet = play_start
        while True:
            now = time.monotonic()
            if now - play_start >= total:
                events.append(["STOP", "total", now - started, 0])
                break
            if now - last_packet >= listen:
                events.append(["STOP", "quiet", now - started, 0])
                break
            try:
                packet_id, body = client.read(timeout=0.05)
            except socket.timeout:
                continue
            except lvd.WireError as exc:
                events.append(["ERR", str(exc), now - started, 0])
                break
            arrived = now - started
            kind = names.get(packet_id, "0x%02x" % packet_id)
            detail = None
            if packet_id == lvd.PLAY_S2C_LEVEL_CHUNK_WITH_LIGHT:
                try:
                    chunk = lvd.parse_level_chunk_with_light(body)
                    detail = [chunk["chunk_x"], chunk["chunk_z"]]
                except (lvd.WireError, ValueError):
                    detail = None
            elif packet_id == lvd.PLAY_S2C_ADD_ENTITY:
                try:
                    entity = lvd.parse_add_entity(body)
                    detail = [entity["entity_id"], round(entity["x"], 1),
                              round(entity["y"], 1), round(entity["z"], 1),
                              entity["type"]]
                except (lvd.WireError, ValueError, KeyError):
                    detail = None
            elif packet_id == lvd.PLAY_S2C_CHUNK_BATCH_FINISHED:
                try:
                    detail = lvd.Reader(body).varint()
                except (lvd.WireError, ValueError):
                    detail = None
            events.append([kind, detail, round(arrived, 3), len(body)])
            last_packet = time.monotonic()
            try:
                client._answer_play(packet_id, body)
            except lvd.ProbeError as exc:
                events.append(["ERR", str(exc), time.monotonic() - started, 0])
                break
    return {"endpoint": "%s:%d" % endpoint, "login": login, "events": events}


def render(observation, gap_threshold=0.4):
    """Print the timeline a delivery investigation reads."""
    counts = {}
    for kind, _detail, _at, _size in observation["events"]:
        counts[kind] = counts.get(kind, 0) + 1
    print(json.dumps(counts, indent=1, sort_keys=True))
    print("\n-- timeline (s since login; gaps >= %.1fs marked) --"
          % gap_threshold)
    previous = None
    interesting = {
        "level_chunk_with_light", "chunk_batch_start", "chunk_batch_finished",
        "add_entity", "light_update", "remove_entities", "bundle_delimiter",
        "STOP", "ERR", "system_chat",
    }
    for kind, detail, at, size in observation["events"]:
        if previous is not None and at - previous >= gap_threshold:
            print("        GAP %.2fs" % (at - previous))
        previous = at
        if kind == "level_chunk_with_light":
            print("  %8.2f  chunk %s  bytes=%d" % (at, detail, size))
        elif kind in interesting:
            print("  %8.2f  %s %s" % (at, kind, detail))


def main(argv=None):
    parser = argparse.ArgumentParser(
        prog="chunk_delivery_trace.py",
        description="Timestamped play-phase packet trace: when each chunk "
                    "frame, chunk-batch bracket and add_entity actually "
                    "reached the client.")
    parser.add_argument("endpoint", help="HOST:PORT of a running server")
    parser.add_argument("--name", default="DiffProbe",
                        help="player name (offline UUID; use the same name the "
                             "server's ops.json grants level 4)")
    parser.add_argument("--listen", type=float, default=20.0,
                        help="seconds of silence that end the trace (default 20,"
                             " well past live_vanilla_diff.py's 2 s break)")
    parser.add_argument("--total", type=float, default=300.0,
                        help="hard cap on play-phase seconds (default 300)")
    parser.add_argument("--command", default=None,
                        help="optional command sent right after login, e.g. "
                             "'gamerule doMobSpawning false'")
    parser.add_argument("--repo-root", default=None,
                        help="workspace root for the pinned protocol assets")
    parser.add_argument("--out", default=None, help="write the JSON here")
    args = parser.parse_args(argv)
    repo_root = str(Path(args.repo_root or _TOOLS.parent).expanduser().resolve())
    observation = run(parse_endpoint(args.endpoint), args.listen, args.total,
                      args.name, repo_root, args.command)
    if args.out:
        Path(args.out).write_text(
            json.dumps(observation, indent=1, default=str), encoding="utf-8")
    render(observation)
    return 0


if __name__ == "__main__":
    sys.exit(main())
