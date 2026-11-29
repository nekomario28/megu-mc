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
This audit keeps that ownership: a new raw skip message, or a test file that
gates on a device without ever reaching the owner, fails here.

Rules (over `client-gpu/src/**.rs` and `client-gpu/tests/*.rs`, comments and
test-only modules included, because both are compiled test code):

  gpu_skip_message_owner   a string literal that starts with SKIP/skipping.
                           Only the owner may print one; every other site must
                           call it, or `MEGU_REQUIRE_GPU=1` cannot fail the skip.
                           Scanned in both directories.
  gpu_availability_owner   a file under `client-gpu/tests/` that probes or
                           requests a device (`probe_adapters`,
                           `request_gpu_device`, `enumerate_adapters`,
                           `request_device`) must also call `skip_without_gpu`,
                           otherwise its device gate has a path that neither
                           skips loudly nor fails. Production `src/` files are
                           exempt on purpose: `--headless-probe` in
                           `client-gpu/src/main.rs` reports "no GPU" and exits,
                           which is a product behaviour, not a skipped test.

Not covered: a test that returns early for a non-device reason (an absent asset,
say). Those are ordinary preconditions, not GPU availability, and the audit
would have to parse intent to tell them apart.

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
from hardcode_guard_audit import lex  # noqa: E402  (shared Rust lexer)

ROOT = Path(__file__).resolve().parents[1]
SCANNED = ('client-gpu/src', 'client-gpu/tests')
OWNER_FILE = 'client-gpu/src/renderer.rs'
OWNER_RE = re.compile(r'pub\s+fn\s+skip_without_gpu\s*\(')
SKIP_MESSAGE = re.compile(r'^(?:SKIP|skipping)\b', re.I)
ACQUISITION = re.compile(
    r'\b(?:probe_adapters|request_gpu_device|enumerate_adapters|request_device)\s*\(')
OWNER_CALL = re.compile(r'\bskip_without_gpu\s*\(')
HINT_MESSAGE = ('Print the skip through client-gpu/src/renderer.rs::skip_without_gpu '
                'so MEGU_REQUIRE_GPU=1 turns it into a failure')
HINT_OWNER = ('Call client-gpu/src/renderer.rs::skip_without_gpu on the no-device '
              'path; a device gate without it can pass while rendering nothing')


def literal_text(literal):
    """The content of a Rust string literal, prefix and quotes removed."""
    body = literal
    while body and body[0] in 'br#':
        body = body[1:]
    return body[1:-1] if len(body) >= 2 and body[0] == '"' else body


def owner_span(masked):
    """Offset span of the owner function body, or None when it is absent."""
    match = OWNER_RE.search(masked)
    if match is None:
        return None
    start = masked.find('{', match.end())
    if start < 0:
        return None
    depth = 0
    for index in range(start, len(masked)):
        if masked[index] == '{':
            depth += 1
        elif masked[index] == '}':
            depth -= 1
            if depth == 0:
                return start, index + 1
    return start, len(masked)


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
        relative = path.relative_to(root).as_posix()
        text = path.read_text(encoding='utf-8')
        masked, literals = lex(text)
        span = owner_span(masked) if relative == OWNER_FILE else None
        for start, _, literal in literals:
            if span is not None and span[0] <= start < span[1]:
                continue
            if not SKIP_MESSAGE.match(literal_text(literal)):
                continue
            findings.append(dict(rule='gpu_skip_message_owner', file=relative,
                                 line=text.count('\n', 0, start) + 1,
                                 literal=literal, hint=HINT_MESSAGE))
        gate = ACQUISITION.search(masked)
        in_test_tree = '/tests/' in f'/{relative}'
        if gate is not None and in_test_tree and not OWNER_CALL.search(masked):
            findings.append(dict(rule='gpu_availability_owner', file=relative,
                                 line=text.count('\n', 0, gate.start()) + 1,
                                 literal=gate.group().rstrip('(').strip(),
                                 hint=HINT_OWNER))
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
