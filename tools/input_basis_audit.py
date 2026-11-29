#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Guard the single owner of the movement-input yaw rotation.

`megu_kernel::player_physics::relative_input` is the one place that turns
vanilla's `Entity.getInputVector` into a world-space horizontal vector:
normalize the diagonal, scale by `amount`, rotate by the body yaw. Every
input→world consumer is supposed to funnel through it, and the sign seam
(window's right-positive `strafe` versus vanilla's left-positive `xxa`) is
supposed to be crossed exactly once, at the consumer's boundary.

One shipped bug was exactly this class: the ridden-mount path re-derived the
rotation inline with `yaw.to_radians().sin()`/`.cos()` and the *unflipped*
strafe, so holding `D` steered the mount to the camera's left. Nothing in the
tree said "this function owns the rotation", so nothing failed.

This audit makes the ownership structural. A function body that both names a
movement input (`forward`/`strafe`/`zza`/`xxa`, or a `MoveInput` /
`PlayerInputState` / `SurvivalMovementInput` value) and applies `sin`/`cos`/
`sin_cos` to a yaw-named receiver is deriving the input basis locally, and it
fails here unless it is a declared exception.

Rule `input_basis_derivation`
  Any `fn` body (test modules included, because a test that re-implements the
  formula it checks cannot see the formula drift) that names a movement input
  and contains a yaw-receiver trig call. The receiver is read from the
  expression immediately left of the call, so `yaw.sin()`,
  `yaw_deg.to_radians().cos()`, `(yaw as f64).sin_cos()` and
  `self.yaw_deg.sin_cos()` all match, whatever the local is called.

Exceptions (`ALLOWED`) name the structural reason: the owner itself, the
camera look basis (a *look* basis, not an input rotation), the command
local-coordinate rotation (vanilla `Vec3.applyLocalCoordinatesToRotation`,
a different basis), and crates that do not depend on the kernel.

Not covered: an alias chain that hides the angle, e.g.
`let a = yaw.to_radians(); let (s, c) = a.sin_cos();` — the receiver no longer
names the yaw. The behavioral corpus in
`client-gpu/tests/movement_layering_tests.rs` (every input→world entry point on
a yaw grid) owns that case; this audit owns the local re-derivation.

Usage: python3 tools/input_basis_audit.py [--root DIR] [--json]
Exit: 0 clean, 1 findings, 2 invalid input (a tree with no Rust sources is an
error, never a silent pass).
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
TRIG = re.compile(r'\.(?:sin_cos|sin|cos)\s*\(\s*\)')
INPUT = re.compile(
    r'\b(?:forward|strafe|zza|xxa|precise_forward|move_input)\b'
    r'|\b(?:MoveInput|PlayerInputState|SurvivalMovementInput)\b')
# The expression a trig call is applied to is read leftwards from the call;
# these are the tokens that end it.
STOP = set(';,=+-*/%<>!&|^~?:{})]')

# (file, function) pairs the scan must not report, each with the structural
# reason it is not a local re-derivation of the input basis.
ALLOWED = {
    ('client-kernel/src/player_physics.rs', 'relative_input'):
        'owner: this is the single input-vector rotation',
    ('client-kernel/src/player_physics.rs', 'step_player_physics'):
        'owner: funnels its input through relative_input',
    ('client-gpu/src/lib.rs', 'forward_vector'):
        'camera look basis, not an input rotation',
    ('client-gpu/src/lib.rs', 'right_vector'):
        'camera look basis, not an input rotation',
    ('mod-adapter-core/src/colossal_and_forge.rs', 'step_mountable_flyer'):
        'mod-adapter-core does not depend on the kernel; the left basis matches '
        'vanilla getInputVector and is pinned by the flyer steering test',
    ('src/commands_execute.rs', 'resolve_position'):
        'vanilla Vec3.applyLocalCoordinatesToRotation: the command local-coordinate '
        'basis is a different rotation from the input vector',
}

HINT = ('Call megu_kernel::player_physics::relative_input instead of deriving the '
        'input rotation here, or declare the site in tools/input_basis_audit.py '
        'ALLOWED with the structural reason it is not an input basis')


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


def functions(text):
    """Every `fn name(...) { ... }` in `text` as (name, offset, body)."""
    masked = code_only(text)
    for match in FN.finditer(masked):
        open_brace = masked.find('{', match.end())
        if open_brace < 0:
            continue
        depth = 0
        end = None
        for index in range(open_brace, len(masked)):
            if masked[index] == '{':
                depth += 1
            elif masked[index] == '}':
                depth -= 1
                if depth == 0:
                    end = index + 1
                    break
        if end is None:
            continue
        yield match.group(1), match.start(), masked[open_brace:end]


def receiver(masked, call_start):
    """The expression immediately left of a trig call, whitespace collapsed."""
    index = call_start
    depth = 0
    while index > 0:
        char = masked[index - 1]
        if char in ')]':
            depth += 1
        elif char in '([':
            if depth == 0:
                break
            depth -= 1
        elif depth == 0 and char in STOP:
            break
        index -= 1
    return ' '.join(masked[index:call_start].split())


def audit(root):
    files = list(rust_files(root))
    if not files:
        raise ValueError('no Rust sources under root; run with --root pointing '
                         'at the repository')
    findings = []
    for path in files:
        relative = path.relative_to(root).as_posix()
        text = path.read_text(encoding='utf-8')
        for name, offset, body in functions(text):
            if not INPUT.search(body):
                continue
            for call in TRIG.finditer(body):
                recv = receiver(body, call.start())
                if not re.search(r'yaw', recv, re.I):
                    continue
                if (relative, name) in ALLOWED:
                    continue
                findings.append(dict(
                    rule='input_basis_derivation',
                    file=relative,
                    function=name,
                    line=text.count('\n', 0, offset)
                         + body.count('\n', 0, call.start()) + 1,
                    expression=f'{recv}{call.group()}',
                    hint=HINT))
                break
    findings.sort(key=lambda item: (item['file'], item['line'], item['function']))
    return dict(ok=not findings, files_scanned=len(files), findings=findings)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--root', type=Path, default=ROOT)
    parser.add_argument('--json', action='store_true')
    args = parser.parse_args(argv)
    root = args.root.resolve()
    try:
        report = audit(root)
    except (OSError, ValueError) as error:
        print(f'input basis audit: {error}', file=sys.stderr)
        return 2
    if args.json:
        print(json.dumps(report, indent=2))
    else:
        verdict = 'PASS' if report['ok'] else 'FAIL'
        print(f"input basis audit: {verdict} ({report['files_scanned']} Rust "
              f"files, {len(report['findings'])} findings)")
        for finding in report['findings']:
            print(f"  {finding['file']}:{finding['line']}: "
                  f"{finding['function']}: {finding['expression']}\n"
                  f"    {finding['hint']}")
    return 0 if report['ok'] else 1


if __name__ == '__main__':
    sys.exit(main())
