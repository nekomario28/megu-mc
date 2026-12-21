#!/usr/bin/env python3
"""Unit tests for tools/mod_tier_classifier.py and tools/jlink_minimal_jre.py.

The tests exercise the production path: the classifier's CLI emits
`megu-mod-tier-audit-v2`, and `jlink_minimal_jre.py --from-audit` consumes that
exact document. Tier-2 permissions are read from the Rust VM decoder and the
extracted `compat/*/shim-surface.json` surfaces, so the tests below pin the
*data path* rather than a copy of the data.
"""

from __future__ import annotations

from contextlib import redirect_stdout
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

# The 15 opcodes the pre-audit hand table blessed that `decode_insn` rejected
# (audit P0-6). Whatever the Rust decoder says today, the classifier must agree
# with it — these are the exact bytes that used to diverge.
P0_6_OPCODES = (0x5A, 0x5B, 0x72, 0x78, 0x7A, 0x7C, 0x7E, 0x80, 0x82, 0x91, 0x92, 0x93, 0xB7, 0xBB, 0xC8)

SYNTHETIC_VM = """
fn decode_insn(ctx: &mut DecodeCtx<'_>, offset: usize) -> DResult<Decoded> {
    let code = ctx.code;
    let opcode = code[offset];
    Ok(match opcode {
        0x00 => Decoded {
            insn: Insn::Nop,
            width: 1,
        },
        0x02..=0x08 => Decoded {
            insn: Insn::IConst(0),
            width: 1,
        },
        0x10 => Decoded {
            insn: Insn::IConst(0),
            width: 2,
        },
        0xBB => {
            let index = operand_u2()?;
            decode_field(ctx, at, opcode, index)?
        }
        other => {
            return Err(verr(VmError::DisallowedOpcode {
                offset: at,
                opcode: other,
            }))
        }
    })
}
"""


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


def _tier2_handler_jar(path: Path) -> None:
    """One Tier-2 class: own field read/write plus an allowlisted host call."""
    cb = _ClassBuilder("com/example/SafeHandler")
    own_field = cb.add_fieldref("com/example/SafeHandler", "cooldown", "I")
    get_health = cb.add_methodref("net/minecraft/world/entity/LivingEntity", "getHealth", "()F")
    code = (
        b"\x2a"  # aload_0
        + struct.pack(">BH", 0xb4, own_field)  # getfield cooldown
        + b"\x04\x60"  # iconst_1; iadd
        + b"\x2a\x5f"  # aload_0; swap
        + struct.pack(">BH", 0xb5, own_field)  # putfield cooldown
        + b"\x2b"  # aload_1
        + struct.pack(">BH", 0xb6, get_health)  # invokevirtual LivingEntity.getHealth
        + b"\x57"  # pop
        + b"\xb1"  # return
    )
    cb.add_method("tick", "(Lnet/minecraft/world/entity/LivingEntity;)V", code)
    _write_jar(path, {"com/example/SafeHandler.class": cb.build()})


def _tier3_logging_jar(path: Path) -> None:
    """One Tier-3 class: reflection plus java.util.logging."""
    cb = _ClassBuilder("com/example/DynamicBossMod")
    reflect_invoke = cb.add_methodref(
        "java/lang/reflect/Method", "invoke", "(Ljava/lang/Object;[Ljava/lang/Object;)Ljava/lang/Object;"
    )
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
    _write_jar(path, {"com/example/DynamicBossMod.class": cb.build()})


def _run_main(module, argv: list[str]) -> tuple[int, str]:
    buf = io.StringIO()
    with redirect_stdout(buf):
        rc = module.main(argv)
    return rc, buf.getvalue()


class ModTierClassifierTest(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)

    def tearDown(self) -> None:
        self._tmp.cleanup()

    # -- tier classification ------------------------------------------------

    def test_pure_datapack_jar_is_tier1_zero_jre(self) -> None:
        jar = self.tmp / "pure_data.jar"
        _write_jar(
            jar,
            {
                "META-INF/neoforge.mods.toml": b'modLoader="lowcodefml"\n',
                "data/example/recipes/soup.json": b'{"type":"minecraft:crafting_shapeless"}',
            },
        )
        surface = mod_tier_classifier.load_shim_surface(mod_tier_classifier.DEFAULT_SURFACE)
        rep = mod_tier_classifier.classify_jar(jar, surface)
        self.assertEqual(rep["tier"], mod_tier_classifier.TIER1_DATA_DRIVEN)
        self.assertFalse(rep["needs_jre"])
        self.assertEqual(rep["required_jvm_modules"], [])
        self.assertEqual(rep["total_classes"], 0)
        self.assertEqual(rep["jvm_avoidance_percent"], 100.0)

    def test_tier2_mod_field_and_host_call_avoid_jre(self) -> None:
        jar = self.tmp / "tier2_mod.jar"
        _tier2_handler_jar(jar)
        surface = mod_tier_classifier.load_shim_surface(mod_tier_classifier.DEFAULT_SURFACE)
        rep = mod_tier_classifier.classify_jar(jar, surface)
        self.assertEqual(rep["tier"], mod_tier_classifier.TIER2_ZERO_JVM_WASM)
        self.assertFalse(rep["needs_jre"])
        self.assertEqual(rep[mod_tier_classifier.TIER2_ZERO_JVM_WASM], 1)
        self.assertEqual(rep[mod_tier_classifier.TIER3_MINIMAL_JVM], 0)
        self.assertEqual(rep["jvm_avoidance_percent"], 100.0)

    def test_arena_allocation_tier_follows_vm_decoder(self) -> None:
        """`new`/`invokespecial` are Tier-2 only once the VM decodes them.

        This is the P0-6 property at class granularity: an arena value object is
        never blessed above what `decode_insn` accepts, so the classifier cannot
        promise Tier 2 for a method the VM would reject at runtime.
        """
        cb = _ClassBuilder("com/example/Alloc")
        block_pos_cls = cb.add_class("net/minecraft/core/BlockPos")
        block_pos_init = cb.add_methodref("net/minecraft/core/BlockPos", "<init>", "(III)V")
        code = (
            b"\x03\x10\x40\x03"  # iconst_0; bipush 64; iconst_0
            + struct.pack(">BH", 0xbb, block_pos_cls)  # new BlockPos
            + b"\x59"  # dup
            + b"\x03\x10\x40\x03"
            + struct.pack(">BH", 0xb7, block_pos_init)  # invokespecial <init>
            + b"\xb0"  # areturn
        )
        cb.add_method("pos", "()Lnet/minecraft/core/BlockPos;", code)
        jar = self.tmp / "arena.jar"
        _write_jar(jar, {"com/example/Alloc.class": cb.build()})

        surface = mod_tier_classifier.load_shim_surface(mod_tier_classifier.DEFAULT_SURFACE)
        rep = mod_tier_classifier.classify_jar(jar, surface)
        vm_decodes_new = 0xBB in mod_tier_classifier.tier2_allowed_opcodes()
        if vm_decodes_new:
            self.assertEqual(rep["tier"], mod_tier_classifier.TIER2_ZERO_JVM_WASM)
            self.assertEqual(rep["tier2_arena_value_objects_promoted"], 1)
        else:
            self.assertEqual(rep["tier"], mod_tier_classifier.TIER3_MINIMAL_JVM)
            blockers = dict(rep["top_blockers"])
            self.assertIn("unsupported_opcode:0xbb", blockers)
            self.assertEqual(rep["tier2_arena_value_objects_promoted"], 0)

    def test_tier3_reflection_logging_and_shim_diff(self) -> None:
        jar = self.tmp / "tier3_boss.jar"
        _tier3_logging_jar(jar)
        surface = mod_tier_classifier.load_shim_surface(mod_tier_classifier.DEFAULT_SURFACE)
        rep = mod_tier_classifier.classify_jar(jar, surface)
        self.assertEqual(rep["tier"], mod_tier_classifier.TIER3_MINIMAL_JVM)
        self.assertTrue(rep["needs_jre"])
        self.assertEqual(rep["required_jvm_modules"], ["java.base", "java.logging"])
        blockers = dict(rep["top_blockers"])
        self.assertIn("reflection", blockers)
        self.assertEqual(rep["shim_surface_diff"]["covered_symbol_refs"], 1)
        self.assertEqual(rep["shim_surface_diff"]["missing_symbol_refs"], 1)
        missing_names = [k for k, _ in rep["shim_surface_diff"]["top_missing_symbols"]]
        self.assertIn("net/minecraft/world/entity/boss/CustomBoss.castSpell()V", missing_names)

    def test_malformed_class_fails_closed(self) -> None:
        jar = self.tmp / "broken.jar"
        _write_jar(jar, {"com/example/Corrupt.class": b"\xde\xad\xbe\xef\x00\x01"})
        rep = mod_tier_classifier.classify_jar(jar)
        self.assertEqual(rep["tier"], mod_tier_classifier.TIER3_MINIMAL_JVM)
        self.assertTrue(rep["needs_jre"])
        self.assertEqual(len(rep["parse_errors"]), 1)
        self.assertEqual(rep[mod_tier_classifier.TIER3_MINIMAL_JVM], 1)

    # -- classifier report -> jlink --from-audit round trip -----------------

    def test_report_round_trips_to_zero_jre_jlink_plan(self) -> None:
        """All Tier-1/Tier-2 mods: the report must produce no JRE build at all."""
        _write_jar(
            self.tmp / "data.jar",
            {
                "META-INF/neoforge.mods.toml": b'modLoader="lowcodefml"\n',
                "data/example/loot_tables/blocks/stone.json": b"{}",
            },
        )
        _tier2_handler_jar(self.tmp / "tier2.jar")

        rc, out = _run_main(mod_tier_classifier, ["--json", str(self.tmp)])
        self.assertEqual(rc, 0)
        report = json.loads(out)
        self.assertEqual(report["schema"], "megu-mod-tier-audit-v2")
        self.assertEqual(report["schema_version"], 2)
        self.assertEqual(
            report["tier_vocabulary"],
            {
                "tier1": "tier1_data_driven",
                "tier2": "tier2_zero_jvm_wasm",
                "tier3": "tier3_minimal_jvm",
            },
        )
        self.assertFalse(report["needs_jre"])
        self.assertEqual(report["required_jvm_modules"], [])
        self.assertEqual(report["jars_requiring_minimal_jvm"], 0)
        self.assertEqual(report["jars_zero_jvm"], 2)
        self.assertEqual(set(report["jars_by_tier"]), set(mod_tier_classifier.TIER_RANK))

        audit = self.tmp / "audit.json"
        audit.write_text(out, encoding="utf-8")
        self.assertEqual(jlink_minimal_jre.modules_from_classifier_report(report), [])

        rc, plan_out = _run_main(
            jlink_minimal_jre,
            ["--from-audit", str(audit), "--output", str(self.tmp / "min-jre")],
        )
        self.assertEqual(rc, 0)
        plan = json.loads(plan_out)
        self.assertFalse(plan["needs_jvm"])
        self.assertEqual(plan["modules"], [])
        self.assertEqual(plan["jlink_command"], [])
        self.assertEqual(plan["runtime_jvm_flags"], [])
        self.assertIsNone(plan["image_java_bin"])
        self.assertEqual(plan["skipped_reason"], "no_tier3_jars")
        self.assertFalse((self.tmp / "min-jre").exists())

    def test_report_round_trips_to_minimal_jlink_modules(self) -> None:
        """Mixed Tier-2 + Tier-3: only the Tier-3 JAR contributes modules."""
        _tier2_handler_jar(self.tmp / "tier2.jar")
        _tier3_logging_jar(self.tmp / "tier3.jar")

        rc, out = _run_main(mod_tier_classifier, ["--json", str(self.tmp)])
        self.assertEqual(rc, 0)
        report = json.loads(out)
        self.assertTrue(report["needs_jre"])
        self.assertEqual(report["jars_requiring_minimal_jvm"], 1)
        self.assertEqual(report["jars_zero_jvm"], 1)
        self.assertEqual(report["required_jvm_modules"], ["java.base", "java.logging"])

        by_name = {Path(j["jar"]).name: j for j in report["jars"]}
        self.assertEqual(by_name["tier2.jar"]["tier"], "tier2_zero_jvm_wasm")
        self.assertEqual(by_name["tier2.jar"]["required_jvm_modules"], [])
        self.assertEqual(by_name["tier3.jar"]["tier"], "tier3_minimal_jvm")
        self.assertEqual(by_name["tier3.jar"]["required_jvm_modules"], ["java.base", "java.logging"])

        audit = self.tmp / "audit.json"
        audit.write_text(out, encoding="utf-8")
        rc, plan_out = _run_main(
            jlink_minimal_jre,
            ["--from-audit", str(audit), "--dry-run", "--output", str(self.tmp / "min-jre")],
        )
        self.assertEqual(rc, 0)
        plan = json.loads(plan_out)
        self.assertTrue(plan["needs_jvm"])
        self.assertEqual(plan["modules"], ["java.base", "java.logging"])
        self.assertIn("java.base,java.logging", plan["jlink_command"])
        self.assertNotIn("java.desktop", plan["modules"])
        self.assertIsNone(plan["skipped_reason"])

    def test_jlink_rejects_foreign_or_inconsistent_reports(self) -> None:
        with self.assertRaises(ValueError):
            jlink_minimal_jre.modules_from_classifier_report({"schema": "something-else"})

        good = {
            "schema": "megu-mod-tier-audit-v2",
            "schema_version": 2,
            "tier_vocabulary": dict(mod_tier_classifier.TIER_VOCABULARY),
            "needs_jre": False,
            "required_jvm_modules": [],
            "jars": [],
        }
        self.assertEqual(jlink_minimal_jre.modules_from_classifier_report(good), [])

        stale_version = dict(good, schema_version=1)
        with self.assertRaises(ValueError):
            jlink_minimal_jre.modules_from_classifier_report(stale_version)

        other_vocabulary = dict(good, tier_vocabulary={"tier1": "tier1", "tier2": "tier2", "tier3": "tier3"})
        with self.assertRaises(ValueError):
            jlink_minimal_jre.modules_from_classifier_report(other_vocabulary)

        # A zero-JVM JAR that declares JVM modules is a producer bug.
        leaking_tier2 = dict(
            good,
            jars=[
                {
                    "jar": "a.jar",
                    "tier": "tier2_zero_jvm_wasm",
                    "needs_jre": False,
                    "required_jvm_modules": ["java.base"],
                }
            ],
        )
        with self.assertRaises(ValueError):
            jlink_minimal_jre.modules_from_classifier_report(leaking_tier2)

        # The aggregate must be exactly the Tier-3 union, not a superset.
        inflating = dict(
            good,
            needs_jre=True,
            required_jvm_modules=["java.base", "java.logging"],
            jars=[
                {
                    "jar": "a.jar",
                    "tier": "tier3_minimal_jvm",
                    "needs_jre": True,
                    "required_jvm_modules": ["java.base"],
                }
            ],
        )
        with self.assertRaises(ValueError):
            jlink_minimal_jre.modules_from_classifier_report(inflating)

    # -- host owners come from the extracted surfaces -----------------------

    def test_tier2_safe_owners_are_read_from_shim_surfaces(self) -> None:
        policy = mod_tier_classifier.default_tier2_policy()
        for surface_path in mod_tier_classifier.SHIM_SURFACES.values():
            raw = json.loads(surface_path.read_text(encoding="utf-8"))
            for owner in raw["classes"]:
                self.assertIn(
                    owner,
                    policy.safe_owners,
                    f"{owner} from {surface_path.name} is missing from the Tier-2 owners",
                )

        # A surface file the classifier was told to read is the only source.
        custom = self.tmp / "custom-surface.json"
        custom.write_text(
            json.dumps(
                {
                    "schema": "test-surface",
                    "classes": {
                        "com/example/api/MagicBlock": {
                            "methods": ["boost()V"],
                            "fields": [],
                        }
                    },
                }
            ),
            encoding="utf-8",
        )
        narrow = mod_tier_classifier.Tier2Policy.from_data(
            mod_tier_classifier.VM_SOURCE, [custom]
        )
        self.assertIn("com/example/api/MagicBlock", narrow.safe_owners)
        # Owners that only the repo surfaces declare disappear with them; owners
        # the VM's own host allowlists name stay, because that is the other half
        # of the same data path.
        self.assertNotIn("com/mojang/brigadier/CommandDispatcher", narrow.safe_owners)
        self.assertIn("net/minecraft/util/Mth", narrow.safe_owners)

        cb = _ClassBuilder("com/example/UsesMagic")
        magic = cb.add_methodref("com/example/api/MagicBlock", "boost", "()V")
        cb.add_method("apply", "(Lcom/example/api/MagicBlock;)V", b"\x2b" + struct.pack(">BH", 0xb6, magic) + b"\xb1")
        jar = self.tmp / "uses_magic.jar"
        _write_jar(jar, {"com/example/UsesMagic.class": cb.build()})

        with_surface = mod_tier_classifier.classify_jar(jar, None, narrow)
        self.assertEqual(with_surface["tier"], mod_tier_classifier.TIER2_ZERO_JVM_WASM)

        without_surface = mod_tier_classifier.classify_jar(
            jar, None, mod_tier_classifier.Tier2Policy.from_data(mod_tier_classifier.VM_SOURCE, [])
        )
        self.assertEqual(without_surface["tier"], mod_tier_classifier.TIER3_MINIMAL_JVM)
        self.assertIn("unmapped_symbol:com/example/api/MagicBlock.boost", dict(without_surface["top_blockers"]))

    def test_safe_owners_do_not_bless_owners_without_a_host_binding(self) -> None:
        """P1-9: the pre-audit table blessed ~40 owners with no Rust host row."""
        owners = mod_tier_classifier.default_tier2_policy().safe_owners
        for unblessed in (
            "net/minecraft/world/entity/Mob",  # never a host family, absent from both surfaces
            "net/neoforged/neoforge/fluids/capability/IFluidHandlerItem",  # absent from both surfaces
            "java/lang/StrictMath",
            "java/lang/Object",  # no `Object` host row; `invokespecial` is not decodable
            "java/util/Objects",
            "java/lang/Integer",
        ):
            self.assertNotIn(unblessed, owners)
        # Documented JDK rows the VM really lowers stay allowed.
        for blessed in ("java/lang/Math", "java/util/Random"):
            self.assertIn(blessed, owners)

    # -- opcode single source of truth -------------------------------------

    def test_opcode_set_is_derived_from_the_rust_decoder(self) -> None:
        source = mod_tier_classifier.VM_SOURCE.read_text(encoding="utf-8")
        vm_ops = mod_tier_classifier.parse_vm_decoded_opcodes(source)
        self.assertEqual(mod_tier_classifier.tier2_allowed_opcodes(), vm_ops)
        self.assertGreater(len(vm_ops), 100)
        for opcode in P0_6_OPCODES:
            self.assertEqual(
                opcode in mod_tier_classifier.tier2_allowed_opcodes(),
                opcode in vm_ops,
                f"0x{opcode:02x} diverges between the classifier and decode_insn",
            )

        # Ranges, unions and block bodies must all be expanded.
        parsed = mod_tier_classifier.parse_vm_decoded_opcodes(SYNTHETIC_VM)
        self.assertEqual(parsed, frozenset({0x00, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x10, 0xBB}))

        with self.assertRaises(mod_tier_classifier.VmSyncError):
            mod_tier_classifier.parse_vm_decoded_opcodes("fn decode_insn() {}\n")

    def test_check_vm_sync_runs_clean(self) -> None:
        sync = mod_tier_classifier.check_vm_sync()
        self.assertTrue(sync["ok"], sync)
        self.assertEqual(sync["errors"], [])
        self.assertEqual(sync["classifier_minus_vm"], [])
        self.assertEqual(sync["vm_minus_classifier"], [])
        self.assertEqual(sync["operand_width_divergences"], [])
        self.assertEqual(sync["missing_documented_jdk_owners"], [])
        # Every precise blocker label is either active (the VM rejects that
        # opcode) or reports itself as widened — a label can never sit in the
        # wrong bucket, and an active one can never describe a decoded opcode.
        blessed = {f"0x{o:02x}" for o in mod_tier_classifier.tier2_allowed_opcodes()}
        active = set(sync["active_blocker_reasons"])
        widened = set(sync["widened_blocker_reasons"])
        self.assertTrue(mod_tier_classifier.BLOCKER_REASON_BY_OPCODE)
        self.assertEqual(active & blessed, set())
        self.assertEqual(
            active | widened,
            {f"0x{o:02x}" for o in mod_tier_classifier.BLOCKER_REASON_BY_OPCODE},
        )
        self.assertEqual(sync["vm_decoded_opcode_count"], sync["classifier_opcode_count"])
        # Switches and the delegated field/invoke arms carry their width in the
        # helper they call, so they are reported instead of silently skipped —
        # and every such opcode must still have a width the walker can step.
        delegated = sync["operand_width_delegated_arms"]
        self.assertIn("0xAA", delegated)
        self.assertIn("0xAB", delegated)
        for arm in delegated:
            for part in arm.split("|"):
                token = part.strip()
                if "..=" in token:
                    lo_s, hi_s = token.split("..=", 1)
                    opcodes = range(int(lo_s.strip(), 16), int(hi_s.strip(), 16) + 1)
                else:
                    opcodes = (int(token, 16),)
                for opcode in opcodes:
                    self.assertTrue(
                        opcode in mod_tier_classifier.OPCODE_OPERAND_LEN or opcode in (0xAA, 0xAB, 0xC4),
                        f"0x{opcode:02x} has no width for the bytecode walker",
                    )
        self.assertGreater(sync["tier2_safe_owner_count"], 0)

        rc, out = _run_main(mod_tier_classifier, ["--check-vm-sync"])
        self.assertEqual(rc, 0)
        self.assertTrue(json.loads(out)["ok"])

    def test_check_vm_sync_detects_a_divergent_decoder(self) -> None:
        """A decoder the classifier did not pick up must fail, not pass silently."""
        synthetic = self.tmp / "bytecode_subset_vm.rs"
        synthetic.write_text(SYNTHETIC_VM, encoding="utf-8")
        sync = mod_tier_classifier.check_vm_sync(synthetic)
        self.assertFalse(sync["ok"])
        # Narrower than the classifier: opcodes it blesses are not decodable here.
        self.assertTrue(sync["classifier_minus_vm"])
        self.assertEqual(sync["operand_width_divergences"], [])

        # Wider than the classifier: an arm it has not picked up is reported by
        # opcode instead of quietly changing what Tier 2 promises.
        widened_source = SYNTHETIC_VM.replace(
            "        other => {",
            "        0xFF => Decoded {\n            insn: Insn::Nop,\n            width: 1,\n        },\n"
            "        other => {",
            1,
        )
        widened = self.tmp / "bytecode_subset_vm_widened.rs"
        widened.write_text(widened_source, encoding="utf-8")
        widened_sync = mod_tier_classifier.check_vm_sync(widened)
        self.assertFalse(widened_sync["ok"])
        self.assertEqual(widened_sync["vm_minus_classifier"], ["0xff"])

        rc, out = _run_main(mod_tier_classifier, ["--check-vm-sync", "--vm-source", str(synthetic)])
        self.assertEqual(rc, 1)
        self.assertFalse(json.loads(out)["ok"])

    def test_host_family_parser_fails_closed_on_unknown_const(self) -> None:
        broken = SYNTHETIC_VM + """
const HOST_ALLOWLIST: &[HostAllow] = &[HostAllow {
    kind: HostCallKind::Nop,
    classes: MISSING_CLASSES,
    names: &["nop"],
    descriptors: &["()V"],
}];
"""
        with self.assertRaises(mod_tier_classifier.VmSyncError):
            mod_tier_classifier.parse_vm_host_class_families(broken)

        families = mod_tier_classifier.parse_vm_host_class_families(
            """
const PLAYER_CLASSES: &[&str] = &["net/minecraft/world/entity/player/Player", "megu/api/Player"];
const HOST_ALLOWLIST: &[HostAllow] = &[HostAllow {
    kind: HostCallKind::PlayerGetHealth,
    classes: PLAYER_CLASSES,
    names: &["getHealth"],
    descriptors: &["()F"],
}];
"""
        )
        self.assertEqual(
            families,
            frozenset({"net/minecraft/world/entity/player/Player", "megu/api/Player"}),
        )

    # -- jlink plan ---------------------------------------------------------

    def test_jlink_plan_dry_run_and_invalid_module_rejection(self) -> None:
        plan = jlink_minimal_jre.build_runtime_plan(
            modules=["java.logging", "java.base"],
            output_dir=Path("/data/tmp/test-min-jre"),
            cds_archive=Path("/data/tmp/test-appcds.jsa"),
            idle_reap_seconds=180,
        )
        self.assertTrue(plan["needs_jvm"])
        self.assertIsNone(plan["skipped_reason"])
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

    def test_widened_checkcast_instanceof_object_init_and_invokedynamic_classification(self) -> None:
        # 1. Object.<init>()V + instanceof + checkcast + pure JDK String.length() => Tier-2
        cp: list[bytes] = []

        def add_utf8(s: str) -> int:
            b = s.encode("utf-8")
            cp.append(b"\x01" + struct.pack(">H", len(b)) + b)
            return len(cp)

        def add_cls(name: str) -> int:
            u = add_utf8(name)
            cp.append(b"\x07" + struct.pack(">H", u))
            return len(cp)

        def add_nat(n: str, d: str) -> int:
            nu = add_utf8(n)
            du = add_utf8(d)
            cp.append(b"\x0c" + struct.pack(">HH", nu, du))
            return len(cp)

        def add_mref(o: str, n: str, d: str) -> int:
            c = add_cls(o)
            nt = add_nat(n, d)
            cp.append(b"\x0a" + struct.pack(">HH", c, nt))
            return len(cp)

        this_idx = add_cls("com/example/WidenedOk")
        super_idx = add_cls("java/lang/Object")
        code_idx = add_utf8("Code")
        obj_init = add_mref("java/lang/Object", "<init>", "()V")
        str_len = add_mref("java/lang/String", "length", "()I")
        str_cls = add_cls("java/lang/String")
        m1_name = add_utf8("<init>")
        m1_desc = add_utf8("()V")
        m2_name = add_utf8("measure")
        m2_desc = add_utf8("(Ljava/lang/Object;)I")

        ctor_code = b"\x2a\xb7" + struct.pack(">H", obj_init) + b"\xb1"
        measure_code = (
            b"\x2a\xc1"
            + struct.pack(">H", str_cls)
            + b"\x57\x2a\xc0"
            + struct.pack(">H", str_cls)
            + b"\xb6"
            + struct.pack(">H", str_len)
            + b"\xac"
        )

        def code_attr(code_bytes: bytes) -> bytes:
            body = struct.pack(">HHI", 4, 2, len(code_bytes)) + code_bytes + struct.pack(">HH", 0, 0)
            return struct.pack(">HI", code_idx, len(body)) + body

        cls_buf = bytearray()
        cls_buf += struct.pack(">IHHH", 0xCAFEBABE, 0, 65, len(cp) + 1)
        for item in cp:
            cls_buf += item
        cls_buf += struct.pack(">HHHHHH", 0x0021, this_idx, super_idx, 0, 0, 2)
        cls_buf += struct.pack(">HHHH", 0x0001, m1_name, m1_desc, 1) + code_attr(ctor_code)
        cls_buf += struct.pack(">HHHH", 0x0009, m2_name, m2_desc, 1) + code_attr(measure_code)
        cls_buf += struct.pack(">H", 0)

        jar_ok = self.tmp / "widened_ok.jar"
        with zipfile.ZipFile(jar_ok, "w") as zf:
            zf.writestr("com/example/WidenedOk.class", bytes(cls_buf))
        res_ok = mod_tier_classifier.classify_jar(jar_ok)
        self.assertEqual(res_ok["tier"], mod_tier_classifier.TIER2_ZERO_JVM_WASM, res_ok)

        # 2. Forbidden checkcast (java/lang/Runtime) must stay Tier-3 fail-closed
        cp2: list[bytes] = []

        def add_u2(s: str) -> int:
            b = s.encode("utf-8")
            cp2.append(b"\x01" + struct.pack(">H", len(b)) + b)
            return len(cp2)

        def add_c2(name: str) -> int:
            u = add_u2(name)
            cp2.append(b"\x07" + struct.pack(">H", u))
            return len(cp2)

        t2 = add_c2("com/example/BadCast")
        s2 = add_c2("java/lang/Object")
        c2 = add_u2("Code")
        rt_cls = add_c2("java/lang/Runtime")
        mn2 = add_u2("evil")
        md2 = add_u2("(Ljava/lang/Object;)Ljava/lang/Object;")
        bad_code = b"\x2a\xc0" + struct.pack(">H", rt_cls) + b"\xb0"
        body2 = struct.pack(">HHI", 2, 1, len(bad_code)) + bad_code + struct.pack(">HH", 0, 0)
        buf2 = bytearray()
        buf2 += struct.pack(">IHHH", 0xCAFEBABE, 0, 65, len(cp2) + 1)
        for item in cp2:
            buf2 += item
        buf2 += struct.pack(">HHHHHH", 0x0021, t2, s2, 0, 0, 1)
        buf2 += struct.pack(">HHHH", 0x0009, mn2, md2, 1) + struct.pack(">HI", c2, len(body2)) + body2
        buf2 += struct.pack(">H", 0)
        jar_bad = self.tmp / "widened_bad_cast.jar"
        with zipfile.ZipFile(jar_bad, "w") as zf:
            zf.writestr("com/example/BadCast.class", bytes(buf2))
        res_bad = mod_tier_classifier.classify_jar(jar_bad)
        self.assertEqual(res_bad["tier"], mod_tier_classifier.TIER3_MINIMAL_JVM, res_bad)
        self.assertIn("io_net_process", dict(res_bad["top_blockers"]))

    def test_arena_collections_and_local_exceptions_classify_and_fail_closed(self) -> None:
        """Hook-local collections & valid local exceptions are Tier-2; forbidden/malformed handlers stay Tier-3."""
        def build_class(
            this_class: str,
            method_name: str,
            method_desc: str,
            setup_fn,
            exc_entries_fn=None,
        ) -> bytes:
            cp: list[bytes] = []

            def add_utf8(s: str) -> int:
                b = s.encode("utf-8")
                cp.append(b"\x01" + struct.pack(">H", len(b)) + b)
                return len(cp)

            def add_cls(name: str) -> int:
                u = add_utf8(name)
                cp.append(b"\x07" + struct.pack(">H", u))
                return len(cp)

            def add_nat(n: str, d: str) -> int:
                nu = add_utf8(n)
                du = add_utf8(d)
                cp.append(b"\x0c" + struct.pack(">HH", nu, du))
                return len(cp)

            def add_mref(o: str, n: str, d: str) -> int:
                c = add_cls(o)
                nt = add_nat(n, d)
                cp.append(b"\x0a" + struct.pack(">HH", c, nt))
                return len(cp)

            def add_imref(o: str, n: str, d: str) -> int:
                c = add_cls(o)
                nt = add_nat(n, d)
                cp.append(b"\x0b" + struct.pack(">HH", c, nt))
                return len(cp)

            this_idx = add_cls(this_class)
            super_idx = add_cls("java/lang/Object")
            code_idx = add_utf8("Code")
            mname_idx = add_utf8(method_name)
            mdesc_idx = add_utf8(method_desc)
            code_bytes = setup_fn(add_cls, add_mref, add_imref)
            exc_entries = exc_entries_fn(add_cls) if exc_entries_fn is not None else []
            exc_blob = b"".join(struct.pack(">HHHH", *e) for e in exc_entries)
            body = (
                struct.pack(">HHI", 6, 4, len(code_bytes))
                + code_bytes
                + struct.pack(">H", len(exc_entries))
                + exc_blob
                + struct.pack(">H", 0)
            )
            buf = bytearray()
            buf += struct.pack(">IHHH", 0xCAFEBABE, 0, 65, len(cp) + 1)
            for item in cp:
                buf += item
            buf += struct.pack(">HHHHHH", 0x0021, this_idx, super_idx, 0, 0, 1)
            buf += struct.pack(">HHHH", 0x0009, mname_idx, mdesc_idx, 1)
            buf += struct.pack(">HI", code_idx, len(body)) + body
            buf += struct.pack(">H", 0)
            return bytes(buf)

        # 1. Positive: ArrayList + Iterator + StringBuilder + Optional + local try/catch RuntimeException -> Tier-2
        def setup_ok(add_cls, add_mref, add_imref):
            al_cls = add_cls("java/util/ArrayList")
            al_init = add_mref("java/util/ArrayList", "<init>", "()V")
            al_iter = add_imref("java/util/List", "iterator", "()Ljava/util/Iterator;")
            it_has = add_imref("java/util/Iterator", "hasNext", "()Z")
            ex_cls = add_cls("java/lang/RuntimeException")
            ex_init = add_mref("java/lang/RuntimeException", "<init>", "()V")
            return (
                b"\xbb" + struct.pack(">H", al_cls)
                + b"\x59\xb7" + struct.pack(">H", al_init)
                + b"\xb9" + struct.pack(">H", al_iter) + b"\x01\x00"
                + b"\xb9" + struct.pack(">H", it_has) + b"\x01\x00"
                + b"\x57"
                + b"\xbb" + struct.pack(">H", ex_cls)
                + b"\x59\xb7" + struct.pack(">H", ex_init)
                + b"\xbf"  # athrow
                + b"\x57\x04\xac"  # handler: pop, iconst_1, ireturn
            )

        def exc_ok(add_cls):
            re_cls = add_cls("java/lang/RuntimeException")
            return [(0, 26, 26, re_cls)]

        jar_ok = self.tmp / "collections_and_exc_ok.jar"
        with zipfile.ZipFile(jar_ok, "w") as zf:
            zf.writestr(
                "com/example/CollectionsAndExcOk.class",
                build_class("com/example/CollectionsAndExcOk", "run", "()I", setup_ok, exc_ok),
            )
        res_ok = mod_tier_classifier.classify_jar(jar_ok)
        self.assertEqual(res_ok["tier"], mod_tier_classifier.TIER2_ZERO_JVM_WASM, res_ok)
        self.assertEqual(res_ok["tier2_arena_value_objects_promoted"], 1, res_ok)

        # 2a. Positive (Wave 4 in-memory stream parity): catching java/io/IOException is Tier-2
        def setup_simple(add_cls, add_mref, add_imref):
            return b"\x03\xac\x57\x04\xac"

        def exc_in_mem_io(add_cls):
            io_cls = add_cls("java/io/IOException")
            return [(0, 2, 2, io_cls)]

        jar_io_ok = self.tmp / "exc_in_mem_io_ok.jar"
        with zipfile.ZipFile(jar_io_ok, "w") as zf:
            zf.writestr(
                "com/example/ExcInMemIoOk.class",
                build_class("com/example/ExcInMemIoOk", "run", "()I", setup_simple, exc_in_mem_io),
            )
        res_io_ok = mod_tier_classifier.classify_jar(jar_io_ok)
        self.assertEqual(res_io_ok["tier"], mod_tier_classifier.TIER2_ZERO_JVM_WASM, res_io_ok)

        # 2b. Fail-closed: catching forbidden OS class java/lang/Runtime stays Tier-3 (`io_net_process`)
        def exc_forbidden(add_cls):
            rt_cls = add_cls("java/lang/Runtime")
            return [(0, 2, 2, rt_cls)]

        jar_forb = self.tmp / "exc_forbidden_catch.jar"
        with zipfile.ZipFile(jar_forb, "w") as zf:
            zf.writestr(
                "com/example/ExcForbiddenCatch.class",
                build_class("com/example/ExcForbiddenCatch", "run", "()I", setup_simple, exc_forbidden),
            )
        res_forb = mod_tier_classifier.classify_jar(jar_forb)
        self.assertEqual(res_forb["tier"], mod_tier_classifier.TIER3_MINIMAL_JVM, res_forb)
        self.assertIn("io_net_process", dict(res_forb["top_blockers"]))

        # 3. Fail-closed: malformed exception table (`start_pc >= end_pc`) stays Tier-3
        jar_mal = self.tmp / "exc_malformed.jar"
        with zipfile.ZipFile(jar_mal, "w") as zf:
            zf.writestr(
                "com/example/ExcMalformed.class",
                build_class("com/example/ExcMalformed", "run", "()I", setup_simple, lambda _c: [(2, 2, 2, 0)]),
            )
        res_mal = mod_tier_classifier.classify_jar(jar_mal)
        self.assertEqual(res_mal["tier"], mod_tier_classifier.TIER3_MINIMAL_JVM, res_mal)
        self.assertIn("exception_handler_malformed", dict(res_mal["top_blockers"]))

        # 4. Fail-closed: unsupported constructor descriptor on ArrayList stays Tier-3
        def setup_bad_ctor(add_cls, add_mref, add_imref):
            al_cls = add_cls("java/util/ArrayList")
            bad_init = add_mref("java/util/ArrayList", "<init>", "(Ljava/lang/String;)V")
            return (
                b"\xbb" + struct.pack(">H", al_cls)
                + b"\x59\x01\xb7" + struct.pack(">H", bad_init)
                + b"\x57\x03\xac"
            )

        jar_bad_ctor = self.tmp / "bad_arena_ctor.jar"
        with zipfile.ZipFile(jar_bad_ctor, "w") as zf:
            zf.writestr(
                "com/example/BadArenaCtor.class",
                build_class("com/example/BadArenaCtor", "run", "()I", setup_bad_ctor),
            )
        res_bad_ctor = mod_tier_classifier.classify_jar(jar_bad_ctor)
        self.assertEqual(res_bad_ctor["tier"], mod_tier_classifier.TIER3_MINIMAL_JVM, res_bad_ctor)
        self.assertIn("unmapped_symbol:java/util/ArrayList.<init>", dict(res_bad_ctor["top_blockers"]))

    def test_classtoken_stream_logger_callback_dfu_and_fail_closed(self) -> None:
        """Non-reflective ClassToken, Stream, Logger, CallbackInfo, DFU, Guava & readonly fields promote to Tier-2 while reflection/writes stay Tier-3."""
        def build_class(this_class: str, method_name: str, method_desc: str, setup_fn) -> bytes:
            cp: list[bytes] = []

            def add_utf8(s: str) -> int:
                raw = s.encode("utf-8")
                cp.append(b"\x01" + struct.pack(">H", len(raw)) + raw)
                return len(cp)

            def add_cls(name: str) -> int:
                u = add_utf8(name)
                cp.append(b"\x07" + struct.pack(">H", u))
                return len(cp)

            def add_nat(n: str, d: str) -> int:
                nu = add_utf8(n)
                du = add_utf8(d)
                cp.append(b"\x0c" + struct.pack(">HH", nu, du))
                return len(cp)

            def add_fref(o: str, n: str, d: str) -> int:
                c = add_cls(o)
                nt = add_nat(n, d)
                cp.append(b"\x09" + struct.pack(">HH", c, nt))
                return len(cp)

            def add_mref(o: str, n: str, d: str) -> int:
                c = add_cls(o)
                nt = add_nat(n, d)
                cp.append(b"\x0a" + struct.pack(">HH", c, nt))
                return len(cp)

            def add_imref(o: str, n: str, d: str) -> int:
                c = add_cls(o)
                nt = add_nat(n, d)
                cp.append(b"\x0b" + struct.pack(">HH", c, nt))
                return len(cp)

            this_idx = add_cls(this_class)
            super_idx = add_cls("java/lang/Object")
            code_idx = add_utf8("Code")
            mname_idx = add_utf8(method_name)
            mdesc_idx = add_utf8(method_desc)
            code_bytes = setup_fn(add_cls, add_fref, add_mref, add_imref)
            body = (
                struct.pack(">HHI", 6, 4, len(code_bytes))
                + code_bytes
                + struct.pack(">HH", 0, 0)
            )
            buf = bytearray()
            buf += struct.pack(">IHHH", 0xCAFEBABE, 0, 65, len(cp) + 1)
            for item in cp:
                buf += item
            buf += struct.pack(">HHHHHH", 0x0021, this_idx, super_idx, 0, 0, 1)
            buf += struct.pack(">HHHH", 0x0009, mname_idx, mdesc_idx, 1)
            buf += struct.pack(">HI", code_idx, len(body)) + body
            buf += struct.pack(">H", 0)
            return bytes(buf)

        # 1. Positive: ClassToken + Enum.valueOf + Boolean.TRUE + Stream + Logger + CallbackInfoReturnable + DFU + Guava + Level.random -> Tier-2
        def setup_ok(add_cls, add_fref, add_mref, add_imref):
            dir_cls = add_cls("net/minecraft/core/Direction")
            cls_simple = add_mref("java/lang/Class", "getSimpleName", "()Ljava/lang/String;")
            enum_vof = add_mref("java/lang/Enum", "valueOf", "(Ljava/lang/Class;Ljava/lang/String;)Ljava/lang/Enum;")
            bool_true = add_fref("java/lang/Boolean", "TRUE", "Ljava/lang/Boolean;")
            st_empty = add_imref("java/util/stream/Stream", "empty", "()Ljava/util/stream/Stream;")
            st_tolist = add_imref("java/util/stream/Stream", "toList", "()Ljava/util/List;")
            get_log = add_mref("org/slf4j/LoggerFactory", "getLogger", "(Ljava/lang/Class;)Lorg/slf4j/Logger;")
            log_info = add_imref("org/slf4j/Logger", "info", "(Ljava/lang/String;)V")
            cir_cls = add_cls("org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable")
            cir_init = add_mref("org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable", "<init>", "(Ljava/lang/String;Z)V")
            cir_set = add_mref("org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable", "setReturnValue", "(Ljava/lang/Object;)V")
            codec_int = add_fref("com/mojang/serialization/Codec", "INT", "Lcom/mojang/serialization/codecs/PrimitiveCodec;")
            p2_apply = add_mref(
                "com/mojang/datafixers/Products$P2",
                "apply",
                "(Lcom/mojang/datafixers/kinds/Applicative;Ljava/util/function/BiFunction;)Lcom/mojang/datafixers/kinds/App;",
            )
            lvl_rand = add_fref("net/minecraft/world/level/Level", "random", "Lnet/minecraft/util/RandomSource;")
            guava_al = add_mref("com/google/common/collect/Lists", "newArrayList", "()Ljava/util/ArrayList;")
            me_cls = add_cls("java/lang/MatchException")
            me_init = add_mref("java/lang/MatchException", "<init>", "(Ljava/lang/String;Ljava/lang/Throwable;)V")
            return (
                b"\x12" + bytes([dir_cls])
                + b"\xb6" + struct.pack(">H", cls_simple) + b"\x57"
                + b"\x12" + bytes([dir_cls]) + b"\x01\xb8" + struct.pack(">H", enum_vof) + b"\x57"
                + b"\xb2" + struct.pack(">H", bool_true) + b"\x57"
                + b"\xb8" + struct.pack(">H", st_empty)
                + b"\xb9" + struct.pack(">H", st_tolist) + b"\x01\x00\x57"
                + b"\x12" + bytes([dir_cls]) + b"\xb8" + struct.pack(">H", get_log)
                + b"\x01\xb9" + struct.pack(">H", log_info) + b"\x02\x00"
                + b"\xbb" + struct.pack(">H", cir_cls) + b"\x59\x01\x04\xb7" + struct.pack(">H", cir_init)
                + b"\x01\xb6" + struct.pack(">H", cir_set)
                + b"\xb2" + struct.pack(">H", codec_int) + b"\x57"
                + b"\x01\x01\x01\xb6" + struct.pack(">H", p2_apply) + b"\x57"
                + b"\x01\xb4" + struct.pack(">H", lvl_rand) + b"\x57"
                + b"\xb8" + struct.pack(">H", guava_al) + b"\x57"
                + b"\xbb" + struct.pack(">H", me_cls) + b"\x59\x01\x01\xb7" + struct.pack(">H", me_init) + b"\x57"
                + b"\xb1"
            )

        jar_ok = self.tmp / "slices_abc_ok.jar"
        with zipfile.ZipFile(jar_ok, "w") as zf:
            zf.writestr("com/example/SlicesOk.class", build_class("com/example/SlicesOk", "run", "()V", setup_ok))
        res_ok = mod_tier_classifier.classify_jar(jar_ok)
        self.assertEqual(res_ok["tier"], mod_tier_classifier.TIER2_ZERO_JVM_WASM, res_ok)

        # 2. Fail-closed: Class.forName stays Tier-3 (`reflection`)
        def setup_for_name(add_cls, add_fref, add_mref, add_imref):
            fn = add_mref("java/lang/Class", "forName", "(Ljava/lang/String;)Ljava/lang/Class;")
            return b"\x01\xb8" + struct.pack(">H", fn) + b"\x57\xb1"

        jar_fn = self.tmp / "class_for_name.jar"
        with zipfile.ZipFile(jar_fn, "w") as zf:
            zf.writestr("com/example/ForName.class", build_class("com/example/ForName", "run", "()V", setup_for_name))
        res_fn = mod_tier_classifier.classify_jar(jar_fn)
        self.assertEqual(res_fn["tier"], mod_tier_classifier.TIER3_MINIMAL_JVM, res_fn)
        self.assertIn("reflection", dict(res_fn["top_blockers"]))

        # 3. Fail-closed: ldc java/lang/Runtime.class stays Tier-3 (`io_net_process`)
        def setup_ldc_runtime(add_cls, add_fref, add_mref, add_imref):
            rt = add_cls("java/lang/Runtime")
            return b"\x12" + bytes([rt]) + b"\x57\xb1"

        jar_rt = self.tmp / "ldc_runtime.jar"
        with zipfile.ZipFile(jar_rt, "w") as zf:
            zf.writestr("com/example/LdcRt.class", build_class("com/example/LdcRt", "run", "()V", setup_ldc_runtime))
        res_rt = mod_tier_classifier.classify_jar(jar_rt)
        self.assertEqual(res_rt["tier"], mod_tier_classifier.TIER3_MINIMAL_JVM, res_rt)
        self.assertIn("io_net_process", dict(res_rt["top_blockers"]))

        # 4. Fail-closed: putstatic Boolean.TRUE & putfield AABB.minX stay Tier-3
        def setup_bad_put(add_cls, add_fref, add_mref, add_imref):
            bt = add_fref("java/lang/Boolean", "TRUE", "Ljava/lang/Boolean;")
            ax = add_fref("net/minecraft/world/phys/AABB", "minX", "D")
            return (
                b"\x01\xb3" + struct.pack(">H", bt)
                + b"\x01\x0e\xb5" + struct.pack(">H", ax)
                + b"\xb1"
            )

        jar_put = self.tmp / "bad_field_writes.jar"
        with zipfile.ZipFile(jar_put, "w") as zf:
            zf.writestr("com/example/BadPut.class", build_class("com/example/BadPut", "run", "()V", setup_bad_put))
        res_put = mod_tier_classifier.classify_jar(jar_put)
        self.assertEqual(res_put["tier"], mod_tier_classifier.TIER3_MINIMAL_JVM, res_put)
        blockers = dict(res_put["top_blockers"])
        self.assertIn("foreign_field_access:java/lang/Boolean.TRUE", blockers)
        self.assertIn("foreign_field_access:net/minecraft/world/phys/AABB.minX", blockers)

    def test_client_only_manifest_metadata_alignment(self) -> None:
        """Authoritative Fabric/NeoForge client-only manifests & client mixin arrays map to Tier-1."""
        def build_mc_client_caller(this_class: str) -> bytes:
            cp: list[bytes] = []

            def add_utf8(s: str) -> int:
                raw = s.encode("utf-8")
                cp.append(b"\x01" + struct.pack(">H", len(raw)) + raw)
                return len(cp)

            def add_cls(name: str) -> int:
                u = add_utf8(name)
                cp.append(b"\x07" + struct.pack(">H", u))
                return len(cp)

            def add_nat(n: str, d: str) -> int:
                nu = add_utf8(n)
                du = add_utf8(d)
                cp.append(b"\x0c" + struct.pack(">HH", nu, du))
                return len(cp)

            def add_mref(o: str, n: str, d: str) -> int:
                c = add_cls(o)
                nt = add_nat(n, d)
                cp.append(b"\x0a" + struct.pack(">HH", c, nt))
                return len(cp)

            this_idx = add_cls(this_class)
            super_idx = add_cls("java/lang/Object")
            code_idx = add_utf8("Code")
            mname_idx = add_utf8("tick")
            mdesc_idx = add_utf8("()V")
            mc_get = add_mref(
                "net/minecraft/client/Minecraft",
                "getInstance",
                "()Lnet/minecraft/client/Minecraft;",
            )
            code_bytes = b"\xb8" + struct.pack(">H", mc_get) + b"\x57\xb1"
            body = struct.pack(">HHI", 2, 1, len(code_bytes)) + code_bytes + struct.pack(">HH", 0, 0)
            buf = bytearray()
            buf += struct.pack(">IHHH", 0xCAFEBABE, 0, 65, len(cp) + 1)
            for item in cp:
                buf += item
            buf += struct.pack(">HHHHHH", 0x0021, this_idx, super_idx, 0, 0, 1)
            buf += struct.pack(">HHHH", 0x0009, mname_idx, mdesc_idx, 1)
            buf += struct.pack(">HI", code_idx, len(body)) + body
            buf += struct.pack(">H", 0)
            return bytes(buf)

        # 1. Fabric environment="client" -> Tier-1
        jar_fab = self.tmp / "fabric_client_only.jar"
        with zipfile.ZipFile(jar_fab, "w") as zf:
            zf.writestr("fabric.mod.json", json.dumps({"schemaVersion": 1, "id": "hud", "version": "1.0", "environment": "client"}))
            zf.writestr("com/example/Hud.class", build_mc_client_caller("com/example/Hud"))
        res_fab = mod_tier_classifier.classify_jar(jar_fab)
        self.assertEqual(res_fab["tier"], mod_tier_classifier.TIER1_DATA_DRIVEN, res_fab)
        self.assertTrue(res_fab["loader_hints"]["client_only_jar"])

        # 2. NeoForge [[dependencies.foo]] minecraft side="CLIENT" -> Tier-1
        jar_nf = self.tmp / "neoforge_client_only.jar"
        with zipfile.ZipFile(jar_nf, "w") as zf:
            zf.writestr(
                "META-INF/neoforge.mods.toml",
                'modLoader="javafml"\n[[mods]]\nmodId="hud"\n[[dependencies.hud]]\nmodId="minecraft"\nside="CLIENT"\n',
            )
            zf.writestr("com/example/Hud.class", build_mc_client_caller("com/example/Hud"))
        res_nf = mod_tier_classifier.classify_jar(jar_nf)
        self.assertEqual(res_nf["tier"], mod_tier_classifier.TIER1_DATA_DRIVEN, res_nf)
        self.assertTrue(res_nf["loader_hints"]["client_only_jar"])

        # 3. Mixed JAR with mixins.json: only `client` mixin becomes Tier-1; common mixin stays Tier-3
        jar_mix = self.tmp / "mixed_mixins.jar"
        with zipfile.ZipFile(jar_mix, "w") as zf:
            zf.writestr(
                "demo.mixins.json",
                json.dumps({"package": "com.example.mixin", "mixins": ["CommonMixin"], "client": ["ClientOnlyMixin"]}),
            )
            zf.writestr("com/example/mixin/ClientOnlyMixin.class", build_mc_client_caller("com/example/mixin/ClientOnlyMixin"))
            zf.writestr("com/example/mixin/CommonMixin.class", build_mc_client_caller("com/example/mixin/CommonMixin"))
        res_mix = mod_tier_classifier.classify_jar(jar_mix)
        self.assertEqual(res_mix["tier"], mod_tier_classifier.TIER3_MINIMAL_JVM, res_mix)
        self.assertEqual(res_mix[mod_tier_classifier.TIER1_DATA_DRIVEN], 1, res_mix)
        self.assertEqual(res_mix[mod_tier_classifier.TIER3_MINIMAL_JVM], 1, res_mix)
        self.assertFalse(res_mix["loader_hints"]["client_only_jar"])

    def test_wave6_to_8_pure_intrinsics_hybrid_dispatch_and_fail_closed(self) -> None:
        """Wave 6-8 pure intrinsics & hybrid dispatch promote cleanly; reflection/IO stay Tier-3."""
        def build_raw_class(
            this_class: str,
            method_name: str,
            method_desc: str,
            code_builder,
            *,
            interfaces: tuple[str, ...] = (),
            access_flags: int = 0x0021,
            method_flags: int = 0x0009,
        ) -> bytes:
            cp: list[bytes] = []

            def add_utf8(s: str) -> int:
                raw = s.encode("utf-8")
                cp.append(b"\x01" + struct.pack(">H", len(raw)) + raw)
                return len(cp)

            def add_cls(name: str) -> int:
                u = add_utf8(name)
                cp.append(b"\x07" + struct.pack(">H", u))
                return len(cp)

            def add_nat(n: str, d: str) -> int:
                nu = add_utf8(n)
                du = add_utf8(d)
                cp.append(b"\x0c" + struct.pack(">HH", nu, du))
                return len(cp)

            def add_fref(o: str, n: str, d: str) -> int:
                c = add_cls(o)
                nt = add_nat(n, d)
                cp.append(b"\x09" + struct.pack(">HH", c, nt))
                return len(cp)

            def add_mref(o: str, n: str, d: str) -> int:
                c = add_cls(o)
                nt = add_nat(n, d)
                cp.append(b"\x0a" + struct.pack(">HH", c, nt))
                return len(cp)

            def add_imref(o: str, n: str, d: str) -> int:
                c = add_cls(o)
                nt = add_nat(n, d)
                cp.append(b"\x0b" + struct.pack(">HH", c, nt))
                return len(cp)

            this_idx = add_cls(this_class)
            super_idx = add_cls("java/lang/Object")
            if_idxs = [add_cls(i) for i in interfaces]
            code_idx = add_utf8("Code")
            mname_idx = add_utf8(method_name)
            mdesc_idx = add_utf8(method_desc)
            code_bytes = code_builder(add_cls, add_fref, add_mref, add_imref) if code_builder is not None else None

            buf = bytearray()
            buf += struct.pack(">IHHH", 0xCAFEBABE, 0, 65, len(cp) + 1)
            for item in cp:
                buf += item
            buf += struct.pack(">HHHH", access_flags, this_idx, super_idx, len(if_idxs))
            for ii in if_idxs:
                buf += struct.pack(">H", ii)
            buf += struct.pack(">HH", 0, 1)
            if code_bytes is None:
                buf += struct.pack(">HHHH", method_flags, mname_idx, mdesc_idx, 0)
            else:
                body = struct.pack(">HHI", 6, 4, len(code_bytes)) + code_bytes + struct.pack(">HH", 0, 0)
                buf += struct.pack(">HHHH", method_flags, mname_idx, mdesc_idx, 1)
                buf += struct.pack(">HI", code_idx, len(body)) + body
            buf += struct.pack(">H", 0)
            return bytes(buf)

        # 1. Pure Wave 8 intrinsics (Point + CRC32 + SimpleEntry + Month + ChronoUnit + TypeToken + ITE) -> Tier-2
        def setup_wave8_pure(add_cls, add_fref, add_mref, add_imref):
            pt = add_cls("java/awt/Point")
            pt_init = add_mref("java/awt/Point", "<init>", "(II)V")
            pt_x = add_fref("java/awt/Point", "x", "I")
            crc = add_cls("java/util/zip/CRC32")
            crc_init = add_mref("java/util/zip/CRC32", "<init>", "()V")
            crc_val = add_mref("java/util/zip/CRC32", "getValue", "()J")
            month_jan = add_fref("java/time/Month", "JANUARY", "Ljava/time/Month;")
            month_val = add_mref("java/time/Month", "getValue", "()I")
            tt_get = add_mref("com/google/gson/reflect/TypeToken", "get", "(Ljava/lang/Class;)Lcom/google/gson/reflect/TypeToken;")
            str_cls = add_cls("java/lang/String")
            return (
                b"\xbb" + struct.pack(">H", pt) + b"\x59\x04\x05\xb7" + struct.pack(">H", pt_init)
                + b"\xb4" + struct.pack(">H", pt_x) + b"\x57"
                + b"\xbb" + struct.pack(">H", crc) + b"\x59\xb7" + struct.pack(">H", crc_init)
                + b"\xb6" + struct.pack(">H", crc_val) + b"\x58"
                + b"\xb2" + struct.pack(">H", month_jan) + b"\xb6" + struct.pack(">H", month_val) + b"\x57"
                + b"\x13" + struct.pack(">H", str_cls) + b"\xb8" + struct.pack(">H", tt_get) + b"\x57"
                + b"\xb1"
            )

        jar_pure = self.tmp / "wave8_pure.jar"
        with zipfile.ZipFile(jar_pure, "w") as zf:
            zf.writestr(
                "com/example/Wave8Pure.class",
                build_raw_class("com/example/Wave8Pure", "run", "()V", setup_wave8_pure),
            )
        res_pure = mod_tier_classifier.classify_jar(jar_pure)
        self.assertEqual(res_pure["tier"], mod_tier_classifier.TIER2_ZERO_JVM_WASM, res_pure)

        # 2. Hybrid dispatch: caller invokes interface with 1 Tier-2 impl + 1 Tier-3 (FileInputStream) impl
        # -> caller stays Tier-2, while BadImpl stays fail-closed Tier-3!
        def setup_good_impl(add_cls, add_fref, add_mref, add_imref):
            return b"\x10\x2a\xac"

        def setup_bad_impl(add_cls, add_fref, add_mref, add_imref):
            fis = add_cls("java/io/FileInputStream")
            fis_init = add_mref("java/io/FileInputStream", "<init>", "(Ljava/lang/String;)V")
            return b"\xbb" + struct.pack(">H", fis) + b"\x59\x01\xb7" + struct.pack(">H", fis_init) + b"\x57\x03\xac"

        def setup_caller(add_cls, add_fref, add_mref, add_imref):
            im = add_imref("com/example/Calc", "calc", "()I")
            return b"\x2a\xb9" + struct.pack(">H", im) + b"\x01\x00\xac"

        jar_hybrid = self.tmp / "wave6_hybrid.jar"
        with zipfile.ZipFile(jar_hybrid, "w") as zf:
            zf.writestr(
                "com/example/Calc.class",
                build_raw_class("com/example/Calc", "calc", "()I", None, access_flags=0x0601, method_flags=0x0401),
            )
            zf.writestr(
                "com/example/GoodImpl.class",
                build_raw_class("com/example/GoodImpl", "calc", "()I", setup_good_impl, interfaces=("com/example/Calc",), method_flags=0x0001),
            )
            zf.writestr(
                "com/example/BadImpl.class",
                build_raw_class("com/example/BadImpl", "calc", "()I", setup_bad_impl, interfaces=("com/example/Calc",), method_flags=0x0001),
            )
            zf.writestr(
                "com/example/Caller.class",
                build_raw_class("com/example/Caller", "call", "(Lcom/example/Calc;)I", setup_caller),
            )
        res_hybrid = mod_tier_classifier.classify_jar(jar_hybrid)
        # Calc (Tier-1 marker/abstract iface) + GoodImpl (Tier-2) + Caller (Tier-2) vs BadImpl (Tier-3)!
        self.assertEqual(res_hybrid[mod_tier_classifier.TIER3_MINIMAL_JVM], 1, res_hybrid)
        self.assertEqual(res_hybrid[mod_tier_classifier.TIER2_ZERO_JVM_WASM], 2, res_hybrid)
        self.assertIn("io_net_process", dict(res_hybrid["top_blockers"]))

    def test_step_b_pillars_1_2_3_and_soundness_boundaries(self) -> None:
        """Step B Pillars 1-3: cold deopt, absent optional deps, JVMS client soundness, Collector.of/StampedLock."""
        def build_class(
            this_class: str,
            methods: list[tuple[int, str, str, object]],
            *,
            super_class: str = "java/lang/Object",
            interfaces: tuple[str, ...] = (),
            access_flags: int = 0x0021,
            annotations: tuple[str, ...] = (),
        ) -> bytes:
            cp: list[bytes] = []

            def add_utf8(s: str) -> int:
                raw = s.encode("utf-8")
                cp.append(b"\x01" + struct.pack(">H", len(raw)) + raw)
                return len(cp)

            def add_cls(name: str) -> int:
                u = add_utf8(name)
                cp.append(b"\x07" + struct.pack(">H", u))
                return len(cp)

            def add_nat(n: str, d: str) -> int:
                nu = add_utf8(n)
                du = add_utf8(d)
                cp.append(b"\x0c" + struct.pack(">HH", nu, du))
                return len(cp)

            def add_fref(o: str, n: str, d: str) -> int:
                c = add_cls(o)
                nt = add_nat(n, d)
                cp.append(b"\x09" + struct.pack(">HH", c, nt))
                return len(cp)

            def add_mref(o: str, n: str, d: str) -> int:
                c = add_cls(o)
                nt = add_nat(n, d)
                cp.append(b"\x0a" + struct.pack(">HH", c, nt))
                return len(cp)

            def add_imref(o: str, n: str, d: str) -> int:
                c = add_cls(o)
                nt = add_nat(n, d)
                cp.append(b"\x0b" + struct.pack(">HH", c, nt))
                return len(cp)

            this_idx = add_cls(this_class)
            super_idx = add_cls(super_class)
            iface_idxs = [add_cls(i) for i in interfaces]
            code_idx = add_utf8("Code")
            rva_idx = add_utf8("RuntimeVisibleAnnotations") if annotations else 0
            anno_idxs = [add_utf8(a) for a in annotations]

            built_methods = []
            for mflags, mname, mdesc, builder in methods:
                mn = add_utf8(mname)
                md = add_utf8(mdesc)
                mcode = builder(add_cls, add_fref, add_mref, add_imref) if builder is not None else None
                built_methods.append((mflags, mn, md, mcode))

            buf = bytearray()
            buf += struct.pack(">IHHH", 0xCAFEBABE, 0, 65, len(cp) + 1)
            for item in cp:
                buf += item
            buf += struct.pack(">HHHH", access_flags, this_idx, super_idx, len(iface_idxs))
            for idx in iface_idxs:
                buf += struct.pack(">H", idx)
            buf += struct.pack(">HH", 0, len(built_methods))
            for mflags, mn, md, mcode in built_methods:
                if mcode is None:
                    buf += struct.pack(">HHHH", mflags, mn, md, 0)
                else:
                    body = struct.pack(">HHI", 8, 4, len(mcode)) + mcode + struct.pack(">HH", 0, 0)
                    buf += struct.pack(">HHHH", mflags, mn, md, 1)
                    buf += struct.pack(">HI", code_idx, len(body)) + body
            if anno_idxs:
                rva_body = bytearray(struct.pack(">H", len(anno_idxs)))
                for ai in anno_idxs:
                    rva_body += struct.pack(">HH", ai, 0)
                buf += struct.pack(">HHI", 1, rva_idx, len(rva_body)) + rva_body
            else:
                buf += struct.pack(">H", 0)
            return bytes(buf)

        def default_init(_c, _f, add_mref, _i) -> bytes:
            obj_init = add_mref("java/lang/Object", "<init>", "()V")
            return b"\x2a\xb7" + struct.pack(">H", obj_init) + b"\xb1"

        # 1. Pillar 1: cold-branch Tier-3 call -> Tier-2 with cold_deopt; unconditional & direct cold IO -> Tier-3!
        def io_body(add_cls, _f, add_mref, _i) -> bytes:
            fis = add_cls("java/io/FileInputStream")
            fis_init = add_mref("java/io/FileInputStream", "<init>", "(Ljava/lang/String;)V")
            return b"\xbb" + struct.pack(">H", fis) + b"\x59\x01\xb7" + struct.pack(">H", fis_init) + b"\x57\x03\xac"

        def cold_caller(_c, _f, add_mref, _i) -> bytes:
            bad_m = add_mref("com/example/BadIo", "boom", "()I")
            # 0: iload_0; 1: ifeq +7 -> 8; 4: invokestatic boom; 7: ireturn; 8: iconst_1; 9: ireturn
            return b"\x1a\x99\x00\x07\xb8" + struct.pack(">H", bad_m) + b"\xac\x04\xac"

        def uncond_caller(_c, _f, add_mref, _i) -> bytes:
            bad_m = add_mref("com/example/BadIo", "boom", "()I")
            return b"\xb8" + struct.pack(">H", bad_m) + b"\xac"

        def direct_cold_io(add_cls, _f, add_mref, _i) -> bytes:
            fis = add_cls("java/io/FileInputStream")
            fis_init = add_mref("java/io/FileInputStream", "<init>", "(Ljava/lang/String;)V")
            # iload_0; ifeq +11; new FIS; dup; aconst_null; invokespecial; pop; iconst_1; ireturn
            return b"\x1a\x99\x00\x0b\xbb" + struct.pack(">H", fis) + b"\x59\x01\xb7" + struct.pack(">H", fis_init) + b"\x57\x04\xac"

        jar_p1 = self.tmp / "step_b_p1.jar"
        with zipfile.ZipFile(jar_p1, "w") as zf:
            zf.writestr("com/example/BadIo.class", build_class("com/example/BadIo", [(0x0009, "boom", "()I", io_body)]))
            zf.writestr("com/example/ColdCaller.class", build_class("com/example/ColdCaller", [(0x0009, "run", "(I)I", cold_caller)]))
            zf.writestr("com/example/UncondCaller.class", build_class("com/example/UncondCaller", [(0x0009, "run", "()I", uncond_caller)]))
            zf.writestr("com/example/DirectColdIo.class", build_class("com/example/DirectColdIo", [(0x0009, "run", "(I)I", direct_cold_io)]))
        res_p1 = mod_tier_classifier.classify_jar(jar_p1)
        self.assertEqual(res_p1[mod_tier_classifier.TIER2_ZERO_JVM_WASM], 1, res_p1)
        self.assertEqual(res_p1["tier2_cold_deopt_trapped_classes"], 1, res_p1)
        self.assertEqual(res_p1[mod_tier_classifier.TIER3_MINIMAL_JVM], 3, res_p1)

        # 2. Pillar 2: absent optional dep (EMI) + cross-loader Fabric intermediary + guarded vs unconditional
        def guarded_emi(_c, _f, add_mref, _i) -> bytes:
            emi = add_mref("dev/emi/emi/api/EmiRegistry", "register", "()V")
            return b"\x1a\x99\x00\x08\xb8" + struct.pack(">H", emi) + b"\x03\xac\x04\xac"

        def uncond_emi(_c, _f, add_mref, _i) -> bytes:
            emi = add_mref("dev/emi/emi/api/EmiRegistry", "register", "()V")
            return b"\xb8" + struct.pack(">H", emi) + b"\x04\xac"

        jar_p2 = self.tmp / "step_b_p2.jar"
        with zipfile.ZipFile(jar_p2, "w") as zf:
            # Plugin implementing absent optional mod interface -> Tier-1 absent_opt
            zf.writestr(
                "com/example/EmiPlugin.class",
                build_class(
                    "com/example/EmiPlugin",
                    [(0x0001, "<init>", "()V", default_init)],
                    interfaces=("dev/emi/emi/api/EmiPlugin",),
                ),
            )
            # Cross-loader Fabric intermediary class -> Tier-1 absent_opt
            zf.writestr(
                "com/example/FabricBridge.class",
                build_class(
                    "com/example/FabricBridge",
                    [(0x0001, "<init>", "()V", default_init)],
                    super_class="net/minecraft/class_310",
                ),
            )
            # Server class guarding EMI behind a branch -> Tier-2 absent_dep_trap
            zf.writestr(
                "com/example/GuardedEmi.class",
                build_class("com/example/GuardedEmi", [(0x0009, "run", "(I)I", guarded_emi)]),
            )
            # Server class unconditionally calling EMI -> Tier-3 (or absent-only body-proven if no other methods)
            # Give it a second live server method so the class stays server-side and fails closed on `run()`!
            zf.writestr(
                "com/example/UncondEmi.class",
                build_class(
                    "com/example/UncondEmi",
                    [
                        (0x0009, "run", "()I", uncond_emi),
                        (0x0009, "serverOk", "()I", lambda *_a: b"\x04\xac"),
                    ],
                ),
            )
        # Open-world single-JAR mode: only cross-loader Fabric intermediary is proven absent;
        # external mod EMI fails closed as unmapped_symbol.
        res_p2_open = mod_tier_classifier.classify_jar(jar_p2, closed_world_optional_deps=False)
        self.assertEqual(res_p2_open["tier1_absent_optional_dep_classes"], 1, res_p2_open)
        self.assertEqual(res_p2_open[mod_tier_classifier.TIER3_MINIMAL_JVM], 2, res_p2_open)
        # Closed-world modpack mode: absent EMI plugin + Fabric bridge -> Tier-1 absent_opt;
        # guarded EMI caller -> Tier-2 absent_dep_trap; unconditional EMI caller -> fail-closed Tier-3!
        res_p2 = mod_tier_classifier.classify_jar(jar_p2, closed_world_optional_deps=True)
        self.assertEqual(res_p2["tier1_absent_optional_dep_classes"], 2, res_p2)
        self.assertEqual(res_p2["tier2_absent_dep_trapped_classes"], 1, res_p2)
        self.assertEqual(res_p2[mod_tier_classifier.TIER3_MINIMAL_JVM], 1, res_p2)

        # 3. Pillar 3 soundness regressions:
        #    (a) Interface with server abstract method + 1 client-descriptor default method MUST stay Tier-2 (NOT client_classes!)
        #    (b) Concrete class with clean public <init>()V + datagen method (`GaugeGenerator` pattern) MUST stay Tier-2
        #        and MUST NOT poison its server caller (`AllBlocks` pattern) into client_classes!
        def call_gauge(add_cls, _f, add_mref, _i) -> bytes:
            g_cls = add_cls("com/example/GaugeGen")
            g_init = add_mref("com/example/GaugeGen", "<init>", "()V")
            return b"\xbb" + struct.pack(">H", g_cls) + b"\x59\xb7" + struct.pack(">H", g_init) + b"\x57\xb1"

        jar_p3 = self.tmp / "step_b_p3_soundness.jar"
        with zipfile.ZipFile(jar_p3, "w") as zf:
            zf.writestr(
                "com/example/ProxyLike.class",
                build_class(
                    "com/example/ProxyLike",
                    [
                        (0x0401, "serverOp", "()I", None),
                        (0x0001, "clientHelper", "(Lnet/minecraft/client/gui/screens/Screen;)V", lambda *_a: b"\xb1"),
                    ],
                    access_flags=0x0601,
                ),
            )
            zf.writestr(
                "com/example/GaugeGen.class",
                build_class(
                    "com/example/GaugeGen",
                    [
                        (0x0001, "<init>", "()V", default_init),
                        (0x0001, "generate", "(Lnet/minecraft/data/DataGenerator;)V", lambda *_a: b"\xb1"),
                    ],
                ),
            )
            zf.writestr(
                "com/example/AllBlocksLike.class",
                build_class(
                    "com/example/AllBlocksLike",
                    [(0x0008, "<clinit>", "()V", call_gauge), (0x0009, "register", "()V", lambda *_a: b"\xb1")],
                ),
            )
        policy = mod_tier_classifier.default_tier2_policy()
        b_p3, ec_p3 = mod_tier_classifier._extract_jar_bundle(jar_p3)
        cl_p3 = mod_tier_classifier._analyze_closure([b_p3], ec_p3, policy, closed_world_optional_deps=True)
        self.assertNotIn("com/example/ProxyLike", cl_p3.client_classes)
        self.assertNotIn("com/example/GaugeGen", cl_p3.client_classes)
        self.assertNotIn("com/example/AllBlocksLike", cl_p3.client_classes)
        res_p3 = mod_tier_classifier.classify_jar(jar_p3)
        self.assertEqual(res_p3[mod_tier_classifier.TIER3_MINIMAL_JVM], 0, res_p3)
        self.assertEqual(res_p3[mod_tier_classifier.TIER2_ZERO_JVM_WASM], 3, res_p3)

        # 4. Step B pure intrinsics: StampedLock & Collector.of promote to Tier-2; ThreadPoolExecutor stays Tier-3.
        def stamped_body(add_cls, _f, add_mref, _i) -> bytes:
            sl = add_cls("java/util/concurrent/locks/StampedLock")
            sl_init = add_mref("java/util/concurrent/locks/StampedLock", "<init>", "()V")
            sl_opt = add_mref("java/util/concurrent/locks/StampedLock", "tryOptimisticRead", "()J")
            sl_val = add_mref("java/util/concurrent/locks/StampedLock", "validate", "(J)Z")
            return (
                b"\xbb" + struct.pack(">H", sl)
                + b"\x59\xb7" + struct.pack(">H", sl_init)
                + b"\x59\xb6" + struct.pack(">H", sl_opt)
                + b"\xb6" + struct.pack(">H", sl_val)
                + b"\xac"
            )

        def collector_of_body(_c, add_fref, _m, add_imref) -> bytes:
            ch_f = add_fref(
                "java/util/stream/Collector$Characteristics",
                "UNORDERED",
                "Ljava/util/stream/Collector$Characteristics;",
            )
            c_of = add_imref(
                "java/util/stream/Collector",
                "of",
                "(Ljava/util/function/Supplier;Ljava/util/function/BiConsumer;Ljava/util/function/BinaryOperator;[Ljava/util/stream/Collector$Characteristics;)Ljava/util/stream/Collector;",
            )
            return b"\xb2" + struct.pack(">H", ch_f) + b"\x57\x01\x01\x01\x01\xb8" + struct.pack(">H", c_of) + b"\xb0"

        def bad_tpe_body(_c, _f, add_mref, _i) -> bytes:
            tpe = add_mref("java/util/concurrent/ThreadPoolExecutor", "execute", "(Ljava/lang/Runnable;)V")
            return b"\x01\x01\xb6" + struct.pack(">H", tpe) + b"\xb1"

        jar_intr = self.tmp / "step_b_intrinsics.jar"
        with zipfile.ZipFile(jar_intr, "w") as zf:
            zf.writestr("com/example/LockOk.class", build_class("com/example/LockOk", [(0x0009, "ok", "()Z", stamped_body)]))
            zf.writestr(
                "com/example/CollectorOk.class",
                build_class("com/example/CollectorOk", [(0x0009, "mk", "()Ljava/util/stream/Collector;", collector_of_body)]),
            )
            zf.writestr("com/example/BadTpe.class", build_class("com/example/BadTpe", [(0x0009, "bad", "()V", bad_tpe_body)]))
        res_intr = mod_tier_classifier.classify_jar(jar_intr)
        self.assertEqual(res_intr[mod_tier_classifier.TIER2_ZERO_JVM_WASM], 2, res_intr)
        self.assertEqual(res_intr[mod_tier_classifier.TIER3_MINIMAL_JVM], 1, res_intr)


if __name__ == "__main__":
    unittest.main()
