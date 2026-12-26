#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Parity corpus harness: verdict logic, CLI strictness, and live corpora.

Five groups, separated by what they need:

  FrameworkVerdict      the verdict ladder alone. Always runs: a corpus that
                        measured nothing must be a false green, never a pass.
  RunnerCli             the runner's exit codes as a subprocess, because the
                        whole point of `--allow-no-jar` is that the *default*
                        refuses to run without the oracle.
  PrimitiveTests        pure readers — the PNG header, the `javap` operand
                        grammar, the light window, all five atlas source kinds,
                        and the source-contract readers rejecting a renamed
                        anchor instead of accepting it.
  PlantedDivergence     a corpus pointed at a deliberately broken oracle must
                        fail and name the break: a tampered biome colour, a
                        deleted sprite, a renamed display slot, a recipe
                        serializer dropped from the registry, and a recorded
                        loot gap that starts resolving, and `runtime_diff`
                        source contracts drifting away from the JAR facts.
  LiveCorpora           every corpus against this machine's pinned JAR, with a
                        floor on the check count so a vacuous run cannot pass.

The JAR and the mappings are user-supplied local inputs, so each group that
needs them skips with a stated reason when absent rather than passing silently.
"""

import contextlib
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

from parity_corpus import megusrc, pins
from parity_corpus.bytecode import (
    BytecodeError,
    Instruction,
    Mappings,
    default_mappings,
)
from parity_corpus.chunk_light_corpus import light_window
from parity_corpus.corpus import (
    CorpusContext,
    CorpusError,
    MissingInput,
    Outcome,
    Result,
    Verdict,
    bad,
    contains_all,
    corpora,
    evaluate,
    expect,
    ok,
    run_corpus,
)
from parity_corpus.entity_save_corpus import entity_registrations
from parity_corpus.jar import Jar, JarError, default_jar, png_size_of
from parity_corpus.runner import (
    EXIT_DIVERGENCE,
    EXIT_FALSE_GREEN,
    EXIT_MISSING_INPUT,
    EXIT_PASS,
    EXIT_USAGE,
    main,
    report_json,
)
from parity_corpus.texture_atlas_corpus import (
    TextureAtlasCorpus,
    directory_entries,
    resolve_atlas,
    resolve_source,
)

JAR = default_jar()
MAPPINGS = default_mappings()
RUNNER = ROOT / "tools/parity_corpus/runner.py"

requires_jar = unittest.skipUnless(JAR.is_file(), f"oracle JAR absent: {JAR}")
requires_mappings = unittest.skipUnless(
    MAPPINGS.is_file(), f"pinned mappings absent: {MAPPINGS}"
)

BIOMES = "data/minecraft/worldgen/biome/"
DIMENSION_TYPES = "data/minecraft/dimension_type/"
BIOME_TAGS = "data/minecraft/tags/worldgen/biome/"
ATLASES = "assets/minecraft/atlases/"
TEXTURES = "assets/minecraft/textures/"
#: A `single` source in `blocks.json`, so deleting it must be noticed.
SINGLE_SPRITE = "entity/bell/bell_body"


def run_runner(*arguments):
    """Run the runner as the CLI it is, capturing both streams.

    The interpreter is resolved from `PATH` rather than reused from
    `sys.executable`: a test runner embedded in another application can carry a
    bundled loader that the spawned process cannot use. The child also gets a
    sanitized environment, because an inherited loader path would decide which
    `libstdc++` the interpreter picks up.
    """
    environment = {
        name: value for name, value in os.environ.items()
        if name not in ("LD_LIBRARY_PATH", "LD_PRELOAD", "PYTHONHOME", "PYTHONPATH")
    }
    return subprocess.run(
        [interpreter(), str(RUNNER), *arguments],
        capture_output=True, text=True, timeout=600, check=False, env=environment,
    )


def interpreter():
    """A `python3` the harness can spawn: PATH first, the current one last."""
    for candidate in (shutil.which("python3"), shutil.which("python"), sys.executable):
        if candidate:
            return candidate
    return sys.executable


def copy_members(target, source, prefixes, mutate=None):
    """Copy every `.json` under `prefixes`, applying `mutate(name, payload)`."""
    with zipfile.ZipFile(source) as archive:
        for name in archive.namelist():
            if not name.endswith(".json"):
                continue
            if not any(name.startswith(prefix) for prefix in prefixes):
                continue
            payload = archive.read(name)
            if mutate is not None:
                payload = mutate(name, payload)
            target.writestr(name, payload)


def biome_jar(path, sky_color=None):
    """A JAR with the biome/dimension/tag members, optionally recolouring plains."""
    def mutate(name, payload):
        if sky_color is None or not name.endswith("worldgen/biome/plains.json"):
            return payload
        document = json.loads(payload)
        document["effects"]["sky_color"] = sky_color
        return json.dumps(document).encode()

    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as target:
        copy_members(target, JAR, (BIOMES, DIMENSION_TYPES, BIOME_TAGS), mutate)
    return path


def read_source(relative):
    path = ROOT / relative
    if path.suffix == ".rs":
        from rust_module_files import read_rust_module_text

        return read_rust_module_text(path)
    return path.read_text(encoding="utf-8")


def plant_root(test, files):
    """A temp Megu tree holding only the source files a corpus reads."""
    base = Path(tempfile.mkdtemp(prefix="megu-parity-root-"))
    test.addCleanup(shutil.rmtree, base, ignore_errors=True)
    for relative, text in files.items():
        target = base / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text, encoding="utf-8")
    return base


def planted(relative, original, replacement):
    """`relative`'s text with one anchor replaced, proving the anchor exists."""
    text = read_source(relative)
    changed = text.replace(original, replacement, 1)
    if changed == text:
        raise AssertionError(f"{relative}: anchor {original!r} moved; update this test")
    return changed


def check_named(result, name):
    for check in result.checks:
        if check.name == name:
            return check
    raise AssertionError(
        f"{result.name}: no check named {name!r}; "
        f"present: {', '.join(check.name for check in result.checks)}"
    )


#: Every Megu source file `runtime_diff` reads; a planted root needs all of
#: them because each contract reader fails closed on a missing anchor.
RUNTIME_DIFF_SOURCES = (
    "src/teams_and_commands.rs",
    "src/datapack.rs",
    "server-files/src/datapack_parsers.rs",
    "src/world_mechanisms.rs",
    "src/landing.rs",
    "client-app/src/sound_assets.rs",
    "client-gpu/src/menu_blur.rs",
    "client-gpu/src/post_chain.rs",
    "client-gpu/src/window.rs",
    "client-gpu/src/vanilla_jar.rs",
    "client-port/src/entity_rig.rs",
    "assets/vanilla_world_facts_1211.json",
    "client-port/src/ber_instancing.rs",
    "worldgen/src/feature.rs",
    "src/play_protocol.rs",
    "src/workstations_and_mounts.rs",
    "src/chest_loot.rs",
)


def runtime_diff_root(test, mutations):
    """A temp Megu tree for `runtime_diff` with `mutations` planted.

    `mutations` maps a source path to `(anchor, replacement)` pairs applied
    through [`planted`], so a moved anchor fails the test setup itself.
    """
    files = {relative: read_source(relative) for relative in RUNTIME_DIFF_SOURCES}
    for relative, (anchor, replacement) in mutations.items():
        files[relative] = planted(relative, anchor, replacement)
    return plant_root(test, files)


class FrameworkVerdictTests(unittest.TestCase):
    """The verdict ladder, without any oracle input."""

    def test_zero_checks_without_a_skip_is_a_false_green(self):
        result = Result("synthetic", checks=[])
        self.assertTrue(result.zero_check)
        self.assertFalse(result.skipped)
        self.assertIs(result.verdict(), Verdict.FALSE_GREEN)
        self.assertIs(evaluate([result]), Verdict.FALSE_GREEN)

    def test_a_skip_is_not_a_false_green(self):
        result = Result("synthetic", skip_reason="SKIP (jar absent)")
        self.assertFalse(result.zero_check)
        self.assertTrue(result.skipped)
        self.assertIs(result.verdict(), Verdict.PASS)

    def test_a_failure_is_a_divergence(self):
        result = Result("synthetic", checks=[ok("fine"), bad("broken", "1 != 2")])
        self.assertEqual(len(result.failures), 1)
        self.assertIs(result.verdict(), Verdict.DIVERGENCE)

    def test_divergence_outranks_a_false_green(self):
        failed = Result("a", checks=[bad("broken", "x")])
        empty = Result("b", checks=[])
        self.assertIs(evaluate([empty, failed]), Verdict.DIVERGENCE)
        self.assertIs(evaluate([empty]), Verdict.FALSE_GREEN)
        self.assertIs(evaluate([Result("c", checks=[ok("fine")])]), Verdict.PASS)

    def test_expect_names_both_sides_on_a_failure(self):
        self.assertIs(expect("count", 64, 64).outcome, Outcome.PASS)
        failed = expect("count", 63, 64)
        self.assertIs(failed.outcome, Outcome.FAIL)
        self.assertIn("63", failed.detail)
        self.assertIn("64", failed.detail)

    def test_contains_all_lists_every_missing_member(self):
        failed = contains_all("slots", ["a"], ["a", "b", "c"])
        self.assertIs(failed.outcome, Outcome.FAIL)
        self.assertIn("b", failed.detail)
        self.assertIn("c", failed.detail)
        self.assertIs(contains_all("slots", ["a", "b"], ["a"]).outcome, Outcome.PASS)

    def test_registry_holds_the_six_corpora(self):
        registered = corpora()
        self.assertEqual(
            sorted(registered),
            ["chunk_light", "entity_save", "loot_recipe", "runtime_diff",
             "scoreboard_cmd", "texture_atlas"],
        )
        for name, cls in registered.items():
            self.assertEqual(cls.name, name)
            self.assertTrue(cls.needs, f"{name} declares no oracle needs")
            self.assertTrue(set(cls.needs) <= {"jar", "mappings"}, name)

    def test_an_unknown_corpus_is_a_framework_error(self):
        with self.assertRaises(CorpusError):
            run_corpus("no_such_corpus", CorpusContext())

    def test_a_waived_absence_becomes_a_reported_skip(self):
        with CorpusContext(jar_path=Path("/nonexistent.jar"), allow_no_jar=True) as context:
            result = run_corpus("chunk_light", context)
        self.assertTrue(result.skipped)
        self.assertIn("jar absent", result.skip_reason)

    def test_an_unwaived_absence_raises(self):
        with CorpusContext(jar_path=Path("/nonexistent.jar")) as context, \
                self.assertRaises(MissingInput) as raised:
            run_corpus("chunk_light", context)
        self.assertEqual(raised.exception.kind, "jar")

    def test_json_report_carries_the_verdict_and_the_counts(self):
        results = [Result("chunk_light", checks=[ok("a"), ok("b")])]
        with CorpusContext(allow_no_jar=True) as context:
            document = report_json(results, context, evaluate(results))
        self.assertEqual(document["verdict"], "pass")
        self.assertEqual(document["checks"], 2)
        self.assertEqual(document["failed"], 0)
        self.assertEqual(document["corpora"][0]["name"], "chunk_light")
        self.assertEqual(document["exit"], EXIT_PASS)


class RunnerCliTests(unittest.TestCase):
    """The runner's exit codes, exercised as a subprocess."""

    def test_list_prints_every_corpus(self):
        finished = run_runner("--list")
        self.assertEqual(finished.returncode, EXIT_PASS, finished.stderr)
        for name in ("chunk_light", "loot_recipe", "entity_save",
                     "scoreboard_cmd", "texture_atlas", "runtime_diff"):
            self.assertIn(name, finished.stdout)

    def test_no_selection_is_a_usage_error(self):
        finished = run_runner()
        self.assertEqual(finished.returncode, EXIT_USAGE)
        self.assertIn("--corpus", finished.stderr)

    def test_unknown_corpus_is_a_usage_error(self):
        finished = run_runner("--corpus", "no_such_corpus")
        self.assertEqual(finished.returncode, EXIT_USAGE)
        self.assertIn("no_such_corpus", finished.stderr)

    def test_a_missing_jar_fails_closed_by_default(self):
        finished = run_runner("--corpus", "chunk_light", "--jar", "/nonexistent.jar")
        self.assertEqual(finished.returncode, EXIT_MISSING_INPUT, finished.stdout)
        self.assertIn("MISSING INPUT (jar)", finished.stderr)
        self.assertIn("--allow-no-jar", finished.stderr)

    def test_a_waived_jar_is_a_reported_skip(self):
        finished = run_runner("--corpus", "chunk_light", "--jar", "/nonexistent.jar",
                              "--allow-no-jar")
        self.assertEqual(finished.returncode, EXIT_PASS, finished.stderr)
        self.assertIn("SKIP (jar absent)", finished.stdout)

    def test_a_waived_missing_jar_still_reports_zero_measured_checks(self):
        finished = run_runner("--corpus", "chunk_light", "--jar", "/nonexistent.jar",
                              "--allow-no-jar", "--json")
        self.assertEqual(finished.returncode, EXIT_PASS, finished.stderr)
        document = json.loads(finished.stdout)
        self.assertEqual(document["corpora"][0]["checks"], 0)
        self.assertEqual(document["corpora"][0]["skip_reason"], "SKIP (jar absent)")
        self.assertEqual(document["verdict"], "pass")

    def test_the_exit_codes_are_the_documented_ladder(self):
        self.assertEqual(
            [EXIT_PASS, EXIT_DIVERGENCE, EXIT_USAGE, EXIT_FALSE_GREEN,
             EXIT_MISSING_INPUT],
            [0, 1, 2, 3, 4],
        )


class PrimitiveTests(unittest.TestCase):
    """Readers that must reject drift rather than absorb it."""

    def test_png_header_is_read_from_ihdr(self):
        payload = (b"\x89PNG\r\n\x1a\n" + b"\x00\x00\x00\x0d" + b"IHDR"
                   + (64).to_bytes(4, "big") + (32).to_bytes(4, "big")
                   + b"\x08\x06\x00\x00\x00")
        self.assertEqual(png_size_of(payload), (64, 32))

    def test_a_non_png_is_rejected(self):
        self.assertIsNone(png_size_of(b"not a png at all, definitely not"))
        self.assertIsNone(png_size_of(b"\x89PNG\r\n\x1a\n" + b"\x00\x00\x00\x0d" + b"IDAT"))

    def test_instruction_constants_cover_every_push_shape(self):
        cases = {
            Instruction(0, "ldc", "#1", "String allay"): ("string", "allay"),
            Instruction(1, "ldc2_w", "#2", "float 0.35f"): ("float", 0.35),
            Instruction(2, "fconst_2", "", ""): ("float", 2.0),
            Instruction(3, "iconst_m1", "", ""): ("int", -1),
            Instruction(4, "bipush", "8", ""): ("int", 8),
            Instruction(5, "ldc", "#3", "int 2147483647"): ("int", 2147483647),
        }
        for instruction, wanted in cases.items():
            self.assertEqual(instruction.constant(), wanted)

    def test_member_refs_survive_the_javap_spellings(self):
        constructor = Instruction(0, "invokespecial", "#1",
                                  'Method "<init>":(ILjava/lang/String;)V')
        self.assertEqual(constructor.method_ref(), ("", "<init>", "(ILjava/lang/String;)V"))
        sized = Instruction(1, "invokevirtual", "#2", "Method bsx$a.a:(FF)Lbsx$a;")
        self.assertEqual(sized.method_ref(), ("bsx$a", "a", "(FF)Lbsx$a;"))
        field = Instruction(2, "putstatic", "#3", "Field a:Lbsx;")
        self.assertEqual(field.field_ref(), ("a", "Lbsx;"))

    def test_light_window_matches_the_pinned_anchors(self):
        for top, wanted in pins.LIGHT_WINDOW_ANCHORS.items():
            self.assertEqual(light_window(top), wanted, f"top {top}")
        self.assertEqual(light_window(319), 25)
        self.assertEqual(light_window(255, min_y=0), 17)

    def test_every_atlas_source_kind_resolves(self):
        stems = {"block/stone", "item/apple", "gui/sprites/icon", "entity/bell/bell_body"}
        cases = [
            ({"type": "single", "resource": "entity/bell/bell_body"}, 1, 0),
            ({"type": "single", "resource": "entity/bell/missing"}, 1, 1),
            ({"type": "directory", "source": "block", "prefix": "block/"}, 1, 0),
            ({"type": "directory", "source": "block"}, 1, 0),
            ({"type": "directory", "source": "nowhere"}, 0, 0),
            ({"type": "filter", "pattern": "item/.*"}, 1, 0),
            ({"type": "filter", "pattern": "gui/.*", "directory": "gui"}, 1, 0),
            ({"type": "unstitch", "resource": "block/stone",
              "regions": [{"sprite": "block/stone_0", "x": 0, "y": 0,
                           "width": 8, "height": 8}]}, 1, 0),
            ({"type": "paletted_permutations", "textures": ["block/stone"],
              "palette_key": "item/apple", "permutations": {"red": "item/apple"}}, 1, 0),
            ({"type": "paletted_permutations", "textures": ["block/stone"],
              "palette_key": "item/gone", "permutations": {}}, 1, 1),
        ]
        for source, sprites, missing in cases:
            names, absent = resolve_source(stems, source)
            self.assertEqual(len(names), sprites, source)
            self.assertEqual(len(absent), missing, source)

    def test_an_unknown_source_kind_is_reported(self):
        names, absent = resolve_source(set(), {"type": "teleport"})
        self.assertEqual(names, [])
        self.assertEqual(len(absent), 1)
        self.assertIn("unknown-source", absent[0])

    def test_unstitch_regions_may_not_escape_the_sheet(self):
        sizes = {"block/stone": (16, 16)}
        inside = {"type": "unstitch", "resource": "block/stone",
                  "regions": [{"sprite": "block/a", "x": 8, "y": 8,
                               "width": 8, "height": 8}]}
        outside = {"type": "unstitch", "resource": "block/stone",
                   "regions": [{"sprite": "block/b", "x": 12, "y": 12,
                                "width": 8, "height": 8}]}
        self.assertEqual(TextureAtlasCorpus._geometry(sizes, inside), [])
        problems = TextureAtlasCorpus._geometry(sizes, outside)
        self.assertEqual(len(problems), 1)
        self.assertIn("escapes", problems[0])

    def test_a_palette_must_match_its_key_grid(self):
        sizes = {"trims/color_palettes/trim_palette": (8, 1), "palettes/iron": (8, 1),
                 "palettes/broken": (4, 1)}
        source = {"type": "paletted_permutations",
                  "textures": [],
                  "palette_key": "trims/color_palettes/trim_palette",
                  "permutations": {"iron": "palettes/iron", "broken": "palettes/broken"}}
        problems = TextureAtlasCorpus._palette(sizes, source)
        self.assertEqual(len(problems), 1)
        self.assertIn("broken", problems[0])

    def test_a_custom_prefix_splits_sprite_names_from_texture_paths(self):
        """`gui.json` uses `prefix: ""`, so its sprites lose the folder."""
        stems = {"gui/sprites/icon", "gui/sprites/other", "gui/title"}
        names, textures = directory_entries(
            stems, {"type": "directory", "source": "gui/sprites", "prefix": ""})
        self.assertEqual(names, ["icon", "other"])
        self.assertEqual(textures, ["gui/sprites/icon", "gui/sprites/other"])
        names, textures = directory_entries(
            stems, {"type": "directory", "source": "gui/sprites"})
        self.assertEqual(names, ["gui/sprites/icon", "gui/sprites/other"])
        self.assertEqual(names, textures)

    def test_resolve_atlas_folds_every_source(self):
        stems = {"block/stone", "item/apple"}
        names, missing = resolve_atlas(stems, [
            {"type": "directory", "source": "block", "prefix": "block/"},
            {"type": "single", "resource": "item/apple"},
            {"type": "single", "resource": "item/absent"},
        ])
        self.assertEqual(sorted(names), ["block/stone", "item/absent", "item/apple"])
        self.assertEqual(missing, ["item/absent"])

    def test_a_missing_anchor_raises_instead_of_passing(self):
        base = Path(tempfile.mkdtemp(prefix="megu-parity-contract-"))
        self.addCleanup(shutil.rmtree, base, ignore_errors=True)
        target = base / "src/anvil_io.rs"
        target.parent.mkdir(parents=True)
        target.write_text('const ANVIL_SCOREBOARD_SLOTS: [&str; 1] = [\n    "list",\n];\n',
                          encoding="utf-8")
        self.assertEqual(
            megusrc.const_string_array("src/anvil_io.rs", "ANVIL_SCOREBOARD_SLOTS", base),
            ["list"],
        )
        with self.assertRaises(megusrc.ContractError):
            megusrc.const_string_array("src/anvil_io.rs", "RENAMED_SLOTS", base)
        with self.assertRaises(megusrc.ContractError):
            megusrc.const_int("src/anvil_io.rs", "ANVIL_SCOREBOARD_SLOT_COUNT", base)

    def test_block_body_survives_braces_in_strings(self):
        base = Path(tempfile.mkdtemp(prefix="megu-parity-block-"))
        self.addCleanup(shutil.rmtree, base, ignore_errors=True)
        target = base / "src/example.rs"
        target.parent.mkdir(parents=True)
        target.write_text(
            'fn example() {\n'
            '    let message = "a brace { inside a string";\n'
            '    match kind {\n'
            '        "first" => 1,\n'
            '        "second" | "third" => 2,\n'
            '    }\n'
            '}\n',
            encoding="utf-8",
        )
        body = megusrc.block_body("src/example.rs", "fn example(", base)
        self.assertIn("match kind", body)
        self.assertEqual(megusrc.match_arms(body), ["first", "second", "third"])

    def test_mappings_refuse_an_absent_file(self):
        with self.assertRaises(BytecodeError):
            Mappings(Path("/nonexistent/mappings.txt"))

    @requires_jar
    def test_the_jar_reader_refuses_a_missing_member(self):
        with Jar(JAR) as jar:
            self.assertTrue(jar.has("version.json"))
            with self.assertRaises(JarError):
                jar.read("data/minecraft/does/not/exist.json")

    @requires_jar
    def test_the_jar_is_the_pinned_1211_build(self):
        with Jar(JAR) as jar:
            version = jar.version()
        self.assertEqual(version["id"], pins.MC_VERSION)
        self.assertEqual(version["world_version"], pins.DATA_VERSION)
        self.assertEqual(version["protocol_version"], pins.PROTOCOL_VERSION)


class PlantedDivergenceTests(unittest.TestCase):
    """A corpus pointed at a broken oracle must fail and name the break."""

    @classmethod
    def setUpClass(cls):
        cls.work = Path(tempfile.mkdtemp(prefix="megu-parity-plant-"))

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.work, ignore_errors=True)

    @requires_jar
    def test_a_tampered_biome_colour_is_detected(self):
        path = biome_jar(self.work / "tampered-biome.jar", sky_color=1234567)
        with CorpusContext(jar_path=path) as context:
            result = run_corpus("chunk_light", context)
        self.assertIs(result.verdict(), Verdict.DIVERGENCE)
        plains = check_named(result, "biome-plains-colors")
        self.assertIs(plains.outcome, Outcome.FAIL)
        self.assertIn("1234567", plains.detail)
        # The rest of the seam still holds: only the planted fact moved.
        self.assertIs(check_named(result, "biome-count").outcome, Outcome.PASS)

    @requires_jar
    def test_an_untampered_synthetic_biome_jar_passes(self):
        path = biome_jar(self.work / "clean-biome.jar")
        with CorpusContext(jar_path=path) as context:
            result = run_corpus("chunk_light", context)
        self.assertEqual([check.name for check in result.failures], [])
        self.assertIs(result.verdict(), Verdict.PASS)

    @requires_jar
    def test_a_deleted_sprite_is_detected(self):
        path = self.work / "missing-sprite.jar"
        with zipfile.ZipFile(JAR) as source, \
                zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as target:
            for name in source.namelist():
                if name.startswith(ATLASES) and name.endswith(".json"):
                    target.writestr(name, source.read(name))
                elif name.startswith(TEXTURES) and name.endswith(".png"):
                    if name == TEXTURES + SINGLE_SPRITE + ".png":
                        continue
                    target.writestr(name, source.read(name))
        with CorpusContext(jar_path=path) as context:
            result = run_corpus("texture_atlas", context)
        self.assertIs(result.verdict(), Verdict.DIVERGENCE)
        sprites = check_named(result, "atlas-sprites")
        self.assertIs(sprites.outcome, Outcome.FAIL)
        self.assertIn(SINGLE_SPRITE, sprites.detail)
        self.assertIs(check_named(result, "atlas-count").outcome, Outcome.PASS)

    @requires_jar
    @requires_mappings
    def test_a_renamed_display_slot_is_detected(self):
        root = plant_root(self, {
            "state-store/src/anvil_codecs/nbt.rs": planted(
                "state-store/src/anvil_codecs/nbt.rs",
                '"sidebar.team.dark_aqua"', '"sidebar.team.orange"'),
            "state-store/src/anvil_codecs/scoreboard.rs": read_source(
                "state-store/src/anvil_codecs/scoreboard.rs"),
            "src/anvil_io.rs": read_source("src/anvil_io.rs"),
            "src/world_mechanisms.rs": read_source("src/world_mechanisms.rs"),
        })
        with CorpusContext(root=root) as context:
            result = run_corpus("scoreboard_cmd", context)
        self.assertIs(result.verdict(), Verdict.DIVERGENCE)
        slots = check_named(result, "display-slots")
        self.assertIs(slots.outcome, Outcome.FAIL)
        self.assertIn("orange", slots.detail)
        self.assertIn("dark_aqua", slots.detail)
        # The criteria half of the seam reads a different file and still agrees.
        self.assertIs(check_named(result, "criteria-core").outcome, Outcome.PASS)

    @requires_jar
    def test_a_recorded_loot_gap_that_starts_resolving_is_detected(self):
        from unittest import mock
        from parity_corpus import pins
        root = plant_root(self, {
            "src/chest_loot.rs": read_source("src/chest_loot.rs"),
            "src/datapack.rs": read_source("src/datapack.rs"),
            "src/play_protocol.rs": read_source("src/play_protocol.rs"),
            "src/commands_core.rs": read_source("src/commands_core.rs"),
        })
        with mock.patch.object(
            pins, "UNSUPPORTED_LOOT_ENTRY_TYPES", frozenset({"minecraft:dynamic"})
        ), CorpusContext(root=root) as context:
            result = run_corpus("loot_recipe", context)
        self.assertIs(result.verdict(), Verdict.DIVERGENCE)
        entries = check_named(result, "loot-entry-types")
        self.assertIs(entries.outcome, Outcome.FAIL)
        self.assertIn("dynamic", entries.detail)
        self.assertIn("pins.py", entries.detail)
        self.assertIs(
            check_named(result, "recipe-serializers-supported").outcome, Outcome.PASS)

    @requires_jar
    def test_an_unresolvable_recipe_serializer_is_detected(self):
        """`stonecutting` has no prefix rule, so renaming its arm must fail."""
        root = plant_root(self, {
            "src/datapack.rs": planted("src/datapack.rs",
                                       '"stonecutting" => self.registry.stonecutting',
                                       '"stonecuttingx" => self.registry.stonecutting'),
            "src/play_protocol.rs": read_source("src/play_protocol.rs"),
            "src/commands_core.rs": read_source("src/commands_core.rs"),
            "src/chest_loot.rs": read_source("src/chest_loot.rs"),
        })
        with CorpusContext(root=root) as context:
            result = run_corpus("loot_recipe", context)
        self.assertIs(result.verdict(), Verdict.DIVERGENCE)
        serializers = check_named(result, "recipe-serializers-supported")
        self.assertIs(serializers.outcome, Outcome.FAIL)
        self.assertIn("stonecutting", serializers.detail)

    @requires_jar
    def test_a_dropped_special_serializer_is_detected(self):
        """The prefix rule still resolves a special id, so the declared list is the check."""
        root = plant_root(self, {
            "src/play_protocol.rs": planted("src/play_protocol.rs",
                                            '"crafting_special_armordye",', ""),
            "src/datapack.rs": read_source("src/datapack.rs"),
            "src/commands_core.rs": read_source("src/commands_core.rs"),
            "src/chest_loot.rs": read_source("src/chest_loot.rs"),
        })
        with CorpusContext(root=root) as context:
            result = run_corpus("loot_recipe", context)
        self.assertIs(result.verdict(), Verdict.DIVERGENCE)
        declared = check_named(result, "special-serializers-declared")
        self.assertIs(declared.outcome, Outcome.FAIL)
        self.assertIn("crafting_special_armordye", declared.detail)
        # `crafting_special_*` is prefix-resolved, so the id still dispatches.
        self.assertIs(
            check_named(result, "recipe-serializers-supported").outcome, Outcome.PASS)

    @requires_jar
    def test_a_short_biome_artifact_is_detected(self):
        root = plant_root(self, {
            "worldgen/src/worldgen.rs": read_source("worldgen/src/worldgen.rs"),
            "client-app/src/visual_facts.rs": read_source("client-app/src/visual_facts.rs"),
            "assets/vanilla_world_facts_1211.json": json.dumps({
                "biome_visuals": {
                    "count": 1,
                    "entries": {"minecraft:plains": dict(pins.PLAINS_COLORS)},
                },
            }),
        })
        with CorpusContext(root=root) as context:
            result = run_corpus("chunk_light", context)
        self.assertIs(result.verdict(), Verdict.DIVERGENCE)
        artifact = check_named(result, "biome-artifact")
        self.assertIs(artifact.outcome, Outcome.FAIL)
        self.assertIn("63", artifact.detail)
        # The JAR half of the corpus is unaffected: only the artifact moved.
        self.assertIs(check_named(result, "biome-count").outcome, Outcome.PASS)

    @requires_jar
    @requires_mappings
    def test_a_short_entity_artifact_is_detected(self):
        root = plant_root(self, {
            "core/src/version.rs": read_source("core/src/version.rs"),
            "assets/vanilla_world_facts_1211.json": json.dumps({
                "entity_types": {
                    "count": 1,
                    "entries": {"minecraft:allay": {"width": 0.35, "height": 0.6}},
                },
                "map_decorations": [],
            }),
        })
        with CorpusContext(root=root) as context:
            result = run_corpus("entity_save", context)
        self.assertIs(result.verdict(), Verdict.DIVERGENCE)
        artifact = check_named(result, "entity-save-artifact")
        self.assertIs(artifact.outcome, Outcome.FAIL)
        self.assertIn(str(pins.ENTITY_TYPE_COUNT), artifact.detail)
        self.assertIs(check_named(result, "entity-type-count").outcome, Outcome.PASS)

    @requires_jar
    @requires_mappings
    def test_a_dropped_damage_type_id_is_detected(self):
        """`runtime_diff` must notice `VANILLA_DAMAGE_TYPES` losing a member."""
        root = runtime_diff_root(self, {
            "src/teams_and_commands.rs": (
                'const VANILLA_DAMAGE_TYPES: &[&str] = &[\n    "arrow",\n',
                'const VANILLA_DAMAGE_TYPES: &[&str] = &[\n'),
        })
        with CorpusContext(root=root) as context:
            result = run_corpus("runtime_diff", context)
        self.assertIs(result.verdict(), Verdict.DIVERGENCE)
        ids = check_named(result, "damage-type-ids-megu")
        self.assertIs(ids.outcome, Outcome.FAIL)
        self.assertIn("arrow", ids.detail)
        # The datapack half of the seam is untouched.
        self.assertIs(check_named(result, "damage-type-ids-data").outcome,
                      Outcome.PASS)

    @requires_jar
    @requires_mappings
    def test_a_shrunk_farm_hydration_box_is_detected(self):
        root = runtime_diff_root(self, {
            "src/world_mechanisms.rs": (
                '(0..=1).any(|dy| {', '(0..=2).any(|dy| {'),
        })
        with CorpusContext(root=root) as context:
            result = run_corpus("runtime_diff", context)
        self.assertIs(result.verdict(), Verdict.DIVERGENCE)
        box = check_named(result, "farmblock-hydration-box")
        self.assertIs(box.outcome, Outcome.FAIL)
        self.assertIs(check_named(result, "farmblock-trample").outcome,
                      Outcome.PASS)

    @requires_jar
    @requires_mappings
    def test_a_changed_random_tick_bound_is_detected(self):
        root = runtime_diff_root(self, {
            "src/world_mechanisms.rs": (
                'dx * dx + dz * dz < 16384.0', 'dx * dx + dz * dz < 16385.0'),
        })
        with CorpusContext(root=root) as context:
            result = run_corpus("runtime_diff", context)
        self.assertIs(result.verdict(), Verdict.DIVERGENCE)
        tick = check_named(result, "random-tick-range")
        self.assertIs(tick.outcome, Outcome.FAIL)

    @requires_jar
    @requires_mappings
    def test_a_changed_cauldron_chance_is_detected(self):
        root = runtime_diff_root(self, {
            "src/world_mechanisms.rs": (
                'CauldronPrecip::Rain => 0.05,', 'CauldronPrecip::Rain => 0.15,'),
        })
        with CorpusContext(root=root) as context:
            result = run_corpus("runtime_diff", context)
        self.assertIs(result.verdict(), Verdict.DIVERGENCE)
        cauldron = check_named(result, "cauldron-precipitation")
        self.assertIs(cauldron.outcome, Outcome.FAIL)

    @requires_jar
    @requires_mappings
    def test_a_changed_music_track_window_is_detected(self):
        root = runtime_diff_root(self, {
            "client-app/src/sound_assets.rs": (
                'MusicTrack::new("music.menu", 20, 600, true)',
                'MusicTrack::new("music.menu", 20, 601, true)'),
        })
        with CorpusContext(root=root) as context:
            result = run_corpus("runtime_diff", context)
        self.assertIs(result.verdict(), Verdict.DIVERGENCE)
        track = check_named(result, "music-track-music_menu")
        self.assertIs(track.outcome, Outcome.FAIL)
        # The manager timing contract reads a different anchor and still holds.
        self.assertIs(check_named(result, "music-manager-timing").outcome,
                      Outcome.PASS)

    @requires_jar
    @requires_mappings
    def test_a_removed_piston_clamp_is_detected(self):
        root = runtime_diff_root(self, {
            "client-port/src/ber_instancing.rs": (
                'progress.min(1.0)', 'progress.min(0.9)'),
        })
        with CorpusContext(root=root) as context:
            result = run_corpus("runtime_diff", context)
        self.assertIs(result.verdict(), Verdict.DIVERGENCE)
        piston = check_named(result, "piston-moving-progress")
        self.assertIs(piston.outcome, Outcome.FAIL)

    @requires_jar
    @requires_mappings
    def test_a_changed_explosion_survival_threshold_is_detected(self):
        root = runtime_diff_root(self, {
            "src/chest_loot.rs": (
                'rng.next_f32() <= 1.0 / radius',
                'rng.next_f32() <= 0.5 / radius'),
        })
        with CorpusContext(root=root) as context:
            result = run_corpus("runtime_diff", context)
        self.assertIs(result.verdict(), Verdict.DIVERGENCE)
        loot = check_named(result, "explosion-loot")
        self.assertIs(loot.outcome, Outcome.FAIL)

    @requires_jar
    @requires_mappings
    def test_a_moved_end_platform_landing_is_detected(self):
        root = runtime_diff_root(self, {
            "client-gpu/src/window.rs": (
                'END_PORTAL_PLATFORM_LANDING: [f64; 3] = [100.5, 49.0, 0.5]',
                'END_PORTAL_PLATFORM_LANDING: [f64; 3] = [100.5, 50.0, 0.5]'),
        })
        with CorpusContext(root=root) as context:
            result = run_corpus("runtime_diff", context)
        self.assertIs(result.verdict(), Verdict.DIVERGENCE)
        platform = check_named(result, "end-platform")
        self.assertIs(platform.outcome, Outcome.FAIL)

    @requires_jar
    @requires_mappings
    def test_a_drifted_menu_blur_multiplier_is_detected(self):
        root = runtime_diff_root(self, {
            "client-gpu/src/menu_blur.rs": (
                'MENU_BLUR_PASSES: [(f32, f32, f32); 6] = [\n    (1.0, 0.0, 1.0),',
                'MENU_BLUR_PASSES: [(f32, f32, f32); 6] = [\n    (2.0, 0.0, 1.0),'),
        })
        with CorpusContext(root=root) as context:
            result = run_corpus("runtime_diff", context)
        self.assertIs(result.verdict(), Verdict.DIVERGENCE)
        blur = check_named(result, "menu-blur-passes")
        self.assertIs(blur.outcome, Outcome.FAIL)

    @requires_jar
    def test_the_runner_exits_non_zero_on_a_planted_divergence(self):
        path = biome_jar(self.work / "runner-tamper.jar", sky_color=1)
        finished = run_runner("--corpus", "chunk_light", "--jar", str(path))
        self.assertEqual(finished.returncode, EXIT_DIVERGENCE, finished.stdout)
        self.assertIn("FAIL", finished.stdout)


class LiveCorporaTests(unittest.TestCase):
    """Every corpus against this machine's pinned JAR."""

    @requires_jar
    @requires_mappings
    def test_every_corpus_runs_clean(self):
        failures = []
        with CorpusContext() as context:
            for name in corpora():
                result = run_corpus(name, context)
                if result.verdict() is not Verdict.PASS:
                    failures.append(
                        f"{name}: " + "; ".join(f"{check.name}: {check.detail}"
                                                for check in result.failures)
                    )
                self.assertGreaterEqual(
                    len(result.checks), 5,
                    f"{name} measured only {len(result.checks)} checks",
                )
        self.assertEqual(failures, [], "\n".join(failures))

    @requires_jar
    @requires_mappings
    def test_the_runner_passes_everything_in_one_process(self):
        stream = io.StringIO()
        with contextlib.redirect_stdout(stream):
            code = main(["--all"])
        self.assertEqual(code, EXIT_PASS, stream.getvalue())
        self.assertIn("6 corpora", stream.getvalue())
        self.assertNotIn("FAIL", stream.getvalue())

    @requires_jar
    @requires_mappings
    def test_the_report_counts_every_selected_corpus(self):
        with CorpusContext() as context:
            results = [run_corpus(name, context) for name in corpora()]
        document = report_json(results, context, evaluate(results))
        self.assertEqual(document["verdict"], "pass")
        self.assertGreaterEqual(document["checks"], 60)
        self.assertEqual(document["failed"], 0)
        self.assertEqual(len(document["corpora"]), len(corpora()))

    @requires_jar
    @requires_mappings
    def test_the_bytecode_tier_agrees_with_the_jars_own_tags(self):
        with CorpusContext() as context:
            rows, problems = entity_registrations(context.bytecode(), context.mappings())
        self.assertEqual(problems, [])
        self.assertEqual(len(rows), pins.ENTITY_TYPE_COUNT)
        self.assertEqual(rows["minecraft:player"], (0.6, 1.8))
        self.assertEqual(rows["minecraft:ender_dragon"], (16.0, 8.0))


if __name__ == "__main__":
    unittest.main(verbosity=2)
