#!/usr/bin/env python3
"""Deterministic clean-room Java 21 shim generator for `generated_pure` surface rows.

Reads a generated `shim-surface.json` overlay produced by `tools/gen_shim_surface.py`
and emits compilable Java 21 sources under `compat/neoforge-events/.build/generated-src/`
(gitignored) for pure enums and clean-room value/tag/key classes that are NOT already
provided by hand-written `compat/neoforge-events/java/` or pinned NeoForge/Bus/FML JARs.

Hand-written `compat/neoforge-events/java/` sources ALWAYS take precedence and are
never overwritten or shadowed.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import shutil
import sys
import zipfile
from pathlib import Path
from typing import Dict, List, Optional, Sequence, Set

ROOT = Path(__file__).resolve().parents[1]
NEOFORGE_DIR = ROOT / "compat" / "neoforge-events"
DEFAULT_SURFACE = NEOFORGE_DIR / ".build" / "generated" / "shim-surface.json"
DEFAULT_OUT_DIR = NEOFORGE_DIR / ".build" / "generated-src"

JAVA_KEYWORDS: Set[str] = {
    "abstract", "assert", "boolean", "break", "byte", "case", "catch", "char",
    "class", "const", "continue", "default", "do", "double", "else", "enum",
    "extends", "final", "finally", "float", "for", "goto", "if", "implements",
    "import", "instanceof", "int", "interface", "long", "native", "new",
    "package", "private", "protected", "public", "return", "short", "static",
    "strictfp", "super", "switch", "synchronized", "this", "throw", "throws",
    "transient", "try", "void", "volatile", "while", "true", "false", "null",
}

VALID_IDENT = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")


def existing_handwritten_classes(java_root: Path) -> Set[str]:
    found: Set[str] = set()
    if not java_root.is_dir():
        return found
    for path in java_root.rglob("*.java"):
        rel = path.relative_to(java_root).with_suffix("")
        found.add(rel.as_posix())
    return found


def existing_library_classes(cache_dir: Path, deps_file: Path) -> Set[str]:
    found: Set[str] = set()
    if not deps_file.is_file():
        return found
    pins = json.loads(deps_file.read_text(encoding="utf-8"))
    for name, pin in pins.items():
        if name == "mod" or name.endswith("_sources"):
            continue
        jar_path = cache_dir / pin["url"].rsplit("/", 1)[1]
        if not jar_path.is_file():
            continue
        with zipfile.ZipFile(jar_path, "r") as zf:
            for entry in zf.namelist():
                if entry.endswith(".class") and not entry.startswith("META-INF/"):
                    found.add(entry[:-len(".class")])
    return found


def _valid_java_ident(name: str) -> bool:
    return bool(VALID_IDENT.match(name)) and name not in JAVA_KEYWORDS


def render_pure_enum_java(internal_name: str, constants: Sequence[str]) -> Optional[str]:
    if "$" in internal_name or "/" not in internal_name:
        return None
    pkg, simple = internal_name.rsplit("/", 1)
    if not _valid_java_ident(simple):
        return None
    valid_consts = [c for c in constants if _valid_java_ident(c)]
    if not valid_consts:
        return None
    pkg_dot = pkg.replace("/", ".")
    const_lines = ",\n    ".join(valid_consts)
    return (
        f"// Auto-generated clean-room pure enum shim from local surface metadata.\n"
        f"package {pkg_dot};\n\n"
        f"public enum {simple} {{\n"
        f"    {const_lines};\n"
        f"}}\n"
    )


def render_pure_tag_holder_java(
    internal_name: str,
    fields: Sequence[str],
    available_types: Set[str],
) -> Optional[str]:
    """Generate clean-room `net/minecraft/tags/*Tags` holder classes when `TagKey` is available."""
    if "$" in internal_name or not internal_name.startswith("net/minecraft/tags/"):
        return None
    if "net/minecraft/tags/TagKey" not in available_types:
        return None
    pkg, simple = internal_name.rsplit("/", 1)
    if not _valid_java_ident(simple):
        return None
    tag_fields: List[str] = []
    for entry in fields:
        if ":" not in entry:
            continue
        fname, fdesc = entry.split(":", 1)
        if fdesc == "Lnet/minecraft/tags/TagKey;" and _valid_java_ident(fname):
            tag_fields.append(fname)
    if not tag_fields:
        return None
    pkg_dot = pkg.replace("/", ".")
    field_lines = "\n".join(
        f'    public static final net.minecraft.tags.TagKey<?> {fname} = '
        f'net.minecraft.tags.TagKey.of("minecraft", "{fname.lower()}");'
        for fname in sorted(set(tag_fields))
    )
    return (
        f"// Auto-generated clean-room tag constant holder from local surface metadata.\n"
        f"package {pkg_dot};\n\n"
        f"public final class {simple} {{\n"
        f"    private {simple}() {{}}\n"
        f"{field_lines}\n"
        f"}}\n"
    )


_SIMPLE_RECORD_TYPES: Dict[str, str] = {
    "Z": "boolean",
    "B": "byte",
    "C": "char",
    "S": "short",
    "I": "int",
    "J": "long",
    "F": "float",
    "D": "double",
    "Ljava/lang/String;": "String",
}


def render_pure_record_java(
    internal_name: str,
    components: Sequence[dict],
) -> Optional[str]:
    """Generate clean-room Java 21 `record` shims for top-level pure primitive/String records."""
    if "$" in internal_name or "/" not in internal_name or not components:
        return None
    pkg, simple = internal_name.rsplit("/", 1)
    if not _valid_java_ident(simple):
        return None
    rendered_params: List[str] = []
    for comp in components:
        cname = comp.get("name", "")
        cdesc = comp.get("descriptor", "")
        jtype = _SIMPLE_RECORD_TYPES.get(cdesc)
        if jtype is None or not _valid_java_ident(cname):
            return None
        rendered_params.append(f"{jtype} {cname}")
    pkg_dot = pkg.replace("/", ".")
    return (
        f"// Auto-generated clean-room pure record shim from local surface metadata.\n"
        f"package {pkg_dot};\n\n"
        f"public record {simple}({', '.join(rendered_params)}) {{}}\n"
    )


def generate_shims(
    surface_path: Path,
    out_dir: Path,
    handwritten_root: Path = NEOFORGE_DIR / "java",
    cache_dir: Path = NEOFORGE_DIR / ".cache",
    deps_file: Path = NEOFORGE_DIR / "dependencies.json",
) -> Dict[str, object]:
    surface = json.loads(surface_path.read_text(encoding="utf-8"))
    classes: Dict[str, dict] = surface.get("classes", {})
    handwritten = existing_handwritten_classes(handwritten_root)
    lib_classes = existing_library_classes(cache_dir, deps_file)
    blocked = handwritten | lib_classes

    if out_dir.exists():
        shutil.rmtree(out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)

    generated_files: Dict[str, str] = {}
    counts = {"pure_enums": 0, "pure_tag_holders": 0, "pure_records": 0, "skipped_existing": 0}

    for cname in sorted(classes.keys()):
        row = classes[cname]
        if not isinstance(row, dict):
            continue
        backing = row.get("backing", "signature_only_unbacked")
        if backing != "generated_pure":
            continue
        if cname in blocked:
            counts["skipped_existing"] += 1
            continue
        if not cname.startswith("net/minecraft/"):
            continue
        source: Optional[str] = None
        if row.get("kind") == "enum" and row.get("enum_constants"):
            source = render_pure_enum_java(cname, row["enum_constants"])
            if source is not None:
                counts["pure_enums"] += 1
        elif row.get("kind") == "record" and row.get("record_components"):
            source = render_pure_record_java(cname, row["record_components"])
            if source is not None:
                counts["pure_records"] += 1
        elif cname.startswith("net/minecraft/tags/") and cname.endswith("Tags"):
            source = render_pure_tag_holder_java(cname, row.get("fields", []), handwritten | lib_classes)
            if source is not None:
                counts["pure_tag_holders"] += 1
        if source is None:
            continue
        target = out_dir / (cname + ".java")
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(source, encoding="utf-8")
        generated_files[cname + ".java"] = hashlib.sha256(source.encode("utf-8")).hexdigest()

    manifest = {
        "surface_sha256": hashlib.sha256(surface_path.read_bytes()).hexdigest(),
        "generator_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        "counts": counts,
        "generated_file_count": len(generated_files),
        "files": generated_files,
    }
    (out_dir / "generated-manifest.json").write_text(
        json.dumps(manifest, indent=2) + "\n", encoding="utf-8"
    )
    return manifest


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = argparse.ArgumentParser(description="Generate clean-room Java 21 pure shims from extracted surface.")
    parser.add_argument("--surface", type=Path, default=DEFAULT_SURFACE)
    parser.add_argument("--out-dir", type=Path, default=DEFAULT_OUT_DIR)
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args(argv)

    manifest = generate_shims(args.surface, args.out_dir)
    if args.json:
        print(json.dumps({"generated_file_count": manifest["generated_file_count"], "counts": manifest["counts"]}, indent=2))
    else:
        c = manifest["counts"]
        print(
            f"generated {manifest['generated_file_count']} Java shims in {args.out_dir} "
            f"(pure_enums={c['pure_enums']}, pure_records={c['pure_records']}, "
            f"pure_tag_holders={c['pure_tag_holders']}, skipped_existing={c['skipped_existing']})"
        )
    return 0


if __name__ == "__main__":
    sys.exit(main())
