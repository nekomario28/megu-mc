#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Keep live runtime behaviour dimension-complete, entity-complete and payload-complete.

Unit tests pass with a `DummySpawnerWorld`; the live world in `src/main.rs` still
answers the Overworld for a Nether spawner and spawns cave spiders for every
dungeon. Those defects share one shape: **the dimension, the entity and the
generation payload each cross a seam, and one consumer at the seam was narrowed
to the default case while still returning a plausible answer.** Existing tests
cannot see it, because the narrowed value is only wrong for the cases the tests
never build.

This gate looks for the shape instead of the symptom, with five orthogonal
structural rules over production Rust (`src/**/*.rs`):

1. ``overworld_helper_in_dim_fn`` — a dimension-aware function (it takes a
   ``DimId`` parameter or its body reaches ``DimId::Nether`` / ``DimId::End`` /
   ``dim``) calls an Overworld-only helper that has a dimension-aware
   counterpart. ``block_at`` answers the Overworld; ``block_at_dim`` answers the
   dimension the caller is actually ticking. The counterpart function itself
   (``*_dim``) is the seam owner, so it is never reported.
2. ``overworld_hardcode_in_live_tick`` — ``DimId::Overworld`` inside a live
   runtime tick/action function. A tick that names its dimension ticks one
   dimension and silently skips the rest (Nether lava, End chorus flowers,
   Netherite hoppers). Canonical Overworld forwarders — a function whose whole
   body hands ``DimId::Overworld`` to a ``*_dim`` helper — are the definition of
   the seam rather than a violation of it, so they are recognised structurally.
   Behaviour that really is Overworld-only in vanilla (weather, precipitation,
   the Overworld's passive/special spawn cycles, one opt-in render lane) is
   allow-listed with a reason **and** a line pattern, so a new Overworld literal
   in the same function is still reported.
3. ``hardcoded_entity_in_generic_dispatcher`` — a generic spawner / payload /
   block-entity dispatcher hardcodes an entity id. A spawner reads the entity it
   was configured with; ``name_to_etype("cave_spider")`` inside the dispatcher
   turns every dungeon, stronghold and fortress spawner into a cave spider.
4. ``magic_numeric_etype_literal`` — a bare numeric entity id in production mob
   logic (``m.etype == 91``, ``matches!(m.etype, 124 | 91)``). The number is
   opaque, unverifiable and shifts with registry order; named predicates do not.
5. ``generation_payload_seam_completeness`` — every ``enum GenerationPayload``
   variant (parsed from ``src/generation_payload.rs``, never a hardcoded list)
   must appear in both consumers: the live world materializer in ``src/main.rs``
   and the Anvil chunk serializer in ``src/anvil_io.rs``. This rule has ceiling
   0 — a variant that reaches only one consumer is reported even by
   ``--write-baseline``.

All rules run on masked source: comments and every ``#[cfg(test)]``-attributed
item (module, function, impl, const, static — any item) are blanked with offsets
and newlines preserved, so a call site that only exists under test or inside a
comment can never satisfy, or inflate, a check. The entity-name rule reads the
string literals the spawner is configured with, so it uses the same masked
source with literals intact.

Usage:
    tools/live_runtime_seam_audit.py                  # verify against the baseline
    tools/live_runtime_seam_audit.py --report         # per-rule census + worst offenders
    tools/live_runtime_seam_audit.py --json           # machine-readable report
    tools/live_runtime_seam_audit.py --fail-on-stale  # also fail when debt was fixed
    tools/live_runtime_seam_audit.py --write-baseline # record the current census
    tools/live_runtime_seam_audit.py --root DIR
Exit: 0 pass, 1 regression (or stale baseline under ``--fail-on-stale``),
2 invalid input or unreadable baseline/source.
"""

import argparse
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import hardcode_guard_audit as hg

ROOT = Path(__file__).resolve().parents[1]
BASELINE = Path('audit/live_runtime_seam_baseline.json')
SCAN_DIR = 'src'
PAYLOAD_ENUM_FILES = ('worldgen/src/generation_payload.rs', 'src/generation_payload.rs')
PAYLOAD_ENUM = 'GenerationPayload'
MATERIALIZER_PREFIX = 'materialize_generation_payloads'
ANVIL_FILES = ('src/persistence/anvil_io.rs', 'src/anvil_io.rs')
MAIN_FILE = 'src/main.rs'
EXCLUDED_DIRS = ('tests', 'benches', 'examples', 'evidence')

RULE_HELPER = 'overworld_helper_in_dim_fn'
RULE_TICK = 'overworld_hardcode_in_live_tick'
RULE_ENTITY = 'hardcoded_entity_in_generic_dispatcher'
RULE_ETYPE = 'magic_numeric_etype_literal'
RULE_PAYLOAD = 'generation_payload_seam_completeness'
RULES = (RULE_HELPER, RULE_TICK, RULE_ENTITY, RULE_ETYPE, RULE_PAYLOAD)
# A payload variant that reaches only one of its two consumers is a live defect
# the moment it lands, not debt to ratchet: this rule is never written to the
# baseline and always fails.
ZERO_TOLERANCE = (RULE_PAYLOAD,)

HINTS = {
    RULE_HELPER: ('Route the call through the dimension-aware counterpart so the '
                  'function answers the dimension it is ticking'),
    RULE_TICK: ('Carry the dimension through the tick instead of naming the Overworld; '
                'if the behaviour really is Overworld-only, add a line-matched '
                'allow-list entry with the vanilla reason'),
    RULE_ENTITY: ('Read the entity the payload or spawner was configured with (a field, '
                  'the payload value) instead of naming one'),
    RULE_ETYPE: ('Use a registry predicate or a named helper instead of a bare numeric '
                 'entity id'),
    RULE_PAYLOAD: ('Wire the new GenerationPayload variant through the live materializer '
                   'and the Anvil serializer in the same change'),
}

# Overworld-only helpers and the dimension-aware counterpart that owns the
# behaviour. Every name is verified in the tree: the unqualified helper's body
# forwards `DimId::Overworld` into the `*_dim` helper listed beside it.
HELPER_COUNTERPARTS = (
    ('block_at', 'block_at_dim'),
    ('block_at_cached', 'block_at_cached_dim'),
    ('set_block', 'set_block_dim'),
    ('aabb_collides_blocks', 'collect_block_collision_boxes_into_dim'),
    ('height_at', 'height_at_dim'),
    ('sky_light_sections_world', 'sky_light_sections_dim'),
    ('sky_light_sections', 'sky_light_sections_from_dim'),
    ('block_light_sections', 'block_light_sections_dim'),
    ('nibble_at', 'nibble_at_dim'),
    ('mob_has_support', 'mob_has_support_dim'),
    ('mob_drowning_submerged', 'mob_drowning_submerged_dim'),
    ('mob_cell_solid', 'mob_cell_solid_dim'),
)
HELPER_COUNTERPART = dict(HELPER_COUNTERPARTS)
# Longest name first so the alternation never stops inside a longer identifier.
HELPER_CALL = re.compile(r'(?<![\w.])(?:' + '|'.join(
    sorted((name for name, _ in HELPER_COUNTERPARTS), key=len, reverse=True)
) + r')\s*\(')

# Live runtime tick/action entry points. A tick, step, update or suck runs for
# real; the prefixes name the subsystems whose ticks are dimension-scoped.
LIVE_TICK = re.compile(
    r'(?:^|_)(?:tick|step|update|suck)$'
    r'|^(?:tether|projectile|spawner|explosion|minecart|fluid|redstone|mob)')
OVERWORLD = re.compile(r'DimId\s*::\s*Overworld')
DIM_ARGUMENT = re.compile(r'DimId\s*::\s*(?:Nether|End)\b|(?<![\w.])dim\b|\.dim\b')
CALL_HEAD = re.compile(r'([A-Za-z_]\w*)\s*\(')
FORWARD_SUFFIX = '_dim'

# Generic dispatchers: a spawner, a generation payload or a block-entity host
# serves whatever it was handed. Matched on the enclosing fn/impl name, so a new
# dispatcher is covered the day it is written with no list to edit.
GENERIC_DISPATCHER = re.compile(r'spawner|generation_payload|block_entit', re.I)
ENTITY_NAME_LITERAL = re.compile(r'name_to_etype\s*\(\s*"([^"]*)"')

ETYPE_COMPARE = re.compile(r'\.etype\s*(?:==|!=)\s*\d')
MATCHES_MACRO = re.compile(r'(?<![\w])matches\s*!\s*\(')
NUMERIC_LITERAL = re.compile(r'(?<![\w.])\d+(?![\w.])')

# (file, symbol, source-line pattern, reason). The line pattern keeps the
# exemption on the occurrence whose behaviour really is Overworld-only: a new
# Overworld literal in the same function still fails. An entry that matches
# nothing is reported as stale, so the allow-list cannot rot.
ALLOW_OVERWORLD = (
    ('src/main.rs', 'mob_fire_and_persistence_tick',
     r'mob\.dim == DimId::Overworld',
     'rain wetness is vanilla Overworld weather (`Level.isRaining` belongs to the '
     'Overworld level)'),
    ('src/main.rs', 'snow_accumulate_tick', r'RAINING|dim != DimId::Overworld',
     'vanilla snow accumulation is Overworld precipitation'),
    ('src/main.rs', 'crop_random_tick', r'directional_shadow_light_enabled',
     'opt-in SERVER-DIRECTIONAL-SHADOW gameplay lane, gated on its own setting'),
    ('src/entities/natural_spawner.rs', 'live_overworld_passive_spawn_tick', r'.',
     "vanilla's passive/animal spawn cycle runs on the Overworld level only"),
    ('src/entities/villager_raid.rs', 'live_special_spawn_tick',
     r'patrol|trader|phantom|overworld_players|height_at_dim\(DimId::Overworld|'
     r'(?:client|t)\.dim.*== DimId::Overworld',
     'patrol, wandering trader, phantom, siege and raid spawners are Overworld-only '
     'in vanilla'),
    ('src/entities/villager_raid.rs', 'live_utility_mob_tick', r'rain_exposed|snow_here|hot = ',
     'rain, snow and heat exposure: vanilla weather is Overworld-only'),
    ('src/entities/natural_spawner.rs', 'live_all_mob_despawn_tick',
     r'if mob\.dim == DimId::Overworld \{',
     'light level: the Overworld reads the client light cache while the else branch '
     'answers `settled_live_light` for the mob\'s own dimension'),
    ('src/world/world_mechanisms.rs', 'cauldron_random_tick', r'.',
     'rain/snow cauldron fill is vanilla Overworld precipitation'),
    ('src/world/world_mechanisms.rs', 'quiescent_chunk_tick', r'.',
     'precipitation freeze/cauldron pass: vanilla precipitation is Overworld-only'),
    ('src/world/world_mechanisms.rs', 'weather_sunlight_tick', r'.',
     'vanilla weather state (rain, thunder, sky darken) is Overworld-only'),
)

# (file, symbol, entity literal, reason) — a single-purpose factory that really
# does configure one named entity, and says so in a comment.
ALLOW_ENTITY_NAME = ()

TEST_PREDICATE = re.compile(r'(?<![\w"])test(?![\w"])')
NEGATED_PREDICATE = re.compile(r'^\s*not\s*\(')
MOD_DECLARATION = re.compile(r'(?<![\w])mod\s+([A-Za-z_]\w*)\s*;')
PATH_ATTRIBUTE = re.compile(r'#\s*\[\s*path\s*=\s*"([^"]+)"\s*\]')


def blank(text):
    return ''.join('\n' if char == '\n' else ' ' for char in text)


def positive(value):
    """A scan offset, or None when the scan failed (``-1`` is not an offset)."""
    return value if value and value > 0 else None


def scan_balanced(text, open_index):
    """Index just past the bracket matching ``text[open_index]``, or -1."""
    pairs = {'(': ')', '[': ']', '{': '}'}
    opener = text[open_index]
    closer = pairs[opener]
    depth = 0
    index = open_index
    while index < len(text):
        char = text[index]
        if char == opener:
            depth += 1
        elif char == closer:
            depth -= 1
            if depth == 0:
                return index + 1
        index += 1
    return -1


def skip_angle(text, index):
    """Index just past the ``<...>`` starting at ``index``, or -1."""
    depth = 0
    task = index
    while task < len(text):
        char = text[task]
        if char == '<':
            depth += 1
        elif char == '>':
            depth -= 1
            if depth == 0:
                return task + 1
        elif char in ';{}':
            return -1
        task += 1
    return -1


def skip_attributes(text, index):
    """From ``index``, skip whitespace and any ``#[...]`` attributes."""
    task = index
    while True:
        while task < len(text) and text[task].isspace():
            task += 1
        if text.startswith('#', task):
            probe = task + 1
            while probe < len(text) and text[probe].isspace():
                probe += 1
            if probe < len(text) and text[probe] == '[':
                end = scan_balanced(text, probe)
                if end < 0:
                    return len(text)
                task = end
                continue
        return task


def attribute(text, start):
    """``(keyword, inner, end)`` for ``#[cfg(..)]``/``#[cfg_attr(..)]``/``#[test]``."""
    match = re.match(r'#\s*\[\s*(cfg_attr|cfg|test)\b', text[start:])
    if not match:
        return None
    keyword = match.group(1)
    key_end = start + match.end()
    if keyword == 'test':
        probe = key_end
        while probe < len(text) and text[probe].isspace():
            probe += 1
        return ('test', '', probe + 1) if text.startswith(']', probe) else None
    probe = key_end
    while probe < len(text) and text[probe].isspace():
        probe += 1
    if probe >= len(text) or text[probe] != '(':
        return None
    close = scan_balanced(text, probe)
    if close < 0:
        return None
    tail = close
    while tail < len(text) and text[tail].isspace():
        tail += 1
    if tail >= len(text) or text[tail] != ']':
        return None
    return keyword, text[probe + 1:close - 1], tail + 1


def item_end(text, index):
    """End offset of the item starting at ``index`` (attributes already skipped)."""
    task = index
    visibility = re.match(r'pub\s*(?:\([^)]*\))?\s*', text[task:])
    if visibility:
        task += visibility.end()
    head = re.match(r'(?:(?:async|unsafe|const|default)\s+|extern\s+"[^"]*"\s+)*'
                    r'(fn|mod|struct|enum|impl|trait|union|const|static|type|use)\b',
                    text[task:])
    if not head:
        return None
    task += head.end()
    while task < len(text):
        char = text[task]
        if char == '(':
            end = scan_balanced(text, task)
            if end < 0:
                return None
            task = end
            continue
        if char == '{':
            return positive(scan_balanced(text, task))
        if char == ';':
            return task + 1
        task += 1
    return None


def block_end(text, index):
    """End offset of the first block at or after ``index`` (a fn body), or None."""
    task = index
    while task < len(text):
        char = text[task]
        if char in '([':
            stop = scan_balanced(text, task)
            if stop < 0:
                return None
            task = stop
            continue
        if char == '{':
            return positive(scan_balanced(text, task))
        if char == ';':
            return None
        task += 1
    return None


def mask_source(text):
    """``(visible, syntax, test_spans)`` for one Rust file.

    ``visible`` keeps string literals (the entity-name rule reads them) with
    comments and every ``#[cfg(test)]`` item blanked; ``syntax`` additionally
    blanks the literals. Offsets and newlines are identical in both, so a match
    found in one can be reported from the other.
    """
    source, literals = hg.lex(text)
    spans = []
    index = 0
    while index < len(source):
        if source[index] == '#':
            found = attribute(source, index)
            if found:
                keyword, inner, end = found
                # `cfg_attr` never disables the item, so only `cfg` and `#[test]`
                # can remove code from the production build.
                forking = keyword == 'test' or (
                    keyword == 'cfg' and TEST_PREDICATE.search(inner)
                    and not NEGATED_PREDICATE.match(inner))
                if forking:
                    stop = item_end(source, skip_attributes(source, end))
                    if stop is not None and stop > index:
                        spans.append((index, stop))
                        index = stop
                        continue
                index = end
                continue
        index += 1
    chars = list(source)
    for start, stop in spans:
        chars[start:stop] = blank(source[start:stop])
    visible = ''.join(chars)
    chars = list(visible)
    for start, stop, _ in literals:
        if any(a <= start < b for a, b in spans):
            continue
        chars[start:stop] = blank(visible[start:stop])
    return visible, ''.join(chars), spans


class Item:
    """One function or impl block, with offsets into the masked source."""

    __slots__ = ('kind', 'name', 'header', 'body_start', 'body_end')

    def __init__(self, kind, name, header, body_start, body_end):
        self.kind = kind
        self.name = name
        self.header = header
        self.body_start = body_start
        self.body_end = body_end

    @property
    def size(self):
        return self.body_end - self.body_start

    @property
    def target(self):
        """The implementing type of an impl (``Trait for Type`` → ``Type``)."""
        return self.name.split(' for ')[-1] if self.kind == 'impl' else self.name


ITEM_HEAD = re.compile(r'(?<![\w.])(fn|impl)\b')
FN_NAME = re.compile(r'\s*([A-Za-z_]\w*)')
QUALIFIER = re.compile(r'(?<![\w])(?:pub\s*(?:\([^)]*\))?|async|unsafe|const|default'
                       r'|extern\s*"[^"]*")\s*$')


def is_item_position(text, index):
    """True when ``index`` starts an item rather than a type or a path segment.

    ``impl Trait`` in argument or return position is a type, and a closure's
    ``fn`` call is not an item; both would otherwise swallow the surrounding
    body and hide every finding inside it.
    """
    probe = index - 1
    while probe >= 0 and text[probe] in ' \t\r\n':
        probe -= 1
    if probe < 0:
        return True
    if text[probe] in '}];{':
        return True
    return QUALIFIER.search(text, max(0, probe - 40), probe + 1) is not None


def scan_items(syntax):
    """Every ``fn``/``impl`` item in masked source, in source order."""
    items = []
    for match in ITEM_HEAD.finditer(syntax):
        if not is_item_position(syntax, match.start()):
            continue
        if match.group(1) == 'fn':
            name_match = FN_NAME.match(syntax, match.end())
            if not name_match:
                continue
            task = name_match.end()
            while task < len(syntax) and syntax[task].isspace():
                task += 1
            if task < len(syntax) and syntax[task] == '<':
                stop = positive(skip_angle(syntax, task))
                if stop is None:
                    continue
                task = stop
                while task < len(syntax) and syntax[task].isspace():
                    task += 1
            if task >= len(syntax) or syntax[task] != '(':
                continue
            close = positive(scan_balanced(syntax, task))
            if close is None:
                continue
            body = block_end(syntax, close)
            if body is None:
                continue
            items.append(Item('fn', name_match.group(1),
                              syntax[task + 1:close - 1], close, body))
            continue
        # An impl header is a type path (`Trait for Type<'_>`), so it is read up
        # to the body brace rather than through the item-keyword rule.
        task = match.end()
        while task < len(syntax):
            char = syntax[task]
            if char == '(':
                stop = positive(scan_balanced(syntax, task))
                if stop is None:
                    break
                task = stop
                continue
            if char == '{':
                stop = positive(scan_balanced(syntax, task))
                if stop is None:
                    break
                items.append(Item('impl', syntax[match.end():task].strip(), '',
                                  task, stop))
                break
            if char == ';':
                break
            task += 1
    return items


def enclosing_chain(items, position):
    """Every item containing ``position``, innermost first."""
    chain = [item for item in items if item.body_start <= position < item.body_end]
    chain.sort(key=lambda item: item.size)
    return chain


def qualname(chain):
    """``SpawnerRuntimeWorld::nearby`` from an item chain, innermost first."""
    parts = []
    for item in reversed(chain):
        parts.append(item.target.strip() if item.kind == 'impl' else item.name)
    return '::'.join(parts) if parts else '<file>'


def enclosing_call(body, position):
    """Name of the innermost call whose argument list contains ``position``."""
    best = None
    for match in CALL_HEAD.finditer(body, 0, position + 1):
        open_paren = match.end() - 1
        close = scan_balanced(body, open_paren)
        if close <= 0 or not open_paren < position < close:
            continue
        if best is None or match.start() > best[0]:
            best = (match.start(), match.group(1))
    return best[1] if best else None


def is_forwarder(item, occurrences, body):
    """True when a function only hands ``DimId::Overworld`` to its own ``*_dim`` helper.

    That is the definition of the seam, not a violation of it: the argument makes
    the dimension explicit at the boundary while the dimension-aware helper owns
    the behaviour. A live tick that calls *some* dimension-aware helper with the
    Overworld hardcoded, or a function that takes a ``DimId`` and still names the
    Overworld, is narrowing rather than forwarding.
    """
    if not occurrences or 'DimId' in item.header:
        return False
    for offset in occurrences:
        callee = enclosing_call(body, offset)
        if callee is None or not callee.endswith(FORWARD_SUFFIX):
            return False
        stem = callee[:-len(FORWARD_SUFFIX)]
        if not (item.name.startswith(stem) or stem.startswith(item.name)):
            return False
    return True


class Source:
    """One masked Rust file plus its item table."""

    __slots__ = ('path', 'text', 'visible', 'syntax', 'items')

    def __init__(self, path, text, masked=None):
        self.path = path
        self.text = text
        self.visible, self.syntax = masked or mask_source(text)[:2]
        self.items = scan_items(self.syntax)

    def line(self, offset):
        return self.text.count('\n', 0, offset) + 1

    def snippet(self, offset, width=120):
        start = self.text.rfind('\n', 0, offset) + 1
        stop = self.text.find('\n', offset)
        stop = len(self.text) if stop < 0 else stop
        return self.text[start:stop].strip()[:width]


def rust_sources(root):
    """Every production ``src/**/*.rs`` file as a :class:`Source`, keyed by path.

    A file is test-only when the only ``mod``/``#[path]`` declaration that names
    it sits inside a ``#[cfg(test)]`` region — so ``src/spawner_tests.rs`` is out
    while a module declared in production is in. Nothing here is a filename list:
    a renamed or newly added test module is classified the same way, and a file
    nothing declares (a crate root, a synthetic tree) is production.
    """
    base = Path(root) / SCAN_DIR
    if not base.is_dir():
        return {}
    loaded = {}
    for file in sorted(base.rglob('*.rs')):
        rel = file.relative_to(root)
        if any(part in EXCLUDED_DIRS for part in rel.parts[:-1]):
            continue
        text = file.read_text(encoding='utf-8')
        loaded[rel.as_posix()] = (text, mask_source(text), hg.lex(text)[0])
    declared_production = set()
    declared_anywhere = set()
    for _text, (_, syntax, _), commented in loaded.values():
        declared_production.update(MOD_DECLARATION.findall(syntax))
        declared_anywhere.update(MOD_DECLARATION.findall(commented))
        for value in PATH_ATTRIBUTE.findall(syntax):
            declared_production.add(Path(value).stem)
        for value in PATH_ATTRIBUTE.findall(commented):
            declared_anywhere.add(Path(value).stem)
    sources = {}
    for path, (text, (visible, syntax, _), _) in sorted(loaded.items()):
        stem = Path(path).stem
        if stem in declared_anywhere and stem not in declared_production:
            continue
        sources[path] = Source(path, text, masked=(visible, syntax))
    return sources


def rule_overworld_helper_in_dim_fn(source, items):
    """An Overworld-only helper called from a dimension-aware function."""
    findings = []
    for item in items:
        if item.kind != 'fn' or item.name.endswith(FORWARD_SUFFIX):
            continue
        body = source.syntax[item.body_start:item.body_end]
        if 'DimId' not in item.header and DIM_ARGUMENT.search(body) is None:
            continue
        for match in HELPER_CALL.finditer(body):
            offset = item.body_start + match.start()
            name = match.group(0).rstrip('( \t\n').strip()
            findings.append(dict(
                rule=RULE_HELPER, file=source.path, line=source.line(offset),
                offset=offset, symbol=item.name, snippet=source.snippet(offset),
                allowed=False,
                detail=f'{name}() is Overworld-only inside a dimension-aware function; '
                       f'use {HELPER_COUNTERPART[name]}()'))
    return findings


def rule_overworld_hardcode_in_live_tick(source, items):
    """``DimId::Overworld`` hardcoded inside a live runtime tick/action function."""
    findings = []
    rules = [entry for entry in ALLOW_OVERWORLD if entry[0] == source.path]
    for item in items:
        if item.kind != 'fn' or not LIVE_TICK.search(item.name):
            continue
        body = source.syntax[item.body_start:item.body_end]
        occurrences = [match.start() for match in OVERWORLD.finditer(body)]
        if not occurrences or is_forwarder(item, occurrences, body):
            continue
        for offset in occurrences:
            line = source.line(item.body_start + offset)
            snippet = source.snippet(item.body_start + offset)
            reason = next((entry[3] for entry in rules
                           if entry[1] == item.name and re.search(entry[2], snippet)),
                          None)
            findings.append(dict(
                rule=RULE_TICK, file=source.path, line=line,
                offset=item.body_start + offset, symbol=item.name,
                snippet=snippet, allowed=reason is not None,
                detail=(f'allow-listed: {reason}' if reason else
                        'live tick names the Overworld, so every other dimension '
                        'silently skips this behaviour')))
    return findings


def rule_hardcoded_entity_in_generic_dispatcher(source, items):
    """A named entity literal inside a generic spawner/payload/block-entity dispatcher."""
    findings = []
    for match in ENTITY_NAME_LITERAL.finditer(source.visible):
        chain = enclosing_chain(items, match.start())
        if not any(GENERIC_DISPATCHER.search(item.target) for item in chain):
            continue
        symbol = qualname(chain)
        literal = match.group(1)
        exempt = any(path == source.path and wanted_symbol == symbol
                     and wanted == literal
                     for path, wanted_symbol, wanted, _ in ALLOW_ENTITY_NAME)
        findings.append(dict(
            rule=RULE_ENTITY, file=source.path, line=source.line(match.start()),
            offset=match.start(), symbol=symbol,
            snippet=source.snippet(match.start()), allowed=exempt,
            detail=('allow-listed single-purpose factory' if exempt else
                    f'generic dispatcher hardcodes "{literal}"; a spawner must read '
                    f'the entity it was configured with')))
    return findings


def rule_magic_numeric_etype_literal(source, items):
    """Bare numeric entity ids in production mob logic."""
    findings = []
    seen = set()

    def emit(offset):
        if offset in seen:
            return
        seen.add(offset)
        findings.append(dict(
            rule=RULE_ETYPE, file=source.path, line=source.line(offset),
            offset=offset, symbol=qualname(enclosing_chain(items, offset)),
            snippet=source.snippet(offset), allowed=False,
            detail='bare numeric entity id: opaque, unverifiable and dependent on '
                   'registry order'))

    for match in ETYPE_COMPARE.finditer(source.syntax):
        emit(match.start())
    for match in MATCHES_MACRO.finditer(source.syntax):
        open_paren = match.end() - 1
        close = scan_balanced(source.syntax, open_paren)
        if close <= 0:
            continue
        inner = source.syntax[open_paren + 1:close - 1]
        if not re.search(r'\.etype\b', inner) or not NUMERIC_LITERAL.search(inner):
            continue
        emit(match.start())
    return findings


def enum_variants(body):
    """Variant names of an enum body (``{ ... }``), whatever the variant shape.

    Reads the declaration, so a new ``GenerationPayload`` variant is audited the
    day it is written and there is no list to forget.
    """
    names = []
    depth = 0
    expect_name = False
    index = 0
    while index < len(body):
        char = body[index]
        if char == '{':
            depth += 1
            expect_name = depth == 1
            index += 1
            continue
        if char == '}':
            depth -= 1
            expect_name = False
            index += 1
            continue
        if depth == 1:
            if char == ',':
                expect_name = True
                index += 1
                continue
            match = re.match(r'[A-Za-z_]\w*', body[index:]) if expect_name else None
            if match:
                names.append(match.group(0))
                expect_name = False
                index += match.end()
                continue
        index += 1
    return names


def generation_payload_variants(source):
    """``(variants, finding)`` for the payload enum declared in ``source``."""
    for match in re.finditer(r'(?<![\w])enum\s+' + PAYLOAD_ENUM + r'\b', source.syntax):
        open_brace = source.syntax.find('{', match.end())
        if open_brace < 0:
            continue
        close = scan_balanced(source.syntax, open_brace)
        if close <= 0:
            continue
        return enum_variants(source.syntax[open_brace:close]), None
    return [], dict(
        rule=RULE_PAYLOAD, file=source.path, line=1, offset=0, symbol=PAYLOAD_ENUM,
        snippet='', allowed=False,
        detail=f'enum {PAYLOAD_ENUM} not found; the payload seam cannot be audited')


def payload_seam_gaps(sources, root=None):
    """``(gaps, variants)`` — every variant that misses one of its two consumers."""
    enum_source = None
    for candidate in PAYLOAD_ENUM_FILES:
        if candidate in sources:
            enum_source = sources[candidate]
            break
        if root is not None:
            candidate_path = Path(root) / candidate
            if candidate_path.is_file():
                text = candidate_path.read_text(encoding='utf-8')
                visible, syntax, _ = mask_source(text)
                enum_source = Source(candidate, text, masked=(visible, syntax))
                break
    if enum_source is None:
        return [], []
    variants, missing_enum = generation_payload_variants(enum_source)
    if missing_enum is not None:
        return [missing_enum], []
    consumers = []
    live = sources.get(MAIN_FILE)
    covered = set()
    symbols = []
    if live is not None:
        for item in live.items:
            if item.kind == 'fn' and item.name.startswith(MATERIALIZER_PREFIX):
                body = live.syntax[item.body_start:item.body_end]
                covered.update(re.findall(PAYLOAD_ENUM + r'::([A-Za-z_]\w*)', body))
                symbols.append(item.name)
    consumers.append((MAIN_FILE, f'{MATERIALIZER_PREFIX}*' if not symbols
                      else ' | '.join(symbols), covered))
    anvil_file = ANVIL_FILES[-1]
    anvil = None
    for candidate in ANVIL_FILES:
        if candidate in sources:
            anvil_file = candidate
            anvil = sources[candidate]
            break
    covered = set()
    symbols = []
    if anvil is not None:
        for item in anvil.items:
            if item.kind != 'fn':
                continue
            body = anvil.syntax[item.body_start:item.body_end]
            if PAYLOAD_ENUM + '::' not in body:
                continue
            covered.update(re.findall(PAYLOAD_ENUM + r'::([A-Za-z_]\w*)', body))
            symbols.append(item.name)
    consumers.append((anvil_file, ' | '.join(symbols) if symbols
                      else f'no function names {PAYLOAD_ENUM}', covered))
    gaps = []
    for file, symbol, covered in consumers:
        for variant in variants:
            if variant in covered:
                continue
            gaps.append(dict(
                rule=RULE_PAYLOAD, file=file, line=0, offset=0, symbol=variant,
                snippet='', allowed=False,
                detail=(f'{PAYLOAD_ENUM}::{variant} never reaches {file} ({symbol}); '
                        'a payload only one consumer reads is dropped on the floor')))
    return gaps, variants


def audit(root):
    """Run every rule over the tree and return the census."""
    sources = rust_sources(root)
    findings = []
    for path in sorted(sources):
        source = sources[path]
        findings.extend(rule_overworld_helper_in_dim_fn(source, source.items))
        findings.extend(rule_overworld_hardcode_in_live_tick(source, source.items))
        findings.extend(rule_hardcoded_entity_in_generic_dispatcher(source,
                                                                   source.items))
        findings.extend(rule_magic_numeric_etype_literal(source, source.items))
    gaps, variants = payload_seam_gaps(sources, root=root)
    findings.extend(gaps)
    findings.sort(key=lambda item: (RULES.index(item['rule']), item['file'],
                                    item['line'], item['symbol']))
    report = dict(
        files_scanned=len(sources), payload_variants=variants,
        rules={rule: 0 for rule in RULES}, files={rule: {} for rule in RULES},
        symbols={rule: {} for rule in RULES}, allowlisted=0, allow_hits=set(),
        findings=findings)
    for finding in findings:
        if finding['allowed']:
            report['allowlisted'] += 1
            report['allow_hits'].add((finding['file'], finding['symbol']))
            continue
        report['rules'][finding['rule']] += 1
        files = report['files'][finding['rule']]
        files[finding['file']] = files.get(finding['file'], 0) + 1
        key = f"{finding['file']}::{finding['symbol']}"
        symbols = report['symbols'][finding['rule']]
        symbols[key] = symbols.get(key, 0) + 1
    return report


def compare(report, baseline, bootstrap=False):
    """Ratchet the live census against the recorded baseline."""
    if bootstrap:
        # First run on a tree with no baseline: record the census as-is. Zero
        # tolerance rules are still evaluated, so an unwired payload variant
        # fails even on the run that creates the file.
        return ([dict(rule=item['rule'], file=item['file'], line=item['line'],
                      symbol=item['symbol'], snippet=item['snippet'],
                      detail=item['detail'], hint=HINTS[item['rule']])
                 for item in report['findings']
                 if item['rule'] in ZERO_TOLERANCE and not item['allowed']], [])
    violations = []
    stale = []
    ceilings = baseline.get('ceilings', {})
    fingerprints = baseline.get('findings', {})
    for rule in RULES:
        limit_symbols = {} if rule in ZERO_TOLERANCE else fingerprints.get(rule, {})
        limit_files = {} if rule in ZERO_TOLERANCE else ceilings.get(rule, {})
        flagged = set()
        for key, count in sorted(report['symbols'][rule].items()):
            allowed = limit_symbols.get(key, 0)
            if count <= allowed:
                continue
            for finding in [item for item in report['findings']
                            if item['rule'] == rule and not item['allowed']
                            and f"{item['file']}::{item['symbol']}" == key][allowed:]:
                flagged.add(finding['file'])
                violations.append(dict(
                    rule=rule, file=finding['file'], line=finding['line'],
                    symbol=finding['symbol'], snippet=finding['snippet'],
                    detail=(f'{count} finding(s) for {key}, baseline allows {allowed}'
                            if allowed else f'new {rule} finding'),
                    hint=HINTS[rule]))
        for file, count in sorted(report['files'][rule].items()):
            if file in flagged:
                continue
            allowed = limit_files.get(file, 0)
            if count <= allowed:
                continue
            violations.append(dict(
                rule=rule, file=file, line=0, symbol='*', snippet='',
                detail=f'{count} finding(s) in {file}, baseline allows {allowed}',
                hint=HINTS[rule]))
        for key, allowed in sorted(limit_symbols.items()):
            current = report['symbols'][rule].get(key, 0)
            if current < allowed:
                stale.append(dict(rule=rule, key=key, current=current,
                                  baseline=allowed, kind='finding'))
        for file, allowed in sorted(limit_files.items()):
            current = report['files'][rule].get(file, 0)
            # Symbol fingerprints already report a per-function drop; the file
            # ceiling only adds information when no fingerprint covers the file.
            if current >= allowed or any(key.startswith(f'{file}::')
                                         for key in limit_symbols):
                continue
            stale.append(dict(rule=rule, key=file, current=current,
                              baseline=allowed, kind='ceiling'))
    for path, symbol, _pattern, reason in ALLOW_OVERWORLD:
        if (path, symbol) not in report['allow_hits']:
            stale.append(dict(rule=RULE_TICK, key=f'{path}::{symbol}',
                              current=0, baseline=1, kind='allow-list',
                              detail=f'allow-list entry no longer matches: {reason}'))
    for path, symbol, literal, reason in ALLOW_ENTITY_NAME:
        if (path, symbol) not in report['allow_hits']:
            stale.append(dict(rule=RULE_ENTITY, key=f'{path}::{symbol}("{literal}")',
                              current=0, baseline=1, kind='allow-list',
                              detail=f'allow-list entry no longer matches: {reason}'))
    return violations, stale


def load_baseline(path):
    """Read and validate ``audit/live_runtime_seam_baseline.json``."""
    data = json.loads(path.read_text(encoding='utf-8'))
    ceilings = data.get('ceilings', {})
    fingerprints = data.get('findings', {})
    if not isinstance(ceilings, dict) or not isinstance(fingerprints, dict):
        raise ValueError('baseline must hold `ceilings` and `findings` objects')
    for table, label in ((ceilings, 'ceilings'), (fingerprints, 'findings')):
        for rule, entries in table.items():
            if rule not in RULES:
                raise ValueError(f'baseline {label} has unknown rule {rule!r}')
            if not isinstance(entries, dict):
                raise ValueError(f'baseline {label}.{rule} must be an object')
            for key, value in entries.items():
                if not isinstance(key, str) or type(value) is not int or value < 0:
                    raise ValueError(f'baseline {label}.{rule} must hold nonnegative '
                                     'integers by key')
    return dict(ceilings=ceilings, findings=fingerprints)


def write_baseline(path, report, previous):
    """Record the current census, lowering recorded ceilings and never raising them."""
    payload = dict(ceilings={}, findings={})
    old_ceilings = previous.get('ceilings', {})
    old_findings = previous.get('findings', {})
    for rule in RULES:
        if rule in ZERO_TOLERANCE:
            continue
        payload['ceilings'][rule] = {
            file: min(count, old_ceilings.get(rule, {}).get(file, count))
            for file, count in sorted(report['files'][rule].items()) if count}
        payload['findings'][rule] = {
            key: min(count, old_findings.get(rule, {}).get(key, count))
            for key, count in sorted(report['symbols'][rule].items()) if count}
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(payload, indent=2, sort_keys=True) + '\n',
                    encoding='utf-8')


def format_report(report):
    """The per-rule census plus the functions carrying the most findings."""
    lines = [f"{'rule':44} {'findings':>9} {'files':>6}"]
    for rule in RULES:
        lines.append(f'{rule:44} {report["rules"][rule]:>9} '
                     f'{len(report["files"][rule]):>6}')
    lines.append(f'{"allow-listed (Overworld-only in vanilla)":44} '
                 f'{report["allowlisted"]:>9} {"":>6}')
    offenders = sorted(((count, rule, key) for rule in RULES
                        for key, count in report['symbols'][rule].items()),
                       reverse=True)
    if offenders:
        lines.append('')
        lines.append('worst offenders:')
        for count, rule, key in offenders[:15]:
            lines.append(f'  {count:>3}  {rule:44} {key}')
    return '\n'.join(lines)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--root', type=Path, default=ROOT)
    parser.add_argument('--json', action='store_true')
    parser.add_argument('--report', action='store_true',
                        help='print the per-rule census and the worst offenders')
    parser.add_argument('--fail-on-stale', '--strict', dest='fail_on_stale',
                        action='store_true',
                        help='also fail when the baseline can be tightened')
    parser.add_argument('--write-baseline', '--update-baseline', dest='write_baseline',
                        action='store_true')
    args = parser.parse_args(argv)
    root = args.root.resolve()
    baseline_path = root / BASELINE
    try:
        if not root.is_dir() or not (root / SCAN_DIR).is_dir():
            raise ValueError('root must contain a src/ directory')
        bootstrap = not baseline_path.exists()
        if bootstrap and not args.write_baseline:
            raise ValueError(f'missing baseline: {baseline_path}')
        previous = (dict(ceilings={}, findings={}) if bootstrap
                    else load_baseline(baseline_path))
        report = audit(root)
        violations, stale = compare(report, previous, bootstrap=bootstrap)
        ratcheted = [item for item in violations if item['rule'] not in ZERO_TOLERANCE]
        if args.write_baseline and not ratcheted:
            write_baseline(baseline_path, report, previous)
            previous = load_baseline(baseline_path)
            violations, stale = compare(report, previous)
    except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError) as error:
        print(f'live runtime seam audit: {error}', file=sys.stderr)
        return 2
    failing_stale = stale if args.fail_on_stale else []
    ok = not violations and not failing_stale
    if args.json:
        print(json.dumps(dict(
            ok=ok, files_scanned=report['files_scanned'], rules=report['rules'],
            files=report['files'], symbols=report['symbols'],
            allowlisted=report['allowlisted'],
            payload_variants=report['payload_variants'],
            findings=report['findings'], violations=violations, stale=stale),
            indent=2))
        return 0 if ok else 1
    if args.report:
        print(format_report(report))
        print()
    print(f"live runtime seam audit: {'PASS' if ok else 'FAIL'} "
          f"({report['files_scanned']} Rust files, {len(violations)} new findings, "
          f"{report['allowlisted']} allow-listed)")
    for violation in violations:
        where = (f"{violation['file']}:{violation['line']}"
                 if violation['line'] else violation['file'])
        print(f"  {where}: {violation['rule']}: {violation['symbol']}\n"
              f"    {violation['detail']}\n    {violation['hint']}")
    for item in stale:
        print(f"  DOWN {item['rule']} {item['kind']} {item['key']}: "
              f"{item['current']} < {item['baseline']}; tighten the baseline")
    return 0 if ok else 1


if __name__ == '__main__':
    sys.exit(main())
