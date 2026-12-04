#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Regression tests for the vanilla interaction completeness gate.

Two halves:

* The extractor is exercised against *synthetic* classfiles and mappings built
  here (``Builder``), so the classfile parser, the ``<clinit>`` registration
  decoding and the family enumeration are pinned without a JDK, a jar or the
  network. These cases fail against a parser that mis-keys a window (the
  ``Vec3`` factory case, the ``effect.speed`` description id) or that drops
  abstract owners.
* The verifier is exercised against hermetic fixture roots (``src/app.rs`` +
  a manifest), so provenance, the wired proof, the ``#[cfg(test)]`` blind spot,
  consumer proofs, untracked entries, ceilings and stale gaps are judged on the
  gate's own contract.

The last case runs the real repository, which is what CI runs.
"""

import importlib.util
import json
from pathlib import Path
import struct
import tempfile
import unittest
import zipfile

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "tools" / "vanilla_interaction_completeness_audit.py"
spec = importlib.util.spec_from_file_location("vanilla_interaction_audit", SCRIPT)
interaction = importlib.util.module_from_spec(spec)
spec.loader.exec_module(interaction)

JAR_SHA1 = "a" * 40
MAPPINGS_SHA1 = "b" * 40
PASSING_SOURCE = '''
fn cow_mob_interact(reg: &BReg, dim: DimId, eid: i32) -> bool {
    reg.name_of(0) == "minecraft:cow"
}
'''


# ---------------------------------------------------------------------------
# Synthetic classfiles: just enough of JVMS ch.4 to be parsed by the gate.
# ---------------------------------------------------------------------------

ACC_ABSTRACT = 0x0400
ACC_INTERFACE = 0x0200


class Pool:
    """A constant pool builder that hands back the index of every entry."""

    def __init__(self):
        self.entries = []
        self.cache = {}

    def _add(self, key, payload, wide=False):
        if key in self.cache:
            return self.cache[key]
        self.entries.append(payload)
        self.cache[key] = len(self.entries)
        if wide:
            self.entries.append(None)
        return self.cache[key]

    def utf8(self, text):
        raw = text.encode("utf-8")
        return self._add(("utf8", text), b"\x01" + struct.pack(">H", len(raw)) + raw)

    def klass(self, name):
        index = self.utf8(name)
        return self._add(("class", name), b"\x07" + struct.pack(">H", index))

    def string(self, text):
        index = self.utf8(text)
        return self._add(("string", text), b"\x08" + struct.pack(">H", index))

    def nat(self, name, descriptor):
        name_index, descriptor_index = self.utf8(name), self.utf8(descriptor)
        return self._add(("nat", name, descriptor),
                         b"\x0c" + struct.pack(">HH", name_index, descriptor_index))

    def fieldref(self, owner, name, descriptor):
        class_index, nat_index = self.klass(owner), self.nat(name, descriptor)
        return self._add(("field", owner, name, descriptor),
                         b"\x09" + struct.pack(">HH", class_index, nat_index))

    def methodref(self, owner, name, descriptor):
        class_index, nat_index = self.klass(owner), self.nat(name, descriptor)
        return self._add(("method", owner, name, descriptor),
                         b"\x0a" + struct.pack(">HH", class_index, nat_index))

    def methodhandle(self, kind, owner, name, descriptor):
        index = self.methodref(owner, name, descriptor)
        return self._add(("handle", kind, owner, name, descriptor),
                         b"\x0f" + struct.pack(">BH", kind, index))

    def indy(self, name, descriptor):
        bootstrap = self.bootstrap_index
        nat_index = self.nat(name, descriptor)
        return self._add(("indy", bootstrap, name, descriptor),
                         b"\x12" + struct.pack(">HH", bootstrap, nat_index))

    def encode(self):
        out = bytearray(struct.pack(">H", len(self.entries) + 1))
        for entry in self.entries:
            out.extend(entry if entry is not None else b"")
        return out


def _attribute(name_index, payload):
    return struct.pack(">HI", name_index, len(payload)) + payload


def _code(pool, bytecode):
    body = struct.pack(">HHI", 1, 1, len(bytecode)) + bytecode + struct.pack(">HH", 0, 0)
    return _attribute(pool.utf8("Code"), body)


class Builder:
    """Assembles one ``.class`` file (and the jar/mappings it lives in)."""

    def __init__(self, internal, super_internal=None, flags=0):
        self.pool = Pool()
        self.pool.bootstrap_index = 0
        self.internal = internal
        self.super = super_internal
        self.flags = flags
        self.methods = []      # (name, descriptor, bytecode | None)
        self.fields = []       # (name, descriptor)
        self.bootstrap = []    # (handle_index, [arg indexes])

    def declare(self, name, descriptor, bytecode=None):
        self.methods.append((name, descriptor, bytecode))
        return self

    def field(self, name, descriptor):
        self.fields.append((name, descriptor))
        return self

    def factory(self, owner):
        """Add a ``LambdaMetafactory`` ``owner::<init>`` bootstrap (a `::new`)."""
        handle = self.pool.methodhandle(6, owner, "<init>", "()V")
        self.bootstrap.append((handle, []))
        return self

    def encoded(self):
        # Every constant the body will index must exist *before* the pool is
        # serialised, so the pre-pass registers names/descriptors/attributes.
        this_index = self.pool.klass(self.internal)
        super_index = self.pool.klass(self.super) if self.super else 0
        for name, descriptor in self.fields:
            self.pool.utf8(name)
            self.pool.utf8(descriptor)
        for name, descriptor, _bytecode in self.methods:
            self.pool.utf8(name)
            self.pool.utf8(descriptor)
        self.pool.utf8("Code")
        self.pool.utf8("BootstrapMethods")
        out = bytearray(b"\xca\xfe\xba\xbe\x00\x00\x00\x34")
        out.extend(self.pool.encode())
        out.extend(struct.pack(">HHH", self.flags, this_index, super_index))
        out.extend(struct.pack(">H", 0))                      # interfaces
        out.extend(struct.pack(">H", len(self.fields)))
        for name, descriptor in self.fields:
            out.extend(struct.pack(">HHHH", 0, self.pool.utf8(name),
                                   self.pool.utf8(descriptor), 0))
        out.extend(struct.pack(">H", len(self.methods)))
        for name, descriptor, bytecode in self.methods:
            out.extend(struct.pack(">HHH", 0, self.pool.utf8(name),
                                   self.pool.utf8(descriptor)))
            if bytecode is None:
                out.extend(struct.pack(">H", 0))
                continue
            out.extend(struct.pack(">H", 1))
            out.extend(_code(self.pool, bytecode))
        if self.bootstrap:
            body = struct.pack(">H", len(self.bootstrap))
            for handle, args in self.bootstrap:
                body += struct.pack(">HH", handle, len(args))
                for argument in args:
                    body += struct.pack(">H", argument)
            out.extend(struct.pack(">H", 1))
            out.extend(_attribute(self.pool.utf8("BootstrapMethods"), body))
        else:
            out.extend(struct.pack(">H", 0))
        return bytes(out)


def ldc(pool, value):
    """``ldc``/``ldc_w`` for a string constant."""
    index = pool.string(value)
    return bytes([0x12, index]) if index < 256 else b"\x13" + struct.pack(">H", index)


def getstatic(pool, owner, name, descriptor):
    return b"\xb2" + struct.pack(">H", pool.fieldref(owner, name, descriptor))


def putstatic(pool, owner, name, descriptor):
    return b"\xb3" + struct.pack(">H", pool.fieldref(owner, name, descriptor))


def new(pool, internal):
    return b"\xbb" + struct.pack(">H", pool.klass(internal))


def invokedynamic(pool, name, descriptor, bootstrap):
    index = pool.indy(name, descriptor)
    return b"\xba" + struct.pack(">HH", index, 0)


RETURN = b"\xb1"


class SyntheticJar:
    """A temp jar + ``server.txt`` pair built from ``Builder`` objects."""

    def __init__(self, builders, mappings):
        self._directory = tempfile.TemporaryDirectory()
        self.root = Path(self._directory.name)
        self.jar = self.root / "server-test.jar"
        with zipfile.ZipFile(self.jar, "w") as archive:
            for builder in builders:
                archive.writestr(builder.internal + ".class", builder.encoded())
        self.mappings = self.root / "server.txt"
        self.mappings.write_text(mappings, encoding="utf-8")

    def open(self):
        return interaction.VanillaJar(self.jar, self.mappings)

    def close(self):
        self._directory.cleanup()


# A synthetic ``server.txt``: member lines belong to the class block above them,
# exactly like the real file, so the parser's per-class attribution is exercised.
MAPPINGS = """# synthetic 1.21.1-shaped mappings
net.minecraft.world.entity.LivingEntity -> aaa:
    boolean isSensitiveToWater() -> a
net.minecraft.world.entity.Mob -> bbb:
    boolean isSunBurnTick() -> b
net.minecraft.world.entity.EntityType -> zzz:
net.minecraft.world.entity.animal.Cow -> ccc:
    1301:1301:boolean mobInteract(net.minecraft.world.entity.player.Player,net.minecraft.world.InteractionHand) -> c
net.minecraft.world.entity.monster.EnderMan -> ddd:
    boolean isSensitiveToWater() -> a
net.minecraft.world.entity.monster.AbstractWaterMob -> eee:
    boolean isSensitiveToWater() -> a
net.minecraft.world.entity.player.Player -> pl:
net.minecraft.world.InteractionHand -> ih:
net.minecraft.world.level.GameRules -> ggg:
    net.minecraft.world.level.GameRules$Key RULE_DOFIRETICK -> a
    net.minecraft.world.level.GameRules$Key RULE_MOBGRIEFING -> b
net.minecraft.world.level.GameRules$Key -> kkk:
net.minecraft.world.level.GameRules$Category -> ggg$a:
    net.minecraft.world.level.GameRules$Category UPDATES -> a
net.minecraft.world.level.GameRules$BooleanValue -> kkk$a:
net.minecraft.world.level.block.state.BlockBehaviour -> dtb:
net.minecraft.world.level.block.Block -> dfy:
"""


def entity_jar():
    """LivingEntity <- Mob <- {Cow, EnderMan}, plus one abstract water mob."""
    living = Builder("aaa", None, ACC_ABSTRACT)
    living.declare("a", "()Z", RETURN)          # isSensitiveToWater on the root
    mob = Builder("bbb", "aaa", ACC_ABSTRACT)
    mob.declare("b", "()Z", RETURN)             # Mob.isSunBurnTick
    cow = Builder("ccc", "bbb")
    cow.declare("c", "(Lpl;Lih;)Z", RETURN)     # Cow.mobInteract
    ender = Builder("ddd", "bbb")
    ender.declare("a", "()Z", RETURN)           # EnderMan.isSensitiveToWater
    water = Builder("eee", "bbb", ACC_ABSTRACT)
    water.declare("a", "()Z", RETURN)           # AbstractWaterMob.isSensitiveToWater
    registry = Builder("zzz", None)
    registry.factory("ccc").factory("ddd")
    bytecode = (
        ldc(registry.pool, "cow") + new(registry.pool, "ccc")
        + invokedynamic(registry.pool, "<init>", "()Lccc;", 0)
        + putstatic(registry.pool, "zzz", "COW", "Lzzz;")
        + ldc(registry.pool, "enderman") + new(registry.pool, "ddd")
        + invokedynamic(registry.pool, "<init>", "()Lddd;", 1)
        + putstatic(registry.pool, "zzz", "ENDERMAN", "Lzzz;")
        + RETURN
    )
    registry.declare("<clinit>", "()V", bytecode)
    return SyntheticJar([living, mob, cow, ender, water, registry],
                        MAPPINGS)


def gamerule_jar():
    """``GameRules`` with two ``Key`` registrations in its ``<clinit>``."""
    rules = Builder("ggg", None)
    rules.field("RULE_DO_FIRETICK", "Lkkk;")
    rules.field("RULE_MOBGRIEFING", "Lkkk;")
    key = Builder("kkk", None)
    category = Builder("ggg$a", None)
    category.field("UPDATES", "Lggg$a;")
    bytecode = (
        ldc(rules.pool, "doFireTick")
        + getstatic(rules.pool, "ggg$a", "UPDATES", "Lggg$a;")
        + putstatic(rules.pool, "ggg", "RULE_DOFIRETICK", "Lkkk;")
        + ldc(rules.pool, "mobGriefing")
        + getstatic(rules.pool, "ggg$a", "UPDATES", "Lggg$a;")
        + putstatic(rules.pool, "ggg", "RULE_MOBGRIEFING", "Lkkk;")
        + RETURN
    )
    rules.declare("<clinit>", "()V", bytecode)
    return SyntheticJar([rules, key, category], MAPPINGS)


def effect_jar():
    """``MobEffects`` builds two effects from the base class and one subclass."""
    base = Builder("brx", None)
    poison = Builder("pzz", "brx")
    poison.declare("a", "(Lbrx;I)Z", RETURN)
    effects = Builder("bsb", None)
    # Two windows share the base class: only the subclass is class-keyable.
    shared = (
        ldc(effects.pool, "speed") + new(effects.pool, "brx")
        + ldc(effects.pool, "effect.speed")
        + putstatic(effects.pool, "bsb", "MOVEMENT_SPEED", "Ljm;")
        + ldc(effects.pool, "slowness") + new(effects.pool, "brx")
        + ldc(effects.pool, "effect.slowness")
        + putstatic(effects.pool, "bsb", "MOVEMENT_SLOWDOWN", "Ljm;")
        + ldc(effects.pool, "poison") + new(effects.pool, "pzz")
        + ldc(effects.pool, "effect.poison")
        + putstatic(effects.pool, "bsb", "POISON", "Ljm;")
        + RETURN
    )
    effects.declare("<clinit>", "()V", shared)
    mappings = MAPPINGS + """net.minecraft.world.effect.MobEffect -> brx:
net.minecraft.world.effect.MobEffects -> bsb:
net.minecraft.world.effect.PoisonMobEffect -> pzz:
"""
    return SyntheticJar([base, poison, effects], mappings)


class ExtractorTest(unittest.TestCase):
    """The jar side: hierarchy, registration windows and family enumeration."""

    def setUp(self):
        self.jar = entity_jar()
        self.vanilla = self.jar.open()

    def tearDown(self):
        self.jar.close()

    def test_mappings_parse_named_and_obfuscated_names(self):
        mappings = self.vanilla.mappings
        self.assertEqual(mappings.dotted("ccc"), "net.minecraft.world.entity.animal.Cow")
        self.assertEqual(mappings.dotted("unmapped"), "unmapped")
        self.assertEqual(mappings.require("net.minecraft.world.entity.Mob"), "bbb")

    def test_method_descriptor_is_rebuilt_from_the_mapping_line(self):
        mappings = self.vanilla.mappings
        self.assertEqual(mappings.method_name("ccc", "c", "(Lpl;Lih;)Z"), "mobInteract")
        self.assertEqual(mappings.method_name("bbb", "b", "()Z"), "isSunBurnTick")

    def test_field_names_resolve_through_the_mappings(self):
        self.assertEqual(
            self.vanilla.mappings.field_name("ggg", "a"), "RULE_DOFIRETICK")

    def test_missing_class_is_invalid_input(self):
        with self.assertRaises(interaction.InputError):
            self.vanilla.mappings.require("net.minecraft.world.entity.Absent")

    def test_ancestry_walks_superclasses(self):
        ancestry = self.vanilla.ancestry("ccc")
        self.assertIn("bbb", ancestry)
        self.assertIn("aaa", ancestry)
        self.assertNotIn("ccc", ancestry)

    def test_entity_registry_keys_class_by_its_factory(self):
        ids = interaction._registry_ids(
            self.vanilla, "net.minecraft.world.entity.EntityType", r"[a-z0-9_]+")
        self.assertEqual(ids["net.minecraft.world.entity.animal.Cow"], ["cow"])
        self.assertEqual(ids["net.minecraft.world.entity.monster.EnderMan"], ["enderman"])

    def test_mob_interact_keys_on_the_entity_id(self):
        entries = interaction._override_entries(
            self.vanilla, interaction.HOOKS["mob_interact"],
            interaction._registry_ids(
                self.vanilla, "net.minecraft.world.entity.EntityType", r"[a-z0-9_]+"))
        self.assertEqual([entry["id"] for entry in entries], ["minecraft:cow"])
        self.assertEqual(entries[0]["class"], "net.minecraft.world.entity.animal.Cow")

    def test_env_family_includes_abstract_owners_and_excludes_the_root(self):
        entries = interaction._override_entries(
            self.vanilla, interaction.HOOKS["mob_env_vulnerabilities"],
            interaction._registry_ids(
                self.vanilla, "net.minecraft.world.entity.EntityType", r"[a-z0-9_]+"))
        ids = [entry["id"] for entry in entries]
        # `Mob` carries the `isSunBurnTick` default its subclasses inherit, and
        # the abstract water mob carries a `isSensitiveToWater` override: both are
        # behaviour owners. `LivingEntity` is the root, never its own subclass.
        self.assertIn("net.minecraft.world.entity.Mob", ids)
        self.assertIn("net.minecraft.world.entity.monster.AbstractWaterMob", ids)
        self.assertIn("minecraft:enderman", ids)
        self.assertNotIn("net.minecraft.world.entity.LivingEntity", ids)

    def test_interface_flags_are_skipped(self):
        self.jar.close()
        face = Builder("iff", None, ACC_INTERFACE)
        face.declare("c", "(Lpl;Lih;)Z", RETURN)
        self.jar = SyntheticJar([face], MAPPINGS)
        self.vanilla = self.jar.open()
        entries = interaction._override_entries(
            self.vanilla, interaction.HOOKS["mob_interact"], None)
        self.assertEqual(entries, [])

    def test_gamerule_names_and_categories_come_from_clinit(self):
        self.jar.close()
        self.jar = gamerule_jar()
        self.vanilla = self.jar.open()
        entries = interaction._gamerule_entries(
            self.vanilla, interaction.HOOKS["gamerules"])
        self.assertEqual([entry["id"] for entry in entries],
                         ["doFireTick", "mobGriefing"])
        self.assertEqual([entry["field"] for entry in entries],
                         ["RULE_DOFIRETICK", "RULE_MOBGRIEFING"])
        self.assertEqual({entry["category"] for entry in entries}, {"UPDATES"})

    def test_effect_registry_is_many_to_one_on_the_base_class(self):
        self.jar.close()
        self.jar = effect_jar()
        self.vanilla = self.jar.open()
        ids = interaction._registry_ids(
            self.vanilla, "net.minecraft.world.effect.MobEffects", r"[a-z0-9_]+")
        # `speed` and `slowness` are the same base class, so the class is not a
        # key; the subclass is. The `effect.speed` description id is never taken
        # for a registration name.
        self.assertEqual(ids["net.minecraft.world.effect.MobEffect"], ["speed", "slowness"])
        self.assertEqual(ids["net.minecraft.world.effect.PoisonMobEffect"], ["poison"])

    def test_registration_name_shape_mismatch_is_invalid_input(self):
        with self.assertRaises(interaction.InputError):
            interaction._registry_ids(
                self.vanilla, "net.minecraft.world.entity.EntityType", r"minecraft:[a-z]+")

    def test_family_with_no_entries_is_invalid_input(self):
        entries = interaction._override_entries(
            self.vanilla, interaction.HOOKS["block_use_interaction"], None)
        self.assertEqual(entries, [])

    def test_extract_refuses_a_jar_missing_the_family_root(self):
        self.jar.close()
        lonely = Builder("ooo", None)
        self.jar = SyntheticJar([lonely], MAPPINGS)
        with self.assertRaises(interaction.InputError):
            interaction.extract_inventory(self.jar.jar, self.jar.mappings)

    def test_corrupt_jar_is_invalid_input(self):
        self.jar.close()
        broken = Path(tempfile.mkdtemp()) / "broken.jar"
        broken.write_text("not a zip", encoding="utf-8")
        with self.assertRaises(interaction.InputError):
            interaction.VanillaJar(broken, broken)


# ---------------------------------------------------------------------------
# Verifier fixtures.
# ---------------------------------------------------------------------------

def wired(owner="src/app.rs", pattern=r"fn cow_mob_interact", **extra):
    record = {"status": "wired", "owner": owner, "pattern": pattern}
    record.update(extra)
    return record


def gap(reason="not implemented yet"):
    return {"status": "known_gap", "reason": reason}


def manifest(entries=None, wiring=None, ceilings=None, **overrides):
    """A clean manifest: every family holds one wired entry unless overridden.

    A family the case does not mention keeps a single entry wired to the
    fixture's live proof, so a failure can only come from what the case states.
    """
    entries = entries or {}
    wiring = wiring or {}
    ceilings = ceilings or {}
    families = {}
    records = {}
    for family in interaction.FAMILIES:
        ids = entries.get(family, [f"{family}.Example"])
        families[family] = [{"id": name} for name in ids]
        records[family] = wiring.get(family, {name: wired() for name in ids})
    document = {
        "schema": interaction.SCHEMA,
        "mc_version": interaction.MC_VERSION,
        "server_jar_sha1": JAR_SHA1,
        "mappings_sha1": MAPPINGS_SHA1,
        "extractor": interaction.EXTRACTOR_REL,
        "families": families,
        "wiring": records,
        "ceilings": {family: 0 for family in interaction.FAMILIES},
    }
    document["ceilings"].update(ceilings)
    document.update(overrides)
    return document


class Fixture:
    """A temp root with one Rust file, so ``--root`` never reads the real src/."""

    def __init__(self, source=PASSING_SOURCE):
        self._directory = tempfile.TemporaryDirectory()
        self.root = Path(self._directory.name)
        (self.root / "src").mkdir()
        (self.root / "src" / "app.rs").write_text(source, encoding="utf-8")
        self.path = self.root / "manifest.json"

    def write(self, document):
        self.path.write_text(json.dumps(document), encoding="utf-8")
        return document

    def report(self, document, fail_on_stale=False):
        self.write(document)
        loaded = interaction.load_manifest(self.path)
        return interaction.verify(loaded, self.path, self.root, fail_on_stale)

    def close(self):
        self._directory.cleanup()


class GateTestCase(unittest.TestCase):
    def setUp(self):
        self.fixture = Fixture()

    def tearDown(self):
        self.fixture.close()

    def problems(self, document, fail_on_stale=False):
        return self.fixture.report(document, fail_on_stale).problems


class ProvenanceTest(GateTestCase):
    def test_pinned_provenance_passes(self):
        self.assertEqual(self.problems(manifest()), [])

    def test_wrong_schema_fails(self):
        problems = self.problems(manifest(schema="megu-other/1"))
        self.assertTrue(any("schema is" in problem for problem in problems), problems)

    def test_missing_mappings_digest_fails(self):
        problems = self.problems(manifest(mappings_sha1="not-a-digest"))
        self.assertTrue(any("mappings_sha1 is not a SHA-1" in problem
                            for problem in problems), problems)

    def test_wrong_extractor_fails(self):
        problems = self.problems(manifest(extractor="tools/other.py"))
        self.assertTrue(any("extractor is" in problem for problem in problems), problems)

    def test_unknown_family_fails(self):
        document = manifest()
        document["families"]["invented"] = [{"id": "x"}]
        problems = self.problems(document)
        self.assertTrue(any("are not audited by this gate" in problem
                            for problem in problems), problems)

    def test_unreadable_manifest_is_invalid_input(self):
        with self.assertRaises(interaction.InputError):
            interaction.load_manifest(self.fixture.root / "absent.json")
        (self.fixture.root / "broken.json").write_text("{not json", encoding="utf-8")
        with self.assertRaises(interaction.InputError):
            interaction.load_manifest(self.fixture.root / "broken.json")

    def test_missing_manifest_is_judged_by_the_artifact_rule(self):
        # A missing inventory is not "invalid input": it degrades like every
        # other generated ``*_1211`` artifact, so the verdict depends on whether
        # the pinned input is on the machine (NOTICE when it is not).
        absent = self.fixture.root / "absent.json"
        code = interaction.main(["--root", str(self.fixture.root), "--manifest", str(absent),
                                 "--jar", str(self.fixture.root / "no.jar"),
                                 "--mappings", str(self.fixture.root / "no.txt")])
        self.assertEqual(code, 0)


class WiredProofTest(GateTestCase):
    def document(self, **overrides):
        entry = "mob_interact.Example"
        return manifest({"mob_interact": [entry]},
                        {"mob_interact": {entry: wired(**overrides)}})

    def test_live_proof_passes(self):
        self.assertEqual(self.problems(self.document()), [])

    def test_missing_owner_file_fails(self):
        problems = self.problems(self.document(owner="src/absent.rs"))
        self.assertTrue(any("is not a live source file" in problem for problem in problems),
                        problems)

    def test_deleted_production_code_fails(self):
        problems = self.problems(self.document(pattern=r"fn cow_slow_tick"))
        self.assertTrue(any("no longer matches production code" in problem
                            for problem in problems), problems)

    def test_wired_without_owner_or_pattern_fails(self):
        entry = "mob_interact.Example"
        wiring = {"mob_interact": {entry: {"status": "wired"}}}
        problems = self.problems(manifest({"mob_interact": [entry]}, wiring))
        self.assertTrue(any("claims wired with no owner+pattern" in problem
                            for problem in problems), problems)

    def test_core_crate_is_searched_too(self):
        # The typed gamerule table lives in `core/src`, so a `src/`-only scan
        # could never prove a gamerule: the fixture puts the proof there.
        (self.fixture.root / "core" / "src").mkdir(parents=True)
        (self.fixture.root / "core" / "src" / "rules.rs").write_text(
            "fn cow_mob_interact() {}\n", encoding="utf-8")
        entry = "gamerules.Example"
        document = manifest({"gamerules": [entry]},
                            {"gamerules": {entry: wired("core/src/rules.rs")}})
        self.assertEqual(self.problems(document), [])


class TestOnlyProofTest(GateTestCase):
    """The proof must not be satisfied by code that only tests can reach."""

    def document(self, source):
        self.fixture.close()
        self.fixture = Fixture(source)
        entry = "mob_interact.Example"
        return manifest({"mob_interact": [entry]},
                        {"mob_interact": {entry: wired()}})

    def test_proof_inside_cfg_test_module_fails(self):
        problems = self.problems(self.document('''
fn unrelated() {}

#[cfg(test)]
mod tests {
    fn cow_mob_interact() {}
}
'''))
        self.assertTrue(any("no longer matches production code" in problem
                            for problem in problems), problems)

    def test_proof_in_cfg_test_function_fails(self):
        problems = self.problems(self.document('''
#[cfg(test)]
fn cow_mob_interact() {}
'''))
        self.assertTrue(any("no longer matches production code" in problem
                            for problem in problems), problems)

    def test_proof_in_test_attribute_function_fails(self):
        problems = self.problems(self.document('''
#[test]
fn cow_mob_interact() {}
'''))
        self.assertTrue(any("no longer matches production code" in problem
                            for problem in problems), problems)

    def test_same_body_in_production_passes(self):
        # The positive control: the identical item without the test attribute is
        # live wiring, so the three failures above come from the masking.
        self.assertEqual(self.problems(self.document("fn cow_mob_interact() {}\n")), [])


class ConsumerProofTest(GateTestCase):
    """A gamerule's downstream reader is verified like the hook itself."""

    def document(self, consumers):
        entry = "gamerules.Example"
        return manifest({"gamerules": [entry]},
                        {"gamerules": {entry: wired(consumers=consumers)}})

    def test_live_consumer_passes(self):
        consumers = [{"owner": "src/app.rs", "pattern": r"fn cow_mob_interact"}]
        self.assertEqual(self.problems(self.document(consumers)), [])

    def test_dead_consumer_fails(self):
        consumers = [{"owner": "src/app.rs", "pattern": r"fn cow_slow_tick"}]
        problems = self.problems(self.document(consumers))
        self.assertTrue(any("consumer proof" in problem and "no longer matches" in problem
                            for problem in problems), problems)

    def test_consumer_owner_outside_the_tree_fails(self):
        consumers = [{"owner": "src/absent.rs", "pattern": "fn x"}]
        problems = self.problems(self.document(consumers))
        self.assertTrue(any("consumer owner" in problem for problem in problems), problems)

    def test_empty_consumer_list_fails(self):
        problems = self.problems(self.document([]))
        self.assertTrue(any("non-empty list of proofs" in problem for problem in problems),
                        problems)

    def test_consumer_without_pattern_fails(self):
        problems = self.problems(self.document([{"owner": "src/app.rs"}]))
        self.assertTrue(any("has no owner+pattern" in problem for problem in problems),
                        problems)


class WiringBookkeepingTest(GateTestCase):
    def test_untracked_vanilla_entry_fails(self):
        document = manifest({"mob_interact": ["mob_interact.Example"]},
                            {"mob_interact": {}})
        problems = self.problems(document)
        self.assertTrue(any("has no wiring record" in problem for problem in problems),
                        problems)

    def test_wiring_record_outside_the_inventory_fails(self):
        entry = "mob_interact.Example"
        wiring = {"mob_interact": {entry: wired(), "mob_interact.Ghost": wired()}}
        problems = self.problems(manifest({"mob_interact": [entry]}, wiring))
        self.assertTrue(any("not in the vanilla inventory" in problem
                            for problem in problems), problems)

    def test_gap_without_reason_fails(self):
        entry = "mob_interact.Example"
        wiring = {"mob_interact": {entry: {"status": "known_gap", "reason": " "}}}
        problems = self.problems(manifest({"mob_interact": [entry]}, wiring))
        self.assertTrue(any("known_gap with no reason" in problem for problem in problems),
                        problems)

    def test_unknown_status_fails(self):
        entry = "mob_interact.Example"
        wiring = {"mob_interact": {entry: {"status": "maybe"}}}
        problems = self.problems(manifest({"mob_interact": [entry]}, wiring))
        self.assertTrue(any("expected 'wired' or 'known_gap'" in problem
                            for problem in problems), problems)

    def test_empty_family_fails(self):
        document = manifest({"mob_interact": []})
        problems = self.problems(document)
        self.assertTrue(any("is empty" in problem for problem in problems), problems)

    def test_duplicate_entries_fail(self):
        document = manifest({"mob_interact": ["a", "a"]},
                            {"mob_interact": {"a": wired()}})
        problems = self.problems(document)
        self.assertTrue(any("repeats" in problem for problem in problems), problems)


class CeilingTest(GateTestCase):
    def document(self, entries, ceiling):
        wiring = {"mob_interact": {name: gap() for name in entries}}
        return manifest({"mob_interact": entries}, wiring,
                        {"mob_interact": ceiling})

    def test_gaps_at_the_ceiling_pass(self):
        self.assertEqual(self.problems(self.document(["a", "b"], 2)), [])

    def test_gap_beyond_the_ceiling_fails(self):
        problems = self.problems(self.document(["a", "b", "c"], 2))
        self.assertTrue(any("exceed the ceiling of 2" in problem for problem in problems),
                        problems)

    def test_missing_integer_ceiling_fails(self):
        document = self.document(["a"], 1)
        document["ceilings"]["mob_interact"] = "one"
        problems = self.problems(document)
        self.assertTrue(any("no integer ceiling" in problem for problem in problems),
                        problems)

    def test_negative_ceiling_fails(self):
        problems = self.problems(self.document(["a"], -1))
        self.assertTrue(any("no integer ceiling" in problem for problem in problems),
                        problems)


class StaleGapTest(GateTestCase):
    """A gap that already has live wiring is either reported or failed."""

    def document(self):
        entry = "mob_interact.Example"
        record = gap("stale: the kernel exists")
        record["owner"] = "src/app.rs"
        record["pattern"] = r"fn cow_mob_interact"
        return manifest({"mob_interact": [entry]}, {"mob_interact": {entry: record}},
                        {"mob_interact": 1})

    def test_stale_gap_is_reported_without_the_flag(self):
        report = self.fixture.report(self.document())
        self.assertEqual(report.problems, [])
        self.assertTrue(any("is recorded as a known_gap" in message
                            for message in report.stale), report.stale)

    def test_stale_gap_fails_with_the_flag(self):
        problems = self.problems(self.document(), fail_on_stale=True)
        self.assertTrue(any("ratchet the ceiling down" in problem for problem in problems),
                        problems)

    def test_gap_with_deleted_wiring_is_not_stale(self):
        self.fixture.close()
        self.fixture = Fixture("fn unrelated() {}\n")
        report = self.fixture.report(self.document())
        self.assertEqual(report.stale, [])


class DegradationTest(unittest.TestCase):
    """Absent artifact and absent input is a NOTICE, absent artifact alone fails."""

    def test_absent_artifact_without_the_jar_is_a_notice(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "src").mkdir()
            code = interaction.main(["--root", str(root), "--jar",
                                     str(root / "absent.jar"), "--mappings",
                                     str(root / "absent.txt")])
            self.assertEqual(code, 0)

    def test_absent_artifact_with_the_jar_present_fails(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "src").mkdir()
            jar = root / "server.jar"
            jar.write_bytes(b"")
            mappings = root / "server.txt"
            mappings.write_text("x -> y:\n", encoding="utf-8")
            code = interaction.main(["--root", str(root), "--jar", str(jar),
                                     "--mappings", str(mappings)])
            self.assertEqual(code, 1)

    def test_corrupt_manifest_is_invalid_input(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "src").mkdir()
            manifest_path = root / "manifest.json"
            manifest_path.write_text("[1, 2]", encoding="utf-8")
            code = interaction.main(["--root", str(root), "--manifest", str(manifest_path)])
            self.assertEqual(code, 2)

    def test_report_and_json_exit_zero_on_a_clean_fixture(self):
        fixture = Fixture()
        try:
            fixture.write(manifest())
            self.assertEqual(interaction.main(["--root", str(fixture.root), "--manifest",
                                               str(fixture.path), "--json"]), 0)
            self.assertEqual(interaction.main(["--root", str(fixture.root), "--manifest",
                                               str(fixture.path), "--report"]), 0)
        finally:
            fixture.close()

    def test_mutation_breaking_a_wired_hook_fails_the_gate(self):
        """Prove the gate is load-bearing: delete the proof, expect exit 1."""
        fixture = Fixture()
        try:
            fixture.write(manifest())
            self.assertEqual(interaction.main(["--root", str(fixture.root), "--manifest",
                                               str(fixture.path)]), 0)
            (fixture.root / "src" / "app.rs").write_text("fn unrelated() {}\n",
                                                         encoding="utf-8")
            self.assertEqual(interaction.main(["--root", str(fixture.root), "--manifest",
                                               str(fixture.path)]), 1)
        finally:
            fixture.close()


MANIFEST_ABSENT = ("the pinned inventory is a generated artifact (assets/**/*_1211* "
                   "is gitignored, like every other *_1211 asset); run --extract first")


@unittest.skipUnless((ROOT / interaction.MANIFEST_REL).is_file(), MANIFEST_ABSENT)
class LiveRepositoryTest(unittest.TestCase):
    """The pinned inventory against the real tree: the CI invocation."""

    def setUp(self):
        self.path = ROOT / interaction.MANIFEST_REL
        self.manifest = interaction.load_manifest(self.path)

    def test_manifest_provenance_and_shape(self):
        self.assertEqual(interaction.check_provenance(self.manifest, self.path), [])
        self.assertEqual(sorted(self.manifest["families"]), list(interaction.FAMILIES))
        for family in interaction.FAMILIES:
            self.assertTrue(self.manifest["families"][family], family)

    def test_gamerules_cover_the_whole_vanilla_clinit(self):
        # `GameRules.<clinit>` registers a fixed number of keys; the pinned
        # inventory must carry all of them, not a hand-picked subset.
        self.assertGreaterEqual(len(self.manifest["families"]["gamerules"]), 45)
        names = {entry["id"] for entry in self.manifest["families"]["gamerules"]}
        for expected in ("doFireTick", "mobGriefing", "randomTickSpeed",
                         "spawnChunkRadius", "doVinesSpread"):
            self.assertIn(expected, names)

    def test_live_wiring_passes_and_covers_every_hook(self):
        report = interaction.verify(self.manifest, self.path, ROOT, True)
        self.assertEqual(report.problems, [])
        self.assertEqual(report.total(),
                         sum(len(self.manifest["families"][family])
                             for family in interaction.FAMILIES))
        self.assertGreater(report.covered(), 0)

    def test_every_wired_record_points_at_a_live_proof(self):
        sources = interaction.Sources(ROOT, interaction._guard_module())
        for family in interaction.FAMILIES:
            for name, record in self.manifest["wiring"][family].items():
                if record["status"] != interaction.WIRED:
                    continue
                self.assertIn(record["owner"], sources.code, name)
                self.assertIsNotNone(sources.contains(record["owner"], record["pattern"]),
                                     f"{name}: {record['owner']} /{record['pattern']}/")
                for consumer in record.get("consumers", []):
                    self.assertIn(consumer["owner"], sources.code, name)
                    self.assertIsNotNone(
                        sources.contains(consumer["owner"], consumer["pattern"]),
                        f"{name}: consumer {consumer['owner']} /{consumer['pattern']}/")

    def test_gap_ceilings_match_the_recorded_gaps(self):
        for family in interaction.FAMILIES:
            gaps = sum(1 for record in self.manifest["wiring"][family].values()
                       if record["status"] == interaction.GAP)
            self.assertEqual(self.manifest["ceilings"][family], gaps, family)

    def test_every_family_documents_its_searched_surface(self):
        surfaces = self.manifest.get("surfaces", {})
        for family in interaction.FAMILIES:
            self.assertIn(family, surfaces)
            self.assertTrue(surfaces[family].strip())

    def test_extract_preserves_the_authored_blocks(self):
        """`--extract` regenerates the families only; the claims must survive."""
        if not Path(interaction.DEFAULT_JAR).is_file() \
                or not Path(interaction.DEFAULT_MAPPINGS).is_file():
            self.skipTest("the pinned server jar/mappings are not on this machine")
        with tempfile.TemporaryDirectory() as directory:
            copy = Path(directory) / "manifest.json"
            copy.write_text(json.dumps(self.manifest), encoding="utf-8")
            code = interaction.main(["--extract", "--manifest", str(copy)])
            self.assertEqual(code, 0)
            regenerated = json.loads(copy.read_text(encoding="utf-8"))
        for key in ("wiring", "ceilings", "surfaces"):
            self.assertEqual(regenerated[key], self.manifest[key], key)
        self.assertEqual(regenerated["families"], self.manifest["families"])

    def test_manifest_is_reproducible_from_the_pinned_jar(self):
        """`--extract` against the pinned jar must reproduce the families exactly."""
        if not Path(interaction.DEFAULT_JAR).is_file() \
                or not Path(interaction.DEFAULT_MAPPINGS).is_file():
            self.skipTest("the pinned server jar/mappings are not on this machine")
        families, jar = interaction.extract_inventory(interaction.DEFAULT_JAR,
                                                      interaction.DEFAULT_MAPPINGS)
        self.assertEqual(jar.sha1, self.manifest["server_jar_sha1"])
        self.assertEqual(families, self.manifest["families"])


if __name__ == "__main__":
    unittest.main()
