#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Static Protocol 767 source parity audit, anchored to data_v767.rs.

Coverage means a specific production source-level dispatch, emission, decoder,
or registry mapping was found. It does not certify wire compatibility or that a
runtime path is reachable. Missing or ambiguous evidence remains a gap.

The server half is read the way rustc compiles it: `src/main.rs` assembles the
binary from `include!`d files, so `src/play_protocol.rs` is expanded with its own
includes before any dispatch is looked for. A serverbound packet counts when a
function that reads frames dispatches the id the peer chose: a `match` arm over
the reader's id, an `if id == ..` guard, a `Some((id, ..))` pattern on the
reader's result, or a poll result naming one frame id. A clientbound packet
counts when a live function writes it through a socket sink. `_phase_for` names
the phase from the owning function and `_owner_phase` overrides that name when
only one phase's table defines the id, because a name is a hint and the table is
the authority. A menu counts when the server writes its `MenuType` into an
`open_screen` frame or returns it from a menu provider.
"""

import argparse
import ast
import json
from pathlib import Path
import re
import sys


ROOT = Path(__file__).resolve().parents[1]
REGISTRIES = {
    "block": "V767_BLOCKS",
    "item": "V767_ITEMS",
    "entity_type": "V767_ENTITY_TYPES",
    "menu": "V767_MENUS",
    "data_component_type": "V767_COMPONENTS",
}
PHASES = ("Handshake", "Status", "Login", "Configuration", "Play")
DIRECTIONS = ("Serverbound", "Clientbound")
STRING = r'"(?:\\.|[^"\\])*"'
RAW_STRING = re.compile(r'(?:b|c)?r(#{0,255})"')
CHARACTER = re.compile(r"'(?:[^'\\\n]|\\(?:.|u\{[A-Fa-f0-9_]+\}))'")
CFG_TEST = re.compile(r'\bcfg\s*\(\s*(?:test\b|all\s*\(\s*test\b)')
INTEGER = r'(?:0x[0-9a-fA-F_]+|[0-9][0-9_]*)'


class AuditError(ValueError):
    """An authoritative table is malformed or incomplete."""


def _blank(chars, start, end):
    for position in range(start, end):
        if chars[position] != "\n":
            chars[position] = " "


def _brace_end(code, start, opening="{", closing="}"):
    depth = 0
    for position in range(start, len(code)):
        if code[position] == opening:
            depth += 1
        elif code[position] == closing:
            depth -= 1
            if depth == 0:
                return position + 1
    raise AuditError(f"unbalanced {opening}{closing} at offset {start}")


def rust_code(source, keep_strings=False):
    """Strip Rust comments, literals for code checks, and cfg(test) items.

    Both output modes preserve offsets. In keep_strings mode string literals
    remain for name-based match arms, while comments and test items disappear.
    """
    comments = list(source)
    code = list(source)
    position = 0
    while position < len(source):
        start = position
        if source.startswith("//", position):
            end = source.find("\n", position)
            position = len(source) if end == -1 else end
        elif source.startswith("/*", position):
            position += 2
            depth = 1
            while position < len(source) and depth:
                if source.startswith("/*", position):
                    depth += 1
                    position += 2
                elif source.startswith("*/", position):
                    depth -= 1
                    position += 2
                else:
                    position += 1
            if depth:
                raise AuditError("unclosed Rust block comment")
        elif raw := RAW_STRING.match(source, position):
            end_marker = '"' + raw.group(1)
            end = source.find(end_marker, raw.end())
            if end == -1:
                raise AuditError("unclosed Rust raw string")
            position = end + len(end_marker)
            _blank(code, start, position)
            continue
        elif source[position] == '"':
            position += 1
            while position < len(source):
                if source[position] == "\\":
                    position += 2
                elif source[position] == '"':
                    position += 1
                    break
                else:
                    position += 1
            else:
                raise AuditError("unclosed Rust string")
            _blank(code, start, position)
            continue
        elif char := CHARACTER.match(source, position):
            position = char.end()
            _blank(code, start, position)
            continue
        else:
            position += 1
            continue
        _blank(comments, start, position)
        _blank(code, start, position)

    clean = "".join(code)
    for attr in re.finditer(r'#\s*\[', clean):
        if code[attr.start()] == " ":
            continue
        bracket = clean.index("[", attr.start())
        attr_end = _brace_end(clean, bracket, "[", "]")
        if not CFG_TEST.search(clean[attr.start():attr_end]):
            continue
        item_start = attr_end
        while True:
            while item_start < len(clean) and clean[item_start].isspace():
                item_start += 1
            if not clean.startswith("#[", item_start):
                break
            item_start = _brace_end(clean, item_start + 1, "[", "]")
        parens = brackets = 0
        item_end = len(clean)
        for pos in range(item_start, len(clean)):
            token = clean[pos]
            if token == "(":
                parens += 1
            elif token == ")":
                parens -= 1
            elif token == "[":
                brackets += 1
            elif token == "]":
                brackets -= 1
            elif not parens and not brackets and token == "{":
                item_end = _brace_end(clean, pos)
                break
            elif not parens and not brackets and token == ";":
                item_end = pos + 1
                break
            elif not parens and not brackets and token == ",":
                # A cfg(test) field/variant ends at the comma, leaving the
                # enclosing item's closing brace intact.
                item_end = pos + 1
                break
            elif not parens and not brackets and token == "}":
                item_end = pos
                break
        _blank(comments, attr.start(), item_end)
        _blank(code, attr.start(), item_end)
    return "".join(comments if keep_strings else code)


def _static_body(source, name):
    code = rust_code(source, keep_strings=True)
    pattern = (r'\b(?:static|const)\s+' + re.escape(name)
               + r'\s*:\s*\[[^\]]*;\s*(\w+)\s*\]\s*=\s*\[')
    found = list(re.finditer(pattern, code))
    if len(found) != 1:
        raise AuditError(f"expected exactly one {name} declaration, found {len(found)}")
    declaration = found[0]
    end = _brace_end(code, declaration.end() - 1, "[", "]")
    count = declaration.group(1)
    if not count.isdecimal():
        constant = re.search(r'\bconst\s+' + re.escape(count)
                             + r'\s*:\s*\w+\s*=\s*(\d+)\s*;', code)
        if not constant:
            raise AuditError(f"unable to resolve {name} length constant {count}")
        count = constant.group(1)
    return code[declaration.end():end - 1], int(count)


def _literal(token):
    value = ast.literal_eval(token)
    if not isinstance(value, str):
        raise AuditError(f"invalid string literal: {token}")
    return value


def _number(token):
    token = token.replace("_", "")
    return int(token, 16 if token.startswith("0x") else 10)


def _entries(source, name, entry_pattern, decode):
    body, declared = _static_body(source, name)
    found = []
    offset = 0
    for match in re.finditer(entry_pattern, body):
        if body[offset:match.start()].strip(" \r\n\t,"):
            raise AuditError(f"unexpected token in {name}: {body[offset:match.start()][:70]!r}")
        found.append(decode(match))
        offset = match.end()
    if body[offset:].strip(" \r\n\t,"):
        raise AuditError(f"unparsed entries in {name}: {body[offset:][:70]!r}")
    if len(found) != declared:
        raise AuditError(f"{name} declared {declared} entries, parsed {len(found)}")
    return found


def parse_authority(root):
    """Return the complete packet table and index-addressed registries."""
    source = (Path(root) / "proto/src/data_v767.rs").read_text(encoding="utf-8")
    packet_pattern = (r'\(\s*PacketPhase::(\w+)\s*,\s*PacketDir::(\w+)\s*,\s*'
                      + f'({STRING})' + r'\s*,\s*(' + INTEGER + r')\s*\)')
    packets = _entries(source, "V767_PACKETS", packet_pattern, lambda m: {
        "phase": m.group(1), "direction": m.group(2),
        "id": _number(m.group(4)), "name": _literal(m.group(3)),
    })
    registries = {}
    for registry, declaration in REGISTRIES.items():
        names = _entries(source, declaration, STRING, lambda m: _literal(m.group()))
        registries[registry] = [{"id": index, "name": name}
                                for index, name in enumerate(names)]
    return packets, registries


def validate_authority(packets, registries):
    errors = []
    ids = set()
    names = set()
    for packet in packets:
        phase, direction, number, name = (packet.get(key) for key in
                                          ("phase", "direction", "id", "name"))
        label = f"packet {phase}/{direction}/{number}/{name}"
        if phase not in PHASES or direction not in DIRECTIONS:
            errors.append(f"{label}: invalid phase or direction")
        if type(number) is not int or not 0 <= number <= 0xffffffff:
            errors.append(f"{label}: invalid protocol ID")
        if not isinstance(name, str) or not re.fullmatch(r'[a-z][a-z0-9_]*', name):
            errors.append(f"{label}: invalid packet name")
        key = (phase, direction, number)
        named = (phase, direction, name)
        if key in ids:
            errors.append(f"{label}: duplicate packet ID")
        if named in names:
            errors.append(f"{label}: duplicate packet name")
        ids.add(key)
        names.add(named)
    for registry, entries in registries.items():
        seen_ids = set()
        seen_names = set()
        for index, entry in enumerate(entries):
            number, name = entry.get("id"), entry.get("name")
            label = f"minecraft:{registry}[{index}]"
            if type(number) is not int or number != index or number in seen_ids:
                errors.append(f"{label}: noncontiguous or duplicate ID {number}")
            if not isinstance(name, str) or not re.fullmatch(r'minecraft:[a-z0-9_./-]+', name):
                errors.append(f"{label}: malformed name {name!r}")
            if name in seen_names:
                errors.append(f"{label}: duplicate name {name}")
            seen_ids.add(number)
            seen_names.add(name)
    return errors


def _read(root, relative):
    path = Path(root) / relative
    return rust_code(path.read_text(encoding="utf-8"), keep_strings=True) if path.exists() else ""


INCLUDE = re.compile(r'\binclude!\s*\(\s*(' + STRING + r')\s*\)\s*;')


def _read_expanded(root, relative, seen=frozenset()):
    """One module's source with its `include!`d files spliced in, as rustc sees it.

    `src/main.rs` builds the server from `include!("play_protocol.rs")`, and
    `src/play_protocol.rs` in turn includes the session, inventory and protocol
    files. Reading a single file therefore hides the phase dispatch tables that
    live one include away — the pre-play state machine and the play consume loop
    both sat in an included file and read as unimplemented.
    """
    path = Path(root) / relative
    if not path.exists():
        return ""
    if relative in seen:
        raise AuditError(f"recursive include! of {relative}")
    seen = seen | {relative}
    base = Path(root).resolve()

    def splice(match):
        target = (path.parent / _literal(match.group(1))).resolve()
        try:
            nested = target.relative_to(base).as_posix()
        except ValueError as exc:
            raise AuditError(f"include! outside the repository: {match.group(1)}") from exc
        return _read_expanded(root, nested, seen)
    return INCLUDE.sub(splice, path.read_text(encoding="utf-8"))


def _module_consts(root):
    """Every integer `const` a production `src/**/*.rs` file declares, by name."""
    consts = {}
    src_dir = Path(root) / "src"
    for path in sorted(src_dir.rglob("*.rs")):
        rel_parts = path.relative_to(src_dir).parts
        if not path.is_file() or "tests" in rel_parts or SRC_TEST_FILE.search(path.name):
            continue
        for found in CONST_DECL.finditer(rust_code(path.read_text(encoding="utf-8"))):
            consts[found.group(1)] = _number(found.group(2))
    return consts


def _clientbound_tables(packets):
    """Phase → the clientbound packet ids that phase's table defines."""
    tables = {phase: set() for phase in PHASES}
    for packet in packets:
        if packet["direction"] == "Clientbound":
            tables[packet["phase"]].add(packet["id"])
    return tables


def _function(source, name):
    code = rust_code(source) if '//' in source or '/*' in source else source
    found = re.search(r'\bfn\s+' + re.escape(name) + r'\s*\(', code)
    if not found:
        return ""
    opening = code.find("{", found.end())
    if opening == -1:
        return ""
    end = _brace_end(code, opening)
    return source[found.start():end]


def _literal_arms(source, match_expression, kind="name"):
    """Read only direct match arms at brace depth one."""
    code = rust_code(source)
    found = re.search(r'\bmatch\s+' + match_expression + r'\s*\{', code)
    if not found:
        return set()
    start = found.end() - 1
    end = _brace_end(code, start)
    values = set()
    depth = 0
    arm = re.compile((INTEGER if kind == "id" else STRING) + r'\s*=>')
    for position in range(start, end):
        if code[position] == "{":
            depth += 1
        elif code[position] == "}":
            depth -= 1
        if depth != 1:
            continue
        if position > start and (code[position - 1].isalnum() or code[position - 1] == "_"):
            continue
        # The token must start at this position, and not inside an identifier.
        match = arm.match(code if kind == "id" else source, position)
        if match:
            token = match.group().split("=>", 1)[0].strip()
            values.add(_number(token) if kind == "id" else _literal(token))
    return values


SOME_LITERAL = re.compile(r'\bSome\s*\(\s*(' + STRING + r')\s*\)')
# An arm's pattern and its `=>` are separated by nothing but `|` alternatives and
# an optional `if` guard; a `{`, `;` or `}` before the arrow means the literal was
# not an arm pattern at all (a nested call, a closure body, a statement).
ARM_LEAD = re.compile(r'[^={};]*=>')


def _some_arms(block):
    """Named `Some("packet")` arms of a match block, guarded arms included.

    `Some("x") if !cond =>` puts a guard between the pattern and the arrow, so a
    rule that only accepts `=>` directly after the literal silently skips every
    guarded arm — which is how the six validated-but-guarded Play families
    (`bundle_delimiter`, `debug_sample`, `recipe`, ...) read as undecoded.
    """
    names = set()
    for match in SOME_LITERAL.finditer(block):
        lead = ARM_LEAD.match(block, match.end(), match.end() + 240)
        if lead:
            names.add(_literal(match.group(1)))
    return names


def _split_arguments(code, opening):
    """Top-level comma-separated arguments of the call starting at `(` opening."""
    end = _brace_end(code, opening, "(", ")")
    stack = []
    arguments = []
    argument_start = opening + 1
    for position in range(opening, end):
        token = code[position]
        if token in "([{":
            stack.append(token)
        elif token in ")]}":
            if stack:
                stack.pop()
        elif token == "," and stack == ["("]:
            arguments.append(code[argument_start:position].strip())
            argument_start = position + 1
    arguments.append(code[argument_start:end - 1].strip())
    if arguments and not arguments[-1]:
        arguments.pop()
    return arguments


def _send_ids(source):
    code = rust_code(source)
    ids = set()
    for match in re.finditer(r'\bsend_packet\s*\(', code):
        arguments = _split_arguments(code, match.end() - 1)
        if len(arguments) >= 3 and re.fullmatch(INTEGER, arguments[1]):
            ids.add(_number(arguments[1]))
    return ids


def _client_packets(source):
    client_sends = set()
    for match in re.finditer(r'\bsend_named\s*\(\s*PacketPhase::(\w+)\s*,\s*('
                             + STRING + r')\s*,', source):
        client_sends.add((match.group(1), _literal(match.group(2))))
    # Public encoder entry points return (packet name, encoded payload) for
    # callers that send through c2s_id/send_raw. Count a concrete encoder body.
    for found in re.finditer(r'\b(?:pub\s+)?fn\s+(encode_[a-z0-9_]+)\s*\(', rust_code(source)):
        encoder = _function(source, found.group(1))
        for item in re.finditer(r'\(\s*(' + STRING + r')\s*,', encoder):
            client_sends.add(("Play", _literal(item.group(1))))
    client_receives = set()
    for phase in PHASES:
        # A phase-scoped name comparison or match arm identifies a decoder.
        for found in re.finditer(r'\bs2c_name\s*\(\s*PacketPhase::' + phase
                                 + r'\s*,\s*pid\s*\)\.as_deref\s*\(\s*\)', source):
            tail = source[found.end():]
            if tail.startswith(" == Some(") or tail.startswith(" != Some("):
                named = re.match(r'\s*[!=]=\s*Some\s*\(\s*(' + STRING + r')\s*\)', tail)
                if named:
                    client_receives.add((phase, _literal(named.group(1))))
            elif re.search(r'\bmatch\s+(?:client|self)\.\s*$', source[max(0, found.start() - 50):found.start()]):
                opening = source.find("{", found.end())
                if opening != -1:
                    end = _brace_end(rust_code(source), opening)
                    client_receives.update(
                        (phase, name) for name in _some_arms(source[opening:end]))
    # `decode_extended_play_event` is the production Play decoder: the match in
    # `decode_play_event` hands it the packet name for every packet it does not
    # read inline. It owns no arms itself — it dispatches the name to one family
    # decoder per packet family, and each family matches `name` against the
    # packet names it decodes. Counting only the entry point read 3 of the 100
    # names the client actually decodes, which is the false "15% covered" this
    # rule used to report. The families are read from the dispatch body, so a
    # renamed or newly split family is followed without a list here.
    if re.search(r'\bdecode_extended_play_event\s*\(', rust_code(source)):
        decoder = _function(source, "decode_extended_play_event")
        client_receives.update(("Play", name) for name in _literal_arms(decoder, r'name'))
        families = sorted(set(re.findall(r'\b(decode_[a-z0-9_]+)\s*\(\s*name\b', decoder)))
        for family in families:
            client_receives.update(
                ("Play", name) for name in _literal_arms(_function(source, family), r'name'))
    return client_sends, client_receives


# Whole files included only under cfg(test), plus the cfg(test)-gated helper
# module, hold no production emissions.
SRC_TEST_FILE = re.compile(r'(?:_tests|test_support)\.rs$')
CONST_DECL = re.compile(r'\bconst\s+([A-Za-z_]\w*)\s*:\s*'
                        r'(?:i64|i32|u32|u16|u8|i16|i8|usize|isize)\s*=\s*('
                        + INTEGER + r')\s*;')
FUNCTION = re.compile(r'\bfn\s+([A-Za-z_]\w*)\s*(?:<[^;{}]*>)?\s*\(')
ITEM_SCOPE = re.compile(r'\b(?:impl|trait|mod|struct|enum|union)\b[^;{}=()]*\{')
# Tokens that mark a function as packet-linked: a socket sink, a fanout
# producer, or the crate's (id, payload) tuple currency.
SINK_TOKENS = (
    "send_packet", "broadcast", "fanout", "SharedBroadcastFrame",
    "BroadcastFrameCache", "frame_for", "queue_play_frame", "write_frame",
    "write_raw_frame", "encoded_frame", "(i64, Vec<u8>)", "(i64,Vec<u8>)",
    "id: &mut i64",
)
PRODUCER_RETURN = re.compile(
    r'->\s*(?:Option\s*<\s*)?(?:\(\s*i64\s*,\s*Vec\s*<|\w*Packet\b)')
# Packet tuples are `(id, payload)` with a non-literal payload; `Some(`/pattern
# contexts are rejected separately.
TUPLE_ID = re.compile(r'\(\s*(' + INTEGER + r'|[A-Za-z_]\w*(?:::\w+)*)\s*,\s*([^\s,])')
WRAPPED_TUPLE = re.compile(r'(?:Some|Ok|Err)\s*\(\s*$')
PATTERN_TAIL = re.compile(r'=(?:>|[^=>])')
# Every call that hands a finished packet to a socket. A closure over one of
# these is a send helper, whatever spelling of the sink it uses.
PACKET_SINK = re.compile(r'\b(?:send_packet|send_broadcast_frame|broadcast_frame'
                         r'|broadcast_packet|frame_for|write_frame|write_raw_frame'
                         r'|fanout_packet_in)\s*\(')
# Names that identify a non-Play phase; anything else defaults to Play.
NAME_PHASES = (
    ("play", "Play"),
    ("login", "Login"),
    ("status", "Status"),
    ("handshake", "Handshake"),
    ("config", "Configuration"),
)
PHASE_OVERRIDES = {
    "negotiate_compression": "Login",
    "read_login_frame": "Login",
}
# The outgoing config packet blob is mutated in place by helpers keyed on the
# packet id they filter, so id/pid comparisons inside config-context code are
# Configuration emission evidence.
CONFIG_CONTEXT = re.compile(r'\b(?:captured_config_packets|load_config_packets)\s*\(')
CONFIG_PARAM = re.compile(r'\b(?:config|cfg)\s*:')


def _dead_annotated(code, position):
    """The item at `position` carries a dead_code allowance.

    Walks the contiguous `#[...]`/`#![...]` attribute block immediately before
    the item; `dead_code` covers `#[allow(dead_code)]` and cfg_attr forms.
    """
    cursor = position
    while True:
        cursor = len(code[:cursor].rstrip())
        if cursor == 0 or code[cursor - 1] != "]":
            return False
        open_bracket = -1
        depth = 0
        for index in range(cursor - 1, -1, -1):
            char = code[index]
            if char == "]":
                depth += 1
            elif char == "[":
                depth -= 1
                if depth == 0:
                    open_bracket = index
                    break
        if open_bracket < 1 or code[open_bracket - 1] != "#":
            return False
        if "dead_code" in code[open_bracket:cursor]:
            return True
        cursor = open_bracket - 1


def _file_allows_dead(code):
    """A module-level `#![allow(dead_code)]`-style attribute covers the file."""
    head = code[:2000]
    return any("dead_code" in match for match in re.findall(r'#!\[[^\]]*\]', head))


def _crate_functions(code):
    """(name, decl_start, body_start, body_end) for every fn with a body."""
    functions = []
    for found in FUNCTION.finditer(code):
        params_open = found.end() - 1
        params_end = _brace_end(code, params_open, "(", ")")
        position = params_end
        parens = 0
        body_start = -1
        while position < len(code):
            char = code[position]
            if char == "(":
                parens += 1
            elif char == ")":
                parens -= 1
            elif parens == 0 and char == "{":
                body_start = position
                break
            elif parens == 0 and char == ";":
                break
            position += 1
        if body_start == -1:
            continue
        functions.append((found.group(1), found.start(), body_start,
                          _brace_end(code, body_start)))
    return functions


def _item_spans(code):
    """(decl_start, body_end) for brace-bodied impl/trait/mod/struct items."""
    spans = []
    for found in ITEM_SCOPE.finditer(code):
        opening = found.end() - 1
        spans.append((found.start(), _brace_end(code, opening)))
    return spans


def _resolve_id(expression, consts):
    """Resolve a packet-id expression: literal, cast, from(), or const path."""
    expr = expression.strip()
    wrapped = re.fullmatch(r'(?:i64|i32|u32|u16|u8|i16|i8|usize|isize)::from\s*\((.*)\)', expr, re.S)
    if wrapped:
        expr = wrapped.group(1).strip()
    cast = re.fullmatch(r'(.*?)\s+as\s+(?:i64|i32|u32|u16|u8|i16|i8|usize|isize)', expr, re.S)
    if cast:
        expr = cast.group(1).strip()
    if re.fullmatch(INTEGER, expr):
        return _number(expr)
    name = expr.rsplit("::", 1)[-1].strip()
    if re.fullmatch(r'[A-Za-z_]\w*', name):
        return consts.get(name)
    return None


def _phase_for(name, signature, body):
    """Best-effort phase attribution for an emission helper."""
    if name in PHASE_OVERRIDES:
        return PHASE_OVERRIDES[name]
    for token, phase in NAME_PHASES:
        if token in name:
            return phase
    if CONFIG_CONTEXT.search(body) or CONFIG_PARAM.search(signature):
        return "Configuration"
    return "Play"


def _match_bound_ids(text, arg_name, phase):
    """Packet ids bound to `arg_name` by `let name = match .. => 0xNN` arms."""
    ids = set()
    binding = re.search(r'\blet\s+(?:mut\s+)?' + re.escape(arg_name)
                        + r"\s*(?::\s*[\w&']+\s*)?=\s*match\b", text)
    if binding:
        for arm in re.finditer(r'=>\s*(0x[0-9a-fA-F]+)\s*[,}]',
                               text[binding.end():binding.end() + 4000]):
            ids.add((phase, _number(arm.group(1))))
    return ids


def _arg_ids(text, expression, consts, phase):
    """Resolve a packet-id argument, falling back to match-bound variables."""
    ids = set()
    value = _resolve_id(expression, consts)
    if value is not None:
        ids.add((phase, value))
    elif re.fullmatch(r'[A-Za-z_]\w*', expression.strip()):
        ids.update(_match_bound_ids(text, expression.strip(), phase))
    return ids


def _emission_ids(text, phase, consts, producer):
    """(phase, id) pairs a stripped code region emits plus PlayName evidence."""
    ids = set()
    names = set()
    for match in re.finditer(r'\bsend_packet\s*\(', text):
        arguments = _split_arguments(text, match.end() - 1)
        if len(arguments) >= 3:
            ids.update(_arg_ids(text, arguments[1], consts, phase))
    for match in re.finditer(r'\bSharedBroadcastFrame::new\s*\(', text):
        arguments = _split_arguments(text, match.end() - 1)
        if arguments:
            value = _resolve_id(arguments[0], consts)
            if value is not None:
                ids.add((phase, value))
    for match in re.finditer(r'\bbroadcast_frame\s*\(', text):
        arguments = _split_arguments(text, match.end() - 1)
        if len(arguments) >= 2:
            value = _resolve_id(arguments[1], consts)
            if value is not None:
                ids.add((phase, value))
    # `fn broadcast_packet(me_eid, id, packet)` / `broadcast_seen_packet(eid,
    # id, packet)` / `fanout_packet_in(audience, predicate, id, packet)`: the
    # crate's fanout helpers put the packet id behind their routing arguments,
    # so a packet that only reaches the wire through them (the `/title` lane's
    # clear_titles, the equipment broadcast) read as unemitted.
    for match in re.finditer(r'\b(?:broadcast_packet|broadcast_seen_packet|'
                             r'broadcast_seen_ex_packet)\s*\(', text):
        arguments = _split_arguments(text, match.end() - 1)
        if len(arguments) >= 3:
            ids.update(_arg_ids(text, arguments[1], consts, phase))
    # `send_broadcast_frame(socket, cache, id, payload)` is the per-socket
    # cached form, so its packet id sits at index 2.
    for match in re.finditer(r'\bsend_broadcast_frame\s*\(', text):
        arguments = _split_arguments(text, match.end() - 1)
        if len(arguments) >= 4:
            ids.update(_arg_ids(text, arguments[2], consts, phase))
    # The crate's whole-packet framer is `fn frame(packet_id, payload)`; the
    # two-argument form with a resolvable first argument names the packet.
    for match in re.finditer(r'(?<![.\w])frame\s*\(', text):
        arguments = _split_arguments(text, match.end() - 1)
        if len(arguments) == 2:
            value = _resolve_id(arguments[0], consts)
            if value is not None:
                ids.add((phase, value))
    for match in TUPLE_ID.finditer(text):
        token = match.group(1)
        if re.fullmatch(INTEGER, token):
            value = _number(token)
        else:
            value = consts.get(token.rsplit("::", 1)[-1])
            if value is None:
                continue
        # Packet tuples are exactly `(id, payload)`; wider tuples are data.
        arguments = _split_arguments(text, match.start())
        if len(arguments) != 2 or arguments[0].strip() != token:
            continue
        echar = match.group(2)
        # Payload position must be an expression, not a literal or closure.
        if not (echar.isalpha() or echar == "_" or echar in "([{&"):
            continue
        word = re.match(r'[A-Za-z_]\w*', text[match.start(2):])
        if word is None or word.group() in ("_", "true", "false"):
            continue
        # Some((id, b))-style destructuring is a pattern, not an emission —
        # except in producer functions returning Option<(i64, Vec<u8>)>.
        if not producer and WRAPPED_TUPLE.search(text[:match.start()]):
            continue
        # `(id, x) =>` / `(id, x) =` puts the tuple in pattern position.
        tail = text[_brace_end(text, match.start(), "(", ")"):].lstrip()
        if PATTERN_TAIL.match(tail):
            continue
        ids.add((phase, value))
    # `write_varint(&mut buf, id)` as a fresh buffer's first write places the
    # packet id at offset zero of a frame body.
    for match in re.finditer(
            r'\blet\s+mut\s+(\w+)\s*=\s*'
            r'(?:Vec::new\s*\(|Vec::with_capacity\s*\(|vec!\s*\[)', text):
        name = re.escape(match.group(1))
        rest = text[match.end():]
        first = re.search(
            r'write_varint\s*\(\s*&mut\s*' + name + r'\s*,\s*([^,)]+)'
            + r'|' + name + r'\s*\.\s*(?:push|extend_from_slice|insert|append)\s*\(',
            rest)
        if first is None or first.group(1) is None:
            continue
        arg = first.group(1).strip()
        # Only a hex literal at offset zero names a packet id; a named const
        # in this position is usually a message or tag id inside the payload.
        if arg.startswith("0x"):
            value = _resolve_id(arg, consts)
            if value is not None:
                ids.add((phase, value))
    # A closure bound here whose body writes a packet sends its first argument
    # as the packet id (`let send_to = |packet, payload| ...`). The sink inside
    # the body may be `send_packet` or one of the cached/broadcast forms, so the
    # test is the sink family, not one spelling of it.
    for match in re.finditer(r'\b(?:let\s+)?(\w+)\s*=\s*(?:move\s+)?\|[^|]*\|', text):
        name = match.group(1)
        position = match.end()
        brace = text.find("{", position)
        semicolon = text.find(";", position)
        if brace != -1 and (semicolon == -1 or brace < semicolon):
            body_end = _brace_end(text, brace)
        elif semicolon != -1:
            body_end = semicolon
        else:
            body_end = len(text)
        if not PACKET_SINK.search(text[match.end():body_end]):
            continue
        for call in re.finditer(r'(?<![.\w])' + re.escape(name) + r'\s*\(', text):
            if match.start() <= call.start() < body_end:
                continue
            arguments = _split_arguments(text, call.end() - 1)
            if arguments:
                ids.update(_arg_ids(text, arguments[0], consts, phase))
    if producer:
        # `(id, out)` producers bind `id` by match arms or build a packet blob
        # whose first byte is the id; the literal sits in arm/vec-tail position.
        for match in re.finditer(r'(?:=>|;|\{)\s*(0x[0-9a-fA-F]+)\s*\}', text):
            ids.add((phase, _number(match.group(1))))
        for match in re.finditer(r'=>\s*(0x[0-9a-fA-F]+)\s*,', text):
            ids.add((phase, _number(match.group(1))))
        for match in re.finditer(r'\[\s*(0x[0-9a-fA-F]+)\s*[,)\]]', text):
            ids.add((phase, _number(match.group(1))))
    if phase == "Configuration":
        # `*id == 0xNN`/`matches!(*pid, ..)` on the outgoing config packet
        # stream is a direct reference to a packet this server serializes.
        for match in re.finditer(r'\b\*?(?:id|pid)\s*[=!]=\s*(' + INTEGER + r')', text):
            ids.add((phase, _number(match.group(1))))
        for match in re.finditer(r'\bmatches!\s*\(\s*\*?(?:id|pid)\s*,([^)]*)\)', text):
            ids.update((phase, _number(token))
                       for token in re.findall(INTEGER, match.group(1)))
    for match in re.finditer(r'\bencode_play_([a-z0-9_]+)\s*\(', text):
        if re.search(r'\bfn\s*$', text[:match.start()]):
            continue
        names.add(match.group(1))
    return ids, names


def _owner_phase(hint, number, phase_ids):
    """The phase whose clientbound table defines `number`, else the hint.

    `_phase_for` reads the owning function's name, and a name is a hint rather
    than evidence: `disconnect_cleanup_with_login` holds the login guard as a
    parameter but runs in the play phase, so its `0x3d` player_info_remove was
    attributed to Login — a phase whose table starts at 0x00 and stops at 0x05 —
    and the packet read as unemitted. An id the hinted phase does not define but
    exactly one other phase does can only belong to that phase; an id several
    tables define (0x00-0x02) keeps the hint, because no table can arbitrate.
    """
    if number in phase_ids.get(hint, ()):
        return hint
    owners = [name for name, ids in phase_ids.items() if number in ids]
    return owners[0] if len(owners) == 1 else hint


def _crate_emissions(root, phase_ids):
    """Union of S2C (phase, id) evidence and PlayName calls across src/**/*.rs."""
    src_dir = Path(root) / "src"
    files = []
    consts = {}
    for _index, path in enumerate(sorted(src_dir.rglob("*.rs"))):
        rel_parts = path.relative_to(src_dir).parts
        if not path.is_file() or "tests" in rel_parts or SRC_TEST_FILE.search(path.name):
            continue
        code = rust_code(path.read_text(encoding="utf-8"))
        for found in CONST_DECL.finditer(code):
            consts[found.group(1)] = _number(found.group(2))
        functions = []
        item_spans = _item_spans(code)
        file_dead = _file_allows_dead(code)
        for name, decl, body_start, body_end in _crate_functions(code):
            enclosing = [decl0 for decl0, end in item_spans if decl0 < decl < end]
            dead = file_dead or _dead_annotated(code, decl) or any(
                _dead_annotated(code, item) for item in enclosing)
            signature = code[decl:body_start]
            functions.append({
                "name": name, "decl": decl, "body": (body_start, body_end),
                "dead": dead, "signature": signature,
            })
        files.append({"code": code, "dead": file_dead, "functions": functions})
    names = {fn["name"] for file in files for fn in file["functions"]}
    edges = {}
    for file_index, file in enumerate(files):
        for fn in file["functions"]:
            body = file["code"][fn["body"][0]:fn["body"][1]]
            edges[(file_index, fn["decl"])] = {
                name for name in re.findall(r'\b[A-Za-z_]\w*', body)
                if name in names and name != fn["name"]
            }
    # Roots are the entry points plus anything referenced from top-level
    # items: static dispatch tables and const fn-pointer arrays bind helpers
    # without a call expression in a function body.
    alive = {"main", "handle_inner"}
    for file in files:
        masked = list(file["code"])
        for fn in file["functions"]:
            _blank(masked, fn["decl"], fn["body"][1])
        alive.update(name for name in re.findall(r'\b[A-Za-z_]\w*', "".join(masked))
                     if name in names)
    queue = list(alive)
    while queue:
        name = queue.pop()
        for file_index, file in enumerate(files):
            for fn in file["functions"]:
                if fn["name"] != name:
                    continue
                for callee in edges[(file_index, fn["decl"])]:
                    if callee not in alive:
                        alive.add(callee)
                        queue.append(callee)
    sent = set()
    for _file_index, file in enumerate(files):
        code = file["code"]
        masked = list(code)
        for fn in file["functions"]:
            _blank(masked, fn["decl"], fn["body"][1])
            if fn["name"] == "handle_inner":
                continue  # phases handled by the handle_inner region scan
            if fn["name"] not in alive:
                continue
            body_chars = list(code[fn["body"][0]:fn["body"][1]])
            # Mask dead nested function bodies inside the live body.
            for other in file["functions"]:
                if other["name"] in alive or other["decl"] == fn["decl"]:
                    continue
                if fn["body"][0] < other["decl"] < fn["body"][1]:
                    _blank(body_chars, other["decl"] - fn["body"][0],
                           other["body"][1] - fn["body"][0])
            body = "".join(body_chars)
            signature = fn["signature"]
            producer = bool(PRODUCER_RETURN.search(signature))
            gated = producer or any(token in signature + body for token in SINK_TOKENS)
            if not gated:
                continue
            phase = _phase_for(fn["name"], signature, body)
            ids, found_names = _emission_ids(signature + body, phase, consts, producer)
            sent.update((_owner_phase(phase, number, phase_ids), number)
                        for _, number in ids)
            sent.update(("PlayName", found) for found in found_names)
        # Top-level items (statics, consts, mod bodies) get the same scan when
        # they sit in packet-linked context.
        text = "".join(masked)
        if any(token in text for token in SINK_TOKENS):
            ids, found_names = _emission_ids(text, "Play", consts, producer=False)
            sent.update(ids)
            sent.update(("PlayName", found) for found in found_names)
    return sent


# Readers that hand back one decoded frame. The id they return was chosen by the
# peer, so an id a function compares it against is a serverbound packet.
FRAME_READERS = ("read_preplay_frame", "read_preplay_frame_with_legacy",
                 "read_login_frame", "read_login_frame_cap",
                 "read_packet", "next_frame", "config_next_frame", "rx.next")
FRAME_READER_CALL = "|".join(re.escape(reader) for reader in FRAME_READERS)
# `let (pid, body) = ... rx.next(..)` / `let (id, hs) = read_preplay_frame(..)`.
WIRE_ID_BINDING = re.compile(
    r'let\s*\(\s*(\w+)\s*,[^=;{}]*=\s*(?:match\s+)?[^;{}]{0,200}?'
    r'(?:' + FRAME_READER_CALL + r')\s*\(')
# `if let Some((0, _)) = read_preplay_frame(..)` and the arm form
# `match read_preplay_frame(..) { Some((3, _)) => .. }`.
FRAME_ID_PATTERN = re.compile(r'Some\s*\(\s*\(\s*(' + INTEGER + r')\s*,[^)]*\)\s*\)')
# A poll result that names one frame id: `RxOut::Frame(0x0c, _)`,
# `ConfigPoll::Frame(0x07)`.
POLL_FRAME = re.compile(r'\b(?:RxOut|ConfigPoll|RxPoll)::Frame\s*\(\s*(' + INTEGER + r')')
# `fn screen(&self) -> (i64, &'static str)`: the menu provider's return type.
_MENU_PROVIDER_RETURN = re.compile(r'->\s*\(\s*i64\s*,')


def _wire_ids(text):
    """Names a function binds to a packet id its frame reader returned."""
    return {match.group(1) for match in WIRE_ID_BINDING.finditer(text)}


def _frame_id_patterns(text):
    """Ids a received frame id is matched against as `Some((id, body))`."""
    ids = set()
    for match in FRAME_ID_PATTERN.finditer(text):
        after = text[match.end():match.end() + 48]
        before = text[max(0, match.start() - 320):match.start()]
        if re.match(r'\s*=\s*(?:\w+::)*(?:' + FRAME_READER_CALL + r')\s*\(', after) or \
                re.search(r'\bmatch\s+[^;{}]{0,240}?(?:' + FRAME_READER_CALL + r')\s*\(',
                          before):
            ids.add(_number(match.group(1)))
    return ids


def _id_guards(text, names, consts):
    """Ids a received frame id is compared against: `if id != 0`."""
    ids = set()
    for name in names:
        for match in re.finditer(
                r'\b' + re.escape(name) + r'\s*[=!]=\s*([^&|;)\n{]+)', text):
            value = _resolve_id(match.group(1), consts)
            if value is not None:
                ids.add(value)
    return ids


def _pattern_ids(pattern, consts):
    """Packet ids of one dispatch-arm pattern; guards and consts resolved."""
    ids = set()
    pattern = re.sub(r'#\s*\[[^\]]*\]', ' ', pattern).strip()
    if not pattern or pattern == "_":
        return ids
    for alternative in pattern.split("|"):
        alternative = alternative.strip()
        literal = re.fullmatch(INTEGER, alternative)
        if literal:
            ids.add(_number(literal.group()))
            continue
        guarded = re.fullmatch(r'(' + INTEGER + r')\s+if\s+.+', alternative, re.S)
        if guarded:
            ids.add(_number(guarded.group(1)))
            continue
        # `id if id == 0x0b` / `id if id == i64::from(PACKET_CONST)`.
        const_guard = re.fullmatch(r'\w+\s+if\s+\w+\s*==\s*(.+)', alternative, re.S)
        if const_guard:
            value = _resolve_id(const_guard.group(1), consts)
            if value is not None:
                ids.add(value)
    return ids


def _dispatch_ids(text, scrutinee, consts):
    """Ids of the arms of `match <scrutinee> { .. }` in `text`."""
    ids = set()
    for match in re.finditer(r'\bmatch\s+' + re.escape(scrutinee) + r'\s*\{', text):
        opening = match.end() - 1
        end = _brace_end(text, opening)
        depth = 0
        pattern_start = opening + 1
        position = opening + 1
        while position < end - 1:
            char = text[position]
            if char in "([{":
                depth += 1
            elif char in ")]}":
                depth -= 1
            elif depth == 0 and text.startswith("=>", position):
                ids.update(_pattern_ids(text[pattern_start:position], consts))
                # A block arm ends at its own closing brace and needs no comma;
                # an expression arm ends at the first top-level comma.
                body = position + 2
                while body < end - 1 and text[body].isspace():
                    body += 1
                if body < end - 1 and text[body] == "{":
                    position = _brace_end(text, body)
                else:
                    position = body
                    inner = 0
                    while position < end - 1:
                        token = text[position]
                        if token in "([{":
                            inner += 1
                        elif token in ")]}":
                            inner -= 1
                        elif inner == 0 and token == ",":
                            break
                        position += 1
                if position < end - 1 and text[position] == ",":
                    position += 1
                pattern_start = position
                continue
            position += 1
    return ids


def _serverbound_evidence(code, consts):
    """(phase, id) serverbound evidence over compiled production code.

    A serverbound packet is implemented when a function that reads frames
    dispatches the id the peer sent: a `match` arm over the reader's id, an `if
    id == ..` guard, a `Some((id, ..))` pattern on the reader's result, or a poll
    result naming one frame id. Nothing is inferred from the packet name, so an
    id that only appears in a comment or a payload never counts.
    """
    found = set()
    for name, decl, body_start, body_end in _crate_functions(code):
        body = code[body_start:body_end]
        bindings = _wire_ids(body)
        ids = _frame_id_patterns(body)
        ids.update(_number(match.group(1)) for match in POLL_FRAME.finditer(body))
        for binding in bindings:
            ids |= _dispatch_ids(body, binding, consts)
        if bindings:
            ids |= _id_guards(body, bindings, consts)
        if ids:
            found.update((_phase_for(name, code[decl:body_start], body), number)
                         for number in ids)
    return found


def _preplay_regions(code, functions):
    """The pre-play state machine's handshake, status and login regions.

    The three phases share one reader rather than a `match` on an id, so the
    audit reads the same boundaries the protocol has: the handshake read, the
    `next == 1` status branch, the `next != 2` login branch, and the point where
    login hands off to configuration. A boundary that moves is an AuditError
    instead of a silent 0% for three phases.
    """
    login_at = [match.start() for match in re.finditer(r'\bif\s+next\s*!=\s*2\b', code)]
    if len(login_at) != 1:
        raise AuditError(f"the `if next != 2` login branch appears {len(login_at)}×; "
                         "the pre-play pipeline moved")
    login_at = login_at[0]
    start = 0
    for _name, _decl, body_start, body_end in functions:
        if body_start < login_at < body_end:
            start = body_start
            break
    status_at = [match.start() for match in re.finditer(r'\bif\s+next\s*==\s*1\b', code)
                 if start < match.start() < login_at]
    if not status_at:
        raise AuditError("no status branch between the handshake read and login")
    config_at = [match.start() for match in
                 re.finditer(r'\blet\s+cfg\s*=\s*load_config_packets\s*\(\s*\)', code)
                 if match.start() > login_at]
    if not config_at:
        raise AuditError("no `let cfg = load_config_packets()` after the login branch")
    return (code[start:status_at[-1]], code[status_at[-1]:login_at],
            code[login_at:config_at[0]])


def _server_packets(root, module, consts, phase_ids):
    """(serverbound, clientbound) evidence across the compiled server module."""
    code = rust_code(module)
    c2s = _serverbound_evidence(code, consts)
    functions = _crate_functions(code)
    # A module that reads the pre-play pipeline has to expose its boundaries; a
    # module that does not read pre-play frames makes no claim about those
    # phases, so the split is skipped rather than invented.
    if re.search(r'\b(?:read_preplay_frame|read_login_frame|read_login_frame_cap)\s*\(',
                 code):
        handshake, status, login = _preplay_regions(code, functions)
    else:
        handshake = status = login = ""
    # The handshake reader rejects anything but id 0 and then parses the
    # handshake body; both halves are the 0x00 handler.
    if re.search(r'\bhandshake_parts\s*\(', handshake) and \
            re.search(r'\bif\s+id\s*!=\s*0\b', handshake):
        c2s.add(("Handshake", 0))
    sent = _crate_emissions(root, phase_ids)
    for region, phase in ((status, "Status"), (login, "Login")):
        c2s.update((phase, number) for number in _frame_id_patterns(region))
        # The pipeline's own replies are in-phase even though the function that
        # sends them spans every phase: the status response and pong leave from
        # the status region, Login Success from the login region, and the
        # per-function pass above reads the whole function as one phase.
        ids, found_names = _emission_ids(region, phase, consts, producer=False)
        sent.update((_owner_phase(phase, number, phase_ids), number)
                    for _hint, number in ids)
        sent.update(("PlayName", found) for found in found_names)
    # The login branch is chosen by `next`, then the first login frame must be
    # `login_start` (0x00) and the identity decoder reads it.
    if re.search(r'\blid\s*!=\s*0\b', login) and re.search(r'\blogin_identity\s*\(', login):
        c2s.add(("Login", 0))
    return c2s, sent


def _menu_provider_ids(code, consts):
    """Menu kinds a `fn screen() -> (i64, &'static str)` provider returns.

    The provider is the vanilla `MenuProvider` seam: every kind it hands back is
    a menu an open-screen frame can carry, so the pair's first element is the
    menu id whether the title beside it is a literal ("Repair & Name") or an
    expression (the villager/wandering-trader choice).
    """
    ids = set()
    for name, decl, body_start, body_end in _crate_functions(code):
        if name != "screen" or not _MENU_PROVIDER_RETURN.search(code[decl:body_start]):
            continue
        body = code[body_start:body_end]
        ids.update(_number(found.group(1))
                   for found in re.finditer(r'\(\s*(' + INTEGER + r')\s*,', body))
        for found in re.finditer(r'\(\s*([A-Za-z_]\w*)\s*,\s*', body):
            value = _resolve_id(found.group(1), consts)
            if value is not None:
                ids.add(value)
    return ids


def _menu_type_returns(code, consts):
    """Ids every `fn menu_type()` in the module returns: `BlockMenu`, `FurnaceKind`."""
    ids = set()
    for name, _decl, body_start, body_end in _crate_functions(code):
        if name != "menu_type":
            continue
        for found in re.finditer(r'=>\s*([^,;\n]+)', code[body_start:body_end]):
            value = _resolve_id(found.group(1), consts)
            if value is not None:
                ids.add(value)
    return ids


def _open_screen_ids(code, functions, open_id, consts):
    """Menu kinds written into an `open_screen` frame body.

    The client picks its screen from the `MenuType` varint, which is the second
    field the server writes into the frame body (window id first). Reading the
    write that reaches the frame is evidence about the wire, not about a name:
    the crafting table writes `12` inline and the container family writes
    `menu.menu_type()`.
    """
    family = _menu_type_returns(code, consts)
    ids = set()
    for _name, _decl, body_start, body_end in functions:
        body = code[body_start:body_end]
        for match in re.finditer(r'\bsend_packet\s*\(', body):
            arguments = _split_arguments(body, match.end() - 1)
            if len(arguments) < 3 or _resolve_id(arguments[1], consts) != open_id:
                continue
            buffer = arguments[2].strip()
            if not re.fullmatch(r'[A-Za-z_]\w*', buffer):
                continue
            # The frame body is built after the buffer's own initialisation; one
            # function reuses `p` for several frames, so the run starts there
            # rather than at the top of the function.
            init = None
            for found in re.finditer(r'\blet\s+mut\s+' + re.escape(buffer)
                                     + r'\s*(?::[^=]+)?=\s*', body[:match.start()]):
                init = found.end()
            if init is None:
                continue
            writes = []
            for found in re.finditer(r'\bwrite_varint\s*\(', body[init:match.start()]):
                arguments = _split_arguments(body[init:match.start()], found.end() - 1)
                if len(arguments) < 2:
                    continue
                if re.sub(r'^&\s*mut\s+', '', arguments[0].strip()) != buffer:
                    continue
                writes.append(arguments[1].strip())
            if len(writes) < 2:
                continue
            kind = writes[1]
            value = _resolve_id(kind, consts)
            if value is not None:
                ids.add(value)
            elif re.fullmatch(r'\w+\s*\.\s*menu_type\s*\(\s*\)', kind):
                ids |= family
    return ids


def _server_menus(root, items_code, module, packets, consts):
    """Menu ids the server can put in an open-screen frame."""
    open_id = next((packet["id"] for packet in packets
                    if packet["phase"] == "Play" and packet["direction"] == "Clientbound"
                    and packet["name"] == "open_screen"), None)
    if open_id is None:
        # A table that defines no open_screen makes no menu claim; the real
        # repository's menu coverage is pinned by the audit's own test, so a
        # renamed frame fails there instead of silently scoring zero here.
        return set()
    ids = _menu_provider_ids(rust_code(items_code), consts)
    # The open-screen writers live on both sides of the include seam: the
    # container/furnace windows in menus_and_items.rs, the crafting table in
    # play_protocol.rs.
    for text in (rust_code(items_code), rust_code(module)):
        ids |= _open_screen_ids(text, _crate_functions(text), open_id, consts)
    workstation_source = _read(root, "src/gameplay/workstations_and_mounts.rs")
    workstation_code = rust_code(workstation_source)
    menu_constants = {match.group(1): _number(match.group(2)) for match in re.finditer(
        r'\bconst\s+(WM_MENU_[A-Z_]+)\s*:\s*i64\s*=\s*(' + INTEGER + r')\s*;', workstation_code)}
    # LiveMenu dispatches to workstation screen() methods whose returned kind
    # is a named constant in the same production module.
    live = _function(items_code, "screen")
    for helper in re.findall(r'\bSelf::\w+\s*\([^)]*\)\s*=>\s*(\w+)::screen\s*\(\s*\)', live):
        implementation = re.search(r'\bimpl\s+' + re.escape(helper) + r'\s*\{', workstation_code)
        if not implementation:
            continue
        body = workstation_source[implementation.start():_brace_end(workstation_code, implementation.end() - 1)]
        for name in re.findall(r'\(\s*(WM_MENU_[A-Z_]+)\s*,\s*' + STRING, _function(body, "screen")):
            if name in menu_constants:
                ids.add(menu_constants[name])
    return ids


def _registry_evidence(root, packets, registries, module, consts):
    evidence = {key: {"server": set(), "client": set()} for key in registries}
    errors = []
    blocks = registries["block"]
    items = registries["item"]
    proto = _read(root, "proto/src/table.rs")
    server_items = _read(root, "src/gameplay/menus_and_items.rs")
    if re.search(r'\bRegistry::from_dense_names\s*\(\s*&V767_BLOCKS\s*\)', rust_code(proto)):
        evidence["block"]["client"].update(range(len(blocks)))
    if re.search(r'\bRegistry::from_dense_names\s*\(\s*&V767_ITEMS\s*\)', rust_code(proto)):
        evidence["item"]["client"].update(range(len(items)))
    asset_path = Path(root) / "assets/blocks_1211.json"
    state_path = Path(root) / "assets/block_states_1211.json"
    if asset_path.exists() and state_path.exists():
        try:
            asset = json.loads(asset_path.read_text(encoding="utf-8"))
            states = json.loads(state_path.read_text(encoding="utf-8"))["blocks"]
            if len(asset) != len(blocks) or len(states) != len(blocks):
                errors.append(f"block asset count mismatch: v767={len(blocks)} blocks={len(asset)} states={len(states)}")
            next_state = 0
            for index, row in enumerate(blocks):
                if index >= len(asset) or index >= len(states):
                    continue
                block = asset[index]
                state = states[index]
                if block.get("id") != index or block.get("name") != row["name"].removeprefix("minecraft:"):
                    errors.append(f"block asset mismatch at {index}: {row['name']}")
                if not isinstance(state, list) or len(state) != 3 or state[0] != row["name"] or state[1] != next_state or type(state[2]) is not int or state[2] <= 0:
                    errors.append(f"block state asset mismatch at {index}: {row['name']}")
                else:
                    next_state += state[2]
                if block.get("id") == index and block.get("name") == row["name"].removeprefix("minecraft:") and state[0] == row["name"]:
                    evidence["block"]["server"].add(index)
        except (OSError, ValueError, TypeError, KeyError, IndexError) as exc:
            errors.append(f"invalid block assets: {exc}")
    elif asset_path.exists() or state_path.exists():
        # Both files are gitignored local outputs from the pinned 1.21.1 jar:
        # on a clean-room checkout where neither exists, skip (matching
        # `_component_wire_vectors`); a half-generated pair still fails closed.
        errors.append("missing block assets/blocks_1211.json or assets/block_states_1211.json")
    try:
        if re.search(r'\buse\s+(?:[\w:]+::)?V767_ITEMS\s+as\s+ITEM_NAMES\s*;', rust_code(server_items)):
            proto_data = _read(root, "proto/src/data_v767.rs")
            names = _entries(proto_data, "V767_ITEMS", STRING, lambda m: _literal(m.group()))
            for item in items:
                if item["id"] < len(names) and item["name"] == names[item["id"]]:
                    evidence["item"]["server"].add(item["id"])
                else:
                    errors.append(f"item table mismatch at {item['id']}: {item['name']}")
        else:
            names = _entries(server_items, "ITEM_NAMES", STRING, lambda m: _literal(m.group()))
            for item in items:
                if item["id"] < len(names) and item["name"] == "minecraft:" + names[item["id"]]:
                    evidence["item"]["server"].add(item["id"])
                else:
                    errors.append(f"item table mismatch at {item['id']}: {item['name']}")
    except AuditError as exc:
        errors.append(str(exc))

    entity_source = _read(root, "sim/src/entity_registry.rs")
    client_entity = _read(root, "client-port/src/entity_rig.rs")
    if re.search(r'\bfn\s+loaded_entity_registry\b', rust_code(entity_source)) and "assets/vanilla_world_facts_1211.json" in entity_source:
        world_facts_path = Path(root) / "assets/vanilla_world_facts_1211.json"
        if world_facts_path.exists():
            try:
                wf = json.loads(world_facts_path.read_text(encoding="utf-8"))
                listed = wf.get("entity_types")
                if not isinstance(listed, list) or len(listed) != len(registries["entity_type"]):
                    errors.append(
                        f"server entity_types asset count mismatch: v767={len(registries['entity_type'])} world_facts={len(listed) if isinstance(listed, list) else 'invalid'}"
                    )
                else:
                    for index, row in enumerate(listed):
                        name = row.get("id") if isinstance(row, dict) else None
                        if isinstance(name, str) and not name.startswith("minecraft:"):
                            name = "minecraft:" + name
                        if name == registries["entity_type"][index]["name"]:
                            evidence["entity_type"]["server"].add(index)
                        else:
                            errors.append(f"server entity_types asset mismatch at {index}: {name!r}")
            except (OSError, ValueError, TypeError, KeyError, IndexError) as exc:
                errors.append(f"invalid server world facts entity_types: {exc}")
    else:
        for match in re.finditer(r'\bentity_spec_1211!\s*\(\s*(' + INTEGER + r')\s*,\s*(' + STRING + r')', entity_source):
            number = _number(match.group(1))
            if number < len(registries["entity_type"]) and registries["entity_type"][number]["name"] == "minecraft:" + _literal(match.group(2)):
                evidence["entity_type"]["server"].add(number)
    # Natural spawning handles a subset of entity types. Check its explicit
    # dispatch names against the authority without requiring every entity to
    # be naturally spawnable (e.g. projectiles and display entities).
    natural_spawner = _read(root, "src/entities/natural_spawner.rs")
    if natural_spawner:
        spawn_names = _literal_arms(_function(natural_spawner, "from_id"), r'id')
        registered_names = {entry["name"] for entry in registries["entity_type"]}
        for name in sorted(spawn_names - registered_names):
            errors.append(f"natural spawner references unknown entity type: {name}")
    if re.search(r'\bfn\s+canonical_entity_type_order\b', rust_code(client_entity)) and "assets/vanilla_world_facts_1211.json" in client_entity:
        world_facts_path = Path(root) / "assets/vanilla_world_facts_1211.json"
        if world_facts_path.exists():
            try:
                wf = json.loads(world_facts_path.read_text(encoding="utf-8"))
                listed = wf.get("entity_types")
                if not isinstance(listed, list) or len(listed) != len(registries["entity_type"]):
                    errors.append(
                        f"entity_types asset count mismatch: v767={len(registries['entity_type'])} world_facts={len(listed) if isinstance(listed, list) else 'invalid'}"
                    )
                else:
                    for index, row in enumerate(listed):
                        name = row.get("id") if isinstance(row, dict) else None
                        if name == registries["entity_type"][index]["name"]:
                            evidence["entity_type"]["client"].add(index)
                        else:
                            errors.append(f"entity_types asset mismatch at {index}: {name!r}")
            except (OSError, ValueError, TypeError, KeyError, IndexError) as exc:
                errors.append(f"invalid world facts entity_types: {exc}")
    else:
        try:
            names = _entries(client_entity, "ENTITY_IDS", STRING,
                             lambda entry: _literal(entry.group(0)))
            for index, name in enumerate(names):
                if index < len(registries["entity_type"]) and registries["entity_type"][index]["name"] == name:
                    evidence["entity_type"]["client"].add(index)
        except AuditError as exc:
            errors.append(str(exc))

    server_menus = server_items + "\n" + module
    # Menu ids appear as the kind of a live-opened screen, as the kind a menu
    # provider returns beside its title, or as the `MenuType` varint the server
    # writes into an `open_screen` frame.
    for number in _server_menus(root, server_items, module, packets, consts):
        if number < len(registries["menu"]):
            evidence["menu"]["server"].add(number)
    ui = _read(root, "client-ui/src/container_screen.rs")
    try:
        body, _ = _static_body(ui, "ALL_VANILLA_MENUS")
        for match in re.finditer(r'\b(?:chest_schema|standard_schema)\s*\(\s*(' + INTEGER + r')\s*,\s*(' + STRING + r')', body):
            number = _number(match.group(1))
            if number < len(registries["menu"]) and registries["menu"][number]["name"] == _literal(match.group(2)):
                evidence["menu"]["client"].add(number)
    except AuditError as exc:
        errors.append(str(exc))

    comp_source = _read(root, "proto/src/item_components.rs")
    decoder = _function(comp_source, "decode_from_reader")
    decoded = {match.group(1) for match in re.finditer(r'(' + STRING + r')\s*=>', decoder)}
    decoded_names = {_literal(token) for token in decoded}
    for entry in registries["data_component_type"]:
        if entry["name"] in decoded_names:
            evidence["data_component_type"]["client"].add(entry["id"])
    server_code = rust_code(server_menus)
    for match in re.finditer(r'\bconst\s+((?:WM_)?COMP_[A-Z_0-9]+)\s*:\s*i64\s*=\s*(' + INTEGER + r')\s*;', server_code):
        number = _number(match.group(2))
        if number < len(registries["data_component_type"]) and len(re.findall(r'\b' + re.escape(match.group(1)) + r'\b', server_code)) > 1:
            evidence["data_component_type"]["server"].add(number)
    errors.extend(_component_wire_vectors(root, registries["data_component_type"]))
    return evidence, errors


def _component_wire_vectors(root, entries):
    """The generated component wire artifact must name the authority's ids.

    `tools/component_wire_oracle.py` records, per `minecraft:data_component_type`
    id, the bytes the pinned 1.21.1 jar's own stream codec writes. The artifact is
    a local output, so an absent one is not a finding; a present one whose ids,
    order or names disagree with `data_v767.rs` is, because then the vector set
    covers a different registry than the protocol this tree ships.
    """
    path = Path(root) / "assets/component_wire_vectors_1211.json"
    if not path.exists():
        return []
    try:
        artifact = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        return [f"assets/component_wire_vectors_1211.json: {exc}"]
    rows = artifact.get("components") or []
    if artifact.get("component_count") != len(entries) or len(rows) != len(entries):
        return [f"assets/component_wire_vectors_1211.json: {len(rows)} component rows, "
                f"header {artifact.get('component_count')}, expected {len(entries)}"]
    problems = []
    for index, row in enumerate(rows):
        if row.get("id") != index or row.get("name") != entries[index]["name"]:
            problems.append(f"assets/component_wire_vectors_1211.json: row {index} is "
                            f"{row.get('id')} {row.get('name')}, expected "
                            f"{entries[index]['id']} {entries[index]['name']}")
            break
    return problems


def audit(root=ROOT):
    root = Path(root)
    packets, registries = parse_authority(root)
    integrity = validate_authority(packets, registries)
    module = _read_expanded(root, "src/play_protocol.rs")
    client = _read(root, "client-app/src/protocol.rs")
    phase_ids = _clientbound_tables(packets)
    consts = _module_consts(root)
    server_recv, server_sent = _server_packets(root, module, consts, phase_ids)
    client_sent, client_recv = _client_packets(client)
    evidence, asset_errors = _registry_evidence(root, packets, registries, module, consts)
    tables = {}
    for phase in PHASES:
        for direction in DIRECTIONS:
            key = f"{phase}/{direction}"
            entries = [packet for packet in packets if packet["phase"] == phase and packet["direction"] == direction]
            rows = []
            for packet in entries:
                number, name = packet["id"], packet["name"]
                packet_key = (phase, number)
                if direction == "Serverbound":
                    server_ok = packet_key in server_recv
                    client_ok = (phase, name) in client_sent
                else:
                    server_ok = packet_key in server_sent or ("PlayName", name) in server_sent and phase == "Play"
                    client_ok = (phase, name) in client_recv
                rows.append({**packet, "server_covered": server_ok, "client_covered": client_ok})
            tables[key] = _table(rows)
    for registry, entries in registries.items():
        rows = [{**row, "server_covered": row["id"] in evidence[registry]["server"],
                 "client_covered": row["id"] in evidence[registry]["client"]} for row in entries]
        tables[f"minecraft:{registry}"] = _table(rows)
    return {"protocol": 767, "source": "proto/src/data_v767.rs",
            "integrity_errors": integrity, "asset_errors": asset_errors, "tables": tables}


def _table(rows):
    total = len(rows)
    server = sum(row["server_covered"] for row in rows)
    client = sum(row["client_covered"] for row in rows)
    gaps = [row for row in rows if not row["server_covered"] or not row["client_covered"]]
    return {"total": total, "server_covered": server, "client_covered": client,
            "server_percent": round(100 * server / total, 2) if total else 100.0,
            "client_percent": round(100 * client / total, 2) if total else 100.0,
            "gap_count": len(gaps), "missing_server": [row for row in rows if not row["server_covered"]],
            "missing_client": [row for row in rows if not row["client_covered"]], "gaps": gaps}


def display(report):
    print("Table | Total in v767 | Server Covered | Client Covered | Gaps")
    print("--- | ---: | ---: | ---: | ---:")
    for name, table in report["tables"].items():
        print(f"{name} | {table['total']} | {table['server_covered']} ({table['server_percent']:.2f}%) | "
              f"{table['client_covered']} ({table['client_percent']:.2f}%) | {table['gap_count']}")
    for side in ("missing_server", "missing_client"):
        print(f"\n{side} (all entries)")
        for name, table in report["tables"].items():
            missing = table[side]
            if missing:
                print(f"{name}: " + ", ".join(f"{entry['id']:#04x} {entry['name']}" for entry in missing))
    for error in report["integrity_errors"] + report["asset_errors"]:
        print(f"INTEGRITY: {error}", file=sys.stderr)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=ROOT, help="repository root for audit")
    parser.add_argument("--json", action="store_true", help="full machine-readable coverage diff")
    parser.add_argument("--verify-registry-integrity", action="store_true", help="exit 1 on malformed canonical tables or block/item assets")
    args = parser.parse_args(argv)
    try:
        report = audit(args.root)
    except (AuditError, OSError, ValueError, SyntaxError, TypeError) as exc:
        print(json.dumps({"error": str(exc)}) if args.json else f"AUDIT FAILED: {exc}", file=sys.stdout if args.json else sys.stderr)
        return 1
    if args.json:
        print(json.dumps(report, ensure_ascii=False, indent=2))
    else:
        display(report)
    return int(args.verify_registry_integrity and bool(report["integrity_errors"] or report["asset_errors"]))


if __name__ == "__main__":
    sys.exit(main())
