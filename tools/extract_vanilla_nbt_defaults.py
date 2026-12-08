#!/usr/bin/env python3
"""
Wave 65: Generic Entity & BlockEntity Default NBT Extractor for Vanilla 1.21.1.

Reads entity types from `<assets>/vanilla_world_facts_1211.json` and block entity
blocks from `<assets>/block_entity_facts_1211.json`, boots a temporary Vanilla
1.21.1 server with RCON in a scratch directory, probes every summonable entity
(3x to detect random-on-spawn keys) and every block entity, and writes:
  - `<out_dir>/vanilla_entity_defaults_1211.json`
  - `<out_dir>/vanilla_block_entity_defaults_1211.json`
"""

from __future__ import annotations

import argparse
import json
import re
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any

# ---------------------------------------------------------------------------
# Paths & Config
# ---------------------------------------------------------------------------

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_ASSETS_DIR = REPO_ROOT / "assets"

RCON_HOST = "127.0.0.1"
RCON_PORT = 35575
SERVER_PORT = 35565
RCON_PASSWORD = "w65extract"

SUMMON_PROBES = 3

# Base non-deterministic / universal runtime keys always stripped from entity defaults.
# Note: Fire is handled specially (kept if != 0s).
# Note: Health is extracted into default_health and stripped from defaults.
ALWAYS_STRIP_ENTITY_KEYS = frozenset({
    "UUID",
    "Pos",
    "Motion",
    "Rotation",
    "FallDistance",
    "OnGround",
    "Air",
    "PortalCooldown",
    "Brain",
    "attributes",
    "Health",
    "HurtTime",
    "DeathTime",
    "HurtByTimestamp",
    "FallFlying",
    "AbsorptionAmount",
    "ArmorItems",
    "HandItems",
    "ArmorDropChances",
    "HandDropChances",
    "CanPickUpLoot",
    "LeftHanded",
    "PersistenceRequired",
    "Invulnerable",
    "TileX",
    "TileY",
    "TileZ",
    "HomePosX",
    "HomePosY",
    "HomePosZ",
})

STRIP_BE_KEYS = frozenset({"x", "y", "z"})


# ---------------------------------------------------------------------------
# Minimal RCON Client (with multi-packet support)
# ---------------------------------------------------------------------------

class RconClient:
    SERVERDATA_AUTH = 3
    SERVERDATA_AUTH_RESPONSE = 2
    SERVERDATA_EXECCOMMAND = 2
    SERVERDATA_RESPONSE_VALUE = 0

    def __init__(self, host: str, port: int, password: str, timeout: float = 15.0) -> None:
        self.host = host
        self.port = port
        self.password = password
        self.timeout = timeout
        self.sock: socket.socket | None = None
        self._req_id = 1

    def connect(self) -> None:
        s = socket.create_connection((self.host, self.port), timeout=self.timeout)
        s.settimeout(self.timeout)
        self.sock = s
        req_id = self._next_id()
        self._send_packet(req_id, self.SERVERDATA_AUTH, self.password)
        resp_id, _resp_type, _body = self._recv_packet()
        if resp_id == -1:
            raise RuntimeError("RCON authentication failed")

    def close(self) -> None:
        if self.sock is not None:
            try:
                self.sock.close()
            except OSError:
                pass
            self.sock = None

    def _next_id(self) -> int:
        val = self._req_id
        self._req_id += 1
        return val

    def _send_packet(self, req_id: int, pkt_type: int, payload: str) -> None:
        assert self.sock is not None
        data = payload.encode("utf-8") + b"\x00\x00"
        length = 4 + 4 + len(data)
        pkt = struct.pack("<iii", length, req_id, pkt_type) + data
        self.sock.sendall(pkt)

    def _recv_exact(self, n: int) -> bytes:
        assert self.sock is not None
        buf = bytearray()
        while len(buf) < n:
            chunk = self.sock.recv(n - len(buf))
            if not chunk:
                raise ConnectionError("RCON connection closed unexpectedly")
            buf.extend(chunk)
        return bytes(buf)

    def _recv_packet(self) -> tuple[int, int, str]:
        (length,) = struct.unpack("<i", self._recv_exact(4))
        body = self._recv_exact(length)
        req_id, pkt_type = struct.unpack("<ii", body[:8])
        payload = body[8:-2].decode("utf-8", errors="replace")
        return req_id, pkt_type, payload

    def command(self, cmd: str) -> str:
        assert self.sock is not None
        cmd_id = self._next_id()
        self._send_packet(cmd_id, self.SERVERDATA_EXECCOMMAND, cmd)
        resp_id, _resp_type, payload = self._recv_packet()
        chunks = [payload]
        # Vanilla splits RCON responses > 4096 bytes into consecutive packets with the same req_id
        if len(payload.encode("utf-8")) >= 3900:
            prev_timeout = self.sock.gettimeout()
            self.sock.settimeout(0.2)
            try:
                while True:
                    rid, _rtype, extra = self._recv_packet()
                    if rid == cmd_id:
                        chunks.append(extra)
                        if len(extra.encode("utf-8")) < 3900:
                            break
            except socket.timeout:
                pass
            finally:
                self.sock.settimeout(prev_timeout)
        return "".join(chunks)


# ---------------------------------------------------------------------------
# Exact Typed SNBT Parser & Canonical Serializer
# ---------------------------------------------------------------------------

@dataclass(frozen=True)
class NbtPrimitive:
    kind: str   # 'b', 's', 'i', 'l', 'f', 'd', 'str'
    raw: str    # canonical SNBT token (for numbers) or unescaped string (for 'str')

    def to_snbt(self) -> str:
        if self.kind == "str":
            return snbt_quote_string(self.raw)
        return self.raw

    def to_json_val(self) -> Any:
        if self.kind == "i":
            return int(self.raw)
        if self.kind == "str":
            return self.raw
        # Preserve exact typed SNBT suffix for b, s, l, f, d
        return self.raw


@dataclass(frozen=True)
class NbtTypedArray:
    prefix: str  # 'B', 'I', 'L'
    items: tuple[NbtPrimitive, ...]

    def to_snbt(self) -> str:
        if not self.items:
            return f"[{self.prefix};]"
        inner = ", ".join(item.to_snbt() for item in self.items)
        return f"[{self.prefix}; {inner}]"

    def to_json_val(self) -> str:
        return self.to_snbt()


def snbt_quote_string(s: str) -> str:
    escaped = s.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n")
    return f'"{escaped}"'


def snbt_format_key(k: str) -> str:
    if re.fullmatch(r"[A-Za-z0-9_.+-]+", k):
        return k
    return snbt_quote_string(k)


def nbt_to_snbt(val: Any) -> str:
    if isinstance(val, NbtPrimitive):
        return val.to_snbt()
    if isinstance(val, NbtTypedArray):
        return val.to_snbt()
    if isinstance(val, list):
        return "[" + ", ".join(nbt_to_snbt(x) for x in val) + "]"
    if isinstance(val, dict):
        items = ", ".join(f"{snbt_format_key(k)}: {nbt_to_snbt(v)}" for k, v in sorted(val.items()))
        return "{" + items + "}"
    raise TypeError(f"Unsupported NBT value type: {type(val)}")


def nbt_to_json(val: Any) -> Any:
    if isinstance(val, NbtPrimitive):
        return val.to_json_val()
    if isinstance(val, NbtTypedArray):
        return val.to_json_val()
    if isinstance(val, list):
        return [nbt_to_json(x) for x in val]
    if isinstance(val, dict):
        return {k: nbt_to_json(v) for k, v in sorted(val.items())}
    raise TypeError(f"Unsupported NBT value type: {type(val)}")


_RE_BYTE = re.compile(r"^[+-]?\d+[bB]$")
_RE_SHORT = re.compile(r"^[+-]?\d+[sS]$")
_RE_LONG = re.compile(r"^[+-]?\d+[lL]$")
_RE_INT = re.compile(r"^[+-]?\d+$")
_RE_FLOAT = re.compile(r"^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?[fF]$")
_RE_DOUBLE_SUFFIX = re.compile(r"^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?[dD]$")
_RE_DOUBLE_BARE = re.compile(r"^[+-]?(?:\d+\.\d*|\.\d+)(?:[eE][+-]?\d+)?$")


class SnbtParser:
    def __init__(self, text: str) -> None:
        self.s = text
        self.n = len(text)
        self.i = 0

    def skip_ws(self) -> None:
        while self.i < self.n and self.s[self.i].isspace():
            self.i += 1

    def parse(self) -> Any:
        self.skip_ws()
        val = self.parse_value()
        self.skip_ws()
        if self.i != self.n:
            raise ValueError(f"Trailing characters at pos {self.i}: {self.s[self.i:self.i+40]!r}")
        return val

    def parse_value(self) -> Any:
        self.skip_ws()
        if self.i >= self.n:
            raise ValueError("Unexpected end of SNBT")
        ch = self.s[self.i]
        if ch == "{":
            return self.parse_compound()
        if ch == "[":
            return self.parse_list_or_array()
        if ch in ('"', "'"):
            return NbtPrimitive("str", self.parse_quoted_string())
        return self.parse_unquoted()

    def parse_compound(self) -> dict[str, Any]:
        assert self.s[self.i] == "{"
        self.i += 1
        out: dict[str, Any] = {}
        self.skip_ws()
        if self.i < self.n and self.s[self.i] == "}":
            self.i += 1
            return out
        while True:
            self.skip_ws()
            if self.s[self.i] in ('"', "'"):
                key = self.parse_quoted_string()
            else:
                key = self.parse_unquoted_key()
            self.skip_ws()
            if self.i >= self.n or self.s[self.i] != ":":
                raise ValueError(f"Expected ':' after key {key!r} at pos {self.i}")
            self.i += 1
            val = self.parse_value()
            out[key] = val
            self.skip_ws()
            if self.i < self.n and self.s[self.i] == ",":
                self.i += 1
                self.skip_ws()
                if self.i < self.n and self.s[self.i] == "}":
                    self.i += 1
                    return out
                continue
            if self.i < self.n and self.s[self.i] == "}":
                self.i += 1
                return out
            raise ValueError(f"Expected ',' or '}}' at pos {self.i}: {self.s[self.i:self.i+30]!r}")

    def parse_list_or_array(self) -> Any:
        assert self.s[self.i] == "["
        # Check for typed array prefix: [B; [I; [L;
        if self.i + 2 < self.n and self.s[self.i + 1] in ("B", "I", "L") and self.s[self.i + 2] == ";":
            prefix = self.s[self.i + 1]
            self.i += 3
            items: list[NbtPrimitive] = []
            self.skip_ws()
            if self.i < self.n and self.s[self.i] == "]":
                self.i += 1
                return NbtTypedArray(prefix, tuple(items))
            while True:
                val = self.parse_value()
                if not isinstance(val, NbtPrimitive):
                    raise ValueError(f"Expected primitive inside [{prefix}; ...] array")
                items.append(val)
                self.skip_ws()
                if self.i < self.n and self.s[self.i] == ",":
                    self.i += 1
                    self.skip_ws()
                    if self.i < self.n and self.s[self.i] == "]":
                        self.i += 1
                        return NbtTypedArray(prefix, tuple(items))
                    continue
                if self.i < self.n and self.s[self.i] == "]":
                    self.i += 1
                    return NbtTypedArray(prefix, tuple(items))
                raise ValueError(f"Expected ',' or ']' in typed array at pos {self.i}")

        self.i += 1
        out: list[Any] = []
        self.skip_ws()
        if self.i < self.n and self.s[self.i] == "]":
            self.i += 1
            return out
        while True:
            out.append(self.parse_value())
            self.skip_ws()
            if self.i < self.n and self.s[self.i] == ",":
                self.i += 1
                self.skip_ws()
                if self.i < self.n and self.s[self.i] == "]":
                    self.i += 1
                    return out
                continue
            if self.i < self.n and self.s[self.i] == "]":
                self.i += 1
                return out
            raise ValueError(f"Expected ',' or ']' in list at pos {self.i}: {self.s[self.i:self.i+30]!r}")

    def parse_quoted_string(self) -> str:
        quote = self.s[self.i]
        self.i += 1
        buf: list[str] = []
        while self.i < self.n:
            ch = self.s[self.i]
            if ch == "\\":
                self.i += 1
                if self.i >= self.n:
                    raise ValueError("Unterminated escape in string")
                esc = self.s[self.i]
                if esc == "n":
                    buf.append("\n")
                elif esc == "t":
                    buf.append("\t")
                elif esc == "r":
                    buf.append("\r")
                else:
                    buf.append(esc)
                self.i += 1
            elif ch == quote:
                self.i += 1
                return "".join(buf)
            else:
                buf.append(ch)
                self.i += 1
        raise ValueError("Unterminated quoted string")

    def parse_unquoted_key(self) -> str:
        start = self.i
        while self.i < self.n and self.s[self.i] not in (":", ",", "}", "]", " ", "\t", "\n", "\r"):
            self.i += 1
        if self.i == start:
            raise ValueError(f"Empty key at pos {self.i}")
        return self.s[start:self.i]

    def parse_unquoted(self) -> NbtPrimitive:
        start = self.i
        while self.i < self.n and self.s[self.i] not in (",", "}", "]", " ", "\t", "\n", "\r"):
            self.i += 1
        tok = self.s[start:self.i]
        if not tok:
            raise ValueError(f"Empty unquoted token at pos {self.i}")
        if tok == "true":
            return NbtPrimitive("b", "1b")
        if tok == "false":
            return NbtPrimitive("b", "0b")
        if _RE_BYTE.match(tok):
            return NbtPrimitive("b", tok[:-1] + "b")
        if _RE_SHORT.match(tok):
            return NbtPrimitive("s", tok[:-1] + "s")
        if _RE_LONG.match(tok):
            return NbtPrimitive("l", tok[:-1] + "L")
        if _RE_INT.match(tok):
            return NbtPrimitive("i", tok)
        if _RE_FLOAT.match(tok):
            return NbtPrimitive("f", tok[:-1] + "f")
        if _RE_DOUBLE_SUFFIX.match(tok):
            return NbtPrimitive("d", tok[:-1] + "d")
        if _RE_DOUBLE_BARE.match(tok):
            return NbtPrimitive("d", tok + "d")
        return NbtPrimitive("str", tok)


def parse_snbt(text: str) -> Any:
    return SnbtParser(text).parse()


# ---------------------------------------------------------------------------
# Server Lifecycle
# ---------------------------------------------------------------------------

def prepare_server_dir(run_dir: Path) -> None:
    if run_dir.exists():
        shutil.rmtree(run_dir)
    run_dir.mkdir(parents=True, exist_ok=True)
    (run_dir / "eula.txt").write_text("eula=true\n", encoding="utf-8")
    props = "\n".join([
        "level-name=world",
        "level-type=minecraft:flat",
        f"server-port={SERVER_PORT}",
        "enable-rcon=true",
        f"rcon.port={RCON_PORT}",
        f"rcon.password={RCON_PASSWORD}",
        "online-mode=false",
        "difficulty=normal",
        "gamemode=creative",
        "pvp=false",
        "allow-nether=false",
        "spawn-protection=0",
        "spawn-animals=true",
        "spawn-monsters=true",
        "spawn-npcs=true",
        "generate-structures=false",
        "sync-chunk-writes=false",
        "view-distance=4",
        "simulation-distance=4",
        "max-tick-time=-1",
        "broadcast-rcon-to-ops=false",
    ]) + "\n"
    (run_dir / "server.properties").write_text(props, encoding="utf-8")


def start_vanilla_server(server_jar: Path, run_dir: Path) -> subprocess.Popen[str]:
    cmd = [
        "java",
        "-Xms512M",
        "-Xmx1536M",
        "-jar",
        str(server_jar),
        "--nogui",
    ]
    proc = subprocess.Popen(
        cmd,
        cwd=str(run_dir),
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        bufsize=1,
    )
    assert proc.stdout is not None
    deadline = time.time() + 120.0
    ready = False
    rcon_ready = False
    while time.time() < deadline:
        line = proc.stdout.readline()
        if not line:
            if proc.poll() is not None:
                raise RuntimeError(f"Vanilla server exited early with code {proc.returncode}")
            time.sleep(0.05)
            continue
        if "Done (" in line:
            ready = True
        if "RCON running on" in line:
            rcon_ready = True
        if ready and rcon_ready:
            return proc
    proc.terminate()
    raise TimeoutError("Timed out waiting for Vanilla 1.21.1 server + RCON startup")


def stop_vanilla_server(proc: subprocess.Popen[str], rcon: RconClient | None) -> None:
    if rcon is not None:
        try:
            rcon.command("stop")
        except Exception:
            pass
        rcon.close()
    try:
        proc.wait(timeout=15)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=5)


# ---------------------------------------------------------------------------
# Extraction Helpers
# ---------------------------------------------------------------------------

def extract_data_get_snbt(resp: str) -> str | None:
    marker = "has the following entity data: "
    idx = resp.find(marker)
    if idx != -1:
        return resp[idx + len(marker):].strip()
    marker_b = "has the following block data: "
    idx = resp.find(marker_b)
    if idx != -1:
        return resp[idx + len(marker_b):].strip()
    return None


def probe_entity_once(rcon: RconClient, entity_id: str) -> tuple[dict[str, Any] | None, str]:
    # Clean any stray entities near probe spot first
    rcon.command(f"execute positioned 0 21 0 run tp @e[type={entity_id},distance=..16] 0 -500 0")
    used_item_placeholder = False
    if entity_id == "minecraft:item":
        # Vanilla discards an empty-stack ItemEntity immediately on summon
        summon_resp = rcon.command('summon minecraft:item 0 21 0 {Item:{id:"minecraft:stone",count:1}}')
        used_item_placeholder = True
    else:
        summon_resp = rcon.command(f"summon {entity_id} 0 21 0")
    if "Summoned new" not in summon_resp:
        return None, summon_resp.strip()
    data_resp = rcon.command(f"execute positioned 0 21 0 run data get entity @e[type={entity_id},distance=..16,sort=nearest,limit=1]")
    if "has the following entity data:" not in data_resp:
        # Fallback without distance constraint in case entity teleported/offset on spawn
        data_resp = rcon.command(f"data get entity @n[type={entity_id}]")
    # Immediately move away & kill so it doesn't interfere with subsequent probes
    rcon.command(f"execute positioned 0 21 0 run tp @e[type={entity_id},distance=..16] 0 -500 0")
    rcon.command(f"kill @e[type={entity_id}]")

    snbt_str = extract_data_get_snbt(data_resp)
    if snbt_str is None:
        return None, f"summon={summon_resp.strip()} | data get failed: {data_resp.strip()}"
    parsed = parse_snbt(snbt_str)
    if not isinstance(parsed, dict):
        return None, f"Unexpected non-compound SNBT: {snbt_str[:80]}"
    if used_item_placeholder:
        parsed.pop("Item", None)
    return parsed, "ok"


def filter_entity_compound(raw: dict[str, Any]) -> tuple[dict[str, Any], float | None]:
    health_val: float | None = None
    strip_health = False
    if "Health" in raw:
        h = raw["Health"]
        if isinstance(h, NbtPrimitive) and h.kind in ("f", "d"):
            health_val = float(h.raw.rstrip("fFdD"))
            strip_health = True
    filtered: dict[str, Any] = {}
    for k, v in raw.items():
        if k == "Health":
            if strip_health:
                continue
        elif k in ALWAYS_STRIP_ENTITY_KEYS:
            continue
        if k == "Fire":
            # Keep Fire ONLY if it differs from 0s
            if isinstance(v, NbtPrimitive) and v.kind == "s" and v.raw == "0s":
                continue
        filtered[k] = v
    return filtered, health_val


def probe_all_entities(rcon: RconClient, entity_ids: list[str]) -> dict[str, Any]:
    unsummonable: dict[str, str] = {}
    default_health: dict[str, float] = {}
    random_on_spawn_keys: dict[str, dict[str, list[str]]] = {}
    entities_out: dict[str, Any] = {}

    for idx, eid in enumerate(entity_ids, 1):
        samples: list[dict[str, Any]] = []
        health: float | None = None
        fail_reason: str | None = None

        for _ in range(SUMMON_PROBES):
            raw, status = probe_entity_once(rcon, eid)
            if raw is None:
                fail_reason = status
                break
            filtered, h = filter_entity_compound(raw)
            if h is not None and health is None:
                health = h
            samples.append(filtered)

        if fail_reason is not None or not samples:
            unsummonable[eid] = fail_reason or "unknown"
            continue

        if health is not None:
            default_health[eid] = health

        # Compare keys across all probes to detect random-on-spawn keys
        all_keys = sorted(set().union(*(s.keys() for s in samples)))
        static_defaults: dict[str, Any] = {}
        entity_random: dict[str, list[str]] = {}

        for k in all_keys:
            snbt_vals = [nbt_to_snbt(s[k]) if k in s else "<absent>" for s in samples]
            if len(set(snbt_vals)) == 1 and k in samples[0]:
                static_defaults[k] = samples[0][k]
            else:
                entity_random[k] = snbt_vals

        if entity_random:
            random_on_spawn_keys[eid] = entity_random

        entry: dict[str, Any] = {
            "defaults": nbt_to_json(static_defaults),
            "snbt": nbt_to_snbt(static_defaults),
        }
        if entity_random:
            entry["random_keys"] = sorted(entity_random.keys())
        entities_out[eid] = entry

        if idx % 25 == 0 or idx == len(entity_ids):
            print(f"  [entities] {idx}/{len(entity_ids)} probed ({len(entities_out)} ok, {len(unsummonable)} unsummonable)", flush=True)

    unique_random_keys = sorted({k for m in random_on_spawn_keys.values() for k in m.keys()})
    return {
        "minecraft": "1.21.1",
        "source": "vanilla_1.21.1_rcon_summon_probe",
        "probes_per_entity": SUMMON_PROBES,
        "counts": {
            "total_entity_types": len(entity_ids),
            "extracted": len(entities_out),
            "unsummonable": len(unsummonable),
            "with_default_health": len(default_health),
            "entities_with_random_keys": len(random_on_spawn_keys),
            "unique_random_keys": len(unique_random_keys),
        },
        "stripped_runtime_keys": sorted(ALWAYS_STRIP_ENTITY_KEYS) + ["Fire (when 0s)"],
        "unsummonable": unsummonable,
        "default_health": dict(sorted(default_health.items())),
        "unique_random_keys": unique_random_keys,
        "random_on_spawn_keys": dict(sorted(random_on_spawn_keys.items())),
        "entities": dict(sorted(entities_out.items())),
    }


def probe_all_block_entities(rcon: RconClient, block_names: list[str]) -> dict[str, Any]:
    by_be_id: dict[str, dict[str, Any]] = {}
    failed_blocks: dict[str, str] = {}

    for idx, bname in enumerate(block_names, 1):
        full_block = bname if ":" in bname else f"minecraft:{bname}"
        rcon.command("setblock 2 21 2 minecraft:air replace")
        set_resp = rcon.command(f"setblock 2 21 2 {full_block} replace")
        data_resp = rcon.command("data get block 2 21 2")
        rcon.command("setblock 2 21 2 minecraft:air replace")

        snbt_str = extract_data_get_snbt(data_resp)
        if snbt_str is None:
            failed_blocks[full_block] = f"set={set_resp.strip()} | data={data_resp.strip()}"
            continue

        parsed = parse_snbt(snbt_str)
        if not isinstance(parsed, dict):
            failed_blocks[full_block] = f"non-compound: {snbt_str[:80]}"
            continue

        filtered = {k: v for k, v in parsed.items() if k not in STRIP_BE_KEYS}
        be_id_val = filtered.get("id")
        if isinstance(be_id_val, NbtPrimitive) and be_id_val.kind == "str":
            be_id = be_id_val.raw
        else:
            be_id = f"unknown:{bname}"

        canon_snbt = nbt_to_snbt(filtered)
        canon_json = nbt_to_json(filtered)

        if be_id not in by_be_id:
            by_be_id[be_id] = {
                "representative_block": full_block,
                "blocks": [full_block],
                "defaults": canon_json,
                "snbt": canon_snbt,
                "_all": {full_block: (canon_json, canon_snbt)},
            }
        else:
            entry = by_be_id[be_id]
            entry["blocks"].append(full_block)
            entry["_all"][full_block] = (canon_json, canon_snbt)

        if idx % 40 == 0 or idx == len(block_names):
            print(f"  [block_entities] {idx}/{len(block_names)} blocks probed ({len(by_be_id)} BE types, {len(failed_blocks)} failed)", flush=True)

    # Finalize representative block (prefer exact match with BE id when present)
    for be_id, entry in by_be_id.items():
        all_map = entry.pop("_all")
        rep = be_id if be_id in all_map else entry["blocks"][0]
        rep_json, rep_snbt = all_map[rep]
        entry["representative_block"] = rep
        entry["defaults"] = rep_json
        entry["snbt"] = rep_snbt
        overrides = {
            blk: {"defaults": j, "snbt": s}
            for blk, (j, s) in sorted(all_map.items())
            if s != rep_snbt
        }
        if overrides:
            entry["per_block_overrides"] = overrides

    return {
        "minecraft": "1.21.1",
        "source": "vanilla_1.21.1_rcon_setblock_probe",
        "counts": {
            "total_blocks_probed": len(block_names),
            "block_entity_types_extracted": len(by_be_id),
            "failed_blocks": len(failed_blocks),
        },
        "stripped_keys": sorted(STRIP_BE_KEYS),
        "failed_blocks": failed_blocks,
        "block_entities": dict(sorted(by_be_id.items())),
    }


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Extract Vanilla 1.21.1 entity and block-entity default NBT tables via RCON."
    )
    parser.add_argument(
        "--vanilla-jar",
        type=Path,
        required=True,
        help="Path to the Vanilla 1.21.1 server.jar",
    )
    parser.add_argument(
        "--assets-dir",
        type=Path,
        default=DEFAULT_ASSETS_DIR,
        help="Directory containing vanilla_world_facts_1211.json and block_entity_facts_1211.json",
    )
    parser.add_argument(
        "--out-dir",
        type=Path,
        default=DEFAULT_ASSETS_DIR,
        help="Output directory for vanilla_entity_defaults_1211.json and vanilla_block_entity_defaults_1211.json",
    )
    parser.add_argument(
        "--run-dir",
        type=Path,
        default=None,
        help="Optional scratch directory for the temporary Vanilla server (defaults to a temp dir)",
    )
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    server_jar: Path = args.vanilla_jar
    assets_dir: Path = args.assets_dir
    out_dir: Path = args.out_dir
    world_facts_path = assets_dir / "vanilla_world_facts_1211.json"
    be_facts_path = assets_dir / "block_entity_facts_1211.json"
    entity_out_path = out_dir / "vanilla_entity_defaults_1211.json"
    be_out_path = out_dir / "vanilla_block_entity_defaults_1211.json"

    if not server_jar.exists():
        print(f"ERROR: Vanilla server jar not found at {server_jar}", file=sys.stderr)
        return 1

    world_facts = json.loads(world_facts_path.read_text(encoding="utf-8"))
    entity_ids = sorted(e["id"] for e in world_facts["entity_types"])

    be_facts = json.loads(be_facts_path.read_text(encoding="utf-8"))
    block_names = sorted(be_facts["blocks"])

    out_dir.mkdir(parents=True, exist_ok=True)
    temp_ctx = tempfile.TemporaryDirectory(prefix="megu-nbt-defaults-") if args.run_dir is None else None
    run_dir = Path(temp_ctx.name) if temp_ctx is not None else args.run_dir

    print(f"Loaded {len(entity_ids)} entity types and {len(block_names)} block entity blocks.", flush=True)
    print(f"Preparing temporary Vanilla 1.21.1 server in {run_dir}...", flush=True)
    prepare_server_dir(run_dir)

    proc = start_vanilla_server(server_jar, run_dir)
    rcon: RconClient | None = None
    try:
        rcon = RconClient(RCON_HOST, RCON_PORT, RCON_PASSWORD)
        rcon.connect()
        print("Connected to RCON. Configuring flat world and freezing ticks...", flush=True)

        setup_cmds = [
            "gamerule doMobSpawning false",
            "gamerule doDaylightCycle false",
            "gamerule doWeatherCycle false",
            "gamerule doFireTick false",
            "gamerule mobGriefing false",
            "gamerule randomTickSpeed 0",
            "time set 18000",
            "weather clear 1000000",
            "forceload add -16 -16 16 16",
            "fill -10 20 -10 10 20 10 minecraft:stone",
            "fill -10 21 -10 10 35 10 minecraft:air",
            "tick freeze",
        ]
        for c in setup_cmds:
            rcon.command(c)

        print("Probing all entity types...", flush=True)
        entity_result = probe_all_entities(rcon, entity_ids)

        print("Probing all block entity blocks...", flush=True)
        be_result = probe_all_block_entities(rcon, block_names)

        entity_out_path.write_text(
            json.dumps(entity_result, indent=2, ensure_ascii=False) + "\n",
            encoding="utf-8",
        )
        be_out_path.write_text(
            json.dumps(be_result, indent=2, ensure_ascii=False) + "\n",
            encoding="utf-8",
        )
        print(f"Wrote {entity_out_path} ({entity_out_path.stat().st_size} bytes)", flush=True)
        print(f"Wrote {be_out_path} ({be_out_path.stat().st_size} bytes)", flush=True)
    finally:
        print("Shutting down temporary Vanilla 1.21.1 server...", flush=True)
        stop_vanilla_server(proc, rcon)
        if temp_ctx is not None:
            temp_ctx.cleanup()

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
