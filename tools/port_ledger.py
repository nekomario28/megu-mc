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

`--root` and `--ledger` point the tool at another checkout, which is how the
planted-fault controls in `tests/port_ledger_test.py` break a single claim
without touching the real ledger.
"""
import argparse
import json
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
LEDGER = ROOT / "tools/port_ledger.json"
# The vanilla surface a caller can name: `Class` for a whole-class owner (a
# provider, a manager) or `Class.method` for one member.
VANILLA = re.compile(r"^[A-Z][A-Za-z0-9_]*(?:\.[a-z][A-Za-z0-9_]*)?$")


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


def main(argv=None):
    argv = list(sys.argv[1:] if argv is None else argv)
    if argv[:1] == ["where"]:
        return where_main(argv[1:])
    parser = argparse.ArgumentParser(prog="port_ledger.py", description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--verify", action="store_true",
                        help="check every claim against the code")
    parser.add_argument("--list", action="store_true", help="print every entry")
    parser.add_argument("--root", default=str(ROOT), help="checkout to inspect")
    parser.add_argument("--ledger", help="ledger JSON (default <root>/tools/port_ledger.json)")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args(argv)
    if not (args.verify or args.list):
        parser.print_help(sys.stderr)
        return 2
    root = Path(args.root).resolve()
    try:
        data = load_ledger(Path(args.ledger) if args.ledger else root / "tools" / "port_ledger.json")
    except (ValueError, OSError) as error:
        print(f"port ledger: FAIL: {error}", file=sys.stderr)
        return 2
    if args.list:
        list_main(root, data)
        if not args.verify:
            return 0
    return verify_main(root, data, args.json)


if __name__ == "__main__":
    sys.exit(main())
