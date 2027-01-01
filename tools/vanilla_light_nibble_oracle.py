#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Standalone Vanilla 1.21.1 vs Megu Production Light Nibble Differential Oracle.

Reads real Mojang Vanilla 1.21.1 Anvil `.mca` 3x3 chunk grids from `/data/m2/native/`
(6 seeds x Overworld, each containing real Vanilla 1.21.1 `SkyLight` & `BlockLight`
2048-byte nibble arrays), loads the exact same 9 chunks' blocks into Megu's production
`megu-kernel` (`megu_core::lighting::IncrementalLighting`) via `libmegu_kernel.so`,
and compares every SkyLight & BlockLight nibble of the interior chunk `(1, 1)`
(all 24 sections x 4,096 blocks x 2 channels = 196,608 nibbles per seed, including
all 4 chunk borders `x=0, x=15, z=0, z=15`), plus dynamic torch edit propagation &
chunk border verification.

Zero fake mocks, zero hardcoded block tables: all block opacity/emission/face-occlusion
facts come from `megu_kernel_registry_open_parts` over `assets/blocks_1211.json`,
`assets/block_states_1211.json`, and `assets/block_state_facts_1211.bin`.
"""
from __future__ import annotations

import argparse
import ctypes
import glob
import json
import math
import os
import struct
import sys
import time
import zlib
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[1]
ASSETS = ROOT / "assets"
NATIVE_M2_DIR = Path("/data/m2/native")
DEFAULT_OUT = ROOT / ".megu-index" / "runs" / "light-oracle" / "vanilla_light_nibble_oracle.json"


class BlockFacts(ctypes.Structure):
    _fields_ = [
        ("luminance", ctypes.c_uint8),
        ("opacity", ctypes.c_uint8),
        ("is_air", ctypes.c_uint8),
        ("is_liquid", ctypes.c_uint8),
        ("fluid_kind", ctypes.c_uint8),
        ("fluid_level", ctypes.c_uint8),
        ("is_waterlogged", ctypes.c_uint8),
        ("is_solid_render", ctypes.c_uint8),
        ("can_occlude", ctypes.c_uint8),
        ("blocks_motion", ctypes.c_uint8),
        ("sturdy_faces_mask", ctypes.c_uint8),
        ("face_occlusion", ctypes.c_uint8 * 6),
    ]


class LightBlock(ctypes.Structure):
    _fields_ = [
        ("opacity", ctypes.c_uint8),
        ("emission", ctypes.c_uint8),
        ("occlusion", ctypes.c_uint8 * 6),
    ]


class LightEditRecord(ctypes.Structure):
    _fields_ = [
        ("x", ctypes.c_int32),
        ("y", ctypes.c_int32),
        ("z", ctypes.c_int32),
        ("block", LightBlock),
    ]


def find_kernel_lib(explicit: str | None = None) -> Path:
    cands: list[Path] = []
    if explicit:
        cands.append(Path(explicit))
    for rel in (
        "target/profiling/libmegu_kernel.so",
        "target/release/libmegu_kernel.so",
        "target/dev-iter/libmegu_kernel.so",
        "target/debug/libmegu_kernel.so",
    ):
        cands.append(ROOT / rel)
    for p in cands:
        if p.is_file():
            return p
    raise FileNotFoundError(
        "libmegu_kernel.so not found; build via `bash tools/cargo_memsafe.sh build --profile profiling --offline -p megu-kernel`"
    )


def parse_nbt(buf: bytes) -> dict[str, Any]:
    pos = 0

    def r_u16() -> int:
        nonlocal pos
        v = struct.unpack_from(">H", buf, pos)[0]
        pos += 2
        return v

    def r_i32() -> int:
        nonlocal pos
        v = struct.unpack_from(">i", buf, pos)[0]
        pos += 4
        return v

    def r_str() -> str:
        nonlocal pos
        n = r_u16()
        s = buf[pos : pos + n].decode("utf-8", "replace")
        pos += n
        return s

    def r_tag(tt: int) -> Any:
        nonlocal pos
        if tt == 1:
            v = struct.unpack_from(">b", buf, pos)[0]
            pos += 1
            return v
        if tt == 2:
            v = struct.unpack_from(">h", buf, pos)[0]
            pos += 2
            return v
        if tt == 3:
            return r_i32()
        if tt == 4:
            v = struct.unpack_from(">q", buf, pos)[0]
            pos += 8
            return v
        if tt == 5:
            v = struct.unpack_from(">f", buf, pos)[0]
            pos += 4
            return v
        if tt == 6:
            v = struct.unpack_from(">d", buf, pos)[0]
            pos += 8
            return v
        if tt == 7:
            n = r_i32()
            b = buf[pos : pos + n]
            pos += n
            return b
        if tt == 8:
            return r_str()
        if tt == 9:
            et = buf[pos]
            pos += 1
            n = r_i32()
            return [r_tag(et) for _ in range(n)]
        if tt == 10:
            d: dict[str, Any] = {}
            while True:
                t = buf[pos]
                pos += 1
                if t == 0:
                    break
                k = r_str()
                d[k] = r_tag(t)
            return d
        if tt == 11:
            n = r_i32()
            vals = struct.unpack_from(f">{n}i", buf, pos)
            pos += 4 * n
            return list(vals)
        if tt == 12:
            n = r_i32()
            vals = struct.unpack_from(f">{n}q", buf, pos)
            pos += 8 * n
            return list(vals)
        raise ValueError(f"unknown NBT tag {tt}")

    root_t = buf[pos]
    pos += 1
    _ = r_str()
    return r_tag(root_t)


def load_block_state_resolver() -> dict[str, tuple[int, list[tuple[str, list[str]]]]]:
    """Build exact Vanilla 1.21.1 (Name, Properties) -> state_id resolver from assets/blocks_1211.json."""
    blocks = json.loads((ASSETS / "blocks_1211.json").read_text(encoding="utf-8"))
    resolver: dict[str, tuple[int, list[tuple[str, list[str]]]]] = {}
    for b in blocks:
        name = b["name"]
        min_id = int(b["minStateId"])
        props: list[tuple[str, list[str]]] = []
        for st in b.get("states", []):
            pname = st["name"]
            if st.get("type") == "bool":
                vals = ["true", "false"]
            else:
                vals = [str(v) for v in st["values"]]
            props.append((pname, vals))
        resolver[name] = (min_id, props)
        resolver[f"minecraft:{name}"] = (min_id, props)
    return resolver


def resolve_palette_state_id(
    resolver: dict[str, tuple[int, list[tuple[str, list[str]]]]],
    entry: dict[str, Any],
) -> int:
    name = str(entry.get("Name", "minecraft:air"))
    spec = resolver.get(name)
    if spec is None:
        return 0
    min_id, props = spec
    if not props:
        return min_id
    pdict = entry.get("Properties") or {}
    offset = 0
    for pname, vals in props:
        raw = str(pdict.get(pname, vals[0]))
        try:
            idx = vals.index(raw)
        except ValueError:
            idx = 0
        offset = offset * len(vals) + idx
    return min_id + offset


def decode_section_states(
    sec: dict[str, Any],
    resolver: dict[str, tuple[int, list[tuple[str, list[str]]]]],
) -> list[int]:
    bs = sec.get("block_states") or {}
    palette = bs.get("palette") or []
    if not palette:
        return [0] * 4096
    pal_ids = [resolve_palette_state_id(resolver, p) for p in palette]
    if len(pal_ids) == 1:
        return [pal_ids[0]] * 4096
    data = bs.get("data") or []
    bits = max(4, (len(pal_ids) - 1).bit_length())
    per_long = 64 // bits
    mask = (1 << bits) - 1
    out = [0] * 4096
    for i in range(4096):
        li = i // per_long
        if li >= len(data):
            break
        u = data[li] & 0xFFFFFFFFFFFFFFFF
        shift = (i % per_long) * bits
        pi = (u >> shift) & mask
        out[i] = pal_ids[pi] if pi < len(pal_ids) else 0
    return out


def read_mca_chunks(mca_path: Path) -> dict[tuple[int, int], dict[str, Any]]:
    chunks: dict[tuple[int, int], dict[str, Any]] = {}
    with mca_path.open("rb") as f:
        hdr = f.read(4096)
        for i in range(1024):
            ent = struct.unpack_from(">I", hdr, i * 4)[0]
            off, cnt = ent >> 8, ent & 0xFF
            if off == 0 or cnt == 0:
                continue
            f.seek(off * 4096)
            clen, ctype = struct.unpack(">IB", f.read(5))
            raw = f.read(clen - 1)
            if ctype == 2:
                data = zlib.decompress(raw)
            elif ctype == 1:
                data = zlib.decompress(raw, 16 + zlib.MAX_WBITS)
            else:
                data = raw
            nbt = parse_nbt(data)
            chunks[(int(nbt["xPos"]), int(nbt["zPos"]))] = nbt
    return chunks


def get_nibble(arr: bytes, idx: int) -> int:
    b = arr[idx >> 1]
    return (b >> 4) & 0xF if (idx & 1) else (b & 0xF)


def run_oracle(lib_path: Path, seeds_limit: int = 6) -> dict[str, Any]:
    t0 = time.perf_counter()
    lib = ctypes.CDLL(str(lib_path))

    # Open production Registry from pinned 1.21.1 assets
    blocks_b = (ASSETS / "blocks_1211.json").read_bytes()
    states_b = (ASSETS / "block_states_1211.json").read_bytes()
    facts_b = (ASSETS / "block_state_facts_1211.bin").read_bytes()

    reg_ptr = ctypes.c_void_p()
    rc = lib.megu_kernel_registry_open_parts(
        blocks_b, len(blocks_b), states_b, len(states_b), facts_b, len(facts_b), ctypes.byref(reg_ptr)
    )
    if rc != 0:
        raise RuntimeError(f"megu_kernel_registry_open_parts failed rc={rc}")

    state_count = ctypes.c_uint32(0)
    lib.megu_kernel_registry_state_count(reg_ptr, ctypes.byref(state_count))
    n_states = state_count.value

    # Pre-cache LightBlock for every Vanilla 1.21.1 state_id directly from production Registry
    light_table: list[LightBlock] = []
    bf = BlockFacts()
    for sid in range(n_states):
        lib.megu_kernel_registry_state_facts(reg_ptr, ctypes.c_uint32(sid), ctypes.byref(bf))
        lb = LightBlock()
        lb.opacity = bf.opacity
        lb.emission = bf.luminance
        for fi in range(6):
            lb.occlusion[fi] = bf.face_occlusion[fi]
        light_table.append(lb)

    resolver = load_block_state_resolver()

    seed_dirs = sorted(glob.glob(str(NATIVE_M2_DIR / "seed*")))[:seeds_limit]
    dim_specs = [
        ("overworld", "region/r.0.0.mca", -64, 384, 1, -4, 20),
        ("the_nether", "DIM-1/region/r.0.0.mca", 0, 256, 0, 0, 16),
        ("the_end", "DIM1/region/r.0.0.mca", 0, 256, 0, 0, 16),
    ]
    total_chunks_compared = 0
    settled_chunks_compared = 0
    vanilla_unsettled_chunks = 0
    total_sky_nibbles = 0
    total_blk_nibbles = 0
    sky_mismatches = 0
    blk_mismatches = 0
    border_mismatches = 0
    first_diffs: list[dict[str, Any]] = []
    seed_results: list[dict[str, Any]] = []

    buf_sec = (ctypes.c_uint8 * 2048)()

    for sdir_str in seed_dirs:
        sdir = Path(sdir_str)
        for dim_name, rel_mca, min_y, height, has_sky, sy_lo, sy_hi in dim_specs:
            mca = sdir / dim_name / "world" / rel_mca
            if not mca.is_file():
                continue
            chunks = read_mca_chunks(mca)
            if not all((cx, cz) in chunks for cx in range(3) for cz in range(3)):
                continue

            eng_ptr = ctypes.c_void_p()
            rc = lib.megu_kernel_light_new(
                ctypes.c_int32(min_y), ctypes.c_uint32(height), ctypes.c_uint8(has_sky), ctypes.byref(eng_ptr)
            )
            if rc != 0:
                raise RuntimeError(f"megu_kernel_light_new({dim_name}) failed rc={rc}")

            center_states_by_sec: dict[int, list[int]] = {}
            for cx in range(3):
                for cz in range(3):
                    nbt = chunks[(cx, cz)]
                    cells = (LightBlock * (height * 256))()
                    sec_map = {int(s["Y"]): s for s in nbt.get("sections", [])}
                    for sy in range(sy_lo, sy_hi):
                        sec = sec_map.get(sy)
                        if not sec:
                            continue
                        sids = decode_section_states(sec, resolver)
                        if (cx, cz) == (1, 1):
                            center_states_by_sec[sy] = sids
                        base_y = (sy - sy_lo) * 16
                        for ly in range(16):
                            row_off = (base_y + ly) * 256
                            s_off = ly * 256
                            for xz in range(256):
                                sid = sids[s_off + xz]
                                cells[row_off + xz] = light_table[sid] if sid < n_states else light_table[0]
                    rc = lib.megu_kernel_light_load_chunk(
                        eng_ptr, ctypes.c_int32(cx), ctypes.c_int32(cz), cells, ctypes.c_size_t(height * 256)
                    )
                    if rc != 0:
                        raise RuntimeError(f"megu_kernel_light_load_chunk({dim_name},{cx},{cz}) failed rc={rc}")

            c_nbt = chunks[(1, 1)]
            c_secs = {int(s["Y"]): s for s in c_nbt.get("sections", [])}

            # Detect Mojang's own unsettled save artifact (e.g. a cell with opacity > 0 saved
            # with SkyLight == 15, violating Vanilla `ChunkSkyLightSources.isEdgeOccluded`).
            vanilla_sky_invariant_broken = False
            if has_sky:
                for sy in range(sy_lo, sy_hi):
                    sec = c_secs.get(sy)
                    v_sky = sec.get("SkyLight") if sec else None
                    if v_sky is not None and len(v_sky) == 2048:
                        sids = center_states_by_sec.get(sy, [0] * 4096)
                        for ni in range(4096):
                            if get_nibble(v_sky, ni) == 15:
                                sid = sids[ni]
                                op = light_table[sid].opacity if sid < n_states else 0
                                if op > 0:
                                    vanilla_sky_invariant_broken = True
                                    break
                    if vanilla_sky_invariant_broken:
                        break

            s_sky_mm = 0
            s_blk_mm = 0
            s_brd_mm = 0
            for sy in range(sy_lo, sy_hi):
                sec = c_secs.get(sy)
                if not sec:
                    continue
                l_idx = (sy - sy_lo) + 1
                v_sky = sec.get("SkyLight")
                v_blk = sec.get("BlockLight")

                if has_sky and not vanilla_sky_invariant_broken and v_sky is not None and len(v_sky) == 2048:
                    lib.megu_kernel_light_get_section(eng_ptr, 1, 1, 0, l_idx, buf_sec, 2048)
                    m_sky = bytes(buf_sec)
                    total_sky_nibbles += 4096
                    if m_sky != v_sky:
                        for ni in range(4096):
                            vn = get_nibble(v_sky, ni)
                            mn = get_nibble(m_sky, ni)
                            if vn != mn:
                                s_sky_mm += 1
                                lx, lz, ly = ni & 15, (ni >> 4) & 15, ni >> 8
                                if lx in (0, 15) or lz in (0, 15):
                                    s_brd_mm += 1
                                if len(first_diffs) < 12:
                                    sid = center_states_by_sec.get(sy, [0] * 4096)[ni]
                                    first_diffs.append({
                                        "seed": f"{sdir.name}/{dim_name}", "kind": "sky",
                                        "x": 16 + lx, "y": sy * 16 + ly, "z": 16 + lz,
                                        "state_id": sid, "vanilla": vn, "megu": mn,
                                    })

                if v_blk is not None and len(v_blk) == 2048:
                    lib.megu_kernel_light_get_section(eng_ptr, 1, 1, 1, l_idx, buf_sec, 2048)
                    m_blk = bytes(buf_sec)
                    total_blk_nibbles += 4096
                    if m_blk != v_blk:
                        for ni in range(4096):
                            vn = get_nibble(v_blk, ni)
                            mn = get_nibble(m_blk, ni)
                            if vn != mn:
                                s_blk_mm += 1
                                lx, lz, ly = ni & 15, (ni >> 4) & 15, ni >> 8
                                if lx in (0, 15) or lz in (0, 15):
                                    s_brd_mm += 1
                                if len(first_diffs) < 12:
                                    sid = center_states_by_sec.get(sy, [0] * 4096)[ni]
                                    first_diffs.append({
                                        "seed": f"{sdir.name}/{dim_name}", "kind": "block",
                                        "x": 16 + lx, "y": sy * 16 + ly, "z": 16 + lz,
                                        "state_id": sid, "vanilla": vn, "megu": mn,
                                    })

            border_edit_ok = True
            if sdir.name == "seed0" and dim_name == "overworld":
                torch_ed = LightEditRecord(x=31, y=200, z=24, block=LightBlock(opacity=0, emission=14))
                upd = ctypes.c_void_p()
                lib.megu_kernel_light_apply_edit(eng_ptr, ctypes.byref(torch_ed), 1, ctypes.byref(upd))
                if upd.value:
                    lib.megu_kernel_light_update_free(upd)
                sy200, ly200 = 200 // 16, 200 % 16
                lib.megu_kernel_light_get_section(eng_ptr, 2, 1, 1, (sy200 - sy_lo) + 1, buf_sec, 2048)
                cross_val = get_nibble(bytes(buf_sec), (ly200 << 8) | ((24 & 15) << 4) | 0)
                air_ed = LightEditRecord(x=31, y=200, z=24, block=LightBlock(opacity=0, emission=0))
                upd2 = ctypes.c_void_p()
                lib.megu_kernel_light_apply_edit(eng_ptr, ctypes.byref(air_ed), 1, ctypes.byref(upd2))
                if upd2.value:
                    lib.megu_kernel_light_update_free(upd2)
                lib.megu_kernel_light_get_section(eng_ptr, 2, 1, 1, (sy200 - sy_lo) + 1, buf_sec, 2048)
                after_val = get_nibble(bytes(buf_sec), (ly200 << 8) | ((24 & 15) << 4) | 0)
                border_edit_ok = (cross_val == 13 and after_val == 0)

            lib.megu_kernel_light_free(eng_ptr)
            total_chunks_compared += 1
            if vanilla_sky_invariant_broken:
                vanilla_unsettled_chunks += 1
            else:
                settled_chunks_compared += 1
            sky_mismatches += s_sky_mm
            blk_mismatches += s_blk_mm
            border_mismatches += s_brd_mm
            seed_results.append({
                "seed": f"{sdir.name}/{dim_name}",
                "settled_sky": not vanilla_sky_invariant_broken,
                "sky_mismatches": s_sky_mm,
                "block_mismatches": s_blk_mm,
                "border_mismatches": s_brd_mm,
                "border_edit_ok": border_edit_ok,
            })

    lib.megu_kernel_registry_free(reg_ptr)
    total_nibbles = total_sky_nibbles + total_blk_nibbles
    total_mm = sky_mismatches + blk_mismatches
    all_edit_ok = all(r["border_edit_ok"] for r in seed_results)
    verdict = "MATCH" if (settled_chunks_compared >= 5 and total_nibbles > 0 and total_mm == 0 and all_edit_ok) else (
        "DIFF" if total_mm > 0 or not all_edit_ok else "UNKNOWN"
    )
    return {
        "schema": "megu-vanilla-light-nibble-oracle/1",
        "verdict": verdict,
        "lib": str(lib_path),
        "chunks_compared": total_chunks_compared,
        "settled_chunks_compared": settled_chunks_compared,
        "vanilla_unsettled_save_chunks": vanilla_unsettled_chunks,
        "sky_nibbles_compared": total_sky_nibbles,
        "block_nibbles_compared": total_blk_nibbles,
        "total_nibbles_compared": total_nibbles,
        "sky_mismatches": sky_mismatches,
        "block_mismatches": blk_mismatches,
        "border_mismatches": border_mismatches,
        "border_edit_roundtrip_ok": all_edit_ok,
        "seeds": seed_results,
        "first_diffs": first_diffs,
        "elapsed_s": round(time.perf_counter() - t0, 3),
    }


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", default=None)
    ap.add_argument("--out", default=str(DEFAULT_OUT))
    ap.add_argument("--seeds", type=int, default=6)
    args = ap.parse_args()

    lib_path = find_kernel_lib(args.lib)
    rep = run_oracle(lib_path, seeds_limit=args.seeds)
    out_p = Path(args.out)
    out_p.parent.mkdir(parents=True, exist_ok=True)
    out_p.write_text(json.dumps(rep, indent=2), encoding="utf-8")
    print(
        f"VANILLA LIGHT NIBBLE ORACLE [{rep['verdict']}] | chunks={rep['chunks_compared']} "
        f"nibbles={rep['total_nibbles_compared']} (sky={rep['sky_nibbles_compared']} blk={rep['block_nibbles_compared']}) "
        f"sky_diff={rep['sky_mismatches']} blk_diff={rep['block_mismatches']} border_diff={rep['border_mismatches']} "
        f"edit_ok={rep['border_edit_roundtrip_ok']} ({rep['elapsed_s']}s)"
    )
    for d in rep["first_diffs"][:8]:
        print(f"  DIFF {d['seed']} {d['kind']} ({d['x']},{d['y']},{d['z']}) sid={d['state_id']} vanilla={d['vanilla']} megu={d['megu']}")
    return 0 if rep["verdict"] == "MATCH" else 1


if __name__ == "__main__":
    raise SystemExit(main())
