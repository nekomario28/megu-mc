"""Megu Schema-Gen: Single-source deterministic Rust + WGSL GPU bit-layout & SSBO generator.

Unlocked by Gate P3 (8B/quad expressiveness prototype PASS).
Validates bitfield non-overlap, word bounds, and Rust #[repr(C)] <-> WGSL std430 layout parity,
then emits deterministic Rust and WGSL modules with zero runtime WGSL string patching.

Compact stdout strictly <= 25 lines, ANSI-free, with delta vs previous run and top causes + file:line.
"""
from __future__ import annotations

import hashlib
import json
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from .gate_p3_quad8b import GATE_P3_BASELINE_PATH, GATE_P3_LATEST_PATH
from .index import ROOT
from .ledger import BASELINES_DIR, RUNS_DIR

DEFAULT_SCHEMA_PATH = ROOT / "specs" / "gpu_wire_schema.json"
SCHEMAGEN_LATEST_PATH = BASELINES_DIR / "schema_gen_latest.json"

SCALAR_SIZES: dict[str, tuple[int, int, str, str]] = {
    # schema_type -> (size, align, rust_type, wgsl_type)
    "u32": (4, 4, "u32", "u32"),
    "i32": (4, 4, "i32", "i32"),
    "f32": (4, 4, "f32", "f32"),
}


def _sha256_str(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()[:16]


def validate_schema(doc: dict[str, Any], schema_rel: str = "specs/gpu_wire_schema.json") -> list[dict[str, str]]:
    """Fail-closed validation of bitfield packing, non-overlap, bounds, and std430 alignment."""
    errors: list[dict[str, str]] = []
    if doc.get("schema") != "megu-gpu-schema/1":
        errors.append({"file_line": f"{schema_rel}:2", "note": f"unsupported schema version: {doc.get('schema')}"})
        return errors

    for rec in doc.get("bit_records", []):
        name = str(rec.get("name", "<unnamed>"))
        words = int(rec.get("words", 0))
        size_b = int(rec.get("size_bytes", 0))
        align_b = int(rec.get("align_bytes", 0))
        if words <= 0 or size_b != words * 4 or align_b not in (4, 8, 16):
            errors.append({"file_line": f"{schema_rel}:1", "note": f"{name}: words={words} inconsistent with size={size_b} align={align_b}"})
            continue
        occupied = [0] * words
        seen_names: set[str] = set()
        for f in rec.get("fields", []):
            fname = str(f.get("name", ""))
            w = int(f.get("word", -1))
            sh = int(f.get("shift", -1))
            bits = int(f.get("bits", 0))
            if fname in seen_names:
                errors.append({"file_line": f"{schema_rel}:1", "note": f"{name}.{fname}: duplicate field name"})
            seen_names.add(fname)
            if not (0 <= w < words):
                errors.append({"file_line": f"{schema_rel}:1", "note": f"{name}.{fname}: word {w} out of 0..{words - 1}"})
                continue
            if not (1 <= bits <= 32) or not (0 <= sh <= 32 - bits):
                errors.append({"file_line": f"{schema_rel}:1", "note": f"{name}.{fname}: shift={sh} bits={bits} exceeds 32-bit word"})
                continue
            mask = ((1 << bits) - 1) << sh
            if occupied[w] & mask:
                errors.append({"file_line": f"{schema_rel}:1", "note": f"{name}.{fname}: bitfield overlaps existing bits in word{w}"})
            occupied[w] |= mask
        for wi, occ in enumerate(occupied):
            if occ != 0xFFFF_FFFF:
                errors.append({"file_line": f"{schema_rel}:1", "note": f"{name}.word{wi}: unpacked gap mask=0x{(0xFFFF_FFFF ^ occ):08x}"})

    for st in doc.get("ssbo_structs", []):
        name = str(st.get("name", "<unnamed>"))
        size_b = int(st.get("size_bytes", 0))
        align_b = int(st.get("align_bytes", 0))
        if size_b <= 0 or align_b not in (4, 8, 16) or (size_b % align_b) != 0:
            errors.append({"file_line": f"{schema_rel}:1", "note": f"{name}: invalid size={size_b} align={align_b}"})
            continue
        offset = 0
        seen_f: set[str] = set()
        for f in st.get("fields", []):
            fname = str(f.get("name", ""))
            ftype = str(f.get("type", ""))
            if fname in seen_f:
                errors.append({"file_line": f"{schema_rel}:1", "note": f"{name}.{fname}: duplicate field"})
            seen_f.add(fname)
            if ftype not in SCALAR_SIZES:
                errors.append({"file_line": f"{schema_rel}:1", "note": f"{name}.{fname}: unsupported scalar type '{ftype}'"})
                continue
            fsz, fal, _, _ = SCALAR_SIZES[ftype]
            if (offset % fal) != 0:
                errors.append({"file_line": f"{schema_rel}:1", "note": f"{name}.{fname}: misaligned at offset {offset} (need align {fal})"})
            offset += fsz
        if offset != size_b:
            errors.append({"file_line": f"{schema_rel}:1", "note": f"{name}: computed byte size {offset} != declared size_bytes {size_b}"})

    return errors


def _snake_name(camel: str) -> str:
    out: list[str] = []
    for i, ch in enumerate(camel):
        if ch.isupper() and i > 0 and not camel[i - 1].isupper():
            out.append("_")
        out.append(ch.lower())
    return "".join(out)


def render_rust(doc: dict[str, Any], schema_sha: str) -> str:
    lines: list[str] = [
        "// SPDX-License-Identifier: LGPL-3.0-or-later",
        "//",
        "// @generated by `tools/megu schema-gen` from `specs/gpu_wire_schema.json`.",
        f"// Schema digest: {schema_sha}",
        "// Do NOT hand-edit; edit `specs/gpu_wire_schema.json` and run `./tools/megu schema-gen --apply`.",
        "",
        "#![allow(clippy::too_many_arguments)]",
        "",
        "use core::mem::size_of;",
        "",
    ]

    for c in doc.get("constants", []):
        lines.append(f"/// {c.get('doc', '')}")
        lines.append(f"pub const {c['name']}: {c['type']} = {int(c['value'])};")
    lines.append("")

    # Helper functions shared across GPU schemas
    lines.extend([
        "/// Vanilla anisotropic quad diagonal flip predicate derived purely from 4-corner 2-bit AO.",
        "#[inline]",
        "pub const fn quad_diagonal_flip(ao4: u32) -> bool {",
        "    let ao0 = ao4 & 0x3;",
        "    let ao1 = (ao4 >> 2) & 0x3;",
        "    let ao2 = (ao4 >> 4) & 0x3;",
        "    let ao3 = (ao4 >> 6) & 0x3;",
        "    (ao0 + ao2) > (ao1 + ao3)",
        "}",
        "",
        "/// Linear voxel index into an 18x18x18 GPU section light volume for halo coords in -1..=16.",
        "#[inline]",
        "pub const fn section_light_index(lx: i32, ly: i32, lz: i32) -> u32 {",
        "    let ux = (lx + 1) as u32;",
        "    let uy = (ly + 1) as u32;",
        "    let uz = (lz + 1) as u32;",
        "    (uy * SECTION_LIGHT_DIM + uz) * SECTION_LIGHT_DIM + ux",
        "}",
        "",
    ])

    for rec in doc.get("bit_records", []):
        name = rec["name"]
        words = int(rec["words"])
        size_b = int(rec["size_bytes"])
        fields = rec["fields"]

        lines.append(f"/// {rec.get('doc', '')}")
        lines.append("#[repr(C)]")
        lines.append("#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]")
        lines.append(f"pub struct {name} {{")
        for wi in range(words):
            lines.append(f"    pub word{wi}: u32,")
        lines.append("}")
        lines.append("")
        lines.append(f"const _: () = assert!(size_of::<{name}>() == {size_b});")
        lines.append("")
        lines.append(f"/// Unpacked fields of [`{name}`].")
        lines.append("#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]")
        lines.append(f"pub struct {name}Fields {{")
        for f in fields:
            lines.append(f"    pub {f['name']}: u32,")
        lines.append("}")
        lines.append("")
        lines.append(f"impl {name} {{")
        lines.append("    /// Pack validated fields into compact GPU words; returns `None` if any field overflows.")
        lines.append(f"    pub const fn try_pack(f: {name}Fields) -> Option<Self> {{")
        for f in fields:
            max_v = (1 << int(f["bits"])) - 1
            lines.append(f"        if f.{f['name']} > 0x{max_v:x} {{ return None; }}")
        for wi in range(words):
            w_fields = [f for f in fields if int(f["word"]) == wi]
            expr_parts = []
            for f in w_fields:
                mask = (1 << int(f["bits"])) - 1
                sh = int(f["shift"])
                part = f"(f.{f['name']} & 0x{mask:x})"
                if sh > 0:
                    part = f"({part} << {sh})"
                expr_parts.append(part)
            lines.append(f"        let word{wi} = {' | '.join(expr_parts)};")
        word_list = ", ".join(f"word{wi}" for wi in range(words))
        lines.append(f"        Some(Self {{ {word_list} }})")
        lines.append("    }")
        lines.append("")
        lines.append(f"    /// Unpack compact GPU words into [`{name}Fields`].")
        lines.append("    #[inline]")
        lines.append(f"    pub const fn unpack(self) -> {name}Fields {{")
        lines.append(f"        {name}Fields {{")
        for f in fields:
            mask = (1 << int(f["bits"])) - 1
            sh = int(f["shift"])
            wi = int(f["word"])
            expr = f"(self.word{wi} >> {sh}) & 0x{mask:x}" if sh > 0 else f"self.word{wi} & 0x{mask:x}"
            lines.append(f"            {f['name']}: {expr},")
        lines.append("        }")
        lines.append("    }")
        lines.append("")
        lines.append("    /// Raw u32 word slice representation for zero-copy GPU buffer upload.")
        lines.append("    #[inline]")
        lines.append(f"    pub const fn to_words(self) -> [u32; {words}] {{")
        lines.append(f"        [{', '.join(f'self.word{wi}' for wi in range(words))}]")
        lines.append("    }")
        lines.append("}")
        lines.append("")

    for st in doc.get("ssbo_structs", []):
        name = st["name"]
        size_b = int(st["size_bytes"])
        lines.append(f"/// {st.get('doc', '')}")
        lines.append("#[repr(C)]")
        lines.append("#[derive(Copy, Clone, Debug, Default, PartialEq)]")
        lines.append(f"pub struct {name} {{")
        for f in st["fields"]:
            _, _, rty, _ = SCALAR_SIZES[f["type"]]
            lines.append(f"    /// {f.get('doc', '')}")
            lines.append(f"    pub {f['name']}: {rty},")
        lines.append("}")
        lines.append("")
        lines.append(f"const _: () = assert!(size_of::<{name}>() == {size_b});")
        lines.append("")

    return "\n".join(lines)


def render_wgsl(doc: dict[str, Any], schema_sha: str) -> str:
    lines: list[str] = [
        "// SPDX-License-Identifier: LGPL-3.0-or-later",
        "//",
        "// @generated by `tools/megu schema-gen` from `specs/gpu_wire_schema.json`.",
        f"// Schema digest: {schema_sha}",
        "// Do NOT hand-edit; edit `specs/gpu_wire_schema.json` and run `./tools/megu schema-gen --apply`.",
        "",
    ]

    for c in doc.get("constants", []):
        lines.append(f"const {c['name']}: u32 = {int(c['value'])}u;")
    lines.append("")

    lines.extend([
        "fn quad_diagonal_flip(ao4: u32) -> bool {",
        "    let ao0 = ao4 & 0x3u;",
        "    let ao1 = (ao4 >> 2u) & 0x3u;",
        "    let ao2 = (ao4 >> 4u) & 0x3u;",
        "    let ao3 = (ao4 >> 6u) & 0x3u;",
        "    return (ao0 + ao2) > (ao1 + ao3);",
        "}",
        "",
        "fn section_light_index(lx: i32, ly: i32, lz: i32) -> u32 {",
        "    let ux = u32(lx + 1);",
        "    let uy = u32(ly + 1);",
        "    let uz = u32(lz + 1);",
        "    return (uy * SECTION_LIGHT_DIM + uz) * SECTION_LIGHT_DIM + ux;",
        "}",
        "",
    ])

    for rec in doc.get("bit_records", []):
        name = rec["name"]
        snake = _snake_name(name)
        words = int(rec["words"])
        fields = rec["fields"]

        lines.append(f"struct {name} {{")
        for wi in range(words):
            lines.append(f"    word{wi}: u32,")
        lines.append("};")
        lines.append("")
        lines.append(f"struct {name}Fields {{")
        for f in fields:
            lines.append(f"    {f['name']}: u32,")
        lines.append("};")
        lines.append("")
        lines.append(f"fn unpack_{snake}(q: {name}) -> {name}Fields {{")
        lines.append(f"    var out: {name}Fields;")
        for f in fields:
            mask = (1 << int(f["bits"])) - 1
            sh = int(f["shift"])
            wi = int(f["word"])
            expr = f"(q.word{wi} >> {sh}u) & 0x{mask:x}u" if sh > 0 else f"q.word{wi} & 0x{mask:x}u"
            lines.append(f"    out.{f['name']} = {expr};")
        lines.append("    return out;")
        lines.append("}")
        lines.append("")

    for st in doc.get("ssbo_structs", []):
        name = st["name"]
        lines.append(f"struct {name} {{")
        for f in st["fields"]:
            _, _, _, wty = SCALAR_SIZES[f["type"]]
            lines.append(f"    {f['name']}: {wty},")
        lines.append("};")
        lines.append("")

    return "\n".join(lines)


def _check_gate_p3_unlocked() -> tuple[bool, str]:
    for p in (GATE_P3_LATEST_PATH, GATE_P3_BASELINE_PATH):
        if p.exists():
            try:
                data = json.loads(p.read_text(encoding="utf-8"))
                if data.get("pass") is True and data.get("unlocks_schema_gen") is True:
                    return True, str(p.relative_to(ROOT))
            except (OSError, json.JSONDecodeError):
                pass
    return False, "Gate P3 receipt missing or FAIL (run `./tools/megu gate-p3 --save-baseline` first)"


def run_schema_gen(
    schema_path: Path = DEFAULT_SCHEMA_PATH,
    *,
    apply: bool = False,
    force_skip_gate: bool = False,
) -> dict[str, Any]:
    rel_schema = str(schema_path.relative_to(ROOT)) if schema_path.is_relative_to(ROOT) else str(schema_path)
    if not schema_path.is_file():
        return {
            "schema": "megu-schema-gen/1",
            "ok": False,
            "mode": "apply" if apply else "check",
            "causes": [{"file_line": f"{rel_schema}:1", "note": "schema file missing"}],
        }

    gate_ok, gate_info = (True, "forced") if force_skip_gate else _check_gate_p3_unlocked()
    if apply and not gate_ok:
        return {
            "schema": "megu-schema-gen/1",
            "ok": False,
            "mode": "apply",
            "causes": [{"file_line": "tools/megu_cli/gate_p3_quad8b.py:415", "note": gate_info}],
        }

    raw_text = schema_path.read_text(encoding="utf-8")
    doc = json.loads(raw_text)
    schema_sha = _sha256_str(raw_text)
    val_errors = validate_schema(doc, rel_schema)
    if val_errors:
        return {
            "schema": "megu-schema-gen/1",
            "ok": False,
            "mode": "apply" if apply else "check",
            "schema_sha": schema_sha,
            "causes": val_errors,
        }

    rust_rel = str(doc["targets"]["rust"])
    wgsl_rel = str(doc["targets"]["wgsl"])
    rust_code = render_rust(doc, schema_sha)
    wgsl_code = render_wgsl(doc, schema_sha)

    targets = [
        ("rust", rust_rel, rust_code),
        ("wgsl", wgsl_rel, wgsl_code),
    ]
    file_results: list[dict[str, Any]] = []
    causes: list[dict[str, str]] = []
    drifted = 0
    written = 0

    for kind, rel, expected in targets:
        dest = ROOT / rel
        current = dest.read_text(encoding="utf-8") if dest.is_file() else None
        in_sync = current == expected
        if not in_sync:
            drifted += 1
            if apply:
                dest.parent.mkdir(parents=True, exist_ok=True)
                dest.write_text(expected, encoding="utf-8")
                written += 1
                in_sync = True
            else:
                causes.append({
                    "file_line": f"{rel}:1",
                    "note": "missing generated file (run --apply)" if current is None else "out of sync with specs/gpu_wire_schema.json (run --apply)",
                })
        file_results.append({
            "kind": kind,
            "path": rel,
            "lines": len(expected.splitlines()),
            "bytes": len(expected.encode("utf-8")),
            "sha256": _sha256_str(expected),
            "in_sync": in_sync,
        })

    ok = all(r["in_sync"] for r in file_results)
    return {
        "schema": "megu-schema-gen/1",
        "generated_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "ok": ok,
        "mode": "apply" if apply else "check",
        "gate_p3": gate_info,
        "schema_path": rel_schema,
        "schema_sha": schema_sha,
        "bit_records": len(doc.get("bit_records", [])),
        "ssbo_structs": len(doc.get("ssbo_structs", [])),
        "drifted": drifted,
        "written": written,
        "files": file_results,
        "causes": causes,
    }


def format_schema_gen_compact(
    res: dict[str, Any],
    prev: dict[str, Any] | None,
    *,
    artifact_rel: str | None = None,
) -> list[str]:
    """Strictly <=25 lines, ANSI-free, delta vs previous run + top causes with file:line."""
    status = "PASS" if res.get("ok") else "FAIL"
    mode = res.get("mode", "check")
    if prev and isinstance(prev.get("bit_records"), int):
        db = int(res.get("bit_records", 0)) - int(prev.get("bit_records", 0))
        ds = int(res.get("ssbo_structs", 0)) - int(prev.get("ssbo_structs", 0))
        same_sha = prev.get("schema_sha") == res.get("schema_sha")
        d_str = f"Δrec={db:+d} Δssbo={ds:+d} sha={'unchanged' if same_sha else 'CHANGED'}"
    else:
        d_str = "Δ=baseline(first)"

    lines = [
        f"MEGU SCHEMA-GEN [{mode}] {status} | rec={res.get('bit_records', 0)} ssbo={res.get('ssbo_structs', 0)} drifted={res.get('drifted', 0)} written={res.get('written', 0)} | {d_str}",
        f"artifact: {artifact_rel or 'n/a'} | schema_sha={res.get('schema_sha', 'n/a')} | gate_p3={res.get('gate_p3', 'n/a')}",
    ]
    for f in res.get("files", []):
        st = "SYNC" if f["in_sync"] else "DRIFT"
        lines.append(f"  [{st:<5s}] {f['path']} ({f['lines']}L, {f['bytes']}B, sha={f['sha256']})")
    causes = res.get("causes", [])
    if causes:
        lines.append("TOP CAUSES (file:line):")
        budget = max(1, 25 - len(lines))
        for c in causes[:budget]:
            lines.append(f"  [ERR]  {c['file_line']}: {c['note'][:90]}")
    return lines[:25]


def run_schema_gen_cli(args: Any) -> int:
    schema_arg = getattr(args, "schema", None)
    apply = bool(getattr(args, "apply", False))
    as_json = bool(getattr(args, "json", False))

    prev: dict[str, Any] | None = None
    if SCHEMAGEN_LATEST_PATH.exists():
        try:
            prev = json.loads(SCHEMAGEN_LATEST_PATH.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            prev = None

    sp = Path(schema_arg) if schema_arg else DEFAULT_SCHEMA_PATH
    res = run_schema_gen(sp, apply=apply)

    RUNS_DIR.mkdir(parents=True, exist_ok=True)
    BASELINES_DIR.mkdir(parents=True, exist_ok=True)
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    run_file = RUNS_DIR / f"schema-gen-{stamp}.json"
    run_file.write_text(json.dumps(res, indent=2), encoding="utf-8")
    SCHEMAGEN_LATEST_PATH.write_text(json.dumps(res, indent=2), encoding="utf-8")

    if as_json:
        print(json.dumps(res, indent=2))
    else:
        rel_art = str(run_file.relative_to(ROOT))
        for line in format_schema_gen_compact(res, prev, artifact_rel=rel_art):
            print(line)
    return 0 if res.get("ok") else 1
