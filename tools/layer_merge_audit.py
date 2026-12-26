#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Keep the layer-merge write order of every asset/datapack stack reviewed.

Vanilla stacks resource packs and datapacks: for one id (`blockstates/poppy`,
`models/block/cross`, a sprite, an `.mcmeta` animation, a sound event, a lang
key, a registry entry, a tag file) the highest-priority layer supplies the
value. A merge site therefore makes two independent decisions — the *direction*
it walks the stack and the *admission rule* it uses — and only two of the four
combinations keep the high layer:

    low-to-high walk + last-write-wins   -> highest wins   (correct)
    high-to-low walk + first-write-wins  -> highest wins   (correct)
    low-to-high walk + first-write-wins  -> lowest wins    (defect)
    high-to-low walk + last-write-wins   -> lowest wins    (defect)

One shipped bug was exactly that: `VanillaBlockModelCatalog::new` walks the
layers highest-first (so the document budget cannot be consumed by the vanilla
layer) and admitted blockstates with `insert`, so the *lowest* layer's
blockstate won and a pack that restyled a flower through `blockstates/` was
silently ignored. Nothing in the tree named the merge, so nothing failed.

The behavioural half lives in `client-port/tests/layer_priority_tests.rs`: two
layers defining the same id, asserting the high layer's value, and the reversed
stack asserting the other value. This audit is the inventory around it. A `for`
loop over a layer-ish collection (`layers`, `packs`, `overlays`) that admits
entries into a map is a merge site, and every merge site must be declared:

  layer_merge_undeclared   a merge site that is not declared. Name it, state
                           its walk and admission, and add its two-layer
                           fixture to the nearest behavioural test.
  layer_merge_missing      a declared site that no longer exists: re-declare.
  layer_merge_shape_drift  the declared walk/admission no longer matches the
                           code: re-read the merge, re-declare, re-run the
                           fixture.
  layer_merge_lowest_wins  a declared site whose pair resolves to the lowest
                           layer. Only `KNOWN_LOWEST_WINS` may clear this, with
                           its reason, and every cleared entry is printed as a
                           WARNING each run so the debt is never silent.

`EXTRAS` declares sites the shape scan cannot infer — an index-range walk, a
chain over `mod_jars`, or a per-layer fold whose caller owns the order. Each is
existence-checked, so a rename or deletion still fails.

Not covered: a per-id merge that happens in a helper this scan cannot read (a
`HashMap::extend` over a parsed document, say). `SoundLibrary::merge_defs` is
that shape; the fixture tests own it, and it is listed in `EXTRAS`' notes.

Usage: python3 tools/layer_merge_audit.py [--root DIR] [--json]
Exit: 0 clean, 1 findings, 2 invalid input.
"""

import argparse
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from hardcode_guard_audit import blank, lex  # noqa: E402  (shared Rust lexer)

ROOT = Path(__file__).resolve().parents[1]
SKIPPED_DIRS = ('target', 'third_party', '.git')

FN = re.compile(r'\bfn\s+(\w+)\s*(?:<[^(){};]*>)?\s*\(')
LOOP = re.compile(r'for\s+(?:\([^)]*\)|[^;{}]+?)\s+in\b[^;{]*\{')
LAYERISH = re.compile(r'\b(?:layers|packs|overlays)\b')
ADMIT = re.compile(r'\.(?:insert|or_insert|extend)\s*\(')
FIRST_WIN = re.compile(r'\.or_insert\s*\(|contains_key\s*\(')
LAST_WIN = re.compile(r'\.(?:insert|extend)\s*\(')

HINT_UNDECLARED = (
    'Declare this merge site in tools/layer_merge_audit.py with its walk '
    '(low-to-high/high-to-low), its admission (last-wins/first-wins/delegated) '
    'and add a two-layer fixture to client-port/tests/layer_priority_tests.rs')
HINT_LOWEST = (
    'This walk/admission pair lets the LOWEST-priority layer win. Walk '
    'low-to-high with last-write-wins, or high-to-low with first-write-wins '
    '(an `or_insert`, or a `!map.contains_key(...)` select filter)')
HINT_DRIFT = (
    'The declared walk or admission no longer matches the code. Re-read the '
    'merge, re-declare the site, and re-run its two-layer fixture')
HINT_MISSING = (
    'The declared merge site no longer exists; re-declare it or drop the entry')

# (file, function): (walk, admission, resolution, note).
#   walk       'low-to-high' | 'high-to-low' — the order the stack is visited.
#   admission  'last-wins' | 'first-wins' | 'delegated' (the merge happens in a
#              helper this scan cannot see; the fixture test owns it).
#   resolution 'high' (the pair must keep the highest layer) | 'not-a-merge'
#              (the loop is a layer walk but not a priority merge).
SITES = {
    ('client-port/src/vanilla_block_models.rs', 'new'): (
        'high-to-low', 'first-wins', 'high',
        'blockstate admission: the first definition seen wins, which is the '
        'highest layer. Last-write-wins here was the shipped bug.'),
    ('client-port/src/asset_pipeline.rs', 'build'): (
        'low-to-high', 'last-wins', 'high',
        'blockstates, models, sprites and animations merge with insert; the '
        'last layer in the stack is the highest.'),
    ('client-gpu/src/vanilla_jar.rs', 'textures_from_stack'): (
        'high-to-low', 'first-wins', 'high',
        'opens packs highest-first and skips names already decoded.'),
    ('client-gpu/src/vanilla_jar.rs', 'representative_block_textures'): (
        'high-to-low', 'first-wins', 'high',
        'same stack walk as textures_from_stack for a fixed model set.'),
    ('client-gpu/src/vanilla_jar.rs', 'mcmeta_animations_from_stack'): (
        'high-to-low', 'first-wins', 'high',
        'opens `.mcmeta` tables highest-first and skips stems already read.'),
    ('client-gpu/src/vanilla_jar.rs', 'entity_texture_member_index'): (
        'high-to-low', 'last-wins', 'not-a-merge',
        'collects a BTreeSet union of visible texture member names across packs+base; value reads stay highest-first.'),
    ('core/src/resource_source.rs', 'list_prefix'): (
        'low-to-high', 'last-wins', 'not-a-merge',
        'collects a deduplicated BTreeSet union of non-hidden relative paths; byte reads return the first highest-priority layer.'),
    ('src/play_protocol.rs', 'build_registry_data_payloads'): (
        'low-to-high', 'last-wins', 'high',
        'packs arrive low-to-high and insert keeps the last one; a duplicate '
        'inside one pack is an error.'),
    ('src/registry_tests.rs', 'build_registry_data_payloads'): (
        'low-to-high', 'last-wins', 'high',
        'test-only copy of the production assembler with the same order. It '
        'shadows the production function inside the test module, so it must '
        'stay identical (reported as duplicate-owner debt).'),
    ('src/play_protocol.rs', 'merge_registry_overlays'): (
        'low-to-high', 'last-wins', 'not-a-merge',
        'splices whole registry payloads into the config packet list; the '
        'entry-level merge already happened in build_registry_data_payloads.'),
    ('src/play_protocol.rs', 'synthesize_vanilla_config_packets'): (
        'low-to-high', 'last-wins', 'not-a-merge',
        'validates and orders one payload per synced registry; duplicates '
        'already fail closed.'),
    ('client-gpu/src/window.rs', 'scan_soft_reload_assets'): (
        'low-to-high', 'last-wins', 'not-a-merge',
        'collects asset mtimes for soft reload; not a layer merge.'),
    ('client-port/src/vanilla_plus_nature.rs', 'layered_clouds_inner'): (
        'low-to-high', 'last-wins', 'not-a-merge',
        'cloud deck layers, a rendering stack.'),
    ('client-gpu/src/recipe_ingest.rs', 'build_item_icon_atlas_with_colors'): (
        'high-to-low', 'first-wins', 'high',
        'layers arrive lowest-first, the `.rev()` walk visits the highest '
        'layer first, and `or_insert` keeps its model/sprite: a resource '
        'pack overrides the vanilla model exactly as the game does.'),
}

# Merge sites the shape scan cannot infer: the loop walks an index range, a
# chain over `mod_jars`, or a per-layer fold whose caller owns the order. Each
# is existence-checked, so a rename or deletion still fails.
EXTRAS = {
    ('client-gpu/src/vanilla_assets_bridge.rs', 'load_block_model_catalog'): (
        'high-to-low', 'first-wins', 'high',
        'walks `(0..sources.len()).rev()` and skips ids a higher layer already '
        'claimed (`!winners.contains(name)`), so the winning document is '
        'decoded and charged once.'),
    ('client-gpu/src/vanilla_i18n_data.rs', 'load'): (
        'low-to-high', 'delegated', 'high',
        'applies mod JARs then resource packs through `apply_layer`, which '
        'extends the table: the last layer wins per lang key.'),
    ('client-gpu/src/vanilla_atlas_extras.rs', 'fold_layer'): (
        'single-layer', 'last-wins', 'high',
        'one layer fold; `VanillaAtlasExtras::load` walks prioritized packs '
        'high-to-low, so the first layer that folds a name wins.'),
    ('client-gpu/src/vanilla_world_assets.rs', 'load_layer'): (
        'single-layer', 'last-wins', 'high',
        'one layer fold; `load_from_jar_and_packs` walks prioritized packs '
        'high-to-low with a `loaded` set, then the base JAR.'),
    ('client-gpu/src/vanilla_official_extras.rs', 'load_jar'): (
        'single-layer', 'last-wins', 'high',
        'folds the official JAR, the lowest layer; resource packs fold after '
        'it in the caller.'),
    ('worldgen/src/worldgen.rs', 'dp_files_one'): (
        'low-to-high', 'delegated', 'high',
        'walks `dp_pack_worldgen_files` (low-to-high over `wg_packs`) and inserts '
        'each key over the vanilla JAR base so later packs win.'),
    ('worldgen/src/worldgen.rs', 'register_datapack_dimensions'): (
        'low-to-high', 'last-wins', 'high',
        'dimension sources arrive in pack order; a later pack re-registers '
        'the same key.'),
    ('client-app/src/sound_assets.rs', 'merge_defs'): (
        'delegated', 'delegated', 'high',
        'per-id sound event merge in a helper: `replace: true` overwrites and '
        'a merge appends variants in layer order. The sound fixture owns it; '
        'declared here so the file is not silently unexamined.'),
    ('worldgen/src/block_registry.rs', 'dp_tag_files'): (
        'low-to-high', 'last-wins', 'high',
        'walks `pack_source::pack_dirs()`, which sorts `datapacks/vanilla` '
        'first and the rest by name (low-to-high); `insert` keeps the last '
        'write, so the highest-priority pack supplies a tag id two packs '
        'define. The caller owns the member-level merge, including '
        '`required` resolution.'),
    ('client-ui/src/retained_cache.rs', 'composite'): (
        'delegated', 'delegated', 'not-a-merge',
        'UI layer compositing delegates the single-pass merge to `merge_once`; '
        'a draw order, not a resource-layer priority merge.'),
}

# Declared sites that resolve to the lowest layer today. Each entry names the
# reason and what would fix it, and every one is printed as a WARNING so the
# debt cannot rot silently. Empty: `dp_tag_files` was the last entry and now
# walks the packs in precedence order. A new entry documents a reviewed defect
# with its fix; it must never be how a fresh lowest-wins finding is silenced.
KNOWN_LOWEST_WINS = {}


def rust_files(root):
    for path in sorted(root.rglob('*.rs')):
        if any(part in SKIPPED_DIRS for part in path.parts):
            continue
        yield path


def code_only(text):
    """Source with comments and string/char literals blanked, offsets kept."""
    source, literals = lex(text)
    chars = list(source)
    for start, end, _ in literals:
        chars[start:end] = blank(source[start:end])
    return ''.join(chars)


def brace_end(masked, open_brace):
    depth = 0
    for index in range(open_brace, len(masked)):
        if masked[index] == '{':
            depth += 1
        elif masked[index] == '}':
            depth -= 1
            if depth == 0:
                return index + 1
    return len(masked)


def functions(masked):
    for match in FN.finditer(masked):
        open_brace = masked.find('{', match.end())
        if open_brace < 0:
            continue
        yield (match.group(1), match.start(),
               masked[open_brace:brace_end(masked, open_brace)])


def merge_shape(body):
    """(walk, admission) of the first layer-ish admission loop, or None."""
    for loop in LOOP.finditer(body):
        header = loop.group()
        if not LAYERISH.search(header):
            continue
        section = body[loop.end() - 1:brace_end(body, loop.end() - 1)]
        if not ADMIT.search(section):
            continue
        walk = 'high-to-low' if '.rev()' in header else 'low-to-high'
        admission = ('first-wins' if FIRST_WIN.search(section)
                     else 'last-wins' if LAST_WIN.search(section) else 'delegated')
        return walk, admission
    return None


def resolves_to_high(walk, admission):
    """The walk/admission pairs that keep the highest-priority layer."""
    return ((walk == 'low-to-high' and admission == 'last-wins')
            or (walk == 'high-to-low' and admission == 'first-wins'))


def audit(root):
    from rust_module_files import module_hub_relative

    files = list(rust_files(root))
    if not files:
        raise ValueError('no Rust sources under root; run with --root pointing '
                         'at the repository')
    texts = {}
    hub_texts = {}
    found = {}
    for path in files:
        relative = path.relative_to(root).as_posix()
        # A declared site may name the hub while the merge itself moves into an
        # `include!` sibling or a `foo/**/*.rs` member; both map back to the hub.
        hub = module_hub_relative(relative, root=root)
        text = path.read_text(encoding='utf-8')
        texts[relative] = text
        hub_texts.setdefault(hub, []).append(text)
        for name, offset, body in functions(code_only(text)):
            shape = merge_shape(body)
            if shape is not None:
                found.setdefault((relative, name), (shape, text.count('\n', 0, offset) + 1))

    findings = []
    warnings = []
    for key, (_shape, line) in sorted(found.items()):
        hub_key = (module_hub_relative(key[0], root=root), key[1])
        if key in SITES or key in EXTRAS or hub_key in SITES or hub_key in EXTRAS:
            continue
        findings.append(dict(rule='layer_merge_undeclared', file=key[0],
                             function=key[1], line=line, hint=HINT_UNDECLARED))

    for declaration, inferred in ((SITES, True), (EXTRAS, False)):
        for key, (walk, admission, resolution, _note) in sorted(declaration.items()):
            relative, name = key
            mod_texts = hub_texts.get(relative) or ([texts[relative]] if relative in texts else [])
            if not mod_texts or not any(re.search(rf'\bfn\s+{re.escape(name)}\b', t) for t in mod_texts):
                findings.append(dict(rule='layer_merge_missing', file=relative,
                                     function=name, line=0, hint=HINT_MISSING))
                continue
            if inferred:
                match_entry = found.get(key)
                if match_entry is None:
                    for fkey, fval in found.items():
                        if module_hub_relative(fkey[0], root=root) == relative and fkey[1] == name:
                            match_entry = fval
                            break
                if match_entry is None:
                    findings.append(dict(
                        rule='layer_merge_shape_drift', file=relative,
                        function=name, line=0,
                        declared=f'{walk}/{admission}',
                        observed='not-inferred',
                        hint=HINT_DRIFT))
                    continue
                observed, line = match_entry
                if admission != 'delegated' and observed != (walk, admission):
                    findings.append(dict(
                        rule='layer_merge_shape_drift', file=relative,
                        function=name, line=line,
                        declared=f'{walk}/{admission}',
                        observed=f'{observed[0]}/{observed[1]}',
                        hint=HINT_DRIFT))
                    continue
            else:
                line = 0
            if resolution != 'high' or walk == 'single-layer':
                continue
            if admission == 'delegated' or resolves_to_high(walk, admission):
                continue
            if key in KNOWN_LOWEST_WINS:
                warnings.append(dict(file=relative, function=name, line=line,
                                     reason=KNOWN_LOWEST_WINS[key]))
                continue
            findings.append(dict(rule='layer_merge_lowest_wins', file=relative,
                                 function=name, line=line,
                                 declared=f'{walk}/{admission}',
                                 hint=HINT_LOWEST))

    findings.sort(key=lambda item: (item['file'], item['line'], item['rule']))
    return dict(ok=not findings, files_scanned=len(files),
                sites_found=len(found),
                sites_declared=len(SITES) + len(EXTRAS),
                findings=findings, warnings=warnings)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--root', type=Path, default=ROOT)
    parser.add_argument('--json', action='store_true')
    args = parser.parse_args(argv)
    root = args.root.resolve()
    try:
        report = audit(root)
    except (OSError, ValueError) as error:
        print(f'layer merge audit: {error}', file=sys.stderr)
        return 2
    if args.json:
        print(json.dumps(report, indent=2))
    else:
        verdict = 'PASS' if report['ok'] else 'FAIL'
        print(f"layer merge audit: {verdict} ({report['sites_found']} merge "
              f"sites found, {report['sites_declared']} declared, "
              f"{report['files_scanned']} Rust files, "
              f"{len(report['findings'])} findings)")
        for finding in report['findings']:
            detail = finding.get('declared') or ''
            if 'observed' in finding:
                detail += f" (observed {finding['observed']})"
            print(f"  {finding['file']}:{finding['line']}: "
                  f"{finding['function']}: {finding['rule']} {detail}\n"
                  f"    {finding['hint']}")
        for warning in report['warnings']:
            print(f"  WARNING known lowest-wins merge: {warning['file']}:"
                  f"{warning['line']}: {warning['function']}: {warning['reason']}")
    return 0 if report['ok'] else 1


if __name__ == '__main__':
    sys.exit(main())
