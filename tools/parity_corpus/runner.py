#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Differential corpus runner: Megu's 1.21.1 facts against the real vanilla JAR.

    runner.py --list
    runner.py --corpus chunk_light
    runner.py --all [--json] [--verbose]
    runner.py --all --jar /path/to/megu-1.21.1.jar

Exit codes, all strict:

  0  every selected corpus ran and every check held (waived skips are reported)
  1  a divergence: at least one check failed
  2  usage error: no corpus selected, or an unknown corpus name
  3  a selected corpus executed zero checks — a false green, never a pass
  4  a required oracle input is absent and was not waived

A missing JAR is exit 4, not a pass. `--allow-no-jar` waives it and the waived
corpus is printed as `SKIP (jar absent)` so a green run still names what it did
not measure. `--allow-no-mappings` is the same waiver for the bytecode tier.
"""

import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from parity_corpus.bytecode import BytecodeError, default_mappings
from parity_corpus.corpus import (
    CorpusContext,
    CorpusError,
    MissingInput,
    Verdict,
    corpora,
    evaluate,
    run_corpus,
)
from parity_corpus.jar import Jar, JarError, default_jar

# Corpus modules self-register on import; the package `__init__` pulls in the
# original five, and this import adds the runtime-diff corpus so `--all` and
# `--list` see every corpus from the CLI entry point.
from parity_corpus import runtime_diff_corpus  # noqa: F401

EXIT_PASS = 0
EXIT_DIVERGENCE = 1
EXIT_USAGE = 2
EXIT_FALSE_GREEN = 3
EXIT_MISSING_INPUT = 4

_VERDICT_EXIT = {
    Verdict.PASS: EXIT_PASS,
    Verdict.DIVERGENCE: EXIT_DIVERGENCE,
    Verdict.FALSE_GREEN: EXIT_FALSE_GREEN,
    Verdict.MISSING_INPUT: EXIT_MISSING_INPUT,
}


def build_parser():
    parser = argparse.ArgumentParser(
        prog="parity_corpus",
        description="Differential parity corpora: Megu 1.21.1 against the pinned vanilla JAR.",
    )
    parser.add_argument("--list", action="store_true",
                        help="list the corpora and the oracle inputs each one needs")
    parser.add_argument("--corpus", action="append", default=[], metavar="NAME",
                        help="run one corpus (repeatable)")
    parser.add_argument("--all", action="store_true", help="run every corpus")
    parser.add_argument("--json", action="store_true", help="emit the report as JSON")
    parser.add_argument("--verbose", "-v", action="store_true",
                        help="print every check, not only the failures")
    parser.add_argument("--jar", metavar="PATH", help="the pinned 1.21.1 JAR (read-only)")
    parser.add_argument("--mappings", metavar="PATH",
                        help="the pinned Mojang proguard mappings, for the bytecode tier")
    parser.add_argument("--root", metavar="PATH",
                        help="the Megu tree whose source contracts are read")
    parser.add_argument("--allow-no-jar", action="store_true",
                        help="treat an absent JAR as SKIP instead of a failure")
    parser.add_argument("--allow-no-mappings", action="store_true",
                        help="treat absent mappings as SKIP instead of a failure")
    return parser


def select(args, known):
    """The corpus names this invocation runs, or a usage message."""
    selected = list(args.corpus)
    if args.all:
        selected = list(known)
    if not selected:
        return None, "select a corpus with --corpus NAME, --all, or --list"
    unknown = [name for name in selected if name not in known]
    if unknown:
        return None, (f"unknown corpus {unknown[0]!r}; "
                      f"known: {', '.join(known)}")
    ordered = []
    for name in known:
        if name in selected and name not in ordered:
            ordered.append(name)
    return ordered, None


def run(names, context):
    """Run each corpus, capturing a fail-closed absence as a MISSING_INPUT result."""
    results = []
    for name in names:
        try:
            results.append(run_corpus(name, context))
        except MissingInput as error:
            if error.kind == "jar" and context.allow_no_jar:
                results.append(_skip(name, "jar absent"))
            elif error.kind == "mappings" and context.allow_no_mappings:
                results.append(_skip(name, "mappings absent"))
            else:
                raise
    return results


def _skip(name, reason):
    from parity_corpus.corpus import Result
    return Result(name, skip_reason=f"SKIP ({reason})")


def report(results, context, verbose=False):
    """Human-readable report: one block per corpus, failures always shown."""
    total = sum(len(result.checks) for result in results)
    failed = sum(len(result.failures) for result in results)
    skipped = [result for result in results if result.skipped]
    for result in results:
        title = corpora()[result.name].title or result.name
        if result.skipped:
            print(f"{result.name}: {result.skip_reason}")
            continue
        if result.zero_check:
            print(f"{result.name}: FALSE GREEN (executed 0 checks)")
            continue
        verdict = "FAIL" if result.failures else "PASS"
        held = len(result.checks) - len(result.failures)
        print(f"{result.name}: {verdict} ({held}/{len(result.checks)} checks)  {title}")
        if verbose:
            for check in result.checks:
                if not check.failed:
                    print(f"    ok   {check.name}: {check.detail}")
        for check in result.failures:
            print(f"    FAIL {check.name}: {check.detail}")
    waived = ""
    if skipped:
        waived = " [" + ", ".join(f"{result.name}: {result.skip_reason}" for result in skipped) + "]"
    print(f"\n{len(results)} corpora, {total} checks, {failed} failed{waived}")


def report_json(results, context, verdict):
    """The same report as a machine-readable document."""
    jar_path = context.jar_path or default_jar()
    mappings_path = context.mappings_path or default_mappings()
    jar_present = Path(jar_path).is_file()
    digest = None
    if jar_present:
        try:
            with Jar(jar_path) as jar:
                digest = jar.sha1
        except JarError:
            digest = None
    body = {
        "format": 1,
        "verdict": verdict.value,
        "exit": _VERDICT_EXIT[verdict],
        "oracle": {
            "jar": str(jar_path),
            "jar_present": jar_present,
            "jar_sha1": digest,
            "mappings": str(mappings_path),
            "mappings_present": Path(mappings_path).is_file(),
            "root": str(context.root) if context.root else None,
        },
        "corpora": [],
    }
    for result in results:
        entry = {
            "name": result.name,
            "title": corpora()[result.name].title,
            "verdict": result.verdict().value,
            "skip_reason": result.skip_reason or None,
            "checks": len(result.checks),
            "failed": len(result.failures),
            "failures": [
                {"check": check.name, "detail": check.detail} for check in result.failures
            ],
        }
        body["corpora"].append(entry)
    body["checks"] = sum(entry["checks"] for entry in body["corpora"])
    body["failed"] = sum(entry["failed"] for entry in body["corpora"])
    return body


def main(argv=None):
    args = build_parser().parse_args(argv)
    known = corpora()
    if args.list:
        width = max(len(name) for name in known)
        title_width = max(len(cls.title) for cls in known.values())
        for name, cls in known.items():
            needs = ", ".join(cls.needs)
            print(f"{name:<{width}}  {cls.title:<{title_width}}  needs: {needs}")
        return EXIT_PASS
    names, problem = select(args, known)
    if problem is not None:
        print(f"parity_corpus: {problem}", file=sys.stderr)
        return EXIT_USAGE
    context = CorpusContext(
        jar_path=args.jar,
        mappings_path=args.mappings,
        root=args.root,
        allow_no_jar=args.allow_no_jar,
        allow_no_mappings=args.allow_no_mappings,
    )
    try:
        with context:
            results = run(names, context)
    except (MissingInput, JarError, BytecodeError) as error:
        kind = getattr(error, "kind", "jar")
        detail = getattr(error, "detail", str(error))
        if args.json:
            print(json.dumps({
                "format": 1, "verdict": Verdict.MISSING_INPUT.value,
                "exit": EXIT_MISSING_INPUT, "missing": kind, "detail": detail,
            }, indent=2))
        else:
            print(f"MISSING INPUT ({kind}): {detail}", file=sys.stderr)
            print("nothing was measured; pass --allow-no-jar / --allow-no-mappings "
                  "to record the skip explicitly", file=sys.stderr)
        return EXIT_MISSING_INPUT
    except CorpusError as error:
        print(f"parity_corpus: {error}", file=sys.stderr)
        return EXIT_USAGE
    verdict = evaluate(results)
    if args.json:
        print(json.dumps(report_json(results, context, verdict), indent=2))
    else:
        report(results, context, verbose=args.verbose)
    return _VERDICT_EXIT[verdict]


if __name__ == "__main__":
    sys.exit(main())
