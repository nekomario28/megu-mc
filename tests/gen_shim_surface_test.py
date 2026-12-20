#!/usr/bin/env python3
"""Deterministic, no-data tests for tools/gen_shim_surface.py and tools/gen_neoforge_shims.py."""

from __future__ import annotations

import json
import struct
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import gen_neoforge_shims  # noqa: E402
import gen_shim_surface  # noqa: E402
import mod_tier_classifier  # noqa: E402


def _u16(v: int) -> bytes:
    return struct.pack(">H", v)


def _u32(v: int) -> bytes:
    return struct.pack(">I", v)


def build_minimal_class(
    internal_name: str,
    super_name: str = "java/lang/Object",
    interfaces: list[str] | None = None,
    access_flags: int = 0x0021,
    fields: list[tuple[int, str, str]] | None = None,
    methods: list[tuple[int, str, str]] | None = None,
    client_only_annotation: bool = False,
    record_components: list[tuple[str, str]] | None = None,
) -> bytes:
    """Assemble a valid JVMS §4 class buffer for synthetic extractor tests."""
    interfaces = interfaces or []
    fields = fields or []
    methods = methods or []
    record_components = record_components or []

    cp: list[bytes] = []
    utf8_cache: dict[str, int] = {}
    cls_cache: dict[str, int] = {}

    def add_utf8(s: str) -> int:
        if s in utf8_cache:
            return utf8_cache[s]
        b = s.encode("utf-8")
        cp.append(b"\x01" + _u16(len(b)) + b)
        utf8_cache[s] = len(cp)
        return len(cp)

    def add_class(name: str) -> int:
        if name in cls_cache:
            return cls_cache[name]
        u = add_utf8(name)
        cp.append(b"\x07" + _u16(u))
        cls_cache[name] = len(cp)
        return len(cp)

    this_idx = add_class(internal_name)
    super_idx = add_class(super_name)
    iface_idxs = [add_class(i) for i in interfaces]

    field_rows = [(fl, add_utf8(nm), add_utf8(ds)) for fl, nm, ds in fields]
    method_rows = [(fl, add_utf8(nm), add_utf8(ds)) for fl, nm, ds in methods]

    class_attrs: list[tuple[int, bytes]] = []
    if record_components:
        rec_name = add_utf8("Record")
        body = bytearray(_u16(len(record_components)))
        for c_name, c_desc in record_components:
            body += _u16(add_utf8(c_name)) + _u16(add_utf8(c_desc)) + _u16(0)
        class_attrs.append((rec_name, bytes(body)))
    if client_only_annotation:
        rva_name = add_utf8("RuntimeVisibleAnnotations")
        ann_desc = add_utf8("Lnet/neoforged/api/distmarker/OnlyIn;")
        val_name = add_utf8("value")
        dist_desc = add_utf8("Lnet/neoforged/api/distmarker/Dist;")
        client_const = add_utf8("CLIENT")
        body = (
            _u16(1)  # num_annotations
            + _u16(ann_desc)
            + _u16(1)  # num_element_value_pairs
            + _u16(val_name)
            + b"e"
            + _u16(dist_desc)
            + _u16(client_const)
        )
        class_attrs.append((rva_name, body))

    out = bytearray()
    out += _u32(0xCAFEBABE) + _u16(0) + _u16(65)
    out += _u16(len(cp) + 1)
    for entry in cp:
        out += entry
    out += _u16(access_flags) + _u16(this_idx) + _u16(super_idx)
    out += _u16(len(iface_idxs))
    for idx in iface_idxs:
        out += _u16(idx)
    out += _u16(len(field_rows))
    for fl, n_idx, d_idx in field_rows:
        out += _u16(fl) + _u16(n_idx) + _u16(d_idx) + _u16(0)
    out += _u16(len(method_rows))
    for fl, n_idx, d_idx in method_rows:
        out += _u16(fl) + _u16(n_idx) + _u16(d_idx) + _u16(0)
    out += _u16(len(class_attrs))
    for a_idx, body in class_attrs:
        out += _u16(a_idx) + _u32(len(body)) + body
    return bytes(out)


class GenShimSurfaceTest(unittest.TestCase):
    def _build_synthetic_inputs(self, tmp: Path) -> tuple[Path, Path, Path, Path]:
        core_path = tmp / "core-surface.json"
        core_path.write_text(
            json.dumps(
                {
                    "schema": "megu-neoforge-s0",
                    "minecraft": "1.21.1",
                    "neoforge": "21.1.172",
                    "classes": {
                        "net/minecraft/world/level/Level": {
                            "methods": ["isClientSide()Z"],
                            "fields": ["isClientSide:Z"],
                        }
                    },
                }
            ),
            encoding="utf-8",
        )

        # Synthetic ProGuard server.txt mapping obfuscated classes -> Mojang names
        mappings_path = tmp / "server.txt"
        mappings_path.write_text(
            "\n".join(
                [
                    "net.minecraft.world.level.Level -> aaa:",
                    "    boolean isClientSide -> a",
                    "    1:5:boolean isClientSide() -> b",
                    "net.minecraft.server.level.ServerLevel -> aab:",
                    "    10:20:int getTickRate() -> c",
                    "net.minecraft.world.SampleEnum -> aac:",
                    "    net.minecraft.world.SampleEnum ALPHA -> a",
                    "    net.minecraft.world.SampleEnum BETA -> b",
                    "net.minecraft.world.PurePairRecord -> aad:",
                    "    int left -> a",
                    "    java.lang.String right -> b",
                    "net.minecraft.world.OpaqueManager -> aae:",
                    "    1:2:void mutateServer() -> d",
                    "net.minecraft.world.ClientOnlyWidget -> aaf:",
                    "    1:2:void render() -> e",
                ]
            )
            + "\n",
            encoding="utf-8",
        )

        vanilla_jar = tmp / "vanilla-server.jar"
        with zipfile.ZipFile(vanilla_jar, "w") as zf:
            zf.writestr(
                "aaa.class",
                build_minimal_class(
                    "aaa",
                    fields=[(0x0001, "a", "Z")],
                    methods=[(0x0001, "b", "()Z")],
                ),
            )
            zf.writestr(
                "aab.class",
                build_minimal_class(
                    "aab",
                    super_name="aaa",
                    methods=[(0x0001, "c", "()I")],
                ),
            )
            zf.writestr(
                "aac.class",
                build_minimal_class(
                    "aac",
                    super_name="java/lang/Enum",
                    access_flags=0x4031,  # PUBLIC | FINAL | SUPER | ENUM
                    fields=[
                        (0x4019, "a", "Laac;"),
                        (0x4019, "b", "Laac;"),
                    ],
                    methods=[(0x0009, "values", "()[Laac;")],
                ),
            )
            zf.writestr(
                "aad.class",
                build_minimal_class(
                    "aad",
                    super_name="java/lang/Record",
                    access_flags=0x0031,
                    fields=[(0x0012, "a", "I"), (0x0012, "b", "Ljava/lang/String;")],
                    methods=[(0x0001, "left", "()I")],
                    record_components=[("a", "I"), ("b", "Ljava/lang/String;")],
                ),
            )
            zf.writestr(
                "aae.class",
                build_minimal_class(
                    "aae",
                    methods=[(0x0001, "d", "()V")],
                ),
            )
            zf.writestr(
                "aaf.class",
                build_minimal_class(
                    "aaf",
                    methods=[(0x0001, "e", "()V")],
                    client_only_annotation=True,
                ),
            )

        tiny_path = tmp / "mappings.tiny"
        tiny_path.write_text(
            "\n".join(
                [
                    "tiny\t2\t0\tofficial\tintermediary",
                    "c\taaa\tnet/minecraft/class_1937",
                    "\tm\t()Z\tb\tmethod_8608",
                    "\tf\tZ\ta\tfield_9236",
                    "c\taab\tnet/minecraft/class_3218",
                    "\tm\t()I\tc\tmethod_99999",
                ]
            )
            + "\n",
            encoding="utf-8",
        )
        return core_path, mappings_path, vanilla_jar, tiny_path

    def test_extraction_backing_tiers_determinism_and_fail_closed(self) -> None:
        with tempfile.TemporaryDirectory(prefix="megu-gen-surface-test-") as raw_tmp:
            tmp = Path(raw_tmp)
            core_path, mappings_path, vanilla_jar, tiny_path = self._build_synthetic_inputs(tmp)

            s1 = gen_shim_surface.build_full_surface(core_path, [], vanilla_jar, mappings_path)
            s2 = gen_shim_surface.build_full_surface(core_path, [], vanilla_jar, mappings_path)
            self.assertEqual(json.dumps(s1, sort_keys=True), json.dumps(s2, sort_keys=True))
            self.assertEqual(s1["schema"], "megu-neoforge-generated-v1")

            classes = s1["classes"]
            # Client-only @OnlyIn(Dist.CLIENT) class is excluded
            self.assertNotIn("net/minecraft/world/ClientOnlyWidget", classes)

            # 1. backed_core
            self.assertEqual(classes["net/minecraft/world/level/Level"]["backing"], "backed_core")

            # 2. generated_delegating with remapped super
            srv_lvl = classes["net/minecraft/server/level/ServerLevel"]
            self.assertEqual(srv_lvl["backing"], "generated_delegating")
            self.assertEqual(srv_lvl["super"], "net/minecraft/world/level/Level")
            self.assertIn("getTickRate()I", srv_lvl["methods"])

            # 3. generated_pure enum & pure record
            enum_cls = classes["net/minecraft/world/SampleEnum"]
            self.assertEqual(enum_cls["backing"], "generated_pure")
            self.assertEqual(enum_cls["enum_constants"], ["ALPHA", "BETA"])
            self.assertIn("values()[Lnet/minecraft/world/SampleEnum;", enum_cls["methods"])

            rec_cls = classes["net/minecraft/world/PurePairRecord"]
            self.assertEqual(rec_cls["backing"], "generated_pure")
            self.assertEqual(rec_cls["kind"], "record")

            # 4. signature_only_unbacked (fail-closed in mod_tier_classifier!)
            unbacked = classes["net/minecraft/world/OpaqueManager"]
            self.assertEqual(unbacked["backing"], "signature_only_unbacked")
            self.assertIn("mutateServer()V", unbacked["methods"])

            surface_file = tmp / "generated-surface.json"
            surface_file.write_text(json.dumps(s1, indent=2), encoding="utf-8")

            # Fail-closed check: mod_tier_classifier excludes signature_only_unbacked by default
            loaded = mod_tier_classifier.load_shim_surface(surface_file)
            self.assertIn("net/minecraft/world/level/Level", loaded)
            self.assertIn("net/minecraft/server/level/ServerLevel", loaded)
            self.assertIn("net/minecraft/world/SampleEnum", loaded)
            self.assertNotIn("net/minecraft/world/OpaqueManager", loaded)

            # Java shim generation: deterministic and does not shadow handwritten classes
            handwritten = tmp / "handwritten"
            (handwritten / "net/minecraft/world").mkdir(parents=True)
            gen_out = tmp / "gen-src"
            m1 = gen_neoforge_shims.generate_shims(
                surface_file, gen_out, handwritten_root=handwritten, cache_dir=tmp / "nocache", deps_file=tmp / "nodeps.json"
            )
            self.assertEqual(m1["counts"]["pure_enums"], 1)
            self.assertEqual(m1["counts"]["pure_records"], 1)
            rec_java = (gen_out / "net/minecraft/world/PurePairRecord.java").read_text(encoding="utf-8")
            self.assertIn("public record PurePairRecord(int left, String right)", rec_java)
            enum_java = (gen_out / "net/minecraft/world/SampleEnum.java").read_text(encoding="utf-8")
            self.assertIn("public enum SampleEnum", enum_java)
            self.assertIn("ALPHA", enum_java)
            self.assertIn("BETA", enum_java)

            # If handwritten defines SampleEnum.java, generator skips it (no collision)
            (handwritten / "net/minecraft/world/SampleEnum.java").write_text("// handwritten", encoding="utf-8")
            m2 = gen_neoforge_shims.generate_shims(
                surface_file, gen_out, handwritten_root=handwritten, cache_dir=tmp / "nocache", deps_file=tmp / "nodeps.json"
            )
            self.assertEqual(m2["counts"]["pure_enums"], 0)
            self.assertEqual(m2["counts"]["skipped_existing"], 1)

            # Fabric Tiny v2 intermediary projection
            fabric_core = tmp / "fabric-core.json"
            fabric_core.write_text(json.dumps({"classes": {}}), encoding="utf-8")
            projector = gen_shim_surface.IntermediaryProjector()
            proguard = gen_shim_surface.ProguardMapper(mappings_path)
            projector.load_tiny(tiny_path, proguard=proguard)
            projected = projector.project_surface(s1, fabric_core)
            self.assertIn("net/minecraft/class_1937", projected["classes"])
            self.assertIn("net/minecraft/class_3218", projected["classes"])
            self.assertEqual(
                projected["classes"]["net/minecraft/class_3218"]["super"],
                "net/minecraft/class_1937",
            )
            self.assertIn(
                "method_99999()I",
                projected["classes"]["net/minecraft/class_3218"]["methods"],
            )

    def test_structural_delegation_and_forbidden_auto_backing_fail_closed(self) -> None:
        """Subclasses of backed core boundaries delegate structurally; IO/net/protocol stay unbacked."""
        hierarchy = {
            "net/minecraft/world/level/block/Block": gen_shim_surface.ExtractedClass(
                name="net/minecraft/world/level/block/Block",
                super_class="java/lang/Object",
                interfaces=[],
                access_flags=0x0021,
            ),
            "net/minecraft/world/level/block/HorizontalDirectionalBlock": gen_shim_surface.ExtractedClass(
                name="net/minecraft/world/level/block/HorizontalDirectionalBlock",
                super_class="net/minecraft/world/level/block/Block",
                interfaces=[],
                access_flags=0x0421,
            ),
            "net/minecraft/network/protocol/game/ClientboundFakeRecord": gen_shim_surface.ExtractedClass(
                name="net/minecraft/network/protocol/game/ClientboundFakeRecord",
                super_class="java/lang/Record",
                interfaces=[],
                access_flags=0x0031,
                record_components=[("id", "I")],
            ),
            "net/minecraft/Util": gen_shim_surface.ExtractedClass(
                name="net/minecraft/Util",
                super_class="java/lang/Object",
                interfaces=[],
                access_flags=0x0021,
            ),
        }
        core = {"net/minecraft/world/level/block/Block"}
        self.assertEqual(
            gen_shim_surface.classify_backing(
                hierarchy["net/minecraft/world/level/block/HorizontalDirectionalBlock"],
                core,
                hierarchy,
            ),
            "generated_delegating",
        )
        self.assertEqual(
            gen_shim_surface.resolve_delegating_target(
                "net/minecraft/world/level/block/HorizontalDirectionalBlock",
                hierarchy,
            ),
            "net/minecraft/world/level/block/Block",
        )
        # Network protocol records and Util MUST remain fail-closed signature_only_unbacked
        self.assertEqual(
            gen_shim_surface.classify_backing(
                hierarchy["net/minecraft/network/protocol/game/ClientboundFakeRecord"],
                core,
                hierarchy,
            ),
            "signature_only_unbacked",
        )
        self.assertEqual(
            gen_shim_surface.classify_backing(
                hierarchy["net/minecraft/Util"],
                core,
                hierarchy,
            ),
            "signature_only_unbacked",
        )


if __name__ == "__main__":
    unittest.main()
