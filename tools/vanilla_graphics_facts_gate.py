#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Keep the hardcode guard's vanilla-identifier rule from switching itself off.

`tools/hardcode_guard_audit.py` rejects a hand-written table of vanilla content
identifiers (`vanilla_identifier_table`), and it reads the vocabulary it
rejects from the generated graphics facts artifact
`assets/vanilla_graphics_facts_1211.json`. That artifact is a *local* output: it
is gitignored because it is derived from Mojang's client jar. So the rule has an
absent-input path, and before this gate that path was a green pass with the rule
quietly disabled: every machine that had not generated the artifact measured one
rule less than the machine that had, and nothing said so.

This gate runs before the hardcode guard and makes the state explicit:

  artifact present   it must parse, carry a usable vocabulary, name the pinned
                     client jar, and match the tracked digest pin. A stale or
                     hand-edited artifact is a failure, not a pass.
  artifact absent,
  pinned jar absent  the public clean-room checkout: Mojang's input is
                     legitimately absent, so the rule cannot run. That is
                     reported as a NOTICE (what is disabled and why) and passes,
                     because a tree that cannot hold the input must not be red.
  artifact absent,
  pinned jar present the machine has the input the rule needs and still measures
                     nothing: fail, with the command that produces the artifact.
                     `--fix` generates it in place (it needs the official
                     mappings: set MEGU_VANILLA_MAPPINGS).

Usage: python3 tools/vanilla_graphics_facts_gate.py [--root DIR] [--jar PATH]
       [--mappings PATH] [--fix] [--json]
Exit: 0 the rule is live, or its input is legally absent and that is reported;
      1 the rule would be disabled or wrong while its pinned input is present;
      2 fail-closed input error (unreadable artifact or pin, unusable --root).
"""

import argparse
import hashlib
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import vanilla_graphics_facts as generator  # noqa: E402

ROOT = Path(__file__).resolve().parents[1]
ARTIFACT = Path('assets/vanilla_graphics_facts_1211.json')
PIN = Path('tools/vanilla_graphics_facts.pin.json')
GUARD_RULE = 'vanilla_identifier_table'
DISABLED = (f'the {GUARD_RULE} rule is disabled: a hand-written vanilla content '
            'table would pass tools/hardcode_guard_audit.py on this tree')


class GateError(Exception):
    """A fail-closed input error: the answer is unknown, not clean."""


def sha1_of(path):
    digest = hashlib.sha1()
    with open(path, 'rb') as stream:
        for chunk in iter(lambda: stream.read(1 << 20), b''):
            digest.update(chunk)
    return digest.hexdigest()


def vocabulary_of(facts):
    entries = facts.get('mob_effects', {}).get('entries')
    dyes = facts.get('dyes', {}).get('order')
    if not isinstance(entries, list) or not entries or not isinstance(dyes, list) or not dyes:
        return None
    return len(entries) + len(dyes)


def pinned_jar_available(jar):
    if not jar.is_file():
        return False
    return sha1_of(jar) == generator.CLIENT_JAR_SHA1


def generate(root, jar, mappings):
    """Regenerate the artifact and pin from the pinned inputs."""
    if not mappings.is_file():
        raise GateError(f'missing official mappings: {mappings} '
                        '(set MEGU_VANILLA_MAPPINGS; Mojang publishes client.txt '
                        'per version)')
    facts = generator.build(jar, mappings)
    generator.validate(facts)
    rendered = generator.render(facts)
    artifact = root / ARTIFACT
    artifact.parent.mkdir(parents=True, exist_ok=True)
    artifact.write_text(rendered)
    pin = root / PIN
    pin.parent.mkdir(parents=True, exist_ok=True)
    pin.write_text(json.dumps(generator.pin_body(facts, rendered), indent=2,
                              sort_keys=True) + '\n')
    return artifact, pin


def inspect(root, jar, mappings, fix):
    artifact = root / ARTIFACT
    pin = root / PIN
    report = dict(ok=False, artifact=ARTIFACT.as_posix(), state=None,
                  vocabulary=None, findings=[], notes=[])
    if not root.is_dir():
        raise GateError(f'root is not a directory: {root}')
    if artifact.is_file():
        try:
            rendered = artifact.read_text(encoding='utf-8')
            facts = json.loads(rendered)
        except (OSError, json.JSONDecodeError) as error:
            raise GateError(f'{ARTIFACT} is unreadable: {error}') from None
        report['state'] = 'present'
        report['vocabulary'] = vocabulary_of(facts)
        if report['vocabulary'] is None:
            report['findings'].append(
                f'{ARTIFACT} carries no usable vocabulary; the guard would exit 2 '
                'on it. Regenerate with --fix')
        if facts.get('jar_sha1') != generator.CLIENT_JAR_SHA1:
            report['findings'].append(
                f'{ARTIFACT} names jar_sha1 {facts.get("jar_sha1")!r}, not the pinned '
                f'{generator.CLIENT_JAR_SHA1}; it cannot describe the pinned jar')
        try:
            pinned = json.loads(pin.read_text(encoding='utf-8'))
        except OSError:
            report['findings'].append(
                f'{PIN} is missing; the artifact is unpinned. Regenerate with --fix')
            return report
        except json.JSONDecodeError as error:
            raise GateError(f'{PIN} is unreadable: {error}') from None
        digest = hashlib.sha256(rendered.encode()).hexdigest()
        if digest != pinned.get('artifact_sha256'):
            report['findings'].append(
                f'{ARTIFACT} does not match the tracked {PIN}; it is stale or hand '
                'edited. Regenerate with --fix')
        report['ok'] = not report['findings']
        return report

    report['state'] = 'absent'
    if not pinned_jar_available(jar):
        report['ok'] = True
        report['notes'].append(
            f'pinned client jar absent ({jar}), so {ARTIFACT} cannot exist here and '
            f'{DISABLED}. This is the public clean-room checkout case: no Mojang '
            'input is present, so nothing is being claimed about it')
        return report
    if not fix:
        report['findings'].append(
            f'{ARTIFACT} is absent while the pinned client jar is available at {jar}: '
            f'{DISABLED}. Run `python3 tools/vanilla_graphics_facts_gate.py --fix` '
            '(needs MEGU_VANILLA_MAPPINGS) or `python3 tools/vanilla_graphics_facts.py '
            '--write`')
        return report
    artifact, _ = generate(root, jar, mappings)
    report['state'] = 'generated'
    return inspect(root, jar, mappings, fix=False)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--root', type=Path, default=ROOT)
    parser.add_argument('--jar', type=Path, default=generator.DEFAULT_JAR)
    parser.add_argument('--mappings', type=Path, default=generator.DEFAULT_MAPPINGS)
    parser.add_argument('--fix', action='store_true',
                        help='generate the artifact when the pinned jar is present')
    parser.add_argument('--json', action='store_true')
    args = parser.parse_args(argv)
    root = args.root.resolve()
    try:
        report = inspect(root, args.jar, args.mappings, args.fix)
    except (GateError, generator.FactsError, OSError, ValueError) as error:
        print(f'vanilla graphics facts gate: {error}', file=sys.stderr)
        return 2
    if args.json:
        print(json.dumps(report, indent=2, sort_keys=True))
    else:
        verdict = 'PASS' if report['ok'] else 'FAIL'
        detail = (f"{report['state']}"
                  + (f", vocabulary {report['vocabulary']}"
                     if report['vocabulary'] is not None else ''))
        print(f'vanilla graphics facts gate: {verdict} ({detail})')
        for note in report['notes']:
            print(f'  NOTICE: {note}')
        for finding in report['findings']:
            print(f'  FAIL: {finding}')
    return 0 if report['ok'] else 1


if __name__ == '__main__':
    sys.exit(main())
