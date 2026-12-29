#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Keep worldgen free of the five structural defect classes that keep regressing parity.

Every worldgen parity bug this project re-fixes has the same shape: the port writes a
*plausible* expression where vanilla wrote a different one, and no unit test can see it
because the wrong expression only differs for the seeds and boxes the test never builds.
`OreFeature.shouldSkipAirCheck` was inverted to `nextFloat() >= chance`; the Wave-3
surface scan called `surface_mats` from inside `max_extension_top` and the lazy mutation
reordered the section fill `(39,46)/(38,44)`; `BasaltColumnsFeature` walked its footprint
z-fastest where `BlockPos.betweenClosed` walks x-fastest.

This gate looks for the shape, with five orthogonal structural rules over the worldgen
production Rust modules (``WORLDGEN_FILES``, comments and ``#[cfg(test)]`` items stripped):

1. ``inverted_float_chance_compare`` — ``next_f32() >=`` / ``next_f64() >=`` /
   ``next_float() >=`` / ``next_double() >=``. Vanilla's chance test is
   ``RandomSource.nextFloat() < p``; ``>=`` is mechanically ``!(x < p)``, so it is the
   reliable inversion signal (``next_f32() > p`` is a *different* vanilla comparison and
   a legitimate shape, so it is not reported). Three shapes are reported and named
   separately in the message: a value/acceptance position (the OreFeature bug), a
   ``while``/``for`` condition (the loop repeats on the complement, so which iterations run
   differs per seed), and a negated early-exit gate
   (``if gate || rng.next_f32() >= p { continue/return/break }``). The early-exit gate is
   the only one that *can* be vanilla — it draws the same float and runs the same cells when
   vanilla's ``<`` test selected the work branch — but it cannot be waved through by shape,
   because ``OreFeature.shouldSkipAirCheck`` was exactly that shape and was inverted. Each
   documented site is an ``ALLOW`` entry that names the bytecode, so a new gate in the same
   function is still reported.
   Vanilla owner: ``RandomSource.nextFloat``/``nextDouble``. Megu owner: the feature
   placement gate in ``worldgen/src/feature.rs`` and the decorator RNG gate in ``worldgen/src/tree.rs``.
2. ``lazy_surface_mats_in_section_gate`` — ``surface_mats(`` / ``build_surface_mats(``
   called from a section-skip or height-bound query (``max_extension_top``,
   ``section_*``, ``height_*``). ``ChunkCols::surface_mats`` is a lazy memo whose build
   mutates ``wtop``/``aq_sched``; asking it from a *bound* query memoises the scan before
   the fill order that depends on those fields is decided. The rule is structural: the
   owning function name decides, so a new gate is covered the day it is written.
   Vanilla owner: the frozen ``buildSurface`` pass. Megu owner: ``ChunkCols::surface_mats``
   and its section-bound callers in ``worldgen/src/worldgen.rs``.
3. ``between_closed_axis_order`` — a nested ``for x { ... for z {`` pair, i.e. z iterating
   fastest, where vanilla's ``BlockPos.betweenClosed`` (``jd$4.computeNext``) decodes
   ``x = minX + i % sizeX`` and therefore advances x fastest, then y, then z. Two shapes
   are reported: a loop whose adjacent comment *claims* betweenClosed ordering (the claim
   is contradicted by the nesting — always a defect), and an RNG-drawing box walk with no
   enclosing y loop. Vanilla does write explicit y/x/z triple nests (the mined-shaft
   collapse sweep), so a pair nested inside a y loop is the documented vanilla shape and
   is left alone; a verified bytecode nest that really is z-fastest is allow-listed with
   its citation instead of being silently accepted.
   Vanilla owner: ``BlockPos.betweenClosed`` / ``betweenClosedStream``. Megu owner: the
   footprint walks in ``worldgen/src/feature.rs`` and the box fills in the structure modules.
4. ``silent_zero_block_fallback`` — ``.unwrap_or(0)`` / ``.unwrap_or_default()`` closing a
   ``state_of(`` / ``block_id_of(`` / ``checked_state(`` lookup. Block state id 0 is air,
   so a missing vanilla block becomes air with no log and no failure: the feature then
   places nothing and the chunk silently diverges.
   Vanilla owner: ``BlockStateParser``/registry lookup, which throws. Megu owner: the
   ``BReg`` lookup seam and every caller that swallows its ``None``.
5. ``worldgen_float_non_vanilla_trunc`` — ``as i32`` / ``as i64`` on a signed float
   expression with no ``.floor()`` / ``.ceil()`` / ``.round()`` / ``.trunc()``. Rust casts
   truncate toward zero, so ``(-0.3f64) as i32 == 0`` where ``Mth.floor(-0.3) == -1``;
   every coordinate, noise and height expression that crosses zero lands one block off.
   The rule is tuned narrowly: the operand is the maximal postfix expression before the
   cast, and it is only reported when it carries a float construction of its own (float
   literal, float suffix, ``as f32``/``as f64``, a float-returning call). Integer casts
   (``usize as i32``, ``height as i32``) therefore never match, and a pure codec read —
   ``row.get("y").map(J::num).unwrap_or(0.0)`` — is excluded because vanilla's own
   ``GsonHelper.getAsInt`` is ``intValue()``, i.e. the same truncation.
   Vanilla owner: ``Mth.floor``/``Mth.ceil``. Megu owner: the coordinate and noise maths in
   ``worldgen/src/generation_math.rs`` and the feature geometry in ``worldgen/src/feature.rs``.

All rules run on masked source: comments and every ``#[cfg(test)]``-attributed item are
blanked with offsets and newlines preserved, so a call site that only exists under test or
inside a comment can never satisfy, or inflate, a check. The ``betweenClosed`` claim check
reads the comments deliberately — the claim is the thing being contradicted.

Usage:
    tools/worldgen_parity_defect_audit.py                  # verify against the baseline
    tools/worldgen_parity_defect_audit.py --report         # per-rule census + worst offenders
    tools/worldgen_parity_defect_audit.py --json           # machine-readable report
    tools/worldgen_parity_defect_audit.py --fail-on-stale  # also fail when debt was fixed
    tools/worldgen_parity_defect_audit.py --write-baseline # record the current census
    tools/worldgen_parity_defect_audit.py --root DIR
Exit: 0 pass, 1 regression (or stale baseline under ``--fail-on-stale``),
2 invalid input, unreadable baseline/source, or a missing worldgen module.
"""

import argparse
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import live_runtime_seam_audit as seam

ROOT = Path(__file__).resolve().parents[1]
BASELINE = Path('audit/worldgen_parity_defect_baseline.json')

# The worldgen production modules. A missing entry is an error rather than a shrink: a
# renamed module must not silently drop out of the census.
WORLDGEN_FILES = (
    'worldgen/src/worldgen.rs',
    'worldgen/src/feature.rs',
    'worldgen/src/tree.rs',
    'worldgen/src/generation_providers.rs',
    'worldgen/src/generation_math.rs',
    'worldgen/src/generation_context.rs',
    'worldgen/src/generation_leaf_queue.rs',
    'worldgen/src/structure_pipeline.rs',
    'worldgen/src/structure_template.rs',
    'worldgen/src/structure_placement.rs',
    'worldgen/src/structure_transform.rs',
    'worldgen/src/jigsaw_structures.rs',
    'worldgen/src/fortress_monument.rs',
    'worldgen/src/stronghold_structures.rs',
    'worldgen/src/mineshaft.rs',
    'worldgen/src/mineshaft_layout.rs',
    'worldgen/src/mineshaft_piece.rs',
    'worldgen/src/single_piece_structures.rs',
    'worldgen/src/template_structures.rs',
    'src/persistence/anvil_io.rs',
)

RULE_CHANCE = 'inverted_float_chance_compare'
RULE_SURFACE = 'lazy_surface_mats_in_section_gate'
RULE_AXIS = 'between_closed_axis_order'
RULE_ZERO = 'silent_zero_block_fallback'
RULE_TRUNC = 'worldgen_float_non_vanilla_trunc'
RULES = (RULE_CHANCE, RULE_SURFACE, RULE_AXIS, RULE_ZERO, RULE_TRUNC)

HINTS = {
    RULE_CHANCE: ('Write vanilla\'s `nextFloat() < chance` acceptance test; a negated '
                  'early-exit gate is the only equivalent shape'),
    RULE_SURFACE: ('Decide the section bound without building the lazy surface scan; the '
                   'memo mutates `wtop`/`aq_sched` and the later fill order depends on them'),
    RULE_AXIS: ('Walk the box in `BlockPos.betweenClosed` order: x fastest, then y, then z '
                '(z is the outer loop). If the bytecode really is an explicit `for x { for '
                'z {` nest, allow-list it with the citation'),
    RULE_ZERO: ('Fail closed on a missing block: propagate the `None`, or log the miss. A '
                'silent air fallback places nothing and diverges the chunk'),
    RULE_TRUNC: ('Round with `.floor()`/`.ceil()`/`.round()` before the integer cast; `as` '
                 'truncates toward zero and Vanilla `Mth.floor` does not'),
}

# ---------------------------------------------------------------------------------------
# Rule 1 — inverted float chance compare
# ---------------------------------------------------------------------------------------

# `>=` is the only comparison that is mechanically `!(x < p)`, so only `>=` is reported.
# `> p` is vanilla's own other comparison and is left alone.
CHANCE_COMPARE = re.compile(
    r'(?<![\w])(?:next_f32|next_f64|next_float|next_double)\s*\(\s*\)\s*>=\s*'
    r'([^\n;{}]*)')
# A degenerate bound cannot express a chance: `>= 0.0` is always true and `>= 1.0` never.
DEGENERATE_BOUND = re.compile(r'^(?:0\.0*|1\.0*|0|1)(?![\d.])')
IF_HEAD = re.compile(r'(?<![\w.])if\b')
# A consequent block that only terminates is the *shape* of vanilla's `< p` acceptance
# negated into an early exit. It is named in the message so the reader knows which review
# applies, but the shape is not a licence: `OreFeature.shouldSkipAirCheck` was exactly this
# shape and was inverted, so a documented site needs an ALLOW entry with its citation.
PURE_EXIT = re.compile(r'\A\s*\{\s*(?:continue|break|return)\b[^;{}]*;?\s*\}\s*\Z')


def body_brace(syntax, index):
    """Index of the ``{`` opening the first block at or after ``index``, or None."""
    task = index
    while task < len(syntax):
        char = syntax[task]
        if char in '([':
            stop = seam.scan_balanced(syntax, task)
            if stop < 0:
                return None
            task = stop
            continue
        if char == '{':
            return task
        if char == ';':
            return None
        task += 1
    return None


def early_exit_gate(syntax, offset):
    """True when ``offset`` sits in an ``if`` condition whose block only exits.

    Classifies the shape for the finding's message; it never absolves the site, because the
    same shape accepts the complement of vanilla's cells when the branch polarity is wrong.
    """
    brace = None
    for match in IF_HEAD.finditer(syntax, 0, offset + 1):
        candidate = body_brace(syntax, match.end())
        if candidate is None or not match.end() < offset < candidate:
            continue
        brace = candidate
    if brace is None:
        return False
    block = seam.scan_balanced(syntax, brace)
    if block <= 0:
        return False
    return PURE_EXIT.match(syntax[brace:block]) is not None


LOOP_HEAD = re.compile(r'(?<![\w.])(?:while|for|loop)\b')


def loop_gate(syntax, offset):
    """True when ``offset`` sits in a ``while``/``for`` condition."""
    for match in LOOP_HEAD.finditer(syntax, 0, offset + 1):
        brace = body_brace(syntax, match.end())
        if brace is None or not match.end() < offset < brace:
            continue
        return True
    return False


def rule_inverted_float_chance_compare(source):
    """``next_f32() >= p`` in a value or loop-gate position."""
    findings = []
    for match in CHANCE_COMPARE.finditer(source.syntax):
        bound = match.group(1).strip()
        if not bound or DEGENERATE_BOUND.match(bound):
            continue
        symbol = qualname_at(source, match.start())
        snippet = source.snippet(match.start())
        reason = allow_reason(RULE_CHANCE, source.path, symbol, snippet)
        # An early-exit gate is *not* self-evidently correct: `if rnd() >= p { skip }`
        # selects the same cells as vanilla's `if (rnd() < p) { work }` only when vanilla
        # selected the work branch in the positive form. `OreFeature.shouldSkipAirCheck`
        # was exactly this shape inverted, so the gate is documented per site in ALLOW
        # rather than waved through by the shape.
        if reason is not None:
            detail = f'allow-listed: {reason}'
        elif early_exit_gate(source.syntax, match.start()):
            detail = (f'`>= {bound}` in a negated early-exit gate: correct only if vanilla '
                      f'`nextFloat() < {bound}` selected the *work* branch. Cite the '
                      f'bytecode and add an allow-list entry, or write the test in place')
        elif loop_gate(source.syntax, match.start()):
            detail = (f'`>= {bound}` in a loop condition: the loop repeats on the '
                      f'complement of vanilla `nextFloat() < {bound}`, so which iterations '
                      f'run differs per seed even at the same rate')
        else:
            detail = (f'`>= {bound}` inverts vanilla `nextFloat() < {bound}`: the accepted '
                      f'cells are the complement of vanilla\'s')
        findings.append(dict(
            rule=RULE_CHANCE, file=source.path, line=source.line(match.start()),
            offset=match.start(), symbol=symbol, snippet=snippet, allowed=reason is not None,
            detail=detail))
    return findings


# ---------------------------------------------------------------------------------------
# Rule 2 — lazy surface scan inside a section/height bound query
# ---------------------------------------------------------------------------------------

SECTION_GATE = re.compile(r'^(?:section_|height_)|extension_top$')
SURFACE_MATS_CALL = re.compile(r'(?<![\w])(?:build_)?surface_mats\s*\(')


def rule_lazy_surface_mats_in_section_gate(source):
    """``surface_mats(`` called from a section-skip or height-bound query."""
    findings = []
    for item in source.items:
        if item.kind != 'fn' or not SECTION_GATE.search(item.name):
            continue
        body = source.syntax[item.body_start:item.body_end]
        for match in SURFACE_MATS_CALL.finditer(body):
            offset = item.body_start + match.start()
            symbol = qualname_at(source, offset)
            snippet = source.snippet(offset)
            reason = allow_reason(RULE_SURFACE, source.path, symbol, snippet)
            findings.append(dict(
                rule=RULE_SURFACE, file=source.path, line=source.line(offset),
                offset=offset, symbol=symbol, snippet=snippet,
                allowed=reason is not None,
                detail=(f'allow-listed: {reason}' if reason else
                        f'`{item.name}` is a section/height bound query, but '
                        f'`surface_mats` is a lazy memo whose build mutates '
                        f'`wtop`/`aq_sched`; asking it here fixes the scan before the '
                        f'fill order that reads those fields is decided')))
    return findings


# ---------------------------------------------------------------------------------------
# Rule 3 — BlockPos.betweenClosed axis order
# ---------------------------------------------------------------------------------------

FOR_HEAD = re.compile(r'(?<![\w.])for\s+([A-Za-z_]\w*)\s+in\b')
AXIS_SUFFIX = re.compile(r'([xyz])\d*\Z')
RNG_DRAW = re.compile(r'(?<![\w])(?:next_f32|next_f64|next_float|next_double|next_bound'
                      r'|next_int|next_bool)\s*\(')
BETWEEN_CLOSED_CLAIM = re.compile(r'between[ _]?closed', re.I)


def axis_of(name):
    """``x``/``y``/``z`` for a coordinate loop variable, else None."""
    match = AXIS_SUFFIX.search(name)
    return match.group(1) if match else None


def adjacent_comment(text, offset):
    """The contiguous ``//`` comment lines immediately above ``offset``."""
    head = text.rfind('\n', 0, offset) + 1
    lines = []
    while head > 0:
        previous = text.rfind('\n', 0, head - 1) + 1
        line = text[previous:head].strip()
        if not line:
            break
        if line.startswith('//') or line.startswith('*') or line.startswith('/*'):
            lines.append(line)
            head = previous
            continue
        break
    return '\n'.join(reversed(lines))


def doc_comment(text, source, offset):
    """The contiguous ``///`` block immediately above the item containing ``offset``.

    A footprint walk usually cites its vanilla order in the *function* documentation, not
    beside the loop, so the claim is read from both places. The item is located by its own
    ``fn`` signature so an adjacent unrelated function's doc block is never borrowed.
    """
    chain = seam.enclosing_chain(source.items, offset)
    if not chain:
        return ''
    item = chain[0]
    head = text.rfind(f'fn {item.name}', 0, item.body_start)
    return '' if head < 0 else adjacent_comment(text, head)


def between_closed_claim(source, head):
    """The ``betweenClosed`` claim made about the loop at ``head``, if any."""
    for block in (adjacent_comment(source.text, head), doc_comment(source.text, source, head)):
        if BETWEEN_CLOSED_CLAIM.search(block):
            return True
    return False


def loop_spans(syntax):
    """``(var, axis, head, body_start, body_end)`` for every simple ``for`` loop."""
    spans = []
    for match in FOR_HEAD.finditer(syntax):
        body = body_brace(syntax, match.end())
        if body is None:
            continue
        stop = seam.scan_balanced(syntax, body)
        if stop <= 0:
            continue
        spans.append((match.group(1), axis_of(match.group(1)), match.start(), body, stop))
    return spans


def rule_between_closed_axis_order(source):
    """A z-fastest box walk where vanilla walks ``betweenClosed`` x-fastest."""
    findings = []
    spans = loop_spans(source.syntax)
    for var, axis, head, body, stop in spans:
        if axis != 'x':
            continue
        inner = next((item for item in spans
                      if item[1] == 'z' and body <= item[2] < stop), None)
        if inner is None:
            continue
        claim = between_closed_claim(source, head)
        draws = RNG_DRAW.search(source.syntax, body, stop) is not None
        nested_in_y = any(item[1] == 'y' and item[3] <= head < item[4] for item in spans)
        if not claim and not draws:
            continue
        if not claim and nested_in_y:
            continue
        snippet = source.snippet(head)
        symbol = qualname_at(source, head)
        reason = allow_reason(RULE_AXIS, source.path, symbol, snippet)
        findings.append(dict(
            rule=RULE_AXIS, file=source.path, line=source.line(head), offset=head,
            symbol=symbol, snippet=snippet, allowed=reason is not None,
            detail=(f'allow-listed: {reason}' if reason else
                    f'`for {var} {{ ... for {inner[0]} {{` makes z fastest'
                    + (' and the comment claims `betweenClosed` ordering, which visits x '
                       'fastest'
                       if claim else
                       ' while the body draws the RNG, so the draw order is z-fastest and '
                       '`betweenClosed` binds x-fastest'))))
    return findings


# ---------------------------------------------------------------------------------------
# Rule 4 — silent zero/air fallback on a block lookup
# ---------------------------------------------------------------------------------------

ZERO_FALLBACK = re.compile(r'\.\s*(?:unwrap_or\s*\(\s*(?:0|0u(?:8|16|32|64))\s*\)'
                           r'|unwrap_or_default\s*\(\s*\))')
BLOCK_LOOKUP = re.compile(r'(?<![\w])(?:state_of|block_id_of|checked_state|bs_state)\s*\(')


def receiver_prefix(syntax, offset):
    """The postfix expression ending at ``offset``, bounded by the statement."""
    index = offset - 1
    depth = 0
    while index >= 0:
        char = syntax[index]
        if char in ')]':
            depth += 1
        elif char in '([':
            if depth == 0:
                return syntax[index + 1:offset]
            depth -= 1
        elif depth == 0 and char in ';,{}=<>+-*/%&|^!':
            return syntax[index + 1:offset]
        index -= 1
    return syntax[:offset]


def rule_silent_zero_block_fallback(source):
    """``.unwrap_or(0)`` closing a block-state or block-id lookup."""
    findings = []
    for match in ZERO_FALLBACK.finditer(source.syntax):
        prefix = receiver_prefix(source.syntax, match.start()).strip()
        if not BLOCK_LOOKUP.search(prefix):
            continue
        symbol = qualname_at(source, match.start())
        snippet = source.snippet(match.start())
        reason = allow_reason(RULE_ZERO, source.path, symbol, snippet)
        findings.append(dict(
            rule=RULE_ZERO, file=source.path, line=source.line(match.start()),
            offset=match.start(), symbol=symbol, snippet=snippet,
            allowed=reason is not None,
            detail=(f'allow-listed: {reason}' if reason else
                    'a missing vanilla block becomes air/0 with no log and no failure; '
                    'the feature places nothing and the chunk diverges silently')))
    return findings


# ---------------------------------------------------------------------------------------
# Rule 5 — float truncated by `as` instead of Mth.floor
# ---------------------------------------------------------------------------------------

INT_CAST = re.compile(r'\bas\s+(?:i32|i64)\b')
FLOAT_LITERAL = re.compile(r'(?<![\w.])\d+\.\d|(?<![\w.])\d+\.(?![\w.])|'
                           r'(?<![\w.])\d[\d_]*f(?:32|64)\b')
FLOAT_SHAPE = re.compile(r'next_f(?:32|64)\s*\(|next_(?:float|double)\s*\(|'
                         r'\bas\s+f(?:32|64)\b|(?<![\w])f(?:32|64)\s*::|'
                         r'\.(?:sqrt|powf|powi|mul_add|exp|ln|sin|cos|tan|abs'
                         r'|to_degrees|to_radians)\s*\(|'
                         r'(?<![\w])(?:mth_sin|mth_cos|mth_next_f|lmap|lerp|lerp2|lerp3)\s*\(')
ROUNDED = re.compile(r'\.(?:floor|ceil|round|trunc)\s*\(')
# Vanilla's own `GsonHelper.getAsInt` is `JsonPrimitive.getAsNumber().intValue()`, i.e. the
# same truncation, so a bare codec numeric read is faithful rather than a defect.
CODEC_NUMBER = re.compile(r'(?<![\w])(?:J::num|jnum|j_num|number)\b|'
                          r'\bnum\s*\(\s*\)|\.as_f(?:32|64)\s*\(')
# A file-scope `const X: f32` is unambiguously a float in every expression that names it, so
# it is a float construction even though no literal appears at the cast. Function-scope
# `let`/parameter names are deliberately *not* collected: a same-named integer binding in
# another function would turn the rule into a shadowing check.
FLOAT_CONSTANT = re.compile(r'(?<![\w])(?:const|static)\s+(?:mut\s+)?([A-Za-z_]\w*)'
                            r'\s*:\s*f(?:32|64)\b')
ARITHMETIC = re.compile(r'(?<![:<])[-+*/%](?![:>])')


def outer_form(text):
    """``text`` with redundant outer parentheses and every inner group removed.

    ``(a * 2.0)`` must still read as arithmetic: dropping the wrapper first is what
    separates a computed float from a bare ``unwrap_or(0.0)`` codec read.
    """
    while len(text) > 1 and text[0] == '(' and seam.scan_balanced(text, 0) == len(text):
        text = text[1:-1]
    return strip_groups(text)


def strip_groups(text):
    """``text`` with every balanced ``(...)``/``[...]`` group removed."""
    out = []
    depth = 0
    for char in text:
        if char in '([':
            depth += 1
        elif char in ')]':
            depth = max(0, depth - 1)
        elif depth == 0:
            out.append(char)
    return ''.join(out)


def rule_worldgen_float_non_vanilla_trunc(source):
    """``as i32``/``as i64`` on a signed float expression with no rounding call."""
    findings = []
    constants = FLOAT_CONSTANT.findall(source.syntax)
    name = (re.compile(r'(?<![\w])(?:' + '|'.join(sorted(set(constants), key=len,
                                                         reverse=True)) + r')(?![\w])')
            if constants else None)
    for match in INT_CAST.finditer(source.syntax):
        operand = receiver_prefix(source.syntax, match.start()).strip()
        if not operand or ROUNDED.search(operand):
            continue
        if not (FLOAT_LITERAL.search(operand) or FLOAT_SHAPE.search(operand)
                or (name is not None and name.search(operand))):
            continue
        if CODEC_NUMBER.search(operand) and not ARITHMETIC.search(outer_form(operand)):
            continue
        symbol = qualname_at(source, match.start())
        snippet = source.snippet(match.start())
        reason = allow_reason(RULE_TRUNC, source.path, symbol, snippet)
        findings.append(dict(
            rule=RULE_TRUNC, file=source.path, line=source.line(match.start()),
            offset=match.start(), symbol=symbol, snippet=snippet,
            allowed=reason is not None,
            detail=(f'allow-listed: {reason}' if reason else
                    f'`{operand[:70]}` is a float cast with no rounding: `as` truncates '
                    f'toward zero, so a negative value lands where `Mth.floor` would not')))
    return findings


# ---------------------------------------------------------------------------------------
# Allow-list
# ---------------------------------------------------------------------------------------

# (rule, file, symbol, source-line pattern, reason). Every entry states the bytecode that
# makes the flagged shape vanilla, and is matched on the reporting line so a *new* instance
# in the same function is still reported. An entry that matches nothing is stale, so the
# list cannot rot into a blanket exemption.
ALLOW = (
    (RULE_CHANCE, 'worldgen/src/feature.rs', 'ore_air_discard_ok', r'r\.next_f32\(\) >= discard',
     '`OreFeature.shouldSkipAirCheck` (`ecz.a(ayw,float)` @16-31) skips the neighbour scan on '
     '`nextFloat() >= chance`: `fcmpl` compares the already-pushed float against the chance, '
     'so the `<` branch is the no-skip arm. `tests/data/ore_air_1211.tsv` is a direct pinned-class oracle'),
    (RULE_CHANCE, 'worldgen/src/tree.rs', 'Deco::run', r'rng\.next_f32\(\) >= \*prob \{',
     'the branch polarity, not the probability, is inverted: `if gate { return }` draws '
     'the identical float and then runs vanilla `nextFloat() < prob` body for the '
     'complement, which is `Decorator`\'s accept path'),
    (RULE_CHANCE, 'worldgen/src/tree.rs', 'gen_tree', r'rng\.next_f32\(\) >= \*prob \{',
     'the single-roll decorator gate is negated into `continue` so a rejected roll skips '
     '`decorator_list` allocation; the draw and the accepted rolls are vanilla\'s'),
    (RULE_CHANCE, 'worldgen/src/mineshaft_piece.rs', "Writer<'_, '_>::cobweb",
     r'random\.next_f32\(\) >= chance \{',
     '`MineshaftPieces.Corridor.cobweb` places on `nextFloat() < chance`; the port '
     'terminates on the complement and places in the same cells'),
    (RULE_CHANCE, 'worldgen/src/template_structures.rs', 'mossify_stone',
     r'rng\.next_f32\(\) >= 0\.5 \{',
     '`BlockAgeProcessor.mossifyStone` returns empty on the half that fails its '
     '`nextFloat() < 0.5F` staircase gate; the early return is the same half'),
    (RULE_CHANCE, 'worldgen/src/template_structures.rs', 'mossify_stairs',
     r'rng\.next_f32\(\) >= 0\.5 \{',
     '`BlockAgeProcessor.mossifyStairs` shares the staircase gate with `mossifyStone`, '
     'negated into the same early return'),
    (RULE_CHANCE, 'worldgen/src/template_structures.rs', 'maybe_leaves',
     r'rng\.next_f32\(\) >= 0\.5 \{',
     '`RuinedPortalPiece.maybeAddLeaves` bails on the half that fails its '
     '`nextFloat() < 0.5F` gate; the leaves land on the same half'),
    (RULE_CHANCE, 'worldgen/src/template_structures.rs', 'Piece::portal_base',
     r'rng\.next_f64\(\) >= f64::from\(WEIGHTS',
     '`RuinedPortalStructure` weights are cumulative and vanilla rejects the complement of '
     '`nextDouble() < weight`; the `continue` skips the same cells'),
    (RULE_AXIS, 'worldgen/src/feature.rs', 'gen_basalt_pillar', r'for dx in -3i32\.\.=3',
     'BasaltPillarFeature (`ebj.a`) is an explicit `for dx { for dz {` over -3..=3 in the '
     'bytecode, so z fastest is the vanilla nesting here and not a `betweenClosed` walk'),
    (RULE_AXIS, 'worldgen/src/feature.rs', 'DripSpike::build', r'for dx in -self\.radius\.\.=self\.radius',
     'LargeDripstoneFeature.LargeDripstone.placeBlocks (`ecq$a.a`) is an explicit '
     '`for (dx = -r..=r) { for (dz = -r..=r) {` nest in 1.21.1 bytecode, not `betweenClosed`'),
    (RULE_AXIS, 'worldgen/src/feature.rs', 'coral_mushroom', r'for lx in 0\.\.=xb',
     'CoralMushroomFeature.placeFeature (`ebt.a`) is an explicit `for (x) { for (y) { for (z)` '
     'nest in 1.21.1 bytecode, not `betweenClosed`'),
    (RULE_AXIS, 'worldgen/src/feature.rs', 'huge_fungus_stem', r'for dx in -r\.\.=r',
     'HugeFungusFeature.placeStem (`ech.a`) is an explicit `for (x) { for (z) {` nest in '
     '1.21.1 bytecode, not `betweenClosed`'),
    (RULE_AXIS, 'worldgen/src/feature.rs', 'gen_ice_spike', r'for dx in -bottom_r\.\.=bottom_r',
     'IceSpikeFeature.place (`ecn.a`) bottom drill is an explicit `for (dx) { for (dz) {` '
     'nest in 1.21.1 bytecode, not `betweenClosed`'),
    (RULE_AXIS, 'worldgen/src/feature.rs', 'gen_cf', r'for dx in -xr\.\.=xr',
     'VegetationPatchFeature.placeGroundPatch (`edu.a`) is an explicit `for (dx) { for (dz) {` '
     'nest in 1.21.1 bytecode, not `betweenClosed`'),
    (RULE_AXIS, 'worldgen/src/feature.rs', 'gen_cf', r'for x in 0\.\.16usize',
     'LakeFeature.place (`eco.a`) barrier pass is an explicit `for (x = 0..16) { for (z = 0..16) {` '
     'nest in 1.21.1 bytecode, not `betweenClosed`'),
    (RULE_AXIS, 'worldgen/src/feature.rs', 'gen_cf', r'for dx in min_x\.\.=max_x',
     'MonsterRoomFeature.place (`ecv.a`) is an explicit `for (dx) { for (dy) { for (dz) {` '
     'nest in 1.21.1 bytecode, not `betweenClosed`'),
    (RULE_AXIS, 'worldgen/src/feature.rs', 'compute_carve_chunk', r'for ox in tx - 8\.\.=tx \+ 8',
     'ChunkGenerator.applyCarvers (`dui.a`) scans neighbor chunks in explicit `for (ox) { for (oz) {` '
     'order in 1.21.1 bytecode, not `betweenClosed`'),
    (RULE_AXIS, 'worldgen/src/template_structures.rs', 'Piece::portal_base', r'for dx in center\.0 - n\.\.=center\.0 \+ n',
     'RuinedPortalPiece.placeNetherrackBase (`emv.b`) uses an explicit `for (dx) { for (dz) {` '
     'nest in 1.21.1 bytecode, not `betweenClosed` (verified against M2 native ruined_portal captures)'),
    (RULE_AXIS, 'worldgen/src/fortress_monument.rs', 'monument_simple_top', r'for x in 1\.\.=6',
     'OceanMonumentPieces.OceanMonumentSimpleTopRoom.postProcess (`emd$p.a`) uses an explicit '
     '`for (x = 1..=6) { for (z = 1..=6) {` nest in 1.21.1 bytecode, not `betweenClosed`'),
    (RULE_AXIS, 'worldgen/src/single_piece_structures.rs', 'DesertPyramidPiece::post_process_with_heightmap', r'for lx in roof_x0\.\.=roof_x1',
     'DesertPyramidPiece.placeCollapsedRoof (`ekz.a`) uses an explicit `for (x) { for (z) {` '
     'nest in 1.21.1 bytecode, not `betweenClosed`'),
    (RULE_AXIS, 'worldgen/src/tree.rs', 'TrunkPl::generate', r'for ox in -1\.\.=2',
     'DarkOakTrunkPlacer.placeTrunk (`ehg.a`) uses an explicit `for (ox = -1..=2) { for (oz = -1..=2) {` '
     'nest in 1.21.1 bytecode, not `betweenClosed` (verified against M2 native dark_oak captures)'),
    (RULE_AXIS, 'worldgen/src/tree.rs', 'poplar_rhombus', r'for x in -r\.\.=\(r \+ i\)',
     'FoliagePlacer.placeLeavesRow (`egk.a` / `DarkOakFoliagePlacer`) uses an explicit '
     '`for (x = -r..=r+i) { for (z = -r..=r+i) {` nest in 1.21.1 bytecode, not `betweenClosed`'),
    (RULE_TRUNC, 'worldgen/src/generation_math.rs', 'mth_cos', r'sin_table\(\)\[',
     'vanilla `Mth.cos` is `COS[(int)(value * 10430.378F + 16384.0F) & 65535]`: the int '
     'cast *is* the table-index narrowing, so no floor is possible or wanted'),
    (RULE_TRUNC, 'worldgen/src/generation_math.rs', 'mth_sin', r'sin_table\(\)\[',
     'vanilla `Mth.sin` is `SIN[(int)(value * 10430.378F) & 65535]`: the int cast *is* the '
     'table-index narrowing, so no floor is possible or wanted'),
    (RULE_TRUNC, 'worldgen/src/tree.rs', 'mega_jungle_spiral_offsets', r'\(1\.5f32 \+ mth_(?:cos|sin)\(',
     'vanilla `MegaJungleTrunkPlacer.placeTrunk` (`ehk.a` @75-103) computes `(int)(1.5F + '
     'Mth.cos/sin(angle) * step)` with Java `f2i` truncation toward zero, not `Mth.floor`'),
)


def allow_reason(rule, path, symbol, snippet):
    """The reason an allow-list entry covers this occurrence, else None."""
    return next((entry[4] for entry in ALLOW
                 if entry[0] == rule and entry[1] == path and entry[2] == symbol
                 and re.search(entry[3], snippet)), None)


# ---------------------------------------------------------------------------------------
# Driver
# ---------------------------------------------------------------------------------------

def qualname_at(source, offset):
    """``Impl::fn`` for the innermost item containing ``offset``."""
    return seam.qualname(seam.enclosing_chain(source.items, offset))


def worldgen_sources(root):
    """Every ``WORLDGEN_FILES`` module that exists, masked, keyed by relative path."""
    sources = {}
    missing = []
    for path in WORLDGEN_FILES:
        file = Path(root) / path
        if not file.is_file():
            missing.append(path)
            continue
        sources[path] = seam.Source(path, file.read_text(encoding='utf-8'))
    return sources, missing


RULE_FUNCTIONS = (
    (RULE_CHANCE, rule_inverted_float_chance_compare),
    (RULE_SURFACE, rule_lazy_surface_mats_in_section_gate),
    (RULE_AXIS, rule_between_closed_axis_order),
    (RULE_ZERO, rule_silent_zero_block_fallback),
    (RULE_TRUNC, rule_worldgen_float_non_vanilla_trunc),
)


def audit(root):
    """Run every rule over the worldgen modules and return the census."""
    sources, missing = worldgen_sources(root)
    findings = []
    for path in sorted(sources):
        source = sources[path]
        for _, rule in RULE_FUNCTIONS:
            findings.extend(rule(source))
    findings.sort(key=lambda item: (RULES.index(item['rule']), item['file'],
                                    item['line'], item['symbol']))
    report = dict(
        files_scanned=len(sources), missing=missing,
        rules={rule: 0 for rule in RULES}, files={rule: {} for rule in RULES},
        symbols={rule: {} for rule in RULES}, allowlisted=0, allow_hits=set(),
        findings=findings)
    for finding in findings:
        if finding['allowed']:
            report['allowlisted'] += 1
            report['allow_hits'].add((finding['rule'], finding['file'],
                                      finding['symbol']))
            continue
        report['rules'][finding['rule']] += 1
        files = report['files'][finding['rule']]
        files[finding['file']] = files.get(finding['file'], 0) + 1
        key = f"{finding['file']}::{finding['symbol']}"
        symbols = report['symbols'][finding['rule']]
        symbols[key] = symbols.get(key, 0) + 1
    return report


def compare(report, baseline, bootstrap=False):
    """Ratchet the live census against the recorded baseline.

    ``bootstrap`` records the first census on a tree that has no baseline yet; nothing can
    be a regression when there is nothing recorded. Every other run compares strictly, so
    ``--write-baseline`` can only ever lower a count.
    """
    violations = []
    stale = []
    if bootstrap:
        return violations, stale
    ceilings = baseline.get('ceilings', {})
    fingerprints = baseline.get('findings', {})
    for rule in RULES:
        limit_symbols = fingerprints.get(rule, {})
        limit_files = ceilings.get(rule, {})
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
            # A fingerprint already reports a per-function drop; the file ceiling only
            # adds information when no fingerprint covers the file.
            if current >= allowed or any(key.startswith(f'{file}::')
                                         for key in limit_symbols):
                continue
            stale.append(dict(rule=rule, key=file, current=current,
                              baseline=allowed, kind='ceiling'))
    for rule, path, symbol, _pattern, reason in ALLOW:
        if (rule, path, symbol) not in report['allow_hits']:
            stale.append(dict(rule=rule, key=f'{path}::{symbol}', current=0, baseline=1,
                              kind='allow-list',
                              detail=f'allow-list entry no longer matches: {reason}'))
    return violations, stale


def load_baseline(path):
    """Read and validate ``audit/worldgen_parity_defect_baseline.json``."""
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
    """The per-rule census, the per-file split and the functions carrying the most."""
    lines = [f"{'rule':36} {'findings':>9} {'files':>6}"]
    for rule in RULES:
        lines.append(f'{rule:36} {report["rules"][rule]:>9} '
                     f'{len(report["files"][rule]):>6}')
    lines.append(f'{"allow-listed (verified vanilla shape)":36} '
                 f'{report["allowlisted"]:>9} {"":>6}')
    by_file = sorted(((sum(counts.values()), rule) for rule, counts in report['files'].items()
                      if counts), reverse=True)
    for _count, rule in by_file:
        lines.append('')
        lines.append(f'{rule} by file:')
        for file, hits in sorted(report['files'][rule].items(), key=lambda kv: -kv[1]):
            lines.append(f'  {hits:>3}  {file}')
    offenders = sorted(((count, rule, key) for rule in RULES
                        for key, count in report['symbols'][rule].items()), reverse=True)
    if offenders:
        lines.append('')
        lines.append('worst offenders:')
        for count, rule, key in offenders[:15]:
            lines.append(f'  {count:>3}  {rule:36} {key}')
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
        if not root.is_dir() or not (root / 'src').is_dir():
            raise ValueError('root must contain a src/ directory')
        bootstrap = not baseline_path.exists()
        if bootstrap and not args.write_baseline:
            raise ValueError(f'missing baseline: {baseline_path}')
        previous = dict(ceilings={}, findings={}) if bootstrap else load_baseline(baseline_path)
        report = audit(root)
        if report['missing']:
            raise ValueError('missing worldgen module(s): ' + ', '.join(report['missing']))
        violations, stale = compare(report, previous, bootstrap=bootstrap)
        if args.write_baseline and not violations:
            write_baseline(baseline_path, report, previous)
            previous = load_baseline(baseline_path)
            violations, stale = compare(report, previous)
    except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError) as error:
        print(f'worldgen parity defect audit: {error}', file=sys.stderr)
        return 2
    failing_stale = stale if args.fail_on_stale else []
    ok = not violations and not failing_stale
    if args.json:
        print(json.dumps(dict(
            ok=ok, files_scanned=report['files_scanned'], rules=report['rules'],
            files=report['files'], symbols=report['symbols'],
            allowlisted=report['allowlisted'], findings=report['findings'],
            violations=violations, stale=stale), indent=2))
        return 0 if ok else 1
    if args.report:
        print(format_report(report))
        print()
    print(f"worldgen parity defect audit: {'PASS' if ok else 'FAIL'} "
          f"({report['files_scanned']} worldgen modules, {len(violations)} new findings, "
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
