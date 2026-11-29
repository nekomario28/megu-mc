#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Fail a focused `cargo test` run that executed nothing.

`cargo test -- <name filter>` exits 0 when the filter matches no test: the
harness prints `running 0 tests` for the target and `test result: ok. 0
passed`, so a renamed test, a deleted `#[test]`, a moved target or a typo'd
filter turns a whole gate into a green line that measured nothing. Cargo's own
exit status cannot tell that apart from a real pass, and neither can a `set -e`
script around it.

This is the reusable owner of "the run executed the tests it claimed".
`tools/native_cargo_gate.py` is the single-target case (it also pins the exact
test name and `#[ignore]` state); a focused stage that selects tests by name
filter wraps its cargo command here:

    python3 tools/cargo_test_contract.py --min-executed 20 --max-ignored 0
        --expect-filter gpu_ --
        cargo test --manifest-path client-gpu/Cargo.toml --offline --locked -j 2 -- gpu_

The wrapped command's output is echoed when it fails or when the contract is
violated, and a one-line verdict carrying the executed/ignored counts and the
target count is printed on success, so a log records what ran.

Usage: python3 tools/cargo_test_contract.py [options] -- <command...>
       python3 tools/cargo_test_contract.py --check-output PATH [options]
Options:
  --min-executed N    tests that must have actually run (>= 1; default 1)
  --max-ignored N     ignored tests allowed (default: unbounded)
  --expect-filter S   the wrapped argv must carry S after `--`, so a focused
                      run cannot silently widen into a full-suite run
  --label S           name this contract in the verdict line
  --show-output       echo the wrapped output even on success
Exit: 0 the run exited 0 and executed at least `--min-executed` tests;
      1 contract violated (too few executed, failures reported, no test-result
        summary, ignored above the bound, filter missing) or the wrapped
        command failed;
      2 usage error.
"""

import argparse
import re
import subprocess
import sys
from typing import List, NamedTuple

ANSI = re.compile(r'\x1b\[[0-9;]*m')
# libtest's per-target summary. Doc-test summaries carry a `measured` field in
# place of `filtered out`; both are the same line prefix.
SUMMARY = re.compile(
    r'^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored', re.M)
# A bare `running N tests` line only exists in libtest output, so its presence
# separates "the harness ran" from "cargo exited 0 having run no harness".
RUNNING = re.compile(r'^running (\d+) tests', re.M)


class Report(NamedTuple):
    passed: int
    failed: int
    ignored: int
    summaries: int
    targets: int

    @property
    def executed(self) -> int:
        """Tests that ran: a skipped `#[ignore]` test never executed."""
        return self.passed + self.failed


def parse(text: str) -> Report:
    """Summarise libtest output across every target the run touched."""
    cleaned = ANSI.sub('', text)
    passed = failed = ignored = summaries = 0
    for match in SUMMARY.finditer(cleaned):
        passed += int(match.group(2))
        failed += int(match.group(3))
        ignored += int(match.group(4))
        summaries += 1
    return Report(passed, failed, ignored, summaries,
                  len(RUNNING.findall(cleaned)))


def violations(report: Report, min_executed: int, max_ignored) -> List[str]:
    """Every reason this run is not evidence, named for the operator."""
    problems = []
    if report.summaries == 0:
        problems.append(
            'the run produced no libtest summary at all: no test target ran')
    if report.executed < min_executed:
        problems.append(
            f'{report.executed} test(s) executed, the contract needs at least '
            f'{min_executed}: fewer tests ran than this stage claims to cover '
            f'(an unmatched filter, a renamed test, or a target that stopped early)')
    if report.failed:
        problems.append(f'{report.failed} test(s) failed')
    if max_ignored is not None and report.ignored > max_ignored:
        problems.append(
            f'{report.ignored} test(s) parked with #[ignore], at most '
            f'{max_ignored} allowed: a parked test is not a gate')
    return problems


def filter_of(argv: List[str]) -> str:
    """The arguments after the first `--`: libtest flags and the name filter."""
    if '--' not in argv:
        return ''
    return ' '.join(argv[argv.index('--') + 1:])


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(
        description=__doc__.splitlines()[0],
        formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--min-executed', type=int, default=1)
    parser.add_argument('--max-ignored', type=int, default=None)
    parser.add_argument('--expect-filter', default=None)
    parser.add_argument('--label', default='')
    parser.add_argument('--show-output', action='store_true')
    parser.add_argument('--check-output', metavar='PATH',
                        help='parse an existing log instead of running a command')
    parser.add_argument('command', nargs=argparse.REMAINDER)
    args = parser.parse_args(argv)

    command = args.command[1:] if args.command[:1] == ['--'] else args.command
    if args.min_executed < 1:
        print('cargo test contract: --min-executed must be >= 1; a contract of '
              'zero executed tests is what this wrapper exists to refuse',
              file=sys.stderr)
        return 2
    if args.check_output is None and not command:
        print('cargo test contract: no command given (usage: ... -- <command...>)',
              file=sys.stderr)
        return 2
    if args.max_ignored is not None and args.max_ignored < 0:
        print('cargo test contract: --max-ignored must be >= 0', file=sys.stderr)
        return 2
    label = args.label or (command[0] if command else 'log')

    if args.check_output is not None:
        try:
            with open(args.check_output, encoding='utf-8', errors='replace') as log:
                output = log.read()
        except OSError as error:
            print(f'cargo test contract: {error}', file=sys.stderr)
            return 2
        status = 0
    else:
        if args.expect_filter is not None and args.expect_filter not in filter_of(command):
            print(f'cargo test contract: FAIL {label}: --expect-filter '
                  f'{args.expect_filter!r} is not in the wrapped arguments after '
                  f'`--`; the focused run would not select the tests it claims',
                  file=sys.stderr)
            return 1
        try:
            completed = subprocess.run(command, stdout=subprocess.PIPE,
                                       stderr=subprocess.STDOUT, text=True,
                                       check=False)
        except OSError as error:
            print(f'cargo test contract: cannot run {command[0]}: {error}',
                  file=sys.stderr)
            return 2
        output = completed.stdout
        status = completed.returncode

    report = parse(output)
    problems = violations(report, args.min_executed, args.max_ignored)
    if status != 0:
        problems.insert(0, f'the wrapped command exited {status}')
    if problems:
        print(output, end='' if output.endswith('\n') else '\n')
        for problem in problems:
            print(f'cargo test contract: FAIL {label}: {problem}', file=sys.stderr)
        return 1
    if args.show_output:
        print(output, end='' if output.endswith('\n') else '\n')
    print(f'cargo test contract: PASS {label}: {report.executed} executed '
          f'({report.passed} passed), {report.ignored} ignored, '
          f'{report.targets} target(s)')
    return 0


if __name__ == '__main__':
    sys.exit(main())
