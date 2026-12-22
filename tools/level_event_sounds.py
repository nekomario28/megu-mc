#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Export the pinned 1.21.1 level-event sound facts.

    level_event_sounds.py --write [--jar PATH] [--mappings PATH]
    level_event_sounds.py --verify
    level_event_sounds.py --dump SECTION

`--write` produces the artifact `assets/level_event_sounds_1211.json` (a local
generator output that `.gitignore` keeps out of the index, exactly like every
other `assets/**/*_1211*` table) and `tools/level_event_sounds.pin.json`, the
tracked digest manifest with no content in it. Production Rust reads the
artifact at runtime; it never carries a copy of the facts.

The facts, and the vanilla objects the bytecode tier reads:

  events        one row per `LevelRenderer.levelEvent`/`globalLevelEvent`
                switch case: the event id, the `LevelEvent` constant that
                names it, the `SoundEvents` entry the case plays (resolved
                through `SoundEvents.<clinit>`, i.e. the `ResourceLocation`
                path the field was registered with), the `SoundSource` the
                call passes and that source's ordinal, the volume and pitch
                the bytecode pushes (a number, or `null` plus the expression
                the bytecode computes), and whether the case goes through
                `globalLevelEvent`.

Both `LevelRenderer` methods are read from the pinned client jar, so the row
set is the jar's own switch table rather than a list of ids anyone typed.
`LevelEvent` supplies the constant names (`javap -constants` values),
`SoundSource` its ordinals (`<clinit>` order, which is the wire category id),
and `SoundEvents` the sound paths.

A case whose sound is not a constant carries the resolver that produces it,
instead of a guessed name:

  block_sound_group:<member>
                      the case reads a `SoundType` getter (`getBreakSound` ->
                      `break`), so the sound is the destroyed block state's own
                      sound group — the `data` field. Megu resolves it through
                      `assets/block_sound_facts_1211.json`
  jukebox_song        the case reads `JukeboxSong.soundEvent()` from the
                      jukebox-song registry entry `data` names
  sound_stop          the case stops a sound instance instead of starting one
  external            the case hands the position to another class (the
                      composter, the trial spawner); `delegates` names the
                      official owner and method, so the gap stays legible

Each row also names where its volume and pitch come from (`floats`), because
`null` alone cannot say whether a case plays at the default volume or whether
the fact belongs to someone else: `handler` (the case pushes both, as a literal
or a named expression), `event_data` (the case computes them from the event's
`data` field, which only a live level can evaluate), `stop` (the case stops a
sound instead of starting one) or `delegate` (another owner plays it).

A float the case computes is recorded twice: `volume_formula`/`pitch_formula`
is the Java source a human reads, and `volume_term`/`pitch_term` is the same
expression as the tree a consumer evaluates — `{"literal": x}`,
`{"random": true}` (one `RandomSource.nextFloat()` draw), `{"sound_group":
"volume"|"pitch"}` (the destroyed state's `SoundType` scalar) and
`{"op": "+"|"-"|"*"|"/", "left": T, "right": T}`. No runtime parses Java.

`--verify` regenerates in memory and compares against the pin, and against the
artifact when one is present, so a hand edit or a drifted jar/mappings fails
the run. Exit status: 0 match, 1 mismatch, 2 invalid input (including a
missing bytecode input, which is never reported as a pass).
"""

import argparse
import hashlib
import json
import os
import re
import shutil
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from vanilla_graphics_facts import (  # noqa: E402
    Bytecode, FactsError, Jar, Mappings, fail, field_descriptor, method_name,
    sha256_file)

ROOT = Path(__file__).resolve().parent.parent
ASSET = ROOT / "assets/level_event_sounds_1211.json"
PIN = ROOT / "tools/level_event_sounds.pin.json"
EXTRACTOR = "tools/level_event_sounds.py"
EXTRACTOR_VERSION = 1
SCHEMA_FORMAT = 1
MC_VERSION = "1.21.1"
CLIENT_JAR_SHA1 = "30c73b1c5da787909b2f73340419fdf13b9def88"

# Where a row's volume and pitch come from. `handler` is the only one that
# carries both: the level-event case itself pushed them, as a literal or as an
# expression over the case's random source. Every other row states whose fact
# the floats are, so a consumer never reads a missing float as a default.
FLOAT_SOURCES = ("handler", "event_data", "delegate", "stop")

# Discovery order for the two inputs. Neither is content and neither is
# committed: the pinned client jar is a download and the official mappings are
# not redistributable, so every entry below is a place this checkout's fixtures
# are known to keep them. A run without either fails closed and lists the paths
# it tried instead of reporting a pass.
JAR_ENV = "MEGU_VANILLA_CLIENT_JAR"
MAPPINGS_ENV = "MEGU_VANILLA_MAPPINGS"
JAR_CANDIDATES = (
    "~/.minecraft/versions/megu-1.21.1/megu-1.21.1.jar",
    "~/.cache/megu-audit/client-1.21.1.jar",
    "~/.cache/mc-spine-audit/load/vanilla/versions/1.21.1/client-1.21.1.jar",
)
MAPPINGS_CANDIDATES = (
    "~/.cache/megu-audit/client-1.21.1.txt",
    "~/.cache/megu-work/mc121/client.txt",
    "/data/tmp/client.txt",
)


def resolve_input(explicit, candidates, env, flag):
    """The input a run reads: the flag, the env var, or the first candidate.

    A missing input is never a pass, so an exhausted candidate list reports
    every path it tried alongside the two ways to name the input directly.
    """
    if explicit is not None:
        return Path(explicit)
    named = os.environ.get(env)
    if named:
        return Path(named)
    tried = [Path(candidate).expanduser() for candidate in candidates]
    for candidate in tried:
        if candidate.is_file():
            return candidate
    fail(f"no pinned {'client jar' if flag == 'jar' else 'mappings'} at "
         f"{', '.join(str(candidate) for candidate in tried)} "
         f"(pass --{flag} or set {env})")


def default_jar():
    return resolve_input(None, JAR_CANDIDATES, JAR_ENV, "jar")


def default_mappings():
    return resolve_input(None, MAPPINGS_CANDIDATES, MAPPINGS_ENV, "mappings")

# The classes the bytecode tier reads, by the official name the mappings
# resolve. Nothing below pins an obfuscated name: `resolve_classes` inverts the
# pinned mappings, so a mapping change either resolves or fails closed.
CLASSES = {
    "level_renderer": "net.minecraft.client.renderer.LevelRenderer",
    "level_event": "net.minecraft.world.level.block.LevelEvent",
    "sound_events": "net.minecraft.sounds.SoundEvents",
    "sound_source": "net.minecraft.sounds.SoundSource",
    "sound_event": "net.minecraft.sounds.SoundEvent",
    "sound_manager": "net.minecraft.client.sounds.SoundManager",
    "sound_type": "net.minecraft.world.level.block.SoundType",
    "jukebox_song": "net.minecraft.world.item.JukeboxSong",
    "simple_sound_instance":
        "net.minecraft.client.resources.sounds.SimpleSoundInstance",
    "block_pos": "net.minecraft.core.BlockPos",
    "random_source": "net.minecraft.util.RandomSource",
}

DERIVATION = {
    "bytecode": (
        "tools/level_event_sounds.py disassembles the pinned 1.21.1 client jar's "
        "LevelRenderer.levelEvent/globalLevelEvent with `javap -p -c -constants`, "
        "resolves every class, field and method through the pinned official "
        "mappings, and evaluates each switch case's stack to recover the sound "
        "event, sound source, volume and pitch the case actually passes"
    ),
    "resource": (
        "the same jar's LevelEvent constant values (javap -constants), "
        "SoundSource declaration order (<clinit>) and SoundEvents registration "
        "paths (<clinit>) supply the names, ordinals and ResourceLocations"
    ),
}

PIN_NOTE = (
    "Digests only: the generated artifact itself is a local output that .gitignore keeps out "
    "of the index, the same as every other assets/**/*_1211* table. "
    "tools/level_event_sounds.py --verify regenerates from the pinned jar and fails when "
    "either the artifact or this manifest no longer matches the generator."
)

# --- javap grammar ---------------------------------------------------------

METHOD_HEADER = re.compile(r"^  (?P<signature>\S[^;]*);$")
CLASS_HEADER = re.compile(r"^(?:public |final |abstract )*class [\w$]+"
                          r"(?: extends (?P<parent>[\w$.]+))?", re.MULTILINE)

INSTRUCTION = re.compile(r"^\s+(?P<offset>\d+): (?P<opcode>\S+)(?: +(?P<operand>.*))?$")
SWITCH_ROW = re.compile(r"^\s+(?P<key>-?\d+|default): (?P<target>\d+)$")
CONSTANT_FIELD = re.compile(r"^\s+public static final int (?P<name>[\w$]+) = (?P<value>-?\d+);$")
FIELD_REF = re.compile(r"// Field (?:([\w$]+)\.)?([\w$]+):")
METHOD_REF = re.compile(
    r'// (?:Interface)?Method (?:([\w$/]+)\.)?([\w$]+|"<\w+>"):(\([^)]*\)\S+)')
STRING_COMMENT = re.compile(r"// String (.+)$")
FLOAT_COMMENT = re.compile(r"// float (\S+)$")
DOUBLE_COMMENT = re.compile(r"// double (\S+)$")
INT_COMMENT = re.compile(r"// int (-?\d+)$")
DYNAMIC_INDEX = re.compile(r"InvokeDynamic #(\d+)")

LOADS = ("ldc", "ldc_w", "ldc2_w")
FCONST = {"fconst_0": 0.0, "fconst_1": 1.0, "fconst_2": 2.0}
ICONST = {"iconst_m1": -1, "iconst_0": 0, "iconst_1": 1, "iconst_2": 2,
          "iconst_3": 3, "iconst_4": 4, "iconst_5": 5}
DCONST = {"dconst_0": 0.0, "dconst_1": 1.0}
FLOAT_OPS = {"fadd": "+", "fsub": "-", "fmul": "*", "fdiv": "/"}
INT_OPS = {"iadd": "+", "isub": "-", "imul": "*", "idiv": "/", "iand": "&", "ishr": ">>"}
DOUBLE_OPS = {"dadd": "+", "dsub": "-", "dmul": "*", "ddiv": "/"}
COMPARE = {"if_icmpeq": "==", "if_icmpne": "!=", "if_icmplt": "<", "if_icmpge": ">=",
           "if_icmpgt": ">", "if_icmple": "<="}
UNARY_COMPARE = {"ifeq": ("==", 0), "ifne": ("!=", 0), "iflt": ("<", 0),
                 "ifge": (">=", 0), "ifgt": (">", 0), "ifle": ("<=", 0)}
INVOKES = ("invokevirtual", "invokestatic", "invokeinterface", "invokespecial")
RETURNS = ("return", "areturn", "ireturn", "freturn", "dreturn", "lreturn", "athrow")


def parse_instructions(text):
    """javap `-p -c` text -> {signature: [(offset, opcode, operand|switch dict)]}.

    `vanilla_graphics_facts.parse_methods` stops at a `lookupswitch` table
    because the table's rows are not instructions; the level-event dispatch is
    exactly such a table, so it is read here.
    """
    methods = {}
    lines = text.splitlines()
    index = 0
    while index < len(lines):
        header = METHOD_HEADER.match(lines[index])
        if not header or index + 1 >= len(lines) or lines[index + 1].strip() != "Code:":
            index += 1
            continue
        signature = header.group("signature").strip()
        body = []
        index += 2
        while index < len(lines):
            match = INSTRUCTION.match(lines[index])
            if not match:
                if not lines[index].strip():
                    index += 1
                    continue
                break
            opcode = match.group("opcode")
            operand = (match.group("operand") or "").strip()
            offset = int(match.group("offset"))
            index += 1
            if opcode in ("lookupswitch", "tableswitch"):
                rows, default = [], None
                while index < len(lines):
                    row = SWITCH_ROW.match(lines[index])
                    if row:
                        if row.group("key") == "default":
                            default = int(row.group("target"))
                        else:
                            rows.append((int(row.group("key")), int(row.group("target"))))
                        index += 1
                        continue
                    if lines[index].strip() == "}":
                        index += 1
                    break
                operand = {"rows": rows, "default": default}
            body.append((offset, opcode, operand))
        if signature in methods:
            fail(f"javap printed method {signature} twice")
        methods[signature] = body
    return methods


def descriptor_types(descriptor):
    """`(Ljd;Lavo;Lavq;FFZ)V` -> ['Ljd;', 'Lavo;', 'Lavq;', 'F', 'F', 'Z']."""
    end = descriptor.find(")")
    params = descriptor[1:end] if end > 0 else ""
    types = []
    index = 0
    while index < len(params):
        start = index
        while params[index] == "[":
            index += 1
        if params[index] == "L":
            index = params.find(";", index) + 1
        else:
            index += 1
        types.append(params[start:index])
    return types


def number_text(value):
    """A float as Java source spells it: `1.0`, `0.2`, `10.0`."""
    if value == int(value) and abs(value) < 1e9:
        return f"{int(value)}.0"
    return repr(value)


PRIMITIVES = {"I": "int", "F": "float", "Z": "boolean", "D": "double",
              "B": "byte", "S": "short", "C": "char", "J": "long", "V": "void"}


def descriptor_params(descriptor):
    """`(Ljd;Lavo;)V` -> ['jd', 'avo'], the way javap prints a signature."""
    params = []
    for kind in descriptor_types(descriptor):
        if kind.startswith("["):
            params.append(kind)
        elif kind.startswith("L"):
            params.append(kind[1:-1])
        else:
            params.append(PRIMITIVES.get(kind, kind))
    return params


def printed_params(signature):
    """`public void a(jm<cuv>, jd)` -> ['jm', 'jd']."""
    params = signature.split("(", 1)[1].rstrip(")").strip()
    params = re.sub(r"<[^<>]*>", "", params)
    return [part.strip() for part in params.split(",")] if params else []


# --- symbolic evaluation ---------------------------------------------------
#
# One switch case is a straight-line block: push the position, push the sound,
# push the source, push volume and pitch, call. Recovering volume and pitch
# means tracking the stack, so the evaluator carries the few symbolic kinds the
# facts need instead of a full JVM interpreter.

class Sound:
    """A `SoundEvents` field pushed by `getstatic`."""

    __slots__ = ("field",)

    def __init__(self, field):
        self.field = field


class Source:
    """A `SoundSource` constant pushed by `getstatic`."""

    __slots__ = ("field",)

    def __init__(self, field):
        self.field = field


class Expr:
    """A float computed from literals, `RandomSource.nextFloat` and a sound group.

    `text` is the Java source a human reads; `term` is the same expression in
    the shape a consumer evaluates, so no runtime has to parse the text:

      {"literal": 0.4}          a pushed number
      {"random": true}          one `RandomSource.nextFloat()` draw
      {"sound_group": "volume"} the destroyed block state's `SoundType` scalar
      {"op": "+", "left": T, "right": T}
    """

    __slots__ = ("text", "term")

    def __init__(self, text, term):
        self.text = text
        self.term = term


def literal_term(value):
    """One number as an evaluable term."""
    return {"literal": float(value)}


def random_term():
    """One `RandomSource.nextFloat()` draw."""
    return {"random": True}


class Opaque:
    """A value only a call can explain: `(owner, method)` of the call."""

    __slots__ = ("owner", "method")

    def __init__(self, owner, method):
        self.owner = owner
        self.method = method


class Parameter(Opaque):
    """One of a method's own arguments, still opaque to every branch.

    Carrying the parameter's index is what lets a factory's `fload_1` arrive at
    the call site as "the second argument the caller pushed" instead of a value
    no one can name.
    """

    __slots__ = ("index",)

    def __init__(self, owner, method, index):
        super().__init__(owner, method)
        self.index = index


def parameter_locals(descriptor, receiver):
    """{local slot: `Parameter`} over a method's parameters.

    Long and double parameters hold two local slots, so a parameter's slot and
    its index are not the same number.
    """
    locals_ = {0: Opaque("this", "this")} if receiver else {}
    slot = 1 if receiver else 0
    for index, kind in enumerate(descriptor_types(descriptor)):
        locals_[slot] = Parameter("argument", "argument", index)
        slot += 2 if kind in ("J", "D") else 1
    return locals_


def flatten(value):
    """A pushed value as (literal-or-None, formula-or-None, term-or-None)."""
    if isinstance(value, Expr):
        return None, value.text, value.term
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        return float(value), None, None
    return None, None, None


class Frame:
    """One method invocation: locals, stack, and the facts the block yields."""

    STEPS = 400000
    LOOP_LIMIT = 64
    atmosphere = None

    def __init__(self, owner, body, entry, locals_):
        self.owner = owner
        self.body = body
        self.offsets = {offset: index for index, (offset, _, _) in enumerate(body)}
        self.entry = entry
        self.locals = dict(locals_)
        self.stack = []
        self.plays = []
        self.stops = 0
        self.calls = []
        self.steps = Frame.STEPS
        self.loops = {}
        self.field_writes = []
        self.delegations = []

    def run(self):
        """Evaluate the block, unrolling each loop a bounded number of times.

        A case like `PARTICLES_SCULK_CHARGE` iterates `Direction.values()`,
        whose length is not a bytecode constant, so the same backward jump can
        repeat forever. Every sound a loop would play it plays on the first
        iteration, so `LOOP_LIMIT` iterations answer the case's facts without
        pretending to know the loop bound.
        """
        index = self.offsets.get(self.entry)
        while index is not None and 0 <= index < len(self.body):
            self.steps -= 1
            if self.steps <= 0:
                fail(f"{self.owner}: case evaluation did not converge")
            offset, opcode, operand = self.body[index]
            index += 1
            jump = self.step(offset, opcode, operand)
            if jump == "return":
                return
            if jump is not None:
                if jump not in self.offsets:
                    return
                target = self.offsets[jump]
                if target <= index:
                    self.loops[jump] = self.loops.get(jump, 0) + 1
                    if self.loops[jump] > Frame.LOOP_LIMIT:
                        return
                index = target

    # -- operand helpers --

    def pop(self):
        return self.stack.pop() if self.stack else None

    def push_constant(self, operand):
        match = STRING_COMMENT.search(operand)
        if match:
            self.stack.append(match.group(1))
            return
        match = FLOAT_COMMENT.search(operand)
        if match:
            self.stack.append(float(match.group(1).rstrip("f")))
            return
        match = DOUBLE_COMMENT.search(operand)
        if match:
            self.stack.append(float(match.group(1).rstrip("d")))
            return
        match = INT_COMMENT.search(operand)
        if match:
            self.stack.append(int(match.group(1)))
            return
        self.stack.append(None)

    def push_static(self, operand, atmosphere):
        match = FIELD_REF.search(operand)
        if not match:
            self.stack.append(None)
            return
        owner = match.group(1) or self.owner
        field = match.group(2)
        if owner == atmosphere["sound_events"]:
            self.stack.append(Sound(field))
        elif owner == atmosphere["sound_source"]:
            self.stack.append(Source(field))
        else:
            self.stack.append(None)

    # -- one instruction --

    def step(self, offset, opcode, operand):
        atmosphere = self.atmosphere
        if opcode in ICONST:
            self.stack.append(ICONST[opcode])
        elif opcode in ("bipush", "sipush"):
            match = INT_COMMENT.search(operand)
            self.stack.append(int(match.group(1)) if match else int(operand))
        elif opcode in DCONST:
            self.stack.append(DCONST[opcode])
        elif opcode in FCONST:
            self.stack.append(FCONST[opcode])
        elif opcode in LOADS:
            self.push_constant(operand)
        elif opcode == "aconst_null":
            self.stack.append(None)
        elif opcode in ("iload", "lload", "fload", "dload", "aload"):
            self.stack.append(self.locals.get(int(operand)))
        elif re.fullmatch(r"[iafd]load_\d", opcode):
            self.stack.append(self.locals.get(int(opcode[-1])))
        elif opcode in ("istore", "lstore", "fstore", "dstore", "astore"):
            self.locals[int(operand)] = self.pop()
        elif re.fullmatch(r"[iafd]store_\d", opcode):
            self.locals[int(opcode[-1])] = self.pop()
        elif opcode == "dup":
            if not self.stack:
                fail(f"{self.owner} @{offset}: dup on an empty stack")
            self.stack.append(self.stack[-1])
        elif opcode == "pop":
            self.pop()
        elif opcode == "pop2":
            self.pop()
            if self.stack:
                self.pop()
        elif opcode == "iinc":
            match = re.match(r"(?P<slot>\d+),\s*(?P<delta>-?\d+)", operand)
            if not match:
                fail(f"{self.owner} @{offset}: unreadable iinc {operand!r}")
            slot = int(match.group("slot"))
            current = self.locals.get(slot)
            self.locals[slot] = (current if isinstance(current, int) else 0) + int(
                match.group("delta"))
        elif opcode in FLOAT_OPS or opcode in INT_OPS or opcode in DOUBLE_OPS:
            right = self.pop()
            left = self.pop()
            operator = FLOAT_OPS.get(opcode) or DOUBLE_OPS.get(opcode) or INT_OPS[opcode]
            self.stack.append(arithmetic(operator, left, right, opcode[0] != "i"))
        elif opcode == "fneg":
            value = self.pop()
            self.stack.append(
                Expr("-" + value.text,
                     {"op": "*", "left": literal_term(-1.0), "right": value.term})
                if isinstance(value, Expr) else None)
        elif opcode in ("i2f", "i2d", "f2d", "d2f", "i2b", "i2s", "i2l", "l2i"):
            self.stack.append(self.pop())
        elif opcode == "instanceof":
            self.pop()
            self.stack.append(None)
        elif opcode == "checkcast":
            pass
        elif opcode == "new":
            self.stack.append(None)
        elif opcode in ("arraylength", "aaload", "aastore", "iastore"):
            self.pop()
            if opcode in ("aaload", "aastore", "iastore"):
                self.pop()
            if opcode == "aaload":
                self.stack.append(None)
        elif opcode == "getstatic":
            self.push_static(operand, atmosphere)
        elif opcode == "getfield":
            self.pop()
            match = FIELD_REF.search(operand)
            self.stack.append(Opaque((match.group(1) or self.owner) if match else self.owner,
                                     match.group(2) if match else "?"))
        elif opcode == "putfield":
            value = self.pop()
            self.pop()
            match = FIELD_REF.search(operand)
            if match is not None:
                self.field_writes.append(
                    (match.group(1) or self.owner, match.group(2), value))
        elif opcode == "putstatic":
            self.pop()
        elif opcode == "invokedynamic":
            match = DYNAMIC_INDEX.search(operand)
            self.calls.append(("lambda", int(match.group(1)) if match else -1, None))
        elif opcode in INVOKES:
            return self.invoke(offset, opcode, operand)
        elif opcode == "goto":
            return int(operand)
        elif opcode in COMPARE or opcode in UNARY_COMPARE:
            return self.branch(opcode, operand)
        elif opcode in ("ifnull", "ifnonnull"):
            # A field read on the live object is non-null: the guards it feeds
            # (`if (this.level == null) return;`) are the renderer's own.
            null = not isinstance(self.pop(), Opaque)
            if opcode == "ifnull" and not null:
                return None
            if opcode == "ifnonnull" and null:
                return None
            return int(operand)
        elif opcode in ("if_acmpeq", "if_acmpne"):
            right = self.pop()
            left = self.pop()
            if left is None or right is None or left is not right:
                return None
            return int(operand) if opcode == "if_acmpeq" else None
        elif opcode in ("fcmpg", "fcmpl", "dcmpg", "dcmpl"):
            right = self.pop()
            left = self.pop()
            self.stack.append(floating_compare(opcode, left, right))
        elif opcode in RETURNS:
            return "return"
        else:
            fail(f"{self.owner} @{offset}: unhandled opcode {opcode}")
        return None

    def branch(self, opcode, operand):
        target = int(operand)
        if opcode in COMPARE:
            right = self.pop()
            left = self.pop()
            outcome = compare(COMPARE[opcode], left, right)
        else:
            operator, literal = UNARY_COMPARE[opcode]
            outcome = compare(operator, self.pop(), literal)
        if outcome is None:
            return None
        return target if outcome else None

    def invoke(self, offset, opcode, operand):
        match = METHOD_REF.search(operand)
        if not match:
            fail(f"{self.owner} @{offset}: unreadable method reference {operand!r}")
        owner = match.group(1) or self.owner
        name = match.group(2)
        descriptor = match.group(3)
        args = descriptor_types(descriptor)
        values = [self.pop() for _ in range(len(args))][::-1]
        if opcode in ("invokevirtual", "invokeinterface", "invokespecial"):
            self.pop()
        named = self.atmosphere["mappings"].try_overload_name(owner, name, descriptor)
        if opcode == "invokespecial" and name == '"<init>"':
            self.delegations.append((owner, descriptor, values))
        if owner == self.atmosphere["sound_manager"] and named == "stop":
            self.stops += 1
            return None
        sound_event = "L" + self.atmosphere["sound_event"] + ";"
        if sound_event in args:
            self.record_play(owner, name, descriptor, args, values)
            return None
        if owner == self.atmosphere["random_source"] and descriptor.endswith(")F"):
            self.stack.append(Expr("randFloat()", random_term()))
            return None
        if owner == self.atmosphere["sound_type"] and descriptor.endswith(")F"):
            # `SoundType.getVolume()`/`getPitch()`: the group's own scalars, so
            # a case that plays the destroyed block's sound keeps the formula
            # the vanilla source applies to them.
            if named is not None:
                member = named.removeprefix("get").lower()
                self.stack.append(Expr("sound_group." + member, {"sound_group": member}))
                return None
        self.calls.append((owner, name, descriptor))
        if not descriptor.endswith(")V"):
            self.stack.append(Opaque(owner, name))
        return None

    def record_play(self, owner, name, descriptor, args, values):
        sound_event = "L" + self.atmosphere["sound_event"] + ";"
        sound_source = "L" + self.atmosphere["sound_source"] + ";"
        sound_index = args.index(sound_event)
        source_index = args.index(sound_source) if sound_source in args else None
        base = max(sound_index, -1 if source_index is None else source_index)
        floats = [index for index in range(base + 1, len(args)) if args[index] == "F"]
        delays = [index for index in range(base + 1, len(args)) if args[index] == "Z"]
        sound = values[sound_index]
        source = values[source_index] if source_index is not None else None
        delay = values[delays[0]] if delays else None
        self.plays.append({
            "call": (owner, name, descriptor),
            "args": values,
            "sound_field": sound.field if isinstance(sound, Sound) else None,
            "producer": (sound.owner, sound.method) if isinstance(sound, Opaque) else None,
            "source_field": source.field if isinstance(source, Source) else None,
            "volume": flatten(values[floats[0]]) if len(floats) > 0 else (None, None, None),
            "pitch": flatten(values[floats[1]]) if len(floats) > 1 else (None, None, None),
            "distance_delay": delay if isinstance(delay, int) else None,
        })


def arithmetic(operator, left, right, floating):
    if floating:
        if (isinstance(left, (int, float)) and isinstance(right, (int, float))
                and not isinstance(left, bool) and not isinstance(right, bool)):
            left, right = float(left), float(right)
            if operator == "+":
                return left + right
            if operator == "-":
                return left - right
            if operator == "*":
                return left * right
            if operator == "/":
                return left / right if right else None
            return None
        left_text = (left.text if isinstance(left, Expr) else
                     number_text(float(left)) if isinstance(left, (int, float)) else None)
        right_text = (right.text if isinstance(right, Expr) else
                      number_text(float(right)) if isinstance(right, (int, float)) else None)
        if left_text is None or right_text is None:
            return None
        return Expr(f"({left_text}{operator}{right_text})",
                    {"op": operator,
                     "left": left.term if isinstance(left, Expr) else literal_term(left),
                     "right": right.term if isinstance(right, Expr) else literal_term(right)})
    if isinstance(left, int) and isinstance(right, int):
        if operator == "+":
            return left + right
        if operator == "-":
            return left - right
        if operator == "*":
            return left * right
        if operator == "/":
            return left // right if right else None
        if operator == "&":
            return left & right
        if operator == ">>":
            return left >> right
    return None


def compare(operator, left, right):
    if not isinstance(left, (int, float)) or not isinstance(right, (int, float)):
        return None
    return {"==": left == right, "!=": left != right, "<": left < right,
            ">=": left >= right, ">": left > right, "<=": left <= right}[operator]


def floating_compare(opcode, left, right):
    """`dcmpg`/`fcmpl`: -1, 0 or 1, `g`/`l` deciding the NaN answer."""
    if not isinstance(left, (int, float)) or not isinstance(right, (int, float)):
        return None
    if left != left or right != right:
        return 1 if opcode.endswith("g") else -1
    return (left > right) - (left < right)


# --- pinned inputs ---------------------------------------------------------

def resolve_classes(mappings):
    """{role: obf} for every class this tier reads, from the mappings alone."""
    by_name = {named: obf for obf, named in mappings.classes.items()}
    resolved = {}
    for role, named in CLASSES.items():
        obf = by_name.get(named)
        if obf is None:
            fail(f"pinned mappings do not name {named}")
        resolved[role] = obf
    return resolved


def level_event_constants(text, mappings, obf):
    """{value: `LevelEvent` field name} from the class's int constants."""
    values = {}
    for line in text.splitlines():
        match = CONSTANT_FIELD.match(line)
        if not match:
            continue
        name = mappings.try_named_field(obf, match.group("name"))
        if name is None:
            fail(f"pinned mappings do not name {obf}.{match.group('name')}")
        value = int(match.group("value"))
        if value in values:
            fail(f"two LevelEvent constants share the value {value}")
        values[value] = name
    if not values:
        fail("LevelEvent carries no int constants")
    return values


def sound_sources(body, mappings, obf):
    """([{id, name}] in `<clinit>` order, {field: row}).

    The declaration order is the enum ordinal, which is the wire category id
    the sound packets carry.
    """
    rows = []
    by_field = {}
    for _, opcode, operand in body:
        if opcode != "putstatic":
            continue
        match = FIELD_REF.search(operand)
        if not match or match.group(2) == "$VALUES":
            continue
        if not operand.rstrip().endswith(":L" + obf + ";"):
            continue
        name = mappings.try_named_field(obf, match.group(2))
        if name is None:
            fail(f"pinned mappings do not name {obf}.{match.group(2)}")
        row = {"id": len(rows), "name": name}
        rows.append(row)
        by_field[match.group(2)] = row
    if not rows:
        fail("SoundSource declares no constants")
    return rows, by_field


def sound_event_names(body):
    """{`SoundEvents` field: registered `SoundEvent` path} from `<clinit>`."""
    names = {}
    pending = None
    for _, opcode, operand in body:
        if opcode in LOADS:
            match = STRING_COMMENT.search(operand)
            pending = match.group(1) if match else None
            continue
        if opcode != "putstatic":
            continue
        match = FIELD_REF.search(operand)
        name, pending = pending, None
        if match is None or name is None:
            continue
        names.setdefault(match.group(2), name)
    if not names:
        fail("SoundEvents registers no named sound event")
    return names


# --- extraction ------------------------------------------------------------

class Extractor:
    """The renderer's two handlers, read once and evaluated per switch case."""

    def __init__(self, bytecode, mappings, obf):
        self.bytecode = bytecode
        self.mappings = mappings
        self.obf = obf
        self.renderer = obf["level_renderer"]
        self.body = parse_instructions(bytecode.text(self.renderer))
        self.supers = {}
        self.atmosphere = {
            "mappings": mappings,
            "sound_events": obf["sound_events"],
            "sound_source": obf["sound_source"],
            "sound_event": obf["sound_event"],
            "sound_manager": obf["sound_manager"],
            "sound_type": obf["sound_type"],
            "random_source": obf["random_source"],
        }
        self._bodies = {}
        self.handler_name = None

    def lambda_bodies(self):
        """The handler's own lambda bodies (`lambda$levelEvent$8`, ...).

        `javap -v`'s bootstrap table is what a lambda is called through, but
        the mapping already names the compiler-generated methods after the
        handler that declares them, so the class's own naming is the index.
        """
        if self.handler_name is None:
            fail("a case reached its lambdas before a handler was selected")
        prefix = f"lambda${self.handler_name}$"
        named_to_obf = {named: obf for obf, named in self.mappings.classes.items()}
        bodies = []
        for obf, entries in self.mappings.methods.get(self.renderer, {}).items():
            for entry in entries:
                if not method_name(entry).startswith(prefix):
                    continue
                descriptor = field_descriptor(entry, named_to_obf)
                if descriptor is None:
                    continue
                body = self.try_body_of(obf, descriptor)
                if body is not None:
                    bodies.append(body)
        return bodies

    def methods(self, owner):
        if owner not in self._bodies:
            self._bodies[owner] = parse_instructions(self.bytecode.text(owner))
        return self._bodies[owner]

    def frame(self, body, entry, locals_):
        frame = Frame(self.renderer, body, entry, locals_)
        frame.atmosphere = self.atmosphere
        return frame

    def handler(self, official_name):
        """The switch-carrying handler body for `levelEvent`/`globalLevelEvent`."""
        obf_name = self.mappings.method_obf(self.renderer, official_name)
        block_pos = self.obf["block_pos"]
        wanted = f"int,{block_pos},int"
        candidates = [(signature, body) for signature, body in self.body.items()
                      if signature.split("(")[0].split()[-1] == obf_name
                      and signature.split("(", 1)[1].replace(" ", "").rstrip(");")
                      == wanted]
        if len(candidates) != 1:
            fail(f"{official_name}{wanted} is not a single method: "
                 f"{[signature for signature, _ in candidates]}")
        body = candidates[0][1]
        switch = next(((offset, operand) for offset, opcode, operand in body
                       if opcode == "lookupswitch"), None)
        if switch is None:
            fail(f"{official_name} carries no switch table")
        self.handler_name = official_name
        return body, switch[1]["rows"]

    def case_frame(self, body, target, event_id):
        return self.frame(body, target, {0: None, 1: event_id, 2: None, 3: None})

    def follow(self, frame, event_id):
        """Evaluate the in-class methods a sound-less case hands off to.

        A case that plays no constant sound either starts one through a helper
        (`playJukeboxSong`) or stops one (`stopJukeboxSong`). The handoff is
        found statically — the callee whose own bytecode carries a sound call —
        so a helper that only formats particles is never evaluated, and a
        helper two hops away (the stop path) is still reached.
        """
        for body in self.sound_bodies(list(frame.calls), event_id):
            merge(frame, self.evaluate(body, event_id))

    def sound_bodies(self, calls, event_id, depth=2):
        """In-class bodies reachable from `calls` that carry a sound call."""
        found = []
        pending = []
        for owner, name, descriptor in calls:
            if owner == "lambda":
                for body in self.lambda_bodies():
                    pending.append((body, depth - 1))
            elif owner == self.renderer and descriptor is not None:
                body = self.try_body_of(name, descriptor)
                if body is not None:
                    pending.append((body, depth - 1))
        seen = set()
        while pending:
            body, remaining = pending.pop()
            key = id(body)
            if key in seen:
                continue
            seen.add(key)
            if self.carries_sound(body):
                found.append(body)
                continue
            if remaining <= 0:
                continue
            for _, opcode, operand in body:
                if opcode != "invokevirtual" and opcode != "invokespecial":
                    continue
                match = METHOD_REF.search(operand)
                if match is None or (match.group(1) or self.renderer) != self.renderer:
                    continue
                callee = self.try_body_of(match.group(2), match.group(3))
                if callee is not None:
                    pending.append((callee, remaining - 1))
        return found

    def carries_sound(self, body):
        """Whether one method's own bytecode plays or stops a sound."""
        sound_event = "L" + self.obf["sound_event"] + ";"
        for _, opcode, operand in body:
            if opcode not in INVOKES:
                continue
            match = METHOD_REF.search(operand)
            if match is None:
                continue
            if sound_event in match.group(3):
                return True
            owner = match.group(1) or self.renderer
            if owner == self.obf["sound_manager"] and self.atmosphere[
                    "mappings"].try_overload_name(owner, match.group(2),
                                                  match.group(3)) == "stop":
                return True
        return False

    def body_of(self, name, descriptor, event_id):
        """The one in-class method `name` at exactly `descriptor`."""
        body = self.try_body_of(name, descriptor)
        if body is None:
            fail(f"level event {event_id}: {name}{descriptor} is not a method of "
                 f"{self.mappings.named_class(self.renderer)}")
        return body

    def try_body_of(self, name, descriptor):
        """The body of `name` at `descriptor`, or None when this class lacks it."""
        wanted = descriptor_params(descriptor)
        found = [body for signature, body in self.body.items()
                 if signature.split("(")[0].split()[-1] == name
                 and printed_params(signature) == wanted]
        return found[0] if len(found) == 1 else None

    def constructor_float_slots(self, owner, descriptor):
        """{`volume`|`pitch`: parameter index} for one constructor."""
        slots = self.constructor_slots(owner, descriptor)
        if len(slots) != 2:
            fail(f"{self.mappings.named_class(owner)}{descriptor} stores "
                 f"{sorted(slots)}; expected both volume and pitch")
        return slots

    def constructor_slots(self, owner, descriptor):
        """{`volume`|`pitch`: parameter index} the constructor chain stores.

        `AbstractSoundInstance` stores the two floats it is handed in its
        `volume` and `pitch` fields, so the `fload` a `putfield` reads is the
        parameter the constructor treats as that field — which is how
        `forLocalAmbience(sound, pitch, volume)` gets its arguments back in
        order. `SimpleSoundInstance` does not write those fields itself: it
        delegates through four constructors first, so each `this(...)` hop is
        followed and the parameter the outermost constructor was handed is
        carried to the store that ends up naming it.
        """
        wanted = descriptor_params(descriptor)
        bodies = [body for signature, body in self.methods(owner).items()
                  if printed_params(signature) == wanted]
        if len(bodies) != 1:
            fail(f"{self.mappings.named_class(owner)}{descriptor} is "
                 f"{len(bodies)} constructors, expected one")
        frame = Frame(owner, bodies[0], 0, parameter_locals(descriptor, True))
        frame.atmosphere = self.atmosphere
        frame.run()
        slots = {}
        for field_owner, field, value in frame.field_writes:
            named = self.field_name(field_owner, field)
            if named in ("volume", "pitch") and isinstance(value, Parameter):
                slots[named] = value.index
        if len(slots) == 2:
            return slots
        for callee, callee_descriptor, values in frame.delegations:
            if callee != owner or callee_descriptor == descriptor:
                continue
            for named, index in self.constructor_slots(callee, callee_descriptor).items():
                value = values[index] if index < len(values) else None
                if isinstance(value, Parameter):
                    slots[named] = value.index
        return slots

    def field_name(self, owner, field):
        """The mapped name of `field` on `owner`, following the superclasses.

        A fieldref names the class the bytecode was compiled against, which can
        be a subclass of the class that declares the field: `SimpleSoundInstance`
        keeps the two floats it is handed in `AbstractSoundInstance`'s `volume`
        and `pitch`. The mappings key a field by its declaring class, so the
        name is read from whichever class in the chain declares it.
        """
        names = {named for named in (self.mappings.try_named_field(candidate, field)
                                     for candidate in self.hierarchy(owner))
                 if named is not None}
        return names.pop() if len(names) == 1 else None

    def hierarchy(self, owner):
        """`owner` and the superclasses the pinned jar carries."""
        chain = []
        while owner is not None and owner not in chain:
            chain.append(owner)
            owner = self.superclass(owner)
        return chain

    def superclass(self, owner):
        """The class `owner` extends, or None when the jar does not carry it."""
        if owner not in self.supers:
            parent = None
            header = CLASS_HEADER.search(self.bytecode.text(owner))
            if header is not None:
                candidate = header.group("parent")
                if candidate and self.bytecode.jar.has(candidate + ".class"):
                    parent = candidate
            self.supers[owner] = parent
        return self.supers[owner]

    def evaluate(self, body, event_id):
        """Run one handed-off body with opaque arguments."""
        try:
            inner = self.frame(body, 0, {})
            inner.run()
        except FactsError as error:
            fail(f"level event {event_id}: {error}")
        return inner


def merge(into, other):
    into.plays.extend(other.plays)
    into.stops += other.stops
    into.calls.extend(other.calls)


def dedupe_plays(plays):
    """Collapse a case's branch alternatives that all play the same event."""
    unique = {}
    for play in plays:
        key = (play["sound_field"], play["producer"], play["source_field"], play["call"])
        unique.setdefault(key, play)
    return list(unique.values())


def sound_type_member(extractor, producer, frame):
    """`SoundType.c` -> the group member the getter reads (`break`)."""
    owner = extractor.obf["sound_type"]
    calls = [(call_owner, name, descriptor)
             for call_owner, name, descriptor in frame.calls
             if call_owner == owner]
    if producer is not None and producer[0] == owner:
        calls.insert(0, (producer[0], producer[1], None))
    for _call_owner, name, descriptor in calls:
        named = extractor.mappings.try_overload_name(owner, name, descriptor)
        if named is None:
            continue
        member = named.removeprefix("get").removesuffix("Sound").lower()
        if member:
            return member
    return None


def data_resolver(extractor, play, frame):
    """What produces a case's non-constant sound.

    A `Holder` unwrap hides the real origin behind `Holder.get()`, so the
    classes the case itself touches answer first, and only a distinct producer
    (the brushable block, for instance) is named by its own call.
    """
    producer = play["producer"]
    touched = {extractor.mappings.named_class(owner) for owner, _, _ in frame.calls
               if owner != "lambda"}
    if CLASSES["jukebox_song"] in touched:
        return "jukebox_song"
    if CLASSES["sound_type"] in touched:
        member = sound_type_member(extractor, producer, frame)
        if member is None:
            fail("a SoundType-driven case names no group getter")
        return f"block_sound_group:{member}"
    if producer is not None:
        return "call:" + (extractor.mappings.named_class(producer[0]) or producer[0])
    return "call:?"


def external_call(extractor, frame):
    """The first call in the case that hands the position to another class."""
    mappings = extractor.mappings
    skipped = set(extractor.obf.values())
    for owner, name, descriptor in frame.calls:
        if owner in skipped or "/" in owner or owner == "lambda":
            continue
        if name in ('"<init>"', '"<clinit>"'):
            continue
        named = mappings.named_class(owner)
        if named is None:
            continue
        method = mappings.try_overload_name(owner, name, descriptor)
        return {"owner": named, "method": method or name}
    return None


def in_class_helper(extractor, frame):
    """The in-class method a sound-less case hands off to."""
    for owner, name, descriptor in frame.calls:
        if owner != extractor.renderer or name in ('"<init>"', '"<clinit>"'):
            continue
        method = extractor.mappings.try_overload_name(owner, name, descriptor)
        return {"owner": extractor.mappings.named_class(owner), "method": method or name}
    return None


def factory_facts(extractor, play, sources, event_id):
    """Source and volume/pitch a `SimpleSoundInstance` factory fixes.

    `LevelRenderer` plays 1010 and 1032 through a factory (`forJukeboxSong`,
    `forLocalAmbience`) that takes no `SoundSource` and whose own arguments are
    not the constructor's: `forLocalAmbience(sound, pitch, volume)` passes them
    in the other order. The factory body is therefore evaluated with symbolic
    parameters, and the constructor's `volume`/`pitch` fields say which of its
    float slots is which; a slot the factory filled from its own parameter is
    then read back as the argument the level event pushed.
    """
    owner_obf, name, descriptor = play["call"]
    named = extractor.mappings.named_class(owner_obf)
    if named != CLASSES["simple_sound_instance"]:
        fail(f"level event {event_id}: a source-less sound call on {named} is not a "
             "SimpleSoundInstance factory")
    wanted = descriptor_params(descriptor)
    bodies = [(signature, body) for signature, body in extractor.methods(owner_obf).items()
              if signature.split("(")[0].split()[-1] == name
              and printed_params(signature) == wanted]
    if len(bodies) != 1:
        fail(f"level event {event_id}: {named}.{name}{descriptor} is "
             f"{len(bodies)} methods, expected one")
    signature, body = bodies[0]
    if " static " not in signature:
        fail(f"level event {event_id}: {named}.{name}{descriptor} is not static, so "
             "its arguments do not start at slot zero")
    probe = Frame(owner_obf, body, 0, parameter_locals(descriptor, False))
    probe.atmosphere = extractor.atmosphere
    probe.run()
    built = [entry for entry in probe.delegations if entry[0] == owner_obf]
    if not built:
        fail(f"level event {event_id}: {named}.{name} builds no sound instance")
    _, constructor, values = built[0]
    slots = extractor.constructor_float_slots(owner_obf, constructor)
    kinds = descriptor_types(constructor)
    source_index = next((index for index, kind in enumerate(kinds)
                         if kind == "L" + extractor.obf["sound_source"] + ";"), None)
    source = values[source_index] if source_index is not None else None
    if not isinstance(source, Source):
        fail(f"level event {event_id}: {named}.{name} pins no SoundSource")
    row = sources.get(source.field)
    if row is None:
        fail(f"level event {event_id}: {source.field} is not a SoundSource constant")
    return ((row["name"], row["id"]),
            factory_float(values, slots, "volume", play["args"]),
            factory_float(values, slots, "pitch", play["args"]))


def factory_float(values, slots, field, arguments):
    """One float a factory hands its sound instance, as the caller passed it.

    The factory's own float is either a literal or one of its parameters, and a
    parameter is the argument the level event pushed — the factory itself never
    decides a volume or a pitch.
    """
    if field not in slots or slots[field] >= len(values):
        return (None, None, None)
    value = values[slots[field]]
    if isinstance(value, Parameter):
        value = arguments[value.index] if value.index < len(arguments) else None
    return flatten(value)


def classify(extractor, event_id, frame, constants, sources, name_of, global_event):
    """Turn one evaluated case into the artifact's row."""
    plays = dedupe_plays(frame.plays)
    row = {
        "id": event_id,
        "constant": constants.get(event_id),
        "global": global_event,
        "sound": None,
        "source": None,
        "source_id": None,
        "volume": None,
        "pitch": None,
        "volume_formula": None,
        "pitch_formula": None,
        "volume_term": None,
        "pitch_term": None,
        "distance_delay": None,
        "floats": None,
        "data_dependent": False,
        "resolver": None,
        "delegates": None,
    }
    if len(plays) == 1:
        play = plays[0]
        row["volume"], row["volume_formula"], row["volume_term"] = play["volume"]
        row["pitch"], row["pitch_formula"], row["pitch_term"] = play["pitch"]
        row["distance_delay"] = play["distance_delay"]
        if play["source_field"] is not None:
            source = sources.get(play["source_field"])
            if source is None:
                fail(f"level event {event_id}: {play['source_field']} is not a "
                     "SoundSource constant")
            row["source"], row["source_id"] = source["name"], source["id"]
        else:
            (row["source"], row["source_id"]), (
                row["volume"], row["volume_formula"], row["volume_term"]), (
                row["pitch"], row["pitch_formula"], row["pitch_term"]) = factory_facts(
                    extractor, play, sources, event_id)
        row["floats"] = "handler" if all(
            row[key] is not None or row[key + "_formula"] is not None
            for key in ("volume", "pitch")) else "event_data"
        if play["sound_field"] is not None:
            name = name_of.get(play["sound_field"])
            if name is None:
                fail(f"level event {event_id}: SoundEvents.{play['sound_field']} "
                     "carries no registered name")
            row["sound"] = name
        else:
            row["data_dependent"] = True
            row["resolver"] = data_resolver(extractor, play, frame)
        return row
    row["data_dependent"] = True
    if frame.stops:
        row["resolver"] = "sound_stop"
        row["floats"] = "stop"
        return row
    delegates = external_call(extractor, frame) or in_class_helper(extractor, frame)
    row["resolver"] = "external" if delegates else "no_sound"
    row["delegates"] = delegates
    row["floats"] = "delegate"
    return row


def event_rows(extractor, constants, sources, name_of):
    rows = {}
    for official, global_event in (("levelEvent", False), ("globalLevelEvent", True)):
        body, switch = extractor.handler(official)
        for event_id, target in switch:
            if event_id in rows:
                fail(f"level event {event_id} is in both switch tables")
            frame = extractor.case_frame(body, target, event_id)
            try:
                frame.run()
            except FactsError as error:
                fail(f"level event {event_id}: {error}")
            if not frame.plays:
                extractor.follow(frame, event_id)
            rows[event_id] = classify(extractor, event_id, frame, constants,
                                      sources, name_of, global_event)
    return rows


def build(jar_path, mappings_path):
    payload = Path(jar_path).read_bytes()
    Jar(payload)  # fails closed on a jar that is not the pinned client build
    mappings = Mappings(Path(mappings_path).read_text())
    obf = resolve_classes(mappings)
    work = Path(tempfile.mkdtemp(prefix="mc-level-event-sounds-",
                                 dir=os.environ.get("TMPDIR") or tempfile.gettempdir()))
    try:
        bytecode = Bytecode(payload, work)
        extractor = Extractor(bytecode, mappings, obf)
        sound_source_body = parse_instructions(
            bytecode.text(obf["sound_source"])).get("static {}")
        sound_events_body = parse_instructions(
            bytecode.text(obf["sound_events"])).get("static {}")
        if sound_source_body is None or sound_events_body is None:
            fail("SoundSource/SoundEvents carry no static initializer")
        constants = level_event_constants(bytecode.text(obf["level_event"]),
                                          mappings, obf["level_event"])
        sources, source_of_field = sound_sources(sound_source_body, mappings,
                                                 obf["sound_source"])
        names = sound_event_names(sound_events_body)
        rows = event_rows(extractor, constants, source_of_field, names)
    finally:
        shutil.rmtree(work, ignore_errors=True)
    events = [rows[event] for event in sorted(rows)]
    facts = {
        "format": SCHEMA_FORMAT,
        "extractor_version": EXTRACTOR_VERSION,
        "generated_by": EXTRACTOR,
        "minecraft": MC_VERSION,
        "jar_sha1": CLIENT_JAR_SHA1,
        "mappings_sha256": sha256_file(Path(mappings_path)),
        "about": (
            "The sound half of the vanilla 1.21.1 level-event handler: one row per "
            "LevelRenderer.levelEvent/globalLevelEvent switch case carrying the sound "
            "event, sound source, volume and pitch that case actually passes, the "
            "LevelEvent constant that names it, a resolver for the events whose "
            "sound is the destroyed block state's sound group or a jukebox song "
            "instead of a constant, and the owner each row's volume and pitch come "
            "from. Every value is disassembled from the pinned "
            "client jar and resolved through the pinned official mappings."),
        "derivation": DERIVATION,
        "sound_sources": sources,
        "counts": {
            "events": len(events),
            "constant_sound": sum(1 for row in events if row["sound"] is not None),
            "data_dependent": sum(1 for row in events if row["data_dependent"]),
            "global": sum(1 for row in events if row["global"]),
        },
        "events": events,
    }
    validate(facts)
    return facts


def validate_term(term, event_id, field):
    """One float term is a shape a consumer can evaluate, and nothing else."""
    if not isinstance(term, dict):
        fail(f"level event {event_id}: {field} term is not an object")
    if "literal" in term:
        if not isinstance(term["literal"], float):
            fail(f"level event {event_id}: {field} term literal is not a number")
    elif "random" in term:
        if term["random"] is not True:
            fail(f"level event {event_id}: {field} term random is not a draw")
    elif "sound_group" in term:
        if term["sound_group"] not in ("volume", "pitch"):
            fail(f"level event {event_id}: {field} term names "
                 f"{term['sound_group']!r} of a sound group")
    elif "op" in term:
        if term["op"] not in ("+", "-", "*", "/"):
            fail(f"level event {event_id}: {field} term op {term['op']!r}")
        validate_term(term.get("left"), event_id, field)
        validate_term(term.get("right"), event_id, field)
    else:
        fail(f"level event {event_id}: {field} term carries no kind: {sorted(term)}")


def validate(facts):
    if facts["jar_sha1"] != CLIENT_JAR_SHA1:
        fail("artifact jar_sha1 is not the pinned client jar")
    events = facts["events"]
    if len(events) < 40:
        fail(f"artifact carries {len(events)} level events, expected the jar's full "
             "switch set")
    seen = set()
    for row in events:
        if row["id"] in seen:
            fail(f"level event {row['id']} is duplicated")
        seen.add(row["id"])
        if row["sound"] is not None and row["data_dependent"]:
            fail(f"level event {row['id']} carries a sound and a data resolver")
        if row["sound"] is None and row["resolver"] is None:
            fail(f"level event {row['id']} carries neither a sound nor a resolver")
        if row["sound"] is not None:
            if not row["sound"] or ":" in row["sound"] or "/" in row["sound"]:
                fail(f"level event {row['id']} carries an unqualified sound name "
                     f"{row['sound']!r}")
            if row["source"] is None or row["source_id"] is None:
                fail(f"level event {row['id']} carries no sound source")
            if not 0 <= row["source_id"] < len(facts["sound_sources"]):
                fail(f"level event {row['id']} carries an out-of-range source id")
            if facts["sound_sources"][row["source_id"]]["name"] != row["source"]:
                fail(f"level event {row['id']} names a source that is not its id")
        for field in ("volume", "pitch"):
            value = row[field]
            if value is not None and not isinstance(value, float):
                fail(f"level event {row['id']} has a non-float {field}")
        if row["floats"] not in FLOAT_SOURCES:
            fail(f"level event {row['id']} names no float source ({row['floats']!r})")
        named = [key for key in ("volume", "pitch")
                 if row[key] is not None or row[key + "_formula"] is not None]
        if row["floats"] == "handler" and len(named) != 2:
            fail(f"level event {row['id']} claims the handler's floats but carries "
                 f"{named}")
        if row["floats"] != "handler" and named:
            fail(f"level event {row['id']} carries {named} from {row['floats']}")
        if row["floats"] == "event_data" and row["source"] is None:
            fail(f"level event {row['id']} names no sound source for a data-derived "
                 "float")
        if row["floats"] == "stop" and row["resolver"] != "sound_stop":
            fail(f"level event {row['id']} claims to stop a sound it does not stop")
        for field in ("volume", "pitch"):
            term = row[field + "_term"]
            if row[field] is not None and term is not None:
                fail(f"level event {row['id']} carries both a {field} literal and a "
                     "term")
            if term is None:
                continue
            if row[field + "_formula"] is None:
                fail(f"level event {row['id']} carries a {field} term with no formula")
            validate_term(term, row["id"], field)
    if not any(row["global"] for row in events):
        fail("artifact carries no globalLevelEvent rows")
    if not any(row["sound"] for row in events):
        fail("artifact carries no constant sound")


def render(facts):
    return json.dumps(facts, indent=1, sort_keys=True, ensure_ascii=False) + "\n"


def manifest(facts, rendered):
    return json.dumps({
        "artifact": ASSET.relative_to(ROOT).as_posix(),
        "artifact_bytes": len(rendered.encode()),
        "artifact_sha256": hashlib.sha256(rendered.encode()).hexdigest(),
        "extractor": EXTRACTOR,
        "extractor_version": EXTRACTOR_VERSION,
        "format": SCHEMA_FORMAT,
        "jar_sha1": facts["jar_sha1"],
        "mappings_sha256": facts["mappings_sha256"],
        "minecraft": facts["minecraft"],
        "note": PIN_NOTE,
    }, indent=2) + "\n"


def verify(jar, mappings):
    facts = build(jar, mappings)
    rendered = render(facts)
    pin = json.loads(PIN.read_text(encoding="utf-8")) if PIN.is_file() else None
    expected = json.loads(manifest(facts, rendered))
    problems = []
    if pin is None:
        problems.append(f"missing {PIN.relative_to(ROOT).as_posix()}")
    else:
        for key, value in expected.items():
            if pin.get(key) != value:
                problems.append(f"{key}: pin {pin.get(key)!r} != generated {value!r}")
    if ASSET.is_file() and ASSET.read_text(encoding="utf-8") != rendered:
        problems.append(f"{ASSET.name} differs from the pinned classes")
    if problems:
        for problem in problems:
            print(f"level event sounds: FAIL {problem}", file=sys.stderr)
        return 1
    print(f"level event sounds: {expected['artifact_bytes']} bytes match "
          f"({facts['counts']['events']} events, "
          f"{facts['counts']['constant_sound']} with a constant sound)")
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--write", action="store_true")
    mode.add_argument("--verify", action="store_true")
    mode.add_argument("--dump", metavar="SECTION")
    parser.add_argument("--jar", type=Path)
    parser.add_argument("--mappings", type=Path)
    args = parser.parse_args()
    try:
        if args.dump:
            artifact = json.loads(ASSET.read_text(encoding="utf-8"))
            if args.dump not in artifact:
                fail(f"no section {args.dump}")
            print(json.dumps(artifact[args.dump], indent=1))
            return 0
        jar = resolve_input(args.jar, JAR_CANDIDATES, JAR_ENV, "jar")
        mappings = resolve_input(args.mappings, MAPPINGS_CANDIDATES, MAPPINGS_ENV,
                                 "mappings")
        if args.verify:
            return verify(jar, mappings)
        facts = build(jar, mappings)
        rendered = render(facts)
        ASSET.write_text(rendered, encoding="utf-8")
        PIN.write_text(manifest(facts, rendered), encoding="utf-8")
        print(f"level event sounds: wrote {ASSET.relative_to(ROOT).as_posix()} "
              f"({len(rendered.encode())} bytes, {facts['counts']['events']} events) "
              f"and {PIN.relative_to(ROOT).as_posix()}")
        return 0
    except (OSError, FactsError, ValueError) as error:
        print(f"level event sounds: FAIL {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
