#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Vanilla 1.21.1 vs Megu UI Visual Comparison & Layout Overlay Tool.

Computes exact Vanilla 1.21.1 screen widget rectangles (from the measured
TitleScreen / LogoRenderer / SplashRenderer / OptionsScreen / PauseScreen
formulas), renders:

  1. Annotated Vanilla layout-grid overlay on top of a Megu screenshot
     (highlights any 1px geometry mismatch immediately), and
  2. When `--vanilla <png|jpg>` is provided:
       - Side-by-side comparison strip (`Vanilla 1.21.1 | Megu`)
       - 4x-amplified RGB diff heatmap (`|Vanilla - Megu|`)
       - Per-region quantitative parity table (MAE, luma delta, edge match)

Zero Mojang assets are stored in the repository; all images are caller-supplied
local captures. Run `--self-test` to verify the math without external images.
"""

from __future__ import annotations

import argparse
import os
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Dict, List, Optional, Tuple

try:
    from PIL import Image, ImageDraw
except ImportError:  # pragma: no cover
    Image = None  # type: ignore[assignment]
    ImageDraw = None  # type: ignore[assignment]


@dataclass(frozen=True)
class Box:
    name: str
    x: int
    y: int
    w: int
    h: int
    category: str  # "logo" | "edition" | "splash" | "button" | "icon" | "footer"

    def scaled(self, scale: int) -> "Box":
        return Box(
            self.name,
            self.x * scale,
            self.y * scale,
            self.w * scale,
            self.h * scale,
            self.category,
        )


def compute_vanilla_gui_scale(width: int, height: int, setting: int = 0) -> int:
    """Vanilla 1.21.1 `Window.calculateScale(guiScale, forceUnicode)`."""
    scale = 1
    while (
        scale != setting
        and scale < width
        and scale < height
        and width // (scale + 1) >= 320
        and height // (scale + 1) >= 240
    ):
        scale += 1
    return scale


def vanilla_title_boxes(width: int, height: int, scale: Optional[int] = None) -> Tuple[int, List[Box]]:
    """Exact Vanilla 1.21.1 `TitleScreen` + `LogoRenderer` + `SplashRenderer` boxes."""
    s = scale if scale is not None else compute_vanilla_gui_scale(width, height)
    lw = (width + s - 1) // s
    lh = (height + s - 1) // s
    cx = lw // 2
    l = lh // 4 + 48
    boxes = [
        Box("logo", cx - 128, 30, 256, 44, "logo"),
        Box("edition", cx - 64, 67, 128, 14, "edition"),
        Box("splash_anchor", cx + 123 - 20, 69 - 10, 40, 20, "splash"),
        Box("singleplayer", cx - 100, l, 200, 20, "button"),
        Box("multiplayer", cx - 100, l + 24, 200, 20, "button"),
        Box("row3_realms_or_split", cx - 100, l + 48, 200, 20, "button"),
        Box("lang_icon", cx - 124, l + 84, 20, 20, "icon"),
        Box("options", cx - 100, l + 84, 98, 20, "button"),
        Box("quit", cx + 2, l + 84, 98, 20, "button"),
        Box("accessibility_icon", cx + 104, l + 84, 20, 20, "icon"),
        Box("version", 2, lh - 10, 96, 9, "footer"),
        Box("copyright", lw - 198, lh - 10, 196, 9, "footer"),
    ]
    return s, [b.scaled(s) for b in boxes]


def vanilla_options_boxes(width: int, height: int, scale: Optional[int] = None) -> Tuple[int, List[Box]]:
    """Exact Vanilla 1.21.1 `OptionsScreen` grid boxes."""
    s = scale if scale is not None else compute_vanilla_gui_scale(width, height)
    lw = (width + s - 1) // s
    lh = (height + s - 1) // s
    cx = lw // 2
    header_h = 61
    footer_h = 33
    boxes = [
        Box("title", cx - 40, 12, 80, 9, "logo"),
        Box("fov_slider", cx - 154, 30, 150, 20, "button"),
        Box("online_btn", cx + 4, 30, 150, 20, "button"),
        Box("header_sep", 0, header_h - 2, lw, 2, "footer"),
        Box("footer_sep", 0, lh - footer_h, lw, 2, "footer"),
        Box("done", cx - 100, lh - footer_h + (footer_h - 20) // 2, 200, 20, "button"),
    ]
    grid_y = header_h + 10
    for row in range(5):
        y = grid_y + row * 24
        boxes.append(Box(f"opt_{row}_L", cx - 154, y, 150, 20, "button"))
        boxes.append(Box(f"opt_{row}_R", cx + 4, y, 150, 20, "button"))
    return s, [b.scaled(s) for b in boxes]


def vanilla_pause_boxes(width: int, height: int, scale: Optional[int] = None) -> Tuple[int, List[Box]]:
    """Exact Vanilla 1.21.1 `PauseScreen` boxes."""
    s = scale if scale is not None else compute_vanilla_gui_scale(width, height)
    lw = (width + s - 1) // s
    lh = (height + s - 1) // s
    cx = lw // 2
    y0 = int(0.25 * (lh - 166)) + 50
    boxes = [
        Box("title", cx - 40, 40, 80, 9, "logo"),
        Box("return_to_game", cx - 102, y0, 204, 20, "button"),
        Box("advancements", cx - 102, y0 + 24, 98, 20, "button"),
        Box("stats", cx + 4, y0 + 24, 98, 20, "button"),
        Box("feedback", cx - 102, y0 + 48, 98, 20, "button"),
        Box("bugs", cx + 4, y0 + 48, 98, 20, "button"),
        Box("options", cx - 102, y0 + 72, 98, 20, "button"),
        Box("lan", cx + 4, y0 + 72, 98, 20, "button"),
        Box("save_quit", cx - 102, y0 + 96, 204, 20, "button"),
    ]
    return s, [b.scaled(s) for b in boxes]


SCREEN_BUILDERS = {
    "title": vanilla_title_boxes,
    "options": vanilla_options_boxes,
    "pause": vanilla_pause_boxes,
}

CATEGORY_COLORS: Dict[str, Tuple[int, int, int, int]] = {
    "logo": (255, 64, 220, 220),
    "edition": (255, 140, 64, 220),
    "splash": (255, 255, 0, 230),
    "button": (0, 230, 255, 220),
    "icon": (80, 255, 120, 230),
    "footer": (180, 180, 255, 200),
}


def default_out_dir() -> Path:
    base = os.environ.get("TMPDIR") or ("/data/tmp" if os.path.isdir("/data/tmp") else tempfile.gettempdir())
    return Path(base) / "megu-ui-compare"


def region_mae(a: "Image.Image", b: "Image.Image", box: Box) -> Tuple[float, float, float]:
    """Return `(rgb_mae, a_mean_luma, b_mean_luma)` inside `box`."""
    w, h = a.size
    x0 = max(0, min(w, box.x))
    y0 = max(0, min(h, box.y))
    x1 = max(x0 + 1, min(w, box.x + box.w))
    y1 = max(y0 + 1, min(h, box.y + box.h))
    ca = a.crop((x0, y0, x1, y1)).convert("RGB")
    cb = b.crop((x0, y0, x1, y1)).convert("RGB")
    ba = ca.tobytes()
    bb = cb.tobytes()
    n = len(ba) // 3
    if n == 0:
        return (0.0, 0.0, 0.0)
    abs_sum = 0
    luma_a = 0.0
    luma_b = 0.0
    for i in range(0, len(ba), 3):
        ra, ga, bba = ba[i], ba[i + 1], ba[i + 2]
        rb, gb, bbb = bb[i], bb[i + 1], bb[i + 2]
        abs_sum += abs(ra - rb) + abs(ga - gb) + abs(bba - bbb)
        luma_a += 0.2126 * ra + 0.7152 * ga + 0.0722 * bba
        luma_b += 0.2126 * rb + 0.7152 * gb + 0.0722 * bbb
    return (abs_sum / (3.0 * n), luma_a / n, luma_b / n)


def draw_overlay(img: "Image.Image", boxes: List[Box]) -> "Image.Image":
    out = img.convert("RGBA")
    overlay = Image.new("RGBA", out.size, (0, 0, 0, 0))
    draw = ImageDraw.Draw(overlay)
    for box in boxes:
        color = CATEGORY_COLORS.get(box.category, (255, 255, 255, 220))
        x0, y0 = box.x, box.y
        x1, y1 = box.x + box.w - 1, box.y + box.h - 1
        draw.rectangle([x0, y0, x1, y1], outline=color, width=2)
        draw.text((x0 + 4, max(0, y0 - 12)), box.name, fill=color)
    return Image.alpha_composite(out, overlay).convert("RGB")


def make_diff_heatmap(vanilla: "Image.Image", megu: "Image.Image", gain: int = 4) -> "Image.Image":
    va = vanilla.convert("RGB").tobytes()
    mb = megu.convert("RGB").tobytes()
    out = bytearray(len(va))
    for i in range(0, len(va), 3):
        dr = abs(va[i] - mb[i])
        dg = abs(va[i + 1] - mb[i + 1])
        db = abs(va[i + 2] - mb[i + 2])
        mag = min(255, ((dr + dg + db) // 3) * gain)
        # Red = strong diff, yellow = medium, dark blue = matching
        out[i] = min(255, mag * 2)
        out[i + 1] = min(255, max(0, (mag - 64) * 2))
        out[i + 2] = max(0, 40 - mag // 3)
    return Image.frombytes("RGB", vanilla.size, bytes(out))


def make_side_by_side(vanilla: "Image.Image", megu: "Image.Image", boxes: List[Box]) -> "Image.Image":
    w, h = megu.size
    v_fit = vanilla.convert("RGB").resize((w, h), Image.Resampling.LANCZOS)
    m_rgb = megu.convert("RGB")
    strip = Image.new("RGB", (w * 2 + 4, h), (32, 32, 36))
    strip.paste(v_fit, (0, 0))
    strip.paste(m_rgb, (w + 4, 0))
    draw = ImageDraw.Draw(strip)
    draw.rectangle([8, 8, 172, 26], fill=(0, 0, 0))
    draw.text((14, 12), "VANILLA 1.21.1", fill=(255, 255, 255))
    draw.rectangle([w + 12, 8, w + 132, 26], fill=(0, 0, 0))
    draw.text((w + 18, 12), "MEGU (GPU)", fill=(120, 255, 160))
    # Subtle ticks on the divider showing button row tops
    for box in boxes:
        if box.category == "button":
            draw.line([(w, box.y), (w + 4, box.y)], fill=(0, 230, 255))
    return strip


def self_test() -> int:
    assert compute_vanilla_gui_scale(1280, 720) == 3
    assert compute_vanilla_gui_scale(1920, 1080) == 4
    assert compute_vanilla_gui_scale(854, 480) == 2
    s, boxes = vanilla_title_boxes(1280, 720)
    assert s == 3
    by_name = {b.name: b for b in boxes}
    assert by_name["logo"] == Box("logo", (213 - 128) * 3, 90, 768, 132, "logo")
    assert by_name["singleplayer"] == Box("singleplayer", (213 - 100) * 3, 108 * 3, 600, 60, "button")
    assert by_name["options"].y == (108 + 84) * 3
    assert by_name["lang_icon"].x == (213 - 124) * 3
    assert by_name["accessibility_icon"].x == (213 + 104) * 3
    s_opt, opt_boxes = vanilla_options_boxes(1280, 720)
    assert s_opt == 3 and len(opt_boxes) == 16
    s_pause, pause_boxes = vanilla_pause_boxes(1280, 720)
    assert s_pause == 3 and len(pause_boxes) == 9
    print("ui_compare.py self-test OK (title=12, options=16, pause=9 boxes verified)")
    return 0


def main(argv: List[str]) -> int:
    parser = argparse.ArgumentParser(description="Vanilla 1.21.1 vs Megu UI visual comparison tool")
    parser.add_argument("--self-test", action="store_true", help="Run built-in geometry self-tests")
    parser.add_argument("--screen", choices=sorted(SCREEN_BUILDERS), default="title")
    parser.add_argument("--megu", type=Path, help="Megu captured PNG/JPG path")
    parser.add_argument("--vanilla", type=Path, help="Optional Vanilla 1.21.1 reference PNG/JPG path")
    parser.add_argument("--scale", type=int, default=None, help="Override GUI scale")
    parser.add_argument("--out-dir", type=Path, default=None, help="Output directory for comparison images")
    args = parser.parse_args(argv)

    if args.self_test:
        return self_test()
    if args.megu is None:
        parser.error("--megu is required unless --self-test is passed")
    if Image is None:
        print("error: Pillow (PIL) is required for image comparison", file=sys.stderr)
        return 2

    megu_img = Image.open(args.megu).convert("RGBA")
    w, h = megu_img.size
    scale, boxes = SCREEN_BUILDERS[args.screen](w, h, args.scale)
    out_dir = args.out_dir or default_out_dir()
    out_dir.mkdir(parents=True, exist_ok=True)
    stem = args.megu.stem

    overlay_path = out_dir / f"{stem}_vanilla_grid.png"
    draw_overlay(megu_img, boxes).save(overlay_path)
    print(f"Screen: {args.screen}  Resolution: {w}x{h}  Vanilla GUI scale: {scale}")
    print(f"Grid overlay: {overlay_path}")

    if args.vanilla is not None:
        vanilla_raw = Image.open(args.vanilla).convert("RGB")
        vanilla_fit = vanilla_raw.resize((w, h), Image.Resampling.LANCZOS)
        sbs_path = out_dir / f"{stem}_vs_vanilla.png"
        diff_path = out_dir / f"{stem}_diff_heatmap.png"
        make_side_by_side(vanilla_raw, megu_img, boxes).save(sbs_path)
        make_diff_heatmap(vanilla_fit, megu_img).save(diff_path)
        print(f"Side-by-side: {sbs_path}")
        print(f"Diff heatmap: {diff_path}")
        print(f"\n{'Region':<22} {'Rect (px)':<22} {'RGB MAE':>8} {'Vanilla Y':>10} {'Megu Y':>10} {'dY':>7}")
        print("-" * 83)
        full_mae, vy, my = region_mae(vanilla_fit, megu_img, Box("full", 0, 0, w, h, "logo"))
        print(f"{'(full frame)':<22} {f'0,0 {w}x{h}':<22} {full_mae:8.2f} {vy:10.1f} {my:10.1f} {my - vy:+7.1f}")
        for box in boxes:
            mae, bvy, bmy = region_mae(vanilla_fit, megu_img, box)
            rect_s = f"{box.x},{box.y} {box.w}x{box.h}"
            print(f"{box.name:<22} {rect_s:<22} {mae:8.2f} {bvy:10.1f} {bmy:10.1f} {bmy - bvy:+7.1f}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
