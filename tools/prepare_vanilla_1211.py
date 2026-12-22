#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Prepare every pinned 1.21.1 vanilla artifact from the user's own jar.

    prepare_vanilla_1211.py --status [--json]
    prepare_vanilla_1211.py --verify [--json]
    prepare_vanilla_1211.py --write [--jar PATH] [--server-jar PATH]
                            [--mappings PATH] [--json]

This is the single entrypoint for the generated facts Megu's Rust reads. Before
it, each artifact had its own generator and its own command, and a contributor
had to know which of them depended on which input, in which order, and how to
prove afterwards that the result was the pinned build rather than a plausible
table from some other jar. The registry below is that knowledge in one place.

Two halves, split the way `.gitignore` splits the tree:

  tracked    `tools/*.pin.json`, one digest manifest per artifact. Digests
             only: no Mojang content, so they can live in the index.
  local      `assets/**/*_1211*`, the artifacts themselves. Regenerable local
             outputs, kept out of the index, never redistributed.

Two pinned jars, split by what the extractor reads: the client jar for the
visual/resource tier (`graphics_facts`, `world_facts`, `level_event_sounds`) and
the bundler server jar for the live-registry tier (`behaviour_facts`,
`block_entity_facts`, `villager_type_facts`, whose oracles boot the server's
`Bootstrap` and read `BlockStateBase`/`Item`/`BlockEntityType`/`VillagerType`
objects). A server-tier extractor takes no `--mappings`: it resolves names
through the jar's own registries, not through obfuscated class names.

Modes:

  --status   what is on disk: per artifact present/missing, size, sha256, and
             whether it still matches its pin. Runs no extractor and needs no
             jar, so it is the answer to "is this checkout prepared?".
  --verify   the gate: every pin parses and still agrees with its extractor and
             with the pinned jar/mappings, every artifact that is present still
             matches its pin, and no Mojang input is tracked. Fails closed.
  --write    run each registered extractor in dependency order against your
             jar, then re-verify that every artifact matches its pin.

Exit status: 0 consistent, 1 findings, 2 the check could not run (no git, an
unreadable pin, a missing jar under --write).

The clean-room check is the other half of `--verify`. `.gitignore` keeps every
Mojang-derived path out of the index, and `git add -f` is how one gets back in,
so a tracked `.jar`, a tracked `assets/*_1211*` table, a tracked
`datapacks/vanilla/` member or a tracked `config_packets.bin` fails the run
instead of shipping. That check reads the *index* (`git ls-files`), not the
worktree: a local artifact is supposed to be there, only a tracked one is the
accident.

`tests/data/**/*_1211*` is deliberately outside the rules below. Those are
capture fixtures (`nether_fossil_*_1211.tsv.gz` and its `.meta.json`) tracked
with the server sha1, capture recipe and per-input digests that produced them;
`tools/provenance_check.py` owns that class. This gate covers the three classes
that carry no such record.
"""

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path
from typing import NamedTuple

ROOT = Path(__file__).resolve().parents[1]

FORMAT = 1
MC_VERSION = '1.21.1'
# The client jar both pinned extractors record in their pins, and the mappings
# input they resolve official names with. Neither is redistributable, so both
# are user-supplied inputs and only their digests are recorded.
CLIENT_JAR_SHA1 = '30c73b1c5da787909b2f73340419fdf13b9def88'
MAPPINGS_SHA256 = '140c47931cccc8fc9e4c22d7603e2d714d1a953a146f51ea7397d95c955536ec'
# `assets/blocks_1211.json` is not generated here: it is the pinned MIT
# PrismarineJS minecraft-data table (THIRD_PARTY.md §1) that the graphics facts
# cross-check their bytecode block names against. Its digest is pinned so a
# substituted table fails before a regeneration starts.
REFERENCE_BLOCKS = 'assets/blocks_1211.json'
REFERENCE_BLOCKS_SHA256 = \
    '7d1d95c4e0255f9f269293e8077c7923c9ec0ff902a9a475ed131da8b26bc654'

# The bundler server jar `tools/vanilla_java.py` pins, and the tier marker an
# Entry carries. A server-tier extractor reads the jar's live registries, so it
# needs no official mappings: there is nothing obfuscated to resolve.
SERVER_JAR_SHA1 = '59353fb40c36d304f2035d51e7d6e6baa98dc05c'
CLIENT_JAR = 'client'
SERVER_JAR = 'server'
DEFAULT_JAR = Path(os.environ.get(
    'MEGU_VANILLA_CLIENT_JAR',
    str(Path.home() / '.minecraft/versions/megu-1.21.1/megu-1.21.1.jar')))
DEFAULT_SERVER_JAR = Path(os.environ.get(
    'MEGU_VANILLA_SERVER_JAR',
    str(Path.home() / '.cache/megu-audit/load/vanilla/server.jar')))
DEFAULT_MAPPINGS = Path(os.environ.get(
    'MEGU_VANILLA_MAPPINGS',
    str(Path.home() / '.cache/megu-audit/client-1.21.1.txt')))

STATE_OK = 'OK'
STATE_MISSING = 'MISSING'
STATE_DRIFT = 'DRIFT'
STATE_PIN_MISSING = 'PIN_MISSING'
STATE_PIN_INVALID = 'PIN_INVALID'
STATE_ERROR = 'ERROR'

# Every field a pin must carry before it can be trusted as a provenance record.
PIN_FIELDS = ('artifact', 'artifact_bytes', 'artifact_sha256', 'extractor',
              'extractor_version', 'format', 'jar_sha1', 'mappings_sha256',
              'minecraft')
PIN_REQUIRED_STRINGS = ('artifact', 'artifact_sha256', 'extractor', 'jar_sha1',
                        'minecraft')


class PrepareError(Exception):
    """The answer is unknown, not clean: a fail-closed input error."""


class Entry(NamedTuple):
    """One pinned artifact and the generator that owns it."""

    id: str
    extractor: str
    artifact: str
    pin: str
    # Inputs the extractor reads besides its jar: a pinned reference table
    # (`assets/blocks_1211.json`) or a tracked source (`proto/src/data_v767.rs`).
    # Presence is required under `--write`; `assets/blocks_1211.json` is also
    # digest-pinned because a substituted table would renumber every row.
    requires: tuple
    # Ids that must be prepared first: this extractor reads their module (the
    # shared javap/mappings tier) or their artifact.
    depends_on: tuple
    # Which pinned jar the extractor reads, and whether it also takes the
    # official mappings. A server-tier extractor reads live registries, so it
    # resolves no obfuscated name and gets no `--mappings` argument.
    jar: str = CLIENT_JAR
    mappings: bool = True


# Dependency order is declared, not discovered: `world_facts` imports
# `vanilla_graphics_facts` for the bytecode tier rather than copying it, so a
# break in that tier is attributed to `graphics_facts` before it can be
# reported twice as two unrelated failures.
REGISTRY = (
    Entry(id='graphics_facts',
          extractor='tools/vanilla_graphics_facts.py',
          artifact='assets/vanilla_graphics_facts_1211.json',
          pin='tools/vanilla_graphics_facts.pin.json',
          requires=(REFERENCE_BLOCKS,),
          depends_on=()),
    Entry(id='world_facts',
          extractor='tools/vanilla_world_facts.py',
          artifact='assets/vanilla_world_facts_1211.json',
          pin='tools/vanilla_world_facts.pin.json',
          requires=(),
          depends_on=('graphics_facts',)),
    # The server jar's own registries answer these; nothing here is a transcription.
    # `assets/blocks_1211.json` fixes the block order and `proto/src/data_v767.rs`
    # the protocol item order, and the extractor fails when either disagrees with
    # the jar instead of writing a plausible table.
    Entry(id='behaviour_facts',
          extractor='tools/block_behaviour_facts.py',
          artifact='assets/block_behaviour_facts_1211.json',
          pin='tools/block_behaviour_facts.pin.json',
          requires=(REFERENCE_BLOCKS, 'proto/src/data_v767.rs'),
          depends_on=(),
          jar=SERVER_JAR,
          mappings=False),
    # The chunk packet's `BlockEntityInfo` rows, the `0x07` block-entity update
    # packets and the piston `hasBlockEntity` predicate all read this one table,
    # so it is generated once from the jar's own `BlockEntityType` factories
    # rather than transcribed per consumer. `assets/blocks_1211.json` fixes the
    # state-id numbering the extractor's rows are keyed by.
    Entry(id='block_entity_facts',
          extractor='tools/block_entity_facts_from_jar.py',
          artifact='assets/block_entity_facts_1211.json',
          pin='tools/vanilla_block_entity_facts.pin.json',
          requires=(REFERENCE_BLOCKS,),
          depends_on=(),
          jar=SERVER_JAR,
          mappings=False),
    # The block sound groups (`BlockState.getSoundGroup()`'s SoundType: volume,
    # pitch and the break/place/step/hit/fall events) live in the jar's own
    # registries, so the same live-registry tier reads them. Every block-sound
    # consumer — break level events, place sounds, footsteps, landing thuds —
    # resolves through this one table rather than a per-block name list.
    # `assets/blocks_1211.json` fixes the block order the rows are keyed by.
    Entry(id='block_sound_facts',
          extractor='tools/block_sound_facts.py',
          artifact='assets/block_sound_facts_1211.json',
          pin='tools/block_sound_facts.pin.json',
          requires=(REFERENCE_BLOCKS,),
          depends_on=(),
          jar=SERVER_JAR,
          mappings=False),
    # `VillagerData` carries two registry ids (villager type and profession) and
    # the type `VillagerType.byBiome` answers at a spawn position. Vanilla owns
    # all three in `VillagerType`'s static biome map plus both registries'
    # bootstrap order, so the jar's live objects are the only source; nothing
    # else fixes those ids.
    # Every `minecraft:data_component_type` id's own `streamCodec()` bytes plus
    # the `DataComponentPatch` framing, serialized from the jar's live values.
    # The three component owners (`proto/src/codec.rs`,
    # `client-app/src/protocol.rs`, `src/menus_and_items.rs`) pin one hand-written
    # payload per id; this artifact is the jar's answer for that same set, so a
    # shape that drifts from vanilla is caught by the oracle instead of by a
    # player's inventory.
    Entry(id='component_wire_vectors',
          extractor='tools/component_wire_oracle.py',
          artifact='assets/component_wire_vectors_1211.json',
          pin='tools/component_wire_vectors.pin.json',
          requires=(),
          depends_on=(),
          jar=SERVER_JAR,
          mappings=False),
    Entry(id='villager_type_facts',
          extractor='tools/villager_type_facts.py',
          artifact='assets/villager_type_facts_1211.json',
          pin='tools/villager_type_facts.pin.json',
          requires=(),
          depends_on=(),
          jar=SERVER_JAR,
          mappings=False),
    # The level-event switch is the jar's own case table: `LevelRenderer`'s
    # `levelEvent`/`globalLevelEvent` bytecode gives each event id the
    # `SoundEvents` entry it plays, the `SoundSource` category and the
    # volume/pitch it pushes, so nothing here is transcribed. Break/place
    # sound groups resolve per block through `block_sound_facts` at runtime,
    # not at generation, so only the shared javap/mappings tier
    # (`graphics_facts`) has to be prepared first.
    Entry(id='level_event_sounds',
          extractor='tools/level_event_sounds.py',
          artifact='assets/level_event_sounds_1211.json',
          pin='tools/level_event_sounds.pin.json',
          requires=(),
          depends_on=('graphics_facts',)),
)

# Tracked-path classes `.gitignore` keeps out of the index. A tracked match means
# someone force-added a Mojang input, which is what a release must never carry.
CLEAN_ROOM_RULES = (
    ('a compiled archive or class file',
     re.compile(r'(^|/)[^/]*\.(jar|class)$')),
    ('a generated 1.21.1 asset table',
     re.compile(r'^assets/.*_1211')),
    ('a member of the vanilla datapack',
     re.compile(r'^datapacks/vanilla/')),
    ('the captured configuration packets',
     re.compile(r'^config_packets\.bin$')),
    ('a region file',
     re.compile(r'(^|/)[^/]*\.mca$')),
)

EXTRACTOR_VERSION_RE = re.compile(r'^EXTRACTOR_VERSION\s*=\s*(\d+)\s*$', re.MULTILINE)


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, 'rb') as stream:
        for chunk in iter(lambda: stream.read(1 << 20), b''):
            digest.update(chunk)
    return digest.hexdigest()


def sha1_file(path):
    digest = hashlib.sha1()
    with open(path, 'rb') as stream:
        for chunk in iter(lambda: stream.read(1 << 20), b''):
            digest.update(chunk)
    return digest.hexdigest()


def child_env(environ=None):
    """The environment for an extractor subprocess.

    This tree is often prepared from inside a T3 Code AppImage, which exports
    `APPIMAGE` and friends and makes a bare `ls`/`find`/`java` resolve to the
    shim. The extractors shell out to `javap` for the bytecode tier, so the
    child env is the documented `env -u APPIMAGE` form: strip the variable
    instead of adding a shell dependency.
    """
    env = dict(os.environ if environ is None else environ)
    env.pop('APPIMAGE', None)
    return env


def prepare_order(registry=REGISTRY):
    """Dependencies first, otherwise the declared order. Cycles fail closed."""
    by_id = {}
    for entry in registry:
        if entry.id in by_id:
            raise PrepareError(f'duplicate registry id {entry.id!r}')
        by_id[entry.id] = entry
    ordered = []
    visited = set()
    visiting = []

    def visit(entry):
        if entry.id in visited:
            return
        if entry.id in visiting:
            chain = ' -> '.join(visiting + [entry.id])
            raise PrepareError(f'registry dependency cycle: {chain}')
        visiting.append(entry.id)
        for dep in entry.depends_on:
            if dep not in by_id:
                raise PrepareError(
                    f'{entry.id} depends on unknown id {dep!r}')
            visit(by_id[dep])
        visiting.pop()
        visited.add(entry.id)
        ordered.append(entry)

    for entry in registry:
        visit(entry)
    return tuple(ordered)


def git_top_level(root):
    """The worktree root, so a subtree `--root` cannot report a false clean."""
    if shutil.which('git') is None:
        raise PrepareError('git is not on PATH, so the clean-room index check cannot run')
    result = subprocess.run(['git', 'rev-parse', '--show-toplevel'],
                            cwd=str(root), capture_output=True, text=True, check=False)
    if result.returncode != 0:
        detail = (result.stderr or result.stdout).strip()
        raise PrepareError(f'{root} is not a git work tree: {detail or "git rev-parse failed"}')
    return Path(result.stdout.strip()).resolve()


def git_index(root):
    """The tracked path set, as the index sees it.

    `git ls-files` lists staged and committed paths, which is exactly the set a
    release would publish. The worktree is the wrong source: a local artifact is
    supposed to be on disk and absent from this list.
    """
    root = Path(root).resolve()
    top = git_top_level(root)
    if top != root:
        raise PrepareError(f'--root must be the repository root: {root} is inside {top}')
    result = subprocess.run(['git', 'ls-files', '-z'],
                            cwd=str(root), capture_output=True, text=True, check=False)
    if result.returncode != 0:
        detail = (result.stderr or result.stdout).strip()
        raise PrepareError(f'git ls-files failed in {root}: {detail or result.returncode}')
    return [name for name in result.stdout.split('\0') if name]


def clean_room(root, tracked=None):
    """Tracked paths that `.gitignore` was supposed to keep out of the index."""
    tracked = git_index(root) if tracked is None else list(tracked)
    offenders = []
    for path in tracked:
        for label, pattern in CLEAN_ROOM_RULES:
            if pattern.search(path):
                offenders.append({'path': path, 'rule': label})
                break
    return {
        'ok': not offenders,
        'checked': len(tracked),
        'tracked': offenders,
        'rules': [label for label, _ in CLEAN_ROOM_RULES],
    }


def extractor_version(root, entry):
    """The version the extractor source declares right now.

    Read from the source rather than by importing it: the pin records the
    version that produced it, so a generator change that bumps the constant
    without a `--write` has to show up as drift instead of as a silent pass.
    """
    source = root / entry.extractor
    try:
        text = source.read_text(encoding='utf-8')
    except OSError:
        return None
    match = EXTRACTOR_VERSION_RE.search(text)
    return int(match.group(1)) if match else None


def read_pin(root, entry):
    """`(pin, None)` or `(None, problem)` - never a guess."""
    path = root / entry.pin
    try:
        text = path.read_text(encoding='utf-8')
    except FileNotFoundError:
        return None, f'missing {entry.pin}; run --write once to pin the output'
    except OSError as error:
        return None, f'{entry.pin} is unreadable: {error}'
    try:
        pin = json.loads(text)
    except json.JSONDecodeError as error:
        return None, f'{entry.pin} is not JSON: {error}'
    if not isinstance(pin, dict):
        return None, f'{entry.pin} is not a JSON object'
    return pin, None


def pin_required_fields(entry):
    """The fields this entry's pin must carry.

    `mappings_sha256` is required only for an extractor that resolves names
    through the official mappings; a server-tier extractor reads the live
    registries and has no mappings input to record.
    """
    return tuple(field for field in PIN_FIELDS
                 if entry.mappings or field != 'mappings_sha256')


def entry_jar_sha1(entry):
    """The digest of the jar an entry's extractor reads."""
    return SERVER_JAR_SHA1 if entry.jar == SERVER_JAR else CLIENT_JAR_SHA1


def pin_problems(entry, pin):
    """Every way the recorded manifest can disagree with what we know."""
    problems = []
    missing = [field for field in pin_required_fields(entry) if field not in pin]
    if missing:
        problems.append(f'{entry.pin} misses {", ".join(missing)}')
        return problems
    for field in PIN_REQUIRED_STRINGS:
        if not isinstance(pin[field], str) or not pin[field]:
            problems.append(f'{entry.pin} has a non-string {field}')
    digest = pin['artifact_sha256']
    if isinstance(digest, str) and not re.fullmatch(r'[0-9a-f]{64}', digest):
        problems.append(f'{entry.pin} artifact_sha256 is not a sha256 digest')
    if not isinstance(pin['artifact_bytes'], int) or pin['artifact_bytes'] <= 0:
        problems.append(f'{entry.pin} artifact_bytes is not a positive integer')
    if not isinstance(pin['extractor_version'], int):
        problems.append(f'{entry.pin} extractor_version is not an integer')
    if pin['extractor'] != entry.extractor:
        problems.append(f'{entry.pin} names extractor {pin["extractor"]!r}, '
                        f'the registry says {entry.extractor!r}')
    if pin['artifact'] != entry.artifact:
        problems.append(f'{entry.pin} names artifact {pin["artifact"]!r}, '
                        f'the registry says {entry.artifact!r}')
    if pin['minecraft'] != MC_VERSION:
        problems.append(f'{entry.pin} names minecraft {pin["minecraft"]!r}, '
                        f'not {MC_VERSION}')
    if pin['format'] != FORMAT:
        problems.append(f'{entry.pin} names pin format {pin["format"]!r}, '
                        f'not {FORMAT}')
    expected_jar = entry_jar_sha1(entry)
    if pin['jar_sha1'] != expected_jar:
        problems.append(f'{entry.pin} names jar_sha1 {pin["jar_sha1"]!r}, not '
                        f'the pinned {entry.jar} jar {expected_jar}')
    if entry.mappings and pin['mappings_sha256'] != MAPPINGS_SHA256:
        problems.append(f'{entry.pin} names mappings_sha256 '
                        f'{pin["mappings_sha256"]!r}, not the pinned mappings')
    return problems


def artifact_state(root, entry, pin):
    """Present/missing/drifted for one artifact, plus the digests to report."""
    row = {
        'id': entry.id,
        'extractor': entry.extractor,
        'artifact': entry.artifact,
        'pin': entry.pin,
        'present': False,
        'sha256': None,
        'bytes': None,
        'pinned_sha256': None,
        'pinned_bytes': None,
        'pin_match': False,
        'extractor_version': None,
        'pinned_extractor_version': None,
        'version_match': False,
        'state': STATE_MISSING,
    }
    if pin is not None:
        row['pinned_sha256'] = pin.get('artifact_sha256')
        row['pinned_bytes'] = pin.get('artifact_bytes')
        row['pinned_extractor_version'] = pin.get('extractor_version')
    row['extractor_version'] = extractor_version(root, entry)
    row['version_match'] = (row['extractor_version'] is not None
                            and row['extractor_version'] == row['pinned_extractor_version'])
    path = root / entry.artifact
    if pin is None:
        row['state'] = STATE_PIN_MISSING
        return row
    if not path.is_file():
        return row
    try:
        row['bytes'] = path.stat().st_size
        row['sha256'] = sha256_file(path)
    except OSError:
        row['state'] = STATE_ERROR
        return row
    row['present'] = True
    row['pin_match'] = (row['sha256'] == row['pinned_sha256']
                        and row['bytes'] == row['pinned_bytes'])
    row['state'] = STATE_OK if row['pin_match'] else STATE_DRIFT
    return row


def target_state(path, digest_sha1=None, digest_sha256=None, pinned_sha1=None, pinned_sha256=None):
    """Report a user-supplied input: present, readable, and the pinned build."""
    report = {
        'path': str(path),
        'present': False,
        'sha1': None,
        'sha256': None,
        'pinned': None,
        'state': STATE_MISSING,
    }
    if not path.is_file():
        return report
    report['present'] = True
    if not digest_sha1 and not digest_sha256:
        # Nothing to compare against, so presence is all this input claims.
        report['state'] = STATE_OK
        return report
    try:
        if digest_sha1:
            report['sha1'] = sha1_file(path)
        if digest_sha256:
            report['sha256'] = sha256_file(path)
    except OSError:
        report['state'] = STATE_ERROR
        return report
    actual = report['sha1'] if digest_sha1 else report['sha256']
    pinned = pinned_sha1 if digest_sha1 else pinned_sha256
    report['pinned'] = pinned
    report['state'] = STATE_OK if actual == pinned else STATE_DRIFT
    return report


def block(report, text):
    """A finding that `--write` must refuse to start on."""
    report['findings'].append(text)
    report['blocking'].append(text)


def inspect(root, registry=REGISTRY, jar=DEFAULT_JAR, mappings=DEFAULT_MAPPINGS,
            tracked=None, require_tracked_pins=True,
            server_jar=DEFAULT_SERVER_JAR):
    """The one place both --status and --verify get their answer from.

    `require_tracked_pins` is off only under `--write`: that mode cannot commit,
    so the pin it just rewrote is untracked until the contributor stages it, and
    failing the run for the driver's own output would be a false finding.
    """
    root = Path(root).resolve()
    jar = Path(jar)
    mappings = Path(mappings)
    server_jar = Path(server_jar)
    uses_client_jar = any(entry.jar == CLIENT_JAR for entry in registry)
    uses_server_jar = any(entry.jar == SERVER_JAR for entry in registry)
    uses_mappings = any(entry.mappings for entry in registry)
    report = {
        'ok': True,
        'format': FORMAT,
        'minecraft': MC_VERSION,
        'root': str(root),
        'counts': {'artifacts': 0, 'present': 0, 'matching': 0},
        'artifacts': [],
        'inputs': {},
        'clean_room': {},
        'findings': [],
        # The subset `--write` must refuse to start on: a wrong input or a
        # tracked Mojang file cannot be fixed by regenerating, and rewriting the
        # pins over a broken input would record the wrong build as pinned. A pin
        # that disagrees with its extractor is *not* here on purpose: that is
        # exactly what `--write` exists to re-record.
        'blocking': [],
        'notes': [],
    }
    if not root.is_dir():
        raise PrepareError(f'root is not a directory: {root}')

    # ---- the pinned jars and the mappings: inputs, not outputs --------------
    jar_report = target_state(jar, digest_sha1=True, pinned_sha1=CLIENT_JAR_SHA1)
    server_jar_report = target_state(server_jar, digest_sha1=True,
                                     pinned_sha1=SERVER_JAR_SHA1)
    mappings_report = target_state(mappings, digest_sha256=True,
                                   pinned_sha256=MAPPINGS_SHA256)
    references = {}
    for entry in registry:
        for name in entry.requires:
            if name in references:
                references[name]['required_by'] += ', ' + entry.id
                continue
            pinned = REFERENCE_BLOCKS_SHA256 if name == REFERENCE_BLOCKS else None
            references[name] = dict(target_state(root / name,
                                                 digest_sha256=bool(pinned),
                                                 pinned_sha256=pinned),
                                    required_by=entry.id)
    references = list(references.values())
    report['inputs'] = {'jar': jar_report, 'server_jar': server_jar_report,
                        'mappings': mappings_report, 'references': references}

    for name, report_row, present, path, drift in (
        ('client', jar_report, uses_client_jar, jar,
         'every artifact regenerated from it would be unpinnable'),
        ('server', server_jar_report, uses_server_jar, server_jar,
         'every registry fact regenerated from it would be unpinnable'),
    ):
        if report_row['state'] == STATE_MISSING:
            if present:
                report['notes'].append(
                    f'pinned {name} jar absent ({path}), so regeneration '
                    'cannot run here')
        elif report_row['state'] == STATE_DRIFT:
            block(report,
                  f'{path} is sha1 {report_row["sha1"]}, not the pinned '
                  f'{name} jar {report_row["pinned"]}: {drift}')
    if mappings_report['state'] == STATE_MISSING:
        if uses_mappings:
            report['notes'].append(
                f'official mappings absent ({mappings}); --write needs them '
                '(set MEGU_VANILLA_MAPPINGS)')
    elif mappings_report['state'] == STATE_DRIFT and uses_mappings:
        block(report,
              f'{mappings} is sha256 {mappings_report["sha256"]}, not the pinned '
              'mappings; official names would resolve differently')
    for reference in references:
        if reference['state'] == STATE_DRIFT:
            block(report,
                  f'{reference["path"]} is sha256 {reference["sha256"]}, not the '
                  f'pinned {reference["pinned"]} ({reference["required_by"]} '
                  'cross-checks its block names against it)')
        elif reference['state'] == STATE_MISSING:
            report['notes'].append(
                f'{reference["path"]} absent; {reference["required_by"]} needs it '
                'before --write can run')

    # ---- the clean-room index ----------------------------------------------
    if tracked is None:
        tracked = git_index(root)
    report['clean_room'] = clean_room(root, tracked=tracked)
    for offender in report['clean_room']['tracked']:
        block(report,
              f'{offender["path"]} is tracked and is {offender["rule"]}; '
              '`.gitignore` keeps it out of the index, so it was force-added. '
              'Untrack it (`git rm --cached`) and regenerate locally instead')

    # ---- one row per pinned artifact ---------------------------------------
    index = set(tracked)
    for entry in registry:
        pin, problem = read_pin(root, entry)
        problems = pin_problems(entry, pin) if pin is not None else [problem]
        row = artifact_state(root, entry, pin)
        if require_tracked_pins and entry.pin not in index:
            problems.append(f'{entry.pin} is not tracked; the pin is the half '
                            'that carries the provenance')
        if row['extractor_version'] is None:
            problems.append(f'{entry.extractor} declares no EXTRACTOR_VERSION, '
                            'so the pin cannot be checked against it')
        elif pin is not None and not row['version_match']:
            problems.append(
                f'{entry.extractor} declares version {row["extractor_version"]}, '
                f'the pin records {row["pinned_extractor_version"]}; rerun '
                '--write and bump the pin if the change is intended')
        row['problems'] = problems
        if problems:
            # A pin problem is the finding even when the artifact itself is
            # absent: without a manifest there is nothing to compare against.
            if row['state'] in (STATE_MISSING, STATE_OK):
                row['state'] = STATE_PIN_INVALID
            report['findings'].extend(f'{entry.id}: {text}' for text in problems)
        if row['state'] == STATE_DRIFT:
            report['findings'].append(
                f'{entry.id}: {entry.artifact} is {row["bytes"]} B sha256 '
                f'{row["sha256"]}, the pin records {row["pinned_bytes"]} B sha256 '
                f'{row["pinned_sha256"]}; it is stale or hand edited, so rerun --write')
        elif row['state'] == STATE_MISSING:
            report['notes'].append(
                f'{entry.id}: {entry.artifact} absent (a local output); --write '
                'regenerates it')
        elif row['state'] == STATE_ERROR:
            report['findings'].append(f'{entry.id}: {entry.artifact} is unreadable')
        report['artifacts'].append(row)
        report['counts']['artifacts'] += 1
        report['counts']['present'] += 1 if row['present'] else 0
        report['counts']['matching'] += 1 if row['pin_match'] else 0

    report['ok'] = not report['findings']
    return report


def run_extractor(root, entry, jar, mappings):
    """Run one extractor's `--write` against the pinned inputs.

    `jar` is the entry's own jar: the caller resolves which of the two pinned
    jars this entry reads. Only a mappings-tier extractor is given the official
    mappings; a server-tier one would otherwise reject the unknown argument,
    and it has nothing obfuscated to resolve.
    """
    command = [sys.executable, str(Path(root) / entry.extractor), '--write',
               '--jar', str(jar)]
    if entry.mappings:
        command.extend(['--mappings', str(mappings)])
    return subprocess.run(command, cwd=str(root), env=child_env(),
                          capture_output=True, text=True, check=False)


def tail(text, lines=12):
    """The last lines of an extractor's output, for a bounded report."""
    stripped = [line for line in (text or '').splitlines() if line.strip()]
    return '\n'.join(stripped[-lines:])


def write_all(root, registry=REGISTRY, jar=DEFAULT_JAR, mappings=DEFAULT_MAPPINGS,
              runner=run_extractor, tracked=None,
              server_jar=DEFAULT_SERVER_JAR):
    """Regenerate every artifact in dependency order, then prove it matches."""
    root = Path(root).resolve()
    report = inspect(root, registry=registry, jar=jar, mappings=mappings,
                     tracked=tracked, require_tracked_pins=False,
                     server_jar=server_jar)
    report['mode'] = 'write'
    report['runs'] = []
    # A pin that disagrees with its extractor is not blocking: re-recording it is
    # what --write does. `pin_changed` below makes that visible instead of quiet.
    if report['blocking']:
        report['ok'] = False
        report['findings'] = list(report['blocking'])
        report['aborted'] = 'the inputs are not ready; nothing was regenerated'
        return report
    inputs = report['inputs']
    uses_client_jar = any(entry.jar == CLIENT_JAR for entry in registry)
    uses_server_jar = any(entry.jar == SERVER_JAR for entry in registry)
    uses_mappings = any(entry.mappings for entry in registry)
    for needed, name, key, hint in (
        (uses_client_jar, 'jar', 'jar', 'MEGU_VANILLA_CLIENT_JAR'),
        (uses_server_jar, 'server jar', 'server_jar', 'MEGU_VANILLA_SERVER_JAR'),
        (uses_mappings, 'mappings', 'mappings', 'MEGU_VANILLA_MAPPINGS'),
    ):
        if needed and inputs[key]['state'] == STATE_MISSING:
            block(report, f'missing {name}: {inputs[key]["path"]} '
                          f'(set {hint})')
    for reference in inputs['references']:
        if reference['state'] == STATE_MISSING:
            hint = ('supply the pinned PrismarineJS table (tools/vanilla_data/'
                    'export_block_registry_assets.py --blocks-json)'
                    if Path(reference['path']).name == Path(REFERENCE_BLOCKS).name
                    else 'restore the tracked protocol item table')
            block(report, f'{reference["path"]} is missing, required by '
                          f'{reference["required_by"]}: {hint}')
    if report['blocking']:
        report['ok'] = False
        # Report the reasons the run did not start, not the pin findings it was
        # about to fix: those would read as failures of a mode that repairs them.
        report['findings'] = list(report['blocking'])
        report['aborted'] = 'the inputs are not ready; nothing was regenerated'
        return report

    before = {row['id']: row for row in report['artifacts']}
    runs = {}
    server_jar = Path(server_jar)
    for entry in prepare_order(registry):
        entry_jar = server_jar if entry.jar == SERVER_JAR else Path(jar)
        result = runner(root, entry, entry_jar, Path(mappings))
        run = {
            'id': entry.id,
            'exit': result.returncode,
            'stdout': tail(result.stdout),
            'stderr': tail(result.stderr),
            'ok': result.returncode == 0,
            'pin_changed': False,
        }
        runs[entry.id] = run
        report['runs'].append(run)
        if result.returncode != 0:
            # The pin findings gathered before the run described what this mode
            # was about to repair. The failure is the only thing to report now.
            report['findings'] = [
                f'{entry.id}: {entry.extractor} --write exited '
                f'{result.returncode}; {tail(result.stderr, 4) or "no error text"}']
            report['ok'] = False
            return report

    # Re-read everything from disk: the extractors wrote both halves, so this is
    # the check that the run produced the pins it now claims.
    after = inspect(root, registry=registry, jar=jar, mappings=mappings,
                    tracked=tracked, require_tracked_pins=False,
                    server_jar=server_jar)
    report['artifacts'] = after['artifacts']
    report['counts'] = after['counts']
    report['clean_room'] = after['clean_room']
    report['findings'] = after['findings']
    report['blocking'] = after['blocking']
    report['notes'] = after['notes']
    for row in after['artifacts']:
        run = runs.get(row['id'])
        if run is not None:
            # A version-only re-pin changes no digest, so compare the whole
            # manifest identity rather than `artifact_sha256` alone.
            keys = ('pinned_sha256', 'pinned_bytes', 'pinned_extractor_version')
            previous = before.get(row['id'], {})
            run['pin_changed'] = (tuple(previous.get(key) for key in keys)
                                  != tuple(row[key] for key in keys))
        if not row['present']:
            report['findings'].append(
                f'{row["id"]}: {row["artifact"]} still absent after --write')
        elif not row['pin_match']:
            report['findings'].append(
                f'{row["id"]}: {row["artifact"]} does not match {row["pin"]} '
                'after --write')
    report['ok'] = not report['findings']
    return report


def display(path, root):
    """Repository-relative when it is inside the root, absolute otherwise."""
    try:
        return Path(path).relative_to(root).as_posix()
    except ValueError:
        return str(path)


def render_table(report):
    """One line per pinned artifact, then one per input they are built from.

    Digests are shortened here on purpose: the pins are compared by their first
    characters in a terminal, and `--json` carries the full value.
    """
    lines = []
    for row in report['artifacts']:
        digest = row['sha256'][:12] if row['sha256'] else '-'
        pinned = row['pinned_sha256'][:12] if row['pinned_sha256'] else '-'
        size = f'{row["bytes"]} B' if row['bytes'] is not None else '-'
        lines.append(f'  {row["state"]:<11} {row["artifact"]:<44} {size:>10} '
                     f'sha256 {digest} pin {pinned}')
    inputs = report.get('inputs') or {}
    for name in ('jar', 'server_jar', 'mappings'):
        entry = inputs.get(name)
        if not entry:
            continue
        value = entry.get('sha1') or entry.get('sha256') or '-'
        lines.append(f'  {entry["state"]:<11} {name:<44} {"input":>10} '
                     f'value {value[:12]}')
    for reference in inputs.get('references') or ():
        value = reference.get('sha256') or '-'
        lines.append(f'  {reference["state"]:<11} '
                     f'{display(reference["path"], report["root"]):<44} '
                     f'{"input":>10} value {value[:12]}')
    return lines


def verdict(report, mode):
    counts = report['counts']
    detail = (f'{counts["artifacts"]} pinned, {counts["present"]} present, '
              f'{counts["matching"]} matching')
    return f'prepare_vanilla_1211: {"PASS" if report["ok"] else "FAIL"} ({mode}, {detail})'


def render_human(report, mode):
    """The contributor-facing report: the verdict, the rows, then the fixes."""
    lines = [verdict(report, mode)]
    lines.extend(render_table(report))
    if report.get('aborted'):
        lines.append(f'  ABORTED: {report["aborted"]}')
    for run in report.get('runs', ()):
        state = 'ok' if run['ok'] else f'exit {run["exit"]}'
        changed = ' (pin updated)' if run.get('pin_changed') else ''
        lines.append(f'  ran {run["id"]}: {state}{changed}')
    for note in report['notes']:
        lines.append(f'  NOTICE: {note}')
    for finding in report['findings']:
        lines.append(f'  FAIL: {finding}')
    if report['ok'] and not report['counts']['present'] and mode != 'write':
        lines.append('  NOTICE: no artifact is generated on this tree yet; '
                     '`--write` prepares them from your jar')
    return '\n'.join(lines)


def main(argv=None):
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--root', type=Path, default=ROOT,
                        help='repository root to read the pins and the index from')
    parser.add_argument('--jar', type=Path, default=DEFAULT_JAR,
                        help='the pinned 1.21.1 client jar')
    parser.add_argument('--server-jar', type=Path, default=DEFAULT_SERVER_JAR,
                        help='the pinned 1.21.1 bundler server jar')
    parser.add_argument('--mappings', type=Path, default=DEFAULT_MAPPINGS,
                        help='official (Mojang) client mappings for 1.21.1')
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--status', action='store_true',
                      help='report what is on disk; runs no extractor')
    mode.add_argument('--verify', action='store_true',
                      help='verify the pins and the clean-room index')
    mode.add_argument('--write', action='store_true',
                      help='regenerate every artifact, then verify it')
    parser.add_argument('--json', action='store_true',
                        help='machine-readable report for CI and the launcher')
    args = parser.parse_args(argv)

    name = 'status' if args.status else 'verify' if args.verify else 'write'
    try:
        if args.write:
            report = write_all(args.root, jar=args.jar, mappings=args.mappings,
                               server_jar=args.server_jar)
        else:
            report = inspect(args.root, jar=args.jar, mappings=args.mappings,
                             server_jar=args.server_jar)
            report['mode'] = name
    except PrepareError as error:
        print(f'prepare_vanilla_1211: {error}', file=sys.stderr)
        return 2
    except (OSError, ValueError) as error:
        print(f'prepare_vanilla_1211: {error}', file=sys.stderr)
        return 2

    if args.json:
        print(json.dumps(report, indent=2, sort_keys=True))
    else:
        print(render_human(report, name))
    return 0 if report['ok'] else 1


if __name__ == '__main__':
    sys.exit(main())
