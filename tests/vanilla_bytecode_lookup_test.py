#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Offline guards for ``tools/vanilla_bytecode_lookup.py``.

Every input is synthesized here: Mojang-format mapping text, real classfile
bytes assembled by hand, and javap output shapes copied from the disassembly
form ``javap -c -p`` prints. No jar, no JDK in the passing path, no network.
The one Java-dependent path (``--method``) is pinned only at its fail-closed
edge, by running the CLI with an empty ``PATH``.
"""

import ast
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
import zipfile

ROOT = Path(__file__).resolve().parent.parent
TOOL = ROOT / "tools" / "vanilla_bytecode_lookup.py"
sys.path.insert(0, str(ROOT / "tools"))
import vanilla_bytecode_lookup as lookup  # noqa: E402

ACC_PUBLIC, ACC_PRIVATE, ACC_STATIC = 0x0001, 0x0002, 0x0008
ACC_ABSTRACT, ACC_INTERFACE = 0x0400, 0x0200
ACC_PUBLIC_ABSTRACT = ACC_PUBLIC | ACC_ABSTRACT

MAPPINGS = """\
# synthetic Mojang mappings: same shape as the official server.txt
com.example.Base -> a:
# {"fileName":"Base.java","id":"sourceFile"}
    int counter -> c
    1:2:void <init>() -> <init>
    10:14:void update() -> u
    20:22:void spawn(com.example.Sheep[]) -> h
com.example.Middle -> b:
# {"fileName":"Middle.java","id":"sourceFile"}
    3:4:void update() -> u
com.example.Leaf -> c:
    5:6:void update() -> u
com.example.Other -> d:
    7:8:void update() -> u
com.example.Tick -> q:
    1:1:void tick() -> t
com.example.Ticker -> e:
    9:10:void tick() -> t
com.example.Sheep -> f:
    com.example.Dye wool -> g
    int[] colors -> s
    java.lang.String[] names -> n
    void <init>() -> <init>
    30:40:com.example.Dye getRandomColor(com.example.Random) -> a
    41:42:int getColor() -> b
    43:44:int getColor(int) -> b
com.example.animal.Sheep -> z:
    45:46:void shear() -> a
com.example.Dye -> k:
com.example.Random -> r:
    long nextInt(int) -> c
"""

CLASSES = {
    # internal name: (super, interfaces, flags, methods, fields)
    "a": (None, (), ACC_PUBLIC,
          [("<init>", "()V", ACC_PUBLIC), ("u", "()V", ACC_PUBLIC),
           ("h", "([Lf;)V", ACC_PUBLIC)],
          [("c", "I", ACC_PRIVATE)]),
    "b": ("a", (), ACC_PUBLIC_ABSTRACT, [("u", "()V", ACC_PUBLIC)], []),
    "c": ("b", (), ACC_PUBLIC, [("u", "()V", ACC_PUBLIC)], []),
    "d": ("a", (), ACC_PUBLIC, [("u", "()V", ACC_PUBLIC)], []),
    "q": (None, (), ACC_PUBLIC | ACC_INTERFACE | ACC_ABSTRACT,
          [("t", "()V", ACC_PUBLIC_ABSTRACT)], []),
    "e": ("a", ("q",), ACC_PUBLIC, [("t", "()V", ACC_PUBLIC)], []),
    "f": (None, (), ACC_PUBLIC,
          [("<init>", "()V", ACC_PUBLIC), ("a", "(Lr;)Lk;", ACC_PUBLIC),
           ("b", "()I", ACC_PUBLIC), ("b", "(I)I", ACC_PUBLIC)],
          [("g", "Lk;", ACC_PRIVATE), ("s", "[I", ACC_PRIVATE),
           ("n", "[Ljava/lang/String;", ACC_PRIVATE)]),
    "z": (None, (), ACC_PUBLIC, [("a", "()V", ACC_PUBLIC)], []),
    "k": (None, (), ACC_PUBLIC, [], []),
    "r": (None, (), ACC_PUBLIC, [("c", "(I)J", ACC_PUBLIC)], []),
}


# ---------------------------------------------------------------------------
# Synthesized classfile bytes: a constant pool plus the header tables the tool
# reads (flags, this, super, interfaces, fields, methods).
# ---------------------------------------------------------------------------


def u1(value):
    return bytes([value])


def u2(value):
    return struct.pack(">H", value)


class Pool:
    def __init__(self):
        self.entries = []
        self.index = {}

    def _add(self, key, payload):
        found = self.index.get(key)
        if found is not None:
            return found
        self.entries.append(payload)
        self.index[key] = len(self.entries)
        return self.index[key]

    def utf8(self, text):
        encoded = text.encode()
        return self._add(("u", text), u1(1) + u2(len(encoded)) + encoded)

    def klass(self, internal):
        return self._add(("c", internal), u1(7) + u2(self.utf8(internal)))


def build_class(internal, super_name=None, interfaces=(), methods=(), fields=(),
                flags=ACC_PUBLIC):
    pool = Pool()
    this_index = pool.klass(internal)
    super_index = pool.klass(super_name) if super_name else 0
    interface_indexes = [pool.klass(item) for item in interfaces]
    field_bytes = b"".join(
        u2(member_flags) + u2(pool.utf8(name)) + u2(pool.utf8(descriptor)) + u2(0)
        for name, descriptor, member_flags in fields)
    method_bytes = b"".join(
        u2(member_flags) + u2(pool.utf8(name)) + u2(pool.utf8(descriptor)) + u2(0)
        for name, descriptor, member_flags in methods)
    return (b"\xca\xfe\xba\xbe" + u2(0) + u2(52) + u2(len(pool.entries) + 1)
            + b"".join(pool.entries)
            + u2(flags) + u2(this_index) + u2(super_index)
            + u2(len(interface_indexes)) + b"".join(u2(item) for item in interface_indexes)
            + u2(len(fields)) + field_bytes
            + u2(len(methods)) + method_bytes
            + u2(0))


def write_jar(path, classes):
    with zipfile.ZipFile(path, "w") as archive:
        for internal, (super_name, interfaces, flags, methods, fields) in classes.items():
            archive.writestr(internal + ".class",
                             build_class(internal, super_name, interfaces, methods,
                                         fields, flags))
    return path


def write_bundle(path, inner):
    """The Mojang bundler: the server jar one level down under META-INF/versions."""
    with zipfile.ZipFile(path, "w") as archive:
        archive.writestr(lookup.NESTED_MEMBER, inner.read_bytes())
    return path


class StubJar:
    """``MemberNames`` only asks the jar for a class's parents."""

    def __init__(self, parents=None):
        self._parents = parents or {}

    def parents(self, internal):
        return self._parents.get(internal, ())


class Fixture(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls._tmp = tempfile.TemporaryDirectory(prefix="vanilla-bytecode-test-")
        cls.dir = Path(cls._tmp.name)
        cls.mappings_path = cls.dir / "server.txt"
        cls.mappings_path.write_text(MAPPINGS)
        cls.jar_path = write_jar(cls.dir / "server-1.21.1.jar", CLASSES)
        cls.bundle_path = write_bundle(cls.dir / "server.jar", cls.jar_path)
        cls.mappings = lookup.ProguardMap(cls.mappings_path)
        cls.jar = lookup.VanillaJar(cls.jar_path)

    @classmethod
    def tearDownClass(cls):
        cls._tmp.cleanup()

    # -- CLI helper --------------------------------------------------------

    def cli(self, *arguments, env=None, cwd=None):
        return subprocess.run([sys.executable, str(TOOL), *map(str, arguments)],
                              capture_output=True, text=True, timeout=120,
                              env=env, cwd=cwd)

    def cli_ok(self, *arguments):
        result = self.cli("--jar", self.jar_path, "--mappings", self.mappings_path,
                          *arguments)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return result


# ---------------------------------------------------------------------------
# Mojang mappings.
# ---------------------------------------------------------------------------


class MappingTests(Fixture):
    def test_classes_map_both_ways(self):
        self.assertEqual(self.mappings.resolve("com.example.Sheep"), "f")
        self.assertEqual(self.mappings.dotted("f"), "com.example.Sheep")
        self.assertEqual(self.mappings.obf["com.example.Tick"], "q")
        self.assertEqual(self.mappings.classes["q"], "com.example.Tick")

    def test_simple_name_resolves_when_unique(self):
        self.assertEqual(self.mappings.resolve("Base"), "a")
        self.assertEqual(self.mappings.resolve("com.example.Base"), "a")
        self.assertEqual(self.mappings.resolve("Ticker"), "e")

    def test_ambiguous_simple_name_lists_candidates(self):
        with self.assertRaises(lookup.InputError) as raised:
            self.mappings.resolve("Sheep")
        message = str(raised.exception)
        self.assertIn("ambiguous", message)
        self.assertIn("com.example.Sheep", message)
        self.assertIn("com.example.animal.Sheep", message)

    def test_unknown_class_fails_closed(self):
        with self.assertRaises(lookup.InputError):
            self.mappings.resolve("NotAClass")

    def test_overloaded_methods_are_descriptor_keyed(self):
        self.assertEqual(self.mappings.methods_named("f", "getColor"),
                         [("b", "()I"), ("b", "(I)I")])
        self.assertEqual(self.mappings.method_name("f", "b", "()I"), "getColor")
        self.assertEqual(self.mappings.method_name("f", "b", "(I)I"), "getColor")
        self.assertEqual(self.mappings.method_name("f", "a", "(Lr;)Lk;"),
                         "getRandomColor")
        self.assertEqual(self.mappings.methods_named("f", "noSuchMethod"), [])

    def test_fields_are_descriptor_keyed(self):
        self.assertEqual(self.mappings.field_name("f", "g", "Lk;"), "wool")
        self.assertEqual(self.mappings.field_name("f", "s", "[I"), "colors")
        self.assertEqual(self.mappings.field_name("f", "n", "[Ljava/lang/String;"),
                         "names")
        # A descriptor that does not match falls back to the declared name.
        self.assertEqual(self.mappings.field_name("f", "g", "[I"), "wool")
        self.assertEqual(self.mappings.field_name("f", "zz", "[I"), "zz")

    def test_fields_typed_from_the_mapping_line(self):
        self.assertEqual(self.mappings.field_types["f"]["s"], "int[]")
        self.assertEqual(self.mappings.field_types["f"]["n"], "java.lang.String[]")
        self.assertEqual(self.mappings.field_types["a"]["c"], "int")

    def test_search_is_case_insensitive_and_capped(self):
        found, truncated = self.mappings.search("sheep", 50)
        self.assertFalse(truncated)
        self.assertEqual(found["classes"], ["com.example.Sheep",
                                            "com.example.animal.Sheep"])
        capped, cut = self.mappings.search("e", 2)
        self.assertTrue(cut)
        self.assertEqual(sum(len(capped[key]) for key in capped), 2)

    def test_bad_pattern_is_invalid_input(self):
        with self.assertRaises(lookup.InputError):
            self.mappings.search("unclosed(", 10)

    def test_missing_mappings_file_is_invalid_input(self):
        with self.assertRaises(lookup.InputError):
            lookup.ProguardMap(self.dir / "absent.txt")


# ---------------------------------------------------------------------------
# javap shape: member splitting, signature recovery, deobfuscation.
# ---------------------------------------------------------------------------

JAVAP = """\
Compiled from "SourceFile"
public class f extends java/lang/Object {
  private com.example.Dye g;

  private int[] s;

  private java.lang.String[] n;

  public f();

  public static int a(r);

  public int b();

  public int b(int);
}
"""

BODY = """\
    Code:
         0: aload_0
         1: getstatic     #57                 // Field k.a:Lk;
         4: putfield      #61                 // Field g:Lk;
         7: iconst_1
         8: newarray       int
        10: putstatic     #63                 // Field f.s:[I
        13: ldc           #64                 // String hello
        15: bipush        42
        17: invokestatic  #66                 // Method r.c:(I)J
        20: invokestatic  #68                 // Method a.e:()V
        23: invokeinterface #70,  2           // InterfaceMethod q.t:()V
        28: invokedynamic #72,  0             // InvokeDynamic #0:test:()Z
        33: checkcast     #74                 // class [Lk;
        36: checkcast     #76                 // class java/lang/String
        39: invokespecial #78                 // Method f."<init>":()V
        42: invokestatic  #80                 // Method e.u:()V
        45: invokestatic  #82                 // Method f.h:([Lf;)V
        48: return
"""


class AnnotationTests(Fixture):
    def setUp(self):
        self.names = lookup.MemberNames(self.jar, self.mappings)

    def annotate(self, line):
        return lookup.annotate_line(line, self.names, "f")

    def test_class_member_block_split(self):
        preamble, blocks = lookup.split_blocks(JAVAP)
        self.assertTrue(any("Compiled from" in line for line in preamble))
        headers = [block["header"].strip() for block in blocks]
        self.assertEqual(headers, ["private com.example.Dye g;", "private int[] s;",
                                   "private java.lang.String[] n;", "public f();",
                                   "public static int a(r);", "public int b();",
                                   "public int b(int);"])

    def test_signature_recovered_from_javap_headers(self):
        cases = {
            "  public static int a(r);": ("a", "(Lr;)I"),
            "  public f();": ("<init>", "()V"),
            "  static {};": ("<clinit>", "()V"),
            "  public static cti a(ayw);": ("a", "(Layw;)Lcti;"),
            "  public cga(bsx<? extends cga>, dcw);": ("<init>", "(Lbsx;Ldcw;)V"),
            # A type variable keeps its printed token; `method_keys` replaces the
            # descriptor with the classfile's when the blocks pair up.
            "  public static <T extends java.lang.Object> T a(java.util.List<T>);":
                ("a", "(Ljava/util/List;)LT;"),
            "  public static java.util.Map<cti, dcv> a(cti, int[]);":
                ("a", "(Lcti;[I)Ljava/util/Map;"),
            "  public static void a(java.lang.String...);": ("a", "([Ljava/lang/String;)V"),
        }
        for header, expected in cases.items():
            self.assertEqual(lookup.declaration_key(header, "cga"), expected, header)

    def test_field_annotation_keeps_the_descriptor(self):
        line = "         4: putfield      #61                 // Field g:Lk;"
        self.assertEqual(
            self.annotate(line),
            line + " /* Sheep.wool : Dye */")

    def test_same_class_method_and_constructor(self):
        line = "        39: invokespecial #78                 // Method f.\"<init>\":()V"
        self.assertEqual(self.annotate(line), line + " /* Sheep.<init>() -> void */")

    def test_cross_class_method_uses_the_mapping(self):
        line = "        17: invokestatic  #66                 // Method r.c:(I)J"
        self.assertEqual(self.annotate(line),
                         line + " /* Random.nextInt(int) -> long */")

    def test_interface_method(self):
        line = "        23: invokeinterface #70,  2           // InterfaceMethod q.t:()V"
        self.assertEqual(self.annotate(line), line + " /* Tick.tick() -> void */")

    def test_inherited_member_is_named_through_the_hierarchy(self):
        # `Ticker` (e) does not declare `update`; `Base` (a) does.
        line = "        42: invokestatic  #80                 // Method e.u:()V"
        self.assertEqual(self.annotate(line), line + " /* Ticker.update() -> void */")

    def test_array_descriptors(self):
        line = "        10: putstatic     #63                 // Field f.s:[I"
        self.assertEqual(self.annotate(line), line + " /* Sheep.colors : int[] */")
        line = "        45: invokestatic  #82                 // Method a.h:([Lf;)V"
        self.assertEqual(self.annotate(line),
                         line + " /* Base.spawn(Sheep[]) -> void */")

    def test_class_references_and_array_classes(self):
        line = "        33: checkcast     #74                 // class [Lk;"
        self.assertEqual(self.annotate(line), line + " /* Dye[] */")
        line = "        36: checkcast     #76                 // class java/lang/String"
        self.assertEqual(self.annotate(line), line + " /* String */")

    def test_non_member_comments_are_left_alone(self):
        for line in ("        13: ldc           #64                 // String hello",
                     "        15: bipush        42",
                     "        28: invokedynamic #72,  0             // InvokeDynamic "
                     "#0:test:()Z"):
            self.assertEqual(self.annotate(line), line)

    def test_whole_body_is_annotated_without_losing_lines(self):
        annotated = lookup.annotate_text(BODY, self.names, "f")
        self.assertEqual(len(annotated.splitlines()), len(BODY.splitlines()))
        self.assertIn("/* Sheep.wool : Dye */", annotated)
        self.assertIn("/* Random.nextInt(int) -> long */", annotated)
        self.assertIn("/* Ticker.update() -> void */", annotated)
        self.assertIn("/* String */", annotated)
        self.assertIn("/* Dye[] */", annotated)
        self.assertNotIn("/* Sheep.wool : Dye */ /*", annotated)

    def test_method_selection_keeps_only_the_requested_overload(self):
        _, blocks = lookup.split_blocks(JAVAP)
        keys = lookup.method_keys(blocks, "f")
        selected = lookup.select_methods(blocks, [("b", "()I")], keys)
        self.assertEqual([block["header"].strip() for block in selected],
                         ["public int b();"])

    def test_method_selection_matches_every_overload(self):
        _, blocks = lookup.split_blocks(JAVAP)
        keys = lookup.method_keys(blocks, "f")
        selected = lookup.select_methods(blocks, [("b", "()I"), ("b", "(I)I")], keys)
        self.assertEqual(len(selected), 2)

    def test_descriptors_come_from_the_classfile_when_aligned(self):
        _, blocks = lookup.split_blocks(JAVAP)
        declared = [("<init>", "()V"), ("a", "(Lr;)Lk;"), ("b", "()I"), ("b", "(I)I")]
        keys = lookup.method_keys(blocks, "f", declared)
        self.assertEqual([keys[id(block)] for block in blocks
                          if id(block) in keys],
                         declared)
        selected = lookup.select_methods(blocks, [("a", "(Lr;)Lk;")], keys)
        self.assertEqual([block["header"].strip() for block in selected],
                         ["public static int a(r);"])

    def test_misaligned_classfile_keeps_the_recovered_descriptors(self):
        _, blocks = lookup.split_blocks(JAVAP)
        recovered = lookup.method_keys(blocks, "f")
        misaligned = lookup.method_keys(blocks, "f", [("a", "(Lr;)Lk;")])
        self.assertEqual(misaligned, recovered)

    def test_unparseable_header_falls_back_to_the_name(self):
        _, blocks = lookup.split_blocks("  public ??? a(<broken;\n    Code:\n")
        selected = lookup.select_methods(blocks, [("a", "()V")])
        self.assertEqual(len(selected), 1)

    def test_unmapped_member_stays_visible_as_obfuscated(self):
        line = "         0: invokestatic  #99                 // Method r.z:(I)J"
        annotated = self.annotate(line)
        self.assertIn("/* Random.z(int) -> long */", annotated)


# ---------------------------------------------------------------------------
# Classfile headers from synthesized bytecode.
# ---------------------------------------------------------------------------


class ClassfileTests(Fixture):
    def test_header_super_and_interfaces(self):
        parsed = self.jar.parse("e")
        self.assertEqual(parsed.super, "a")
        self.assertEqual(parsed.interfaces, ["q"])
        self.assertEqual([name for name, _, _ in parsed.methods], ["t"])
        self.assertEqual([descriptor for _, descriptor, _ in parsed.methods], ["()V"])

    def test_fields_and_flags(self):
        parsed = self.jar.parse("f")
        self.assertEqual([(name, descriptor) for name, descriptor, _ in parsed.fields],
                         [("g", "Lk;"), ("s", "[I"), ("n", "[Ljava/lang/String;")])
        self.assertFalse(parsed.abstract)
        self.assertFalse(parsed.interface)
        self.assertEqual(parsed.flags_text(), ["public"])

    def test_interface_flags(self):
        parsed = self.jar.parse("q")
        self.assertTrue(parsed.interface)
        self.assertTrue(parsed.abstract)
        self.assertEqual(parsed.super, None)

    def test_overloaded_descriptors_survive_the_jar(self):
        parsed = self.jar.parse("f")
        self.assertEqual([descriptor for name, descriptor, _ in parsed.methods
                          if name == "b"], ["()I", "(I)I"])

    def test_lazy_parents_and_hierarchy_order(self):
        self.assertEqual(self.jar.parents("c"), ("b",))
        self.assertEqual(self.jar.parents("e"), ("a", "q"))
        hierarchy = lookup.MemberNames(self.jar, self.mappings).hierarchy("e")
        self.assertEqual(hierarchy, ["e", "a", "q"])

    def test_missing_class_fails_closed(self):
        with self.assertRaises(lookup.InputError):
            self.jar.parse("nosuchclass")

    def test_bundler_is_unwrapped(self):
        bundled = lookup.VanillaJar(self.bundle_path)
        self.assertEqual(bundled.parse("a").internal, "a")
        self.assertNotEqual(bundled.javap_path(), self.bundle_path)


# ---------------------------------------------------------------------------
# Hierarchy queries: subclasses / implementors / overrides.
# ---------------------------------------------------------------------------


class HierarchyTests(Fixture):
    def test_concrete_subclasses_only_by_default(self):
        internal, found = lookup.subclasses(self.jar, self.mappings, "Base")
        self.assertEqual(internal, "a")
        self.assertEqual(found, ["com.example.Leaf", "com.example.Other",
                                 "com.example.Ticker"])

    def test_abstract_subclasses_with_all(self):
        _, found = lookup.subclasses(self.jar, self.mappings, "Base",
                                     include_abstract=True)
        self.assertEqual(found, ["com.example.Leaf", "com.example.Middle",
                                 "com.example.Other", "com.example.Ticker"])

    def test_implementors_of_an_interface(self):
        internal, found = lookup.implementors(self.jar, self.mappings, "Tick")
        self.assertEqual(internal, "q")
        self.assertEqual(found, ["com.example.Ticker"])

    def test_implementors_rejects_a_class(self):
        with self.assertRaises(lookup.InputError):
            lookup.implementors(self.jar, self.mappings, "Base")

    def test_overrides_are_declared_and_concrete_only(self):
        report = lookup.overrides(self.jar, self.mappings, "Base.update")
        # `Ticker` inherits `update` without declaring it: not an override.
        self.assertEqual([entry["class"] for entry in report["overrides"]],
                         ["com.example.Leaf", "com.example.Other"])
        self.assertEqual(report["overrides"][0]["signature"], "() -> void")

    def test_overrides_with_abstract_included(self):
        report = lookup.overrides(self.jar, self.mappings, "Base.update",
                                  include_abstract=True)
        self.assertEqual([entry["class"] for entry in report["overrides"]],
                         ["com.example.Leaf", "com.example.Middle",
                          "com.example.Other"])

    def test_class_report_carries_both_names(self):
        report = lookup.class_report(self.jar, self.mappings, "Leaf")
        self.assertEqual(report["class"], "com.example.Leaf")
        self.assertEqual(report["obf"], "c")
        self.assertEqual(report["super"], "com.example.Middle")
        self.assertEqual([method["name"] for method in report["methods"]], ["update"])
        self.assertTrue(all(method["mapped"] for method in report["methods"]))


# ---------------------------------------------------------------------------
# CLI contract.
# ---------------------------------------------------------------------------


class CliTests(Fixture):
    def test_class_mode_text(self):
        result = self.cli_ok("--class", "Leaf")
        self.assertIn("com.example.Leaf -> c", result.stdout)
        self.assertIn("super:      com.example.Middle", result.stdout)
        self.assertIn("update", result.stdout)
        self.assertIn("interfaces: -", result.stdout)
        self.assertIn("sha1", result.stderr)

    def test_class_mode_json(self):
        result = self.cli_ok("--class", "Leaf", "--json")
        payload = json.loads(result.stdout)
        self.assertEqual(payload["class"], "com.example.Leaf")
        self.assertEqual(payload["obf"], "c")
        self.assertEqual(payload["interfaces"], [])
        self.assertEqual(payload["methods"][0]["obf"], "u")

    def test_class_mode_works_through_the_bundler(self):
        result = self.cli("--jar", self.bundle_path, "--mappings", self.mappings_path,
                          "--class", "Ticker")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("com.example.Ticker -> e", result.stdout)
        self.assertIn("com.example.Tick (q)", result.stdout)

    def test_subclasses_and_json(self):
        result = self.cli_ok("--subclasses", "Base", "--json")
        payload = json.loads(result.stdout)
        self.assertEqual(payload["class"], "com.example.Base")
        self.assertEqual(payload["subclasses"],
                         ["com.example.Leaf", "com.example.Other",
                          "com.example.Ticker"])
        text = self.cli_ok("--subclasses", "Base")
        self.assertIn("subclasses of com.example.Base (3):", text.stdout)

    def test_implementors_mode(self):
        result = self.cli_ok("--implementors", "Tick")
        self.assertIn("implementors of com.example.Tick (1):", result.stdout)
        self.assertIn("com.example.Ticker", result.stdout)

    def test_overrides_mode(self):
        result = self.cli_ok("--overrides", "Base.update")
        self.assertIn("overrides of com.example.Base.update (2):", result.stdout)
        self.assertIn("com.example.Leaf.update() -> void", result.stdout)

    def test_search_reports_mapped_signatures(self):
        result = self.cli_ok("--search", "getrandomcolor")
        self.assertIn("Sheep.getRandomColor(Random)", result.stdout)
        self.assertIn("-> Dye", result.stdout)

    def test_search_without_matches_exits_one(self):
        result = self.cli("--jar", self.jar_path, "--mappings", self.mappings_path,
                          "--search", "definitelynotpresent")
        self.assertEqual(result.returncode, 1)
        self.assertIn("no Mojang class", result.stdout)

    def test_empty_hierarchy_exits_one(self):
        result = self.cli("--jar", self.jar_path, "--mappings", self.mappings_path,
                          "--subclasses", "Leaf")
        self.assertEqual(result.returncode, 1)

    # -- fail closed -------------------------------------------------------

    def test_missing_mappings_exits_two(self):
        result = self.cli("--jar", self.jar_path, "--mappings",
                          self.dir / "absent.txt", "--class", "Base")
        self.assertEqual(result.returncode, 2)
        self.assertIn("mappings", result.stderr)

    def test_missing_jar_exits_two(self):
        result = self.cli("--jar", self.dir / "absent.jar", "--mappings",
                          self.mappings_path, "--class", "Base")
        self.assertEqual(result.returncode, 2)
        self.assertIn("jar", result.stderr)

    def test_unknown_class_exits_two(self):
        result = self.cli("--jar", self.jar_path, "--mappings", self.mappings_path,
                          "--class", "Nope")
        self.assertEqual(result.returncode, 2)
        self.assertIn("not in", result.stderr)

    def test_ambiguous_class_exits_two(self):
        result = self.cli("--jar", self.jar_path, "--mappings", self.mappings_path,
                          "--class", "Sheep")
        self.assertEqual(result.returncode, 2)
        self.assertIn("ambiguous", result.stderr)
        self.assertIn("com.example.animal.Sheep", result.stderr)

    def test_unknown_method_exits_two(self):
        result = self.cli("--jar", self.jar_path, "--mappings", self.mappings_path,
                          "--method", "com.example.Sheep.noSuchMethod")
        self.assertEqual(result.returncode, 2)
        self.assertIn("no method", result.stderr)

    def test_malformed_method_spec_exits_two(self):
        result = self.cli("--jar", self.jar_path, "--mappings", self.mappings_path,
                          "--method", "Sheep")
        self.assertEqual(result.returncode, 2)
        self.assertIn("CLASS.METHOD", result.stderr)

    def test_missing_javap_exits_two(self):
        env = dict(os.environ)
        env["PATH"] = str(self.dir / "empty-path")
        result = self.cli("--jar", self.jar_path, "--mappings", self.mappings_path,
                          "--method", "com.example.Sheep.getRandomColor", env=env)
        self.assertEqual(result.returncode, 2)
        self.assertIn("javap", result.stderr)


class SourceTests(unittest.TestCase):
    def test_tool_lists_no_vanilla_class_names(self):
        """Names must come from the mappings, never from a literal table in the tool."""
        tree = ast.parse(TOOL.read_text())
        docstrings = set()
        defined = (ast.Module, ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef)
        for node in ast.walk(tree):
            if not isinstance(node, defined):
                continue
            body = node.body
            if body and isinstance(body[0], ast.Expr) \
                    and isinstance(body[0].value, ast.Constant) \
                    and isinstance(body[0].value.value, str):
                docstrings.add(id(body[0].value))
        literals = [node.value for node in ast.walk(tree)
                    if isinstance(node, ast.Constant) and isinstance(node.value, str)
                    and id(node) not in docstrings]
        offenders = [value for value in literals
                     if "net.minecraft." in value or "net/minecraft/" in value]
        self.assertEqual(offenders, [])


if __name__ == "__main__":
    unittest.main()
