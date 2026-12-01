#!/usr/bin/env python3
"""Unit tests for tools/mod_tier_classifier.py and tools/jlink_minimal_jre.py."""

from __future__ import annotations

import io
import json
from pathlib import Path
import struct
import sys
import tempfile
import unittest
import zipfile

ROOT = Path(__file__).resolve().parents[1]
TOOLS_DIR = ROOT / "tools"
if str(TOOLS_DIR) not in sys.path:
    sys.path.insert(0, str(TOOLS_DIR))

import jlink_minimal_jre
import mod_tier_classifier


class _ClassBuilder:
    """Minimal clean-room JVMS §4 `.class` synthesizer for tests."""

    def __init__(self, this_class: str, super_class: str = "java/lang/Object", access_flags: int = 0x0021) -> None:
        self.cp: list[bytes] = []
        self.utf8_map: dict[str, int] = {}
        self.class_map: dict[str, int] = {}
        self.nat_map: dict[tuple[str, str], int] = {}
        self.this_idx = self.add_class(this_class)
        self.super_idx = self.add_class(super_class)
        self.access_flags = access_flags
        self.methods: list[tuple[int, int, int, bytes | None, list[str]]] = []
        self.class_annotations: list[str] = []

    def _push(self, entry: bytes) -> int:
        self.cp.append(entry)
        return len(self.cp)

    def add_utf8(self, text: str) -> int:
        if text in self.utf8_map:
            return self.utf8_map[text]
        raw = text.encode("utf-8")
        idx = self._push(struct.pack(">BH", 1, len(raw)) + raw)
        self.utf8_map[text] = idx
        return idx

    def add_class(self, name: str) -> int:
        if name in self.class_map:
            return self.class_map[name]
        u = self.add_utf8(name)
        idx = self._push(struct.pack(">BH", 7, u))
        self.class_map[name] = idx
        return idx

    def add_nat(self, name: str, desc: str) -> int:
        key = (name, desc)
        if key in self.nat_map:
            return self.nat_map[key]
        n_idx = self.add_utf8(name)
        d_idx = self.add_utf8(desc)
        idx = self._push(struct.pack(">BHH", 12, n_idx, d_idx))
        self.nat_map[key] = idx
        return idx

    def add_methodref(self, owner: str, name: str, desc: str) -> int:
        c = self.add_class(owner)
        nat = self.add_nat(name, desc)
        return self._push(struct.pack(">BHH", 10, c, nat))

    def add_fieldref(self, owner: str, name: str, desc: str) -> int:
        c = self.add_class(owner)
        nat = self.add_nat(name, desc)
        return self._push(struct.pack(">BHH", 9, c, nat))

    def add_method(
        self,
        name: str,
        desc: str,
        code: bytes | None,
        access_flags: int = 0x0001,
        annotations: list[str] | None = None,
    ) -> None:
        self.methods.append((access_flags, self.add_utf8(name), self.add_utf8(desc), code, annotations or []))

    def _encode_annotations_attr(self, annos: list[str]) -> bytes:
        attr_name = self.add_utf8("RuntimeVisibleAnnotations")
        body = struct.pack(">H", len(annos))
        for desc in annos:
            body += struct.pack(">HH", self.add_utf8(desc), 0)
        return struct.pack(">HI", attr_name, len(body)) + body

    def build(self) -> bytes:
        code_attr_name = self.add_utf8("Code") if any(m[3] is not None for m in self.methods) else 0
        encoded_methods: list[bytes] = []
        for flags, name_idx, desc_idx, code, annos in self.methods:
            attrs: list[bytes] = []
            if code is not None:
                code_body = struct.pack(">HHI", 4, 4, len(code)) + code + struct.pack(">HH", 0, 0)
                attrs.append(struct.pack(">HI", code_attr_name, len(code_body)) + code_body)
            if annos:
                attrs.append(self._encode_annotations_attr(annos))
            encoded_methods.append(
                struct.pack(">HHHH", flags, name_idx, desc_idx, len(attrs)) + b"".join(attrs)
            )

        class_attrs: list[bytes] = []
        if self.class_annotations:
            class_attrs.append(self._encode_annotations_attr(self.class_annotations))

        buf = io.BytesIO()
        buf.write(struct.pack(">IHHH", 0xCAFEBABE, 0, 65, len(self.cp) + 1))
        for entry in self.cp:
            buf.write(entry)
        buf.write(struct.pack(">HHHH", self.access_flags, self.this_idx, self.super_idx, 0))
        buf.write(struct.pack(">H", 0))  # fields_count
        buf.write(struct.pack(">H", len(encoded_methods)))
        for m in encoded_methods:
            buf.write(m)
        buf.write(struct.pack(">H", len(class_attrs)))
        for a in class_attrs:
            buf.write(a)
        return buf.getvalue()


def _write_jar(path: Path, entries: dict[str, bytes]) -> None:
    with zipfile.ZipFile(path, "w") as zf:
        for name, data in entries.items():
            zf.writestr(name, data)


class ModTierClassifierTest(unittest.TestCase):
    def test_pure_datapack_jar_needs_zero_jvm(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            jar = Path(td) / "pure_data.jar"
            _write_jar(
                jar,
                {
                    "META-INF/neoforge.mods.toml": b'modLoader="lowcodefml"\n',
                    "data/example/recipes/soup.json": b'{"type":"minecraft:crafting_shapeless"}',
                },
            )
            rep = mod_tier_classifier.classify_jar(jar, mod_tier_classifier.load_shim_surface(mod_tier_classifier.DEFAULT_SURFACE))
            self.assertFalse(rep["needs_jvm"])
            self.assertEqual(rep["total_classes"], 0)
            self.assertEqual(rep["jvm_avoidance_percent"], 100.0)
            self.assertEqual(rep["jlink_modules"], [])

    def test_tier2_arithmetic_mod_field_and_arena_value_object_avoid_jvm(self) -> None:
        # Mod method reads its own field, calls LivingEntity.getHealth(), and allocates new BlockPos(0, 64, 0)
        cb = _ClassBuilder("com/example/SafeHandler")
        own_field = cb.add_fieldref("com/example/SafeHandler", "cooldown", "I")
        get_health = cb.add_methodref("net/minecraft/world/entity/LivingEntity", "getHealth", "()F")
        block_pos_cls = cb.add_class("net/minecraft/core/BlockPos")
        block_pos_init = cb.add_methodref("net/minecraft/core/BlockPos", "<init>", "(III)V")
        code = (
            b"\x2a"  # aload_0
            + struct.pack(">BH", 0xb4, own_field)  # getfield cooldown
            + b"\x04\x60"  # iconst_1; iadd
            + b"\x2a\x5f"  # aload_0; swap
            + struct.pack(">BH", 0xb5, own_field)  # putfield cooldown
            + b"\x2b"  # aload_1
            + struct.pack(">BH", 0xb6, get_health)  # invokevirtual getHealth
            + b"\x57"  # pop
            + struct.pack(">BH", 0xbb, block_pos_cls)  # new BlockPos
            + b"\x59\x03\x10\x40\x03"  # dup; iconst_0; bipush 64; iconst_0
            + struct.pack(">BH", 0xb7, block_pos_init)  # invokespecial BlockPos.<init>
            + b"\xb0"  # areturn
        )
        cb.add_method("computePos", "(Lnet/minecraft/world/entity/LivingEntity;)Lnet/minecraft/core/BlockPos;", code)

        with tempfile.TemporaryDirectory() as td:
            jar = Path(td) / "tier2_mod.jar"
            _write_jar(jar, {"com/example/SafeHandler.class": cb.build()})
            rep = mod_tier_classifier.classify_jar(jar, mod_tier_classifier.load_shim_surface(mod_tier_classifier.DEFAULT_SURFACE))
            self.assertFalse(rep["needs_jvm"])
            self.assertEqual(rep["tier2_subset_wasm"], 1)
            self.assertEqual(rep["tier2_arena_value_objects_promoted"], 1)
            self.assertEqual(rep["tier3_lazy_jvm"], 0)
            self.assertEqual(rep["jvm_avoidance_percent"], 100.0)

    def test_tier3_reflection_logging_and_shim_diff(self) -> None:
        cb = _ClassBuilder("com/example/DynamicBossMod")
        reflect_invoke = cb.add_methodref("java/lang/reflect/Method", "invoke", "(Ljava/lang/Object;[Ljava/lang/Object;)Ljava/lang/Object;")
        logger_info = cb.add_methodref("java/util/logging/Logger", "info", "(Ljava/lang/String;)V")
        boss_call = cb.add_methodref("net/minecraft/world/entity/boss/CustomBoss", "castSpell", "()V")
        covered_call = cb.add_methodref("net/minecraft/core/BlockPos", "getX", "()I")
        code = (
            b"\x2a\x01\x01"
            + struct.pack(">BH", 0xb6, reflect_invoke)
            + b"\x57\x01\x01"
            + struct.pack(">BH", 0xb6, logger_info)
            + b"\x01"
            + struct.pack(">BH", 0xb6, boss_call)
            + b"\x01"
            + struct.pack(">BH", 0xb6, covered_call)
            + b"\x57\xb1"
        )
        cb.add_method("tickBoss", "()V", code)

        with tempfile.TemporaryDirectory() as td:
            jar = Path(td) / "tier3_boss.jar"
            _write_jar(jar, {"com/example/DynamicBossMod.class": cb.build()})
            surface = mod_tier_classifier.load_shim_surface(mod_tier_classifier.DEFAULT_SURFACE)
            rep = mod_tier_classifier.classify_jar(jar, surface)
            self.assertTrue(rep["needs_jvm"])
            self.assertEqual(rep["tier3_lazy_jvm"], 1)
            self.assertEqual(rep["jlink_modules"], ["java.base", "java.logging"])
            blockers = dict(rep["top_blockers"])
            self.assertIn("reflection", blockers)
            self.assertEqual(rep["shim_surface_diff"]["covered_symbol_refs"], 1)
            self.assertEqual(rep["shim_surface_diff"]["missing_symbol_refs"], 1)
            missing_names = [k for k, _ in rep["shim_surface_diff"]["top_missing_symbols"]]
            self.assertIn("net/minecraft/world/entity/boss/CustomBoss.castSpell()V", missing_names)

    def test_malformed_class_fails_closed(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            jar = Path(td) / "broken.jar"
            _write_jar(jar, {"com/example/Corrupt.class": b"\xde\xad\xbe\xef\x00\x01"})
            rep = mod_tier_classifier.classify_jar(jar)
            self.assertTrue(rep["needs_jvm"])
            self.assertEqual(len(rep["parse_errors"]), 1)
            self.assertEqual(rep["tier3_lazy_jvm"], 1)

    def test_jlink_plan_dry_run_and_invalid_module_rejection(self) -> None:
        plan = jlink_minimal_jre.build_runtime_plan(
            modules=["java.logging", "java.base"],
            output_dir=Path("/data/tmp/test-min-jre"),
            cds_archive=Path("/data/tmp/test-appcds.jsa"),
            idle_reap_seconds=180,
        )
        self.assertTrue(plan["needs_jvm"])
        self.assertEqual(plan["modules"], ["java.base", "java.logging"])
        self.assertIn("--strip-debug", plan["jlink_command"])
        self.assertIn("java.base,java.logging", plan["jlink_command"])
        self.assertIn("-XX:SharedArchiveFile=/data/tmp/test-appcds.jsa", plan["runtime_jvm_flags"])
        self.assertEqual(plan["lazy_lifecycle_policy"]["snapshot_resume"], "appcds")
        self.assertEqual(plan["lazy_lifecycle_policy"]["idle_reap_seconds"], 180)

        with self.assertRaises(ValueError):
            jlink_minimal_jre.validate_modules(["java.base;rm -rf /"])
        with self.assertRaises(ValueError):
            jlink_minimal_jre.validate_modules(["unknown.evil.module"])


if __name__ == "__main__":
    unittest.main()
