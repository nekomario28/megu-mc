# SPDX-License-Identifier: LGPL-3.0-or-later
"""Tier 1.5 / Tier 2 Pixel + Semantic-ROI Differential Comparator (pure stdlib).

Capabilities:
  1. `rasterize_canonical_ops(w, h, ops)`: deterministic software RGBA8 rasterizer
     for CanonicalDrawOp lists (FillRect, FillGradient, BorderRect, ItemStack, TextRun)
     with exact src-over blending and scissor clipping (~2-4 ms per frame).
  2. `diff_rgba_with_roi(v_rgba, m_rgba, w, h, v_ops, m_ops)`: computes pixel metrics
     (changed pixels, max/mean channel delta, alpha diff) AND extracts connected
     bounding-box ROIs of changed pixels, reverse-projecting each ROI onto the
     overlapping Vanilla/Megu DrawOps to pinpoint exact semantic causes.
  3. `compare_png_files(vanilla_png, megu_png, ...)`: bridges external Tier 2
     GPU (`capture_frame_view`) and Xvfb Vanilla client captures using `pixel_parity.py`.
"""
from __future__ import annotations

import hashlib
import sys
from collections import deque
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
if str(REPO_ROOT / "tools") not in sys.path:
    sys.path.insert(0, str(REPO_ROOT / "tools"))


def _blend_px(buf: bytearray, idx: int, r: int, g: int, b: int, a: int) -> None:
    if a <= 0:
        return
    if a >= 255:
        buf[idx] = r
        buf[idx + 1] = g
        buf[idx + 2] = b
        buf[idx + 3] = 255
        return
    inv = 255 - a
    buf[idx] = (r * a + buf[idx] * inv + 127) // 255
    buf[idx + 1] = (g * a + buf[idx + 1] * inv + 127) // 255
    buf[idx + 2] = (b * a + buf[idx + 2] * inv + 127) // 255
    buf[idx + 3] = min(255, a + (buf[idx + 3] * inv + 127) // 255)


def _clip_bounds(rect: dict[str, Any], clip: dict[str, Any] | None, w: int, h: int) -> tuple[int, int, int, int]:
    x0 = max(0, int(rect["x"]))
    y0 = max(0, int(rect["y"]))
    x1 = min(w, int(rect["x"]) + max(0, int(rect["w"])))
    y1 = min(h, int(rect["y"]) + max(0, int(rect["h"])))
    if isinstance(clip, dict):
        cx0 = int(clip["x"])
        cy0 = int(clip["y"])
        cx1 = cx0 + max(0, int(clip["w"]))
        cy1 = cy0 + max(0, int(clip["h"]))
        x0 = max(x0, cx0)
        y0 = max(y0, cy0)
        x1 = min(x1, cx1)
        y1 = min(y1, cy1)
    return x0, y0, x1, y1


def _fill_rect_rgba(buf: bytearray, w: int, h: int, x0: int, y0: int, x1: int, y1: int, rgba: tuple[int, int, int, int]) -> None:
    r, g, b, a = rgba
    if a <= 0 or x0 >= x1 or y0 >= y1:
        return
    for y in range(y0, y1):
        row = y * w * 4
        for x in range(x0, x1):
            _blend_px(buf, row + x * 4, r, g, b, a)


def rasterize_canonical_ops(
    width: int,
    height: int,
    ops: list[dict[str, Any]],
    *,
    bg_rgba: tuple[int, int, int, int] = (32, 32, 32, 255),
) -> bytearray:
    """Deterministically rasterize a CanonicalDrawOp list into an RGBA8 buffer."""
    buf = bytearray(width * height * 4)
    br, bg, bb, ba = bg_rgba
    for i in range(0, len(buf), 4):
        buf[i] = br
        buf[i + 1] = bg
        buf[i + 2] = bb
        buf[i + 3] = ba

    ordered = sorted(ops, key=lambda o: int(o.get("order", 0)))
    for op in ordered:
        kind = op.get("kind")
        rect = op.get("rect")
        if not isinstance(rect, dict):
            continue
        clip = op.get("clip")
        x0, y0, x1, y1 = _clip_bounds(rect, clip, width, height)
        if x0 >= x1 or y0 >= y1:
            continue

        if kind == "FillRect":
            c = op.get("color") or {}
            _fill_rect_rgba(
                buf, width, height, x0, y0, x1, y1,
                (int(c.get("r", 255)), int(c.get("g", 255)), int(c.get("b", 255)), int(c.get("a", 255))),
            )
        elif kind == "FillGradient":
            ct = op.get("color") or {}
            cb = op.get("color_bottom") or ct
            tr, tg, tb, ta = int(ct.get("r", 255)), int(ct.get("g", 255)), int(ct.get("b", 255)), int(ct.get("a", 255))
            br2, bg2, bb2, ba2 = int(cb.get("r", tr)), int(cb.get("g", tg)), int(cb.get("b", tb)), int(cb.get("a", ta))
            ry0 = int(rect["y"])
            rh = max(1, int(rect["h"]) - 1)
            for y in range(y0, y1):
                t = max(0.0, min(1.0, (y - ry0) / rh))
                rr = round(tr + (br2 - tr) * t)
                gg = round(tg + (bg2 - tg) * t)
                bb_c = round(tb + (bb2 - tb) * t)
                aa = round(ta + (ba2 - ta) * t)
                row = y * width * 4
                for x in range(x0, x1):
                    _blend_px(buf, row + x * 4, rr, gg, bb_c, aa)
        elif kind == "BorderRect":
            c = op.get("color") or {}
            rgba = (int(c.get("r", 255)), int(c.get("g", 255)), int(c.get("b", 255)), int(c.get("a", 255)))
            th = max(1, int(op.get("thickness") or 1))
            rx0, ry0 = int(rect["x"]), int(rect["y"])
            rx1, ry1 = rx0 + int(rect["w"]), ry0 + int(rect["h"])
            # Top, bottom, left, right strips (strictly hollow interior!)
            _fill_rect_rgba(buf, width, height, x0, y0, x1, min(y1, ry0 + th), rgba)
            _fill_rect_rgba(buf, width, height, x0, max(y0, ry1 - th), x1, y1, rgba)
            _fill_rect_rgba(buf, width, height, x0, max(y0, ry0 + th), min(x1, rx0 + th), min(y1, ry1 - th), rgba)
            _fill_rect_rgba(buf, width, height, max(x0, rx1 - th), max(y0, ry0 + th), x1, min(y1, ry1 - th), rgba)
        elif kind == "ItemStack":
            # Deterministic item color swatch inside inner 14x14 so z-order OVER vs UNDER changes pixels!
            iid = str(op.get("item_id") or "item")
            dig = hashlib.sha256(iid.encode("utf-8")).digest()
            rgba = (64 + (dig[0] % 160), 64 + (dig[1] % 160), 64 + (dig[2] % 160), 255)
            ix0 = max(x0, int(rect["x"]) + 1)
            iy0 = max(y0, int(rect["y"]) + 1)
            ix1 = min(x1, int(rect["x"]) + int(rect["w"]) - 1)
            iy1 = min(y1, int(rect["y"]) + int(rect["h"]) - 1)
            _fill_rect_rgba(buf, width, height, ix0, iy0, ix1, iy1, rgba)
        elif kind == "TextRun":
            c = op.get("color") or {}
            cr, cg, cb, ca = int(c.get("r", 255)), int(c.get("g", 255)), int(c.get("b", 255)), int(c.get("a", 255))
            if op.get("drop_shadow"):
                sr, sg, sb = (cr & 0xFC) >> 2, (cg & 0xFC) >> 2, (cb & 0xFC) >> 2
                _fill_rect_rgba(buf, width, height, min(width, x0 + 1), min(height, y0 + 1), min(width, x1 + 1), min(height, y1 + 1), (sr, sg, sb, ca))
            pen_x = int(rect["x"])
            glyphs = op.get("glyphs") or []
            if glyphs:
                for g in glyphs:
                    adv = max(1, round(float(g.get("advance", 6))))
                    gx0 = max(x0, pen_x)
                    gx1 = min(x1, pen_x + max(1, adv - 1))
                    if g.get("missing"):
                        # Distinct missing-glyph tofu color so pixel diff immediately flags missing CJK
                        _fill_rect_rgba(buf, width, height, gx0, y0, gx1, min(y1, y0 + 8), (255, 0, 255, 255))
                    else:
                        _fill_rect_rgba(buf, width, height, gx0, y0, gx1, min(y1, y0 + 7), (cr, cg, cb, ca))
                    pen_x += adv
            else:
                _fill_rect_rgba(buf, width, height, x0, y0, x1, min(y1, y0 + 7), (cr, cg, cb, ca))

    return buf


def _rects_overlap(a: dict[str, int], b: dict[str, Any]) -> bool:
    return (
        a["x"] < int(b["x"]) + int(b["w"])
        and int(b["x"]) < a["x"] + a["w"]
        and a["y"] < int(b["y"]) + int(b["h"])
        and int(b["y"]) < a["y"] + a["h"]
    )


def diff_rgba_with_roi(
    v_rgba: bytes | bytearray,
    m_rgba: bytes | bytearray,
    width: int,
    height: int,
    v_ops: list[dict[str, Any]] | None = None,
    m_ops: list[dict[str, Any]] | None = None,
    *,
    max_channel_tol: int = 0,
) -> dict[str, Any]:
    """Compare two RGBA8 buffers and reverse-map changed pixel ROIs onto semantic DrawOps."""
    expected_len = width * height * 4
    if len(v_rgba) != expected_len or len(m_rgba) != expected_len:
        raise ValueError(f"RGBA buffer length mismatch for {width}x{height}")

    tile = 8
    tw = (width + tile - 1) // tile
    th = (height + tile - 1) // tile
    dirty_tiles: dict[tuple[int, int], list[int]] = {}

    changed_px = 0
    alpha_changed_px = 0
    max_delta = 0
    sum_delta = 0

    for y in range(height):
        row = y * width * 4
        ty = y // tile
        for x in range(width):
            i = row + x * 4
            dr = abs(v_rgba[i] - m_rgba[i])
            dg = abs(v_rgba[i + 1] - m_rgba[i + 1])
            db = abs(v_rgba[i + 2] - m_rgba[i + 2])
            da = abs(v_rgba[i + 3] - m_rgba[i + 3])
            d = max(dr, dg, db, da)
            if d > max_channel_tol:
                changed_px += 1
                if da > 0:
                    alpha_changed_px += 1
                if d > max_delta:
                    max_delta = d
                sum_delta += d
                tk = (x // tile, ty)
                box = dirty_tiles.get(tk)
                if box is None:
                    dirty_tiles[tk] = [x, y, x + 1, y + 1, 1, d]
                else:
                    if x < box[0]:
                        box[0] = x
                    if y < box[1]:
                        box[1] = y
                    if x + 1 > box[2]:
                        box[2] = x + 1
                    if y + 1 > box[3]:
                        box[3] = y + 1
                    box[4] += 1
                    if d > box[5]:
                        box[5] = d

    # Connected-component merge over dirty 8x8 tiles (4-connected + diagonal)
    visited: set[tuple[int, int]] = set()
    rois: list[dict[str, Any]] = []
    v_ops = v_ops or []
    m_ops = m_ops or []

    for tk in sorted(dirty_tiles):
        if tk in visited:
            continue
        q = deque([tk])
        visited.add(tk)
        x0, y0, x1, y1, px_cnt, roi_max = dirty_tiles[tk]
        while q:
            cx, cy = q.popleft()
            for dx in (-1, 0, 1):
                for dy in (-1, 0, 1):
                    if dx == 0 and dy == 0:
                        continue
                    nb = (cx + dx, cy + dy)
                    if nb in dirty_tiles and nb not in visited:
                        visited.add(nb)
                        q.append(nb)
                        bx = dirty_tiles[nb]
                        x0 = min(x0, bx[0])
                        y0 = min(y0, bx[1])
                        x1 = max(x1, bx[2])
                        y1 = max(y1, bx[3])
                        px_cnt += bx[4]
                        roi_max = max(roi_max, bx[5])

        bbox = {"x": x0, "y": y0, "w": x1 - x0, "h": y1 - y0}
        v_causes = [
            {"order": o.get("order"), "role": o.get("role"), "kind": o.get("kind")}
            for o in v_ops
            if isinstance(o.get("rect"), dict) and _rects_overlap(bbox, o["rect"])
        ]
        m_causes = [
            {"order": o.get("order"), "role": o.get("role"), "kind": o.get("kind")}
            for o in m_ops
            if isinstance(o.get("rect"), dict) and _rects_overlap(bbox, o["rect"])
        ]
        rois.append(
            {
                "bbox": bbox,
                "changed_pixels": px_cnt,
                "max_channel_delta": roi_max,
                "vanilla_ops": v_causes[:6],
                "megu_ops": m_causes[:6],
            }
        )

    rois.sort(key=lambda r: (-r["changed_pixels"], r["bbox"]["y"], r["bbox"]["x"]))
    total_px = width * height
    return {
        "match": changed_px == 0,
        "width": width,
        "height": height,
        "changed_pixels": changed_px,
        "changed_pct": round((changed_px / total_px * 100.0) if total_px else 0.0, 4),
        "alpha_changed_pixels": alpha_changed_px,
        "max_channel_delta": max_delta,
        "mean_channel_delta": round((sum_delta / total_px) if total_px else 0.0, 4),
        "roi_count": len(rois),
        "rois": rois[:20],
    }


def compare_png_files(
    vanilla_png: Path,
    megu_png: Path,
    v_ops: list[dict[str, Any]] | None = None,
    m_ops: list[dict[str, Any]] | None = None,
    *,
    profile: str = "exact",
) -> dict[str, Any]:
    """Tier 2 bridge: decode two PNG files via `pixel_parity.py` and run ROI-attributed diff."""
    import pixel_parity as pp  # type: ignore

    vw, vh, v_rgba = pp.decode_png_rgba(vanilla_png.read_bytes())
    mw, mh, m_rgba = pp.decode_png_rgba(megu_png.read_bytes())
    if (vw, vh) != (mw, mh):
        return {
            "match": False,
            "error": f"dimension mismatch: vanilla={vw}x{vh} vs megu={mw}x{mh}",
            "roi_count": 0,
            "rois": [],
        }
    tol = 0 if profile == "exact" else pp.ADAPTER_MAX_CHANNEL_DELTA
    return diff_rgba_with_roi(v_rgba, m_rgba, vw, vh, v_ops, m_ops, max_channel_tol=tol)
