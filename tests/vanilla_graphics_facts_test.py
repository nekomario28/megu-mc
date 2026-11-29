#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Pinned client graphics facts: artifact invariants, generator parity, guard.

Three groups, deliberately separated by what they need:

  ArtifactFacts        the tracked artifact alone. Always runs.
  GeneratorParity      the pinned client jar (and, for the bytecode sections,
                       the pinned Mojang mappings). Skips with a printed reason
                       when an input is absent, because a silent pass there would
                       be the exact false green this lane exists to remove.
  BytecodeShapes       synthetic javap text, no jar. Proves that the parser
                       rejects a drifted formula instead of accepting it.
  VanillaTableGuard    the hardcode guard's `vanilla_identifier_table` rule,
                       including the injected bad fixture that must fail it.
"""

import contextlib
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import vanilla_graphics_facts as facts_module  # noqa: E402

ASSET = ROOT / "assets/vanilla_graphics_facts_1211.json"
PIN = ROOT / "tools/vanilla_graphics_facts.pin.json"
JAR = Path(os.environ.get(
    "MEGU_VANILLA_CLIENT_JAR",
    str(Path.home() / ".minecraft/versions/megu-1.21.1/megu-1.21.1.jar")))
MAPPINGS = Path(os.environ.get(
    "MEGU_VANILLA_MAPPINGS",
    str(Path.home() / ".cache/megu-audit/client-1.21.1.txt")))
GUARD_SCRIPT = ROOT / "tools/hardcode_guard_audit.py"

# Pinned vanilla evidence, quoted from the jar's own data in the docstrings of
# the facts they pin. Small on purpose: these are anchors, not the data path.
DYE_ORDER = ["white", "orange", "magenta", "light_blue", "yellow", "lime", "pink",
             "gray", "light_gray", "cyan", "purple", "blue", "brown", "green",
             "red", "black"]


def load_artifact():
    return json.loads(ASSET.read_text())


def mappings_available():
    return JAR.is_file() and MAPPINGS.is_file()


class ArtifactFacts(unittest.TestCase):
    """The tracked artifact must be self-consistent and carry the pinned facts."""

    @classmethod
    def setUpClass(cls):
        if not ASSET.is_file():
            # The artifact is a gitignored local output. Whether this tree may
            # lack it is tools/vanilla_graphics_facts_gate.py's contract: it
            # fails when the pinned client jar is present and the artifact is
            # not, and reports the public clean-room case instead of passing
            # silently. Nothing here can check facts that were never generated.
            raise unittest.SkipTest(f"artifact absent ({ASSET}); generate it with "
                                    "tools/vanilla_graphics_facts.py --write")
        cls.facts = load_artifact()

    def test_header_is_the_pinned_input(self):
        self.assertEqual(self.facts["format"], facts_module.SCHEMA_FORMAT)
        self.assertEqual(self.facts["minecraft"], "1.21.1")
        self.assertEqual(self.facts["jar_sha1"], facts_module.CLIENT_JAR_SHA1)
        self.assertEqual(self.facts["generated_by"], "tools/vanilla_graphics_facts.py")
        self.assertEqual(self.facts["extractor_version"],
                         facts_module.EXTRACTOR_VERSION)

    def test_validator_accepts_the_artifact(self):
        facts_module.validate(self.facts)

    def test_every_section_names_its_derivation(self):
        for section in self.facts["derivation"]:
            self.assertIn(section, self.facts, f"{section} has a derivation but no data")
        for section in self.facts:
            if section in ("format", "minecraft", "jar_sha1", "generated_by",
                           "extractor_version", "mappings_sha256", "about",
                           "derivation"):
                continue
            self.assertIn(section, self.facts["derivation"],
                          f"{section} carries data without a stated derivation")

    def test_dye_order_is_the_declaration_order(self):
        self.assertEqual(self.facts["dyes"]["order"], DYE_ORDER)
        for index, entry in enumerate(self.facts["dyes"]["entries"]):
            self.assertEqual(entry["id"], index)
            self.assertEqual(entry["name"], DYE_ORDER[index])

    def test_dyed_entity_textures_cover_every_dye(self):
        families = self.facts["dyed_entity_textures"]
        self.assertEqual(sorted(families), ["bed", "llama", "shulker"])
        for name, family in families.items():
            self.assertEqual(sorted(family["by_dye"]), sorted(DYE_ORDER), name)
            self.assertIn("{dye}", family["pattern"])
        self.assertEqual(families["bed"]["by_dye"]["light_blue"], "entity/bed/light_blue")
        self.assertEqual(families["shulker"]["by_dye"]["black"],
                         "entity/shulker/shulker_black")

    def test_mob_effect_icons_resolve_in_the_atlas(self):
        effects = self.facts["mob_effects"]
        self.assertEqual(len(effects["entries"]), 39)
        self.assertEqual(effects["category_order"], ["BENEFICIAL", "HARMFUL", "NEUTRAL"])
        atlas = self.facts["atlas_sources"]["mob_effects"]
        sprites = {sprite for source in atlas["sources"] for sprite in source["sprites"]}
        for entry in effects["entries"]:
            self.assertIn(entry["sprite"], sprites)
            self.assertIn(entry["category"], effects["category_order"])
            self.assertRegex(entry["rgb"], r"^#[0-9A-F]{6}$")
        self.assertEqual(effects["entries"][0]["id"], "speed")
        self.assertEqual(effects["unused_icons"], [])

    def test_ber_material_atlases_carry_their_sprites(self):
        expected = {"beds": 16, "shulker_boxes": 18, "chests": 10, "signs": 22,
                    "decorated_pot": 25, "banner_patterns": 44, "mob_effects": 39}
        for atlas, count in expected.items():
            self.assertEqual(self.facts["atlas_sources"][atlas]["sprite_count"], count,
                             atlas)
        chests = {sprite for source in self.facts["atlas_sources"]["chests"]["sources"]
                  for sprite in source["sprites"]}
        self.assertIn("entity/chest/ender", chests)
        self.assertIn("entity/chest/trapped", chests)

    def test_fluid_sprites_and_animations(self):
        fluids = self.facts["fluid_sprites"]
        self.assertEqual(sorted(fluids), ["lava", "water"])
        self.assertEqual(fluids["water"]["sprites"]["still"], "block/water_still")
        self.assertEqual(fluids["water"]["sprites"]["overlay"], "block/water_overlay")
        self.assertEqual(fluids["lava"]["sprites"]["flow"], "block/lava_flow")
        animations = self.facts["animated_sprites"]
        # 16x512 still water with frametime 2 is a 32-frame strip.
        self.assertEqual(animations["block/water_still"]["frame_count"], 32)
        self.assertEqual(animations["block/water_still"]["frametime"], 2)
        self.assertEqual(animations["block/water_flow"]["frame_count"], 32)
        self.assertEqual(animations["block/lava_flow"]["frametime"], 3)
        # Lava's still texture carries an explicit ping-pong frame list.
        self.assertEqual(animations["block/lava_still"]["frame_count"], 38)
        self.assertEqual(animations["block/lava_still"]["frames"][:2], [0, 1])

    def test_redstone_wire_power_tint(self):
        tint = self.facts["redstone_wire_tint"]
        self.assertEqual(len(tint["rgb"]), 16)
        # Power 0 is 0.3 red with no green or blue; power 15 saturates red and
        # floors green at 0.19999999 * 255 = 50 in single precision.
        self.assertEqual(tint["rgb"][0], "#4C0000")
        self.assertEqual(tint["rgb"][15], "#FF3200")
        self.assertEqual(tint["alpha"], 0)
        self.assertIn("0.7", tint["formula"]["green"])
        self.assertEqual(tint["formula"]["floats"],
                         [15.0, 0.6, 0.0, 0.4, 0.3, 0.7, 0.5, 0.0, 1.0, 0.6, 0.7,
                          0.0, 1.0])

    def test_block_tint_providers_cover_the_recent_lane_facts(self):
        providers = {tuple(row["blocks"]): row for row in self.facts["block_tint_providers"]}
        self.assertEqual(len(self.facts["block_tint_providers"]), 12)
        grass = providers[("fern", "grass_block", "potted_fern", "short_grass")]
        self.assertEqual(grass["kinds"], ["grass", "grass_constant"])
        petals = providers[("pink_petals",)]
        self.assertTrue(petals["tint_index_gate"])
        self.assertEqual(petals["kinds"],
                         ["grass", "grass_constant", "tint_index_negative"])
        self.assertEqual(providers[("redstone_wire",)]["kinds"], ["redstone_power"])
        self.assertEqual(providers[("melon_stem", "pumpkin_stem")]["kinds"], ["stem_age"])
        self.assertEqual(providers[("sugar_cane",)]["kinds"], ["grass"])
        self.assertEqual(providers[("bubble_column", "water", "water_cauldron")]["kinds"],
                         ["water"])
        self.assertEqual(providers[("lily_pad",)]["constants"],
                         ["#FF71C35C", "#FF208030"])

    def test_block_tint_models_pin_the_tintindexes(self):
        models = self.facts["block_tint_models"]
        # flowerbed_* puts tintindex 1 on the stem faces only.
        self.assertEqual(models["pink_petals"]["tintindexes"], [1])
        self.assertEqual(models["redstone_wire"]["tintindexes"], [0])
        self.assertIn("block/redstone_dust_dot", models["redstone_wire"]["models"])
        for block in ("grass_block", "fern", "vine", "potted_fern"):
            self.assertEqual(models[block]["tintindexes"], [0], block)


class GeneratorParity(unittest.TestCase):
    """The committed artifact must be exactly what the generator produces."""

    def test_tracked_pin_matches_the_generator(self):
        if not mappings_available():
            self.skipTest(f"pinned inputs absent (jar {JAR}, mappings {MAPPINGS})")
        facts = facts_module.build(JAR, MAPPINGS)
        facts_module.validate(facts)
        rendered = facts_module.render(facts)
        pin = json.loads(PIN.read_text())
        self.assertEqual(pin["artifact_sha256"],
                         hashlib.sha256(rendered.encode()).hexdigest(),
                         "tools/vanilla_graphics_facts.pin.json is stale: rerun "
                         "tools/vanilla_graphics_facts.py --write")
        self.assertEqual(pin["artifact_bytes"], len(rendered.encode()))
        self.assertEqual(pin["jar_sha1"], facts_module.CLIENT_JAR_SHA1)
        self.assertEqual(pin["mappings_sha256"], facts["mappings_sha256"])
        if ASSET.is_file():
            self.assertEqual(ASSET.read_text(), rendered,
                             "the local artifact was hand edited; rerun --write")

    def test_artifact_is_a_local_output_not_an_index_entry(self):
        """provenance_check --strict-public requires these to stay ignored."""
        relative = ASSET.relative_to(ROOT).as_posix()
        result = subprocess.run(["git", "check-ignore", "-q", "--no-index", relative],
                                cwd=ROOT)
        self.assertEqual(result.returncode, 0, f"{relative} must stay gitignored")

    def test_resource_sections_match_without_mappings(self):
        if not JAR.is_file():
            self.skipTest(f"pinned client jar absent ({JAR})")
        if not ASSET.is_file():
            self.skipTest(f"artifact absent ({ASSET})")
        generated = facts_module.build(JAR, None)
        tracked = load_artifact()
        for section in ("atlas_sources", "animated_sprites", "fluid_sprites",
                        "derivation"):
            self.assertEqual(generated[section], tracked[section], section)
    def test_verifier_reports_a_hand_edited_section(self):
        if not mappings_available():
            self.skipTest(f"pinned inputs absent (jar {JAR}, mappings {MAPPINGS})")
        facts = facts_module.build(JAR, MAPPINGS)
        tampered = dict(facts)
        tampered["redstone_wire_tint"] = dict(facts["redstone_wire_tint"])
        tampered["redstone_wire_tint"]["rgb"] = ["#000000"] * 16
        self.assertEqual(facts_module.verify(facts_module.render(facts), facts), 0)
        self.assertEqual(facts_module.verify(facts_module.render(facts), tampered), 1)

    def test_verifier_fails_closed_without_the_bytecode_input(self):
        if not JAR.is_file():
            self.skipTest(f"pinned client jar absent ({JAR})")
        result = subprocess.run(
            [sys.executable, str(ROOT / "tools/vanilla_graphics_facts.py"), "--verify",
             "--no-mappings"],
            capture_output=True, text=True, cwd=ROOT,
            env={**os.environ, "MEGU_VANILLA_CLIENT_JAR": str(JAR)})
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
        self.assertIn("bytecode tier unverified", result.stderr)


def javap(methods):
    """Assemble a javap-shaped class dump: {signature: [(opcode, operand)]}."""
    lines = ['Compiled from "SourceFile"', "public final class obf {"]
    for signature, body in methods.items():
        lines.append(f"  {signature};")
        lines.append("    Code:")
        for offset, (opcode, operand) in enumerate(body):
            lines.append(f"     {offset:4d}: {opcode} {operand}".rstrip())
    lines.append("}")
    return "\n".join(lines) + "\n"


class BytecodeShapes(unittest.TestCase):
    """Synthetic javap text: the parsers must reject drift, not absorb it."""

    def test_enum_constants_reads_constant_and_serialized_names(self):
        text = javap({"static {}": [
            ("new", "#2 // class obf"), ("dup", ""),
            ("ldc", "#10 // String WHITE"), ("iconst_0", ""),
            ("ldc", "#11 // String white"), ("ldc_w", "#12 // int 16383998"),
            ("invokespecial", "#13"), ("putstatic", "#14 // Field a:LObf;"),
            ("new", "#2 // class obf"), ("dup", ""),
            ("ldc", "#20 // String ORANGE"), ("iconst_1", ""),
            ("ldc", "#21 // String orange"), ("ldc_w", "#22 // int 16351261"),
            ("invokespecial", "#13"), ("putstatic", "#24 // Field b:LObf;"),
            ("return", ""),
        ]})
        self.assertEqual(facts_module.enum_constants(_Shim(text), "obf", "Obf"),
                         [{"constant": "WHITE", "name": "white", "ints": [16383998]},
                          {"constant": "ORANGE", "name": "orange", "ints": [16351261]}])

    def test_mob_effect_rows_need_a_category_before_the_colour(self):
        text = javap({"static {}": [
            ("ldc", "#10 // String speed"), ("new", "#11 // class eff"),
            ("dup", ""), ("getstatic", "#12 // Field bry.a:Lbry;"),
            ("ldc", "#13 // int 3402751"), ("invokespecial", "#14"),
            ("putstatic", "#15 // Field a:Lreg;"),
            ("ldc", "#20 // String slowness"), ("new", "#11 // class eff"),
            ("dup", ""), ("getstatic", "#21 // Field bry.b:Lbry;"),
            ("ldc", "#22 // int 9154528"), ("invokespecial", "#14"),
            ("putstatic", "#23 // Field b:Lreg;"),
        ]})
        shim = _Shim(text)
        mappings = _MappingsShim({"bry": {"a": "BENEFICIAL", "b": "HARMFUL"}})
        self.assertEqual(facts_module.mob_effect_entries(shim, mappings),
                         [("speed", "BENEFICIAL", 3402751),
                          ("slowness", "HARMFUL", 9154528)])

    def test_wire_formula_rejects_a_drifted_float(self):
        body = [("iconst_0", ""), ("istore_1", "")]
        for operand in ("// float 15.0f", "// float 0.6f", "// float 0.4f"):
            body.append(("ldc_w", "#1 " + operand))
        with self.assertRaisesRegex(facts_module.FactsError, "formula drifted"):
            facts_module.wire_tint(_Shim(javap({"private static void a(exc[])": body})),
                                   _MappingsShim({}))

    def test_channel_packer_rejects_a_drifted_scale(self):
        color = [("iconst_0", ""), ("fload_0", ""), ("ldc", "#1 // float 254.0f"),
                 ("fmul", ""), ("invokestatic", "floor"), ("fload_1", ""),
                 ("ldc", "#1 // float 254.0f"), ("fmul", ""),
                 ("invokestatic", "floor"), ("fload_2", ""),
                 ("ldc", "#1 // float 254.0f"), ("fmul", ""),
                 ("invokestatic", "floor"), ("invokestatic", "pack")]
        shim = _Shim(javap({"public static int a(float, float, float)": color}))
        with self.assertRaisesRegex(facts_module.FactsError, "channel scale drifted"):
            facts_module.channel_packer(shim, _MappingsShim({}))

    def test_png_strip_rule_reads_a_16x512_sprite_as_32_frames(self):
        payload = (b"\x89PNG\r\n\x1a\n" + b"\x00\x00\x00\rIHDR"
                   + (16).to_bytes(4, "big") + (512).to_bytes(4, "big"))
        self.assertEqual(facts_module.png_size(payload), (16, 512))


class _Shim:
    """Minimal stand-in for Bytecode: one class, and only its `-c` text."""

    def __init__(self, text):
        self._text = text

    def methods(self, obf):
        return facts_module.parse_methods(self._text)

    def text(self, obf):
        return self._text


class _MappingsShim:
    """Mapping lookups the synthetic shapes need, without a 9 MB input."""

    def __init__(self, categories):
        self._categories = categories
        self.named = {"bry": "net.minecraft.world.effect.MobEffectCategory"}
        self.fields = categories
        self.methods = {}

    def named_class(self, obf):
        return self.named.get(obf, f"net.obf.{obf}")

    def named_field(self, owner, obf):
        return self._categories.get(owner, {})[obf]

    def named_method(self, owner, obf):
        return obf

    def method_obf(self, owner, named):
        return named

    def descriptor_obf(self, owner, named, descriptor):
        return named

    def descriptor_names(self, owner, obf, descriptor):
        return {"color"} if descriptor == "(FFF)I" else set()


class VanillaTableGuard(unittest.TestCase):
    """The content-table rule must fail on a hand-written vanilla table."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        (self.root / "src").mkdir()
        (self.root / "audit").mkdir()
        (self.root / "audit/hardcode_guard_baseline.json").write_text(
            json.dumps({"counts": {}, "namespace_traps": {}}))

    def install_vocabulary(self):
        """A synthetic facts artifact: the guard's vocabulary, not Mojang data."""
        (self.root / "assets").mkdir(exist_ok=True)
        (self.root / "assets/vanilla_graphics_facts_1211.json").write_text(json.dumps({
            "format": 1,
            "minecraft": "1.21.1",
            "mob_effects": {"entries": [{"id": effect} for effect in
                                        ("speed", "slowness", "haste", "mining_fatigue")]},
            "dyes": {"order": ["white", "orange", "magenta", "light_blue"]},
        }))

    def run_guard(self):
        result = subprocess.run(
            [sys.executable, str(GUARD_SCRIPT), "--root", str(self.root), "--json"],
            capture_output=True, text=True)
        return result.returncode, json.loads(result.stdout or "{}"), result.stderr

    def write(self, relative, text):
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def test_injected_effect_table_fails_the_guard(self):
        self.install_vocabulary()
        self.write("src/effects.rs",
                   'const EFFECTS: &[&str] = &["speed", "slowness", "haste", '
                   '"mining_fatigue", "strength"];\n')
        code, report, stderr = self.run_guard()
        self.assertEqual(code, 1, stderr)
        self.assertEqual([finding["rule"] for finding in report["findings"]],
                         ["vanilla_identifier_table"])
        self.assertEqual(report["findings"][0]["line"], 1)
        self.assertEqual(report["vanilla_tables"], {"src/effects.rs": 1})

    def test_injected_dye_match_table_fails_the_guard(self):
        self.install_vocabulary()
        self.write("client-app/src/dyes.rs",
                   'fn ordinal(name: &str) -> u8 {\n'
                   '    match name {\n'
                   '        "white" => 0,\n'
                   '        "orange" => 1,\n'
                   '        "magenta" => 2,\n'
                   '        "light_blue" => 3,\n'
                   '        _ => 255,\n'
                   '    }\n'
                   '}\n')
        code, report, stderr = self.run_guard()
        self.assertEqual(code, 1, stderr)
        self.assertIn("vanilla_identifier_table",
                      [finding["rule"] for finding in report["findings"]])

    def test_three_identifiers_are_below_the_table_threshold(self):
        self.install_vocabulary()
        self.write("src/ok.rs", 'const PAIR: &[&str] = &["speed", "slowness", "haste"];\n')
        code, report, _ = self.run_guard()
        self.assertEqual(code, 0)
        self.assertEqual(report["vanilla_tables"], {})

    def test_test_only_tables_are_not_production(self):
        self.install_vocabulary()
        self.write("src/effects.rs",
                   '#[cfg(test)]\nmod tests {\n'
                   '    const EFFECTS: &[&str] = &["speed", "slowness", "haste", '
                   '"mining_fatigue"];\n}\n')
        code, report, _ = self.run_guard()
        self.assertEqual(code, 0, report)
        self.assertEqual(report["vanilla_tables"], {})

    def test_absent_vocabulary_disables_the_rule_and_says_so(self):
        self.write("src/effects.rs",
                   'const EFFECTS: &[&str] = &["speed", "slowness", "haste", '
                   '"mining_fatigue"];\n')
        code, report, _ = self.run_guard()
        self.assertEqual(code, 0)
        self.assertEqual(report["vocabulary"], "absent")

    def test_malformed_vocabulary_fails_closed(self):
        (self.root / "assets").mkdir()
        (self.root / "assets/vanilla_graphics_facts_1211.json").write_text("{}")
        result = subprocess.run(
            [sys.executable, str(GUARD_SCRIPT), "--root", str(self.root), "--json"],
            capture_output=True, text=True)
        self.assertEqual(result.returncode, 2)
        self.assertIn("no usable vocabulary", result.stderr)

    def test_repository_vocabulary_is_present(self):
        """The rule activates in-repo, so a missing artifact cannot look clean.

        Whether this checkout *may* lack the artifact is the gate's contract,
        not this test's: `tools/vanilla_graphics_facts_gate.py` passes with a
        printed NOTICE on a clean-room tree whose pinned client jar is absent
        and fails on a machine that has the jar but never generated the
        artifact. This test pins the content when the rule is live.
        """
        spec = importlib.util.spec_from_file_location("hardcode_guard", GUARD_SCRIPT)
        guard = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(guard)
        gate_spec = importlib.util.spec_from_file_location(
            "facts_gate", ROOT / "tools/vanilla_graphics_facts_gate.py")
        gate = importlib.util.module_from_spec(gate_spec)
        gate_spec.loader.exec_module(gate)
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            code = gate.main([])
        self.assertEqual(code, 0, out.getvalue())
        vocabulary = guard.vanilla_vocabulary(ROOT)
        if vocabulary is None:
            # Legal only because the gate just proved the input is absent, and
            # it says which rule is therefore off.
            self.assertIn("vanilla_identifier_table", out.getvalue())
            return
        self.assertEqual(len(vocabulary), 39 + 16)
        self.assertIn("speed", vocabulary)
        self.assertIn("light_blue", vocabulary)


class ConsumerWiring(unittest.TestCase):
    """The Rust side must read this artifact, and only through one owner.

    These checks need no jar: they compare the reader's pinned header with the
    extractor's, and prove no second production file opens the artifact. A
    consumer that bypasses the loader and hand-writes its facts again fails the
    `vanilla_identifier_table` guard (baseline ceilings are 0 for the files this
    migration cleaned), and the sentinel test in
    `client-app/tests/visual_facts_consumers.rs` fails without the artifact.
    """

    READER = ROOT / "client-app/src/visual_facts.rs"
    PRODUCTION_DIRS = ("client-app/src", "client-gpu/src", "client-port/src",
                       "client-ui/src", "client-kernel/src", "src")

    def setUp(self):
        if not self.READER.is_file():
            self.fail("client-app/src/visual_facts.rs is the only artifact reader")
        self.text = self.READER.read_text()

    def rust_constant(self, name):
        match = re.search(r'pub const %s: [^=]+ = "?([^";]+)"?;' % name, self.text)
        self.assertIsNotNone(match, f"visual_facts.rs must pin {name}")
        return match.group(1)

    def test_reader_pins_the_extractor_header(self):
        self.assertEqual(int(self.rust_constant("SUPPORTED_FORMAT")),
                         facts_module.SCHEMA_FORMAT)
        self.assertEqual(self.rust_constant("MINECRAFT"), facts_module.MC_VERSION)
        self.assertEqual(self.rust_constant("GENERATOR"), facts_module.EXTRACTOR)
        self.assertEqual(self.rust_constant("ARTIFACT"), ASSET.name)

    def test_sections_the_reader_requires_are_the_generated_ones(self):
        required = re.search(r"for section in \[(.*?)\]", self.text, re.S)
        self.assertIsNotNone(required, "the reader names the sections it requires")
        named = set(re.findall(r'"([a-z_]+)"', required.group(1)))
        self.assertEqual(named, {"dyes", "mob_effects", "dyed_entity_textures",
                                 "redstone_wire_tint", "block_tint_providers"})
        for section in named:
            self.assertIn(section, facts_module.DERIVATION,
                          f"{section} must stay a generated section")

    def test_no_second_production_reader(self):
        # `integrated.rs` names it in REQUIRED_RUNTIME_ASSETS: an existence
        # check for the install diagnostics, not a reader. Every other mention
        # has to be the loader.
        manifest = "client-app/src/integrated.rs"
        readers = []
        for directory in self.PRODUCTION_DIRS:
            for path in sorted((ROOT / directory).rglob("*.rs")):
                if path == self.READER or path.name.endswith("_tests.rs"):
                    continue
                text = path.read_text()
                if ASSET.name not in text and "visual_facts_1211" not in text:
                    continue
                relative = path.relative_to(ROOT).as_posix()
                if relative == manifest:
                    self.assertIn(f'    "{ASSET.name}",\n', text,
                                  f"{manifest} may only list the asset name")
                    continue
                readers.append(relative)
        self.assertEqual(readers, [], "route through megu_client::visual_facts instead")

    def test_removed_hand_tables_stay_removed(self):
        world = (ROOT / "client-app/src/world.rs").read_text()
        self.assertNotIn("fn foliage_tint_kind", world)
        self.assertNotIn("fn redstone_wire_power_tint", world)
        self.assertNotIn('"white" => 0,', world, "the DyeColor match arm table")
        live = (ROOT / "client-gpu/src/live_session.rs").read_text()
        self.assertNotIn('0 => "speed",', live, "the mob-effect id match table")
        appearance = (ROOT / "client-gpu/src/entity_appearance.rs").read_text()
        self.assertNotIn("const COLORS: [&str; 16]", appearance,
                         "the dye-order table")
        window = (ROOT / "client-gpu/src/window.rs").read_text()
        self.assertNotIn('"light_gray",\n        "cyan",', window,
                         "the dye-name array")


if __name__ == "__main__":
    unittest.main()
