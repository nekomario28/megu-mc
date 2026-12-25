#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Guard the GPU-dependent test skip seam in `client-gpu`.

A GPU-dependent visual test that cannot get an adapter prints SKIP and returns,
so libtest reports `test result: ok` while nothing was rendered. That is a
false green the suite cannot see, and it is silent by construction: the message
is the only record that the assertion never ran.

`client-gpu/src/renderer.rs::skip_without_gpu` is the one owner of that
decision. It prints the message on an ordinary host and panics under
`MEGU_REQUIRE_GPU=1`, so a lane that asked for pixels goes red instead of green.
`client-gpu/src/renderer.rs::gpu_device_for_test` routes a device request
through it. This audit keeps that ownership.

Rules (over `client-gpu/src/**.rs` and `client-gpu/tests/*.rs`, comments
included, because both are compiled test code):

  gpu_skip_message_owner   a string literal that starts with SKIP/skipping.
                           Only the owner may print one; every other site must
                           call it, or `MEGU_REQUIRE_GPU=1` cannot fail the skip.
                           Scanned in both directories.
  gpu_availability_owner   per function, not per file: a *test-scope* function
                           that acquires a device (`probe_adapters`,
                           `request_gpu_device`, `enumerate_adapters`,
                           `request_device`, `wgpu::Instance::new`) must also
                           call `gpu_device_for_test` or `skip_without_gpu` in
                           that same function, otherwise its device gate has a
                           path that neither skips loudly nor fails.
                           Test scope is every file under `client-gpu/tests/`
                           plus every `#[cfg(test)]` module in
                           `client-gpu/src/`. Production `src/` code is exempt
                           on purpose: `--headless-probe` in
                           `client-gpu/src/main.rs` reports "no GPU" and exits,
                           and `window.rs` requests a device for a real window,
                           which are product behaviour, not a skipped test.

The per-function shape is the point. A file-level check lets one `skip_without_gpu`
call anywhere in a file license every other test in it to return silently on an
absent adapter, and a raw `else { return; }` on `request_gpu_device` is exactly
that silent path. Requiring the guard in the acquiring function means a helper
that returns `Option` has to reach the owner itself (`gpu_device_for_test`), so
no caller can swallow the absence.

Not covered: a test that returns early for a non-device reason (an absent asset,
say). Those are ordinary preconditions, not GPU availability, and the audit would
have to parse intent to tell them apart.

Usage: python3 tools/gpu_skip_audit.py [--root DIR] [--json]
Exit: 0 clean, 1 findings, 2 invalid input (fail closed: a tree without the
scanned directories is an error, never a silent pass).
"""

import argparse
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from hardcode_guard_audit import blank, lex  # noqa: E402  (shared Rust lexer)
from rust_module_files import is_in_rust_module  # noqa: E402

ROOT = Path(__file__).resolve().parents[1]
SCANNED = ('client-gpu/src', 'client-gpu/tests')
TEST_TREE = 'client-gpu/tests'
OWNER_FILE = 'client-gpu/src/renderer.rs'
OWNER_RE = re.compile(r'pub\s+fn\s+skip_without_gpu\s*\(')
SKIP_MESSAGE = re.compile(r'^(?:SKIP|skipping)\b', re.I)
# Every shape that obtains a real device or adapter. `wgpu::Instance::new` is
# included because an instance with no adapter is exactly the silent gate: the
# test builds it, finds nothing, and returns.
ACQUISITION = re.compile(
    r'\b(?:probe_adapters|request_gpu_device|enumerate_adapters|request_adapter'
    r'|request_device)\s*\('
    r'|\bInstance\s*::\s*new\s*\(')
# The two calls that decide what an absent adapter means.
GUARD = re.compile(r'\b(?:gpu_device_for_test|skip_without_gpu)\s*\(')
HINT_MESSAGE = ('Print the skip through client-gpu/src/renderer.rs::skip_without_gpu '
                'so MEGU_REQUIRE_GPU=1 turns it into a failure')
HINT_OWNER = ('Route this function\'s device request through '
              'client-gpu/src/renderer.rs::gpu_device_for_test (or call '
              'skip_without_gpu on its no-device path); an unguarded gate can '
              'pass while rendering nothing')
HINT_OUTSIDE = ('A device request outside any function is a module-scope gate no '
                'test owns; move it into the test that needs it and route it '
                'through gpu_device_for_test')
# `#[cfg(test)]` / `#[cfg(all(test, ...))]` on a module or item.
CFG_TEST = re.compile(r'#\s*\[\s*cfg\s*\(\s*(test|all\s*\([^()]*\))\s*\)\s*\]')
MODULE = re.compile(r'\s*(?:#\s*\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*\{')
FN_NAME = re.compile(r'\bfn\s+(\w+)')
CLOSERS = {'(': ')', '<': '>', '[': ']', '{': '}'}


def literal_text(literal):
    """The content of a Rust string literal, prefix and quotes removed."""
    body = literal
    while body and body[0] in 'br#':
        body = body[1:]
    return body[1:-1] if len(body) >= 2 and body[0] == '"' else body


def structure(masked, literals):
    """`masked` with string literals blanked — braces and parens are syntax only."""
    syntax = list(masked)
    for start, end, _ in literals:
        syntax[start:end] = blank(masked[start:end])
    return ''.join(syntax)


def skip_balanced(syntax, start, opener):
    """Offset just past the `opener` group starting at `start`, or `None`."""
    closer = CLOSERS[opener]
    depth = 0
    for index in range(start, len(syntax)):
        char = syntax[index]
        if char == opener:
            depth += 1
        elif char == closer:
            depth -= 1
            if depth == 0:
                return index + 1
    return None


def owner_span(masked):
    """Offset span of the owner function body, or None when it is absent."""
    match = OWNER_RE.search(masked)
    if match is None:
        return None
    start = masked.find('{', match.end())
    if start < 0:
        return None
    end = skip_balanced(masked, start, '{')
    return (start, len(masked) if end is None else end)


def show(relative):
    """Path style used in findings — always repository-relative POSIX."""
    return relative


def functions(syntax):
    """`(name, def_offset, body_start, body_end)` for every fn with a body."""
    found = []
    for match in FN_NAME.finditer(syntax):
        index = match.end()
        while index < len(syntax) and syntax[index] in ' \t\r\n':
            index += 1
        if index < len(syntax) and syntax[index] == '<':
            generic_end = skip_balanced(syntax, index, '<')
            if generic_end is None:
                continue
            index = generic_end
            while index < len(syntax) and syntax[index] in ' \t\r\n':
                index += 1
        if index >= len(syntax) or syntax[index] != '(':
            continue
        params_end = skip_balanced(syntax, index, '(')
        if params_end is None:
            continue
        body_start = syntax.find('{', params_end)
        if body_start < 0:
            continue
        # A trait method declaration (`fn f(&self);`) has no body.
        if ';' in syntax[params_end:body_start]:
            continue
        body_end = skip_balanced(syntax, body_start, '{')
        if body_end is None:
            body_end = len(syntax)
        found.append((match.group(1), match.start(), body_start, body_end))
    return found


def test_module_spans(syntax):
    """`(start, end)` spans of `#[cfg(test)]` module bodies in a `src/` file."""
    spans = []
    for match in CFG_TEST.finditer(syntax):
        condition = match.group(1)
        if condition != 'test' and not re.search(
                r'(?:^|,)\s*test\s*(?=,|$)', condition[condition.index('(') + 1:-1]):
            continue
        body = MODULE.match(syntax, match.end())
        if body is None:
            # `#[cfg(test)]` on a single item (fn/impl/const), not a module.
            spans.append((match.start(), match.start()))
            continue
        end = skip_balanced(syntax, body.end() - 1, '{')
        spans.append((match.start(), len(syntax) if end is None else end))
    return spans


def audit(root):
    directories = [root / name for name in SCANNED]
    if not any(directory.is_dir() for directory in directories):
        raise ValueError('no client-gpu/src or client-gpu/tests under root; '
                         'run with --root pointing at the repository')
    findings = []
    scanned = 0
    files = []
    for directory in directories:
        if not directory.is_dir():
            continue
        files.extend(sorted(directory.rglob('*.rs')))
    for path in files:
        scanned += 1
        relative = show(path.relative_to(root).as_posix())
        text = path.read_text(encoding='utf-8')
        masked, literals = lex(text)
        span = owner_span(masked) if is_in_rust_module(relative, OWNER_FILE) else None
        for start, _, literal in literals:
            if span is not None and span[0] <= start < span[1]:
                continue
            if not SKIP_MESSAGE.match(literal_text(literal)):
                continue
            findings.append(dict(rule='gpu_skip_message_owner', file=relative,
                                 line=text.count('\n', 0, start) + 1,
                                 literal=literal, hint=HINT_MESSAGE))
        syntax = structure(masked, literals)
        whole_file_is_test = relative.startswith(TEST_TREE + '/')
        module_spans = [] if whole_file_is_test else test_module_spans(syntax)
        if not whole_file_is_test and not module_spans:
            continue
        described = functions(syntax)
        in_test_scope = []
        for name, def_at, body_start, body_end in described:
            if whole_file_is_test or any(
                    start <= def_at < end for start, end in module_spans):
                in_test_scope.append((name, def_at, body_start, body_end))
        for name, _, body_start, body_end in in_test_scope:
            body = syntax[body_start:body_end]
            gate = ACQUISITION.search(body)
            if gate is None or GUARD.search(body):
                continue
            findings.append(dict(
                rule='gpu_availability_owner', file=relative,
                line=text.count('\n', 0, body_start + gate.start()) + 1,
                literal=f'{gate.group().rstrip("(").strip()} in fn {name}()',
                hint=HINT_OWNER))
        # A device request in test scope but outside every function is a gate no
        # test owns: fail closed rather than assume the surrounding module
        # skipped loudly somewhere else.
        covered = [(def_at, body_end) for _, def_at, _, body_end in in_test_scope]
        scope_spans = [(0, len(syntax))] if whole_file_is_test else module_spans
        for scope_start, scope_end in scope_spans:
            region = syntax[scope_start:scope_end]
            for gate in ACQUISITION.finditer(region):
                at = scope_start + gate.start()
                if any(start <= at < end for start, end in covered):
                    continue
                findings.append(dict(
                    rule='gpu_availability_owner', file=relative,
                    line=text.count('\n', 0, at) + 1,
                    literal=f'{gate.group().rstrip("(").strip()} outside any fn',
                    hint=HINT_OUTSIDE))
    findings.sort(key=lambda item: (item['file'], item['line'], item['rule']))
    return dict(ok=not findings, files_scanned=scanned, findings=findings)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--root', type=Path, default=ROOT)
    parser.add_argument('--json', action='store_true')
    args = parser.parse_args(argv)
    root = args.root.resolve()
    try:
        report = audit(root)
    except (OSError, ValueError) as error:
        print(f'gpu skip audit: {error}', file=sys.stderr)
        return 2
    if args.json:
        print(json.dumps(report, indent=2))
    else:
        verdict = 'PASS' if report['ok'] else 'FAIL'
        print(f"gpu skip audit: {verdict} ({report['files_scanned']} Rust files, "
              f"{len(report['findings'])} findings)")
        for finding in report['findings']:
            print(f"  {finding['file']}:{finding['line']}: {finding['rule']}: "
                  f"{finding['literal']}\n    {finding['hint']}")
    return 0 if report['ok'] else 1


if __name__ == '__main__':
    sys.exit(main())
