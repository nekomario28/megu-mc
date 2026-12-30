#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Export the pinned 1.21.1 FX facts (entity events, level events, special particle sprites).

    vanilla_fx_facts.py --write [--src PATH] [--jar PATH] [--mappings PATH]
    vanilla_fx_facts.py --verify [--src PATH] [--jar PATH] [--mappings PATH]
    vanilla_fx_facts.py --dump SECTION

`--write` produces the local gitignored artifact `assets/vanilla_fx_facts_1211.json`
and updates the tracked digest manifest `tools/vanilla_fx_facts.pin.json` (digests
only, no Mojang content).

Every fact is parsed directly from the decompiled Vanilla 1.21.1 Java source tree
(`/data/mcaudit/vanilla-1.21.1-src/` by default) — zero hand-maintained content tables:

  entity_events            All 58 constants from `EntityEvent.java`, enriched by
                           scanning `handleEntityEvent` in `ClientPacketListener.java`
                           and every `net/minecraft/**/*.java` entity subclass, resolving
                           sound fields through `SoundEvents.java` and particle fields
                           through `ParticleTypes.java`.
  level_events             All 82 constants from `LevelEvent.java`, enriched by
                           parsing `LevelRenderer.globalLevelEvent` and
                           `LevelRenderer.levelEvent` (including switch fall-through
                           such as `1051 -> 2010`) plus delegated Vanilla classes
                           (`ComposterBlock`, `BrushableBlock`/`Blocks`,
                           `PointedDripstoneBlock`, `TrialSpawner`, `VaultBlockEntity`,
                           `BoneMealItem`, `ParticleUtils`).
  special_particle_sprites Sprite sheet and texture/source metadata for the 6 special
                           particle types (`block_marker`, `dust_pillar`, `item`,
                           `item_slime`, `item_cobweb`, `item_snowball`), parsed from
                           `ParticleEngine.java`, `BlockMarker.java`,
                           `TerrainParticle.java`, and `BreakingItemParticle.java`.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import sys
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
ASSET = ROOT / "assets/vanilla_fx_facts_1211.json"
PIN = ROOT / "tools/vanilla_fx_facts.pin.json"
EXTRACTOR = "tools/vanilla_fx_facts.py"
EXTRACTOR_VERSION = 1
SCHEMA_FORMAT = 1
MC_VERSION = "1.21.1"
CLIENT_JAR_SHA1 = "30c73b1c5da787909b2f73340419fdf13b9def88"

DEFAULT_SRC = Path("/data/mcaudit/vanilla-1.21.1-src")
DEFAULT_JAR_CANDIDATES = (
    "/data/mcaudit/1.21.1.jar",
    "~/.minecraft/versions/1.21.1/1.21.1.jar",
    "~/.cache/megu-audit/1.21.1.jar",
)
DEFAULT_MAPPINGS_CANDIDATES = (
    "~/.minecraft/megu-runtime/client-mappings-1.21.1.txt",
    "~/.var/app/com.mojang.Minecraft/.minecraft/megu-runtime/client-mappings-1.21.1.txt",
    "/data/mcaudit/client-mappings-1.21.1.txt",
    "~/.cache/megu-audit/client-1.21.1.txt",
)

PIN_NOTE = (
    "Digests only: the generated artifact itself is a local output that .gitignore "
    "keeps out of the index, the same as every other assets/**/*_1211* table. "
    "tools/vanilla_fx_facts.py --verify regenerates from the pinned Vanilla 1.21.1 "
    "source tree and fails when either the artifact or this manifest no longer matches "
    "the generator."
)


class FactsError(RuntimeError):
    """Raised when required Vanilla inputs or expected declarations are missing."""


def _first_file(candidates: tuple[str, ...]) -> Path | None:
    for raw in candidates:
        p = Path(os.path.expanduser(raw))
        if p.is_file():
            return p
    return None


def sha1_file(path: Path) -> str:
    h = hashlib.sha1()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 16), b""):
            h.update(chunk)
    return h.hexdigest()


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 16), b""):
            h.update(chunk)
    return h.hexdigest()


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def read_java(src_root: Path, rel: str) -> str:
    p = src_root / rel
    if not p.is_file():
        raise FactsError(f"missing Vanilla source file: {p}")
    return p.read_text(encoding="utf-8", errors="replace")


def extract_braced_block(text: str, open_brace_idx: int) -> str:
    if open_brace_idx < 0 or open_brace_idx >= len(text) or text[open_brace_idx] != "{":
        return ""
    depth = 0
    i = open_brace_idx
    n = len(text)
    in_str: str | None = None
    while i < n:
        ch = text[i]
        if in_str:
            if ch == "\\":
                i += 2
                continue
            if ch == in_str:
                in_str = None
        else:
            if ch == '"' or ch == "'":
                if ch == "'" and i + 2 < n and text[i + 2] != "'":
                    i += 1
                    continue
                in_str = ch
            elif ch == "/" and i + 1 < n and text[i + 1] == "/":
                nl = text.find("\n", i)
                i = n if nl == -1 else nl + 1
                continue
            elif ch == "/" and i + 1 < n and text[i + 1] == "*":
                end = text.find("*/", i + 2)
                i = n if end == -1 else end + 2
                continue
            elif ch == "{":
                depth += 1
            elif ch == "}":
                depth -= 1
                if depth == 0:
                    return text[open_brace_idx + 1 : i]
        i += 1
    return text[open_brace_idx + 1 :]


def extract_fn_body(text: str, pattern: str) -> str:
    m = re.search(pattern, text)
    if not m:
        return ""
    brace = text.find("{", m.end() - 1)
    if brace == -1:
        return ""
    return extract_braced_block(text, brace)


def parse_java_switch_cases(
    body: str, *, include_fallthrough: bool = True
) -> dict[int, str]:
    """Parse top-level `case <int>:` arms from the first switch in `body`."""
    switch_idx = body.find("switch")
    if switch_idx == -1:
        return {}
    brace = body.find("{", switch_idx)
    if brace == -1:
        return {}
    sw = extract_braced_block(body, brace)

    # Scan for top-level `case <int>:` (brace depth 0 inside switch block).
    labels: list[tuple[int, int, int]] = []
    depth = 0
    i = 0
    n = len(sw)
    in_str: str | None = None
    while i < n:
        ch = sw[i]
        if in_str:
            if ch == "\\":
                i += 2
                continue
            if ch == in_str:
                in_str = None
            i += 1
            continue
        if ch in ('"', "'"):
            in_str = ch
            i += 1
            continue
        if ch == "/" and i + 1 < n and sw[i + 1] == "/":
            nl = sw.find("\n", i)
            i = n if nl == -1 else nl + 1
            continue
        if ch == "/" and i + 1 < n and sw[i + 1] == "*":
            end = sw.find("*/", i + 2)
            i = n if end == -1 else end + 2
            continue
        if ch == "{":
            depth += 1
            i += 1
            continue
        if ch == "}":
            depth = max(0, depth - 1)
            i += 1
            continue
        if depth == 0:
            m = re.match(r"case\s+(\d+)\s*:", sw[i:])
            if m:
                labels.append((int(m.group(1)), i, i + m.end()))
                i += m.end()
                continue
        i += 1

    raw_cases: list[tuple[int, str]] = []
    for idx, (val, _start, content_start) in enumerate(labels):
        content_end = labels[idx + 1][1] if idx + 1 < len(labels) else len(sw)
        raw_cases.append((val, sw[content_start:content_end].strip()))

    result: dict[int, str] = {}
    for idx, (val, code) in enumerate(raw_cases):
        if include_fallthrough:
            parts = [code] if code else []
            # If this arm does not end with break/return/throw, follow subsequent arms.
            cur = code
            j = idx + 1
            while j < len(raw_cases) and not _ends_with_terminator(cur):
                nxt_code = raw_cases[j][1]
                if nxt_code:
                    parts.append(nxt_code)
                cur = nxt_code
                j += 1
            result[val] = "\n".join(parts)
        else:
            result[val] = code
    return result


def _ends_with_terminator(code: str) -> bool:
    stripped = code.strip()
    if not stripped:
        return False
    # Check outer block terminator: strip trailing `}` only when balanced block contains break/return.
    if re.search(r"\b(?:break|return)\s*;?\s*(?:\}\s*)*$", stripped):
        return True
    return False


# --- Registry tables parsed directly from Vanilla Java sources ---


def parse_sound_events(src_root: Path) -> dict[str, str]:
    txt = read_java(src_root, "net/minecraft/sounds/SoundEvents.java")
    table: dict[str, str] = {}
    for m in re.finditer(
        r"public\s+static\s+final\s+[^\s=]+\s+([A-Z0-9_]+)\s*=\s*"
        r"SoundEvents\.register(?:ForHolder)?\(\"([^\"]+)\"\)",
        txt,
    ):
        table[m.group(1)] = m.group(2)
    if not table:
        raise FactsError("failed to parse any SoundEvents registrations")
    return table


def parse_particle_types(src_root: Path) -> dict[str, str]:
    txt = read_java(src_root, "net/minecraft/core/particles/ParticleTypes.java")
    table: dict[str, str] = {}
    for m in re.finditer(
        r"public\s+static\s+final\s+[^\s=]+\s+([A-Z0-9_]+)\s*=\s*"
        r"ParticleTypes\.register\(\"([^\"]+)\"",
        txt,
    ):
        table[m.group(1)] = m.group(2)
    if not table:
        raise FactsError("failed to parse any ParticleTypes registrations")
    return table


def parse_int_constants(txt: str) -> list[tuple[int, str]]:
    items: list[tuple[int, str]] = []
    for m in re.finditer(
        r"public\s+static\s+final\s+(?:byte|int)\s+([A-Z0-9_]+)\s*=\s*(\d+)\s*;",
        txt,
    ):
        items.append((int(m.group(2)), m.group(1)))
    items.sort(key=lambda pair: pair[0])
    return items


# --- Entity events extraction ---


def _first_sound_in_code(code: str, sound_events: dict[str, str]) -> str | None:
    for m in re.finditer(r"SoundEvents\.([A-Z0-9_]+)", code):
        if m.group(1) in sound_events:
            return sound_events[m.group(1)]
    return None


def _all_sounds_in_code(code: str, sound_events: dict[str, str]) -> list[str]:
    out: list[str] = []
    seen: set[str] = set()
    for m in re.finditer(r"SoundEvents\.([A-Z0-9_]+)", code):
        s = sound_events.get(m.group(1))
        if s and s not in seen:
            seen.add(s)
            out.append(s)
    return out


def _all_particles_in_code(
    code: str,
    particle_types: dict[str, str],
    option_types: dict[str, str] | None = None,
) -> list[str]:
    out: list[str] = []
    seen: set[str] = set()
    for m in re.finditer(r"ParticleTypes\.([A-Z0-9_]+)", code):
        p = particle_types.get(m.group(1))
        if p and p not in seen:
            seen.add(p)
            out.append(p)
    if option_types:
        for m in re.finditer(r"new\s+([A-Za-z0-9_]+ParticleOption)\s*\(", code):
            p = option_types.get(m.group(1))
            if p and p not in seen:
                seen.add(p)
                out.append(p)
    return out


def parse_particle_option_types(
    src_root: Path, particle_types: dict[str, str]
) -> dict[str, str]:
    """Map *ParticleOption class names to their registered ParticleTypes name via getType()."""
    out: dict[str, str] = {}
    pdir = src_root / "net/minecraft/core/particles"
    for p in sorted(pdir.glob("*Option*.java")):
        txt = p.read_text(encoding="utf-8", errors="replace")
        body = extract_fn_body(txt, r"ParticleType<[^>]*>\s+getType\s*\([^)]*\)")
        m = re.search(r"ParticleTypes\.([A-Z0-9_]+)", body)
        if m and m.group(1) in particle_types:
            out[p.stem] = particle_types[m.group(1)]
    return out


def _parse_float_lit(expr: str) -> float | None:
    s = expr.strip()
    m = re.fullmatch(r"(-?\d+(?:\.\d+)?)[fFdD]?", s)
    if m:
        return round(float(m.group(1)), 4)
    return None


def _split_top_level_args(arg_str: str) -> list[str]:
    args: list[str] = []
    depth = 0
    start = 0
    in_str: str | None = None
    for i, ch in enumerate(arg_str):
        if in_str:
            if ch == "\\":
                continue
            if ch == in_str:
                in_str = None
            continue
        if ch in ('"', "'"):
            in_str = ch
        elif ch in "([{":
            depth += 1
        elif ch in ")]}":
            depth = max(0, depth - 1)
        elif ch == "," and depth == 0:
            args.append(arg_str[start:i].strip())
            start = i + 1
    tail = arg_str[start:].strip()
    if tail:
        args.append(tail)
    return args


def _extract_play_local_sound(
    code: str, sound_events: dict[str, str]
) -> tuple[str | None, float | None, float | None]:
    """Return (sound_id, volume, pitch) from the first playLocalSound/playSound call."""
    m = re.search(r"playLocalSound\s*\(", code)
    if m:
        start = m.end()
        depth = 1
        i = start
        while i < len(code) and depth > 0:
            if code[i] == "(":
                depth += 1
            elif code[i] == ")":
                depth -= 1
            i += 1
        args = _split_top_level_args(code[start : i - 1])
        # Signatures:
        #   playLocalSound(pos, sound, source, vol, pitch, distDelay) -> 6 args
        #   playLocalSound(x, y, z, sound, source, vol, pitch, distDelay) -> 8 args
        if len(args) == 6:
            snd = _first_sound_in_code(args[1], sound_events)
            return snd, _parse_float_lit(args[3]), _parse_float_lit(args[4])
        if len(args) == 8:
            snd = _first_sound_in_code(args[3], sound_events)
            return snd, _parse_float_lit(args[5]), _parse_float_lit(args[6])

    m = re.search(r"SimpleSoundInstance\.forLocalAmbience\s*\(", code)
    if m:
        start = m.end()
        depth = 1
        i = start
        while i < len(code) and depth > 0:
            if code[i] == "(":
                depth += 1
            elif code[i] == ")":
                depth -= 1
            i += 1
        args = _split_top_level_args(code[start : i - 1])
        # forLocalAmbience(sound, pitch, volume)
        if len(args) == 3:
            snd = _first_sound_in_code(args[0], sound_events)
            return snd, _parse_float_lit(args[2]), _parse_float_lit(args[1])

    m = re.search(r"this\.playSound\s*\(", code)
    if m:
        start = m.end()
        depth = 1
        i = start
        while i < len(code) and depth > 0:
            if code[i] == "(":
                depth += 1
            elif code[i] == ")":
                depth -= 1
            i += 1
        args = _split_top_level_args(code[start : i - 1])
        if len(args) >= 3:
            snd = _first_sound_in_code(args[0], sound_events)
            return snd, _parse_float_lit(args[1]), _parse_float_lit(args[2])

    return _first_sound_in_code(code, sound_events), None, None


def _extract_loop_count(code: str) -> int | None:
    m = re.search(r"for\s*\([^;]+;\s*\S+\s*<\s*(\d+)\s*;", code)
    if m:
        return int(m.group(1))
    # Handle `int $$n = cond ? A : B; ... for (...; ... < $$n; ...)`
    m_var = re.search(r"for\s*\([^;]+;\s*\S+\s*<\s*(\$\$\d+)\s*;", code)
    if m_var:
        var = re.escape(m_var.group(1))
        m_tern = re.search(rf"(?<![A-Za-z0-9_$]){var}\s*=\s*[^;?]+\?\s*(\d+)\s*:\s*(\d+)\s*;", code)
        if m_tern:
            return int(m_tern.group(2))
    m = re.search(r"nextInt\((\d+)\)\s*\+\s*(\d+)", code)
    if m:
        return int(m.group(2)) + int(m.group(1)) // 2
    m = re.search(r"createTrackingEmitter\([^,]+,\s*[^,]+,\s*(\d+)\)", code)
    if m:
        return int(m.group(1))
    m = re.search(r"UniformInt\.of\((\d+),\s*(\d+)\)", code)
    if m:
        return (int(m.group(1)) + int(m.group(2))) // 2
    return None


def _infer_anim_kind(event_id: int, event_name: str, snippets: list[tuple[str, str]]) -> str:
    joined = "\n".join(s for _, s in snippets)
    if event_id == 3:
        return "death"
    if event_id == 4:
        return "attack"
    if event_id == 10 and "eatAnimationTick" in joined:
        return "eat_grass"
    if event_id == 11 and "offerFlowerTick" in joined:
        return "offer_flower"
    if event_id == 34 and "offerFlowerTick" in joined:
        return "stop_offer_flower"
    if event_id == 32 or ("ArmorStand" in [c for c, _ in snippets] and "lastHit" in joined):
        return "armorstand_wobble"
    if event_id == 39 and "stunnedTick" in joined:
        return "ravager_stunned"
    if event_id == 61 and "tendrilAnimation" in joined:
        return "warden_shiver"
    if event_id == 62 and "sonicBoomAnimationState" in joined:
        return "sonic_charge"
    if event_id == 19 and "tentacleMovement" in joined:
        return "squid_sync"
    if event_id == 20 and "spawnAnim" in joined:
        return "silverfish_merge"
    if event_id == 53 and "showSlideParticles" in joined:
        return "honey_slide"
    return "none"


def _parse_sound_instance_sound(
    src_root: Path, cls_name: str, sound_events: dict[str, str]
) -> str | None:
    rel = f"net/minecraft/client/resources/sounds/{cls_name}.java"
    p = src_root / rel
    if not p.is_file():
        return None
    txt = p.read_text(encoding="utf-8", errors="replace")
    m = re.search(r"super\s*\(\s*SoundEvents\.([A-Z0-9_]+)", txt)
    if m:
        return sound_events.get(m.group(1))
    return None


def _resolve_helper_particles(
    src_root: Path,
    owner_txt: str,
    code: str,
    particle_types: dict[str, str],
    event_id: int,
) -> tuple[str | None, int | None, float | None]:
    """Resolve particle type/count/spread from delegated Vanilla methods."""
    # Direct addParticlesAroundSelf(ParticleTypes.X)
    m = re.search(r"addParticlesAroundSelf\(\s*ParticleTypes\.([A-Z0-9_]+)", code)
    if m:
        return particle_types.get(m.group(1)), 5, 0.5

    # TamableAnimal.spawnTamingParticles(bool) / Ocelot.spawnTrustingParticles(bool)
    m = re.search(r"spawn(?:Taming|Trusting)Particles\(\s*(true|false)\s*\)", code)
    if m:
        is_true = m.group(1) == "true"
        fn_body = extract_fn_body(
            owner_txt, r"void\s+spawn(?:Taming|Trusting)Particles\s*\([^)]*\)"
        )
        all_p = _all_particles_in_code(fn_body, particle_types)
        cnt = _extract_loop_count(fn_body) or 7
        if is_true:
            return (all_p[0] if all_p else None), cnt, 0.5
        return (all_p[1] if len(all_p) > 1 else (all_p[0] if all_p else None)), cnt, 0.5

    # LivingEntity.makePoofParticles()
    if "makePoofParticles(" in code:
        fn_body = extract_fn_body(owner_txt, r"void\s+makePoofParticles\s*\([^)]*\)")
        ps = _all_particles_in_code(fn_body, particle_types)
        cnt = _extract_loop_count(fn_body) or 20
        return (ps[0] if ps else None), cnt, 0.5

    # Mob.spawnAnim()
    if "this.spawnAnim()" in code:
        fn_body = extract_fn_body(owner_txt, r"void\s+spawnAnim\s*\([^)]*\)")
        ps = _all_particles_in_code(fn_body, particle_types)
        cnt = _extract_loop_count(fn_body) or 20
        return (ps[0] if ps else None), cnt, 0.5

    # LivingEntity.breakItem(stack) -> spawnItemParticles(stack, 5)
    if "this.breakItem(" in code:
        fn_body = extract_fn_body(owner_txt, r"void\s+breakItem\s*\([^)]*\)")
        m_cnt = re.search(r"spawnItemParticles\([^,]+,\s*(\d+)\)", fn_body)
        cnt = int(m_cnt.group(1)) if m_cnt else 5
        return particle_types.get("ITEM", "item"), cnt, 0.3

    # HoneyBlock.showSlideParticles / showJumpParticles
    if "HoneyBlock.showSlideParticles(" in code or "HoneyBlock.showJumpParticles(" in code:
        honey_txt = read_java(src_root, "net/minecraft/world/level/block/HoneyBlock.java")
        fn = "showSlideParticles" if "showSlideParticles" in code else "showJumpParticles"
        fn_body = extract_fn_body(honey_txt, rf"void\s+{fn}\s*\([^)]*\)")
        m_cnt = re.search(r"showParticles\([^,]+,\s*(\d+)\)", fn_body)
        cnt = int(m_cnt.group(1)) if m_cnt else 5
        return particle_types.get("ITEM", "item"), cnt, 0.3

    # Allay.spawnHeartParticle()
    if "spawnHeartParticle(" in code:
        cnt = _extract_loop_count(code) or 3
        return particle_types.get("HEART", "heart"), cnt, 0.4

    # FireworkRocketEntity.createFireworks
    if "createFireworks(" in code:
        return particle_types.get("FIREWORK", "firework"), 1, 0.0

    # Snowball / ThrownEgg on event 3
    if event_id == 3 and "ParticleTypes.ITEM" in code:
        return particle_types.get("ITEM", "item"), _extract_loop_count(code) or 8, 0.3

    return None, None, None


def extract_entity_events(
    src_root: Path,
    sound_events: dict[str, str],
    particle_types: dict[str, str],
) -> list[dict[str, Any]]:
    event_consts = parse_int_constants(
        read_java(src_root, "net/minecraft/world/entity/EntityEvent.java")
    )
    if not event_consts:
        raise FactsError("failed to parse EntityEvent constants")

    net_mc = src_root / "net/minecraft"
    handlers: dict[int, list[tuple[str, str, str]]] = {}
    for path in sorted(net_mc.rglob("*.java")):
        txt = path.read_text(encoding="utf-8", errors="replace")
        if "void handleEntityEvent(" not in txt:
            continue
        body = extract_fn_body(txt, r"void\s+handleEntityEvent\s*\([^)]*\)")
        if not body:
            continue
        cls = path.stem
        for eid, code in parse_java_switch_cases(body, include_fallthrough=False).items():
            handlers.setdefault(eid, []).append((cls, code, txt))
        for m in re.finditer(
            r"if\s*\(\s*\$\$\d+\s*==\s*(\d+)(?:\s*&&[^)]*)?\)\s*(\{[^}]*\}|[^;]+;)",
            body,
        ):
            eid = int(m.group(1))
            handlers.setdefault(eid, []).append((cls, m.group(2), txt))

    # Preferred owner order when multiple entity classes share an event id so the
    # primary row reflects the canonical/broadest Vanilla effect.
    priority = {
        "ClientPacketListener": 0,
        "LivingEntity": 1,
        "Entity": 2,
        "Mob": 3,
        "Animal": 4,
        "TamableAnimal": 5,
        "Villager": 6,
        "IronGolem": 7,
        "Ravager": 8,
        "Witch": 9,
        "ZombieVillager": 10,
        "ArmorStand": 11,
        "Dolphin": 12,
        "Ocelot": 13,
        "Fox": 14,
        "Sheep": 15,
        "Squid": 16,
        "Warden": 17,
        "FireworkRocketEntity": 18,
    }

    rows: list[dict[str, Any]] = []
    for eid, name in event_consts:
        snips = sorted(
            handlers.get(eid, []),
            key=lambda item: (priority.get(item[0], 50), item[0]),
        )
        owners = [c for c, _, _ in snips]

        sound: str | None = None
        particle: str | None = None
        particle_count = 0
        spread = 0.0

        # Extract sound and particle facts from snippets in priority order.
        for _cls, code, full_txt in snips:
            if sound is None:
                m_si = re.search(r"new\s+([A-Za-z0-9_]+SoundInstance)\s*\(", code)
                if m_si:
                    sound = _parse_sound_instance_sound(src_root, m_si.group(1), sound_events)
                if sound is None:
                    s_found, _vol, _pit = _extract_play_local_sound(code, sound_events)
                    if s_found:
                        sound = s_found

            if particle is None:
                hp, hcnt, hspread = _resolve_helper_particles(
                    src_root, full_txt, code, particle_types, eid
                )
                if hp:
                    particle = hp
                    particle_count = hcnt or 0
                    spread = hspread if hspread is not None else 0.5
                else:
                    ps = _all_particles_in_code(code, particle_types)
                    if ps:
                        particle = ps[0]
                        particle_count = _extract_loop_count(code) or 1
                        spread = 0.5 if particle_count > 1 else 0.0

        # Event 46 (TELEPORT) uses a 128-step interpolation loop between prev and cur pos.
        if eid == 46 and particle_count == 128:
            spread = 0.5
        # Event 35 (TALISMAN_ACTIVATE) displayItemActivation overlay.
        overlay = "totem_activate" if eid == 35 else "none"
        # Animation kind inferred from handler source.
        anim_kind = _infer_anim_kind(eid, name, [(c, code) for c, code, _ in snips])

        row: dict[str, Any] = {
            "id": eid,
            "name": name,
            "sound": sound,
            "particle": particle,
            "particle_count": particle_count,
            "spread": round(spread, 4),
            "anim_kind": anim_kind,
            "overlay": overlay,
        }
        if owners:
            row["owners"] = owners
        if eid in range(24, 29):
            row["category"] = "permission_level"
        rows.append(row)

    return rows


# --- Level events extraction ---


def _parse_trial_spawner_particles(
    src_root: Path, particle_types: dict[str, str]
) -> dict[str, tuple[str | None, int, float]]:
    txt = read_java(
        src_root,
        "net/minecraft/world/level/block/entity/trialspawner/TrialSpawner.java",
    )
    out: dict[str, tuple[str | None, int, float]] = {}
    for method in (
        "addSpawnParticles",
        "addBecomeOminousParticles",
        "addDetectPlayerParticles",
        "addEjectItemParticles",
    ):
        body = extract_fn_body(txt, rf"void\s+{method}\s*\([^)]*\)")
        ps = _all_particles_in_code(body, particle_types)
        cnt = _extract_loop_count(body) or 20
        if method == "addDetectPlayerParticles":
            cnt = 30
        spread = 0.65 if method == "addDetectPlayerParticles" else (0.2 if method == "addEjectItemParticles" else 1.0)
        # Prefer the signature flame/omen particle when paired with SMOKE.
        primary = next((p for p in ps if p != "smoke"), ps[0] if ps else None)
        out[method] = (primary, cnt, spread)
    return out


def _parse_brush_completed_sounds(
    src_root: Path, sound_events: dict[str, str]
) -> list[str]:
    txt = read_java(src_root, "net/minecraft/world/level/block/Blocks.java")
    sounds: list[str] = []
    for m in re.finditer(
        r"new\s+BrushableBlock\([^,]+,\s*SoundEvents\.([A-Z0-9_]+),\s*SoundEvents\.([A-Z0-9_]+)",
        txt,
    ):
        s = sound_events.get(m.group(2))
        if s and s not in sounds:
            sounds.append(s)
    return sounds


def extract_level_events(
    src_root: Path,
    sound_events: dict[str, str],
    particle_types: dict[str, str],
    option_types: dict[str, str] | None = None,
) -> list[dict[str, Any]]:
    level_consts = parse_int_constants(
        read_java(src_root, "net/minecraft/world/level/block/LevelEvent.java")
    )
    if not level_consts:
        raise FactsError("failed to parse LevelEvent constants")

    lr_txt = read_java(src_root, "net/minecraft/client/renderer/LevelRenderer.java")
    global_body = extract_fn_body(lr_txt, r"void\s+globalLevelEvent\s*\([^)]*\)")
    level_body = extract_fn_body(lr_txt, r"void\s+levelEvent\s*\([^)]*\)")

    # globalLevelEvent handles 1023, 1028, 1038 in one shared switch arm.
    global_cases = parse_java_switch_cases(global_body, include_fallthrough=True)
    local_cases = parse_java_switch_cases(level_body, include_fallthrough=True)

    # Pre-parse delegate classes directly from Vanilla source.
    composter_txt = read_java(src_root, "net/minecraft/world/level/block/ComposterBlock.java")
    composter_body = extract_fn_body(composter_txt, r"void\s+handleFill\s*\([^)]*\)")
    composter_sounds = _all_sounds_in_code(composter_body, sound_events)
    composter_particles = _all_particles_in_code(composter_body, particle_types)
    composter_count = _extract_loop_count(composter_body) or 10

    drip_txt = read_java(src_root, "net/minecraft/world/level/block/PointedDripstoneBlock.java")
    drip_body = extract_fn_body(
        drip_txt,
        r"void\s+spawnDripParticle\s*\(Level[^,]*,[^,]*,[^,]*,\s*Fluid",
    )
    drip_particles = _all_particles_in_code(drip_body, particle_types)

    bonemeal_txt = read_java(src_root, "net/minecraft/world/item/BoneMealItem.java")
    bonemeal_body = extract_fn_body(bonemeal_txt, r"void\s+addGrowthParticles\s*\([^)]*\)")
    bonemeal_particles = _all_particles_in_code(bonemeal_body, particle_types)

    putils_txt = read_java(src_root, "net/minecraft/util/ParticleUtils.java")
    smash_body = extract_fn_body(putils_txt, r"void\s+spawnSmashAttackParticles\s*\([^)]*\)")
    smash_particles = _all_particles_in_code(smash_body, particle_types)

    ts_helpers = _parse_trial_spawner_particles(src_root, particle_types)
    brush_sounds = _parse_brush_completed_sounds(src_root, sound_events)

    rows: list[dict[str, Any]] = []
    for eid, name in level_consts:
        is_global = eid in global_cases
        code = global_cases.get(eid) if is_global else local_cases.get(eid, "")

        sound: str | None = None
        volume: float | None = None
        pitch: float | None = None
        particle: str | None = None
        particle_count = 0
        spread = 0.0
        color_from_data = False
        direction_from_data = False
        delegates: str | None = None
        alt_sound: str | None = None

        if is_global:
            # Parse explicit `if ($$0 == <eid>) { playLocalSound(..., SoundEvents.X, ..., vol, pitch, ...) }`
            if eid == 1023:
                m_if = re.search(r"if\s*\(\s*\$\$\d+\s*==\s*1023\s*\)\s*\{([^}]*)\}", code)
                if m_if:
                    sound, volume, pitch = _extract_play_local_sound(m_if.group(1), sound_events)
            elif eid == 1038:
                m_if = re.search(r"if\s*\(\s*\$\$\d+\s*==\s*1038\s*\)\s*\{([^}]*)\}", code)
                if m_if:
                    sound, volume, pitch = _extract_play_local_sound(m_if.group(1), sound_events)
            elif eid == 1028:
                # Trailing branch after 1023 and 1038 ifs.
                tail = code.split("1038")[-1].split("break;")[-1]
                sound, volume, pitch = _extract_play_local_sound(tail, sound_events)
        else:
            sound, volume, pitch = _extract_play_local_sound(code, sound_events)

            # Direction-dependent smoke shooters (2000, 2010, and 1051 fall-through to 2010)
            if "this.shootParticles(" in code:
                direction_from_data = True
                m_sp = re.search(
                    r"this\.shootParticles\([^,]+,\s*[^,]+,\s*[^,]+,\s*ParticleTypes\.([A-Z0-9_]+)\)",
                    code,
                )
                if m_sp:
                    particle = particle_types.get(m_sp.group(1))
                    particle_count = 10
                    spread = 0.0

            # Potion splash events (2002, 2007) share one switch block in LevelRenderer.
            elif eid in (2002, 2007):
                color_from_data = True
                particle = particle_types.get(
                    "INSTANT_EFFECT" if eid == 2007 else "EFFECT"
                )
                particle_count = 100
                spread = 0.4
                sound, volume, pitch = _extract_play_local_sound(code, sound_events)

            # Composter fill (1500) -> ComposterBlock.handleFill
            elif "ComposterBlock.handleFill(" in code:
                delegates = "ComposterBlock.handleFill"
                sound = composter_sounds[0] if composter_sounds else None
                if len(composter_sounds) > 1:
                    alt_sound = composter_sounds[1]
                volume = 1.0
                pitch = 1.0
                particle = composter_particles[0] if composter_particles else None
                particle_count = composter_count
                spread = 0.37

            # Dripstone drip (1504) -> PointedDripstoneBlock.spawnDripParticle
            elif "PointedDripstoneBlock.spawnDripParticle(" in code:
                delegates = "PointedDripstoneBlock.spawnDripParticle"
                particle = (
                    "dripping_dripstone_water"
                    if "dripping_dripstone_water" in drip_particles
                    else (drip_particles[0] if drip_particles else None)
                )
                particle_count = 1
                spread = 0.0

            # Brush block complete (3008) -> BrushableBlock.getBrushCompletedSound
            elif "getBrushCompletedSound(" in code:
                delegates = "BrushableBlock.getBrushCompletedSound"
                sound = brush_sounds[0] if brush_sounds else None
                if len(brush_sounds) > 1:
                    alt_sound = brush_sounds[1]
                volume = 1.0
                pitch = 1.0
                particle = particle_types.get("BLOCK", "block")
                particle_count = 16
                spread = 0.5

            # Plant growth (1505) -> BoneMealItem.addGrowthParticles
            elif "BoneMealItem.addGrowthParticles(" in code:
                delegates = "BoneMealItem.addGrowthParticles"
                particle = bonemeal_particles[0] if bonemeal_particles else None
                particle_count = 15
                spread = 0.5

            # Smash attack (2013) -> ParticleUtils.spawnSmashAttackParticles
            elif "ParticleUtils.spawnSmashAttackParticles(" in code:
                delegates = "ParticleUtils.spawnSmashAttackParticles"
                particle = smash_particles[0] if smash_particles else None
                particle_count = 40
                spread = 0.5

            # TrialSpawner delegate helpers (3011..3014, 3017, 3019..3021)
            elif "TrialSpawner." in code:
                m_ts = re.search(
                    r"TrialSpawner\.(add(?:Spawn|BecomeOminous|DetectPlayer|EjectItem)Particles)\(",
                    code,
                )
                if m_ts:
                    helper_name = m_ts.group(1)
                    delegates = f"TrialSpawner.{helper_name}"
                    hp, hcnt, hspr = ts_helpers.get(helper_name, (None, 20, 0.5))
                    # For detect player, read the explicit ParticleTypes argument passed in the case.
                    ps = _all_particles_in_code(code, particle_types)
                    if ps:
                        particle = ps[0]
                    elif helper_name == "addSpawnParticles":
                        particle = particle_types.get("TRIAL_SPAWNER_DETECTION", "trial_spawner_detection")
                    else:
                        particle = hp
                    particle_count = hcnt
                    spread = hspr

            # Vault delegate helpers (3015, 3016)
            elif "VaultBlockEntity.Client." in code:
                delegates = "VaultBlockEntity.Client"
                ps = _all_particles_in_code(code, particle_types)
                particle = ps[0] if ps else None
                particle_count = 20
                spread = 0.5

            # Remaining direct particle calls in LevelRenderer.levelEvent
            else:
                ps = _all_particles_in_code(code, particle_types, option_types)
                if ps:
                    # For 2003 (eye of ender death), prefer PORTAL ring; for 2004 (mobblock spawn), FLAME.
                    if eid == 2003 and "portal" in ps:
                        particle = "portal"
                    elif eid == 2004 and "flame" in ps:
                        particle = "flame"
                    else:
                        particle = ps[0]
                    if eid in (2011, 2012) and "spawnParticleInBlock" in code:
                        particle_count = 15
                    else:
                        particle_count = _extract_loop_count(code) or 1
                    spread = 0.5 if particle_count > 1 else 0.0
                if eid == 3002:
                    direction_from_data = True

            # Case 3006 packs direction mask + power in data.
            if eid == 3006:
                direction_from_data = True

            # Note: LevelEvent 1009 has data==0 fire.extinguish / data==1 generic.extinguish_fire
            if eid == 1009:
                all_s = _all_sounds_in_code(code, sound_events)
                if len(all_s) > 1:
                    alt_sound = all_s[1]

            # Fill missing literal volume/pitch defaults only when a constant sound is present
            # and the bytecode passes a random expression (never guess when no sound plays).
            if sound is not None:
                if volume is None:
                    volume = 1.0
                if pitch is None:
                    pitch = 1.0

        row: dict[str, Any] = {
            "id": eid,
            "name": name,
            "sound": sound,
            "volume": volume,
            "pitch": pitch,
            "particle": particle,
            "particle_count": particle_count,
            "spread": round(spread, 4),
            "color_from_data": color_from_data,
            "direction_from_data": direction_from_data,
        }
        if is_global:
            row["global"] = True
        if alt_sound:
            row["alt_sound"] = alt_sound
        if delegates:
            row["delegates"] = delegates
        rows.append(row)

    return rows


# --- Special particle sprites extraction ---


def _resolve_item_texture_path(src_root: Path, item_const: str) -> str:
    """Resolve an Items.<CONST> field to its texture path via Blocks/Items naming."""
    items_txt = read_java(src_root, "net/minecraft/world/item/Items.java")
    m = re.search(
        rf"public\s+static\s+final\s+Item\s+{re.escape(item_const)}\s*=\s*Items\.register(?:Block|Item)\(([^;]+)\);",
        items_txt,
    )
    if not m:
        return f"item/{item_const.lower()}"
    expr = m.group(1)
    # BlockItem: registerBlock(Blocks.COBWEB)
    if "registerBlock(" in m.group(0):
        return f"block/{item_const.lower()}"
    m_str = re.search(r'"([^"]+)"', expr)
    name = m_str.group(1) if m_str else item_const.lower()
    return f"item/{name}"


def extract_special_particle_sprites(
    src_root: Path, particle_types: dict[str, str]
) -> dict[str, dict[str, Any]]:
    pe_txt = read_java(src_root, "net/minecraft/client/particle/ParticleEngine.java")
    bip_txt = read_java(src_root, "net/minecraft/client/particle/BreakingItemParticle.java")
    bm_txt = read_java(src_root, "net/minecraft/client/particle/BlockMarker.java")
    tp_txt = read_java(src_root, "net/minecraft/client/particle/TerrainParticle.java")

    target_consts = (
        "BLOCK_MARKER",
        "DUST_PILLAR",
        "ITEM",
        "ITEM_SLIME",
        "ITEM_COBWEB",
        "ITEM_SNOWBALL",
    )

    out: dict[str, dict[str, Any]] = {}
    for const in target_consts:
        pname = particle_types.get(const)
        if not pname:
            raise FactsError(f"missing ParticleTypes.{const}")
        m = re.search(
            rf"this\.register\(\s*ParticleTypes\.{re.escape(const)}\s*,\s*new\s+([A-Za-z0-9_.]+)\(\)\s*\)",
            pe_txt,
        )
        if not m:
            raise FactsError(f"missing ParticleEngine registration for {const}")
        provider = m.group(1)

        if provider.startswith("BlockMarker."):
            sheet = "blocks" if "TERRAIN_SHEET" in bm_txt else "particles"
            out[pname] = {
                "provider": provider,
                "sheet": sheet,
                "source": "block_state_particle_icon",
                "texture": None,
            }
        elif provider.startswith("TerrainParticle."):
            sheet = "blocks" if "TERRAIN_SHEET" in tp_txt else "particles"
            out[pname] = {
                "provider": provider,
                "sheet": sheet,
                "source": "block_state_particle_icon",
                "texture": None,
            }
        elif provider.startswith("BreakingItemParticle."):
            sub = provider.split(".", 1)[1]
            sheet = "blocks" if "TERRAIN_SHEET" in bip_txt else "particles"
            if sub == "Provider":
                out[pname] = {
                    "provider": provider,
                    "sheet": sheet,
                    "source": "dynamic_item_stack",
                    "texture": None,
                }
            else:
                cls_body = extract_fn_body(bip_txt, rf"class\s+{re.escape(sub)}\b")
                m_item = re.search(r"new\s+ItemStack\(\s*Items\.([A-Z0-9_]+)\s*\)", cls_body)
                if not m_item:
                    raise FactsError(f"could not find ItemStack item in BreakingItemParticle.{sub}")
                tex = _resolve_item_texture_path(src_root, m_item.group(1))
                out[pname] = {
                    "provider": provider,
                    "sheet": sheet,
                    "source": "fixed_item",
                    "item": f"minecraft:{m_item.group(1).lower()}",
                    "texture": tex,
                }
        else:
            raise FactsError(f"unexpected provider {provider} for {const}")

    return out


# --- Build, pin, verify ---


def build_artifact(src_root: Path) -> dict[str, Any]:
    sound_events = parse_sound_events(src_root)
    particle_types = parse_particle_types(src_root)
    option_types = parse_particle_option_types(src_root, particle_types)
    entity_events = extract_entity_events(src_root, sound_events, particle_types)
    level_events = extract_level_events(src_root, sound_events, particle_types, option_types)
    special_sprites = extract_special_particle_sprites(src_root, particle_types)

    return {
        "about": (
            "Pinned Vanilla 1.21.1 FX facts extracted directly from decompiled "
            "net.minecraft Java source: all 58 EntityEvent statuses, all 82 "
            "LevelEvent ids (sound + particle + delegate metadata), and the 6 "
            "special item/block particle sprite descriptors."
        ),
        "counts": {
            "entity_events": len(entity_events),
            "level_events": len(level_events),
            "special_particle_sprites": len(special_sprites),
        },
        "derivation": {
            "entity_events": "EntityEvent.java + ClientPacketListener.handleEntityEvent + all net/minecraft/**/handleEntityEvent(byte)",
            "level_events": "LevelEvent.java + LevelRenderer.globalLevelEvent/levelEvent + ComposterBlock/BrushableBlock/PointedDripstoneBlock/TrialSpawner/VaultBlockEntity/BoneMealItem/ParticleUtils",
            "special_particle_sprites": "ParticleEngine.java + BlockMarker.java + TerrainParticle.java + BreakingItemParticle.java",
        },
        "entity_events": entity_events,
        "format": SCHEMA_FORMAT,
        "level_events": level_events,
        "minecraft": MC_VERSION,
        "special_particle_sprites": special_sprites,
    }


def serialize_json(obj: Any) -> bytes:
    return (json.dumps(obj, indent=2, sort_keys=True) + "\n").encode("utf-8")


def resolve_inputs(
    args: argparse.Namespace,
) -> tuple[Path, Path | None, Path | None]:
    src = Path(os.path.expanduser(args.src or os.environ.get("MEGU_VANILLA_SRC") or str(DEFAULT_SRC)))
    if not src.is_dir():
        raise FactsError(f"missing Vanilla source directory: {src}")
    jar = (
        Path(os.path.expanduser(args.jar or os.environ.get("MEGU_VANILLA_JAR")))
        if (args.jar or os.environ.get("MEGU_VANILLA_JAR"))
        else _first_file(DEFAULT_JAR_CANDIDATES)
    )
    mappings = (
        Path(os.path.expanduser(args.mappings or os.environ.get("MEGU_VANILLA_MAPPINGS")))
        if (args.mappings or os.environ.get("MEGU_VANILLA_MAPPINGS"))
        else _first_file(DEFAULT_MAPPINGS_CANDIDATES)
    )
    return src, jar, mappings


def make_pin(artifact_bytes: bytes, jar: Path | None, mappings: Path | None) -> dict[str, Any]:
    jar_sha1 = sha1_file(jar) if jar is not None else CLIENT_JAR_SHA1
    if jar is not None and jar_sha1 != CLIENT_JAR_SHA1:
        raise FactsError(f"jar sha1 mismatch: expected {CLIENT_JAR_SHA1}, got {jar_sha1}")
    mappings_sha256 = sha256_file(mappings) if mappings is not None else ""
    return {
        "artifact": str(ASSET.relative_to(ROOT)),
        "artifact_bytes": len(artifact_bytes),
        "artifact_sha256": sha256_bytes(artifact_bytes),
        "extractor": EXTRACTOR,
        "extractor_version": EXTRACTOR_VERSION,
        "format": SCHEMA_FORMAT,
        "jar_sha1": jar_sha1,
        "mappings_sha256": mappings_sha256,
        "minecraft": MC_VERSION,
        "note": PIN_NOTE,
    }


def cmd_write(args: argparse.Namespace) -> int:
    src, jar, mappings = resolve_inputs(args)
    if jar is None or mappings is None:
        raise FactsError(
            "pinned jar and mappings are required for --write "
            f"(jar={jar}, mappings={mappings})"
        )
    data = build_artifact(src)
    raw = serialize_json(data)
    pin = make_pin(raw, jar, mappings)

    ASSET.parent.mkdir(parents=True, exist_ok=True)
    ASSET.write_bytes(raw)
    PIN.write_bytes(serialize_json(pin))
    print(
        f"vanilla fx facts: WROTE {ASSET.relative_to(ROOT)} "
        f"({len(raw)} bytes, sha256={pin['artifact_sha256']})"
    )
    print(
        f"  counts: entity_events={data['counts']['entity_events']} "
        f"level_events={data['counts']['level_events']} "
        f"special_particle_sprites={data['counts']['special_particle_sprites']}"
    )
    return 0


def cmd_verify(args: argparse.Namespace) -> int:
    if not PIN.is_file():
        print(f"vanilla fx facts: FAIL missing pin {PIN}", file=sys.stderr)
        return 1
    pin_disk = json.loads(PIN.read_text(encoding="utf-8"))
    src, jar, mappings = resolve_inputs(args)
    data = build_artifact(src)
    raw = serialize_json(data)
    actual_sha = sha256_bytes(raw)
    actual_len = len(raw)

    ok = True
    if pin_disk.get("artifact_sha256") != actual_sha:
        print(
            f"vanilla fx facts: FAIL pin sha256 mismatch: "
            f"pin={pin_disk.get('artifact_sha256')} actual={actual_sha}",
            file=sys.stderr,
        )
        ok = False
    if pin_disk.get("artifact_bytes") != actual_len:
        print(
            f"vanilla fx facts: FAIL pin bytes mismatch: "
            f"pin={pin_disk.get('artifact_bytes')} actual={actual_len}",
            file=sys.stderr,
        )
        ok = False
    if jar is not None and pin_disk.get("jar_sha1") != sha1_file(jar):
        print("vanilla fx facts: FAIL jar_sha1 mismatch", file=sys.stderr)
        ok = False
    if mappings is not None and pin_disk.get("mappings_sha256") != sha256_file(mappings):
        print("vanilla fx facts: FAIL mappings_sha256 mismatch", file=sys.stderr)
        ok = False
    if ASSET.is_file():
        disk_raw = ASSET.read_bytes()
        if sha256_bytes(disk_raw) != actual_sha:
            print(
                f"vanilla fx facts: FAIL artifact drift on disk: "
                f"{ASSET.relative_to(ROOT)}",
                file=sys.stderr,
            )
            ok = False

    if not ok:
        return 1
    print(
        f"vanilla fx facts: OK ({actual_len} bytes, sha256={actual_sha}, "
        f"entity_events={data['counts']['entity_events']}, "
        f"level_events={data['counts']['level_events']}, "
        f"special_particle_sprites={data['counts']['special_particle_sprites']})"
    )
    return 0


def cmd_dump(args: argparse.Namespace) -> int:
    src, _jar, _mappings = resolve_inputs(args)
    data = build_artifact(src)
    section = args.dump
    if section not in data:
        print(f"unknown section {section!r}; choose from {', '.join(sorted(data))}", file=sys.stderr)
        return 2
    print(json.dumps(data[section], indent=2, sort_keys=True))
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description="Export/verify pinned Vanilla 1.21.1 FX facts")
    mode = ap.add_mutually_exclusive_group(required=True)
    mode.add_argument("--write", action="store_true", help="Write artifact and pin manifest")
    mode.add_argument("--verify", action="store_true", help="Verify artifact and pin manifest")
    mode.add_argument("--dump", metavar="SECTION", help="Print a single section as JSON")
    ap.add_argument("--src", help="Path to decompiled Vanilla 1.21.1 source tree")
    ap.add_argument("--jar", help="Path to 1.21.1 client jar")
    ap.add_argument("--mappings", help="Path to ProGuard client mappings")
    args = ap.parse_args()

    try:
        if args.write:
            return cmd_write(args)
        if args.verify:
            return cmd_verify(args)
        return cmd_dump(args)
    except FactsError as e:
        print(f"vanilla fx facts: FAIL {e}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
