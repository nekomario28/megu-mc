#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Pixel-parity comparator for captured vanilla frames.

Compares two directories of frames produced by the production offscreen
capture path (``GpuRenderer::capture_frame_view``, which writes
``<stem>.png`` plus the ``<stem>.meta.json`` provenance sidecar). The pixels
are never trusted on their own: a comparison first proves both sides carry
complete, current metadata, and only then compares bytes.

Profiles:

  exact     Byte-for-byte equality of the tight RGBA8 payloads. This is the
            only sound comparison for same-machine repeat captures and for
            reference tiers derived from jar texels / pinned bytecode values.

  adapter   Same frame on a different adapter/driver. `shader_f16` must be
            disabled on both sides (the f32 WGSL variant is the parity
            target), and the drift must stay inside the documented tolerance
            below. Alpha must match exactly, because no post stage in the
            `Vanilla` preset touches coverage.

Both profiles additionally require: a non-blank frame (more than a single
flat colour), an opaque frame, no white-out, the same camera and the same
world clock on both sides. A frame that fails those is not a frame the
capture path should have written, so its pixels are never compared.

The UI is evidence of its own, because pixels can look like a vanilla screen
while every quad behind them was a flat fill. Each sidecar therefore carries
what the renderer actually bound and drew — `gui_sprite_atlas_bound`,
`item_icon_atlas_bound`, `ui_sprite_quads`, `ui_item_icon_quads`,
`ui_textured_quads`, `ui_solid_quads` — and this comparator fails:

* a sidecar whose textured count disagrees with its own sprite + icon census,
* a frame that drew sprite/icon quads without the matching atlas bound,
* a GUI/HUD frame (`*_gui.png` / `*_hud.png`, the corpus's declaration of what
  the probe proves) that reports no bound sprite atlas or drew no
  atlas-sampled quad at all.

Usage:
    python3 tools/pixel_parity.py --baseline DIR --current DIR \
        [--profile exact|adapter] [--strict]

Exit: 0 pass (warnings allowed unless --strict), 1 parity failure,
      2 unreadable input / bad usage.

Self-test: ``python3 tests/pixel_parity_gate.py --self-test``.
"""

import argparse
import hashlib
import json
from pathlib import Path
import struct
import sys
import zlib

# --- metadata contract -----------------------------------------------------
#
# Must match `PIXEL_PARITY_META_SCHEMA` and `CaptureFrameMeta::to_json` in
# client-gpu/src/renderer.rs. A sidecar from another schema is stale tooling,
# not evidence about these pixels.
SCHEMA = "megu-pixel-parity-frame/2"
META_SUFFIX = ".meta.json"
REQUIRED_META = (
    "schema",
    "frame",
    "width",
    "height",
    "preset",
    "adapter",
    "shader_f16",
    "subgroup_ops",
    "render_scale_percent",
    "rgba_sha256",
    "gui_sprite_atlas_bound",
    "item_icon_atlas_bound",
    "ui_sprite_quads",
    "ui_item_icon_quads",
    "ui_textured_quads",
    "ui_solid_quads",
)
UI_ATLAS_KEYS = ("gui_sprite_atlas_bound", "item_icon_atlas_bound")
UI_QUAD_KEYS = (
    "ui_sprite_quads",
    "ui_item_icon_quads",
    "ui_textured_quads",
    "ui_solid_quads",
)
# Frame stems that declare "this probe proves GUI/HUD pixels". Pixels cannot
# say what a frame was captured to prove, so the corpus says it in the name it
# gives the frame; the comparator then holds that frame to the texture
# evidence instead of accepting an untextured UI as GUI proof.
GUI_FRAME_SUFFIXES = ("_gui", "_hud")

# --- adapter-profile tolerance --------------------------------------------
#
# Cross-adapter drift comes from f16-vs-f32 accumulation, anisotropic/mip LOD
# selection and blend rounding — never MSAA (no target in the renderer uses
# it) and never post ordering (the `Vanilla` preset runs no post chain). One
# 8-bit LSB of rounding on most pixels, at most two on a few, no systematic
# bias. These are profile constants, not per-scene tolerances.
ADAPTER_MAX_CHANNEL_DELTA = 2
ADAPTER_P99_CHANNEL_DELTA = 1
ADAPTER_MEAN_CHANNEL_DELTA = 0.05

# --- frame health ----------------------------------------------------------
#
# A frame is only comparable if it is a real render: several distinct colours
# (not a clear), not dominated by one flat colour, and not blown out. All are
# scene-independent shape checks on the frame itself.
MIN_DISTINCT_RGB = 8
MAX_FLAT_FRACTION = 0.98
MAX_WHITEOUT_FRACTION = 0.98
WHITEOUT_LEVEL = 250

PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"


class FrameError(Exception):
    """A frame directory or one of its files cannot be trusted."""


def _chunks(data):
    at = 0
    while at + 8 <= len(data):
        length, kind = struct.unpack_from(">I4s", data, at)
        at += 8
        payload = data[at:at + length]
        if len(payload) != length:
            raise FrameError(f"truncated PNG chunk {kind!r}")
        at += length
        at += 4  # CRC
        yield kind, payload
        if kind == b"IEND":
            return


def _paeth(a, b, c):
    p = a + b - c
    pa = abs(p - a)
    pb = abs(p - b)
    pc = abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    if pb <= pc:
        return b
    return c


def _unfilter(raw, width, height, bpp):
    stride = width * bpp
    if len(raw) < (stride + 1) * height:
        raise FrameError("PNG image data is shorter than its dimensions")
    out = bytearray(stride * height)
    previous = bytearray(stride)
    at = 0
    for y in range(height):
        filter_type = raw[at]
        at += 1
        line = bytearray(raw[at:at + stride])
        at += stride
        if filter_type == 0:
            pass
        elif filter_type == 1:
            for i in range(bpp, stride):
                line[i] = (line[i] + line[i - bpp]) & 0xFF
        elif filter_type == 2:
            for i in range(stride):
                line[i] = (line[i] + previous[i]) & 0xFF
        elif filter_type == 3:
            for i in range(stride):
                left = line[i - bpp] if i >= bpp else 0
                line[i] = (line[i] + ((left + previous[i]) >> 1)) & 0xFF
        elif filter_type == 4:
            for i in range(stride):
                left = line[i - bpp] if i >= bpp else 0
                up_left = previous[i - bpp] if i >= bpp else 0
                line[i] = (line[i] + _paeth(left, previous[i], up_left)) & 0xFF
        else:
            raise FrameError(f"unsupported PNG filter type {filter_type}")
        out[y * stride:(y + 1) * stride] = line
        previous = line
    return bytes(out)


def decode_png_rgba(data):
    """Decode a non-interlaced 8-bit PNG into `(width, height, RGBA bytes)`.

    Pure stdlib: the comparator has to run in a clean-room checkout with no
    third-party packages, and the capture writer emits exactly this shape
    (`client-gpu/src/renderer.rs::write_rgba_png`: 8-bit RGBA, filter 0).
    Grayscale/RGB/palette inputs are expanded so a reference produced by any
    ordinary tool still compares.
    """
    if not data.startswith(PNG_SIGNATURE):
        raise FrameError("not a PNG file")
    header = None
    palette = b""
    transparency = b""
    idat = bytearray()
    for kind, payload in _chunks(data[len(PNG_SIGNATURE):]):
        if kind == b"IHDR":
            if len(payload) != 13:
                raise FrameError("malformed PNG IHDR")
            header = struct.unpack(">IIBBBBB", payload)
        elif kind == b"PLTE":
            palette = payload
        elif kind == b"tRNS":
            transparency = payload
        elif kind == b"IDAT":
            idat += payload
        elif kind == b"IEND":
            break
        elif kind in (b"gAMA", b"sRGB", b"pHYs", b"tEXt", b"iTXt", b"zTXt",
                      b"bKGD", b"cHRM", b"tIME", b"sBIT"):
            continue
        else:
            raise FrameError(f"unsupported PNG chunk {kind!r}")
    if header is None:
        raise FrameError("PNG has no IHDR")
    width, height, depth, color_type, compression, filter_method, interlace = header
    if width == 0 or height == 0:
        raise FrameError("PNG dimensions must be nonzero")
    if depth != 8:
        raise FrameError(f"unsupported PNG bit depth {depth}")
    if compression != 0 or filter_method != 0:
        raise FrameError("unsupported PNG compression/filter method")
    if interlace != 0:
        raise FrameError("interlaced PNG is not supported")
    channels = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}.get(color_type)
    if channels is None:
        raise FrameError(f"unsupported PNG colour type {color_type}")
    if color_type == 3 and not palette:
        raise FrameError("palette PNG has no PLTE chunk")
    try:
        raw = zlib.decompress(bytes(idat))
    except zlib.error as error:
        raise FrameError(f"PNG image data does not inflate: {error}") from error
    pixels = _unfilter(raw, width, height, channels)
    if color_type == 6:
        return width, height, pixels
    stride = width * channels
    out = bytearray(width * height * 4)
    for y in range(height):
        row = y * stride
        dst = y * width * 4
        for x in range(width):
            src = row + x * channels
            at = dst + x * 4
            if color_type == 0:
                gray = pixels[src]
                out[at:at + 4] = bytes((gray, gray, gray, 255))
            elif color_type == 4:
                gray = pixels[src]
                out[at:at + 4] = bytes((gray, gray, gray, pixels[src + 1]))
            elif color_type == 2:
                out[at:at + 4] = pixels[src:src + 3] + b"\xff"
            else:  # palette
                index = pixels[src]
                base = index * 3
                if base + 3 > len(palette):
                    raise FrameError("palette PNG indexes past PLTE")
                alpha = transparency[index] if index < len(transparency) else 255
                out[at:at + 4] = palette[base:base + 3] + bytes((alpha,))
    return width, height, bytes(out)


def encode_png_rgba(width, height, rgba):
    """Encode tight RGBA8 pixels the same way the Rust capture writer does."""
    if width <= 0 or height <= 0 or len(rgba) != width * height * 4:
        raise FrameError("RGBA byte length does not match nonzero dimensions")
    stride = width * 4
    raw = bytearray()
    for y in range(height):
        raw.append(0)
        raw += rgba[y * stride:(y + 1) * stride]
    header = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    png = bytearray(PNG_SIGNATURE)
    for kind, payload in ((b"IHDR", header), (b"IDAT", zlib.compress(bytes(raw), 9)),
                          (b"IEND", b"")):
        png += struct.pack(">I", len(payload))
        png += kind
        png += payload
        png += struct.pack(">I", zlib.crc32(kind + payload) & 0xFFFFFFFF)
    return bytes(png)


class Frame:
    """One decoded frame plus its validated provenance."""

    __slots__ = ("name", "width", "height", "rgba", "meta")

    def __init__(self, name, width, height, rgba, meta):
        self.name = name
        self.width = width
        self.height = height
        self.rgba = rgba
        self.meta = meta

    @property
    def pixels(self):
        return self.width * self.height


def _require(condition, message):
    if not condition:
        raise FrameError(message)


def load_frame(directory, name):
    """Load `name` from `directory`, refusing a missing or stale sidecar."""
    directory = Path(directory)
    png_path = directory / name
    meta_path = directory / (Path(name).stem + META_SUFFIX)
    if not png_path.is_file():
        raise FrameError(f"{png_path}: frame is missing")
    if not meta_path.is_file():
        raise FrameError(
            f"{png_path}: missing metadata sidecar {meta_path.name}; pixels "
            "without provenance are not evidence"
        )
    try:
        meta = json.loads(meta_path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise FrameError(f"{meta_path}: unreadable metadata: {error}") from error
    _require(isinstance(meta, dict), f"{meta_path}: metadata is not a JSON object")
    missing = [key for key in REQUIRED_META if key not in meta]
    _require(not missing, f"{meta_path}: metadata is missing {', '.join(missing)}")
    _require(
        meta["schema"] == SCHEMA,
        f"{meta_path}: stale metadata schema {meta['schema']!r} (want {SCHEMA!r})",
    )
    _require(
        isinstance(meta["frame"], str) and meta["frame"] == name,
        f"{meta_path}: metadata describes {meta['frame']!r}, not {name!r}",
    )
    for key in ("width", "height"):
        _require(
            isinstance(meta[key], int) and not isinstance(meta[key], bool),
            f"{meta_path}: {key} must be an integer",
        )
    _require(
        isinstance(meta["adapter"], str) and meta["adapter"],
        f"{meta_path}: adapter must be a non-empty string",
    )
    _require(
        isinstance(meta["preset"], str) and meta["preset"],
        f"{meta_path}: preset must be a non-empty string",
    )
    for key in ("shader_f16", "subgroup_ops"):
        _require(isinstance(meta[key], bool), f"{meta_path}: {key} must be a boolean")
    _require(
        isinstance(meta["render_scale_percent"], int)
        and not isinstance(meta["render_scale_percent"], bool),
        f"{meta_path}: render_scale_percent must be an integer",
    )
    for key in UI_ATLAS_KEYS:
        _require(
            isinstance(meta[key], bool),
            f"{meta_path}: {key} must be a boolean (a bound/unbound atlas, not a "
            "count or a string)",
        )
    for key in UI_QUAD_KEYS:
        _require(
            isinstance(meta[key], int)
            and not isinstance(meta[key], bool)
            and meta[key] >= 0,
            f"{meta_path}: {key} must be a non-negative integer quad count",
        )
    _require(
        isinstance(meta["rgba_sha256"], str) and len(meta["rgba_sha256"]) == 64,
        f"{meta_path}: rgba_sha256 must be a 64-character hex digest",
    )
    try:
        width, height, rgba = decode_png_rgba(png_path.read_bytes())
    except OSError as error:
        raise FrameError(f"{png_path}: unreadable frame: {error}") from error
    _require(
        (width, height) == (meta["width"], meta["height"]),
        f"{png_path}: {width}x{height} does not match its metadata "
        f"{meta['width']}x{meta['height']}",
    )
    digest = hashlib.sha256(rgba).hexdigest()
    _require(
        digest == meta["rgba_sha256"],
        f"{meta_path}: stale metadata; sidecar digest {meta['rgba_sha256'][:16]}... "
        f"does not describe these pixels ({digest[:16]}...)",
    )
    return Frame(name, width, height, rgba, meta)


def frame_names(directory):
    """PNG frame names in `directory`, refusing an empty corpus."""
    directory = Path(directory)
    if not directory.is_dir():
        raise FrameError(f"{directory}: not a frame directory")
    names = sorted(path.name for path in directory.glob("*.png") if path.is_file())
    if not names:
        raise FrameError(f"{directory}: contains no *.png frames")
    for meta_path in sorted(directory.glob("*" + META_SUFFIX)):
        png_name = meta_path.name[: -len(META_SUFFIX)] + ".png"
        if png_name not in names:
            raise FrameError(
                f"{meta_path}: stale metadata sidecar; its frame {png_name} is gone"
            )
    return names


def _health_failures(frame):
    """Scene-independent shape checks: a blank or blown-out frame is not a render."""
    failures = []
    non_opaque = sum(1 for i in range(3, len(frame.rgba), 4) if frame.rgba[i] != 255)
    if non_opaque:
        failures.append(
            f"{frame.name}: {non_opaque} non-opaque pixels (clear/readback broken)"
        )
    counts = {}
    whiteout = 0
    for i in range(0, len(frame.rgba), 4):
        rgb = frame.rgba[i:i + 3]
        counts[rgb] = counts.get(rgb, 0) + 1
        if (frame.rgba[i] >= WHITEOUT_LEVEL and frame.rgba[i + 1] >= WHITEOUT_LEVEL
                and frame.rgba[i + 2] >= WHITEOUT_LEVEL):
            whiteout += 1
    if len(counts) < MIN_DISTINCT_RGB:
        failures.append(
            f"{frame.name}: only {len(counts)} distinct colours "
            f"(< {MIN_DISTINCT_RGB}) — blank frame"
        )
    if counts:
        dominant = max(counts.values()) / frame.pixels
        if dominant > MAX_FLAT_FRACTION:
            failures.append(
                f"{frame.name}: {dominant:.3f} of pixels share one colour "
                f"(> {MAX_FLAT_FRACTION}) — flat frame"
            )
    if whiteout / frame.pixels > MAX_WHITEOUT_FRACTION:
        failures.append(f"{frame.name}: white-out ({whiteout} blown-out pixels)")
    return failures


def _is_gui_frame(name):
    """`true` when the corpus declares this frame as GUI/HUD evidence."""
    return Path(name).stem.endswith(GUI_FRAME_SUFFIXES)


def _ui_failures(frame):
    """Fail-closed checks on what the frame's UI actually sampled.

    The metadata is a claim; these rules make it answer to itself. A sidecar
    whose textured count is not its own sprite + icon census is refused, a
    frame that drew atlas quads without the atlas bound is refused, and a frame
    the corpus declares GUI/HUD evidence is refused unless it can show packed
    sprite texels behind the chrome it drew.
    """
    meta = frame.meta
    sprite = meta["ui_sprite_quads"]
    icons = meta["ui_item_icon_quads"]
    textured = meta["ui_textured_quads"]
    solid = meta["ui_solid_quads"]
    failures = []
    if textured != sprite + icons:
        failures.append(
            f"{frame.name}: ui_textured_quads is {textured} but the frame's own "
            f"census is {sprite} sprite + {icons} item-icon quads"
        )
    if sprite and not meta["gui_sprite_atlas_bound"]:
        failures.append(
            f"{frame.name}: drew {sprite} GUI-sprite quads with no bound sprite "
            "atlas — they sampled the transparent placeholder"
        )
    if icons and not meta["item_icon_atlas_bound"]:
        failures.append(
            f"{frame.name}: drew {icons} item-icon quads with no bound icon atlas "
            "— they sampled the transparent placeholder"
        )
    if _is_gui_frame(frame.name):
        if not meta["gui_sprite_atlas_bound"]:
            failures.append(
                f"{frame.name}: a GUI/HUD frame must report gui_sprite_atlas_bound; "
                "an unbound atlas is chrome that degraded to vector fallbacks"
            )
        if textured == 0:
            failures.append(
                f"{frame.name}: a GUI/HUD frame drew {solid} untextured quads and no "
                "atlas-sampled quad — flat rectangles are not GUI evidence"
            )
    return failures


def _alpha_and_deltas(base, current):
    """Return `(alpha_mismatch, delta_histogram, pixel_count)` over RGB."""
    histogram = [0] * 256
    alpha_mismatch = 0
    a = base.rgba
    b = current.rgba
    for i in range(0, len(a), 4):
        d0 = abs(a[i] - b[i])
        d1 = abs(a[i + 1] - b[i + 1])
        d2 = abs(a[i + 2] - b[i + 2])
        worst = d0 if d0 > d1 else d1
        if d2 > worst:
            worst = d2
        histogram[worst] += 1
        if a[i + 3] != b[i + 3]:
            alpha_mismatch += 1
    return alpha_mismatch, histogram, len(a) // 4


def _percentile(histogram, total, fraction):
    """Nearest-rank percentile of a per-pixel delta histogram."""
    if total == 0:
        return 0
    rank = max(1, int(round(fraction * total)))
    seen = 0
    for value, count in enumerate(histogram):
        seen += count
        if seen >= rank:
            return value
    return len(histogram) - 1


def compare_exact(base, current):
    if base.rgba == current.rgba:
        return []
    differing = 0
    first = None
    for i in range(0, len(base.rgba), 4):
        if base.rgba[i:i + 4] != current.rgba[i:i + 4]:
            differing += 1
            if first is None:
                first = i
    pixel = first // 4
    x = pixel % base.width
    y = pixel // base.width
    return [
        f"{base.name}: {differing} pixels differ under the exact profile; first at "
        f"({x},{y}) baseline={tuple(base.rgba[first:first + 4])} "
        f"current={tuple(current.rgba[first:first + 4])}"
    ]


def compare_adapter(base, current):
    failures = []
    for frame in (base, current):
        if frame.meta["preset"] != "Vanilla":
            failures.append(
                f"{frame.name}: preset {frame.meta['preset']!r} is not pixel-parity "
                "comparable; only 'Vanilla' frames share the production path"
            )
        if frame.meta["shader_f16"]:
            failures.append(
                f"{frame.name}: shader_f16 is enabled on {frame.meta['adapter']!r}; "
                "f16 WGSL variants are a different shader, not adapter drift"
            )
        if frame.meta["render_scale_percent"] != 100:
            failures.append(
                f"{frame.name}: render_scale_percent is "
                f"{frame.meta['render_scale_percent']} (want 100)"
            )
    if _sample_count(base) != _sample_count(current):
        failures.append(
            f"{base.name}: sample_count {_sample_count(base)} != {_sample_count(current)}"
        )
    for key in ("camera", "world_time_ticks", "width", "height"):
        left = base.meta.get(key)
        right = current.meta.get(key)
        if left != right:
            failures.append(f"{base.name}: frames do not share {key} ({left!r} != {right!r})")
    if failures:
        return failures
    alpha_mismatch, histogram, pixels = _alpha_and_deltas(base, current)
    if alpha_mismatch:
        failures.append(
            f"{base.name}: {alpha_mismatch} pixels changed alpha; coverage must be exact"
        )
    worst = next((value for value in range(255, -1, -1) if histogram[value]), 0)
    p99 = _percentile(histogram, pixels, 0.99)
    mean = sum(value * count for value, count in enumerate(histogram)) / max(pixels, 1)
    if worst > ADAPTER_MAX_CHANNEL_DELTA:
        failures.append(
            f"{base.name}: max channel delta {worst} exceeds "
            f"{ADAPTER_MAX_CHANNEL_DELTA}"
        )
    if p99 > ADAPTER_P99_CHANNEL_DELTA:
        failures.append(
            f"{base.name}: p99 channel delta {p99} exceeds {ADAPTER_P99_CHANNEL_DELTA}"
        )
    if mean > ADAPTER_MEAN_CHANNEL_DELTA:
        failures.append(
            f"{base.name}: mean |delta| {mean:.4f} exceeds {ADAPTER_MEAN_CHANNEL_DELTA}"
        )
    return failures


def _sample_count(frame):
    value = frame.meta.get("sample_count", 1)
    return value if isinstance(value, int) and not isinstance(value, bool) else 1


def compare(baseline_dir, current_dir, profile, strict=False):
    """Compare two frame directories; return `(ok, failures, warnings)`."""
    failures = []
    warnings = []
    try:
        base_names = frame_names(baseline_dir)
        current_names = frame_names(current_dir)
    except FrameError as error:
        return False, [str(error)], warnings
    only_base = [name for name in base_names if name not in set(current_names)]
    only_current = [name for name in current_names if name not in set(base_names)]
    if only_base:
        failures.append("baseline frames have no current counterpart: " + ", ".join(only_base))
    if only_current:
        failures.append("current frames have no baseline counterpart: " + ", ".join(only_current))
    available = set(current_names)
    pairs = [name for name in base_names if name in available]
    if not pairs:
        failures.append("comparison matched no frame pairs")
    for name in pairs:
        try:
            base = load_frame(baseline_dir, name)
            current = load_frame(current_dir, name)
        except FrameError as error:
            failures.append(str(error))
            continue
        if (base.width, base.height) != (current.width, current.height):
            failures.append(
                f"{name}: extent {base.width}x{base.height} != "
                f"{current.width}x{current.height}"
            )
            continue
        failures.extend(_health_failures(base))
        failures.extend(_health_failures(current))
        failures.extend(_ui_failures(base))
        failures.extend(_ui_failures(current))
        if base.meta["adapter"] != current.meta["adapter"]:
            warnings.append(
                f"{name}: cross-adapter comparison "
                f"{base.meta['adapter']!r} -> {current.meta['adapter']!r}"
            )
        if profile == "exact":
            failures.extend(compare_exact(base, current))
        else:
            before = len(failures)
            failures.extend(compare_adapter(base, current))
            if len(failures) == before:
                _, histogram, pixels = _alpha_and_deltas(base, current)
                worst = next((v for v in range(255, -1, -1) if histogram[v]), 0)
                if worst:
                    warnings.append(
                        f"{name}: adapter drift within tolerance (max channel delta {worst})"
                    )
    if strict:
        failures.extend(warnings)
        warnings = []
    return not failures, failures, warnings


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--baseline", required=True, help="reference frame directory")
    parser.add_argument("--current", required=True, help="frame directory to check")
    parser.add_argument("--profile", choices=("exact", "adapter"), default="exact",
                        help="comparison policy (default: exact)")
    parser.add_argument("--strict", action="store_true",
                        help="treat warnings (cross-adapter note, in-tolerance drift) as failures")
    args = parser.parse_args(argv)
    baseline = Path(args.baseline)
    current = Path(args.current)
    ok, failures, warnings = compare(baseline, current, args.profile, args.strict)
    for warning in warnings:
        print(f"pixel parity: WARN {warning}", file=sys.stderr)
    if not ok:
        for failure in failures:
            print(f"pixel parity: FAIL {failure}", file=sys.stderr)
        return 1
    print(f"pixel parity: PASS ({args.profile} profile, {len(warnings)} warnings)")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except FrameError as error:
        print(f"pixel parity: FAIL {error}", file=sys.stderr)
        sys.exit(2)
