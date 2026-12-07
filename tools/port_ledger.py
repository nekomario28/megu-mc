#!/usr/bin/env python3
"""Resolve a vanilla `Class.method` to the one Rust symbol that owns its port.

The failure this exists for: one wave ports `FarmBlock.randomTick` into
`world_mechanisms.rs`, a later wave grows a second implementation somewhere else,
and both are called canonical because nobody can name the first. The ledger is a
flat file on purpose - it is a claim about the code, so it is checked against the
code: every owner file must exist, its symbol must still be a whole token in that
file, and no vanilla name may carry two owners.

Commands
    port_ledger.py where MapItem.update    # -> src/map_data.rs:580  map_tick_map
    port_ledger.py --verify                # exit 1 when a claim no longer holds
    port_ledger.py --list                  # every entry, sorted by vanilla name
    port_ledger.py --audit-gaps            # run float, drift, and stale gap detectors
    port_ledger.py --check-float           # check f32-widened-to-f64 literal mismatches
    port_ledger.py --check-drift           # check missing vanilla IDs / numeric constants
    port_ledger.py --check-stale           # check stale Rust & vanilla citations
    port_ledger.py --self-test             # offline unit self-test for all gap detectors

`--root` and `--ledger` point the tool at another checkout, which is how the
planted-fault controls in `tests/port_ledger_test.py` break a single claim
without touching the real ledger.
"""
import argparse
import json
import math
import os
from pathlib import Path
import re
import struct
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
LEDGER = ROOT / "tools/port_ledger.json"
# The vanilla surface a caller can name: `Class` for a whole-class owner (a
# provider, a manager) or `Class.method` for one member.
VANILLA = re.compile(r"^[A-Z][A-Za-z0-9_]*(?:\.[a-z][A-Za-z0-9_]*)?$")

# Default local paths for pinned Vanilla 1.21.1 bytecode/mappings/decompiled sources.
# Absent on CI -> float/drift and vanilla-side stale checks gracefully skip.
DEFAULT_VANILLA_CLASSES = (
    Path("/data/van21/srv"),
)
DEFAULT_VANILLA_MAPPINGS = (
    Path.home() / ".cache/megu-work/mc121/server.txt",
)
DEFAULT_VANILLA_SRCS = (
    Path.home() / ".cache/megu-work/mc121/src",
)

# Horizon-style constants for float / drift / stale gap detection.
RUST_KEYWORDS = {
    "if", "while", "match", "for", "loop", "return", "fn", "let", "move", "in",
    "as", "else", "unsafe", "where", "impl", "dyn", "ref", "mut", "async",
    "await", "break", "continue", "use", "pub", "crate", "self", "super",
    "struct", "enum", "type", "const", "static", "trait", "mod", "true", "false",
}
JAVA_KEYWORDS = {
    "if", "for", "while", "switch", "catch", "synchronized", "return", "new",
    "throw", "else", "do", "try", "case", "assert", "super", "this",
    "instanceof", "yield",
}
TRIVIAL_NUMBERS = {
    "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "15",
    "16", "20", "24", "32", "40", "50", "60", "64", "100", "127", "128", "180",
    "200", "255", "256", "360", "1000", "0.0", "0.5", "1.0", "2.0", "0.1",
    "0.2", "0.25", "0.75", "0.3", "0.4", "0.6", "0.8", "0.9", "1.5", "3.0",
    "4.0", "10.0", "16.0", "20.0", "90", "90.0", "180.0", "360.0", "0.01",
    "0.001", "100.0", "-1", "1.0e-5", "1.0e-7",
}
ID_HOLDERS = {
    "SoundEvents", "Items", "Blocks", "ParticleTypes", "EntityType",
    "MobEffects", "Enchantments", "Attributes", "DamageTypes", "BlockTags",
    "ItemTags", "EntityTypeTags", "DamageTypeTags", "GameRules",
    "CriteriaTriggers", "Stats", "MemoryModuleType", "SensorType", "Activity",
    "PoiTypes", "VillagerProfession", "BlockEntityType", "MenuType",
    "RecipeType", "DataComponents", "Fluids", "Biomes", "Structures",
    "LootTables", "BuiltInLootTables", "GameEvent", "Instruments",
    "PaintingVariants", "BannerPatterns",
}
NUMBER_RE = re.compile(
    r"(?<![\w.])-?(?:0[xX][0-9a-fA-F_]+|\d[\d_]*\.\d[\d_]*(?:[eE][-+]?\d+)?|\d[\d_]*(?:[eE][-+]?\d+)?)"
    r"(?:_?(?:f32|f64|i32|i64|u8|u16|u32|u64|usize|isize|[fFdDL]))?(?![\w.])"
)
JAVA_ID_RE = re.compile(r"\b(" + "|".join(sorted(ID_HOLDERS)) + r")\.([A-Z][A-Z0-9_]+)\b")
RUST_FN_RE = re.compile(r"\bfn\s+([A-Za-z_]\w*)\b")
RUST_CALL_RE = re.compile(r"\b([a-z_][a-z0-9_]*)\s*(?:::\s*<[^<>]*>)?\s*\(")
RUST_CONST_RE = re.compile(r"\b(?:const|static)\s+([A-Z][A-Z0-9_]*)\s*:\s*([^=;]+)=\s*([^;]+);")
DECL_RE_FMT = r"\b(?:fn|const|static|struct|enum|trait|type|mod)\s+{}\b"

# Minimal JVM bytecode opcode table for pure-Python .class parsing.
_OPERANDS = [0] * 202
for _op, _size in [(16, 1), (17, 2), (18, 1), (19, 2), (20, 2), (169, 1),
                   (188, 1), (185, 4), (186, 4), (197, 3)]:
    _OPERANDS[_op] = _size
for _op in list(range(21, 26)) + list(range(54, 59)):
    _OPERANDS[_op] = 1
_OPERANDS[132] = 2
for _op in list(range(153, 169)) + [198, 199]:
    _OPERANDS[_op] = 2
_OPERANDS[200] = _OPERANDS[201] = 4
for _op in [178, 179, 180, 181, 182, 183, 184, 187, 189, 192, 193]:
    _OPERANDS[_op] = 2
_OPERANDS[170] = _OPERANDS[171] = _OPERANDS[196] = None
_CP_OPERAND = {18, 19, 20, 178, 179, 180, 181, 182, 183, 184, 185, 186, 187, 189, 192, 193, 197}
_JVM_PRIM = {
    "void": "V", "boolean": "Z", "byte": "B", "char": "C",
    "short": "S", "int": "I", "long": "J", "float": "F", "double": "D",
}


def normalized(name):
    """The duplicate key: case, underscores and `.`/`#` cannot hide a second owner."""
    return re.sub(r"[\s_]", "", name.replace("#", ".")).lower()


def load_ledger(path):
    """Read and shape-check the ledger; raise ValueError rather than half-accept it."""
    data = json.loads(Path(path).read_text())
    entries = data.get("entries")
    if not isinstance(entries, list) or not entries:
        raise ValueError(f"{path}: entries must be a non-empty list")
    for index, entry in enumerate(entries):
        if not isinstance(entry, dict):
            raise ValueError(f"{path}: entry {index} is not an object")
        for key in ("vanilla", "owner", "symbol"):
            value = entry.get(key)
            if not isinstance(value, str) or not value.strip():
                raise ValueError(f"{path}: entry {index} needs a non-empty {key}")
    return data


def symbol_line(root, owner, symbol):
    """`(line, None, None)` for a whole-token match, else `(None, code, reason)`.

    The declaration is preferred over the first mention, so `where` reports the
    `fn` that owns the behaviour rather than a call site that was found first.
    """
    path = Path(root) / owner
    if not path.is_file():
        return None, "missing-owner-file", f"{owner} does not exist"
    text = path.read_text(errors="replace")
    match = re.search(r"\b(?:fn|const|static|struct|enum|trait|type|mod)\s+"
                      + re.escape(symbol) + r"\b", text)
    if match is None:
        match = re.search(r"\b" + re.escape(symbol) + r"\b", text)
    if match is None:
        return None, "missing-symbol", f"{owner} never mentions {symbol!r}"
    return text.count("\n", 0, match.start()) + 1, None, None


def audit(root, data):
    """Every broken claim: a duplicate owner, an absent file, a symbol that moved."""
    problems, owners, lines = [], {}, 0
    for entry in data["entries"]:
        vanilla, owner, symbol = entry["vanilla"].strip(), entry["owner"], entry["symbol"]
        if not VANILLA.match(vanilla):
            problems.append({"code": "malformed-vanilla-name", "target": vanilla,
                             "message": f"{vanilla!r} is neither `Class` nor `Class.method`"})
        key = normalized(vanilla)
        if key in owners:
            problems.append({"code": "duplicate-owner", "target": vanilla,
                             "message": f"{vanilla} already resolves to {owners[key]}; "
                                        f"keep one claim and delete the other"})
        else:
            owners[key] = f"{owner}::{symbol}"
        if Path(owner).is_absolute() or ".." in Path(owner).parts:
            problems.append({"code": "malformed-owner-path", "target": vanilla,
                             "message": f"{owner!r} is not a repo-relative path"})
            continue
        line, code, reason = symbol_line(root, owner, symbol)
        if code is not None:
            problems.append({"code": code, "target": vanilla, "message": reason})
        else:
            lines += 1
    return problems, lines


def verify_main(root, data, as_json):
    problems, resolved = audit(root, data)
    entries = data["entries"]
    duplicated = len(entries) - len({normalized(entry["vanilla"]) for entry in entries})
    files = len({entry["owner"] for entry in entries})
    if as_json:
        print(json.dumps({"entries": len(entries), "owner_files": files,
                          "resolved": resolved, "duplicate_owners": duplicated,
                          "problems": problems}, indent=1))
        return int(bool(problems))
    print(f"port ledger: {len(entries)} entries, {files} owner files, "
          f"{duplicated} duplicate vanilla owner(s), {resolved} resolved to a line")
    for problem in problems:
        print(f"port ledger: [{problem['code']}] {problem['target']}: {problem['message']}")
    if problems:
        print(f"port ledger: FAIL ({len(problems)} problem(s))")
        return 1
    print("port ledger: PASS (every owner exists, one owner per vanilla name)")
    return 0


def where_main(argv):
    parser = argparse.ArgumentParser(prog="port_ledger.py where",
                                     description="the Rust owner of one vanilla member")
    parser.add_argument("vanilla", help="`Class` or `Class.method`")
    parser.add_argument("--root", default=str(ROOT))
    parser.add_argument("--ledger")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args(argv)
    root = Path(args.root).resolve()
    try:
        data = load_ledger(Path(args.ledger) if args.ledger else root / "tools" / "port_ledger.json")
    except (ValueError, OSError) as error:
        print(f"port ledger: FAIL: {error}", file=sys.stderr)
        return 2
    wanted = normalized(args.vanilla)
    match = next((entry for entry in data["entries"]
                  if normalized(entry["vanilla"]) == wanted), None)
    if match is None:
        print(f"{args.vanilla}: no owner registered", file=sys.stderr)
        near = sorted({entry["vanilla"] for entry in data["entries"]
                       if normalized(entry["vanilla"]).startswith(wanted.split(".")[0])})
        if near:
            print("near: " + ", ".join(near[:8]), file=sys.stderr)
        return 1
    line, code, reason = symbol_line(root, match["owner"], match["symbol"])
    if code is not None:
        print(f"{match['vanilla']}: the claim is broken ({code}): {reason}", file=sys.stderr)
        return 1
    if args.json:
        print(json.dumps({"vanilla": match["vanilla"], "owner": match["owner"],
                          "symbol": match["symbol"], "line": line,
                          "note": match.get("note")}, indent=1))
    else:
        print(f"{match['vanilla']} -> {match['owner']}:{line}  {match['symbol']}")
        if match.get("note"):
            print(f"  note: {match['note']}")
    return 0


def list_main(root, data):
    for entry in data["entries"]:
        line = symbol_line(root, entry["owner"], entry["symbol"])[0]
        where = f"{entry['owner']}:{line}" if line else entry["owner"]
        print(f"{entry['vanilla']:58s} {where:44s} {entry['symbol']}")
    return 0


# ---- Horizon-style Gap Detectors (float / drift / stale) ----------------------------------------------


def _snake_case(name):
    return re.sub(r"(?<=[a-z0-9])(?=[A-Z])", "_", name).lower()


def _canonical_float(value):
    v = float(f"{value:.7g}")
    return str(int(v)) + ".0" if v.is_integer() else repr(v)


def _number_token(raw):
    s = raw.replace("_", "")
    if re.match(r"-?0[xX]", s):
        s = re.sub(r"(i32|i64|u8|u16|u32|u64|usize|isize|L)$", "", s)
        try:
            v = float(int(s, 16))
        except ValueError:
            return None
        s = str(int(v))
    else:
        s = re.sub(r"(f32|f64|i32|i64|u8|u16|u32|u64|usize|isize|[fFdDL])$", "", s)
    try:
        v = float(s)
    except ValueError:
        return None
    if not math.isfinite(v) or (abs(v) >= 1e9 and not v.is_integer()):
        return None
    if v.is_integer() and 2 ** 31 <= v < 2 ** 32:
        v -= 2 ** 32
        s = str(int(v))
    if not v.is_integer() and any(
        abs(v * k / math.pi - round(v * k / math.pi)) < 1e-5 and round(v * k / math.pi) != 0
        for k in (1, 2, 3, 4, 6, 8, 9, 12, 18, 36, 180)
    ):
        return None
    if abs(v) in (57.29578, 0.01745329) or abs(v - 57.2957795) < 1e-4 or abs(v - 0.0174533) < 1e-6:
        return None
    if v.is_integer() and abs(v) < 1e15 and "." not in s and "e" not in s.lower():
        token = str(int(v))
    else:
        token = _canonical_float(v)
    return None if token in TRIVIAL_NUMBERS or token.lstrip("-") in TRIVIAL_NUMBERS else "n:" + token


def _id_tokens_from_string(s):
    s = s.strip()
    if not re.fullmatch(r"(?:[a-z0-9_.-]+:)?[a-z0-9_./-]+", s) or len(s) < 4:
        return set()
    path = s.split(":", 1)[-1]
    if ":" not in s and (path.count(".") == 1 or path[0] in "._"):
        return set()
    token = re.sub(r"[./-]", "_", path)
    if "_" not in token and len(token) < 6:
        return set()
    return {"id:" + token}


def _promoted_float_spelling(double_val):
    """If `double_val` is an inexact float32 widened to float64, return its shortest spelling."""
    if not math.isfinite(double_val) or not (1e-30 < abs(double_val) < 1e30):
        return None
    try:
        as_f32 = struct.unpack(">f", struct.pack(">f", double_val))[0]
    except OverflowError:
        return None
    if as_f32 != double_val:
        return None
    for prec in range(1, 10):
        cand = f"{double_val:.{prec}g}"
        if struct.unpack(">f", struct.pack(">f", float(cand)))[0] == double_val:
            if float(cand) != double_val:
                return _canonical_float(float(cand)).lstrip("-")
            return None
    return None


def _blank_rust(text):
    """Blank Rust comments, strings, and char literals while preserving offsets/newlines."""
    out = list(text)
    strings = []
    i, n = 0, len(text)
    while i < n:
        c = text[i]
        if text.startswith("//", i):
            j = text.find("\n", i)
            j = n if j < 0 else j
            for k in range(i, j):
                out[k] = " "
            i = j
        elif text.startswith("/*", i):
            depth, j = 1, i + 2
            while j < n and depth:
                if text.startswith("/*", j):
                    depth, j = depth + 1, j + 2
                elif text.startswith("*/", j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            for k in range(i, j):
                if out[k] != "\n":
                    out[k] = " "
            i = j
        elif (c == "r" and re.match(r'r#*"', text[i:i + 8])) or (c == "b" and re.match(r'br#*"', text[i:i + 9])):
            start = text.index('"', i)
            hashes = text[i:start].count("#")
            end = text.find('"' + "#" * hashes, start + 1)
            end = n if end < 0 else end + 1 + hashes
            strings.append((i, text[start + 1:end - 1 - hashes]))
            for k in range(i, end):
                if out[k] != "\n":
                    out[k] = " "
            i = end
        elif c == '"' or (c == "b" and text.startswith('b"', i)):
            start = i + (1 if c == "b" else 0)
            j = start + 1
            while j < n and text[j] != '"':
                j += 2 if text[j] == "\\" else 1
            strings.append((i, text[start + 1:j]))
            for k in range(i, min(j + 1, n)):
                if out[k] != "\n":
                    out[k] = " "
            i = j + 1
        elif c == "'":
            m = re.match(r"'(?:\\(?:u\{[0-9a-fA-F]+\}|x[0-9a-fA-F]{2}|.)|[^\\'\n])'", text[i:i + 12])
            if m:
                for k in range(i, i + m.end()):
                    out[k] = " "
                i += m.end()
            else:
                i += 1
        else:
            i += 1
    return "".join(out), strings


def _blank_java(text):
    """Blank Java comments and literals while preserving offsets/newlines."""
    out = list(text)
    strings = []
    i, n = 0, len(text)
    while i < n:
        c = text[i]
        if text.startswith("//", i):
            j = text.find("\n", i)
            j = n if j < 0 else j
            for k in range(i, j):
                out[k] = " "
            i = j
        elif text.startswith("/*", i):
            j = text.find("*/", i + 2)
            j = n if j < 0 else j + 2
            for k in range(i, j):
                if out[k] != "\n":
                    out[k] = " "
            i = j
        elif c == '"' or c == "'":
            j = i + 1
            while j < n and text[j] != c and text[j] != "\n":
                j += 2 if text[j] == "\\" else 1
            if c == '"':
                strings.append((i, text[i + 1:j]))
            for k in range(i, min(j + 1, n)):
                out[k] = " "
            i = j + 1
        else:
            i += 1
    return "".join(out), strings


def _extract_rust_file_index(path):
    """Parse one Rust file into function bodies, const/static defs, and tokens."""
    text = Path(path).read_text(encoding="utf-8", errors="replace")
    code, strings = _blank_rust(text)
    fns = {}  # name -> list[dict]
    consts = {}  # NAME -> {"f32": set, "f64": set, "tokens": set, "words": set}

    for m in RUST_CONST_RE.finditer(code):
        cname, ctype, cval = m.group(1), m.group(2), m.group(3)
        f32s, f64s, toks = set(), set(), set()
        for nm in NUMBER_RE.finditer(cval):
            lit = nm.group(0)
            tok = _number_token(lit)
            if tok:
                toks.add(tok)
            if "." in lit and not lit.lower().startswith(("0x", "-0x")):
                try:
                    sp = _canonical_float(float(re.sub(r"_?(f32|f64|[fFdD])$", "", lit).replace("_", ""))).lstrip("-")
                except ValueError:
                    continue
                digits = len(re.sub(r"[^0-9]", "", re.split(r"[eE]", lit)[0]).strip("0"))
                if lit.endswith("f32") or digits > 7 or ("f32" in ctype and not lit.endswith("f64")):
                    f32s.add(sp)
                else:
                    f64s.add(sp)
        words = {_snake_case(w) for w in re.findall(r"\b[A-Za-z][A-Za-z0-9_]{2,}\b", cval)} - RUST_KEYWORDS
        consts[cname] = {"f32": f32s, "f64": f64s, "tokens": toks, "words": words}

    # Find every `fn <name>` and its balanced `{ ... }` body.
    n = len(code)
    for m in RUST_FN_RE.finditer(code):
        fname = m.group(1)
        fn_start = m.start()
        line = text.count("\n", 0, fn_start) + 1
        # Scan forward from `fn <name>` to opening `{` or `;`.
        pos = m.end()
        brace = -1
        while pos < n:
            ch = code[pos]
            if ch == "{":
                brace = pos
                break
            if ch == ";":
                break
            pos += 1
        if brace < 0:
            continue
        depth = 0
        end = brace
        while end < n:
            if code[end] == "{":
                depth += 1
            elif code[end] == "}":
                depth -= 1
                if depth == 0:
                    break
            end += 1
        sig = code[fn_start:brace]
        body = code[brace:end + 1]
        end_line = text.count("\n", 0, end) + 1
        fn_has_f64 = "f64" in sig or "f64" in body
        fn_has_f32 = "f32" in sig or "f32" in body
        pure_f32_fn = fn_has_f32 and not fn_has_f64

        f32s, f64s, toks = set(), set(), set()
        for nm in NUMBER_RE.finditer(body):
            lit = nm.group(0)
            tok = _number_token(lit)
            if tok:
                toks.add(tok)
            if "." not in lit or lit.lower().startswith(("0x", "-0x")):
                continue
            try:
                sp = _canonical_float(float(re.sub(r"_?(f32|f64|[fFdD])$", "", lit).replace("_", ""))).lstrip("-")
            except ValueError:
                continue
            digits = len(re.sub(r"[^0-9]", "", re.split(r"[eE]", lit)[0]).strip("0"))
            if lit.endswith("f32") or digits > 7:
                f32s.add(sp)
                continue
            line_start = body.rfind("\n", 0, nm.start()) + 1
            line_end = body.find("\n", nm.end())
            line_text = body[line_start:len(body) if line_end < 0 else line_end]
            if lit.endswith("f64"):
                f64s.add(sp)
            elif "f32" in line_text or "next_float(" in line_text or pure_f32_fn:
                f32s.add(sp)
            else:
                f64s.add(sp)
        for offset, s in strings:
            if brace <= offset <= end:
                toks |= _id_tokens_from_string(s)
        calls = {cm.group(1) for cm in RUST_CALL_RE.finditer(body)
                 if cm.group(1) not in RUST_KEYWORDS and cm.group(1) != fname}
        const_refs = set(re.findall(r"\b([A-Z][A-Z0-9_]{2,})\b", body))
        words = {_snake_case(w) for w in re.findall(r"\b[A-Za-z][A-Za-z0-9_]{2,}\b", body)} - RUST_KEYWORDS
        fns.setdefault(fname, []).append({
            "name": fname,
            "line": line,
            "end": end_line,
            "f32": f32s,
            "f64": f64s,
            "tokens": toks,
            "words": words,
            "calls": calls,
            "const_refs": const_refs,
        })
    return {"text": text, "code": code, "fns": fns, "consts": consts}


class _ClassFile:
    """Minimal pure-Python JVM .class reader for constant-pool & bytecode extraction."""

    def __init__(self, data):
        self.data = data
        self.offset = 0
        self.pool = []
        self.name = ""
        self.super = None
        self.interfaces = []
        self.methods = []  # (access, name, descriptor, code_bytes)
        self._parse()

    def _u(self, size):
        val = int.from_bytes(self.data[self.offset:self.offset + size], "big")
        self.offset += size
        return val

    def _raw(self, size):
        val = self.data[self.offset:self.offset + size]
        self.offset += size
        return val

    def _parse(self):
        if self._raw(4) != b"\xca\xfe\xba\xbe":
            raise ValueError("Invalid .class magic")
        self._raw(4)  # minor, major
        count = self._u(2)
        self.pool = [None] * count
        idx = 1
        while idx < count:
            tag = self._u(1)
            if tag == 1:
                entry = (1, self._raw(self._u(2)).decode("utf-8", errors="replace"))
            elif tag in (3, 4):
                entry = (tag, self._raw(4))
            elif tag in (5, 6):
                entry = (tag, self._raw(8))
            elif tag in (7, 8, 16, 19, 20):
                entry = (tag, self._u(2))
            elif tag in (9, 10, 11, 12, 17, 18):
                entry = (tag, self._u(2), self._u(2))
            elif tag == 15:
                entry = (tag, self._u(1), self._u(2))
            else:
                raise ValueError(f"Unknown constant pool tag {tag}")
            self.pool[idx] = entry
            idx += 2 if tag in (5, 6) else 1
        self._u(2)  # access
        self.name = self._class_name(self._u(2))
        super_idx = self._u(2)
        self.super = self._class_name(super_idx) if super_idx else None
        self.interfaces = [self._class_name(self._u(2)) for _ in range(self._u(2))]
        for _ in range(self._u(2)):  # fields
            self._u(2)
            self._u(2)
            self._u(2)
            self._skip_attrs()
        for _ in range(self._u(2)):  # methods
            access = self._u(2)
            mname = self._utf8(self._u(2))
            desc = self._utf8(self._u(2))
            code = None
            for aname, adata in self._attrs():
                if aname == "Code":
                    code = adata
            self.methods.append((access, mname, desc, code))

    def _attrs(self):
        return [(self._utf8(self._u(2)), self._raw(self._u(4))) for _ in range(self._u(2))]

    def _skip_attrs(self):
        for _ in range(self._u(2)):
            self._u(2)
            self._raw(self._u(4))

    def _utf8(self, index):
        return self.pool[index][1]

    def _class_name(self, index):
        return self._utf8(self.pool[index][1])

    def _fieldref(self, index):
        _, owner_idx, nt_idx = self.pool[index]
        _, name_idx, desc_idx = self.pool[nt_idx]
        return self._class_name(owner_idx), self._utf8(name_idx), self._utf8(desc_idx)

    def extract_method_facts(self, code, obf_to_official=None, obf_field_to_official=None):
        """Return `(promoted_floats, tokens, instr_count)` from a method's Code attribute."""
        promoted, tokens = set(), set()
        if not code or len(code) < 8:
            return promoted, tokens, 0
        _, _, length = struct.unpack(">HHI", code[:8])
        body = code[8:8 + length]
        pc = 0
        instrs = []
        while pc < length:
            op = body[pc]
            if op in (170, 171):
                at = (pc + 4) & ~3
                if op == 170:
                    low, high = struct.unpack(">ii", body[at + 4:at + 12])
                    pc = at + 12 + 4 * (high - low + 1)
                else:
                    cnt = struct.unpack(">i", body[at + 4:at + 8])[0]
                    pc = at + 8 + 8 * cnt
                instrs.append((op, b""))
                continue
            if op == 196:
                size = 5 if body[pc + 1] == 132 else 3
                instrs.append((op, body[pc + 1:pc + 1 + size]))
                pc += 1 + size
                continue
            if op >= len(_OPERANDS) or _OPERANDS[op] is None:
                break
            size = _OPERANDS[op]
            instrs.append((op, body[pc + 1:pc + 1 + size]))
            pc += 1 + size

        for idx, (op, operand) in enumerate(instrs):
            if op == 178:  # getstatic
                cp_idx = int.from_bytes(operand[:2], "big")
                if self.pool[cp_idx] and self.pool[cp_idx][0] == 9:
                    owner_obf, fname_obf, _ = self._fieldref(cp_idx)
                    owner_dot = owner_obf.replace("/", ".")
                    owner_off = (obf_to_official or {}).get(owner_dot, owner_dot)
                    holder = owner_off.rsplit(".", 1)[-1].split("$")[0]
                    fname_off = (obf_field_to_official or {}).get((owner_dot, fname_obf), fname_obf)
                    if holder in ID_HOLDERS and re.fullmatch(r"[A-Z][A-Z0-9_]+", fname_off):
                        if fname_off not in ("LOGGER", "CODEC", "STREAM_CODEC"):
                            tokens.add("id:" + fname_off.lower())
            elif op in (18, 19, 20):  # ldc, ldc_w, ldc2_w
                cp_idx = operand[0] if op == 18 else int.from_bytes(operand[:2], "big")
                entry = self.pool[cp_idx] if cp_idx < len(self.pool) else None
                if not entry:
                    continue
                tag = entry[0]
                if tag == 8:  # String
                    tokens |= _id_tokens_from_string(self._utf8(entry[1]))
                elif tag == 3:  # Integer
                    t = _number_token(str(struct.unpack(">i", entry[1])[0]))
                    if t:
                        tokens.add(t)
                elif tag == 5:  # Long
                    t = _number_token(str(struct.unpack(">q", entry[1])[0]))
                    if t:
                        tokens.add(t)
                elif tag == 4:  # Float
                    v = struct.unpack(">f", entry[1])[0]
                    t = _number_token(_canonical_float(v))
                    if t:
                        tokens.add(t)
                    # Runtime f2d (opcode 141) immediately after ldc float widens it to double.
                    if idx + 1 < len(instrs) and instrs[idx + 1][0] == 141:
                        sp = _promoted_float_spelling(float(v))
                        if sp:
                            promoted.add(sp)
                elif tag == 6:  # Double
                    v = struct.unpack(">d", entry[1])[0]
                    sp = _promoted_float_spelling(v)
                    if sp:
                        promoted.add(sp)
                    t = _number_token(_canonical_float(v))
                    if t:
                        tokens.add(t)
            elif op == 17:  # sipush
                t = _number_token(str(int.from_bytes(operand[:2], "big", signed=True)))
                if t:
                    tokens.add(t)
        return promoted, tokens, len(instrs)


class _ProguardMappings:
    """Mojang ProGuard mapping index (`server.txt`) for deobfuscating classes/methods/fields."""

    def __init__(self, path):
        self.path = Path(path)
        self.official_to_obf = {}
        self.obf_to_official = {}
        self.simple_to_officials = {}
        self.obf_field_to_official = {}
        self._raw_methods = {}  # official_class -> list[(off_name, ret_type, args_str, obf_name)]
        self._class_methods = None
        self._parse()

    def _parse(self):
        cur_off = None
        cur_obf = None
        for line in self.path.read_text(encoding="utf-8", errors="replace").splitlines():
            if not line or line.startswith("#"):
                continue
            if not line.startswith(" "):
                parts = line.rstrip(":").split(" -> ")
                if len(parts) == 2:
                    cur_off, cur_obf = parts[0].strip(), parts[1].strip()
                    self.official_to_obf[cur_off] = cur_obf
                    self.obf_to_official[cur_obf] = cur_off
                    simple = cur_off.rsplit(".", 1)[-1].split("$")[-1]
                    self.simple_to_officials.setdefault(simple, []).append(cur_off)
                    self._raw_methods.setdefault(cur_off, [])
            elif cur_off and " -> " in line:
                left, obf_member = line.strip().split(" -> ", 1)
                obf_member = obf_member.strip()
                if "(" in left:
                    head, rest = left.split("(", 1)
                    args_str = rest.rsplit(")", 1)[0]
                    if ":" in head:
                        head = head.rsplit(":", 1)[-1]
                    parts = head.strip().split()
                    if len(parts) >= 2:
                        ret_type, off_m = parts[-2], parts[-1]
                        self._raw_methods[cur_off].append((off_m, ret_type, args_str, obf_member))
                else:
                    parts = left.strip().split()
                    if len(parts) >= 2:
                        self.obf_field_to_official[(cur_obf, obf_member)] = parts[-1]

    def _encode_type(self, t):
        t = t.strip()
        dims = 0
        while t.endswith("[]"):
            dims += 1
            t = t[:-2]
        if t in _JVM_PRIM:
            base = _JVM_PRIM[t]
        else:
            obf = self.official_to_obf.get(t, t)
            base = "L" + obf.replace(".", "/") + ";"
        return "[" * dims + base

    def _ensure_descriptors(self):
        if self._class_methods is not None:
            return
        self._class_methods = {}
        for off_cls, entries in self._raw_methods.items():
            mmap = {}
            for off_m, ret_t, args_s, obf_m in entries:
                args = [a for a in args_s.split(",") if a.strip()] if args_s.strip() else []
                desc = "(" + "".join(self._encode_type(a) for a in args) + ")" + self._encode_type(ret_t)
                mmap.setdefault(off_m, []).append((obf_m, desc))
            self._class_methods[off_cls] = mmap

    def methods_for(self, official_class):
        self._ensure_descriptors()
        return self._class_methods.get(official_class, {})


def _parse_java_method_facts(java_path, method_name):
    """Fallback `.java` source parser for `promoted` floats and `tokens` when `.class` is absent."""
    text = Path(java_path).read_text(encoding="utf-8", errors="replace")
    code, strings = _blank_java(text)
    pat = re.compile(r"\b" + re.escape(method_name) + r"\s*\([^)]*\)\s*(?:throws\s+[\w.,\s]+)?\{")
    promoted, tokens = set(), set()
    found = False
    for m in pat.finditer(code):
        found = True
        brace = m.end() - 1
        depth, end = 0, brace
        while end < len(code):
            if code[end] == "{":
                depth += 1
            elif code[end] == "}":
                depth -= 1
                if depth == 0:
                    break
            end += 1
        body = code[brace:end + 1]
        for jm in JAVA_ID_RE.finditer(body):
            tokens.add("id:" + jm.group(2).lower())
        for nm in NUMBER_RE.finditer(body):
            lit = nm.group(0)
            tok = _number_token(lit)
            if tok:
                tokens.add(tok)
            if lit[-1] in ("f", "F") and "." in lit and not lit.lower().startswith(("0x", "-0x")):
                try:
                    raw_f = float(lit[:-1].replace("_", ""))
                    as_f32 = struct.unpack(">f", struct.pack(">f", raw_f))[0]
                except (ValueError, OverflowError):
                    continue
                sp = _promoted_float_spelling(float(as_f32))
                if sp:
                    promoted.add(sp)
        for offset, s in strings:
            if brace <= offset <= end:
                tokens |= _id_tokens_from_string(s)
    return found, promoted, tokens


class _VanillaInspector:
    """Resolves Vanilla `Class.method` facts from `.class` + ProGuard mappings or `.java` sources."""

    def __init__(self, classes_dir=None, mappings_file=None, src_dir=None):
        self.classes_dir = Path(classes_dir) if classes_dir and Path(classes_dir).is_dir() else None
        self.mappings_file = Path(mappings_file) if mappings_file and Path(mappings_file).is_file() else None
        self.src_dir = Path(src_dir) if src_dir and Path(src_dir).is_dir() else None
        self.mappings = _ProguardMappings(self.mappings_file) if self.mappings_file else None
        self._cf_cache = {}
        self._java_index = None

    @property
    def available(self):
        return bool((self.classes_dir and self.mappings) or self.src_dir)

    def _load_cf(self, obf_class):
        if obf_class not in self._cf_cache:
            p = self.classes_dir / (obf_class.replace(".", "/") + ".class") if self.classes_dir else None
            if p and p.is_file():
                try:
                    self._cf_cache[obf_class] = _ClassFile(p.read_bytes())
                except Exception:
                    self._cf_cache[obf_class] = None
            else:
                self._cf_cache[obf_class] = None
        return self._cf_cache[obf_class]

    def _find_java_file(self, simple_class):
        if self._java_index is None:
            self._java_index = {}
            if self.src_dir:
                for dirpath, _, files in os.walk(self.src_dir):
                    for fn in files:
                        if fn.endswith(".java"):
                            self._java_index.setdefault(fn[:-5], Path(dirpath) / fn)
        return self._java_index.get(simple_class)

    def _supertypes_of(self, official_class):
        """BFS over superclasses and interfaces using loaded .class files."""
        visited = []
        queue = [official_class]
        seen = {official_class}
        while queue:
            cur = queue.pop(0)
            visited.append(cur)
            if not (self.mappings and self.classes_dir):
                continue
            obf = self.mappings.official_to_obf.get(cur)
            cf = self._load_cf(obf) if obf else None
            if not cf:
                continue
            for parent_obf in [cf.super] + list(cf.interfaces):
                if not parent_obf or parent_obf.startswith("java/"):
                    continue
                parent_dot = parent_obf.replace("/", ".")
                parent_off = self.mappings.obf_to_official.get(parent_dot)
                if parent_off and parent_off not in seen:
                    seen.add(parent_off)
                    queue.append(parent_off)
        return visited

    def resolve(self, vanilla_name):
        """Return dict with keys: status ('ok'|'missing-class'|'missing-method'|'whole-class'),
        promoted (set), tokens (set), size (int), suggestions (list[str])."""
        cls_simple, dot, meth = vanilla_name.partition(".")
        if not dot:
            # Whole-class owner (e.g. RecipeManager): check class presence only.
            if self.mappings and cls_simple in self.mappings.simple_to_officials:
                return {"status": "whole-class", "promoted": set(), "tokens": set(), "size": 0, "suggestions": []}
            if self._find_java_file(cls_simple):
                return {"status": "whole-class", "promoted": set(), "tokens": set(), "size": 0, "suggestions": []}
            return {"status": "missing-class", "promoted": set(), "tokens": set(), "size": 0, "suggestions": []}

        # 1. Bytecode + ProGuard mappings (preferred: exact Vanilla 1.21.1 bytecode).
        if self.mappings and cls_simple in self.mappings.simple_to_officials:
            official_cands = self.mappings.simple_to_officials[cls_simple]
            for off_cls in official_cands:
                for owner_cls in self._supertypes_of(off_cls):
                    mmap = self.mappings.methods_for(owner_cls)
                    if meth not in mmap:
                        continue
                    obf_cls = self.mappings.official_to_obf.get(owner_cls)
                    cf = self._load_cf(obf_cls) if obf_cls else None
                    promoted, tokens, size = set(), set(), 0
                    if cf:
                        targets = set(mmap[meth])
                        for _, mname, desc, code in cf.methods:
                            if (mname, desc) in targets and code:
                                p, t, s = cf.extract_method_facts(
                                    code,
                                    self.mappings.obf_to_official,
                                    self.mappings.obf_field_to_official,
                                )
                                promoted |= p
                                tokens |= t
                                size += s
                    return {"status": "ok", "promoted": promoted, "tokens": tokens, "size": size, "suggestions": []}
            # Class exists in mappings, but method was not found on class or supertypes.
            declared = sorted(set().union(*(self.mappings.methods_for(c).keys() for c in official_cands)))
            low = meth.lower()
            near = [m for m in declared if not m.startswith("<") and (low[:4] in m.lower() or m.lower()[:4] in low)][:6]
            return {"status": "missing-method", "promoted": set(), "tokens": set(), "size": 0, "suggestions": near}

        # 2. Decompiled `.java` source fallback (unobfuscated filenames, e.g., self-test or Mojang-mapped src).
        java_file = self._find_java_file(cls_simple)
        if java_file:
            found, promoted, tokens = _parse_java_method_facts(java_file, meth)
            if found:
                return {"status": "ok", "promoted": promoted, "tokens": tokens, "size": 20, "suggestions": []}
            return {"status": "missing-method", "promoted": set(), "tokens": set(), "size": 0, "suggestions": []}

        return {"status": "missing-class", "promoted": set(), "tokens": set(), "size": 0, "suggestions": []}


def _auto_detect_vanilla(classes_arg, mappings_arg, src_arg):
    classes = classes_arg or next((str(p) for p in DEFAULT_VANILLA_CLASSES if p.is_dir()), None)
    mappings = mappings_arg or next((str(p) for p in DEFAULT_VANILLA_MAPPINGS if p.is_file()), None)
    src = src_arg or next((str(p) for p in DEFAULT_VANILLA_SRCS if p.is_dir()), None)
    return _VanillaInspector(classes_dir=classes, mappings_file=mappings, src_dir=src)


def _collect_rust_neighborhood(file_idx, symbol, max_depth=2):
    """Collect f32/f64 literals, tokens, and words from `symbol` and same-file callees/consts."""
    fn_list = file_idx["fns"].get(symbol, [])
    f32s, f64s, tokens, words = set(), set(), set(), set()
    seen_fns = set()
    frontier = list(fn_list)
    for depth in range(max_depth + 1):
        next_frontier = []
        for fn in frontier:
            key = (fn["name"], fn["line"])
            if key in seen_fns:
                continue
            seen_fns.add(key)
            f32s |= fn["f32"]
            f64s |= fn["f64"]
            tokens |= fn["tokens"]
            words |= fn["words"]
            for cref in fn["const_refs"]:
                cinfo = file_idx["consts"].get(cref)
                if cinfo:
                    f32s |= cinfo["f32"]
                    f64s |= cinfo["f64"]
                    tokens |= cinfo["tokens"]
                    words |= cinfo["words"]
            if depth < max_depth:
                for callee in fn["calls"]:
                    next_frontier.extend(file_idx["fns"].get(callee, []))
        frontier = next_frontier
    if not fn_list and symbol in file_idx["consts"]:
        cinfo = file_idx["consts"][symbol]
        f32s |= cinfo["f32"]
        f64s |= cinfo["f64"]
        tokens |= cinfo["tokens"]
        words |= cinfo["words"]
    return f32s, f64s, tokens, words


def audit_gaps(root, data, detectors, vanilla=None):
    """Run opt-in `float`, `drift`, and `stale` detectors against the ledger and checkout."""
    root = Path(root).resolve()
    file_cache = {}
    findings = []
    stats = {
        "entries": len(data["entries"]),
        "detectors": sorted(detectors),
        "vanilla_available": bool(vanilla and vanilla.available),
        "vanilla_resolved": 0,
        "vanilla_skipped": 0,
        "skipped_detectors": [],
    }
    if not stats["vanilla_available"]:
        for kind in ("float", "drift"):
            if kind in detectors:
                stats["skipped_detectors"].append(kind)

    def get_file_idx(owner):
        if owner not in file_cache:
            path = root / owner
            file_cache[owner] = _extract_rust_file_index(path) if path.is_file() else None
        return file_cache[owner]

    for entry in data["entries"]:
        van_name = entry["vanilla"].strip()
        owner = entry["owner"]
        symbol = entry["symbol"]
        note = entry.get("note") or ""
        file_idx = get_file_idx(owner)

        # ---- STALE (Rust side: always offline) ----
        line = None
        if file_idx is None:
            if "stale" in detectors:
                findings.append({
                    "kind": "stale",
                    "code": "missing-owner-file",
                    "vanilla": van_name,
                    "owner": owner,
                    "symbol": symbol,
                    "message": f"{owner} does not exist",
                })
            continue

        decl_re = re.compile(DECL_RE_FMT.format(re.escape(symbol)))
        decl_match = decl_re.search(file_idx["code"])
        if decl_match is not None:
            line = file_idx["text"].count("\n", 0, decl_match.start()) + 1
        else:
            mention = re.search(r"\b" + re.escape(symbol) + r"\b", file_idx["code"])
            if mention is None:
                if "stale" in detectors:
                    findings.append({
                        "kind": "stale",
                        "code": "missing-symbol",
                        "vanilla": van_name,
                        "owner": owner,
                        "symbol": symbol,
                        "message": f"{owner} never mentions {symbol!r}",
                    })
                continue
            line = file_idx["text"].count("\n", 0, mention.start()) + 1
            if "stale" in detectors:
                findings.append({
                    "kind": "stale",
                    "code": "symbol-not-declaration",
                    "vanilla": van_name,
                    "owner": owner,
                    "symbol": symbol,
                    "line": line,
                    "message": f"{symbol!r} in {owner}:{line} is only a mention, not a declaration",
                })

        if "stale" in detectors and note:
            for cited in re.findall(r"`([a-z][a-z0-9_]{3,})`", note):
                if "_" in cited and cited != symbol:
                    if not re.search(r"\b" + re.escape(cited) + r"\b", file_idx["code"]):
                        findings.append({
                            "kind": "stale",
                            "code": "stale-note-symbol",
                            "vanilla": van_name,
                            "owner": owner,
                            "symbol": symbol,
                            "line": line,
                            "message": f"note cites `{cited}` which no longer appears in {owner}",
                        })

        if not stats["vanilla_available"]:
            continue

        # ---- Vanilla resolution (for float, drift, and vanilla-side stale) ----
        vres = vanilla.resolve(van_name)
        if vres["status"] == "missing-class":
            stats["vanilla_skipped"] += 1
            continue
        if vres["status"] == "missing-method":
            if "stale" in detectors:
                sugg = f" (candidates: {', '.join(vres['suggestions'])})" if vres["suggestions"] else ""
                findings.append({
                    "kind": "stale",
                    "code": "stale-vanilla-method",
                    "vanilla": van_name,
                    "owner": owner,
                    "symbol": symbol,
                    "line": line,
                    "message": f"vanilla class exists in 1.21.1 mappings, but method is absent{sugg}",
                })
            continue
        stats["vanilla_resolved"] += 1
        if vres["status"] != "ok":
            continue

        # ---- FLOAT detector ----
        if "float" in detectors and vres["promoted"]:
            f32s, f64s, _, _ = _collect_rust_neighborhood(file_idx, symbol, max_depth=1)
            wrong = sorted(v for v in vres["promoted"] if v not in f32s and v in f64s)
            if wrong:
                findings.append({
                    "kind": "float",
                    "vanilla": van_name,
                    "owner": owner,
                    "symbol": symbol,
                    "line": line,
                    "values": wrong,
                    "message": f"vanilla widens f32 literal(s) {', '.join(wrong)} to f64, "
                               f"but Rust spells them as f64 without f32 widening",
                })

        # ---- DRIFT detector ----
        if "drift" in detectors and vres["tokens"]:
            _, _, have_tokens, words = _collect_rust_neighborhood(file_idx, symbol, max_depth=2)
            words = words | {t[3:] for t in have_tokens if t.startswith("id:")}
            long_words = [w for w in words if "_" in w or len(w) >= 6]

            def _spelled(ident, words=words, long_words=long_words):
                if ident in words:
                    return True
                return any(ident.endswith("_" + w) or w.endswith("_" + ident) for w in long_words)

            missing_ids = sorted(t for t in vres["tokens"] if t.startswith("id:") and not _spelled(t[3:]))
            missing_nums = sorted(t for t in vres["tokens"] if t.startswith("n:") and t not in have_tokens)
            if missing_ids or missing_nums:
                parts = []
                if missing_ids:
                    parts.append("missing IDs: " + ", ".join(x[3:] for x in missing_ids[:8]))
                if missing_nums:
                    parts.append("missing constants: " + ", ".join(x[2:] for x in missing_nums[:8]))
                findings.append({
                    "kind": "drift",
                    "vanilla": van_name,
                    "owner": owner,
                    "symbol": symbol,
                    "line": line,
                    "missing_ids": missing_ids,
                    "missing_numbers": missing_nums,
                    "message": "; ".join(parts),
                })

    return findings, stats


def gaps_main(root, data, detectors, args):
    vanilla = _auto_detect_vanilla(args.vanilla_classes, args.vanilla_mappings, args.vanilla_src)
    findings, stats = audit_gaps(root, data, detectors, vanilla=vanilla)
    by_kind = {k: [f for f in findings if f["kind"] == k] for k in ("float", "drift", "stale")}
    if args.json:
        print(json.dumps({"stats": stats, "counts": {k: len(v) for k, v in by_kind.items()},
                          "findings": findings}, indent=1))
        return 1 if (args.fail_on_gaps and findings) else 0
    skip_note = ""
    if stats["skipped_detectors"]:
        skip_note = f" (skipped {', '.join(stats['skipped_detectors'])}: vanilla sources absent)"
    print(
        f"port ledger gaps: {stats['entries']} entries, "
        f"vanilla resolved={stats['vanilla_resolved']} skipped={stats['vanilla_skipped']} | "
        f"float={len(by_kind['float'])} drift={len(by_kind['drift'])} stale={len(by_kind['stale'])}"
        f"{skip_note}"
    )
    for finding in findings:
        loc = f"{finding['owner']}:{finding['line']}" if finding.get("line") else finding["owner"]
        print(f"  [{finding['kind']}] {finding['vanilla']} ({loc}::{finding['symbol']}): {finding['message']}")
    if args.fail_on_gaps and findings:
        print(f"port ledger gaps: FAIL ({len(findings)} finding(s))")
        return 1
    return 0


# ---- Offline Self-Test (no external jar needed) -------------------------------------------------------


def _build_synthetic_class(class_name, method_name, method_desc, promoted_f32=None,
                           static_field=None, extra_double=None):
    """Build a minimal valid JVM .class binary in memory for offline unit testing."""
    pool = [None]  # 1-indexed

    def add_utf8(s):
        b = s.encode("utf-8")
        pool.append(b"\x01" + struct.pack(">H", len(b)) + b)
        return len(pool) - 1

    def add_class(name):
        idx = add_utf8(name)
        pool.append(b"\x07" + struct.pack(">H", idx))
        return len(pool) - 1

    def add_double(val):
        pool.append(b"\x06" + struct.pack(">d", val))
        idx = len(pool) - 1
        pool.append(None)  # double takes 2 slots
        return idx

    def add_fieldref(owner, fname, fdesc):
        c_idx = add_class(owner)
        n_idx = add_utf8(fname)
        d_idx = add_utf8(fdesc)
        pool.append(b"\x0c" + struct.pack(">HH", n_idx, d_idx))
        nt_idx = len(pool) - 1
        pool.append(b"\x09" + struct.pack(">HH", c_idx, nt_idx))
        return len(pool) - 1

    this_cls = add_class(class_name)
    super_cls = add_class("java/lang/Object")
    code_attr_name = add_utf8("Code")
    m_name_idx = add_utf8(method_name)
    m_desc_idx = add_utf8(method_desc)

    bytecode = bytearray()
    if promoted_f32 is not None:
        widened = float(struct.unpack(">f", struct.pack(">f", promoted_f32))[0])
        d_idx = add_double(widened)
        bytecode += bytes([20]) + struct.pack(">H", d_idx)  # ldc2_w
    if extra_double is not None:
        d_idx = add_double(extra_double)
        bytecode += bytes([20]) + struct.pack(">H", d_idx)  # ldc2_w
    if static_field is not None:
        f_idx = add_fieldref(*static_field)
        bytecode += bytes([178]) + struct.pack(">H", f_idx)  # getstatic
    bytecode += bytes([177])  # return

    code_payload = struct.pack(">HHI", 4, 4, len(bytecode)) + bytes(bytecode) + struct.pack(">HH", 0, 0)

    out = bytearray(b"\xca\xfe\xba\xbe")
    out += struct.pack(">HH", 0, 61)  # Java 17 classfile
    out += struct.pack(">H", len(pool))
    for entry in pool[1:]:
        if entry is not None:
            out += entry
    out += struct.pack(">HHHH", 0x0021, this_cls, super_cls, 0)  # access, this, super, 0 interfaces
    out += struct.pack(">H", 0)  # 0 fields
    out += struct.pack(">H", 1)  # 1 method
    out += struct.pack(">HHHH", 0x0001, m_name_idx, m_desc_idx, 1)  # 1 attr (Code)
    out += struct.pack(">HI", code_attr_name, len(code_payload)) + code_payload
    out += struct.pack(">H", 0)  # 0 class attrs
    return bytes(out)


def self_test_main(as_json=False):
    """Run offline self-tests for float, drift, and stale detectors (no external jar needed)."""
    checks = []

    def record(name, ok, detail=""):
        checks.append({"test": name, "ok": bool(ok), "detail": detail})

    with tempfile.TemporaryDirectory(prefix="port-ledger-selftest-") as tmp:
        base = Path(tmp)
        repo = base / "repo"
        (repo / "src").mkdir(parents=True)
        classes_dir = base / "classes"
        classes_dir.mkdir()
        java_dir = base / "java_src"
        java_dir.mkdir()

        # 1. Build synthetic obfuscated .class files + ProGuard mappings.
        mappings_file = base / "server.txt"
        mappings_text = "\n".join([
            "net.minecraft.sounds.SoundEvents -> snd:",
            "    net.minecraft.sounds.SoundEvent ANVIL_LAND -> a",
            "net.minecraft.world.entity.FloatBad -> flb:",
            "    10:20:void tick() -> a",
            "net.minecraft.world.entity.FloatGood -> flg:",
            "    10:20:void tick() -> a",
            "net.minecraft.world.entity.DriftBad -> drb:",
            "    10:20:void trigger() -> a",
            "net.minecraft.world.entity.DriftGood -> drg:",
            "    10:20:void trigger() -> a",
            "net.minecraft.world.entity.StaleTarget -> stl:",
            "    10:20:void realMethod() -> a",
        ]) + "\n"
        mappings_file.write_text(mappings_text)

        (classes_dir / "flb.class").write_bytes(
            _build_synthetic_class("flb", "a", "()V", promoted_f32=0.04)
        )
        (classes_dir / "flg.class").write_bytes(
            _build_synthetic_class("flg", "a", "()V", promoted_f32=0.04)
        )
        (classes_dir / "drb.class").write_bytes(
            _build_synthetic_class("drb", "a", "()V",
                                   static_field=("snd", "a", "Lsnd;"), extra_double=0.458)
        )
        (classes_dir / "drg.class").write_bytes(
            _build_synthetic_class("drg", "a", "()V",
                                   static_field=("snd", "a", "Lsnd;"), extra_double=0.458)
        )
        (classes_dir / "stl.class").write_bytes(
            _build_synthetic_class("stl", "a", "()V")
        )

        # Synthetic Rust files
        (repo / "src" / "demo.rs").write_text("\n".join([
            "pub fn float_bad(vy: f64) -> f64 { vy - 0.04_f64 }",
            "pub fn float_good(vy: f64) -> f64 { vy - (0.04_f32 as f64) }",
            "pub fn drift_bad() -> f64 { 1.0 }",
            "pub fn drift_good() -> f64 { let _s = Sound::AnvilLand; 0.458 }",
            "pub fn stale_target_port() -> i32 { 42 }",
        ]) + "\n")

        ledger_data = {
            "entries": [
                {"vanilla": "FloatBad.tick", "owner": "src/demo.rs", "symbol": "float_bad"},
                {"vanilla": "FloatGood.tick", "owner": "src/demo.rs", "symbol": "float_good"},
                {"vanilla": "DriftBad.trigger", "owner": "src/demo.rs", "symbol": "drift_bad"},
                {"vanilla": "DriftGood.trigger", "owner": "src/demo.rs", "symbol": "drift_good"},
                {"vanilla": "StaleTarget.renamedMethod", "owner": "src/demo.rs", "symbol": "stale_target_port"},
                {"vanilla": "StaleTarget.realMethod", "owner": "src/demo.rs", "symbol": "missing_rust_fn"},
            ]
        }
        vanilla = _VanillaInspector(classes_dir=classes_dir, mappings_file=mappings_file)
        findings, _ = audit_gaps(repo, ledger_data, {"float", "drift", "stale"}, vanilla=vanilla)

        float_hits = [f for f in findings if f["kind"] == "float"]
        record(
            "float_detects_f32_widened_mismatch_and_ignores_f32_cast",
            len(float_hits) == 1 and float_hits[0]["vanilla"] == "FloatBad.tick" and "0.04" in float_hits[0]["values"],
            f"got {float_hits}",
        )

        drift_hits = [f for f in findings if f["kind"] == "drift"]
        record(
            "drift_detects_missing_sound_and_constant_and_ignores_matched",
            len(drift_hits) == 1
            and drift_hits[0]["vanilla"] == "DriftBad.trigger"
            and "id:anvil_land" in drift_hits[0]["missing_ids"]
            and "n:0.458" in drift_hits[0]["missing_numbers"],
            f"got {drift_hits}",
        )

        stale_hits = [f for f in findings if f["kind"] == "stale"]
        stale_codes = {(f["vanilla"], f["code"]) for f in stale_hits}
        record(
            "stale_detects_missing_rust_symbol_and_missing_vanilla_method",
            ("StaleTarget.renamedMethod", "stale-vanilla-method") in stale_codes
            and ("StaleTarget.realMethod", "missing-symbol") in stale_codes,
            f"got {sorted(stale_codes)}",
        )

        # 2. Verify `.java` source fallback mode (no .class needed).
        (java_dir / "SourceDemo.java").write_text(
            "class SourceDemo {\n"
            "  void tick() { double y = 1.0 - 0.98F; play(SoundEvents.ANVIL_LAND, 0.713); }\n"
            "}\n"
        )
        (repo / "src" / "src_demo.rs").write_text("pub fn src_demo_tick(y: f64) -> f64 { y - 0.98 }\n")
        src_ledger = {"entries": [{"vanilla": "SourceDemo.tick", "owner": "src/src_demo.rs", "symbol": "src_demo_tick"}]}
        src_van = _VanillaInspector(src_dir=java_dir)
        src_findings, _ = audit_gaps(repo, src_ledger, {"float", "drift", "stale"}, vanilla=src_van)
        src_kinds = {f["kind"] for f in src_findings}
        record(
            "java_source_fallback_detects_float_and_drift",
            src_kinds == {"float", "drift"},
            f"got {src_findings}",
        )

        # 3. Verify graceful skip when Vanilla sources are absent (CI mode).
        no_van = _VanillaInspector()
        ci_findings, ci_stats = audit_gaps(repo, ledger_data, {"float", "drift", "stale"}, vanilla=no_van)
        record(
            "ci_graceful_skip_without_vanilla_sources",
            not ci_stats["vanilla_available"]
            and set(ci_stats["skipped_detectors"]) == {"float", "drift"}
            and any(f["kind"] == "stale" and f["code"] == "missing-symbol" for f in ci_findings),
            f"stats={ci_stats}, findings={ci_findings}",
        )

    passed = sum(1 for c in checks if c["ok"])
    failed = len(checks) - passed
    if as_json:
        print(json.dumps({"passed": passed, "failed": failed, "checks": checks}, indent=1))
    else:
        for c in checks:
            status = "PASS" if c["ok"] else "FAIL"
            extra = "" if c["ok"] else f" -- {c['detail']}"
            print(f"port ledger self-test: [{status}] {c['test']}{extra}")
        print(f"port ledger self-test: {'PASS' if failed == 0 else 'FAIL'} ({passed}/{len(checks)})")
    return 0 if failed == 0 else 1


def main(argv=None):
    argv = list(sys.argv[1:] if argv is None else argv)
    if argv[:1] == ["where"]:
        return where_main(argv[1:])
    parser = argparse.ArgumentParser(prog="port_ledger.py", description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--verify", action="store_true",
                        help="check every claim against the code")
    parser.add_argument("--list", action="store_true", help="print every entry")
    parser.add_argument("--audit-gaps", action="store_true",
                        help="run all opt-in gap detectors (float, drift, stale)")
    parser.add_argument("--check-float", action="store_true",
                        help="check f32-widened-to-f64 literal mismatches against vanilla")
    parser.add_argument("--check-drift", action="store_true",
                        help="check missing vanilla sound/particle/event/numeric constants")
    parser.add_argument("--check-stale", action="store_true",
                        help="check stale Rust symbols and vanilla citations")
    parser.add_argument("--fail-on-gaps", action="store_true",
                        help="exit 1 when --audit-gaps / --check-* reports any finding")
    parser.add_argument("--self-test", action="store_true",
                        help="run offline self-test covering float, drift, and stale detectors")
    parser.add_argument("--vanilla-classes", help="path to extracted vanilla .class directory")
    parser.add_argument("--vanilla-mappings", help="path to Mojang ProGuard server.txt mappings")
    parser.add_argument("--vanilla-src", help="path to decompiled vanilla .java directory")
    parser.add_argument("--root", default=str(ROOT), help="checkout to inspect")
    parser.add_argument("--ledger", help="ledger JSON (default <root>/tools/port_ledger.json)")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args(argv)

    if args.self_test:
        return self_test_main(as_json=args.json)

    detectors = set()
    if args.audit_gaps:
        detectors |= {"float", "drift", "stale"}
    if args.check_float:
        detectors.add("float")
    if args.check_drift:
        detectors.add("drift")
    if args.check_stale:
        detectors.add("stale")

    if not (args.verify or args.list or detectors):
        parser.print_help(sys.stderr)
        return 2
    root = Path(args.root).resolve()
    try:
        data = load_ledger(Path(args.ledger) if args.ledger else root / "tools" / "port_ledger.json")
    except (ValueError, OSError) as error:
        print(f"port ledger: FAIL: {error}", file=sys.stderr)
        return 2
    rc = 0
    if args.list:
        list_main(root, data)
    if args.verify:
        rc = max(rc, verify_main(root, data, args.json))
    if detectors:
        rc = max(rc, gaps_main(root, data, detectors, args))
    return rc


if __name__ == "__main__":
    sys.exit(main())
