#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Guard generic Rust against mod-ID literals and hand-written vanilla data tables.

Usage: python3 tools/hardcode_guard_audit.py [--root DIR] [--json] [--update-baseline]
Exit: 0 pass, 1 regression, 2 invalid input or unreadable baseline/source.
The baseline is a per-file ceiling; updates may lower ceilings but never raise them.
"""

import argparse
import json
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
BASELINE = Path('audit/hardcode_guard_baseline.json')
NAMESPACES = ('create', 'farmersdelight', 'iceandfire', 'twilightforest', 'botania',
              'ars_nouveau', 'mekanism', 'appliedenergistics2', 'ae2',
              'biomesoplenty', 'thermal', 'aether', 'immersive_portals')
RAW = re.compile(r'(?:b)?r(#+)?"')
CHAR = re.compile(r"'(?:\\.|[^'\\\n])'")
MOD_ID = re.compile(r'(?<![\w])(?:' + '|'.join(NAMESPACES) + r'):', re.I)
SUFFIX = re.compile(r'\.starts_with\s*\(\s*"minecraft:"\s*\).*?\.ends_with\s*\(', re.S)
FORMAT = r'format!\s*\(\s*"minecraft:\{[^"\n]*"\s*(?:,\s*[^()]*)?\)'
FORCED = re.compile(r'(?:' + FORMAT + r'\s*(?:==|!=)|(?:==|!=)\s*' + FORMAT
                    + r'|\.contains\s*\(\s*' + FORMAT + r')')
HINT = 'Use registry facts, #tags, or texture/property derivation instead of hardcoding mod IDs'
# A run of adjacent string literals split only by punctuation is a table; when
# four or more of them are vanilla content identifiers, the table is hand-written
# content no matter what it is assigned to.
VOCABULARY = Path('assets/vanilla_graphics_facts_1211.json')
TABLE_MIN = 4
TABLE_HINT = ('Load assets/vanilla_graphics_facts_1211.json (or the registry it '
              'mirrors) instead of a literal table of vanilla identifiers')
# The whole block/item/biome registry, not just the dye and effect names the graphics
# artifact mirrors: a table of eight or more distinct registry ids is a copy of loaded
# data, whatever it is assigned to. Every source is optional, so a clean-room checkout
# that carries no game data disables the rule instead of failing it.
BLOCKS_ASSET = Path('assets/blocks_1211.json')
BIOME_ASSET = Path('datapacks/vanilla/data/minecraft/worldgen/biome')
REGISTRY_MIN = 8
REGISTRY_HINT = ('Read the ids from the vanilla registry assets (assets/blocks_1211.json, '
                 'assets/vanilla_graphics_facts_1211.json, the biome datapack) instead of a '
                 'literal table of vanilla block, item or biome names')
# A catalogue of asset paths is the same class of debt as a table of block ids: the
# client already carries the loaded pack and the vanilla asset index, so a literal list
# of texture locations is a second copy of data the jar defines. The rule reads no
# artifact - it is a pure shape check - so unlike the vocabulary rules it cannot be
# disabled by a checkout that carries no game data.
TEXTURE_KINDS = ('models/armor', 'entity', 'block', 'item', 'gui', 'particle',
                 'painting', 'map', 'misc')
# One literal path. The per-character lookahead refuses a second `textures/` or a second
# extension inside one match, so two finished paths that sit in adjacent literals
# (`.../wood.png`, `assets/...`) can never fuse into a bogus third path.
TEXTURE_PATH = re.compile(r'textures/(?:' + '|'.join(TEXTURE_KINDS) + r')/'
                          r'(?:(?!textures/|\.png|\.tga)[\w./-])+\.(?:png|tga)')
TEXTURE_MIN = 4
# Longest path either side of a literal boundary that a split can straddle.
TEXTURE_WINDOW = 128
TEXTURE_HINT = ('Resolve the texture through the loaded resource pack or the vanilla '
                'asset index instead of a literal table of textures/... paths')
# `gen_vanilla_data.sh` output and other checked-in generators are not hand-written
# content, so the registry rule reads them as data rather than as a table to fix.
GENERATED = re.compile(r'(?:@generated|auto-?generated|\bdo not edit\b)', re.I)
GENERATED_HEAD = 4096
PLAIN = re.compile(r'"(?P<value>[^"\\]*)"$')
GAP = re.compile(r'[\s,;:()\[\]{}|=>&+\-*/%^~?#.\d]*$')
CLIENTS = 'client-*/src'


def blank(text):
    return ''.join('\n' if c == '\n' else ' ' for c in text)


def lex(text):
    """Return comment-masked source and literal spans, preserving offsets/newlines.

    Supports nested block comments, escaped strings, raw strings and byte strings.
    Character literals are skipped without mistaking Rust lifetimes for quotes.
    """
    chars = list(text)
    literals = []
    i = 0
    while i < len(text):
        start = i
        if text.startswith('//', i):
            end = text.find('\n', i)
            i = len(text) if end < 0 else end
            chars[start:i] = blank(text[start:i])
            continue
        if text.startswith('/*', i):
            depth = 1
            i += 2
            while i < len(text) and depth:
                if text.startswith('/*', i):
                    depth += 1
                    i += 2
                elif text.startswith('*/', i):
                    depth -= 1
                    i += 2
                else:
                    i += 1
            chars[start:i] = blank(text[start:i])
            continue
        raw = RAW.match(text, i) if (i == 0 or not (text[i-1].isalnum() or text[i-1] == '_')) else None
        if raw:
            hashes = raw.group(1) or ''
            i += len(raw.group())
            close = text.find('"' + hashes, i)
            i = len(text) if close < 0 else close + 1 + len(hashes)
            literals.append((start, i, text[start:i]))
            continue
        prefix = 1 if text.startswith('b"', i) and (i == 0 or not text[i-1].isalnum()) else 0
        if text[i] == '"' or prefix:
            i += 1 + prefix
            while i < len(text):
                if text[i] == '\\':
                    i += 2
                elif text[i] == '"':
                    i += 1
                    break
                else:
                    i += 1
            literals.append((start, i, text[start:i]))
            continue
        if text[i] == "'" and (i + 2 < len(text)):
            match = CHAR.match(text, i)
            if match:
                i += len(match.group())
                chars[start:i] = blank(text[start:i])
                continue
        i += 1
    return ''.join(chars), literals


def production(text):
    """Mask test-only modules and functions, including nested braces."""
    source, literals = lex(text)
    syntax = list(source)
    for start, end, _ in literals:
        syntax[start:end] = blank(source[start:end])
    syntax = ''.join(syntax)
    removed = []
    cfg = re.compile(r'#\s*\[\s*cfg\s*\(\s*(test|all\s*\([^()]*\))\s*\)\s*\]')
    module = re.compile(r'\s*(?:#\s*\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*\{')
    test_fn = re.compile(r'#\s*\[\s*test\s*\]\s*(?:#\s*\[[^\]]*\]\s*)*'
                         r'(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:unsafe\s+)?'
                         r'fn\s+\w+\s*\([^{};]*\)[^{;]*\{')
    blocks = []
    for match in cfg.finditer(syntax):
        condition = match.group(1)
        if condition != 'test' and not re.search(r'(?:^|,)\s*test\s*(?=,|$)',
                                                   condition[condition.index('(') + 1:-1]):
            continue
        body = module.match(syntax, match.end())
        if body:
            blocks.append((match.start(), body.end()))
    blocks.extend((match.start(), match.end()) for match in test_fn.finditer(syntax))
    for start, body_end in sorted(blocks):
        if any(a <= start < b for a, b in removed):
            continue
        depth = 1
        end = body_end
        while end < len(syntax) and depth:
            if syntax[end] == '{':
                depth += 1
            elif syntax[end] == '}':
                depth -= 1
            end += 1
        removed.append((start, end))
    visible = list(source)
    for start, end in removed:
        visible[start:end] = blank(source[start:end])
    return ''.join(visible), [(a, b, s) for a, b, s in literals
                             if not any(start <= a < end for start, end in removed)]


def paths(root, directories):
    # rglob, not glob: module files nested under src/ (e.g. proto/src/resolver/
    # dns.rs) and src/bin entry points are production code too. The old
    # non-recursive glob silently skipped every one of them.
    for directory in directories:
        base = root / directory
        if not base.is_dir():
            continue
        yield from sorted(base.rglob('*.rs'))


def client_prefixes(root):
    """`client-*/src/` prefixes, discovered so a new client crate is covered on arrival."""
    return tuple(sorted(path.relative_to(root).as_posix() + '/'
                        for path in root.glob(CLIENTS) if path.is_dir()))


GENERIC_FILES = (
    'client-port/src/dynamic_light_resolver.rs',
    'client-port/src/builtin_shadow_wgsl.rs',
    'server-files/src/directional_shadow.rs',
    'server-files/src/mods_dir.rs',
    'mod-adapter-core/src/colossal_and_forge.rs',
    'mod-adapter-core/src/capability_bus.rs',
    'mod-adapter-core/src/unified_tags.rs',
    'proto/src/seamless_portal.rs',
)
# First-party engine surfaces where a third-party `namespace:` literal is
# never legitimate: protocol codecs, the client kernel, save/store, the wasm
# runtime and the mod-offload engine must stay namespace-agnostic. Adapter
# crates (create-adapter, client-ui's recipe browser) legitimately name the
# mods they adapt and are deliberately outside this zero-tolerance set.
GENERIC_PREFIXES = (
    'mod-offload/src/',
    'proto/src/',
    'client-kernel/src/',
    'wasm-mod-runtime/src/',
    'core/src/',
    'state-store/src/',
)
# Directory prefixes whose production code is scanned for both mod-ID
# literals and vanilla-only namespace suffix traps.
SCANNED_PREFIXES = (
    'src/', 'worldgen/src/', 'client-port/src/', 'client-gpu/src/', 'client-app/src/',
    'mod-adapter-core/src/',
)
TRAP_PREFIXES = SCANNED_PREFIXES + GENERIC_PREFIXES


def generic(path):
    return path in GENERIC_FILES or path.startswith(GENERIC_PREFIXES)


def vanilla_vocabulary(root):
    """Content identifiers the generated graphics facts already carry.

    The guard reads its vocabulary from the artifact instead of keeping a list of
    its own, so a new vanilla effect or dye cannot silently fall outside the
    rule. A present-but-malformed artifact fails closed; an absent one disables
    the rule and is reported as `vocabulary: "absent"`.
    """
    path = root / VOCABULARY
    if not path.is_file():
        return None
    try:
        facts = json.loads(path.read_text(encoding='utf-8'))
        words = {entry['id'] for entry in facts['mob_effects']['entries']}
        words |= set(facts['dyes']['order'])
    except (KeyError, TypeError, AttributeError, json.JSONDecodeError) as error:
        raise ValueError(f'{VOCABULARY} has no usable vocabulary: {error}') from None
    return {word for word in words if isinstance(word, str) and word}


def read_json(path, source):
    try:
        return json.loads(path.read_text(encoding='utf-8'))
    except json.JSONDecodeError as error:
        raise ValueError(f'{source} is not valid JSON: {error}') from None


def registry_ids(raw, source, field):
    """The bare names of one artifact list; a present artifact of a wrong shape fails closed."""
    if not isinstance(raw, list):
        raise ValueError(f'{source} does not carry a list of registry ids')
    names = set()
    for entry in raw:
        value = entry.get(field) if isinstance(entry, dict) else entry
        if not isinstance(value, str) or not value:
            raise ValueError(f'{source} carries a {field} entry that is not a registry name')
        bare = value.split(':', 1)[-1]
        if bare:
            names.add(bare)
    return names


def registry_vocabulary(root):
    """Vanilla block/item/biome names read from the repository's pinned artifacts.

    Returns `(names, families)`: the bare ids, and how many distinct names each source
    family contributed. Every family is optional, so a clean-room checkout that carries no
    game data keeps the rule disabled (`names is None`) instead of reporting a vocabulary
    it never read. A source that is present but malformed fails closed, so a truncated or
    hand-edited artifact cannot silently shrink the vocabulary it is supposed to define.
    """
    groups = {}

    def add(family, values):
        if values:
            groups.setdefault(family, set()).update(values)

    blocks = root / BLOCKS_ASSET
    if blocks.is_file():
        add('blocks', registry_ids(read_json(blocks, BLOCKS_ASSET.as_posix()),
                                   BLOCKS_ASSET.as_posix(), 'name'))
    facts = root / VOCABULARY
    if facts.is_file():
        data = read_json(facts, VOCABULARY.as_posix())
        if not isinstance(data, dict):
            raise ValueError(f'{VOCABULARY.as_posix()} is not a facts object')
        use = data.get('item_use')
        if use is not None:
            entries = use.get('entries') if isinstance(use, dict) else use
            add('items', registry_ids(entries, f'{VOCABULARY.as_posix()}:item_use', 'id'))
        providers = data.get('block_tint_providers')
        if providers is not None:
            if not isinstance(providers, list):
                raise ValueError(f'{VOCABULARY.as_posix()}:block_tint_providers is not a list')
            tinted = set()
            for row in providers:
                tinted |= registry_ids(row.get('blocks') if isinstance(row, dict) else None,
                                       f'{VOCABULARY.as_posix()}:block_tint_providers', 'blocks')
            add('blocks', tinted)
    biomes = root / BIOME_ASSET
    if biomes.is_dir():
        add('biomes', {path.stem for path in biomes.glob('*.json')})
    names = set().union(*groups.values()) if groups else set()
    return (names or None), {family: len(values) for family, values in sorted(groups.items())}


def literal_chunks(visible, literals):
    """Runs of literals separated only by punctuation: one table, not separate statements."""
    chunks = []
    run = []
    for start, end, literal in literals:
        if run and not GAP.match(visible[run[-1][1]:start]):
            chunks.append(run)
            run = []
        run.append((start, end, literal))
    if run:
        chunks.append(run)
    return chunks


def plain_value(literal):
    """The value of an escape-free string literal, or None for any other literal shape."""
    match = PLAIN.match(literal)
    return match.group('value') if match else None


def literal_tables(visible, literals, vocabulary):
    """[(offset, matched values)] for runs of adjacent vanilla identifier literals."""
    tables = []
    for chunk in literal_chunks(visible, literals):
        if len(chunk) < TABLE_MIN:
            continue
        hits = []
        for _, _, literal in chunk:
            value = plain_value(literal)
            if value in vocabulary:
                hits.append(value)
        if len(hits) >= TABLE_MIN:
            tables.append((chunk[0][0], hits))
    return tables


def registry_tables(visible, literals, names):
    """[(offset, matched values)] for runs carrying >= REGISTRY_MIN distinct registry ids.

    The run counts distinct ids, not literals: a table of the same eight names repeated
    four times is still one table of loaded data, and a `match` on ten block names is as
    much of a copy as a `const` slice. Namespaced and bare spellings both count, because
    the registries themselves are namespaced while the tables usually are not.
    """
    tables = []
    for chunk in literal_chunks(visible, literals):
        hits = []
        for _, _, literal in chunk:
            value = plain_value(literal)
            if value is not None and (value in names or value.split(':', 1)[-1] in names):
                hits.append(value)
        if len(set(hits)) >= REGISTRY_MIN:
            tables.append((chunk[0][0], hits))
    return tables


def spanning_paths(head, tail):
    """Texture paths stitched across one literal boundary.

    `concat!` inlines its arguments, so a path may be spelled in two pieces
    (`"...textures/"` + `"entity/spider/cave_spider.png"`). A match counts only when it
    starts before the boundary and ends after it: a path completed on either side is
    already found by the per-literal scan.
    """
    window = head[-TEXTURE_WINDOW:] + tail[:TEXTURE_WINDOW]
    boundary = min(len(head), TEXTURE_WINDOW)
    return [match.group() for match in TEXTURE_PATH.finditer(window)
            if match.start() < boundary < match.end()]


def texture_tables(visible, literals):
    """[(offset, distinct paths)] for runs enumerating >= TEXTURE_MIN vanilla texture paths.

    Counted per table and per distinct path: the same eight sprites listed twice are one
    table, and three one-off paths in three statements are not a table at all. Literal
    boundaries are checked for completions rather than concatenated whole, because
    joining finished paths would fuse `a.png` with the next `assets/...` into one path.
    """
    tables = []
    for chunk in literal_chunks(visible, literals):
        values = [plain_value(literal) for _, _, literal in chunk]
        found = set()
        for index, value in enumerate(values):
            if value is None:
                continue
            found.update(TEXTURE_PATH.findall(value))
            following = values[index + 1] if index + 1 < len(values) else None
            if following is not None:
                found.update(spanning_paths(value, following))
        if len(found) >= TEXTURE_MIN:
            tables.append((chunk[0][0], sorted(found)))
    return tables


def audit(root, baseline, trap_baseline=None, table_baseline=None,
          registry_baseline=None, texture_baseline=None, bootstrap=False):
    from rust_module_files import module_hub_relative

    trap_baseline = trap_baseline or {}
    table_baseline = table_baseline or {}
    registry_baseline = registry_baseline or {}
    texture_baseline = texture_baseline or {}
    vocabulary = vanilla_vocabulary(root)
    names, families = registry_vocabulary(root)
    clients = client_prefixes(root)
    dirs = tuple(dict.fromkeys((
        'src', 'worldgen/src', 'client-port/src', 'client-gpu/src', 'client-app/src',
        'mod-adapter-core/src', 'mod-offload/src', 'server-files/src', 'proto/src',
        'client-kernel/src', 'wasm-mod-runtime/src', 'core/src', 'command/src', 'state-store/src',
        *(prefix.rstrip('/') for prefix in clients))))
    spread_dirs = ('src/', 'worldgen/src/', 'client-port/src/', 'client-gpu/src/', 'client-app/src/')
    registry_dirs = ('src/', 'worldgen/src/') + clients
    # Texture paths are loaded by the client, so the rule reads the client crates and
    # the server's own `src/` and extracted worldgen crate; `*_tests.rs` and
    # `#[cfg(test)]` fixtures stay out.
    texture_dirs = ('src/', 'worldgen/src/') + clients
    # The mod adapters exist to name the mods they adapt. The exemption follows
    # the file's hub, so splitting `live_mod_bridge.rs` into flat
    # `live_mod_bridge_*.rs` `include!` siblings (or into a `foo/` module tree)
    # keeps them exempt instead of failing the spread ratchet on the mod ids
    # they translate.
    exempt_mod_id_hubs = ('src/live_mod_bridge.rs', 'src/live_mod_bridge/mod_offload_bridge.rs')
    findings = []
    counts = {}
    trap_counts = {}
    table_counts = {}
    registry_counts = {}
    texture_counts = {}
    improvements = []
    scanned = 0
    for file in paths(root, dirs):
        path = file.relative_to(root).as_posix()
        # Crates outside SCANNED_PREFIXES/GENERIC_PREFIXES (client-ui's mod
        # catalogs, the create-adapter) legitimately name the mods they adapt, but
        # their vanilla ids are still hand-written content: the registry rule reads
        # every client crate, the mod-id rules read only the engine surfaces.
        in_tests = path.endswith('_tests.rs')
        text = file.read_text(encoding='utf-8')
        generated = GENERATED.search(text[:GENERATED_HEAD]) is not None
        standards = generic(path) or path.startswith(SCANNED_PREFIXES)
        tables_scan = vocabulary is not None and path.startswith(spread_dirs) and not in_tests
        registry_scan = (names is not None and path.startswith(registry_dirs)
                         and not in_tests and not generated)
        texture_scan = (path.startswith(texture_dirs) and not in_tests and not generated)
        if not (standards or tables_scan or registry_scan or texture_scan):
            continue
        scanned += 1
        visible, literals = production(text)
        occurrences = []
        if standards:
            for offset, _, literal in literals:
                for match in MOD_ID.finditer(literal):
                    line = text.count('\n', 0, offset + match.start()) + 1
                    occurrences.append((line, literal))
                    if generic(path):
                        findings.append(dict(rule='zero_mod_id_in_generic_engine', file=path,
                                             line=line, literal=literal, hint=HINT))
        if (standards and path.startswith(spread_dirs) and not in_tests
                and module_hub_relative(path, root=root) not in exempt_mod_id_hubs):
            counts[path] = len(occurrences)
            limit = baseline.get(path, 0)
            if len(occurrences) > limit and not bootstrap:
                for line, literal in occurrences[limit:]:
                    findings.append(dict(rule='mod_namespace_spread_ratchet', file=path,
                                         line=line, literal=literal, hint=HINT))
            elif len(occurrences) < limit:
                improvements.append(dict(file=path, current=len(occurrences), baseline=limit))
        if tables_scan:
            tables = literal_tables(visible, literals, vocabulary)
            table_counts[path] = len(tables)
            limit = table_baseline.get(path, 0)
            if len(tables) > limit and not bootstrap:
                for offset, hits in tables[limit:]:
                    line = text.count('\n', 0, offset) + 1
                    findings.append(dict(rule='vanilla_identifier_table', file=path,
                                         line=line, literal=', '.join(hits[:4]),
                                         hint=TABLE_HINT))
            elif len(tables) < limit:
                improvements.append(dict(file=path, current=len(tables), baseline=limit,
                                         rule='vanilla_identifier_table'))
        if registry_scan:
            registry_tables_found = registry_tables(visible, literals, names)
            registry_counts[path] = len(registry_tables_found)
            limit = registry_baseline.get(path, 0)
            if len(registry_tables_found) > limit and not bootstrap:
                for offset, hits in registry_tables_found[limit:]:
                    line = text.count('\n', 0, offset) + 1
                    findings.append(dict(rule='vanilla_registry_tables', file=path, line=line,
                                         literal=', '.join(hits[:4]), hint=REGISTRY_HINT))
            elif len(registry_tables_found) < limit:
                improvements.append(dict(file=path, current=len(registry_tables_found),
                                         baseline=limit, rule='vanilla_registry_tables'))
        if texture_scan:
            texture_tables_found = texture_tables(visible, literals)
            texture_counts[path] = len(texture_tables_found)
            limit = texture_baseline.get(path, 0)
            if len(texture_tables_found) > limit and not bootstrap:
                for offset, hits in texture_tables_found[limit:]:
                    line = text.count('\n', 0, offset) + 1
                    findings.append(dict(rule='vanilla_texture_path_tables', file=path,
                                         line=line, literal=', '.join(hits[:4]),
                                         hint=TEXTURE_HINT))
            elif len(texture_tables_found) < limit:
                improvements.append(dict(file=path, current=len(texture_tables_found),
                                         baseline=limit,
                                         rule='vanilla_texture_path_tables'))
        if path.startswith(TRAP_PREFIXES):
            traps = []
            if not path.endswith('_tests.rs'):
                for line_no, line in enumerate(visible.splitlines(), 1):
                    # Within one expression/line; comments and tests already blanked.
                    if SUFFIX.search(line) or FORCED.search(line):
                        traps.append((line_no, line.strip()))
            trap_counts[path] = len(traps)
            limit = trap_baseline.get(path, 0)
            if len(traps) > limit and not bootstrap:
                for line_no, literal in traps[limit:]:
                    findings.append(dict(rule='vanilla_only_namespace_suffix_trap',
                                         file=path, line=line_no, literal=literal,
                                         hint='Compare namespaced registry facts or #tags, not forced minecraft: names'))
            elif len(traps) < limit:
                improvements.append(dict(file=path, current=len(traps), baseline=limit,
                                         rule='vanilla_only_namespace_suffix_trap'))
    # A ceiling for a rule that could not read its vocabulary measures nothing, so
    # those rules report no DOWN lines instead of claiming debt was removed.
    for path, limit in trap_baseline.items():
        if path not in trap_counts and limit:
            improvements.append(dict(file=path, current=0, baseline=limit,
                                     rule='vanilla_only_namespace_suffix_trap'))
    if vocabulary is not None:
        for path, limit in table_baseline.items():
            if path not in table_counts and limit:
                improvements.append(dict(file=path, current=0, baseline=limit,
                                         rule='vanilla_identifier_table'))
    if names is not None:
        for path, limit in registry_baseline.items():
            if path not in registry_counts and limit:
                improvements.append(dict(file=path, current=0, baseline=limit,
                                         rule='vanilla_registry_tables'))
    for path, limit in texture_baseline.items():
        if path not in texture_counts and limit:
            improvements.append(dict(file=path, current=0, baseline=limit,
                                     rule='vanilla_texture_path_tables'))
    for path, limit in baseline.items():
        if path not in counts and limit:
            improvements.append(dict(file=path, current=0, baseline=limit))
    findings.sort(key=lambda f: (f['file'], f['line'], f['rule']))
    return dict(ok=not findings, files_scanned=scanned, findings=findings,
                improvements=improvements, counts={p: n for p, n in sorted(counts.items()) if n},
                namespace_traps={p: n for p, n in sorted(trap_counts.items()) if n},
                vanilla_tables={p: n for p, n in sorted(table_counts.items()) if n},
                vanilla_registry_tables={p: n for p, n in sorted(registry_counts.items()) if n},
                vanilla_texture_path_tables={p: n for p, n in sorted(texture_counts.items())
                                             if n},
                registry='absent' if names is None else dict(words=len(names), families=families),
                vocabulary='absent' if vocabulary is None else len(vocabulary))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--root', type=Path, default=ROOT)
    parser.add_argument('--update-baseline', action='store_true')
    parser.add_argument('--json', action='store_true')
    args = parser.parse_args(argv)
    root = args.root.resolve()
    baseline_path = root / BASELINE
    try:
        if not root.is_dir() or not (root / 'src').is_dir():
            raise ValueError('root must contain a src/ directory')
        if baseline_path.exists():
            data = json.loads(baseline_path.read_text(encoding='utf-8'))
            baseline = data['counts']
            traps = data['namespace_traps']
            tables = data.get('vanilla_tables', {})
            registry = data.get('vanilla_registry_tables', {})
            textures = data.get('vanilla_texture_path_tables', {})
            if any(not isinstance(table, dict) or any(not isinstance(k, str) or
                    type(v) is not int or v < 0 for k, v in table.items())
                   for table in (baseline, traps, tables, registry, textures)):
                raise ValueError('baseline counts must be nonnegative integers by file')
        elif args.update_baseline:
            baseline = {}
            traps = {}
            tables = {}
            registry = {}
            textures = {}
        else:
            raise ValueError(f'missing baseline: {baseline_path}')
        report = audit(root, baseline, traps, tables, registry, textures,
                       bootstrap=not baseline_path.exists())
        # A baseline update is a ratchet. With the vocabulary absent every
        # `vanilla_tables` ceiling measures 0, so an update would write 0 for
        # every file and the rule would stay off after the artifact comes back:
        # the disabled state would become the recorded contract.
        if args.update_baseline and report['vocabulary'] == 'absent':
            raise ValueError(
                f'refusing to update the baseline while {VOCABULARY} is absent: the '
                'vanilla_identifier_table ceilings would all ratchet to 0. Verify the '
                'artifact with tools/vanilla_graphics_facts_gate.py first')
        if args.update_baseline and report['registry'] == 'absent' and registry:
            # Only recorded ceilings are at risk: a missing section is written empty,
            # which fails loudly the moment the data comes back.
            raise ValueError(
                'refusing to update the baseline while no vanilla registry artifact is '
                f'readable ({BLOCKS_ASSET}, {VOCABULARY}, {BIOME_ASSET}): the recorded '
                'vanilla_registry_tables ceilings would all ratchet to 0. Regenerate the '
                'game data with tools/vanilla_data/gen_vanilla_data.sh first')
        # A baseline that predates a rule may be seeded with it; every other
        # ceiling still only moves down.
        seeding = baseline_path.exists() and not {'vanilla_tables', 'vanilla_registry_tables',
                                                 'vanilla_texture_path_tables'} <= set(data)
        if args.update_baseline and (report['ok'] or seeding):
            baseline_path.parent.mkdir(parents=True, exist_ok=True)
            if report['ok']:
                # Existing ceilings may only be lowered, never raised.
                new = {p: min(n, baseline.get(p, n)) for p, n in report['counts'].items()}
                new_traps = {p: min(n, traps.get(p, n))
                             for p, n in report['namespace_traps'].items()}
            else:
                # Seeding a rule must not touch the ceilings it found already
                # failing; those stay exactly as the human set them.
                new, new_traps = baseline, traps
            new_tables = {p: min(n, tables.get(p, n))
                          for p, n in report['vanilla_tables'].items()}
            new_registry = {p: min(n, registry.get(p, n))
                            for p, n in report['vanilla_registry_tables'].items()}
            new_textures = {p: min(n, textures.get(p, n))
                            for p, n in report['vanilla_texture_path_tables'].items()}
            baseline_path.write_text(json.dumps({'counts': new, 'namespace_traps': new_traps,
                                                 'vanilla_tables': new_tables,
                                                 'vanilla_registry_tables': new_registry,
                                                 'vanilla_texture_path_tables': new_textures},
                                                indent=2, sort_keys=True) + '\n',
                                     encoding='utf-8')
            report['improvements'] = []
    except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError) as error:
        print(f'hardcode guard: {error}', file=sys.stderr)
        return 2
    if args.json:
        print(json.dumps(report, indent=2))
    else:
        state = ('ABSENT (vanilla_identifier_table disabled)'
                 if report['vocabulary'] == 'absent'
                 else f"{report['vocabulary']} words")
        registry = report['registry']
        registry_state = ('ABSENT (vanilla_registry_tables disabled)'
                          if registry == 'absent'
                          else '{} ids ({})'.format(
                              registry['words'],
                              ', '.join(f'{family} {count}'
                                        for family, count in registry['families'].items())))
        textures = report['vanilla_texture_path_tables']
        print(f"hardcode guard: {'PASS' if report['ok'] else 'FAIL'} "
              f"({report['files_scanned']} Rust files, "
              f"{len(report['findings'])} findings; vocabulary: {state}; "
              f"registry: {registry_state}; "
              f"texture-path tables: {sum(textures.values())} in {len(textures)} files)")
        if report['vocabulary'] == 'absent':
            print(f'  NOTE: {VOCABULARY} is absent, so the vanilla_identifier_table rule '
                  'cannot run on this tree.\n'
                  '    Verify it with python3 tools/vanilla_graphics_facts_gate.py; on a '
                  'machine with the pinned client jar that gate fails instead of passing here.')
        if registry == 'absent':
            print('  NOTE: {0}, {1} and {2} are all absent, so the vanilla_registry_tables '
                  'rule cannot run on this tree.\n'
                  '    Regenerate them with tools/vanilla_data/gen_vanilla_data.sh; '
                  'gen_vanilla_data.sh --verify checks a tree without the pinned jar.'
                  .format(BLOCKS_ASSET, VOCABULARY, BIOME_ASSET))
        for finding in report['findings']:
            print(f"  {finding['file']}:{finding['line']}: {finding['rule']}: {finding['literal']}\n    {finding['hint']}")
        for item in report['improvements']:
            print(f"  DOWN {item['file']}: {item['current']} < {item['baseline']}; tighten the baseline")
    return 0 if report['ok'] else 1


if __name__ == '__main__':
    sys.exit(main())
