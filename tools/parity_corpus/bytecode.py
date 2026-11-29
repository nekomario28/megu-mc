# SPDX-License-Identifier: LGPL-3.0-or-later
"""Bytecode oracle: the pinned Mojang mappings plus a `javap` reader.

A JSON member can only answer a question vanilla authored as data. The facts
that live in code instead — `EntityType` dimensions, `MapColor` slots, the
scoreboard's display-slot names and NBT keys — are read from the JAR's class
files, disassembled by `javap`, and resolved to official names through the
pinned proguard mappings.

The mappings are not redistributable, so they are a user-supplied local input.
When they are absent the corpora that need them fail closed rather than
guessing an obfuscated name: an obf name is not stable across builds, and
`EntityType` is whichever letter this build happened to use.
"""

import os
import re
import shutil
import subprocess
import tempfile
from dataclasses import dataclass
from pathlib import Path

from .jar import Jar

DEFAULT_MAPPINGS_ENV = "MEGU_VANILLA_MAPPINGS"
DEFAULT_MAPPINGS_PATH = Path.home() / ".cache/megu-audit/client-1.21.1.txt"

_CLASS_LINE = re.compile(r"^(?P<named>[^\s#][^\s]*)\s+->\s+(?P<obf>[^\s:]+):$")
_MEMBER_LINE = re.compile(r"^\s+\S+:\S+:(?P<sig>\S+)\s+->\s+(?P<obf>\S+)$")
_FIELD_TAIL = re.compile(r"(?P<named>[\w$]+)$")

#: `javap -p` declaration: modifiers+type then the member name.
_DECLARATION = re.compile(r"^\s{2}(?P<prefix>[^=;{}]+?)\s+(?P<name>[A-Za-z_$][\w$]*);$")
#: `javap -p -c` instruction line.
_INSTRUCTION = re.compile(r"^\s+(?P<offset>\d+):\s+(?P<opcode>\S+)(?:\s+(?P<operand>#?[\w.$/-]+))?"
                          r"(?:,\s+\d+)?\s*(?://\s*(?P<comment>.*))?$")
_STRING_COMMENT = re.compile(r"^String\s+(?P<value>.*)$")
_FLOAT_COMMENT = re.compile(r"^float\s+(?P<value>[-+0-9.eE]+)f?$")


class BytecodeError(Exception):
    """The bytecode oracle is unusable: absent mappings, missing class, no javap."""


def default_mappings():
    override = os.environ.get(DEFAULT_MAPPINGS_ENV)
    return Path(override) if override else DEFAULT_MAPPINGS_PATH


class Mappings:
    """Pinned official mappings, `obf -> named`, with the inverse lookup.

    Methods may be overloaded, so an obf name keeps every candidate; the
    accessors demand one distinct answer and fail closed otherwise, which is
    what stops a renamed member from silently mapping to the wrong one.
    """

    def __init__(self, path=None):
        self.path = Path(path) if path is not None else default_mappings()
        if not self.path.is_file():
            raise BytecodeError(f"mappings absent: {self.path}")
        self.classes = {}
        self.fields = {}
        methods = {}
        owner = None
        for line in self.path.read_text(encoding="utf-8", errors="replace").splitlines():
            if not line.strip() or line.startswith("#"):
                continue
            match = _CLASS_LINE.match(line)
            if match:
                owner = match.group("obf")
                self.classes[owner] = match.group("named")
                self.fields.setdefault(owner, {})
                methods.setdefault(owner, {})
                continue
            match = _MEMBER_LINE.match(line)
            if not match or owner is None:
                continue
            signature = match.group("sig")
            if "(" in signature:
                methods[owner].setdefault(match.group("obf"), []).append(signature)
            else:
                tail = _FIELD_TAIL.search(signature)
                if tail:
                    self.fields[owner].setdefault(match.group("obf"), []).append(tail.group("named"))
        self.methods = methods
        self._by_name = {named: obf for obf, named in self.classes.items()}

    def obf_class(self, named):
        """The build's obfuscated name for an official class name."""
        obf = self._by_name.get(named)
        if obf is None:
            raise BytecodeError(f"pinned mappings do not name {named}")
        return obf

    def named_class(self, obf):
        return self.classes.get(obf)

    def field_name(self, owner, obf):
        """The official name of one obfuscated field, or None."""
        names = sorted(set(self.fields.get(owner, {}).get(obf, [])))
        return names[0] if len(names) == 1 else None


@dataclass(frozen=True)
class Instruction:
    """One `javap -c` line: the offset, the mnemonic, the operand and the comment."""

    offset: int
    opcode: str
    operand: str
    comment: str

    def constant(self):
        """`("string", value)` / `("float", f)` / `("int", n)` / None.

        Covers the pushes a builder-call scan needs to read an argument list:
        `ldc`/`ldc_w` constants and the `fconst`/`iconst`/`bipush` shorthands.
        """
        if self.opcode in ("ldc", "ldc_w", "ldc2_w"):
            match = _STRING_COMMENT.search(self.comment)
            if match:
                return "string", match.group("value")
            match = _FLOAT_COMMENT.search(self.comment)
            if match:
                return "float", float(match.group("value"))
            if self.comment.startswith("int "):
                return "int", int(self.comment[4:].strip())
            return None
        if self.opcode == "fconst_0":
            return "float", 0.0
        if self.opcode == "fconst_1":
            return "float", 1.0
        if self.opcode == "fconst_2":
            return "float", 2.0
        if self.opcode == "iconst_m1":
            return "int", -1
        if self.opcode.startswith("iconst_"):
            return "int", int(self.opcode.split("_", 1)[1])
        if self.opcode in ("bipush", "sipush") and self.operand:
            return "int", int(self.operand)
        return None

    def field_ref(self):
        """`("Field a:Lbsx;", "a", "Lbsx;")` for a field access, else None."""
        return member_ref(self.comment, "Field")

    def method_ref(self):
        """`("Method bsx$a.a:(FF)Lbsx$a;", owner, name, descriptor)` or None."""
        return member_ref(self.comment, "Method")


def simple_type(raw):
    """`jm<eqo>` -> `jm`; the erasure of a declared field type."""
    return raw.split("<", 1)[0]


def member_ref(comment, kind):
    """Parse `Method owner.name:(args)ret` / `Field owner.name:desc` comments."""
    prefix = kind + " "
    if not comment.startswith(prefix):
        return None
    body = comment[len(prefix):]
    if kind == "Method":
        open_paren = body.find("(")
        if open_paren < 0:
            return None
        head, descriptor = body[:open_paren].rstrip(":"), body[open_paren:]
        owner, _, name = head.rpartition(".")
        # javap quotes the angle-bracket members: `Method exx."<init>":(...)V`.
        return owner, name.strip('"'), descriptor
    owner, _, tail = body.rpartition(":")
    name = owner.rpartition(".")[2]
    return name, tail


class Bytecode:
    """`javap` over one JAR, with a private extraction directory.

    Class files are extracted on demand and cached: the corpora read a handful
    of classes, and re-extracting a 38 KiB class per query would be the only
    slow part of the run.
    """

    def __init__(self, jar, mappings, javap=None):
        if not isinstance(jar, Jar):
            raise BytecodeError("Bytecode needs a Jar")
        if not isinstance(mappings, Mappings):
            raise BytecodeError("Bytecode needs the pinned Mappings")
        self.jar = jar
        self.mappings = mappings
        self.javap = javap or shutil.which("javap")
        if self.javap is None:
            raise BytecodeError("javap is not on PATH; the bytecode oracle cannot run")
        self._dir = None
        self._text = {}
        self._declared = {}
        self._blocks = {}

    def close(self):
        if self._dir is not None:
            shutil.rmtree(self._dir, ignore_errors=True)
            self._dir = None

    def __enter__(self):
        return self

    def __exit__(self, *_exc):
        self.close()
        return False

    def _class_file(self, obf):
        member = obf + ".class"
        if not self.jar.has(member):
            raise BytecodeError(f"oracle JAR has no class {member}")
        if self._dir is None:
            self._dir = tempfile.mkdtemp(prefix="megu-parity-javap-")
        target = Path(self._dir) / member
        if not target.is_file():
            target.write_bytes(self.jar.read(member))
        return target

    def _run(self, obf, flags):
        target = self._class_file(obf)
        try:
            result = subprocess.run(
                [self.javap, *flags, str(target)],
                capture_output=True, text=True, timeout=120, check=False,
            )
        except (OSError, subprocess.TimeoutExpired) as error:
            raise BytecodeError(f"javap failed on {obf}: {error}") from error
        if result.returncode != 0:
            raise BytecodeError(f"javap failed on {obf}: {result.stderr.strip()}")
        return result.stdout

    def text(self, obf):
        """The full `javap -p -c` disassembly, cached."""
        if obf not in self._text:
            self._text[obf] = self._run(obf, ("-p", "-c"))
        return self._text[obf]

    def declared_fields(self, obf):
        """`[(raw type, name)]` for the class's declared fields.

        The raw generic text is kept (`jm<eqo>`) because a registry field is a
        `Holder<MapDecorationType>` and the generic argument is the only place
        the class says *which* registry it holds. `simple_type` strips it when a
        corpus wants the erasure.

        Read from `javap -p` rather than the instruction stream: the field
        declaration is where a class states its own shape, so a corpus can ask
        "how many `MapColor` instances does `MapColor` declare" without guessing
        at a `putstatic` count that also covers its helper arrays.
        """
        if obf not in self._declared:
            rows = []
            for line in self._run(obf, ("-p",)).splitlines():
                match = _DECLARATION.match(line)
                if not match:
                    continue
                prefix = match.group("prefix").split()
                if not prefix:
                    continue
                rows.append((prefix[-1], match.group("name")))
            self._declared[obf] = rows
        return self._declared[obf]

    def instructions(self, obf):
        """Every instruction of the class, in declaration order."""
        rows = []
        for line in self.text(obf).splitlines():
            match = _INSTRUCTION.match(line)
            if not match:
                continue
            rows.append(Instruction(
                offset=int(match.group("offset")),
                opcode=match.group("opcode"),
                operand=match.group("operand") or "",
                comment=(match.group("comment") or "").strip(),
            ))
        return rows

    def method_blocks(self, obf):
        """`{header: [Instruction]}` for every method `javap -c` prints.

        A header is a line at exactly two spaces of indentation that ends with
        `;` (`public static void main(java.lang.String[]);`, `static {};`), and
        its block runs until the next header. Splitting this way is what lets a
        corpus read one `<clinit>` or one enum constructor instead of the whole
        class's instruction stream.
        """
        if obf in self._blocks:
            return self._blocks[obf]
        blocks = {}
        header = None
        for line in self.text(obf).splitlines():
            if re.match(r"^ {2}\S.*;$", line) and ("(" in line or line.strip() == "static {};"):
                header = line.strip().rstrip(";")
                blocks.setdefault(header, [])
                continue
            if header is None:
                continue
            match = _INSTRUCTION.match(line)
            if match:
                blocks[header].append(Instruction(
                    offset=int(match.group("offset")),
                    opcode=match.group("opcode"),
                    operand=match.group("operand") or "",
                    comment=(match.group("comment") or "").strip(),
                ))
        self._blocks[obf] = blocks
        return blocks

    def method_instructions(self, obf, needle):
        """The instructions of the first method whose header contains `needle`."""
        for header, rows in self.method_blocks(obf).items():
            if needle in header:
                return rows
        raise BytecodeError(f"{obf}: no method header contains {needle!r}")

    def string_constants(self, obf):
        """Every `ldc String` constant in the class, in bytecode order."""
        values = []
        for instruction in self.instructions(obf):
            constant = instruction.constant()
            if constant is not None and constant[0] == "string":
                values.append(constant[1])
        return values


__all__ = [
    "DEFAULT_MAPPINGS_ENV",
    "DEFAULT_MAPPINGS_PATH",
    "Bytecode",
    "BytecodeError",
    "Instruction",
    "Mappings",
    "default_mappings",
    "member_ref",
    "simple_type",
]
