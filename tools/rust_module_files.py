#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Resolve Rust 2018+ module trees (`foo.rs` + `foo/**/*.rs`) for static audits.

Splitting mega-files (`layout.rs`, `state.rs`, `window.rs`, `live_session.rs`,
`renderer.rs`) into cohesive `foo/*.rs` submodules must never blind an audit
script or silently turn a guard into a no-op. Every audit in `tools/` uses
this helper so single-file lookups transparently cover the module tree.
"""

from __future__ import annotations

from pathlib import Path
import re
from typing import Dict, Iterable, List, Tuple

_CFG_TEST_MOD_RE = re.compile(
    r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*;"
)


def _cfg_test_mod_names(hub: Path) -> set[str]:
    if not hub.is_file():
        return set()
    text = hub.read_text(encoding="utf-8", errors="ignore")
    return set(_CFG_TEST_MOD_RE.findall(text))


def is_test_submodule(path: Path | str, hub: Path | str) -> bool:
    """True when `path` is a `#[cfg(test)]` submodule file under `hub`'s dir."""
    p = Path(path)
    h = Path(hub)
    if p == h:
        return False
    mod_dir = h.with_suffix("")
    try:
        rel = p.relative_to(mod_dir)
    except ValueError:
        return False
    test_mods = _cfg_test_mod_names(h) | {"tests"}
    first = rel.parts[0]
    first_stem = Path(first).stem if len(rel.parts) == 1 else first
    return first_stem in test_mods or "tests" in rel.parts


def expand_rust_module(path: Path | str, *, include_tests: bool = True) -> List[Path]:
    """Expand `foo.rs` -> `[foo.rs, *sorted(foo/**/*.rs)]` (missing -> `[]`)."""
    p = Path(path)
    files: List[Path] = [p] if p.suffix == ".rs" and p.is_file() else []
    directory = p.with_suffix("")
    if directory.is_dir():
        for child in sorted(directory.rglob("*.rs")):
            if include_tests or not is_test_submodule(child, p):
                files.append(child)
    return files


def rust_module_files(
    root: Path | str, relative: str, *, include_tests: bool = True
) -> List[Path]:
    """Expand a repo-relative module path against `root`."""
    return expand_rust_module(Path(root) / relative, include_tests=include_tests)


def read_rust_module_text(path: Path | str, *, include_tests: bool = True) -> str:
    """Read an entire logical Rust module (`foo.rs` + `foo/**/*.rs`) as one string."""
    return "\n".join(
        p.read_text(encoding="utf-8", errors="ignore")
        for p in expand_rust_module(path, include_tests=include_tests)
    )


def read_rust_module_segments(
    path: Path | str, *, include_tests: bool = True
) -> List[Tuple[Path, str]]:
    """Read `[(real_path, text)]` so callers preserve real `file:line` reporting."""
    return [
        (p, p.read_text(encoding="utf-8", errors="ignore"))
        for p in expand_rust_module(path, include_tests=include_tests)
    ]


def rust_module_sources(root: Path | str, relatives: Iterable[str]) -> Dict[str, str]:
    """Return `{relative: merged_text}` for each module path that resolves."""
    root_path = Path(root)
    out: Dict[str, str] = {}
    for rel in relatives:
        files = expand_rust_module(root_path / rel)
        if files:
            out[rel] = "\n".join(
                p.read_text(encoding="utf-8", errors="ignore") for p in files
            )
    return out


def glob_rust_sources(root: Path | str, pattern: str) -> Dict[str, str]:
    """Expand `dir/*.rs` recursively to `dir/**/*.rs`, or a single module tree."""
    root_path = Path(root)
    if "*" not in pattern:
        return {
            p.relative_to(root_path).as_posix(): p.read_text(
                encoding="utf-8", errors="ignore"
            )
            for p in expand_rust_module(root_path / pattern)
        }
    base = Path(pattern.split("*", 1)[0])
    base_dir = root_path / base
    if not base_dir.is_dir():
        return {}
    return {
        p.relative_to(root_path).as_posix(): p.read_text(
            encoding="utf-8", errors="ignore"
        )
        for p in sorted(base_dir.rglob("*.rs"))
    }


def module_hub_relative(relative: str) -> str:
    """Map `crate/src/foo/bar.rs` -> `crate/src/foo.rs` if `foo.rs` is its hub; else unchanged."""
    p = Path(relative)
    parts = p.parts
    if "src" in parts:
        idx = parts.index("src")
        # e.g. client-gpu/src/renderer/title_branding.rs -> client-gpu/src/renderer.rs
        if idx + 2 < len(parts):
            hub = Path(*parts[: idx + 2]).with_suffix(".rs")
            return hub.as_posix()
    return p.as_posix()


def is_in_rust_module(relative: str, hub_relative: str) -> bool:
    """True if `relative` equals `hub_relative` or sits under its submodule dir."""
    rel = Path(relative).as_posix()
    hub = Path(hub_relative).as_posix()
    if rel == hub:
        return True
    prefix = hub[:-3] + "/" if hub.endswith(".rs") else hub + "/"
    return rel.startswith(prefix)


if __name__ == "__main__":
    repo = Path(__file__).resolve().parent.parent
    files = expand_rust_module(repo / "client-gpu/src/renderer.rs")
    assert any(p.name == "renderer.rs" for p in files), files
    assert any(p.name == "title_branding.rs" for p in files), files
    assert module_hub_relative("client-gpu/src/renderer/title_branding.rs") == "client-gpu/src/renderer.rs"
    assert module_hub_relative("client-gpu/src/renderer.rs") == "client-gpu/src/renderer.rs"
    assert is_in_rust_module("client-gpu/src/renderer/title_branding.rs", "client-gpu/src/renderer.rs")
    assert not is_in_rust_module("client-gpu/src/renderer_other.rs", "client-gpu/src/renderer.rs")
    print(f"rust_module_files.py self-test OK (renderer tree = {len(files)} files)")
