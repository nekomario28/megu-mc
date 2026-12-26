# SPDX-License-Identifier: LGPL-3.0-or-later
"""Read Megu's side of a differential check out of its source contracts.

A corpus must never re-state Megu's facts as a literal list, because then the
corpus would only agree with itself. So the Megu half of every comparison is
parsed from the file that owns the fact:

  recipe serializers     `src/play_protocol.rs`, `src/datapack.rs`, `src/commands_core.rs`
  loot registry          `src/chest_loot.rs` (`condition_holds`, `apply_one_function`, `expand_entry`)
  objective criteria     `src/world_mechanisms.rs` (`ScoreboardCriteria::parse`, `STAT_CRITERIA_PREFIXES`)
  scoreboard document    `state-store/src/anvil_codecs/nbt.rs` (`ANVIL_SCOREBOARD_SLOTS`) and
                         `state-store/src/anvil_codecs/scoreboard.rs` (NBT accessor keys)
  DataVersion            `core/src/version.rs` (`META_V1_21_1.data_version`)
  biome visuals          `client-app/src/visual_facts.rs` (`parse_biome_visuals`)

Every reader takes an optional `root`, so a test can point one at a copy of the
tree and prove the comparison rejects a planted edit. Readers raise
`ContractError` when an anchor is missing: a renamed constant must break the
corpus loudly instead of turning the check into a silent pass.
"""

import re
from functools import cache
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

_STRING = re.compile(r'"((?:[^"\\]|\\.)*)"')
_ESCAPES = {"n": "\n", "r": "\r", "t": "\t", "0": "\0", "\\": "\\", '"': '"', "'": "'"}


class ContractError(Exception):
    """A Megu source anchor is missing or no longer has the expected shape."""


def _resolve(root, relative):
    base = Path(root) if root is not None else ROOT
    return base / relative


@cache
def _read(path):
    return Path(path).read_text(encoding="utf-8")


@cache
def _module_text(path):
    """`foo.rs` + `foo/**/*.rs` + `include!` siblings as one text, cached."""
    import sys

    tools_dir = str(Path(__file__).resolve().parents[1])
    if tools_dir not in sys.path:  # a corpus may be imported as `tools.parity_corpus`
        sys.path.insert(0, tools_dir)
    from rust_module_files import read_rust_module_text

    return read_rust_module_text(path, include_tests=False)


def source(relative, root=None):
    """One source file (or its whole logical Rust module), cached.

    `foo.rs` also stands for its `foo/**/*.rs` tree and its `include!` siblings,
    so a contract whose anchor moves into a split file keeps reading instead of
    raising `ContractError` on a file that no longer holds it.
    """
    path = _resolve(root, relative)
    if not path.is_file():
        raise ContractError(f"Megu source absent: {path}")
    if path.suffix == ".rs":
        return _module_text(path)
    return _read(str(path))


def unescape(raw):
    """Resolve the escapes a Rust string literal can carry."""
    out = []
    index = 0
    while index < len(raw):
        char = raw[index]
        if char != "\\":
            out.append(char)
            index += 1
            continue
        index += 1
        if index >= len(raw):
            break
        escape = raw[index]
        if escape == "u" and raw.startswith("{", index + 1):
            close = raw.find("}", index + 2)
            if close > 0:
                out.append(chr(int(raw[index + 2:close], 16)))
                index = close + 1
                continue
        out.append(_ESCAPES.get(escape, escape))
        index += 1
    return "".join(out)


def quoted(text):
    """Every `"..."` literal in `text`, escapes resolved."""
    return [unescape(match) for match in _STRING.findall(text)]


def block_body(relative, signature, root=None):
    """The `{ ... }` block that follows `signature`, brace-matched.

    Used instead of "read until the next `}` in column zero" so a signature can
    name an inner `match` (the recipe-type dispatch) as well as a whole
    function. Rust string literals, char literals and line comments are skipped
    while scanning, so a brace inside a format string cannot end the block early.
    """
    text = source(relative, root)
    start = text.find(signature)
    if start < 0:
        raise ContractError(f"{relative}: no block starting at {signature!r}")
    open_brace = text.find("{", start)
    if open_brace < 0:
        raise ContractError(f"{relative}: {signature!r} has no body")
    depth = 0
    index = open_brace
    while index < len(text):
        char = text[index]
        if char == '"':
            index += 1
            while index < len(text):
                if text[index] == "\\":
                    index += 2
                    continue
                if text[index] == '"':
                    break
                index += 1
        elif char == "/" and text.startswith("//", index):
            newline = text.find("\n", index)
            index = len(text) if newline < 0 else newline
        elif char == "'":
            # A char literal closes after one character (or one escape);
            # a lifetime such as `<'a>` does not, and carries no braces.
            if index + 2 < len(text) and text[index + 2] == "'":
                index += 2
            elif index + 3 < len(text) and text[index + 1] == "\\" and text[index + 3] == "'":
                index += 3
        elif char == "{":
            depth += 1
        elif char == "}":
            depth -= 1
            if depth == 0:
                return text[open_brace + 1:index]
        index += 1
    raise ContractError(f"{relative}: unterminated body for {signature!r}")


def match_arms(body, indent=None):
    """The string arms of a `match`, flattened across `|` alternatives.

    `indent` pins the arm indentation, which is what separates a function's own
    dispatch (8 spaces) from a nested `match` inside one of its arms: `set_name`
    matches `target` at 12 spaces and that is not a loot function name.
    """
    prefix = r"^" + (r" " * indent if indent is not None else r"\s+")
    pattern = prefix + r'((?:"[A-Za-z_0-9]+"\s*(?:\|\s*)?)+)\s*=>'
    names = []
    for match in re.finditer(pattern, body, re.MULTILINE):
        names.extend(quoted(match.group(1)))
    if not names:
        raise ContractError("no string match arms found")
    return names


def const_string_array(relative, name, root=None):
    """`const NAME: [&str; N] = [...]` / `&[&str] = &[...]` -> the literals, in order."""
    text = source(relative, root)
    match = re.search(
        r"const\s+" + re.escape(name) + r"\s*:\s*&?\[&str[^\]]*\]\s*=\s*&?\[(.*?)\];",
        text, re.DOTALL,
    )
    if not match:
        raise ContractError(f"{relative}: no `const {name}: [&str]` array")
    return quoted(match.group(1))


def const_int(relative, name, root=None):
    """`const NAME: usize = 19;` (any integer width)."""
    text = source(relative, root)
    match = re.search(
        r"const\s+" + re.escape(name) + r"\s*:\s*[iu](?:8|16|32|64|size)\s*=\s*(\d+)\s*;", text
    )
    if not match:
        raise ContractError(f"{relative}: no integer `const {name}`")
    return int(match.group(1))


def const_struct_int(relative, name, field, root=None):
    """`const NAME: Struct = Struct { field: 3955, .. };` -> that field."""
    text = source(relative, root)
    match = re.search(re.escape(name) + r"\s*:\s*\w+\s*=\s*\w+\s*\{(.*?)\};", text, re.DOTALL)
    if not match:
        raise ContractError(f"{relative}: no `{name}` struct literal")
    inner = re.search(re.escape(field) + r"\s*:\s*(\d+)", match.group(1))
    if not inner:
        raise ContractError(f"{relative}: `{name}` has no integer `{field}`")
    return int(inner.group(1))


def nbt_keys(relative, signatures, root=None):
    """The NBT keys a codec reads or writes, from its accessor call sites.

    `signatures` scopes the scan to the functions that own one document: an
    `anvil_io.rs` global scan would also pick up `level.dat`, entity and
    container keys, and a key from the wrong document cannot be evidence about
    this one. Only real NBT accessor shapes count, so a log message cannot
    masquerade as a key.
    """
    text = "".join(block_body(relative, signature, root) for signature in signatures)
    keys = set()
    for pattern in (
        r'\b(?:anvil_[a-z0-9_]+|get)\(\s*[^,()]{1,40}?,\s*"([A-Za-z_][A-Za-z0-9_.]*)"\s*\)',
        r'\.get\(\s*"([A-Za-z_][A-Za-z0-9_.]*)"\s*\)',
        r'\(\s*"([A-Za-z_]\w*)"\s*,\s*(?:anvil_|AnvilNbt::|CodecNbt::|codec_nbt_)',
        r'\(\s*"([A-Za-z_]\w*)"\s*,',
    ):
        keys.update(re.findall(pattern, text))
    if not keys:
        raise ContractError(f"{relative}: no NBT accessor keys found")
    return keys


def recipe_serializers(root=None):
    """Megu's supported recipe serializer names and prefix rules.

    Three owners, because vanilla's serializers are not one code path here:
    `RBS_SPECIAL_SERIALIZERS` lists the `crafting_special_*` ids, the cooking
    enum names its four kinds, and the datapack dispatch names stonecutting,
    smithing and decorated pot. The shaped/shapeless pair is detected by a
    substring test in `commands_core.rs`, so its literals come from there.
    """
    special = const_string_array("src/play_protocol.rs", "RBS_SPECIAL_SERIALIZERS", root)
    cooking = match_arms(block_body("src/datapack.rs", "fn from_recipe_type(", root))
    dispatched = match_arms(block_body("src/datapack.rs", "match rtype {", root))
    shaped = re.findall(r'\.contains\("(crafting_[a-z_]+)"\)', source("src/commands_core.rs", root))
    prefixes = re.findall(r'starts_with\("(crafting_special_)"\)', source("src/datapack.rs", root))
    if not special or not cooking or not shaped:
        raise ContractError("recipe serializer contract is missing a branch")
    if not prefixes:
        raise ContractError("src/datapack.rs: no `crafting_special_` prefix rule")
    names = set(special) | set(cooking) | set(dispatched) | set(shaped)
    names.add("crafting_decorated_pot")
    return frozenset(names), frozenset(prefixes)


def loot_registry(root=None):
    """Megu's loot condition / function / entry type registries.

    Entry-type dispatch lives in `expand_candidates` — the evaluator expands each
    entry to weighted leaf candidates — so that is the registry to read. The
    test-facing `expand_entry` wrapper only forwards to it.
    """
    def arms(signature):
        return frozenset(match_arms(block_body("src/chest_loot.rs", signature, root), indent=8))

    return (
        arms("fn condition_holds("),
        arms("fn apply_one_function("),
        arms("fn expand_candidates<'a>("),
    )


def criteria_core(root=None):
    """The bare criterion names `ScoreboardCriteria::parse` accepts."""
    body = block_body("src/world_mechanisms.rs", "fn parse(name: &str)", root)
    return frozenset(match_arms(body, indent=12))


def criteria_prefixes(root=None):
    """`STAT_CRITERIA_PREFIXES`: the stat registries that back a criterion."""
    return frozenset(const_string_array("src/world_mechanisms.rs", "STAT_CRITERIA_PREFIXES", root))


def display_slots(root=None):
    """`ANVIL_SCOREBOARD_SLOTS` and its declared count."""
    path = "state-store/src/anvil_codecs/nbt.rs"
    return (
        const_string_array(path, "ANVIL_SCOREBOARD_SLOTS", root),
        const_int(path, "ANVIL_SCOREBOARD_SLOT_COUNT", root),
    )


def scoreboard_keys(root=None):
    """The NBT keys Megu's `scoreboard.dat` codec reads and writes."""
    return nbt_keys(
        "state-store/src/anvil_codecs/scoreboard.rs",
        ("fn anvil_scoreboard_doc_from_nbt_core(", "fn anvil_scoreboard_nbt_from_doc_core("),
        root,
    )


def scoreboard_render_types(root=None):
    """The `RenderType` names Megu writes on an objective."""
    return frozenset(quoted(block_body("src/anvil_io.rs", "match objective.render_type {", root)))


def data_version(root=None):
    """`META_V1_21_1.data_version`, the 1.21.1 save-data version."""
    return const_struct_int("core/src/version.rs", "META_V1_21_1", "data_version", root)


def light_section_contract(root=None):
    """`DimId`'s three light-window expressions, whitespace-normalised.

    The light window is arithmetic, not data, so it is ported as code and the
    corpus can only check the expression itself: `sections = height / 16`,
    `light_sections = sections + 2` and `light_min_y = min_y - 16` are
    `LevelLightEngine.getSectionsCount()`, `getLightSectionCount()` and
    `getMinLightSection()`. A changed constant has to fail this, not pass it.
    """
    return {
        member: " ".join(block_body("worldgen/src/worldgen.rs", f"fn {member}(self)", root).split())
        for member in ("sections", "light_sections", "light_min_y")
    }


def biome_visual_keys(root=None):
    """The `effects`/climate keys Megu's biome-visual reader requires and options."""
    body = block_body("client-app/src/visual_facts.rs", "fn parse_biome_visuals(", root)
    required = re.findall(r'\b(?:signed|float|flag_field)\(entry,\s*"([a-z_]+)"\)', body)
    optional = re.findall(r'\boptional_signed\(entry,\s*"([a-z_]+)"\)', body)
    if not required:
        raise ContractError("visual_facts.rs: parse_biome_visuals has no required keys")
    return tuple(sorted(set(required))), tuple(sorted(set(optional)))


__all__ = [
    "ROOT",
    "ContractError",
    "biome_visual_keys",
    "block_body",
    "const_int",
    "const_string_array",
    "const_struct_int",
    "criteria_core",
    "criteria_prefixes",
    "data_version",
    "display_slots",
    "loot_registry",
    "match_arms",
    "nbt_keys",
    "quoted",
    "recipe_serializers",
    "scoreboard_keys",
    "source",
    "unescape",
]
