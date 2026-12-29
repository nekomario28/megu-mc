#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Automated Offscreen GPU Visual QA & Golden-Comparison Runner.

Runs `client-gpu/tests/offscreen_visual_regression_tests.rs` on a real headless
`wgpu` device, validates every scene's fail-closed JSON receipt and captured
RGBA PNG, and optionally diffs every rendered PNG against a golden directory
(or compares any two capture directories) with quantitative metrics (RGB MAE,
PSNR, max channel diff, changed pixel %) plus side-by-side & 4x-amplified diff
heatmap PNGs on regression.

Zero Mojang assets are required or stored in the repository.

Usage:
    # Run offscreen GPU suite, capture PNGs + receipts, verify all invariants:
    python3 tools/offscreen_visual_qa.py --run --out-dir /tmp/megu-offscreen-qa

    # Run and compare against golden PNGs (fails if MAE or changed % exceeds limit):
    python3 tools/offscreen_visual_qa.py --run --out-dir /tmp/qa --golden-dir /path/to/golden

    # Run and refresh golden PNGs after verifying invariants pass:
    python3 tools/offscreen_visual_qa.py --run --out-dir /tmp/qa --golden-dir /path/to/golden --update-golden

    # Compare two existing capture directories (e.g. before vs after a PR):
    python3 tools/offscreen_visual_qa.py --compare /tmp/before /tmp/after --out-dir /tmp/diff

    # Pure-Python self-test (no Cargo, no GPU):
    python3 tools/offscreen_visual_qa.py --self-test
"""

from __future__ import annotations

import argparse
import json
import math
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib
from dataclasses import dataclass
from pathlib import Path
from typing import Dict, List, Optional, Tuple

try:
    from PIL import Image, ImageDraw
except ImportError:  # pragma: no cover
    Image = None  # type: ignore[assignment]
    ImageDraw = None  # type: ignore[assignment]

ROOT = Path(__file__).resolve().parents[1]
SCENE_SCHEMA = "megu-offscreen-visual-qa-scene/1"
REPORT_SCHEMA = "megu-offscreen-visual-qa/1"

# Fail-closed contract matching client-gpu/tests/offscreen_visual_regression_tests.rs.
SCENES: Dict[str, Dict[str, object]] = {
    "offscreen_terrain_no_xray": {
        "min": {"sections_resident": 9.0, "terrain_diff_px": 80000.0},
        "max": {"xray_sky_leak_px": 0.0},
    },
    "offscreen_stationary_camera_zero_jitter": {
        "min": {},
        "max": {
            "max_fov_delta_deg": 1e-5,
            "changed_px": 0.0,
            "max_channel_diff": 0.0,
        },
    },
    "offscreen_ui_inventory_recipe_book": {
        "min": {"icon_quads": 7.0},
        "max": {"duplicate_inv_label": 0.0, "bang_markers": 0.0},
    },
    "offscreen_ui_resource_packs_inworld_legibility": {
        "min": {"bright_text_px": 150.0, "contrast_gap": 80.0},
        "max": {"mean_luma": 140.0},
    },
    "offscreen_ui_gameplay_screens_polished": {
        "min": {"book_sprite_quads": 5.0, "screens_verified": 4.0},
        "max": {},
    },
    "offscreen_f3g_chunk_borders_crisp_hairlines": {
        "min": {"line_diff_px": 1200.0},
        "max": {"line_coverage_pct": 14.0},
    },
    "offscreen_lod_horizon_voxy_quality": {
        "min": {
            "water_px": 1500.0,
            "green_px": 8000.0,
            "earth_px": 800.0,
            "unique_luma": 45.0,
        },
        "max": {},
    },
    "offscreen_world_items_and_multiface_hand": {
        "min": {
            "green_px": 500.0,
            "gold_brown_px": 1500.0,
            "cyan_sword_px": 600.0,
        },
        "max": {},
    },
    "offscreen_ber_chests_and_sign_text": {
        "min": {
            "wood_px": 4000.0,
            "ender_teal_px": 600.0,
            "dark_glyph_px": 80.0,
        },
        "max": {},
    },
    "offscreen_first_person_multiface_hand_and_shield": {
        "min": {
            "top_green_px": 200.0,
            "side_px": 200.0,
            "shield_block_px": 100.0,
            "trident_throw_px": 100.0,
        },
        "max": {},
    },
    "offscreen_underwater_and_night_fog_atmosphere": {
        "min": {
            "blue_minus_red": 20.0,
            "noon_minus_night_luma": 25.0,
        },
        "max": {},
    },
    "offscreen_double_chest_bed_and_banner_bers": {
        "min": {
            "wood_px": 2000.0,
            "red_bed_px": 500.0,
            "blue_banner_px": 300.0,
        },
        "max": {},
    },
    "offscreen_entity_death_tilt_and_hurt_overlay": {
        "min": {
            "left_mob_px": 1000.0,
            "right_red_px": 1000.0,
        },
        "max": {},
    },
    "offscreen_nether_portal_overlay_idle_and_active": {
        "min": {
            "portal_diff_px": 50000.0,
            "portal_purple_px": 50000.0,
        },
        "max": {
            "idle_diff_px": 0.0,
        },
    },
}


@dataclass(frozen=True)
class DiffMetrics:
    width: int
    height: int
    rgb_mae: float
    psnr_db: float
    max_channel_diff: int
    changed_pixels: int
    changed_pct: float


def decode_png_rgba(path: Path) -> Tuple[int, int, bytes]:
    """Decode any 8-bit RGB/RGBA PNG into `(width, height, rgba_bytes)`."""
    if Image is not None:
        img = Image.open(path).convert("RGBA")
        return img.size[0], img.size[1], img.tobytes()
    data = path.read_bytes()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError(f"{path}: invalid PNG signature")
    pos = 8
    width = height = bit_depth = color_type = 0
    idat = bytearray()
    while pos + 8 <= len(data):
        length, kind = struct.unpack(">I4s", data[pos : pos + 8])
        chunk = data[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if kind == b"IHDR":
            width, height, bit_depth, color_type = struct.unpack(">IIBB", chunk[:10])
        elif kind == b"IDAT":
            idat.extend(chunk)
        elif kind == b"IEND":
            break
    if bit_depth != 8 or color_type not in (2, 6):
        raise ValueError(f"{path}: unsupported PNG bit_depth={bit_depth} color_type={color_type}")
    bpp = 4 if color_type == 6 else 3
    raw = zlib.decompress(bytes(idat))
    stride = width * bpp
    out = bytearray(width * height * 4)
    prev = bytearray(stride)
    src = 0
    for y in range(height):
        flt = raw[src]
        src += 1
        row = bytearray(raw[src : src + stride])
        src += stride
        if flt == 1:
            for i in range(bpp, stride):
                row[i] = (row[i] + row[i - bpp]) & 0xFF
        elif flt == 2:
            for i in range(stride):
                row[i] = (row[i] + prev[i]) & 0xFF
        elif flt == 3:
            for i in range(stride):
                left = row[i - bpp] if i >= bpp else 0
                row[i] = (row[i] + ((left + prev[i]) >> 1)) & 0xFF
        elif flt == 4:
            for i in range(stride):
                a = row[i - bpp] if i >= bpp else 0
                b = prev[i]
                c = prev[i - bpp] if i >= bpp else 0
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                pr = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
                row[i] = (row[i] + pr) & 0xFF
        elif flt != 0:
            raise ValueError(f"{path}: unsupported PNG filter {flt}")
        prev = row
        dst_row = y * width * 4
        if bpp == 4:
            out[dst_row : dst_row + width * 4] = row
        else:
            for x in range(width):
                out[dst_row + x * 4 : dst_row + x * 4 + 3] = row[x * 3 : x * 3 + 3]
                out[dst_row + x * 4 + 3] = 255
    return width, height, bytes(out)


def encode_png_rgba_stdlib(width: int, height: int, rgba: bytes) -> bytes:
    """Minimal pure-Python RGBA PNG encoder for self-tests and diff heatmaps."""
    if Image is not None:
        import io

        buf = io.BytesIO()
        Image.frombytes("RGBA", (width, height), rgba).save(buf, format="PNG")
        return buf.getvalue()

    def chunk(kind: bytes, payload: bytes) -> bytes:
        crc = zlib.crc32(kind + payload) & 0xFFFFFFFF
        return struct.pack(">I", len(payload)) + kind + payload + struct.pack(">I", crc)

    raw = bytearray()
    stride = width * 4
    for y in range(height):
        raw.append(0)
        raw.extend(rgba[y * stride : (y + 1) * stride])
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(bytes(raw), level=1))
        + chunk(b"IEND", b"")
    )


def compare_rgba(
    w_a: int,
    h_a: int,
    rgba_a: bytes,
    w_b: int,
    h_b: int,
    rgba_b: bytes,
    pixel_tol: int = 2,
) -> DiffMetrics:
    if (w_a, h_a) != (w_b, h_b):
        raise ValueError(f"dimension mismatch: {w_a}x{h_a} vs {w_b}x{h_b}")
    n_px = w_a * h_a
    if n_px == 0:
        return DiffMetrics(w_a, h_a, 0.0, float("inf"), 0, 0, 0.0)
    abs_sum = 0
    sq_sum = 0
    max_diff = 0
    changed = 0
    for i in range(0, n_px * 4, 4):
        dr = abs(rgba_a[i] - rgba_b[i])
        dg = abs(rgba_a[i + 1] - rgba_b[i + 1])
        db = abs(rgba_a[i + 2] - rgba_b[i + 2])
        abs_sum += dr + dg + db
        sq_sum += dr * dr + dg * dg + db * db
        m = dr if dr >= dg else dg
        if db > m:
            m = db
        if m > max_diff:
            max_diff = m
        if m > pixel_tol:
            changed += 1
    mae = abs_sum / (3.0 * n_px)
    mse = sq_sum / (3.0 * n_px)
    psnr = float("inf") if mse == 0.0 else 10.0 * math.log10((255.0 * 255.0) / mse)
    return DiffMetrics(
        width=w_a,
        height=h_a,
        rgb_mae=mae,
        psnr_db=psnr,
        max_channel_diff=max_diff,
        changed_pixels=changed,
        changed_pct=(100.0 * changed) / n_px,
    )


def write_diff_artifacts(
    w: int,
    h: int,
    rgba_a: bytes,
    rgba_b: bytes,
    diff_path: Path,
    compare_path: Path,
    gain: int = 4,
) -> None:
    """Write a 4x-amplified diff heatmap and a side-by-side comparison PNG."""
    n_px = w * h
    heat = bytearray(n_px * 4)
    for i in range(0, n_px * 4, 4):
        dr = abs(rgba_a[i] - rgba_b[i])
        dg = abs(rgba_a[i + 1] - rgba_b[i + 1])
        db = abs(rgba_a[i + 2] - rgba_b[i + 2])
        mag = min(255, ((dr + dg + db) // 3) * gain)
        heat[i] = min(255, mag * 2)
        heat[i + 1] = min(255, max(0, (mag - 64) * 2))
        heat[i + 2] = max(0, 40 - mag // 3)
        heat[i + 3] = 255
    diff_path.write_bytes(encode_png_rgba_stdlib(w, h, bytes(heat)))

    gap = 4
    sw = w * 2 + gap
    strip = bytearray(sw * h * 4)
    for y in range(h):
        dst_y = y * sw * 4
        src_y = y * w * 4
        strip[dst_y : dst_y + w * 4] = rgba_a[src_y : src_y + w * 4]
        for gx in range(gap):
            g_off = dst_y + (w + gx) * 4
            strip[g_off : g_off + 4] = b"\x20\x20\x26\xff"
        strip[dst_y + (w + gap) * 4 : dst_y + (w * 2 + gap) * 4] = rgba_b[
            src_y : src_y + w * 4
        ]
    compare_path.write_bytes(encode_png_rgba_stdlib(sw, h, bytes(strip)))


def validate_receipt_dir(report_dir: Path) -> Tuple[List[str], Dict[str, dict]]:
    findings: List[str] = []
    parsed: Dict[str, dict] = {}
    for scene, rules in SCENES.items():
        json_path = report_dir / f"{scene}.json"
        png_path = report_dir / f"{scene}.png"
        if not json_path.is_file():
            findings.append(f"{scene}: missing receipt {json_path.name}")
            continue
        if not png_path.is_file():
            findings.append(f"{scene}: missing capture {png_path.name}")
            continue
        try:
            doc = json.loads(json_path.read_text(encoding="utf-8"))
        except Exception as exc:
            findings.append(f"{scene}: malformed JSON: {exc}")
            continue
        if doc.get("schema") != SCENE_SCHEMA:
            findings.append(f"{scene}: wrong schema {doc.get('schema')!r}")
            continue
        if doc.get("status") != "pass":
            findings.append(f"{scene}: status is {doc.get('status')!r}")
            continue
        try:
            w, h, _ = decode_png_rgba(png_path)
            if w != doc.get("width") or h != doc.get("height"):
                findings.append(
                    f"{scene}: PNG size {w}x{h} != receipt {doc.get('width')}x{doc.get('height')}"
                )
        except Exception as exc:
            findings.append(f"{scene}: unreadable PNG: {exc}")
            continue
        metrics = doc.get("metrics") or {}
        for key, floor in rules["min"].items():  # type: ignore[union-attr]
            val = metrics.get(key)
            if not isinstance(val, (int, float)) or not math.isfinite(val):
                findings.append(f"{scene}: missing/non-finite metric {key}")
            elif val < floor:
                findings.append(f"{scene}: metric {key}={val} < floor {floor}")
        for key, ceil in rules["max"].items():  # type: ignore[union-attr]
            val = metrics.get(key)
            if not isinstance(val, (int, float)) or not math.isfinite(val):
                findings.append(f"{scene}: missing/non-finite metric {key}")
            elif val > ceil:
                findings.append(f"{scene}: metric {key}={val} > ceiling {ceil}")
        parsed[scene] = doc
    return findings, parsed


def compare_directories(
    dir_a: Path,
    dir_b: Path,
    diff_out_dir: Optional[Path],
    max_mae: float,
    max_changed_pct: float,
    pixel_tol: int = 2,
) -> Tuple[List[str], Dict[str, dict]]:
    findings: List[str] = []
    summary: Dict[str, dict] = {}
    pngs_a = {p.name: p for p in sorted(dir_a.glob("*.png")) if not p.stem.endswith(("_diff", "_compare"))}
    pngs_b = {p.name: p for p in sorted(dir_b.glob("*.png")) if not p.stem.endswith(("_diff", "_compare"))}
    if not pngs_a:
        findings.append(f"no PNG files found in {dir_a}")
        return findings, summary
    if diff_out_dir is not None:
        diff_out_dir.mkdir(parents=True, exist_ok=True)
    for name, path_a in pngs_a.items():
        path_b = pngs_b.get(name)
        if path_b is None:
            findings.append(f"{name}: missing from {dir_b}")
            continue
        wa, ha, ra = decode_png_rgba(path_a)
        wb, hb, rb = decode_png_rgba(path_b)
        m = compare_rgba(wa, ha, ra, wb, hb, rb, pixel_tol=pixel_tol)
        stem = Path(name).stem
        entry = {
            "width": m.width,
            "height": m.height,
            "rgb_mae": round(m.rgb_mae, 4),
            "psnr_db": None if math.isinf(m.psnr_db) else round(m.psnr_db, 2),
            "max_channel_diff": m.max_channel_diff,
            "changed_pixels": m.changed_pixels,
            "changed_pct": round(m.changed_pct, 4),
        }
        if m.changed_pixels > 0 and diff_out_dir is not None:
            diff_p = diff_out_dir / f"{stem}_diff.png"
            cmp_p = diff_out_dir / f"{stem}_compare.png"
            write_diff_artifacts(wa, ha, ra, rb, diff_p, cmp_p)
            entry["diff_png"] = str(diff_p)
            entry["compare_png"] = str(cmp_p)
        if m.rgb_mae > max_mae:
            findings.append(f"{name}: RGB MAE {m.rgb_mae:.3f} > max {max_mae:.3f}")
        if m.changed_pct > max_changed_pct:
            findings.append(
                f"{name}: changed pixels {m.changed_pct:.3f}% > max {max_changed_pct:.3f}%"
            )
        summary[name] = entry
    return findings, summary


def run_suite(args: argparse.Namespace) -> int:
    out_dir = Path(args.out_dir).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env["MEGU_OFFSCREEN_QA_DIR"] = str(out_dir)
    if args.require_gpu:
        env["MEGU_REQUIRE_GPU"] = "1"
    cmd = [
        "bash",
        str(ROOT / "tools/cargo_memsafe.sh"),
        "test",
        "-p",
        "megu-client-gpu",
        "--test",
        "offscreen_visual_regression_tests",
        "--",
        "--nocapture",
    ]
    if args.profile:
        cmd[3:3] = ["--profile", args.profile]
    proc = subprocess.run(cmd, cwd=ROOT, env=env)
    if proc.returncode != 0:
        print(f"FAIL: offscreen_visual_regression_tests exited {proc.returncode}", file=sys.stderr)
        return 1

    findings, scenes = validate_receipt_dir(out_dir)
    diff_summary: Dict[str, dict] = {}
    if args.golden_dir is not None:
        golden_dir = Path(args.golden_dir).resolve()
        if args.update_golden:
            if not findings:
                golden_dir.mkdir(parents=True, exist_ok=True)
                for scene in SCENES:
                    shutil.copy2(out_dir / f"{scene}.png", golden_dir / f"{scene}.png")
                print(f"Updated {len(SCENES)} golden PNGs in {golden_dir}")
        else:
            if not golden_dir.is_dir():
                findings.append(f"golden directory does not exist: {golden_dir}")
            else:
                df, diff_summary = compare_directories(
                    golden_dir,
                    out_dir,
                    out_dir / "diffs",
                    max_mae=args.max_mae,
                    max_changed_pct=args.max_changed_pct,
                )
                findings.extend(df)

    report = {
        "schema": REPORT_SCHEMA,
        "verdict": "PASS" if not findings else "FAIL",
        "out_dir": str(out_dir),
        "scenes": scenes,
        "golden_diff": diff_summary,
        "findings": findings,
    }
    (out_dir / "summary.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    if findings:
        for f in findings:
            print(f"FAIL: {f}", file=sys.stderr)
        return 1
    print(f"PASS: {len(scenes)}/{len(SCENES)} offscreen GPU visual regression scenes verified ({out_dir})")
    for name, doc in sorted(scenes.items()):
        print(f"  - {name}: adapter={doc.get('adapter')} metrics={doc.get('metrics')}")
    return 0


def self_test() -> int:
    with tempfile.TemporaryDirectory(prefix="megu-offscreen-qa-self-") as tmp:
        root = Path(tmp)
        dir_a = root / "a"
        dir_b = root / "b"
        diff_dir = root / "diff"
        dir_a.mkdir()
        dir_b.mkdir()
        w, h = 16, 16
        img_a = bytes([40, 80, 120, 255] * (w * h))
        img_b = bytearray(img_a)
        # Identical pass
        (dir_a / "scene.png").write_bytes(encode_png_rgba_stdlib(w, h, img_a))
        (dir_b / "scene.png").write_bytes(encode_png_rgba_stdlib(w, h, bytes(img_b)))
        findings, summary = compare_directories(dir_a, dir_b, diff_dir, max_mae=0.5, max_changed_pct=0.1)
        assert not findings, f"identical images should pass: {findings}"
        assert summary["scene.png"]["changed_pixels"] == 0
        # Mutate 25% of pixels -> must fail & emit diff + compare PNGs
        for px in range(0, w * h // 4):
            img_b[px * 4 : px * 4 + 3] = b"\xff\x00\x00"
        (dir_b / "scene.png").write_bytes(encode_png_rgba_stdlib(w, h, bytes(img_b)))
        findings, summary = compare_directories(dir_a, dir_b, diff_dir, max_mae=1.0, max_changed_pct=1.0)
        assert findings, "mutated image must trip MAE/changed_pct threshold"
        assert (diff_dir / "scene_diff.png").is_file()
        assert (diff_dir / "scene_compare.png").is_file()
        # Fail-closed receipt check on empty dir
        rf, _ = validate_receipt_dir(root / "missing")
        assert len(rf) == len(SCENES), f"expected {len(SCENES)} missing-scene findings, got {len(rf)}"
    print("offscreen_visual_qa.py self-test OK")
    return 0


def main(argv: List[str]) -> int:
    parser = argparse.ArgumentParser(description="Automated offscreen GPU visual QA & golden diff tool")
    parser.add_argument("--self-test", action="store_true", help="Run zero-GPU self-tests")
    parser.add_argument("--run", action="store_true", help="Run offscreen GPU test suite & validate receipts")
    parser.add_argument("--compare", nargs=2, metavar=("DIR_A", "DIR_B"), help="Compare two PNG capture directories")
    parser.add_argument("--out-dir", type=Path, default=Path("/data/tmp/megu-offscreen-qa"))
    parser.add_argument("--golden-dir", type=Path, default=None)
    parser.add_argument("--update-golden", action="store_true")
    parser.add_argument("--profile", type=str, default=None, help="Optional Cargo profile (e.g. fast)")
    parser.add_argument("--require-gpu", action="store_true", default=True)
    parser.add_argument("--max-mae", type=float, default=1.5)
    parser.add_argument("--max-changed-pct", type=float, default=0.5)
    args = parser.parse_args(argv)

    if args.self_test:
        return self_test()
    if args.run:
        return run_suite(args)
    if args.compare:
        dir_a, dir_b = Path(args.compare[0]), Path(args.compare[1])
        findings, summary = compare_directories(
            dir_a,
            dir_b,
            args.out_dir,
            max_mae=args.max_mae,
            max_changed_pct=args.max_changed_pct,
        )
        print(json.dumps({"findings": findings, "files": summary}, indent=2))
        return 0 if not findings else 1
    parser.print_help()
    return 2


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
