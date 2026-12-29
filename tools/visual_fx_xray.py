#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Zero-quota Vanilla 1.21.1 Visual-FX & Entity-Render Direct-.java Parity X-Ray.

Parses real Vanilla 1.21.1 Java ground truth directly from
`/data/mcaudit/vanilla-1.21.1-src/` and diffs every entry against Megu's real
client implementation and generated asset artifacts in < 1.5s.

Domains:
  1. entity-event  S2C EntityEvent (0x1F) statuses vs Megu client handlers
  2. level-event   S2C LevelEvent (0x28) sound + particle halves vs Megu
  3. entity-rig    All 130 Vanilla EntityTypes (rig + model + texture) vs Megu
  4. particles     All 109 Vanilla ParticleTypes (sprites + render type) vs Megu
"""

from __future__ import annotations

import argparse
import json
import re
import sys
import time
from collections import Counter, defaultdict
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_VANILLA_SRC = Path("/data/mcaudit/vanilla-1.21.1-src")


def read_text(path: Path) -> str:
    if not path.is_file():
        return ""
    return path.read_text(encoding="utf-8", errors="replace")


def extract_braced_block(text: str, open_brace_idx: int) -> str:
    """Return contents of the brace block starting at `open_brace_idx` (exclusive)."""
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
                # Avoid Rust lifetime ticks like `'a` or `'static` in simple scans.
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


def parse_rust_int_match_ids(text: str) -> set[int]:
    """Extract integer IDs from Rust match arms / comparisons like `24..=28`, `1505 | 2005`, `== 17`."""
    ids: set[int] = set()
    for a, b in re.findall(r"(\d+)\s*\.\.=\s*(\d+)", text):
        lo, hi = int(a), int(b)
        if 0 <= lo <= hi <= 5000 and hi - lo <= 100:
            ids.update(range(lo, hi + 1))
    for num in re.findall(r"(?<![A-Za-z0-9_])(\d+)(?![A-Za-z0-9_])", text):
        ids.add(int(num))
    return ids


def parse_int_const_map(text: str) -> dict[str, int]:
    consts: dict[str, int] = {}
    for name, val in re.findall(
        r"\bconst\s+([A-Z0-9_]+)\s*:\s*[iu](?:8|16|32|64)\s*=\s*(-?\d+)\s*;",
        text,
    ):
        consts[name] = int(val)
    return consts


def parse_java_switch_cases(body: str) -> dict[int, str]:
    """Parse `case <N>:` sections from a Java switch body, propagating fall-through bodies."""
    switch_idx = body.find("switch")
    if switch_idx == -1:
        return {}
    brace = body.find("{", switch_idx)
    if brace == -1:
        return {}
    sw = extract_braced_block(body, brace)
    # Match top-level `case <int>:` labels (ignoring inner switches).
    labels: list[tuple[int, int, int]] = []
    depth = 0
    i = 0
    n = len(sw)
    case_re = re.compile(r"\bcase\s+(-?\d+)\s*:")
    default_re = re.compile(r"\bdefault\s*:")
    while i < n:
        ch = sw[i]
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
        elif ch == "}":
            depth = max(0, depth - 1)
        elif depth == 0:
            mc = case_re.match(sw, i)
            if mc:
                labels.append((int(mc.group(1)), mc.start(), mc.end()))
                i = mc.end()
                continue
            md = default_re.match(sw, i)
            if md:
                labels.append((-999999, md.start(), md.end()))
                i = md.end()
                continue
        i += 1

    raw: dict[int, str] = {}
    fallthrough_chain: list[int] = []
    for idx, (cid, _start, end) in enumerate(labels):
        next_start = labels[idx + 1][1] if idx + 1 < len(labels) else len(sw)
        chunk = sw[end:next_start].strip()
        if cid == -999999:
            continue
        fallthrough_chain.append(cid)
        if chunk:
            combined = chunk
            for prev in fallthrough_chain:
                raw[prev] = (raw.get(prev, "") + "\n" + combined).strip()
            has_term = bool(re.search(r"\b(break|return|throw)\b", chunk))
            if has_term:
                fallthrough_chain = []
        # If chunk is empty, keep fallthrough_chain open so the next body applies.
    # For non-empty fallthrough without break/return, append next label's body as well.
    for idx in range(len(labels) - 1):
        cid, _s, end = labels[idx]
        if cid == -999999:
            continue
        chunk = sw[end : labels[idx + 1][1]].strip()
        if chunk and not re.search(r"\b(break|return|throw)\b", chunk):
            next_cid = labels[idx + 1][0]
            if next_cid in raw:
                raw[cid] = raw[cid] + "\n" + raw[next_cid]
    return raw


def snake_to_upper(s: str) -> str:
    return s.upper()


# ---------------------------------------------------------------------------
# Domain 1: EntityEvent (S2C 0x1F)
# ---------------------------------------------------------------------------


def classify_entity_event_fx(snippets: list[str], name: str, eid: int) -> tuple[set[str], bool]:
    blob = "\n".join(snippets)
    tags: set[str] = set()
    if any(
        tok in blob
        for tok in (
            "addParticle",
            "spawnParticles",
            "spawnFluidParticle",
            "spawnHeartParticles",
            "spawnTamingParticles",
            "spawnTrustingParticles",
            "makePoofParticles",
            "createFireworks",
            "addParticlesAroundSelf",
            "generateParticles",
            "ParticleTypes.",
            "ItemParticleOption",
        )
    ):
        tags.add("particle")
    if any(
        tok in blob
        for tok in (
            "playSound",
            "playLocalSound",
            "SoundEvents.",
            "SoundInstance",
            "getDeathSound",
            "getHurtSound",
            "getAmbientSound",
            "playAttackSound",
            "GuardianAttackSoundInstance",
            "SnifferDiggingSoundInstance",
            "SnifferSoundInstance",
        )
    ):
        tags.add("sound")
    if any(tok in blob for tok in ("displayItemActivation", "TALISMAN_ACTIVATE")):
        tags.add("overlay")
    if any(
        tok in blob
        for tok in (
            "animateHurt",
            "die(",
            "deathTime",
            "attackAnimationTick",
            "eatAnimationTick",
            "stunnedTick",
            "tentacleMovement",
            "tendrilAnimation",
            "AnimationState",
            "ramming",
            "shakeWet",
            "lastHit",
            "offerFlowerTick",
            "setPeeking",
            "updateSwimming",
            "spawnAnim",
        )
    ):
        tags.add("animation")
    if any(
        tok in blob
        for tok in (
            "setReducedDebugInfo",
            "setPermissionLevel",
            "setPos(",
            "remove(",
            "handleInsidePortal",
            "spawnAtLocation",
            "swing(",
            "completeUsingItem",
            "swapHands",
        )
    ):
        tags.add("state")
    if eid == 2:
        tags.update({"animation", "sound"})
    if eid in {24, 25, 26, 27, 28}:
        tags.add("state")
    if eid == 3:
        tags.update({"animation", "sound", "particle"})
    if eid == 17:
        tags.update({"particle", "sound"})
    if eid == 35:
        tags.update({"overlay", "particle", "sound"})
    if 47 <= eid <= 52 or eid == 65:
        tags.update({"particle", "sound"})
    if eid == 60:
        tags.add("particle")
    if not tags:
        tags.add("state")
    high_impact = bool(tags & {"particle", "sound", "overlay", "animation"}) or (
        eid in {2, 3, 6, 7, 11, 12, 13, 14, 15, 17, 18, 29, 30, 35, 46, 47, 48, 49, 50, 51, 52, 53, 60, 65}
    )
    return tags, high_impact


def audit_entity_events(vanilla_src: Path) -> dict[str, Any]:
    ev_java = read_text(vanilla_src / "net/minecraft/world/entity/EntityEvent.java")
    if not ev_java:
        return {"error": "EntityEvent.java not found", "items": [], "summary": {}}

    events: dict[int, str] = {}
    name_to_id: dict[str, int] = {}
    for name, val in re.findall(r"public static final byte\s+([A-Z0-9_]+)\s*=\s*(-?\d+)\s*;", ev_java):
        eid = int(val)
        events[eid] = name
        name_to_id[name] = eid

    # Check LivingEntity.handleEntityEvent for status 2 (hurt).
    living_java = read_text(vanilla_src / "net/minecraft/world/entity/LivingEntity.java")
    living_hee = extract_fn_body(living_java, r"public void handleEntityEvent\s*\(\s*byte\s+[^)]+\)")
    if re.search(r"\bcase\s+2\s*:", living_hee) or re.search(r"\b\w+\s*==\s*2\b", living_hee) or "hurt" in living_hee.lower():
        events.setdefault(2, "HURT_ANIMATION (LivingEntity)")

    # Scan all net/minecraft/world/entity/**/*.java for handleEntityEvent(byte ...)
    handlers: dict[int, list[str]] = defaultdict(list)
    snippets: dict[int, list[str]] = defaultdict(list)
    entity_root = vanilla_src / "net/minecraft/world/entity"
    for java_path in sorted(entity_root.rglob("*.java")):
        src = read_text(java_path)
        if "handleEntityEvent(byte" not in src:
            continue
        cls = java_path.stem
        body = extract_fn_body(src, r"(?:public|protected)\s+void\s+handleEntityEvent\s*\(\s*byte\s+[^)]+\)")
        if not body:
            continue
        # Find switch cases
        for cid, chunk in parse_java_switch_cases(body).items():
            if cid in events:
                handlers[cid].append(cls)
                snippets[cid].append(chunk)
        # Find `if ($$0 == <ID>)` or `if ($$0 == EntityEvent.<NAME>)` — capture only that branch body.
        for m in re.finditer(r"(?:if|else\s+if)\s*\(\s*[$\w]+\s*==\s*(\d+)\s*\)\s*\{", body):
            cid = int(m.group(1))
            branch = extract_braced_block(body, m.end() - 1)
            if cid in events:
                if cls not in handlers[cid]:
                    handlers[cid].append(cls)
                snippets[cid].append(branch)
        for m in re.finditer(
            r"(?:if|else\s+if)\s*\(\s*[$\w]+\s*==\s*EntityEvent\.([A-Z0-9_]+)\s*\)\s*\{",
            body,
        ):
            cid = name_to_id.get(m.group(1))
            branch = extract_braced_block(body, m.end() - 1)
            if cid is not None:
                if cls not in handlers[cid]:
                    handlers[cid].append(cls)
                snippets[cid].append(branch)

    # Also scan ClientPacketListener.handleEntityEvent (handles 21, 35, 63 directly).
    cpl_java = read_text(vanilla_src / "net/minecraft/client/multiplayer/ClientPacketListener.java")
    cpl_body = extract_fn_body(
        cpl_java, r"public void handleEntityEvent\s*\(\s*ClientboundEntityEventPacket\s+[^)]+\)"
    )
    if cpl_body:
        for cid, chunk in parse_java_switch_cases(cpl_body).items():
            if cid in events:
                if "ClientPacketListener" not in handlers[cid]:
                    handlers[cid].append("ClientPacketListener")
                snippets[cid].append(chunk)

    # Also detect `broadcastEntityEvent(..., (byte)<ID>)` for events handled via switch/if in superclasses
    # Inspect Megu client handlers
    world_rs = read_text(REPO_ROOT / "client-app/src/world.rs")
    play_mod_rs = read_text(REPO_ROOT / "client-gpu/src/live_session/play_events/mod.rs")
    render_fx_rs = read_text(REPO_ROOT / "client-gpu/src/live_session/render_data/fx.rs")
    staging_fx_rs = read_text(REPO_ROOT / "client-gpu/src/window/staging/fx.rs")
    audio_rs = read_text(REPO_ROOT / "client-gpu/src/live_session/audio.rs")
    screen_fx_rs = read_text(REPO_ROOT / "client-ui/src/screen_effects.rs")

    consts: dict[str, int] = {}
    for blob in (world_rs, play_mod_rs, render_fx_rs, staging_fx_rs, audio_rs, screen_fx_rs):
        consts.update(parse_int_const_map(blob))

    handled_ids: dict[int, list[str]] = defaultdict(list)

    # 1. client-app/src/world.rs PlayEvent::EntityEvent arms
    for m in re.finditer(r"PlayEvent::EntityEvent\s*\{[^}]*\}\s*(?:if\s+([^{=>]+))?=>", world_rs):
        guard = m.group(1) or ""
        if guard:
            for cid in parse_rust_int_match_ids(guard):
                handled_ids[cid].append("client-app/src/world.rs")
            for cname, cval in consts.items():
                if re.search(rf"\b{re.escape(cname)}\b", guard):
                    handled_ids[cval].append("client-app/src/world.rs")

    # 2. client-gpu/src/live_session/play_events/mod.rs on_play_entity_event
    on_ee_body = extract_fn_body(play_mod_rs, r"fn\s+on_play_entity_event\s*\([^)]*\)")
    if on_ee_body:
        # Remove comments
        clean = re.sub(r"//.*", "", on_ee_body)
        for cid in parse_rust_int_match_ids(clean):
            handled_ids[cid].append("client-gpu/play_events/mod.rs:on_play_entity_event")
        for cname, cval in consts.items():
            if re.search(rf"\b{re.escape(cname)}\b", clean):
                handled_ids[cval].append(f"client-gpu/play_events/mod.rs:{cname}")

    # 3. Check for data-driven vanilla_fx_facts artifact AND active Rust consumers
    data_files = sorted((REPO_ROOT / "assets").glob("*entity_event*.json"))
    for df in data_files:
        try:
            doc = json.loads(read_text(df))
            for row in doc.get("events", []) if isinstance(doc, dict) else []:
                if isinstance(row, dict) and isinstance(row.get("id"), int):
                    handled_ids[row["id"]].append(f"assets/{df.name}")
        except json.JSONDecodeError:
            pass
    fx_facts_path = REPO_ROOT / "assets/vanilla_fx_facts_1211.json"
    ee_uses_fx_facts = (
        bool(on_ee_body)
        and "vanilla_fx_facts()" in on_ee_body
        and "entity_event(" in on_ee_body
        and "vanilla_fx_facts()" in world_rs
        and "entity_fx_anim" in world_rs
    )
    if fx_facts_path.is_file() and ee_uses_fx_facts:
        try:
            fx_doc = json.loads(read_text(fx_facts_path))
            for row in fx_doc.get("entity_events", []) if isinstance(fx_doc, dict) else []:
                if isinstance(row, dict) and isinstance(row.get("id"), int):
                    handled_ids[row["id"]].append("assets/vanilla_fx_facts_1211.json+on_play_entity_event")
            data_files.append(fx_facts_path)
        except json.JSONDecodeError:
            pass

    items = []
    counts = Counter()
    hi_missing = 0
    for eid in sorted(events):
        name = events[eid]
        fx_tags, high_impact = classify_entity_event_fx(snippets.get(eid, []), name, eid)
        megu_handlers = sorted(set(handled_ids.get(eid, [])))
        if megu_handlers:
            # Hurt (2) in world.rs only flashes red tint, missing vanilla hurt sound (sound comes from packet in 1.21.1).
            # Firework (17) spawns explosion particles + cues.
            # Permissions (24..=28) update permission_level.
            status = "HANDLED"
        else:
            status = "MISSING"
            if high_impact:
                hi_missing += 1
        counts[status] += 1
        items.append(
            {
                "id": eid,
                "name": name,
                "status": status,
                "high_impact": high_impact,
                "fx": sorted(fx_tags),
                "vanilla_classes": sorted(set(handlers.get(eid, [])))[:6],
                "megu_handlers": megu_handlers,
            }
        )

    return {
        "summary": {
            "total": len(items),
            "handled": counts["HANDLED"],
            "missing": counts["MISSING"],
            "high_impact_missing": hi_missing,
            "data_artifacts": [df.name for df in data_files],
        },
        "items": items,
    }


# ---------------------------------------------------------------------------
# Domain 2: LevelEvent (S2C 0x28)
# ---------------------------------------------------------------------------


def classify_level_renderer_case(chunk: str) -> tuple[bool, bool, str | None]:
    """Return (has_sound, has_particle, delegate_hint) for a LevelRenderer switch case."""
    has_sound = bool(
        re.search(
            r"playLocalSound|playJukeboxSong|stopJukeboxSong|getSoundManager|playSound\(|SoundEvents\.",
            chunk,
        )
    )
    has_particle = bool(
        re.search(
            r"addParticle|addAlwaysVisibleParticle|addGrowthParticles|shootParticles|"
            r"spawnParticle|spawnDripParticle|spawnSmashAttackParticles|"
            r"addDestroyBlockEffect|addEjectItemParticles|ParticleTypes\.|BlockParticleOption|"
            r"ItemParticleOption|ShriekParticleOption|ParticleUtils\.",
            chunk,
        )
    )
    delegate: str | None = None
    if "ComposterBlock.handleFill" in chunk:
        has_sound = True
        has_particle = True
        delegate = "ComposterBlock.handleFill"
    elif "BrushableBlock" in chunk:
        has_sound = True
        has_particle = True
        delegate = "BrushableBlock"
    elif "TrialSpawner.add" in chunk:
        has_particle = True
        delegate = "TrialSpawner"
    elif "VaultBlockEntity" in chunk:
        has_particle = True
        delegate = "VaultBlockEntity"
    elif "spawnDripParticle" in chunk:
        has_particle = True
        delegate = "PointedDripstoneBlock.spawnDripParticle"
    return has_sound, has_particle, delegate


def audit_level_events(vanilla_src: Path) -> dict[str, Any]:
    le_java = read_text(vanilla_src / "net/minecraft/world/level/block/LevelEvent.java")
    lr_java = read_text(vanilla_src / "net/minecraft/client/renderer/LevelRenderer.java")
    if not le_java or not lr_java:
        return {"error": "LevelEvent.java or LevelRenderer.java not found", "items": [], "summary": {}}

    events: dict[int, str] = {}
    for name, val in re.findall(r"public static final int\s+([A-Z0-9_]+)\s*=\s*(-?\d+)\s*;", le_java):
        events[int(val)] = name

    # Parse both globalLevelEvent and levelEvent switch bodies
    global_body = extract_fn_body(lr_java, r"public void globalLevelEvent\s*\([^)]*\)")
    local_body = extract_fn_body(lr_java, r"public void levelEvent\s*\([^)]*\)")
    global_cases = parse_java_switch_cases(global_body)
    local_cases = parse_java_switch_cases(local_body)

    # Load Megu's sound facts artifact
    sound_facts_path = REPO_ROOT / "assets/level_event_sounds_1211.json"
    sound_rows: dict[int, dict[str, Any]] = {}
    if sound_facts_path.is_file():
        doc = json.loads(read_text(sound_facts_path))
        for row in doc.get("events", []):
            sound_rows[int(row["id"])] = row

    # Check client-gpu/src/live_session/audio.rs for special level-event sound handlers
    audio_rs = read_text(REPO_ROOT / "client-gpu/src/live_session/audio.rs")
    audio_consts = parse_int_const_map(audio_rs)
    play_le_sound_body = (
        extract_fn_body(audio_rs, r"fn\s+play_level_event_sound\s*\([^)]*\)")
        + "\n"
        + extract_fn_body(audio_rs, r"fn\s+play_level_event_sound_at\s*\([^)]*\)")
    )
    play_le_fx_sound_body = extract_fn_body(
        audio_rs, r"fn\s+play_fallback_fx_level_event_sound\s*\([^)]*\)"
    )
    audio_uses_fx_facts = (
        bool(play_le_fx_sound_body)
        and "vanilla_fx_facts()" in play_le_fx_sound_body
        and "level_event(" in play_le_fx_sound_body
        and "play_fallback_fx_level_event_sound" in play_le_sound_body
    )
    jukebox_ids = {
        v for k, v in audio_consts.items() if k.startswith("LEVEL_EVENT_") and k in play_le_sound_body
    }

    # Check client-gpu/src/live_session/render_data/fx.rs apply_level_event for particle/FX handlers
    fx_rs = read_text(REPO_ROOT / "client-gpu/src/live_session/render_data/fx.rs")
    apply_le_body = extract_fn_body(fx_rs, r"fn\s+apply_level_event\s*\([^)]*\)")
    megu_particle_ids: set[int] = set()
    megu_approx_fx_ids: set[int] = set()
    megu_fx_sound_ids: set[int] = set()
    if apply_le_body:
        clean = re.sub(r"//.*", "", apply_le_body)
        # Real particle spawn blocks: look for `if event == <N>` or `matches!(event, ...)`
        for m in re.finditer(r"if\s+(?:matches!\s*\(\s*event\s*,\s*([^)]+)\)|event\s*==\s*(\d+))\s*\{", clean):
            expr = m.group(1) or m.group(2)
            block = extract_braced_block(clean, m.end() - 1)
            ids = parse_rust_int_match_ids(expr)
            if "vanilla_particles" in block or "spawn_terrain_destroy" in block:
                megu_particle_ids.update(ids)
            elif "on_tree_shake" in block or "emit_fluid_entry" in block or "tactile_sim" in block:
                megu_approx_fx_ids.update(ids)

    # Check data-driven vanilla_fx_facts_1211.json + active Rust consumers
    particle_artifacts = sorted((REPO_ROOT / "assets").glob("*level_event*particle*.json"))
    for pf in particle_artifacts:
        try:
            doc = json.loads(read_text(pf))
            for row in doc.get("events", []) if isinstance(doc, dict) else []:
                if isinstance(row, dict) and isinstance(row.get("id"), int):
                    megu_particle_ids.add(row["id"])
        except json.JSONDecodeError:
            pass
    fx_uses_level_event_facts = (
        bool(apply_le_body)
        and "vanilla_fx_facts()" in apply_le_body
        and "level_event(" in apply_le_body
        and "spawn_fx_particle_burst" in apply_le_body
    )
    fx_facts_path = REPO_ROOT / "assets/vanilla_fx_facts_1211.json"
    if fx_facts_path.is_file() and (fx_uses_level_event_facts or audio_uses_fx_facts):
        try:
            fx_doc = json.loads(read_text(fx_facts_path))
            for row in fx_doc.get("level_events", []) if isinstance(fx_doc, dict) else []:
                if not isinstance(row, dict) or not isinstance(row.get("id"), int):
                    continue
                lid = row["id"]
                if fx_uses_level_event_facts and row.get("particle") and int(row.get("particle_count") or 0) > 0:
                    megu_particle_ids.add(lid)
                if audio_uses_fx_facts and (row.get("sound") or row.get("alt_sound")):
                    megu_fx_sound_ids.add(lid)
            particle_artifacts.append(fx_facts_path)
        except json.JSONDecodeError:
            pass

    items = []
    counts = Counter()
    missing_sound = 0
    missing_particle = 0
    for eid in sorted(events):
        name = events[eid]
        is_global = eid in global_cases
        chunk = global_cases.get(eid) or local_cases.get(eid, "")
        v_sound, v_particle, delegate = classify_level_renderer_case(chunk)

        # Fallback to LevelEvent constant name only when switch case delegates to another class
        if not v_sound and not v_particle:
            if name.startswith("SOUND_"):
                v_sound = True
            if "PARTICLES" in name:
                v_particle = True
            if "AND_SOUND" in name:
                v_sound = True

        # Check Megu sound coverage
        srow = sound_rows.get(eid)
        m_sound = False
        if srow is not None:
            if srow.get("sound"):
                m_sound = True
            elif srow.get("resolver") in ("jukebox_song", "sound_stop") and eid in jukebox_ids:
                m_sound = True
            elif str(srow.get("resolver") or "").startswith("block_sound_group:"):
                m_sound = True
        if not m_sound and eid in megu_fx_sound_ids:
            m_sound = True
        if v_sound and not m_sound:
            missing_sound += 1

        # Check Megu particle coverage
        m_particle = eid in megu_particle_ids
        m_approx_fx = eid in megu_approx_fx_ids
        if v_particle and not m_particle:
            missing_particle += 1

        sound_gap = v_sound and not m_sound
        particle_gap = v_particle and not m_particle

        if not sound_gap and not particle_gap:
            status = "HANDLED"
        elif sound_gap and particle_gap:
            status = "MISSING"
        elif sound_gap:
            status = "PARTICLE_ONLY"
        elif m_approx_fx:
            status = "PARTIAL_FX"
        else:
            status = "SOUND_ONLY"

        counts[status] += 1
        items.append(
            {
                "id": eid,
                "name": name,
                "global": is_global,
                "status": status,
                "vanilla_sound": v_sound,
                "vanilla_particle": v_particle,
                "megu_sound": m_sound,
                "megu_particle": m_particle,
                "megu_approx_fx": m_approx_fx,
                "delegate": delegate,
                "sound_resolver": srow.get("resolver") if srow else None,
            }
        )

    return {
        "summary": {
            "total": len(items),
            "handled": counts["HANDLED"],
            "sound_only": counts["SOUND_ONLY"],
            "partial_fx": counts["PARTIAL_FX"],
            "particle_only": counts["PARTICLE_ONLY"],
            "missing": counts["MISSING"],
            "missing_sound_total": missing_sound,
            "missing_particle_total": missing_particle,
            "particle_artifacts": [p.name for p in particle_artifacts],
        },
        "items": items,
    }


# ---------------------------------------------------------------------------
# Domain 3: 3D Entity Renderer & Appearance Coverage (ALL 130 EntityTypes)
# ---------------------------------------------------------------------------


def parse_rust_match_id_arms(fn_body: str) -> set[int]:
    ids: set[int] = set()
    m = re.search(r"match\s+(?:spec\.)?entity_type_id\s*\{", fn_body)
    if not m:
        return ids
    body = extract_braced_block(fn_body, m.end() - 1)
    for arm in re.finditer(r"(?m)^\s*([0-9| ]+)\s*=>", body):
        pat = arm.group(1)
        for num in re.findall(r"\d+", pat):
            ids.add(int(num))
    return ids


def parse_rust_match_string_arms(fn_body: str) -> set[str]:
    names: set[str] = set()
    m = re.search(r"match\s+name(?:\.as_str\(\))?\s*\{", fn_body)
    if not m:
        return names
    body = extract_braced_block(fn_body, m.end() - 1)
    for arm in re.finditer(r'(?m)^\s*("[^"]+"(?:\s*\|\s*"[^"]+")*)\s*=>', body):
        names.update(re.findall(r'"([^"]+)"', arm.group(1)))
    return names


def audit_entity_rigs(vanilla_src: Path) -> dict[str, Any]:
    er_java = read_text(vanilla_src / "net/minecraft/client/renderer/entity/EntityRenderers.java")
    if not er_java:
        return {"error": "EntityRenderers.java not found", "items": [], "summary": {}}

    # Parse EntityRenderers.register(EntityType.<NAME>, <Renderer>)
    vanilla_renderers: dict[str, str] = {"player": "PlayerRenderer"}
    for et_name, rest in re.findall(
        r"EntityRenderers\.register\(\s*EntityType\.([A-Z0-9_]+)\s*,\s*([^;\n]+)\);",
        er_java,
    ):
        rm = re.search(r"([A-Za-z0-9_.]*Renderer)", rest)
        renderer = rm.group(1) if rm else rest.strip()
        vanilla_renderers[et_name.lower()] = renderer

    # Load generated facts artifacts
    world_facts_path = REPO_ROOT / "assets/vanilla_world_facts_1211.json"
    entity_models_path = REPO_ROOT / "assets/entity_models_1211.json"
    wf_doc = json.loads(read_text(world_facts_path)) if world_facts_path.is_file() else {}
    em_doc = json.loads(read_text(entity_models_path)) if entity_models_path.is_file() else {}

    entity_types = wf_doc.get("entity_types", [])
    id_by_name: dict[str, int] = {}
    for idx, row in enumerate(entity_types):
        bare = row["id"].removeprefix("minecraft:")
        id_by_name[bare] = idx

    tex_by_name: dict[str, dict[str, Any]] = {}
    for row in wf_doc.get("entity_default_textures", []):
        bare = row["id"].removeprefix("minecraft:")
        tex_by_name[bare] = row

    layers: set[str] = set(em_doc.get("layers", {}).keys())
    layer_main_exact = {k.removeprefix("minecraft:").removesuffix("#main") for k in layers if k.endswith("#main")}
    layer_main_prefixes = {
        k.split("/", 1)[0] for k in layer_main_exact if "/" in k
    }

    # Parse client-port/src/entity_rig.rs dedicated rigs
    rig_rs = read_text(REPO_ROOT / "client-port/src/entity_rig.rs")
    dedicated_ids: set[int] = set()
    for fn_name in ("vanilla_quadruped_features", "vanilla_humanoid_style", "build_dedicated_vanilla_rig"):
        body = extract_fn_body(rig_rs, rf"fn\s+{fn_name}\s*\([^)]*\)")
        dedicated_ids.update(parse_rust_match_id_arms(body))

    # Parse client-gpu/src/vanilla_jar.rs state_gap_sheet_member & ENTITY_TEXTURE_DEFAULT_STEM
    vj_rs = read_text(REPO_ROOT / "client-gpu/src/vanilla_jar.rs")
    state_gap_names = parse_rust_match_string_arms(
        extract_fn_body(vj_rs, r"fn\s+state_gap_sheet_member\s*\([^)]*\)")
    )
    default_stem_names: set[str] = set()
    m_stem = re.search(r"const\s+ENTITY_TEXTURE_DEFAULT_STEM[^=]*=\s*&\[(.*?)\];", vj_rs, re.S)
    if m_stem:
        default_stem_names.update(re.findall(r'\(\s*"([^"]+)"\s*,', m_stem.group(1)))

    # Parse client-gpu/src/entity_appearance.rs variant_base_key
    ea_rs = read_text(REPO_ROOT / "client-gpu/src/entity_appearance.rs")
    variant_key_names = parse_rust_match_string_arms(
        extract_fn_body(ea_rs, r"fn\s+variant_base_key\s*\([^)]*\)")
    )

    # Parse client-gpu/src/window/staging/entity.rs for block-state object handling
    staging_ent_rs = read_text(REPO_ROOT / "client-gpu/src/window/staging/entity.rs")
    has_block_state_mesh = "live_block_state_mesh" in staging_ent_rs

    # Parse placeholder rig IDs (add_vanilla_logic_placeholder) in entity_rig.rs
    placeholder_ids: set[int] = set()
    ded_body = extract_fn_body(rig_rs, r"fn\s+build_dedicated_vanilla_rig\s*\([^)]*\)")
    for m in re.finditer(r"([0-9| ]+)\s*=>\s*add_vanilla_logic_placeholder\b", ded_body):
        for num in re.findall(r"\d+", m.group(1)):
            placeholder_ids.add(int(num))

    all_names = sorted(set(vanilla_renderers) | set(id_by_name))
    items = []
    counts = Counter()
    tex_gap_names: list[str] = []
    model_gap_names: list[str] = []
    for name in all_names:
        v_renderer = vanilla_renderers.get(name, "")
        eid = id_by_name.get(name)
        tex_row = tex_by_name.get(name, {})
        tex_src = tex_row.get("source", "missing")
        blocks_atlas = bool(tex_row.get("blocks_atlas", False))

        is_noop = v_renderer == "NoopRenderer"
        is_block_state_obj = has_block_state_mesh and name in {"falling_block", "tnt"}
        has_exact_model = name in layer_main_exact
        has_family_model = name in layer_main_prefixes or (name == "chest_boat" and "boat" in layer_main_prefixes)
        has_dedicated_rig = eid is not None and eid in dedicated_ids
        is_placeholder_rig = eid is not None and eid in placeholder_ids
        is_display_or_knot = v_renderer.startswith("DisplayRenderer") or name in {
            "leash_knot", "lightning_bolt", "interaction", "marker", "area_effect_cloud",
        }
        is_item_or_projectile_renderer = v_renderer in {
            "ThrownItemRenderer", "ItemEntityRenderer", "FireworkEntityRenderer",
            "ItemFrameRenderer", "OminousItemSpawnerRenderer", "PaintingRenderer",
        }

        # Texture coverage check
        if is_noop or blocks_atlas or name in {"block_display", "item_display", "text_display", "lightning_bolt", "leash_knot"}:
            tex_status = "OK_NO_ENTITY_SHEET"
        elif tex_src == "constant":
            tex_status = "CONSTANT"
        elif tex_src == "choice":
            tex_status = "CHOICE"
        elif tex_src == "state":
            if name in state_gap_names or name in default_stem_names or name in variant_key_names:
                tex_status = "STATE_MAPPED"
            else:
                tex_status = "STATE_UNMAPPED"
                tex_gap_names.append(name)
        else:
            tex_status = "MISSING"
            tex_gap_names.append(name)

        # Rig classification
        if eid is None or not v_renderer:
            status = "MISSING"
            rig_kind = "UNREGISTERED"
        elif is_noop:
            status = "DEDICATED"
            rig_kind = "NOOP"
        elif is_block_state_obj:
            status = "DEDICATED"
            rig_kind = "BLOCK_STATE_MESH"
        elif has_exact_model:
            status = "DEDICATED"
            rig_kind = "VANILLA_MODEL_EXACT"
        elif has_family_model and has_dedicated_rig:
            status = "DEDICATED"
            rig_kind = "DEDICATED_FAMILY_MODEL"
            model_gap_names.append(name)
        elif has_dedicated_rig and not is_placeholder_rig:
            status = "DEDICATED"
            rig_kind = "DEDICATED_PROC_RIG"
            if not is_item_or_projectile_renderer:
                model_gap_names.append(name)
        elif is_placeholder_rig and is_display_or_knot:
            # Displays/leash_knot/lightning_bolt have placeholder rigs unless dedicated renderer exists
            status = "GENERIC_FALLBACK"
            rig_kind = "PLACEHOLDER_LOGIC_RIG"
        else:
            status = "GENERIC_FALLBACK"
            rig_kind = "ARCHETYPE_PROXY"

        counts[status] += 1
        items.append(
            {
                "id": eid,
                "name": name,
                "status": status,
                "rig_kind": rig_kind,
                "vanilla_renderer": v_renderer,
                "exact_vanilla_model": has_exact_model,
                "dedicated_proc_rig": has_dedicated_rig and not is_placeholder_rig,
                "texture_status": tex_status,
                "texture_source": tex_src,
            }
        )

    items.sort(key=lambda r: (r["id"] if r["id"] is not None else 9999, r["name"]))
    rig_breakdown = Counter(r["rig_kind"] for r in items)
    return {
        "summary": {
            "total": len(items),
            "dedicated": counts["DEDICATED"],
            "generic_fallback": counts["GENERIC_FALLBACK"],
            "missing": counts["MISSING"],
            "rig_breakdown": dict(sorted(rig_breakdown.items())),
            "exact_vanilla_models": sum(1 for r in items if r["exact_vanilla_model"]),
            "texture_unmapped": len(tex_gap_names),
            "texture_unmapped_names": sorted(tex_gap_names),
            "no_exact_model_json_count": len(model_gap_names),
        },
        "items": items,
    }


# ---------------------------------------------------------------------------
# Domain 4: Particle Types Coverage (ALL 109 Vanilla ParticleTypes)
# ---------------------------------------------------------------------------


def audit_particles(vanilla_src: Path) -> dict[str, Any]:
    pt_java = read_text(vanilla_src / "net/minecraft/core/particles/ParticleTypes.java")
    pe_java = read_text(vanilla_src / "net/minecraft/client/particle/ParticleEngine.java")
    if not pt_java:
        return {"error": "ParticleTypes.java not found", "items": [], "summary": {}}

    # Map field name -> registry name
    field_to_reg: dict[str, str] = {}
    ordered_particles: list[str] = []
    for field, reg in re.findall(
        r"public static final [A-Za-z0-9_<>]+\s+([A-Z0-9_]+)\s*=\s*ParticleTypes\.register\(\s*\"([^\"]+)\"",
        pt_java,
    ):
        field_to_reg[field] = reg
        ordered_particles.append(reg)

    # Parse ParticleEngine.register provider classes
    providers: dict[str, str] = {}
    for field, factory in re.findall(r"this\.register\(\s*ParticleTypes\.([A-Z0-9_]+)\s*,\s*([^;\n]+);", pe_java):
        reg = field_to_reg.get(field)
        if reg:
            providers[reg] = factory.strip().rstrip(")")

    # Load particle_definitions from assets/vanilla_world_facts_1211.json
    wf_path = REPO_ROOT / "assets/vanilla_world_facts_1211.json"
    wf_doc = json.loads(read_text(wf_path)) if wf_path.is_file() else {}
    pdefs: dict[str, list[str]] = wf_doc.get("particle_definitions", {}).get("entries", {})

    # Parse client-port/src/ber_instancing.rs (handles wrapped `{ Self::Variant }` arms too).
    ber_rs = read_text(REPO_ROOT / "client-port/src/ber_instancing.rs")
    reg_to_variant: dict[str, str] = {}
    from_reg_body = extract_fn_body(ber_rs, r"pub fn from_registry_name\s*\([^)]*\)")
    for m in re.finditer(
        r'("[^"]+"(?:\s*\|\s*"[^"]+")*)\s*=>\s*\{?\s*Self::([A-Za-z0-9_]+)\s*\}?',
        from_reg_body,
    ):
        variant = m.group(2)
        for alias in re.findall(r'"([^"]+)"', m.group(1)):
            reg_to_variant[alias] = variant

    # Parse PROTOCOL767_PARTICLE_KINDS variants
    proto_variants: list[str] = []
    m_proto = re.search(r"pub const PROTOCOL767_PARTICLE_KINDS[^=]*=\s*\[(.*?)\];", ber_rs, re.S)
    if m_proto:
        proto_variants = re.findall(r"VanillaParticleKind::([A-Za-z0-9_]+)", m_proto.group(1))
    proto_set = set(proto_variants)

    # Parse is_terrain_sheet in ber_instancing.rs
    terrain_sheet_body = extract_fn_body(ber_rs, r"pub fn is_terrain_sheet\s*\([^)]*\)")
    terrain_sheet_variants = set(re.findall(r"VanillaParticleKind::([A-Za-z0-9_]+)", terrain_sheet_body))

    # Parse client-gpu/src/live_session/render_data/fx.rs block_sprite & special_particle_sprite_uv
    fx_rs = read_text(REPO_ROOT / "client-gpu/src/live_session/render_data/fx.rs")
    apply_lp_body = extract_fn_body(fx_rs, r"fn\s+apply_level_particles\s*\([^)]*\)")
    sps_fn_body = extract_fn_body(fx_rs, r"fn\s+special_particle_sprite_uv\s*\([^)]*\)")
    block_sprite_variants: set[str] = set()
    m_bs = re.search(r"let\s+block_sprite\s*=(.*?);", apply_lp_body, re.S)
    if m_bs:
        block_sprite_variants = set(re.findall(r"VanillaParticleKind::([A-Za-z0-9_]+)", m_bs.group(1)))
    if "special_particle_sprite_uv" in apply_lp_body and "block_particle_sprite(" in sps_fn_body:
        block_sprite_variants.update(re.findall(r"VanillaParticleKind::([A-Za-z0-9_]+)", sps_fn_body))
    fx_uses_special_sprites = (
        "special_particle_sprite_uv" in apply_lp_body
        and "vanilla_fx_facts()" in sps_fn_body
        and "special_particle_sprite(" in sps_fn_body
    )
    sps_entries: dict[str, dict[str, Any]] = {}
    fx_facts_path = REPO_ROOT / "assets/vanilla_fx_facts_1211.json"
    if fx_facts_path.is_file() and fx_uses_special_sprites:
        try:
            fx_doc = json.loads(read_text(fx_facts_path))
            raw_sps = fx_doc.get("special_particle_sprites", {}) if isinstance(fx_doc, dict) else {}
            if isinstance(raw_sps, dict):
                sps_entries = {str(k): v for k, v in raw_sps.items() if isinstance(v, dict)}
        except json.JSONDecodeError:
            pass

    # Parse client-gpu/src/vanilla_jar.rs particle_definition_name aliases
    vj_rs = read_text(REPO_ROOT / "client-gpu/src/vanilla_jar.rs")
    alias_body = extract_fn_body(vj_rs, r"fn\s+particle_definition_name\s*\([^)]*\)")
    def_aliases: dict[str, str] = {}
    for src_name, dst_name in re.findall(r'"([^"]+)"\s*=>\s*"([^"]+)"', alias_body):
        def_aliases[src_name] = dst_name

    # Extra unused particle definition JSONs (present in jar/facts but not registered in ParticleTypes.java)
    unused_defs = sorted(set(pdefs) - set(ordered_particles))

    items = []
    counts = Counter()
    for idx, reg in enumerate(ordered_particles):
        provider = providers.get(reg, "")
        variant = reg_to_variant.get(reg)
        in_protocol = variant is not None and variant in proto_set
        def_key = reg if reg in pdefs else def_aliases.get(reg, reg)
        has_def = def_key in pdefs
        frame_count = len(pdefs.get(def_key, []))

        # Classify vanilla render type from provider class
        is_block_provider = "TerrainParticle" in provider or "BlockMarker" in provider
        is_item_provider = "BreakingItemParticle" in provider
        is_emitter = "SeedParticle" in provider
        is_mob_appearance = "MobAppearanceParticle" in provider

        if not in_protocol:
            status = "MISSING"
            note = "not registered in PROTOCOL767_PARTICLE_KINDS"
        elif has_def:
            status = "SPRITE_MAPPED"
            note = f"{frame_count} frame(s)"
        elif is_emitter or is_mob_appearance:
            status = "PROGRAMMATIC_OK"
            note = provider.split("::")[0].replace("new ", "")
        elif is_block_provider:
            has_block_sprite = variant in block_sprite_variants or (
                fx_uses_special_sprites
                and sps_entries.get(reg, {}).get("source") == "block_state_particle_icon"
                and sps_entries.get(reg, {}).get("sheet") == "blocks"
            )
            if variant in terrain_sheet_variants and has_block_sprite:
                status = "PROGRAMMATIC_OK"
                note = "terrain_sheet + block_sprite"
            else:
                status = "GENERIC_FALLBACK"
                gaps = []
                if variant not in terrain_sheet_variants:
                    gaps.append("missing is_terrain_sheet")
                if not has_block_sprite:
                    gaps.append("missing block_sprite")
                note = ", ".join(gaps)
        elif is_item_provider:
            sps = sps_entries.get(reg)
            has_item_binding = (
                variant in terrain_sheet_variants
                and fx_uses_special_sprites
                and isinstance(sps, dict)
                and sps.get("sheet") == "blocks"
                and (
                    sps.get("source") == "dynamic_item_stack"
                    or (sps.get("source") == "fixed_item" and bool(sps.get("texture")))
                )
            )
            if has_item_binding:
                status = "PROGRAMMATIC_OK"
                note = f"terrain_sheet + vanilla_fx_facts ({sps.get('source')})"
            else:
                status = "GENERIC_FALLBACK"
                note = "missing item/terrain sprite binding"
        else:
            status = "GENERIC_FALLBACK"
            note = "no particle_definitions JSON (generic fallback)"

        counts[status] += 1
        items.append(
            {
                "id": idx,
                "name": reg,
                "status": status,
                "provider": provider,
                "megu_variant": variant,
                "has_definition_json": has_def,
                "frame_count": frame_count,
                "note": note,
            }
        )

    return {
        "summary": {
            "total": len(items),
            "sprite_mapped": counts["SPRITE_MAPPED"],
            "programmatic_ok": counts["PROGRAMMATIC_OK"],
            "generic_fallback": counts["GENERIC_FALLBACK"],
            "missing": counts["MISSING"],
            "unused_definition_jsons": unused_defs,
            "megu_protocol_count": len(proto_variants),
        },
        "items": items,
    }


# ---------------------------------------------------------------------------
# Rendering
# ---------------------------------------------------------------------------


def print_report(results: dict[str, Any], only_diffs: bool, elapsed_ms: float) -> None:
    print(f"=== Megu Visual-FX & Entity-Render Direct-.java Parity X-Ray ({elapsed_ms:.0f} ms) ===")
    print()

    if "entity-event" in results:
        r = results["entity-event"]
        s = r["summary"]
        print(
            f"[1] EntityEvent (S2C 0x1F): "
            f"{s['handled']}/{s['total']} handled | "
            f"{s['missing']} missing ({s['high_impact_missing']} high-impact player-visible)"
        )
        rows = [it for it in r["items"] if not only_diffs or it["status"] != "HANDLED"]
        hi = [it for it in rows if it["status"] != "HANDLED" and it["high_impact"]]
        lo = [it for it in rows if it["status"] != "HANDLED" and not it["high_impact"]]
        ok = [it for it in rows if it["status"] == "HANDLED"]
        if ok and not only_diffs:
            print("    HANDLED:")
            for it in ok:
                print(f"      {it['id']:>2}  {it['name']:<32} {', '.join(it['megu_handlers'])}")
        if hi:
            print("    HIGH-IMPACT MISSING (player-visible FX):")
            for it in hi:
                fx = ",".join(it["fx"])
                cls = ",".join(it["vanilla_classes"][:3]) or "-"
                print(f"      {it['id']:>2}  {it['name']:<32} fx=[{fx:<24}] owners={cls}")
        if lo:
            print(f"    LOW-IMPACT/STATE MISSING ({len(lo)}): " + ", ".join(f"{it['id']}:{it['name']}" for it in lo))
        print()

    if "level-event" in results:
        r = results["level-event"]
        s = r["summary"]
        print(
            f"[2] LevelEvent (S2C 0x28): "
            f"{s['handled']}/{s['total']} fully handled | "
            f"sound_only={s['sound_only']} partial_fx={s['partial_fx']} "
            f"particle_only={s['particle_only']} missing={s['missing']} "
            f"(missing_sound={s['missing_sound_total']}, missing_particle={s['missing_particle_total']})"
        )
        rows = [it for it in r["items"] if not only_diffs or it["status"] != "HANDLED"]
        for label, status in [
            ("MISSING (sound + particle)", "MISSING"),
            ("PARTICLE_ONLY (missing sound)", "PARTICLE_ONLY"),
            ("PARTIAL_FX (tactile approx, missing vanilla particles)", "PARTIAL_FX"),
            ("SOUND_ONLY (missing vanilla particles)", "SOUND_ONLY"),
            ("HANDLED", "HANDLED"),
        ]:
            group = [it for it in rows if it["status"] == status]
            if not group:
                continue
            print(f"    {label} ({len(group)}):")
            for it in group:
                g = " [GLOBAL]" if it["global"] else ""
                d = f" delegate={it['delegate']}" if it["delegate"] else ""
                print(f"      {it['id']:>4}  {it['name']:<42}{g}{d}")
        print()

    if "entity-rig" in results:
        r = results["entity-rig"]
        s = r["summary"]
        print(
            f"[3] Entity Rigs & Appearance (130 EntityTypes): "
            f"{s['dedicated']}/{s['total']} dedicated | "
            f"generic_fallback={s['generic_fallback']} missing={s['missing']} | "
            f"exact_vanilla_models={s['exact_vanilla_models']} | "
            f"texture_unmapped={s['texture_unmapped']}"
        )
        print("    Rig breakdown: " + ", ".join(f"{k}={v}" for k, v in s["rig_breakdown"].items()))
        if s["texture_unmapped_names"]:
            print("    Texture state-unmapped: " + ", ".join(s["texture_unmapped_names"]))
        rows = [it for it in r["items"] if not only_diffs or it["status"] != "DEDICATED" or it["texture_status"] in ("STATE_UNMAPPED", "MISSING")]
        gf = [it for it in rows if it["status"] == "GENERIC_FALLBACK"]
        ms = [it for it in rows if it["status"] == "MISSING"]
        if ms:
            print(f"    MISSING ({len(ms)}):")
            for it in ms:
                print(f"      {str(it['id']):>3}  {it['name']:<26} v={it['vanilla_renderer']} tex={it['texture_status']}")
        if gf:
            print(f"    GENERIC_FALLBACK ({len(gf)}):")
            for it in gf:
                print(f"      {str(it['id']):>3}  {it['name']:<26} rig={it['rig_kind']:<22} v={it['vanilla_renderer']} tex={it['texture_status']}")
        if not only_diffs:
            ded = [it for it in rows if it["status"] == "DEDICATED"]
            print(f"    DEDICATED ({len(ded)}): (use --only-diffs to hide)")
        print()

    if "particles" in results:
        r = results["particles"]
        s = r["summary"]
        print(
            f"[4] ParticleTypes: "
            f"{s['sprite_mapped'] + s['programmatic_ok']}/{s['total']} covered "
            f"(sprite_mapped={s['sprite_mapped']}, programmatic_ok={s['programmatic_ok']}) | "
            f"generic_fallback={s['generic_fallback']} missing={s['missing']}"
        )
        if s["unused_definition_jsons"]:
            print("    Unused jar particle JSONs (not in ParticleTypes.java): " + ", ".join(s["unused_definition_jsons"]))
        rows = [it for it in r["items"] if not only_diffs or it["status"] not in ("SPRITE_MAPPED", "PROGRAMMATIC_OK")]
        for label, status in [
            ("MISSING", "MISSING"),
            ("GENERIC_FALLBACK", "GENERIC_FALLBACK"),
            ("PROGRAMMATIC_OK", "PROGRAMMATIC_OK"),
            ("SPRITE_MAPPED", "SPRITE_MAPPED"),
        ]:
            group = [it for it in rows if it["status"] == status]
            if not group:
                continue
            print(f"    {label} ({len(group)}):")
            for it in group:
                print(f"      {it['id']:>3}  {it['name']:<38} {it['note']}")
        print()


def has_strict_failures(results: dict[str, Any]) -> bool:
    if "entity-event" in results:
        if results["entity-event"]["summary"].get("high_impact_missing", 0) > 0:
            return True
    if "level-event" in results:
        s = results["level-event"]["summary"]
        if s.get("missing", 0) > 0 or s.get("missing_sound_total", 0) > 0 or s.get("missing_particle_total", 0) > 0:
            return True
    if "entity-rig" in results:
        s = results["entity-rig"]["summary"]
        if s.get("missing", 0) > 0 or s.get("generic_fallback", 0) > 0:
            return True
    if "particles" in results:
        s = results["particles"]["summary"]
        if s.get("missing", 0) > 0 or s.get("generic_fallback", 0) > 0:
            return True
    return False


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Zero-quota Vanilla 1.21.1 Visual-FX & Entity-Render Direct-.java Parity X-Ray."
    )
    parser.add_argument(
        "--domain",
        choices=("all", "entity-event", "level-event", "entity-rig", "particles"),
        default="all",
        help="Domain to audit (default: all).",
    )
    parser.add_argument(
        "--only-diffs",
        action="store_true",
        help="Hide fully covered/handled items.",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Emit machine-readable JSON output.",
    )
    parser.add_argument(
        "--strict",
        action="store_true",
        help="Exit 1 if any MISSING or high-impact GENERIC_FALLBACK items exist.",
    )
    parser.add_argument(
        "--vanilla-src",
        type=Path,
        default=DEFAULT_VANILLA_SRC,
        help=f"Path to decompiled Vanilla 1.21.1 source (default: {DEFAULT_VANILLA_SRC}).",
    )
    args = parser.parse_args()

    t0 = time.perf_counter()
    if not args.vanilla_src.is_dir():
        print(f"error: vanilla source directory not found: {args.vanilla_src}", file=sys.stderr)
        return 2

    domains = (
        ("entity-event", "level-event", "entity-rig", "particles")
        if args.domain == "all"
        else (args.domain,)
    )
    runners = {
        "entity-event": audit_entity_events,
        "level-event": audit_level_events,
        "entity-rig": audit_entity_rigs,
        "particles": audit_particles,
    }
    results = {d: runners[d](args.vanilla_src) for d in domains}
    elapsed_ms = (time.perf_counter() - t0) * 1000.0

    for d, r in results.items():
        if "error" in r:
            print(f"error [{d}]: {r['error']}", file=sys.stderr)
            return 2

    if args.json:
        out = {"elapsed_ms": round(elapsed_ms, 2), "domains": results}
        if args.only_diffs:
            for d, r in out["domains"].items():
                if d == "entity-event":
                    r["items"] = [it for it in r["items"] if it["status"] != "HANDLED"]
                elif d == "level-event":
                    r["items"] = [it for it in r["items"] if it["status"] != "HANDLED"]
                elif d == "entity-rig":
                    r["items"] = [
                        it for it in r["items"]
                        if it["status"] != "DEDICATED" or it["texture_status"] in ("STATE_UNMAPPED", "MISSING")
                    ]
                elif d == "particles":
                    r["items"] = [
                        it for it in r["items"]
                        if it["status"] not in ("SPRITE_MAPPED", "PROGRAMMATIC_OK")
                    ]
        print(json.dumps(out, indent=2))
    else:
        print_report(results, args.only_diffs, elapsed_ms)

    if args.strict and has_strict_failures(results):
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
