#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Resolve Rust module trees (`foo.rs` + `foo/**/*.rs`) and `include!` siblings
for static audits.

Splitting mega-files must never blind an audit script or silently turn a guard
into a no-op, and this crate splits them two ways:

- a real Rust 2018 `mod` tree (`client-gpu/src/renderer.rs` +
  `client-gpu/src/renderer/**/*.rs`, `bytecode_subset_vm.rs` +
  `bytecode_subset_vm/**/*.rs`);
- a flat `include!("foo_bar.rs")` sibling set that shares the hub's scope
  (`src/play_protocol.rs` + `src/play_protocol_*.rs`, `src/live_mod_bridge.rs`,
  `src/main.rs` + `src/chunk_cache_shard.rs`).

`expand_rust_module` follows both, so a single-file lookup covers the whole
logical module whichever split a file was given. Everything here is read-only
and derived from the sources themselves: the include graph is parsed out of the
code, never restated as a table.
"""

from __future__ import annotations

from functools import lru_cache
from pathlib import Path
import re
from typing import Dict, Iterable, Iterator, List, Optional, Tuple

# ---------------------------------------------------------------------------
# Rust lexing (comments, string and char literals) — positions are preserved so
# every match offset still indexes the original text.
# ---------------------------------------------------------------------------

_NOISE = re.compile(
    r"//[^\n]*"               # line comment
    r"|/\*[\s\S]*?\*/"        # block comment
    r'|"(?:[^"\\\n]|\\.)*"'   # string literal
    r"|'(?:\\.|[^'\\\n])'"    # char literal (a lifetime has no closing quote)
)


def _blank(match: re.Match) -> str:
    return "".join("\n" if char == "\n" else " " for char in match.group(0))


def mask_non_code(text: str) -> str:
    """Same-length copy of `text` with comments and literal bodies blanked."""
    return _NOISE.sub(_blank, text)


_INCLUDE_OPEN = re.compile(r"\binclude\s*!\s*\(")
_INCLUDE_ARG = re.compile(r'\(\s*(?:"((?:[^"\\]|\\.)*)"|r"((?:[^"\\]|\\.)*)")\s*\)')
_ATTR_OPEN = re.compile(r"#\s*\[")
_CFG_TEST_TOKEN = re.compile(r"\btest\b")


def _read(path: Path) -> str:
    try:
        return path.read_text(encoding="utf-8", errors="ignore")
    except OSError:
        return ""


def _match_bracket(code: str, opening: int) -> int:
    """Index just past the bracket that closes `code[opening]` (or len(code))."""
    pairs = {"(": ")", "[": "]", "{": "}"}
    opener = code[opening]
    closer = pairs[opener]
    depth = 0
    for index in range(opening, len(code)):
        char = code[index]
        if char == opener:
            depth += 1
        elif char == closer:
            depth -= 1
            if depth == 0:
                return index + 1
    return len(code)


def _attribute_spans(code: str) -> Iterator[Tuple[int, int]]:
    """`[(start, end)]` for every `#[...]` attribute in already-masked code."""
    for found in _ATTR_OPEN.finditer(code):
        opening = found.end() - 1
        if code[opening] != "[":
            continue
        yield found.start(), _match_bracket(code, opening)


def _item_end(code: str, start: int) -> int:
    """End of the item beginning at `start` (first `{`-block or `;`)."""
    for index in range(start, len(code)):
        char = code[index]
        if char == ";":
            return index + 1
        if char == "{":
            return _match_bracket(code, index)
    return len(code)


def _cfg_test_spans(code: str) -> List[Tuple[int, int]]:
    """Spans of items decorated by a `#[cfg(..test..)]` attribute.

    Covers `#[cfg(test)] mod name;`, `#[cfg(test)] mod name { .. }` (including a
    nested `include!`) and `#[cfg(all(test, ..))]`, plus the `#[path = ".."]`
    attribute that commonly sits between the `cfg` and the `mod`.
    """
    spans: List[Tuple[int, int]] = []
    for start, end in _attribute_spans(code):
        text = code[start:end]
        if not re.match(r"#\s*\[\s*cfg\s*\(", text):
            continue
        if not _CFG_TEST_TOKEN.search(text):
            continue
        item = end
        while True:
            while item < len(code) and code[item] in " \t\r\n":
                item += 1
            if code.startswith("#", item):
                nested = next((span for span in _attribute_spans(code[item:])
                               if span[0] == 0), None)
                if nested is None:
                    break
                item += nested[1]
                continue
            break
        spans.append((start, _item_end(code, item)))
    return spans


def _inside(spans: Iterable[Tuple[int, int]], offset: int) -> bool:
    return any(start <= offset < end for start, end in spans)


def _unescape(literal: str) -> str:
    return literal.replace('\\"', '"').replace("\\\\", "\\")


# ---------------------------------------------------------------------------
# Repo anchoring and the include graph
# ---------------------------------------------------------------------------


def repo_anchor(path: Path | str) -> Path:
    """Highest ancestor of `path` that looks like a Cargo workspace root.

    `include!` targets are resolved relative to the including file and must stay
    inside this anchor, so a path that escapes the repository is a defect rather
    than a silent partial read. When no `Cargo.toml` is reachable (synthetic
    fixture roots in tests) the file's own directory is the anchor.
    """
    resolved = Path(path).resolve()
    start = resolved if resolved.is_dir() else resolved.parent
    anchor: Optional[Path] = None
    for parent in (start, *start.parents):
        if (parent / "Cargo.toml").is_file():
            anchor = parent
    return anchor or start


@lru_cache(maxsize=None)
def _include_specs(text_key: Tuple[str, bool]) -> Tuple[Tuple[str, bool], ...]:
    """`((target_literal, in_cfg_test), ..)` for one file, in source order."""
    name, include_tests = text_key
    text = _read(Path(name))
    if not text:
        return ()
    code = mask_non_code(text)
    test_spans = _cfg_test_spans(code)
    specs: List[Tuple[str, bool]] = []
    for found in _INCLUDE_OPEN.finditer(code):
        argument = _INCLUDE_ARG.match(text, found.end() - 1)
        if argument is None:
            continue
        literal = argument.group(1) or argument.group(2) or ""
        if not literal:
            continue
        in_test = _inside(test_spans, found.start())
        if in_test and not include_tests:
            continue
        specs.append((_unescape(literal), in_test))
    return tuple(specs)


def include_literals(path: Path | str, *, include_tests: bool = True) -> List[str]:
    """The raw `include!("..")` arguments of one file, in source order."""
    return [literal for literal, _ in
            _include_specs((str(Path(path).resolve()), include_tests))]


def include_targets(
    path: Path | str, *, include_tests: bool = True, anchor: Path | str | None = None
) -> List[Path]:
    """Resolved `include!` targets of one file that exist (source order)."""
    source = Path(path)
    root = Path(anchor) if anchor is not None else repo_anchor(source)
    resolved = source.resolve()
    targets: List[Path] = []
    for literal, _in_test in _include_specs((str(resolved), include_tests)):
        target = (source.parent / literal).resolve()
        try:
            target.relative_to(root)
        except ValueError as exc:
            raise ValueError(
                f"{source}: include!({literal!r}) resolves outside the repository "
                f"root {root}") from exc
        if target.is_file():
            targets.append(target)
    return targets


def _walk_includes(
    path: Path, *, include_tests: bool, anchor: Path, seen: set[Path], out: List[Path]
) -> None:
    for target in include_targets(path, include_tests=include_tests, anchor=anchor):
        if target in seen:
            continue
        seen.add(target)
        out.append(target)
        _walk_includes(target, include_tests=include_tests, anchor=anchor,
                       seen=seen, out=out)


def expand_rust_includes(
    path: Path | str, *, include_tests: bool = True, root: Path | str | None = None
) -> List[Path]:
    """`[path, *transitively included files]`, depth-first, deduplicated.

    A cycle (`a.rs` includes `b.rs` includes `a.rs`) terminates: the visited set
    stops the walk instead of recursing forever.
    """
    source = Path(path)
    if not source.is_file():
        return []
    anchor = Path(root) if root is not None else repo_anchor(source)
    seen = {source.resolve()}
    out: List[Path] = [source]
    _walk_includes(source, include_tests=include_tests, anchor=anchor, seen=seen, out=out)
    return out


# ---------------------------------------------------------------------------
# `#[cfg(test)]` submodule detection
# ---------------------------------------------------------------------------

_CFG_TEST_MOD_RE = re.compile(
    r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]\s*(?:pub(?:\s*\([^)]*\))?\s+)?"
    r"mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*;"
)


@lru_cache(maxsize=None)
def _cfg_test_mod_names(key: str) -> frozenset[str]:
    """Names of `#[cfg(test)]` declared modules of one hub file.

    Reads the attribute span rather than one fixed spelling, so
    `#[cfg(test)] #[path = ".."] mod x;` and `#[cfg(all(test, ..))]` count too —
    a test module that leaked into a production scan is a false positive in
    every audit that reads it.
    """
    text = _read(Path(key))
    if not text:
        return frozenset()
    code = mask_non_code(text)
    names = set(_CFG_TEST_MOD_RE.findall(code))
    for start, end in _cfg_test_spans(code):
        names.update(re.findall(r"\bmod\s+([A-Za-z_][A-Za-z0-9_]*)\s*[;{]",
                                code[start:end]))
    return frozenset(names)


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
    test_mods = {"tests"}
    for inc in expand_rust_includes(h, include_tests=True):
        test_mods.update(_cfg_test_mod_names(str(inc.resolve())))
    first = rel.parts[0]
    first_stem = Path(first).stem if len(rel.parts) == 1 else first
    return first_stem in test_mods or "tests" in rel.parts


# ---------------------------------------------------------------------------
# Module expansion: `mod` tree + `include!` siblings
# ---------------------------------------------------------------------------


def expand_rust_module(
    path: Path | str, *, include_tests: bool = True, root: Path | str | None = None
) -> List[Path]:
    """Expand `foo.rs` to its whole logical module, deduplicated.

    Order is deterministic: the hub file first, then the files it `include!`s
    depth-first in source order, then `foo/**/*.rs` in sorted order (each with
    its own includes). Missing paths expand to `[]`.
    """
    p = Path(path)
    anchor = Path(root) if root is not None else repo_anchor(p)
    out: List[Path] = []
    seen: set[Path] = set()
    if p.suffix == ".rs" and p.is_file():
        seen.add(p.resolve())
        out.append(p)
        _walk_includes(p, include_tests=include_tests, anchor=anchor, seen=seen, out=out)
    directory = p.with_suffix("")
    if directory.is_dir():
        for child in sorted(directory.rglob("*.rs")):
            if not include_tests and is_test_submodule(child, p):
                continue
            if child.resolve() in seen:
                continue
            seen.add(child.resolve())
            out.append(child)
            _walk_includes(child, include_tests=include_tests, anchor=anchor,
                           seen=seen, out=out)
    return out


def rust_module_files(
    root: Path | str, relative: str, *, include_tests: bool = True
) -> List[Path]:
    """Expand a repo-relative module path against `root`."""
    return expand_rust_module(Path(root) / relative, include_tests=include_tests,
                              root=root)


def read_rust_module_text(path: Path | str, *, include_tests: bool = True) -> str:
    """Read an entire logical Rust module (`foo.rs` + includes + tree) as one string."""
    return "\n".join(
        _read(p) for p in expand_rust_module(path, include_tests=include_tests)
    )


def read_rust_module_segments(
    path: Path | str, *, include_tests: bool = True
) -> List[Tuple[Path, str]]:
    """Read `[(real_path, text)]` so callers preserve real `file:line` reporting."""
    return [
        (p, _read(p))
        for p in expand_rust_module(path, include_tests=include_tests)
    ]


def rust_module_sources(root: Path | str, relatives: Iterable[str]) -> Dict[str, str]:
    """Return `{relative: merged_text}` for each module path that resolves."""
    root_path = Path(root)
    out: Dict[str, str] = {}
    for rel in relatives:
        files = expand_rust_module(root_path / rel, root=root_path)
        if files:
            out[rel] = "\n".join(_read(p) for p in files)
    return out


def glob_rust_sources(root: Path | str, pattern: str) -> Dict[str, str]:
    """Expand `dir/*.rs` recursively to `dir/**/*.rs`, or a single module tree."""
    root_path = Path(root)
    if "*" not in pattern:
        return {
            p.relative_to(root_path).as_posix(): _read(p)
            for p in expand_rust_module(root_path / pattern, root=root_path)
        }
    base = Path(pattern.split("*", 1)[0])
    base_dir = root_path / base
    if not base_dir.is_dir():
        return {}
    return {
        p.relative_to(root_path).as_posix(): _read(p)
        for p in sorted(base_dir.rglob("*.rs"))
    }


# ---------------------------------------------------------------------------
# Hub mapping: `src/foo/bar.rs` -> `src/foo.rs`, `src/foo_bar.rs` -> `src/foo.rs`
# ---------------------------------------------------------------------------


def _src_split(relative: str) -> Optional[Tuple[Tuple[str, ...], Tuple[str, ...]]]:
    """`(head_parts, tail_parts)` around the nearest `src` component."""
    parts = Path(relative).parts
    if "src" not in parts:
        return None
    index = len(parts) - 1 - list(reversed(parts)).index("src")
    return parts[:index], parts[index + 1:]


@lru_cache(maxsize=None)
def _include_set(hub_key: str, include_tests: bool) -> frozenset[Path]:
    return frozenset(p.resolve() for p in
                     expand_rust_includes(Path(hub_key), include_tests=include_tests))


def include_group_hub(
    relative: str, *, root: Path | str | None = None, include_tests: bool = True
) -> Optional[str]:
    """The flat `include!` hub of `relative`, e.g. `src/live_mod_bridge_x.rs`.

    A hub is only accepted when it exists and its own `include!` graph really
    reaches the file, so `client-gpu/src/renderer_other.rs` is *not* pulled into
    `renderer.rs` just because the names share a prefix. Without `root` the
    include graph cannot be read and no flat sibling is claimed.
    """
    if root is None:
        return None
    split = _src_split(relative)
    if split is None:
        return None
    head, tail = split
    if not tail:
        return None
    stem = Path(tail[-1]).stem
    directory = Path(*head, "src", *tail[:-1]) if head else Path("src", *tail[:-1])
    pieces = stem.split("_")
    resolved_root = Path(root)
    for count in range(len(pieces) - 1, 0, -1):
        candidate = directory / ("_".join(pieces[:count]) + ".rs")
        hub = resolved_root / candidate
        if not hub.is_file():
            continue
        if (resolved_root / relative).resolve() in _include_set(str(hub.resolve()),
                                                               include_tests):
            return candidate.as_posix()
    return None


def module_hub_relative(
    relative: str, *, root: Path | str | None = None, include_tests: bool = True
) -> str:
    """Map a module member to its hub, else return `relative` unchanged.

    `crate/src/foo/bar.rs` -> `crate/src/foo.rs` when `foo.rs` is its `mod` hub;
    `src/foo_bar.rs` -> `src/foo.rs` when `foo.rs` `include!`s it (`root` given).
    """
    hub = include_group_hub(relative, root=root, include_tests=include_tests)
    if hub is not None:
        return hub
    p = Path(relative)
    parts = p.parts
    if "src" in parts:
        idx = len(parts) - 1 - list(reversed(parts)).index("src")
        # e.g. client-gpu/src/renderer/title_branding.rs -> client-gpu/src/renderer.rs
        if idx + 2 < len(parts):
            return Path(*parts[: idx + 2]).with_suffix(".rs").as_posix()
    return p.as_posix()


def module_hub_or_include_group(
    relative: str, *, root: Path | str | None = None, include_tests: bool = True
) -> str:
    """Hub of `relative`: `mod`-tree hub or flat `include!` hub, itself otherwise."""
    return module_hub_relative(relative, root=root, include_tests=include_tests)


def is_in_rust_module(
    relative: str, hub_relative: str, *, root: Path | str | None = None,
    include_tests: bool = True
) -> bool:
    """True if `relative` is `hub_relative`, under its `mod` dir, or its include sibling."""
    rel = Path(relative).as_posix()
    hub = Path(hub_relative).as_posix()
    if rel == hub:
        return True
    prefix = hub[:-3] + "/" if hub.endswith(".rs") else hub + "/"
    if rel.startswith(prefix):
        return True
    return include_group_hub(rel, root=root, include_tests=include_tests) == hub


if __name__ == "__main__":
    repo = Path(__file__).resolve().parent.parent

    files = expand_rust_module(repo / "client-gpu/src/renderer.rs")
    assert any(p.name == "renderer.rs" for p in files), files
    assert any(p.name == "title_branding.rs" for p in files), files
    renderer_count = len(files)
    assert module_hub_relative("client-gpu/src/renderer/title_branding.rs") == \
        "client-gpu/src/renderer.rs"
    assert module_hub_relative("client-gpu/src/renderer.rs") == "client-gpu/src/renderer.rs"
    assert is_in_rust_module("client-gpu/src/renderer/title_branding.rs",
                             "client-gpu/src/renderer.rs")
    assert not is_in_rust_module("client-gpu/src/renderer_other.rs",
                                 "client-gpu/src/renderer.rs", root=repo)

    # A flat `include!` sibling set expands as one module.
    play = expand_rust_module(repo / "src/play_protocol.rs")
    names = {p.name for p in play}
    for sibling in ("play_protocol_session.rs", "play_protocol_movement.rs",
                    "play_protocol_world.rs", "play_protocol_inventory.rs",
                    "play_protocol_combat.rs", "play_protocol_chat_client.rs",
                    "play_protocol_channels.rs"):
        assert sibling in names, f"src/play_protocol.rs must expand {sibling}: {sorted(names)}"
    assert play[0].name == "play_protocol.rs", play
    assert len(names) == len(play), "include! expansion must deduplicate"
    assert include_group_hub("src/play_protocol_session.rs", root=repo) == \
        "src/play_protocol.rs"
    assert is_in_rust_module("src/play_protocol_session.rs", "src/play_protocol.rs",
                             root=repo)
    assert not is_in_rust_module("src/play_protocol_session.rs", "src/play_protocol.rs")
    # ... while a plain sibling name that is never include!d stays separate.
    assert include_group_hub("src/play_wire_roundtrip_tests.rs", root=repo) is None

    # `include_tests=False` drops `#[cfg(test)]` submodules and `#[cfg(test)]`
    # `include!` directives alike.
    main_all = {p.name for p in expand_rust_module(repo / "src/main.rs")}
    main_prod = {p.name for p in expand_rust_module(repo / "src/main.rs",
                                                    include_tests=False)}
    assert "perf_opt_tests.rs" in main_all, "cfg(test) include must load by default"
    assert "perf_opt_tests.rs" not in main_prod, "cfg(test) include must be skipped"
    assert "play_protocol_session.rs" in main_prod, "production include must stay"
    assert "live_mod_bridge.rs" in main_prod and "mod_offload_bridge.rs" in main_prod
    assert read_rust_module_text(repo / "src/main.rs", include_tests=False) != ""
    pp_inc = [p.name for p in expand_rust_includes(repo / "src/play_protocol.rs",
                                                   include_tests=False)]
    assert pp_inc[0] == "play_protocol.rs" and "play_protocol_movement.rs" in pp_inc, \
        "hub first, followed by included siblings in source order"
    segments = read_rust_module_segments(repo / "src/play_protocol.rs")
    assert all(path.is_file() and text for path, text in segments), \
        "segments must name real files so file:line reporting stays honest"

    test_submodules = {p.name for p in expand_rust_module(repo / "src/play_protocol.rs")}
    production = {p.name for p in expand_rust_module(repo / "src/play_protocol.rs",
                                                     include_tests=False)}
    assert "chunk_delivery_admission_tests.rs" in test_submodules
    assert "chunk_delivery_admission_tests.rs" not in production, \
        "#[cfg(test)] #[path] mod must be treated as a test submodule"

    # Synthetic cyclic and comment/string-masked includes terminate without
    # recursing forever and without claiming commented-out code.
    import tempfile
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / "Cargo.toml").write_text("[workspace]\n", encoding="utf-8")
        src = root / "src"
        src.mkdir()
        (src / "hub.rs").write_text(
            '// include!("commented.rs");\n'
            'const NOTE: &str = "include!(\\"in_string.rs\\")";\n'
            '/* include!("blocked.rs"); */\n'
            'include!("a.rs");\n', encoding="utf-8")
        (src / "a.rs").write_text('include!("hub.rs");\n', encoding="utf-8")
        (src / "commented.rs").write_text("fn commented() {}\n", encoding="utf-8")
        (src / "in_string.rs").write_text("fn in_string() {}\n", encoding="utf-8")
        (src / "blocked.rs").write_text("fn blocked() {}\n", encoding="utf-8")
        cyclic = expand_rust_module(src / "hub.rs")
        assert [p.name for p in cyclic] == ["hub.rs", "a.rs"], cyclic
        (src / "escaped.rs").write_text('include!("../../outside.rs");\n',
                                        encoding="utf-8")
        try:
            expand_rust_module(src / "escaped.rs")
        except ValueError:
            pass
        else:
            raise AssertionError("include! escaping the repo root must be rejected")

    print(f"rust_module_files.py self-test OK (renderer tree = {renderer_count} files, "
          f"play_protocol module = {len(play)} files, main.rs = {len(main_prod)} files)")
