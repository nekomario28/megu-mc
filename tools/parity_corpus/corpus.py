# SPDX-License-Identifier: LGPL-3.0-or-later
"""The differential corpus framework: checks, results, verdicts, registry.

A corpus is a named list of checks over one seam. Each check is one assertion
that either holds or names a divergence; the framework never converts "could
not run" into "passed". The verdict ladder is deliberately narrow:

  DIVERGENCE    any check failed — the corpus found a difference
  FALSE_GREEN   a selected corpus executed zero checks — a broken corpus, not a pass
  MISSING_INPUT a required oracle input is absent and was not explicitly waived
  PASS          every executed check held

`MISSING_INPUT` is the default answer to an absent oracle input: nothing is
measured, so nothing is reported as passing. Only an explicit command-line
waiver turns it into a `SKIP`, and a waived run still names the input it did not
read, so a green run always says which corpora it did not measure.
"""

from dataclasses import dataclass, field
from enum import Enum
from pathlib import Path

from .bytecode import Bytecode, BytecodeError, Mappings, default_mappings
from .jar import Jar, JarError, default_jar


class Outcome(str, Enum):
    """One check's verdict."""

    PASS = "pass"
    FAIL = "fail"


class Verdict(str, Enum):
    """One run's verdict, in the order the runner enforces it."""

    PASS = "pass"
    DIVERGENCE = "divergence"
    FALSE_GREEN = "false_green"
    MISSING_INPUT = "missing_input"


class CorpusError(Exception):
    """The corpus itself is unusable: a bad name, a broken contract reader."""


class MissingInput(Exception):
    """An oracle input the corpus needs is absent and was not waived."""

    def __init__(self, kind, detail):
        super().__init__(f"{kind} absent: {detail}")
        self.kind = kind
        self.detail = detail


@dataclass(frozen=True)
class Check:
    """One differential assertion, with the evidence a reader needs to act."""

    name: str
    outcome: Outcome
    detail: str = ""

    @property
    def failed(self):
        return self.outcome is Outcome.FAIL


def ok(name, detail=""):
    return Check(name, Outcome.PASS, detail)


def bad(name, detail):
    return Check(name, Outcome.FAIL, detail)


def expect(name, actual, wanted, note=""):
    """One equality check that names both sides when it fails."""
    if actual == wanted:
        return ok(name, f"{note} = {actual!r}" if note else f"{actual!r}")
    return bad(name, f"expected {wanted!r}, got {actual!r}{'; ' + note if note else ''}")


def contains_all(name, actual, wanted, what="entry"):
    """Report every missing member, not just the first."""
    missing = sorted(set(wanted) - set(actual))
    if not missing:
        return ok(name, f"{len(set(wanted))} {what}s present")
    return bad(name, f"missing {len(missing)} {what}(s): {', '.join(missing[:12])}")


@dataclass
class Result:
    """One corpus's outcome for one run."""

    name: str
    checks: list = field(default_factory=list)
    skip_reason: str = ""

    @property
    def failures(self):
        return [check for check in self.checks if check.failed]

    @property
    def skipped(self):
        return bool(self.skip_reason) and not self.checks

    @property
    def zero_check(self):
        """Executed, measured nothing, and did not declare a skip."""
        return not self.checks and not self.skip_reason

    def verdict(self):
        if self.failures:
            return Verdict.DIVERGENCE
        if self.zero_check:
            return Verdict.FALSE_GREEN
        return Verdict.PASS


def evaluate(results):
    """Fold per-corpus verdicts into one, worst first.

    Divergence outranks a false green because it is the actionable answer; a
    false green outranks a pass because a corpus that measured nothing must not
    be counted as coverage.
    """
    verdicts = [result.verdict() for result in results]
    for verdict in (Verdict.DIVERGENCE, Verdict.FALSE_GREEN):
        if verdict in verdicts:
            return verdict
    return Verdict.PASS


class Corpus:
    """One focused differential corpus.

    `needs` names the oracle inputs the corpus cannot run without; the runner
    waives them only through the matching command-line flag, and reports the
    waived corpus as a skip with a reason.
    """

    name = ""
    title = ""
    needs = ("jar",)

    def run(self, context):
        """Return the list of `Check`s. Raise `CorpusError` if the seam moved."""
        raise NotImplementedError


_REGISTRY = {}


def corpus(cls):
    """Register a corpus class under its `name`."""
    if not cls.name:
        raise CorpusError(f"{cls.__name__} declares no corpus name")
    if cls.name in _REGISTRY:
        raise CorpusError(f"duplicate corpus name {cls.name!r}")
    _REGISTRY[cls.name] = cls
    return cls


def corpora():
    """`{name: class}` for every registered corpus, in registration order."""
    return dict(_REGISTRY)


class CorpusContext:
    """Where the oracle inputs live and which absences were waived.

    The JAR and the bytecode oracle are built lazily and cached, so a corpus
    that only reads JSON never pays for a `javap` extraction, and a waived
    absence never turns into an attempt to open a missing file.
    """

    def __init__(self, jar_path=None, mappings_path=None, root=None,
                 allow_no_jar=False, allow_no_mappings=False):
        self.jar_path = Path(jar_path) if jar_path is not None else None
        self.mappings_path = Path(mappings_path) if mappings_path is not None else None
        self.root = Path(root) if root is not None else None
        self.allow_no_jar = allow_no_jar
        self.allow_no_mappings = allow_no_mappings
        self._jar = None
        self._mappings = None
        self._bytecode = None

    def jar(self):
        if self._jar is None:
            try:
                self._jar = Jar(self.jar_path)
            except JarError as error:
                raise MissingInput("jar", str(error)) from error
        return self._jar

    def mappings(self):
        if self._mappings is None:
            try:
                self._mappings = Mappings(self.mappings_path)
            except BytecodeError as error:
                raise MissingInput("mappings", str(error)) from error
        return self._mappings

    def bytecode(self):
        if self._bytecode is None:
            try:
                self._bytecode = Bytecode(self.jar(), self.mappings())
            except (BytecodeError, JarError) as error:
                raise MissingInput("bytecode", str(error)) from error
        return self._bytecode

    def close(self):
        if self._bytecode is not None:
            self._bytecode.close()
            self._bytecode = None
        if self._jar is not None:
            self._jar.close()
            self._jar = None

    def __enter__(self):
        return self

    def __exit__(self, *_exc):
        self.close()
        return False


def waived(context, kind):
    """Whether a missing `kind` was explicitly waived on the command line."""
    return {
        "jar": context.allow_no_jar,
        "mappings": context.allow_no_mappings,
    }.get(kind, False)


def run_corpus(name, context):
    """Run one corpus by name, turning a waived absence into a reported skip."""
    registered = corpora()
    if name not in registered:
        raise CorpusError(f"unknown corpus {name!r}; known: {', '.join(registered)}")
    cls = registered[name]
    for kind in cls.needs:
        absent = _absent(kind, context)
        if absent is None:
            continue
        if not waived(context, kind):
            raise MissingInput(kind, absent)
        return Result(cls.name, skip_reason=f"SKIP ({kind} absent)")
    try:
        return Result(cls.name, checks=cls().run(context))
    except CorpusError:
        raise
    except MissingInput:
        raise
    except Exception as error:  # noqa: BLE001 - a broken corpus is a divergence, never a pass
        return Result(cls.name, checks=[bad("corpus-error", f"{type(error).__name__}: {error}")])


def _absent(kind, context):
    """The missing-input reason for `kind`, or None when the input is usable."""
    if kind == "jar":
        path = context.jar_path if context.jar_path is not None else default_jar()
        return None if path.is_file() else str(path)
    if kind == "mappings":
        path = (context.mappings_path if context.mappings_path is not None
                else default_mappings())
        return None if path.is_file() else str(path)
    return None


__all__ = [
    "Check",
    "Corpus",
    "CorpusContext",
    "CorpusError",
    "MissingInput",
    "Outcome",
    "Result",
    "Verdict",
    "bad",
    "contains_all",
    "corpora",
    "corpus",
    "evaluate",
    "expect",
    "ok",
    "run_corpus",
    "waived",
]
