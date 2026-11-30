#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""The prepare driver: its clean-room guard, its pins, and its write order.

Three groups, separated by what they need:

  CleanRoomGuard   hermetic git repositories. A planted, force-added MoJang input
                   must fail closed; a local artifact that is merely on disk must
                   not. This is the half of `--verify` that protects a release,
                   so the failure case is proven, not assumed.
  PinBooks         a hermetic tree around one pin: a changed artifact, a changed
                   digest, a bumped generator version, a pin that is not tracked.
  WriteOrder       `--write`'s orchestration with a recording runner: dependency
                   order, the abort paths, and the child environment.
  ThisTree         the real tracked pins, through the real CLI: `--status --json`
                   schema and determinism, and `--verify` on the pins shipped in
                   this checkout.

The pinned client jar is a user input that is not redistributable, so nothing
here reads it. `--write` is covered through `--write`'s own orchestration with a
recording runner plus a real subprocess for the child environment and argv; the
regeneration itself is the extractors' own `--verify`, which each of them
already pins.
"""

import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))

import prepare_vanilla_1211 as prepare  # noqa: E402

SCRIPT = ROOT / 'tools/prepare_vanilla_1211.py'
STATES = {prepare.STATE_OK, prepare.STATE_MISSING, prepare.STATE_DRIFT,
          prepare.STATE_PIN_MISSING, prepare.STATE_PIN_INVALID,
          prepare.STATE_ERROR}

# The smallest extractor source the driver can read a version out of. The
# constant has to sit at column zero: that is what the pin check scans.
EXTRACTOR_SOURCE = '#!/usr/bin/env python3\nEXTRACTOR_VERSION = {version}\n'


# --------------------------------------------------------------------------- #
# helpers
# --------------------------------------------------------------------------- #

def git(root, *args):
    result = subprocess.run(['git', *args], cwd=str(root), capture_output=True,
                            text=True, env=prepare.child_env())
    if result.returncode != 0:
        raise AssertionError(f'git {args} failed: {result.stderr.strip()}')
    return result.stdout


def cli(*args, cwd=ROOT):
    """Run the driver as a user would, with the AppImage shim removed."""
    return subprocess.run([sys.executable, str(SCRIPT), *args], cwd=str(cwd),
                          capture_output=True, text=True,
                          env=prepare.child_env())


def pin_document(extractor, artifact, payload, version=1, jar_sha1=None,
                 mappings_sha256=None, **overrides):
    """A pin that is valid by construction, with named fields overridable."""
    encoded = payload.encode()
    document = {
        'artifact': artifact,
        'artifact_bytes': len(encoded),
        'artifact_sha256': hashlib.sha256(encoded).hexdigest(),
        'extractor': extractor,
        'extractor_version': version,
        'format': prepare.FORMAT,
        'jar_sha1': prepare.CLIENT_JAR_SHA1 if jar_sha1 is None else jar_sha1,
        'mappings_sha256': (prepare.MAPPINGS_SHA256 if mappings_sha256 is None
                            else mappings_sha256),
        'minecraft': prepare.MC_VERSION,
    }
    document.update(overrides)
    return json.dumps(document, indent=2, sort_keys=True) + '\n'


def entry(name='unit', depends_on=(), requires=(), jar=None, mappings=None):
    fields = {'id': name,
              'extractor': f'tools/{name}.py',
              'artifact': f'assets/{name}_1211.json',
              'pin': f'tools/{name}.pin.json',
              'requires': requires,
              'depends_on': depends_on}
    if jar is not None:
        fields['jar'] = jar
    if mappings is not None:
        fields['mappings'] = mappings
    return prepare.Entry(**fields)


def server_entry(name='unit'):
    return entry(name, jar=prepare.SERVER_JAR, mappings=False)


class Tree:
    """A throwaway git repository shaped like this one around a single pin."""

    def __init__(self):
        self.root = Path(tempfile.mkdtemp(prefix='prepare-1211-')).resolve()
        (self.root / 'tools').mkdir()
        (self.root / 'assets').mkdir()
        git(self.root, 'init', '-q')

    def close(self):
        shutil.rmtree(self.root, ignore_errors=True)

    def path(self, relative):
        return self.root / relative

    def write(self, relative, text):
        path = self.path(relative)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        return path

    def stage(self, *relatives):
        git(self.root, 'add', '-f', *relatives)

    def tracked(self):
        return [line for line in git(self.root, 'ls-files').splitlines() if line]


class TreeCase(unittest.TestCase):
    """A base case that always removes the tree it made."""

    def tree(self):
        tree = Tree()
        self.addCleanup(tree.close)
        return tree

    def prepared_tree(self, name='unit', version=1, payload='{"unit": 1}\n'):
        """A tree whose one pin, artifact and extractor agree with each other.

        The artifact stays untracked on purpose: it is a local output, and
        staging it would be the clean-room violation the guard exists for.
        """
        tree = self.tree()
        tree.write(f'tools/{name}.py', EXTRACTOR_SOURCE.format(version=version))
        tree.write(f'assets/{name}_1211.json', payload)
        tree.write(f'tools/{name}.pin.json',
                   pin_document(f'tools/{name}.py', f'assets/{name}_1211.json',
                                payload, version=version))
        tree.stage(f'tools/{name}.py', f'tools/{name}.pin.json')
        return tree

    def inspect_tree(self, tree, registry, **kwargs):
        # An absent jar and mappings are notes, not findings: the hermetic case
        # is the clean-room checkout, and this test never claims a jar.
        kwargs.setdefault('jar', tree.path('inputs/client.jar'))
        kwargs.setdefault('mappings', tree.path('inputs/client.txt'))
        return prepare.inspect(tree.root, registry=registry, **kwargs)


# --------------------------------------------------------------------------- #
# the clean-room guard
# --------------------------------------------------------------------------- #

class CleanRoomGuard(TreeCase):
    """A tracked MoJang input fails closed; a local one is fine."""

    def test_a_clean_index_passes(self):
        tree = self.tree()
        tree.write('.gitignore', '/assets/**/*_1211*\n/*.jar\n')
        tree.write('README.md', '# clean\n')
        tree.stage('.gitignore', 'README.md')
        report = prepare.clean_room(tree.root)
        self.assertTrue(report['ok'])
        self.assertEqual(report['tracked'], [])
        self.assertEqual(report['checked'], 2)

    def test_a_tracked_jar_fails_closed(self):
        """`git add -f` of an ignored jar is the accident this guard exists for."""
        tree = self.tree()
        tree.write('.gitignore', '*.jar\n')
        tree.write('libs/server.jar', 'PK\x03\x04 not really a jar')
        tree.stage('.gitignore', 'libs/server.jar')
        report = prepare.clean_room(tree.root)
        self.assertFalse(report['ok'], 'a tracked jar must fail the guard')
        self.assertEqual([row['path'] for row in report['tracked']],
                         ['libs/server.jar'])
        self.assertIn('archive', report['tracked'][0]['rule'])

    def test_a_tracked_1211_asset_fails_closed(self):
        tree = self.tree()
        tree.write('.gitignore', '/assets/**/*_1211*\n')
        tree.write('assets/vanilla_graphics_facts_1211.json', '{"planted": true}')
        tree.stage('.gitignore', 'assets/vanilla_graphics_facts_1211.json')
        report = prepare.clean_room(tree.root)
        self.assertFalse(report['ok'])
        self.assertEqual([row['path'] for row in report['tracked']],
                         ['assets/vanilla_graphics_facts_1211.json'])

    def test_a_nested_1211_asset_fails_closed(self):
        tree = self.tree()
        tree.write('.gitignore', '/assets/**/*_1211*\n')
        tree.write('assets/minecraft/nested/table_1211.bin', 'planted')
        tree.stage('.gitignore', 'assets/minecraft/nested/table_1211.bin')
        self.assertFalse(prepare.clean_room(tree.root)['ok'])

    def test_a_tracked_datapack_member_fails_closed(self):
        tree = self.tree()
        tree.write('.gitignore', '/datapacks/vanilla/\n')
        tree.write('datapacks/vanilla/pack.mcmeta', '{"pack": {}}')
        tree.stage('.gitignore', 'datapacks/vanilla/pack.mcmeta')
        report = prepare.clean_room(tree.root)
        self.assertFalse(report['ok'])
        self.assertEqual([row['path'] for row in report['tracked']],
                         ['datapacks/vanilla/pack.mcmeta'])

    def test_tracked_config_packets_fail_closed(self):
        tree = self.tree()
        tree.write('.gitignore', '/config_packets.bin\n')
        tree.write('config_packets.bin', b'\x00\x01'.decode('latin-1'))
        tree.stage('.gitignore', 'config_packets.bin')
        self.assertFalse(prepare.clean_room(tree.root)['ok'])

    def test_a_tracked_region_file_fails_closed(self):
        tree = self.tree()
        tree.write('.gitignore', '*.mca\n')
        tree.write('world/region/r.0.0.mca', 'planted')
        tree.stage('.gitignore', 'world/region/r.0.0.mca')
        self.assertFalse(prepare.clean_room(tree.root)['ok'])

    def test_a_local_untracked_artifact_passes(self):
        """The worktree is the wrong source: a generated artifact belongs there."""
        tree = self.tree()
        tree.write('.gitignore', '/assets/**/*_1211*\n/*.jar\n')
        tree.write('assets/vanilla_world_facts_1211.json', '{"local": true}')
        tree.write('server.jar', 'local input')
        tree.stage('.gitignore')
        report = prepare.clean_room(tree.root)
        self.assertTrue(report['ok'], f'untracked inputs are fine: {report}')
        self.assertEqual(report['checked'], 1)

    def test_a_staged_jar_is_caught_before_commit(self):
        """Staged is already publishable, so the index is the right source."""
        tree = self.tree()
        tree.write('.gitignore', '*.jar\n')
        tree.write('planted.jar', 'staged but never committed')
        tree.stage('.gitignore')
        self.assertTrue(prepare.clean_room(tree.root)['ok'])
        tree.stage('planted.jar')
        self.assertFalse(prepare.clean_room(tree.root)['ok'])

    def test_a_non_repository_fails_closed(self):
        directory = Path(tempfile.mkdtemp(prefix='prepare-1211-plain-'))
        self.addCleanup(shutil.rmtree, directory, ignore_errors=True)
        with self.assertRaises(prepare.PrepareError) as caught:
            prepare.clean_room(directory)
        self.assertIn('not a git work tree', str(caught.exception))

    def test_a_subdirectory_root_fails_closed(self):
        """A subtree would report a false clean over the rest of the index."""
        tree = self.tree()
        tree.write('.gitignore', '*.jar\n')
        tree.write('planted.jar', 'tracked at the top level')
        (tree.root / 'sub').mkdir()
        tree.stage('.gitignore', 'planted.jar')
        with self.assertRaises(prepare.PrepareError) as caught:
            prepare.clean_room(tree.root / 'sub')
        self.assertIn('repository root', str(caught.exception))

    def test_capture_fixtures_are_out_of_scope(self):
        """`tests/data/**/*_1211*` is tracked evidence with its own provenance.

        `tools/provenance_check.py` owns that class. This guard covers the three
        classes that carry no provenance record, and it must not start failing on
        a fixture that does.
        """
        fixture = 'tests/data/nether_fossil_4242_chunk_-22_20_1211.meta.json'
        for label, pattern in prepare.CLEAN_ROOM_RULES:
            self.assertIsNone(pattern.search(fixture),
                              f'{label} would flag a tracked capture fixture')


# --------------------------------------------------------------------------- #
# the registry
# --------------------------------------------------------------------------- #

class Registry(TreeCase):
    """The registry is the list of pinned artifacts, so it must be complete."""

    def test_dependency_order_puts_dependencies_first(self):
        registry = (entry('c', depends_on=('b',)), entry('a'),
                    entry('b', depends_on=('a',)))
        self.assertEqual([row.id for row in prepare.prepare_order(registry)],
                         ['a', 'b', 'c'])

    def test_order_is_stable_across_calls(self):
        registry = (entry('one'), entry('two'), entry('three', depends_on=('one',)))
        first = [row.id for row in prepare.prepare_order(registry)]
        second = [row.id for row in prepare.prepare_order(registry)]
        self.assertEqual(first, ['one', 'two', 'three'])
        self.assertEqual(first, second)

    def test_a_cycle_fails_closed(self):
        registry = (entry('a', depends_on=('b',)), entry('b', depends_on=('a',)))
        with self.assertRaises(prepare.PrepareError) as caught:
            prepare.prepare_order(registry)
        self.assertIn('cycle', str(caught.exception))

    def test_an_unknown_dependency_fails_closed(self):
        with self.assertRaises(prepare.PrepareError) as caught:
            prepare.prepare_order((entry('a', depends_on=('ghost',)),))
        self.assertIn('ghost', str(caught.exception))

    def test_a_duplicate_id_fails_closed(self):
        with self.assertRaises(prepare.PrepareError) as caught:
            prepare.prepare_order((entry('a'), entry('a')))
        self.assertIn('duplicate', str(caught.exception))

    def test_every_pinned_manifest_is_registered(self):
        """A new `*.pin.json` that nobody prepares is a silent gap."""
        found = {path.relative_to(ROOT).as_posix()
                 for path in (ROOT / 'tools').glob('*.pin.json')}
        registered = {row.pin for row in prepare.REGISTRY}
        self.assertEqual(registered, found,
                         'register every pinned artifact in tools/prepare_vanilla_1211.py')

    def test_every_registered_extractor_and_pin_exists(self):
        for row in prepare.REGISTRY:
            self.assertTrue((ROOT / row.extractor).is_file(), row.extractor)
            self.assertTrue((ROOT / row.pin).is_file(), row.pin)

    def test_every_registered_pin_is_tracked(self):
        index = set(git(ROOT, 'ls-files', '-z').split('\0'))
        for row in prepare.REGISTRY:
            self.assertIn(row.pin, index,
                          f'{row.pin} is the tracked half of {row.artifact}')

    def test_every_registered_extractor_declares_a_version(self):
        for row in prepare.REGISTRY:
            self.assertIsNotNone(prepare.extractor_version(ROOT, row),
                                 f'{row.extractor} needs EXTRACTOR_VERSION')


# --------------------------------------------------------------------------- #
# pins, drift and the artifact each one covers
# --------------------------------------------------------------------------- #

class PinBooks(TreeCase):
    """One hermetic tree per way a pin can disagree with its artifact."""

    def report(self, tree, registry=None):
        return self.inspect_tree(tree, registry or (entry(),))

    def test_a_matching_artifact_is_ok(self):
        report = self.report(self.prepared_tree())
        self.assertTrue(report['ok'], report['findings'])
        self.assertEqual(report['artifacts'][0]['state'], prepare.STATE_OK)
        self.assertTrue(report['artifacts'][0]['pin_match'])
        self.assertEqual(report['counts'], {'artifacts': 1, 'present': 1,
                                            'matching': 1})

    def test_a_server_tier_pin_needs_no_mappings(self):
        """A live-registry extractor records one jar and no mappings input."""
        tree = self.tree()
        payload = '{"unit": 1}\n'
        tree.write('tools/unit.py', EXTRACTOR_SOURCE.format(version=1))
        tree.write('assets/unit_1211.json', payload)
        document = json.loads(pin_document(
            'tools/unit.py', 'assets/unit_1211.json', payload,
            jar_sha1=prepare.SERVER_JAR_SHA1))
        del document['mappings_sha256']
        tree.write('tools/unit.pin.json',
                   json.dumps(document, indent=2, sort_keys=True) + '\n')
        tree.stage('tools/unit.py', 'tools/unit.pin.json')
        report = self.inspect_tree(tree, (server_entry(),))
        self.assertTrue(report['ok'], report['findings'])
        self.assertEqual(report['artifacts'][0]['state'], prepare.STATE_OK)

    def test_a_server_tier_pin_records_the_server_jar(self):
        tree = self.tree()
        payload = '{"unit": 1}\n'
        tree.write('tools/unit.py', EXTRACTOR_SOURCE.format(version=1))
        tree.write('assets/unit_1211.json', payload)
        document = json.loads(pin_document(
            'tools/unit.py', 'assets/unit_1211.json', payload))
        del document['mappings_sha256']
        tree.write('tools/unit.pin.json',
                   json.dumps(document, indent=2, sort_keys=True) + '\n')
        tree.stage('tools/unit.py', 'tools/unit.pin.json')
        report = self.inspect_tree(tree, (server_entry(),))
        self.assertFalse(report['ok'])
        self.assertTrue(any('server' in text and 'jar_sha1' in text
                            for text in report['findings']),
                        report['findings'])

    def test_a_changed_artifact_is_drift_and_fails(self):
        tree = self.prepared_tree()
        tree.write('assets/unit_1211.json', '{"unit": 2}\n')
        report = self.report(tree)
        self.assertFalse(report['ok'])
        row = report['artifacts'][0]
        self.assertEqual(row['state'], prepare.STATE_DRIFT)
        self.assertFalse(row['pin_match'])
        self.assertTrue(any('stale or hand edited' in text
                            for text in report['findings']), report['findings'])

    def test_a_changed_pin_digest_is_drift_and_fails(self):
        tree = self.prepared_tree()
        tree.write('tools/unit.pin.json',
                   pin_document('tools/unit.py', 'assets/unit_1211.json',
                                '{"unit": 9}\n'))
        tree.stage('tools/unit.pin.json')
        report = self.report(tree)
        self.assertFalse(report['ok'])
        self.assertEqual(report['artifacts'][0]['state'], prepare.STATE_DRIFT)

    def test_a_missing_pin_fails_closed(self):
        tree = self.prepared_tree()
        (tree.path('tools/unit.pin.json')).unlink()
        git(tree.root, 'rm', '--cached', '-q', 'tools/unit.pin.json')
        report = self.report(tree)
        self.assertFalse(report['ok'])
        self.assertEqual(report['artifacts'][0]['state'],
                         prepare.STATE_PIN_MISSING)
        self.assertTrue(any('run --write once' in text
                            for text in report['findings']), report['findings'])

    def test_an_unreadable_pin_fails_closed(self):
        tree = self.prepared_tree()
        tree.write('tools/unit.pin.json', '{not json')
        report = self.report(tree)
        self.assertFalse(report['ok'])
        self.assertTrue(any('not JSON' in text for text in report['findings']),
                        report['findings'])

    def test_missing_pin_fields_fail_closed(self):
        tree = self.prepared_tree()
        document = json.loads(tree.path('tools/unit.pin.json').read_text())
        del document['mappings_sha256']
        tree.write('tools/unit.pin.json',
                   json.dumps(document, indent=2, sort_keys=True) + '\n')
        report = self.report(tree)
        self.assertFalse(report['ok'])
        self.assertTrue(any('mappings_sha256' in text
                            for text in report['findings']), report['findings'])

    def test_a_wrong_jar_sha1_fails(self):
        tree = self.prepared_tree()
        tree.write('tools/unit.pin.json',
                   pin_document('tools/unit.py', 'assets/unit_1211.json',
                                '{"unit": 1}\n', jar_sha1='0' * 40))
        report = self.report(tree)
        self.assertFalse(report['ok'])
        self.assertTrue(any('jar_sha1' in text for text in report['findings']),
                        report['findings'])

    def test_a_wrong_minecraft_version_fails(self):
        tree = self.prepared_tree()
        tree.write('tools/unit.pin.json',
                   pin_document('tools/unit.py', 'assets/unit_1211.json',
                                '{"unit": 1}\n', minecraft='1.20.1'))
        report = self.report(tree)
        self.assertFalse(report['ok'])
        self.assertTrue(any('1.20.1' in text for text in report['findings']),
                        report['findings'])

    def test_an_unknown_extractor_in_the_pin_fails(self):
        tree = self.tree()
        tree.write('tools/unit.py', EXTRACTOR_SOURCE.format(version=1))
        tree.write('assets/unit_1211.json', '{"unit": 1}\n')
        tree.write('tools/unit.pin.json',
                   pin_document('tools/other.py', 'assets/unit_1211.json',
                                '{"unit": 1}\n'))
        tree.stage('tools/unit.py', 'tools/unit.pin.json')
        report = self.report(tree)
        self.assertFalse(report['ok'])
        self.assertTrue(any('tools/other.py' in text for text in report['findings']),
                        report['findings'])

    def test_an_untracked_pin_fails(self):
        """An untracked pin is provenance a clone would not receive."""
        tree = self.tree()
        tree.write('tools/unit.py', EXTRACTOR_SOURCE.format(version=1))
        tree.write('assets/unit_1211.json', '{"unit": 1}\n')
        tree.write('tools/unit.pin.json',
                   pin_document('tools/unit.py', 'assets/unit_1211.json',
                                '{"unit": 1}\n'))
        tree.stage('tools/unit.py')
        report = self.report(tree)
        self.assertFalse(report['ok'])
        self.assertTrue(any('is not tracked' in text
                            for text in report['findings']), report['findings'])

    def test_write_mode_tolerates_its_own_untracked_pin(self):
        """`--write` cannot commit, so its new pin is untracked until staged."""
        tree = self.tree()
        tree.write('tools/unit.py', EXTRACTOR_SOURCE.format(version=1))
        tree.write('assets/unit_1211.json', '{"unit": 1}\n')
        tree.write('tools/unit.pin.json',
                   pin_document('tools/unit.py', 'assets/unit_1211.json',
                                '{"unit": 1}\n'))
        tree.stage('tools/unit.py')
        self.assertFalse(self.report(tree)['ok'])
        relaxed = self.inspect_tree(tree, (entry(),), require_tracked_pins=False)
        self.assertTrue(relaxed['ok'], relaxed['findings'])

    def test_a_bumped_extractor_version_fails(self):
        """A generator change without a `--write` has to show up, not pass."""
        tree = self.prepared_tree(version=1)
        tree.write('tools/unit.py', EXTRACTOR_SOURCE.format(version=2))
        tree.stage('tools/unit.py')
        report = self.report(tree)
        self.assertFalse(report['ok'])
        row = report['artifacts'][0]
        self.assertFalse(row['version_match'])
        self.assertEqual(row['extractor_version'], 2)
        self.assertEqual(row['pinned_extractor_version'], 1)
        self.assertTrue(any('declares version 2' in text
                            for text in report['findings']), report['findings'])

    def test_the_absent_artifact_is_a_note_not_a_finding(self):
        """A clean-room checkout has pins and no artifacts; that is not a failure."""
        tree = self.tree()
        tree.write('tools/unit.py', EXTRACTOR_SOURCE.format(version=1))
        tree.write('tools/unit.pin.json',
                   pin_document('tools/unit.py', 'assets/unit_1211.json',
                                '{"unit": 1}\n'))
        tree.stage('tools/unit.py', 'tools/unit.pin.json')
        report = self.report(tree)
        self.assertTrue(report['ok'], report['findings'])
        self.assertEqual(report['artifacts'][0]['state'], prepare.STATE_MISSING)
        self.assertEqual(report['counts']['present'], 0)
        self.assertTrue(any('absent (a local output)' in text
                            for text in report['notes']), report['notes'])

    def test_a_tracked_artifact_fails_from_inspect_too(self):
        """The guard is wired into `inspect`, not only reachable beside it."""
        tree = self.prepared_tree()
        self.assertTrue(self.report(tree)['ok'], 'the matching pair passes first')
        git(tree.root, 'add', '-f', 'assets/unit_1211.json')
        report = self.report(tree)
        self.assertFalse(report['ok'])
        self.assertEqual([row['path'] for row in report['clean_room']['tracked']],
                         ['assets/unit_1211.json'])
        self.assertTrue(any('is tracked' in text for text in report['findings']),
                        report['findings'])


# --------------------------------------------------------------------------- #
# --write orchestration
# --------------------------------------------------------------------------- #

class Recording:
    """A stand-in extractor: writes the artifact and the pin, records the order."""

    def __init__(self, root, version=1, exit_code=0):
        self.root = Path(root)
        self.version = version
        self.exit_code = exit_code
        self.order = []
        self.jars = []

    def __call__(self, root, item, jar, mappings):
        self.order.append(item.id)
        self.jars.append((item.id, Path(jar)))
        if self.exit_code:
            return subprocess.CompletedProcess([], self.exit_code, '',
                                               f'{item.id} is unhappy')
        payload = json.dumps({'id': item.id}, indent=2, sort_keys=True) + '\n'
        path = Path(root) / item.artifact
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(payload)
        jar_sha1 = (prepare.SERVER_JAR_SHA1 if item.jar == prepare.SERVER_JAR
                    else prepare.CLIENT_JAR_SHA1)
        (Path(root) / item.pin).write_text(
            pin_document(item.extractor, item.artifact, payload, self.version,
                         jar_sha1=jar_sha1))
        return subprocess.CompletedProcess([], 0, f'wrote {item.id}', '')


class WriteOrder(TreeCase):
    """`--write` runs dependencies first and refuses to run on a broken input."""

    def patched_inputs(self, jar, mappings):
        """Pin the temp inputs so the pre-flight sees a cooperating build.

        The real constants pin MoJang's client jar, which is not redistributable
        and so never present here. Patching them is how the orchestration gets a
        jar whose digest really is the pinned one.
        """
        return mock.patch.multiple(
            prepare,
            CLIENT_JAR_SHA1=prepare.sha1_file(jar),
            MAPPINGS_SHA256=prepare.sha256_file(mappings))

    def test_write_gives_a_server_tier_entry_the_server_jar(self):
        tree = self.tree()
        server_jar = tree.write('inputs/server.jar', 'a cooperating server jar')
        client_jar = tree.write('inputs/client.jar', 'a cooperating client jar')
        mappings = tree.write('inputs/client.txt', 'cooperating mappings')
        tree.write('tools/unit.py', EXTRACTOR_SOURCE.format(version=1))
        recorder = Recording(tree.root)
        with mock.patch.multiple(
                prepare,
                SERVER_JAR_SHA1=prepare.sha1_file(server_jar),
                CLIENT_JAR_SHA1=prepare.sha1_file(client_jar),
                MAPPINGS_SHA256=prepare.sha256_file(mappings)):
            report = prepare.write_all(tree.root, registry=(server_entry(),),
                                       jar=client_jar, mappings=mappings,
                                       server_jar=server_jar, runner=recorder)
        self.assertTrue(report['ok'], report['findings'])
        self.assertEqual(recorder.jars, [('unit', server_jar)])

    def test_write_regenerates_in_dependency_order(self):
        tree = self.tree()
        jar = tree.write('inputs/client.jar', 'a cooperating jar')
        mappings = tree.write('inputs/client.txt', 'cooperating mappings')
        for name in ('alpha', 'beta'):
            tree.write(f'tools/{name}.py', EXTRACTOR_SOURCE.format(version=1))
        registry = (entry('beta', depends_on=('alpha',)), entry('alpha'))
        recorder = Recording(tree.root)
        with self.patched_inputs(jar, mappings):
            report = prepare.write_all(tree.root, registry=registry, jar=jar,
                                       mappings=mappings, runner=recorder)
        self.assertTrue(report['ok'], report['findings'])
        self.assertEqual(recorder.order, ['alpha', 'beta'],
                         'the dependency runs before its dependant')
        self.assertEqual([run['id'] for run in report['runs']], ['alpha', 'beta'])
        for row in report['artifacts']:
            self.assertEqual(row['state'], prepare.STATE_OK)
            self.assertTrue(row['pin_match'])
        self.assertEqual(report['counts']['matching'], 2)

    def test_write_reports_a_pin_it_had_to_move(self):
        tree = self.tree()
        jar = tree.write('inputs/client.jar', 'a cooperating jar')
        mappings = tree.write('inputs/client.txt', 'cooperating mappings')
        tree.write('tools/unit.py', EXTRACTOR_SOURCE.format(version=1))
        tree.write('assets/unit_1211.json', '{"old": true}\n')
        tree.write('tools/unit.pin.json',
                   pin_document('tools/unit.py', 'assets/unit_1211.json',
                                '{"old": true}\n'))
        registry = (entry(),)
        recorder = Recording(tree.root)
        with self.patched_inputs(jar, mappings):
            report = prepare.write_all(tree.root, registry=registry, jar=jar,
                                       mappings=mappings, runner=recorder)
        self.assertTrue(report['ok'], report['findings'])
        self.assertTrue(report['runs'][0]['pin_changed'],
                        'the payload changed, so the pin did too')
        self.assertEqual(report['artifacts'][0]['state'], prepare.STATE_OK)

    def test_write_repins_a_bumped_extractor_version(self):
        """The stale-pin case `--write` exists for: it must not abort on it."""
        tree = self.tree()
        jar = tree.write('inputs/client.jar', 'a cooperating jar')
        mappings = tree.write('inputs/client.txt', 'cooperating mappings')
        tree.write('tools/unit.py', EXTRACTOR_SOURCE.format(version=2))
        tree.write('assets/unit_1211.json', '{"unit": 1}\n')
        tree.write('tools/unit.pin.json',
                   pin_document('tools/unit.py', 'assets/unit_1211.json',
                                '{"unit": 1}\n', version=1))
        registry = (entry(),)
        recorder = Recording(tree.root, version=2)
        with self.patched_inputs(jar, mappings):
            before = prepare.inspect(tree.root, registry=registry, jar=jar,
                                     mappings=mappings)
            self.assertFalse(before['ok'], 'the stale version is a finding first')
            report = prepare.write_all(tree.root, registry=registry, jar=jar,
                                       mappings=mappings, runner=recorder)
        self.assertTrue(report['ok'], report['findings'])
        self.assertEqual(recorder.order, ['unit'])
        row = report['artifacts'][0]
        self.assertTrue(row['version_match'])
        self.assertEqual(row['pinned_extractor_version'], 2)
        self.assertTrue(report['runs'][0]['pin_changed'])

    def test_write_aborts_without_the_pinned_jar(self):
        tree = self.tree()
        mappings = tree.write('inputs/client.txt', 'cooperating mappings')
        tree.write('tools/unit.py', EXTRACTOR_SOURCE.format(version=1))
        recorder = Recording(tree.root)
        with self.patched_inputs(tree.write('inputs/other.jar', 'x'), mappings):
            report = prepare.write_all(tree.root, registry=(entry(),),
                                       jar=tree.path('inputs/absent.jar'),
                                       mappings=mappings, runner=recorder)
        self.assertFalse(report['ok'])
        self.assertEqual(recorder.order, [], 'nothing ran on a missing jar')
        self.assertIn('aborted', report)
        self.assertTrue(any('missing jar' in text for text in report['findings']),
                        report['findings'])
        self.assertEqual(report['findings'], report['blocking'],
                         'an aborted run reports what stopped it, not what it fixes')

    def test_write_aborts_when_a_mojang_input_is_tracked(self):
        tree = self.tree()
        jar = tree.write('inputs/client.jar', 'a cooperating jar')
        mappings = tree.write('inputs/client.txt', 'cooperating mappings')
        tree.write('tools/unit.py', EXTRACTOR_SOURCE.format(version=1))
        tree.write('planted.jar', 'tracked Mojang input')
        tree.stage('tools/unit.py', 'planted.jar')
        recorder = Recording(tree.root)
        with self.patched_inputs(jar, mappings):
            report = prepare.write_all(tree.root, registry=(entry(),), jar=jar,
                                       mappings=mappings, runner=recorder)
        self.assertFalse(report['ok'])
        self.assertEqual(recorder.order, [],
                         'a clean-room violation must stop the run')
        self.assertTrue(any('is tracked' in text for text in report['findings']),
                        report['findings'])

    def test_write_fails_closed_when_an_extractor_fails(self):
        tree = self.tree()
        jar = tree.write('inputs/client.jar', 'a cooperating jar')
        mappings = tree.write('inputs/client.txt', 'cooperating mappings')
        tree.write('tools/unit.py', EXTRACTOR_SOURCE.format(version=1))
        recorder = Recording(tree.root, exit_code=3)
        with self.patched_inputs(jar, mappings):
            report = prepare.write_all(tree.root, registry=(entry(),), jar=jar,
                                       mappings=mappings, runner=recorder)
        self.assertFalse(report['ok'])
        self.assertFalse(report['runs'][0]['ok'])
        self.assertTrue(any('exited 3' in text for text in report['findings']),
                        report['findings'])
        self.assertTrue(any('is unhappy' in text for text in report['findings']),
                        'the extractor stderr is carried into the report')

    def test_write_aborts_when_a_required_input_is_missing(self):
        """A server-tier extractor is keyed by a pinned table; absent it, nothing runs.

        `block_entity_facts` reads `assets/blocks_1211.json` for the state-id
        numbering it emits, so a tree without that table must stop before the
        extractor writes rows for ids nothing else agrees with.
        """
        tree = self.tree()
        server_jar = tree.write('inputs/server.jar', 'a cooperating server jar')
        client_jar = tree.write('inputs/client.jar', 'a cooperating client jar')
        mappings = tree.write('inputs/client.txt', 'cooperating mappings')
        tree.write('tools/unit.py', EXTRACTOR_SOURCE.format(version=1))
        recorder = Recording(tree.root)
        item = entry('unit', requires=(prepare.REFERENCE_BLOCKS,),
                     jar=prepare.SERVER_JAR, mappings=False)
        with mock.patch.multiple(
                prepare,
                SERVER_JAR_SHA1=prepare.sha1_file(server_jar),
                CLIENT_JAR_SHA1=prepare.sha1_file(client_jar),
                MAPPINGS_SHA256=prepare.sha256_file(mappings)):
            report = prepare.write_all(tree.root, registry=(item,), jar=client_jar,
                                       mappings=mappings, server_jar=server_jar,
                                       runner=recorder)
        self.assertFalse(report['ok'])
        self.assertEqual(recorder.order, [], 'nothing runs on an unprepared tree')
        self.assertTrue(any(prepare.REFERENCE_BLOCKS in text
                            for text in report['findings']), report['findings'])
        self.assertTrue(any('unit' in text for text in report['findings']),
                        'the finding names the entry that needs it')

    def test_write_stops_at_the_first_failure(self):
        tree = self.tree()
        jar = tree.write('inputs/client.jar', 'a cooperating jar')
        mappings = tree.write('inputs/client.txt', 'cooperating mappings')
        for name in ('alpha', 'beta'):
            tree.write(f'tools/{name}.py', EXTRACTOR_SOURCE.format(version=1))
        registry = (entry('beta', depends_on=('alpha',)), entry('alpha'))
        recorder = Recording(tree.root, exit_code=4)
        with self.patched_inputs(jar, mappings):
            report = prepare.write_all(tree.root, registry=registry, jar=jar,
                                       mappings=mappings, runner=recorder)
        self.assertFalse(report['ok'])
        self.assertEqual(recorder.order, ['alpha'],
                         'a failed dependency stops its dependants')


class ChildEnvironment(TreeCase):
    """The extractor subprocess is the documented `env -u APPIMAGE` form."""

    def test_child_env_drops_appimage(self):
        with mock.patch.dict(os.environ, {'APPIMAGE': '/fake/T3.AppImage'}):
            env = prepare.child_env()
            self.assertIn('APPIMAGE', os.environ, 'the parent is left alone')
        self.assertNotIn('APPIMAGE', env)

    def test_child_env_keeps_everything_else(self):
        with mock.patch.dict(os.environ, {'MEGU_SENTINEL': 'kept',
                                          'APPIMAGE': '/fake/T3.AppImage'}):
            env = prepare.child_env()
        self.assertEqual(env['MEGU_SENTINEL'], 'kept')

    def test_run_extractor_passes_the_inputs_and_strips_appimage(self):
        """A real subprocess, so the argv and the env are proven, not assumed."""
        tree = self.tree()
        argv = tree.path('inputs/jar with space.jar')
        argv.parent.mkdir(parents=True, exist_ok=True)
        argv.write_text('jar')
        mappings = tree.write('inputs/client.txt', 'mappings')
        tree.write('tools/probe.py', (
            'import os, sys\n'
            'print("argv", *sys.argv[1:])\n'
            'print("APPIMAGE", os.environ.get("APPIMAGE", "<unset>"))\n'))
        item = entry('probe')
        with mock.patch.dict(os.environ, {'APPIMAGE': '/fake/T3.AppImage'}):
            result = prepare.run_extractor(tree.root, item, argv, mappings)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('APPIMAGE <unset>', result.stdout)
        self.assertIn('--write', result.stdout)
        self.assertIn(str(argv), result.stdout,
                      'a path with a space is passed as one argument')
        self.assertIn(str(mappings), result.stdout)

    def test_run_extractor_gives_a_server_tier_entry_no_mappings(self):
        """The server-tier extractor rejects `--mappings`; the argv must omit it."""
        tree = self.tree()
        argv = tree.path('inputs/server.jar')
        argv.parent.mkdir(parents=True, exist_ok=True)
        argv.write_text('jar')
        mappings = tree.write('inputs/client.txt', 'mappings')
        tree.write('tools/probe.py', (
            'import sys\n'
            'print("argv", *sys.argv[1:])\n'))
        result = prepare.run_extractor(tree.root, server_entry('probe'),
                                       argv, mappings)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(str(argv), result.stdout)
        self.assertNotIn('--mappings', result.stdout)
        self.assertNotIn(str(mappings), result.stdout)


# --------------------------------------------------------------------------- #
# the real tree
# --------------------------------------------------------------------------- #

class ThisTree(unittest.TestCase):
    """The pins this checkout ships, through the CLI a contributor runs."""

    def status(self):
        result = cli('--status', '--json')
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def verify(self):
        result = cli('--verify', '--json')
        return result, json.loads(result.stdout)

    def test_status_json_schema(self):
        report = self.status()
        for key in ('ok', 'format', 'minecraft', 'root', 'counts', 'artifacts',
                    'inputs', 'clean_room', 'findings', 'notes', 'mode'):
            self.assertIn(key, report)
        self.assertEqual(report['minecraft'], '1.21.1')
        self.assertEqual(report['format'], 1)
        self.assertEqual(report['mode'], 'status')
        self.assertIsInstance(report['ok'], bool)
        self.assertEqual(report['counts']['artifacts'], len(report['artifacts']))
        self.assertEqual(report['counts']['artifacts'], len(prepare.REGISTRY))
        self.assertIsInstance(report['findings'], list)
        for row in report['artifacts']:
            for key in ('id', 'extractor', 'artifact', 'pin', 'present', 'sha256',
                        'bytes', 'pinned_sha256', 'pinned_bytes', 'pin_match',
                        'state', 'extractor_version',
                        'pinned_extractor_version', 'version_match', 'problems'):
                self.assertIn(key, row)
            self.assertIn(row['state'], STATES)
            self.assertIsInstance(row['present'], bool)
            self.assertIsInstance(row['pin_match'], bool)
            self.assertEqual(list(row['problems']), [],
                             f'{row["id"]}: {row["problems"]}')
            self.assertTrue(row['version_match'],
                            f'{row["id"]} pin is behind its extractor')
        for name in ('jar', 'mappings'):
            entry_ = report['inputs'][name]
            for key in ('path', 'present', 'pinned', 'state'):
                self.assertIn(key, entry_)
            self.assertIn(entry_['state'], STATES)
        self.assertIn('ok', report['clean_room'])
        self.assertIsInstance(report['clean_room']['checked'], int)
        self.assertEqual(report['clean_room']['tracked'], [])

    def test_status_json_is_deterministic(self):
        first = cli('--status', '--json').stdout
        second = cli('--status', '--json').stdout
        self.assertEqual(first, second, 'a status report carries no timestamp')

    def test_status_json_has_no_wall_clock_field(self):
        report = self.status()
        for key in report:
            self.assertNotIn('time', key.lower())
            self.assertNotIn('date', key.lower())

    def test_verify_passes_on_the_real_pins(self):
        result, report = self.verify()
        self.assertEqual(result.returncode, 0,
                         f'stdout {result.stdout}\nstderr {result.stderr}')
        self.assertTrue(report['ok'], report['findings'])
        self.assertTrue(report['clean_room']['ok'])
        self.assertEqual([], report['findings'])

    def test_block_entity_facts_is_a_server_jar_tier(self):
        """The 9th pack file's extractor boots the server's live registries.

        It reads the pinned block table for the state-id numbering it emits, so
        it must be keyed by that table and recorded against the server jar —
        with no mappings input to record.
        """
        rows = [row for row in prepare.REGISTRY if row.id == 'block_entity_facts']
        self.assertEqual(len(rows), 1, 'register block_entity_facts exactly once')
        row = rows[0]
        self.assertEqual(row.extractor, 'tools/block_entity_facts_from_jar.py')
        self.assertEqual(row.artifact, 'assets/block_entity_facts_1211.json')
        self.assertEqual(row.requires, (prepare.REFERENCE_BLOCKS,))
        self.assertEqual(row.jar, prepare.SERVER_JAR)
        self.assertFalse(row.mappings)
        pin = json.loads((ROOT / row.pin).read_text())
        self.assertEqual(pin['jar_sha1'], prepare.SERVER_JAR_SHA1)
        self.assertNotIn('mappings_sha256', pin,
                         'a live-registry pin has no mappings to record')
        self.assertEqual(pin['extractor'], row.extractor)
        self.assertEqual(pin['extractor_version'],
                         prepare.extractor_version(ROOT, row))

    def test_villager_type_facts_is_a_server_jar_tier(self):
        """The villager table's extractor reads the jar's live `VillagerType`.

        `VillagerData` carries two registry ids and the biome -> type map is
        `VillagerType`'s static one, so the artifact is recorded against the
        server jar with no mappings input and no reference table: the jar's own
        objects answer every row.
        """
        rows = [row for row in prepare.REGISTRY if row.id == 'villager_type_facts']
        self.assertEqual(len(rows), 1, 'register villager_type_facts exactly once')
        row = rows[0]
        self.assertEqual(row.extractor, 'tools/villager_type_facts.py')
        self.assertEqual(row.artifact, 'assets/villager_type_facts_1211.json')
        self.assertEqual(row.pin, 'tools/villager_type_facts.pin.json')
        self.assertEqual(row.requires, ())
        self.assertEqual(row.jar, prepare.SERVER_JAR)
        self.assertFalse(row.mappings)
        pin = json.loads((ROOT / row.pin).read_text())
        self.assertEqual(pin['artifact'], row.artifact)
        self.assertEqual(pin['jar_sha1'], prepare.SERVER_JAR_SHA1)
        self.assertNotIn('mappings_sha256', pin,
                         'a live-registry pin has no mappings to record')
        self.assertEqual(pin['extractor'], row.extractor)
        self.assertEqual(pin['extractor_version'],
                         prepare.extractor_version(ROOT, row))

    def test_villager_type_facts_extractor_stages_the_oracle_it_names(self):
        """The oracle is a separate source file; a typo would only fail with the jar.

        Neither the pinned jar nor the artifact is available in a clean-room
        checkout, so the pin check above cannot notice a missing oracle path.
        The extractor's own recorded oracle and main class are checked here.
        """
        source = ROOT / 'tools/villager_type_facts.py'
        self.assertTrue(source.is_file())
        text = source.read_text()
        oracle = 'tools/villager-type-facts-oracle/VillagerTypeFactsOracle.java'
        self.assertIn(oracle, text)
        self.assertTrue((ROOT / oracle).is_file(),
                        'the oracle the extractor names is in this tree')
        self.assertIn('dev.megu.tools.VillagerTypeFactsOracle', text)
        self.assertIn("EXTRACTOR_VERSION = 1", text)

    def test_verify_agrees_with_the_tracked_pin_files(self):
        _, report = self.verify()
        for row in report['artifacts']:
            pinned = json.loads((ROOT / row['pin']).read_text())
            self.assertEqual(row['pinned_sha256'], pinned['artifact_sha256'])
            self.assertEqual(row['pinned_bytes'], pinned['artifact_bytes'])
            self.assertEqual(row['pinned_extractor_version'],
                             pinned['extractor_version'])
            self.assertEqual(pinned['minecraft'], '1.21.1')

    def test_verify_human_output_reports_pass(self):
        result = cli('--verify')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('prepare_vanilla_1211: PASS', result.stdout)
        self.assertNotIn('FAIL:', result.stdout)

    def test_status_human_output_lists_every_artifact(self):
        result = cli('--status')
        self.assertEqual(result.returncode, 0, result.stderr)
        for row in prepare.REGISTRY:
            self.assertIn(row.artifact, result.stdout)

    def test_verify_json_is_deterministic(self):
        first = cli('--verify', '--json').stdout
        second = cli('--verify', '--json').stdout
        self.assertEqual(first, second)


class CliContract(unittest.TestCase):
    """The exit contract: 0 consistent, 1 findings, 2 the check could not run."""

    def test_no_mode_is_a_usage_error(self):
        result = cli()
        self.assertEqual(result.returncode, 2)
        self.assertIn('--status', result.stderr)

    def test_two_modes_are_rejected(self):
        result = cli('--status', '--verify')
        self.assertEqual(result.returncode, 2)
        self.assertIn('not allowed with argument', result.stderr)

    def test_a_missing_root_is_an_input_error(self):
        result = cli('--status', '--root', str(ROOT / 'no-such-directory'))
        self.assertEqual(result.returncode, 2)
        self.assertIn('not a directory', result.stderr)

    def test_a_root_outside_a_repository_is_an_input_error(self):
        directory = Path(tempfile.mkdtemp(prefix='prepare-1211-plain-'))
        self.addCleanup(shutil.rmtree, directory, ignore_errors=True)
        result = cli('--verify', '--root', str(directory))
        self.assertEqual(result.returncode, 2)
        self.assertIn('not a git work tree', result.stderr)

    def test_a_tree_without_pins_fails(self):
        tree = Tree()
        self.addCleanup(tree.close)
        tree.write('.gitignore', '/assets/**/*_1211*\n')
        tree.stage('.gitignore')
        result = cli('--status', '--json', '--root', str(tree.root))
        self.assertEqual(result.returncode, 1,
                         'a checkout without its pins must not report PASS')
        report = json.loads(result.stdout)
        self.assertFalse(report['ok'])
        self.assertTrue(any('missing' in text for text in report['findings']))


class Rendering(unittest.TestCase):
    """The human report has to name what ran, what changed and what stopped it."""

    def report(self, **overrides):
        report = {
            'ok': True,
            'mode': 'write',
            'root': str(ROOT),
            'counts': {'artifacts': 0, 'present': 0, 'matching': 0},
            'artifacts': [],
            'inputs': {},
            'clean_room': {'ok': True, 'checked': 0, 'tracked': []},
            'findings': [],
            'blocking': [],
            'notes': [],
            'runs': [],
        }
        report.update(overrides)
        return report

    def test_a_pass_reports_the_counts(self):
        text = prepare.render_human(self.report(counts={'artifacts': 2,
                                                       'present': 2,
                                                       'matching': 2}), 'verify')
        self.assertIn('prepare_vanilla_1211: PASS (verify, 2 pinned, 2 present, '
                      '2 matching)', text)

    def test_a_failure_prints_each_finding(self):
        text = prepare.render_human(self.report(ok=False,
                                               findings=['a drift', 'a stray jar']),
                                    'verify')
        self.assertIn('prepare_vanilla_1211: FAIL', text)
        self.assertIn('  FAIL: a drift', text)
        self.assertIn('  FAIL: a stray jar', text)

    def test_a_write_report_names_each_run_and_its_pin(self):
        report = self.report(runs=[{'id': 'graphics_facts', 'ok': True, 'exit': 0,
                                    'pin_changed': True},
                                   {'id': 'world_facts', 'ok': False, 'exit': 3,
                                    'pin_changed': False}],
                             ok=False, findings=['world_facts exited 3'])
        text = prepare.render_human(report, 'write')
        self.assertIn('  ran graphics_facts: ok (pin updated)', text)
        self.assertIn('  ran world_facts: exit 3', text)

    def test_an_aborted_write_says_nothing_ran(self):
        text = prepare.render_human(self.report(ok=False, aborted='nothing ran',
                                               findings=['missing jar']), 'write')
        self.assertIn('  ABORTED: nothing ran', text)

    def test_an_unprepared_tree_is_pointed_at_write(self):
        text = prepare.render_human(self.report(counts={'artifacts': 2,
                                                        'present': 0,
                                                        'matching': 0}), 'verify')
        self.assertIn('`--write` prepares them', text)

    def test_a_write_report_serialises(self):
        """`--json` has to describe a write run as well as a status one."""
        report = self.report(runs=[{'id': 'graphics_facts', 'ok': True, 'exit': 0,
                                    'pin_changed': False}])
        encoded = json.dumps(report, indent=2, sort_keys=True)
        self.assertIn('graphics_facts', encoded)


if __name__ == '__main__':
    unittest.main()
