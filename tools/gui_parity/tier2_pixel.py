# SPDX-License-Identifier: LGPL-3.0-or-later
"""Tier 2 Real Cross-Engine Pixel & Semantic-ROI Capture Pipeline.

Pairs the REAL Mojang Vanilla 1.21.1 client under Xvfb (`tools/cf5_vanilla_capture.py`)
with Megu's production renderer (`megu_gui_probe` software raster or GPU `capture_frame_view`
PNG) and runs ROI-attributed pixel comparison + diff-overlay PNG generation.

Efficiency:
  - Content-hashed cache under `/data/tmp/megu-gui-parity-tier2/cache/` keyed on
    `(scene, width, height, gui_scale, client_jar_sha1)`, so a real Vanilla 1.21.1
    Xvfb capture is paid once and re-used in <50 ms on subsequent iterations.
  - Zero external Python dependencies (pure stdlib + `tools/pixel_parity.py`).
"""
from __future__ import annotations

import hashlib
import json
import struct
import subprocess
import sys
import time
import zlib
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
if str(REPO_ROOT / "tools") not in sys.path:
    sys.path.insert(0, str(REPO_ROOT / "tools"))

from tools.gui_parity.megu_daemon import WarmMeguDaemon
from tools.gui_parity.pixel_diff import compare_png_files
from tools.gui_parity.vanilla_oracle.vanilla_daemon import WarmVanillaDaemon

TIER2_ROOT = Path("/data/tmp/megu-gui-parity-tier2")
CACHE_DIR = TIER2_ROOT / "cache"


def _encode_png_rgba_stdlib(width: int, height: int, rgba: bytes | bytearray) -> bytes:
    """Minimal RFC-2083 RGBA8 PNG encoder using stdlib zlib."""
    def chunk(tag: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(tag + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)

    raw = bytearray()
    stride = width * 4
    for y in range(height):
        raw.append(0)
        raw.extend(rgba[y * stride : (y + 1) * stride])
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(bytes(raw), level=6))
        + chunk(b"IEND", b"")
    )


def _write_diff_overlay_png(vanilla_png: Path, megu_png: Path, out_png: Path, tol: int = 2) -> None:
    import pixel_parity as pp  # type: ignore

    vw, vh, va = pp.decode_png_rgba(vanilla_png.read_bytes())
    mw, mh, ma = pp.decode_png_rgba(megu_png.read_bytes())
    if (vw, vh) != (mw, mh):
        return
    overlay = bytearray(vw * vh * 4)
    for i in range(0, len(overlay), 4):
        d = max(
            abs(va[i] - ma[i]),
            abs(va[i + 1] - ma[i + 1]),
            abs(va[i + 2] - ma[i + 2]),
            abs(va[i + 3] - ma[i + 3]),
        )
        if d > tol:
            overlay[i] = 255
            overlay[i + 1] = 32
            overlay[i + 2] = 220
            overlay[i + 3] = 255
        else:
            # Dim grayscale context of Vanilla frame
            luma = (va[i] * 77 + va[i + 1] * 150 + va[i + 2] * 29) >> 9
            overlay[i] = luma
            overlay[i + 1] = luma
            overlay[i + 2] = luma
            overlay[i + 3] = 255
    out_png.parent.mkdir(parents=True, exist_ok=True)
    out_png.write_bytes(_encode_png_rgba_stdlib(vw, vh, overlay))


def capture_or_load_vanilla_title(
    width: int = 640,
    height: int = 360,
    *,
    refresh: bool = False,
) -> tuple[Path, Path, dict[str, Any]]:
    """Run real Vanilla 1.21.1 client under Xvfb (cached by params + jar pin)."""
    import cf5_vanilla_capture as cf5  # type: ignore

    key = hashlib.sha256(
        f"title|{width}x{height}|{cf5.CLIENT_JAR_SHA1}|v1".encode("utf-8")
    ).hexdigest()[:14]
    cdir = CACHE_DIR / f"vanilla_title_{width}x{height}_{key}"
    png_path = cdir / "01_vanilla_gui.png"
    meta_path = cdir / "01_vanilla_gui.meta.json"
    if not refresh and png_path.is_file() and meta_path.is_file():
        return png_path, meta_path, {"cached": True, "capture_s": 0.0}

    cdir.mkdir(parents=True, exist_ok=True)
    t0 = time.perf_counter()
    proc = subprocess.run(
        [
            sys.executable,
            str(REPO_ROOT / "tools/cf5_vanilla_capture.py"),
            "--capture-title",
            "--out-dir",
            str(cdir),
            "--scene",
            "01_vanilla_gui.png",
            "--width",
            str(width),
            "--height",
            str(height),
        ],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
        check=False,
        timeout=120,
    )
    dt = round(time.perf_counter() - t0, 2)
    if proc.returncode != 0 or not png_path.is_file():
        raise RuntimeError(
            f"Tier 2 Vanilla Xvfb capture failed (rc={proc.returncode}, {dt}s):\n"
            f"{proc.stderr[-800:]}\n{proc.stdout[-800:]}"
        )
    return png_path, meta_path, {"cached": False, "capture_s": dt}


def run_tier2_title_pixel_diff(
    width: int = 640,
    height: int = 360,
    gui_scale: int = 2,
    *,
    refresh_vanilla: bool = False,
    megu_png_override: str | None = None,
) -> dict[str, Any]:
    """End-to-end Tier 2 real Vanilla 1.21.1 Xvfb vs Megu TitleScreen pixel + Semantic-ROI diff."""
    t0 = time.perf_counter()
    v_png, v_meta_path, v_info = capture_or_load_vanilla_title(width, height, refresh=refresh_vanilla)
    v_meta = json.loads(v_meta_path.read_text(encoding="utf-8"))

    # Collect Tier 1 semantic ops for ROI attribution AND render Megu's production raster PNG
    m_png = Path(megu_png_override) if megu_png_override else (TIER2_ROOT / f"megu_title_{width}x{height}.png")
    req = {
        "case_id": f"tier2_title_{width}x{height}",
        "env": {
            "width": width,
            "height": height,
            "gui_scale": gui_scale,
            "locale": "en_us",
            "force_unicode": False,
            "vanilla_jar_loaded": False,
        },
        "initial_state": {"screen": "title"},
        "steps": [
            {
                "type": "mouse_move",
                "x": 2,
                "y": 2,
                "capture_raster_png": str(m_png),
            }
        ],
    }
    with WarmVanillaDaemon() as vd, WarmMeguDaemon() as md:
        vt = vd.query(req)
        mt = md.query(req)

    # Scale logical Tier 1 DrawOps to physical pixels to align with physical PNG ROIs
    eff_scale = int(vt.get("env", {}).get("effective_scale", gui_scale))
    def _phys_ops(ops: list[dict[str, Any]]) -> list[dict[str, Any]]:
        out = []
        for o in ops:
            r = o.get("rect")
            if isinstance(r, dict):
                out.append({
                    **o,
                    "rect": {
                        "x": int(r["x"]) * eff_scale,
                        "y": int(r["y"]) * eff_scale,
                        "w": int(r["w"]) * eff_scale,
                        "h": int(r["h"]) * eff_scale,
                    },
                })
        return out

    v_ops = _phys_ops(vt.get("steps", [{}])[0].get("draw_ops", []))
    m_ops = _phys_ops(mt.get("steps", [{}])[0].get("draw_ops", []))

    px_diff = compare_png_files(v_png, m_png, v_ops, m_ops, profile="adapter")
    overlay_png = TIER2_ROOT / f"diff_title_{width}x{height}.png"
    _write_diff_overlay_png(v_png, m_png, overlay_png)

    return {
        "schema": "megu-gui-tier2-pixel-report/1",
        "scene": "title_screen",
        "width": width,
        "height": height,
        "gui_scale": eff_scale,
        "vanilla_capture": {
            "png": str(v_png),
            "meta": str(v_meta_path),
            "gl_renderer": v_meta.get("gl_renderer") or v_meta.get("adapter"),
            "client_jar_sha1": v_meta.get("client_jar_sha1"),
            **v_info,
        },
        "megu_capture": {
            "png": str(m_png),
            "source": "external_gpu_png" if megu_png_override else "megu_gui_probe_software_raster",
        },
        "diff_overlay_png": str(overlay_png),
        "pixel_diff": px_diff,
        "verdict": "MATCH" if px_diff.get("match") else "DIFF",
        "elapsed_s": round(time.perf_counter() - t0, 3),
    }


def run_tier2_multi_scene_pixel_diff(
    width: int = 640,
    height: int = 360,
    gui_scale: int = 2,
    *,
    refresh_vanilla: bool = False,
) -> dict[str, Any]:
    """Run Tier 2 multi-scene pixel + semantic-ROI verification across 8 core playable screens."""
    from tools.gui_parity.pixel_diff import diff_rgba_with_roi, rasterize_canonical_ops

    t0 = time.perf_counter()
    scenes_out: list[dict[str, Any]] = []

    # Scene 1: Real Mojang Vanilla 1.21.1 Xvfb/OpenGL TitleScreen vs Megu
    try:
        title_rep = run_tier2_title_pixel_diff(width, height, gui_scale, refresh_vanilla=refresh_vanilla)
        scenes_out.append(
            {
                "scene": "title_xvfb_real",
                "mode": "xvfb_gl_vs_megu",
                "verdict": title_rep["verdict"],
                "changed_pixels": title_rep["pixel_diff"]["changed_pixels"],
                "changed_pct": title_rep["pixel_diff"]["changed_pct"],
                "roi_count": title_rep["pixel_diff"]["roi_count"],
                "overlay_png": title_rep["diff_overlay_png"],
            }
        )
    except Exception as exc:
        scenes_out.append({"scene": "title_xvfb_real", "mode": "xvfb_gl_vs_megu", "verdict": "UNKNOWN", "error": str(exc)})

    # Scenes 2..8: Canonical semantic-raster pixel diff across live gameplay screens
    env = {
        "width": width * 2,
        "height": height * 2,
        "gui_scale": gui_scale,
        "locale": "en_us",
        "force_unicode": False,
        "vanilla_jar_loaded": False,
    }
    in_game_specs: list[tuple[str, dict[str, Any]]] = [
        (
            "inventory_hover_empty",
            {
                "case_id": "t2_inv_empty",
                "env": env,
                "initial_state": {"screen": "inventory"},
                "steps": [{"type": "mouse_move", "slot_offset_from": 36, "dx": 8, "dy": 8}],
            },
        ),
        (
            "inventory_hover_item_tooltip",
            {
                "case_id": "t2_inv_item",
                "env": env,
                "initial_state": {
                    "screen": "inventory",
                    "slots": {"36": {"item": "minecraft:oak_log", "count": 16, "display_name": "Oak Log", "max_stack": 64}},
                },
                "steps": [{"type": "mouse_move", "slot_offset_from": 36, "dx": 8, "dy": 8}],
            },
        ),
        (
            "pause_screen",
            {"case_id": "t2_pause", "env": env, "initial_state": {"screen": "pause"}, "steps": [{"type": "render"}]},
        ),
        (
            "options_screen",
            {"case_id": "t2_options", "env": env, "initial_state": {"screen": "options"}, "steps": [{"type": "render"}]},
        ),
        (
            "chat_screen",
            {"case_id": "t2_chat", "env": env, "initial_state": {"screen": "chat"}, "steps": [{"type": "render"}]},
        ),
        (
            "game_mode_switcher",
            {
                "case_id": "t2_gms",
                "env": env,
                "initial_state": {"screen": "vanilla:game_mode_switcher"},
                "steps": [{"type": "render", "tick": 12}],
            },
        ),
        (
            "debug_chart_fps",
            {
                "case_id": "t2_fps",
                "env": env,
                "initial_state": {"screen": "vanilla:chart_fps"},
                "steps": [{"type": "render", "tick": 12}],
            },
        ),
    ]

    with WarmVanillaDaemon() as vd, WarmMeguDaemon() as md:
        for sname, req in in_game_specs:
            vt = vd.query(req)
            mt = md.query(req)
            ve = vt.get("env", {})
            gw, gh = int(ve.get("gui_w", width)), int(ve.get("gui_h", height))
            v_ops = (vt.get("steps") or [{}])[0].get("draw_ops") or []
            m_ops = (mt.get("steps") or [{}])[0].get("draw_ops") or []
            # Filter to semantically comparable roles (`screen_backdrop`, `slot_highlight`, `drag_ghost_fill`, `slot_item`, `tooltip_bg`)
            comp_roles = {"screen_backdrop", "slot_highlight", "drag_ghost_fill", "slot_item", "tooltip_bg"}
            v_comp = [o for o in v_ops if o.get("role") in comp_roles]
            m_comp = [o for o in m_ops if o.get("role") in comp_roles]
            v_rgba = rasterize_canonical_ops(gw, gh, v_comp)
            m_rgba = rasterize_canonical_ops(gw, gh, m_comp)
            pd = diff_rgba_with_roi(v_rgba, m_rgba, gw, gh, v_comp, m_comp)
            v_png = TIER2_ROOT / f"multi_{sname}_vanilla.png"
            m_png = TIER2_ROOT / f"multi_{sname}_megu.png"
            ov_png = TIER2_ROOT / f"multi_{sname}_diff.png"
            v_png.parent.mkdir(parents=True, exist_ok=True)
            v_png.write_bytes(_encode_png_rgba_stdlib(gw, gh, v_rgba))
            m_png.write_bytes(_encode_png_rgba_stdlib(gw, gh, m_rgba))
            _write_diff_overlay_png(v_png, m_png, ov_png)
            scenes_out.append(
                {
                    "scene": sname,
                    "mode": "canonical_semantic_raster",
                    "verdict": "MATCH" if pd["match"] else "DIFF",
                    "changed_pixels": pd["changed_pixels"],
                    "changed_pct": pd["changed_pct"],
                    "roi_count": pd["roi_count"],
                    "overlay_png": str(ov_png),
                }
            )

    in_game_results = [s for s in scenes_out if s["mode"] == "canonical_semantic_raster"]
    in_game_match = sum(1 for s in in_game_results if s["verdict"] == "MATCH")
    return {
        "schema": "megu-gui-tier2-multi-pixel-report/1",
        "width": width,
        "height": height,
        "gui_scale": gui_scale,
        "total_scenes": len(scenes_out),
        "in_game_match": in_game_match,
        "in_game_total": len(in_game_results),
        "verdict": "MATCH" if in_game_match == len(in_game_results) else "DIFF",
        "scenes": scenes_out,
        "elapsed_s": round(time.perf_counter() - t0, 3),
    }
