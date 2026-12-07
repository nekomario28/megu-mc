#!/usr/bin/env python3
"""Trial-merge wave patches or branches in the git object database without touching the working tree.

Adapted from Horizon's supervise.py (`git merge-tree --write-tree`, maximal
conflict-free subset, and binary bisect gating) for Megu's multi-lane wave
integration workflow.

Key guarantees:
  - Uses a temporary GIT_OBJECT_DIRECTORY backed by GIT_ALTERNATE_OBJECT_DIRECTORIES
    plus a temporary GIT_INDEX_FILE so the target repository's working tree,
    real index, refs, and even `.git/objects` are NEVER modified.
  - Accepts `.patch` / `.diff` files, git branches/refs, or a mix of both.
  - Computes individual cleanliness, pairwise conflicts, and the maximal
    conflict-free subset, then verifies sequential cumulative merge.
  - Optionally materializes the merged tree into a scratch directory under
    `TMPDIR` (`/data/tmp`) to run a static/check gate with automatic binary
    bisect when a combined set fails.

Examples:
    python3 tools/wave_preflight.py --base HEAD lane_a.patch lane_b.patch lane_c.patch
    python3 tools/wave_preflight.py --patch-dir /data/tmp/wave55 --static-gates --json
    python3 tools/wave_preflight.py --base main feat/a feat/b --gate-cmd "python3 tools/run_ci_gates.py --phase static"
    python3 tools/wave_preflight.py --self-test
"""
from __future__ import annotations

import argparse
import functools
import json
import os
import re
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path

DEFAULT_ROOT = Path(__file__).resolve().parents[1]
DEFAULT_TMPDIR = "/data/tmp"
MIN_GIT_VERSION = (2, 38)
EXACT_SEARCH_LIMIT = 24


class PreflightError(Exception):
    """Expected operational or usage error shown without a traceback."""


@dataclass(frozen=True)
class Candidate:
    name: str
    kind: str  # "patch" | "ref"
    source: str  # filesystem path or git ref


# ---------------------------------------------------------------------------
# Git helpers (isolated object store + index)
# ---------------------------------------------------------------------------

def parse_git_version(text: str) -> tuple[int, ...]:
    match = re.search(r"(\d+)\.(\d+)(?:\.(\d+))?", text)
    return tuple(int(part) for part in match.groups(default="0")) if match else ()


@functools.lru_cache(maxsize=1)
def git_version() -> tuple[int, ...]:
    try:
        res = subprocess.run(["git", "--version"], capture_output=True, text=True, check=False)
    except OSError:
        return ()
    return parse_git_version(res.stdout)


def require_git_version() -> tuple[int, ...]:
    ver = git_version()
    if ver < MIN_GIT_VERSION:
        found = ".".join(str(p) for p in ver) if ver else "unknown"
        req = ".".join(str(p) for p in MIN_GIT_VERSION)
        raise PreflightError(
            f"git {req}+ is required for `git merge-tree --write-tree` (found {found})"
        )
    return ver


class IsolatedGit:
    """Runs git plumbing against `repo` while directing ALL writes to a temp object/index dir."""

    def __init__(self, repo: Path, scratch: Path) -> None:
        self.repo = repo.resolve()
        self.scratch = scratch.resolve()
        self.obj_dir = self.scratch / "objects"
        self.obj_dir.mkdir(parents=True, exist_ok=True)
        self.index_file = self.scratch / "index"

        git_dir_res = subprocess.run(
            ["git", "rev-parse", "--git-dir"],
            cwd=self.repo,
            capture_output=True,
            text=True,
            check=False,
        )
        if git_dir_res.returncode != 0:
            raise PreflightError(f"{self.repo} is not a git repository")
        raw_git_dir = Path(git_dir_res.stdout.strip())
        self.git_dir = raw_git_dir if raw_git_dir.is_absolute() else (self.repo / raw_git_dir).resolve()

        common_dir_res = subprocess.run(
            ["git", "rev-parse", "--git-common-dir"],
            cwd=self.repo,
            capture_output=True,
            text=True,
            check=False,
        )
        raw_common = Path(common_dir_res.stdout.strip()) if common_dir_res.returncode == 0 else self.git_dir
        common_dir = raw_common if raw_common.is_absolute() else (self.repo / raw_common).resolve()
        self.alt_objects = (common_dir / "objects").resolve()

    def env(self, extra: dict[str, str] | None = None) -> dict[str, str]:
        env = dict(os.environ)
        env["GIT_DIR"] = str(self.git_dir)
        env["GIT_OBJECT_DIRECTORY"] = str(self.obj_dir)
        existing_alt = env.get("GIT_ALTERNATE_OBJECT_DIRECTORIES", "")
        alts = [str(self.alt_objects)]
        if existing_alt:
            alts.append(existing_alt)
        env["GIT_ALTERNATE_OBJECT_DIRECTORIES"] = os.pathsep.join(alts)
        env["GIT_INDEX_FILE"] = str(self.index_file)
        # Ensure commit-tree works even in minimal environments without global git user config.
        env.setdefault("GIT_AUTHOR_NAME", "wave-preflight")
        env.setdefault("GIT_AUTHOR_EMAIL", "wave-preflight@local")
        env.setdefault("GIT_COMMITTER_NAME", "wave-preflight")
        env.setdefault("GIT_COMMITTER_EMAIL", "wave-preflight@local")
        if extra:
            env.update(extra)
        return env

    def run(self, *args: str, check: bool = True, input_text: str | None = None) -> subprocess.CompletedProcess[str]:
        res = subprocess.run(
            ["git", *args],
            cwd=self.repo,
            env=self.env(),
            input=input_text,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            check=False,
        )
        if check and res.returncode != 0:
            raise PreflightError(f"git {' '.join(args)} failed:\n{res.stderr.strip()}")
        return res

    def rev_parse(self, rev: str) -> str:
        return self.run("rev-parse", "--verify", rev).stdout.strip()

    def rev_count(self, rev_range: str) -> int:
        res = self.run("rev-list", "--count", rev_range, check=False)
        return int(res.stdout.strip() or 0) if res.returncode == 0 else 0

    def commit_for_patch(self, base_commit: str, patch_path: Path, label: str) -> tuple[str | None, str | None]:
        """Materialize a patch as a synthetic commit on base_commit using only temp index/objects."""
        self.index_file.unlink(missing_ok=True)
        self.run("read-tree", base_commit)
        applied = self.run("apply", "--cached", str(patch_path.resolve()), check=False)
        if applied.returncode != 0:
            err = (applied.stderr or applied.stdout).strip()
            return None, err or "git apply --cached failed"
        tree = self.run("write-tree").stdout.strip()
        base_tree = self.run("rev-parse", f"{base_commit}^{{tree}}").stdout.strip()
        if tree == base_tree:
            return base_commit, None
        commit = self.run(
            "commit-tree", tree, "-p", base_commit, "-m", f"Preflight patch: {label}"
        ).stdout.strip()
        return commit, None

    def trial_merge(self, onto: str, other: str, label: str) -> tuple[str | None, str | None, list[str]]:
        """Trial-merge `other` onto `onto` in the isolated object store.

        Returns `(merged_commit, merged_tree, conflicting_paths)`.
        """
        require_git_version()
        res = self.run(
            "merge-tree", "--write-tree", "--name-only", "--no-messages", onto, other, check=False
        )
        lines = [ln for ln in res.stdout.splitlines() if ln.strip()]
        if res.returncode == 0:
            tree = lines[0].strip()
            commit = self.run(
                "commit-tree", tree, "-p", onto, "-p", other, "-m", f"Trial merge: {label}"
            ).stdout.strip()
            return commit, tree, []
        if res.returncode == 1:
            return None, None, [ln.strip() for ln in lines[1:]]
        raise PreflightError(
            f"git merge-tree {onto[:9]} {other[:9]} failed (rc={res.returncode}):\n{res.stderr.strip()}"
        )

    def materialize_tree(self, tree_oid: str, dest: Path) -> None:
        """Export a git tree OID into a clean directory under `dest`."""
        dest.mkdir(parents=True, exist_ok=True)
        self.index_file.unlink(missing_ok=True)
        self.run("read-tree", tree_oid)
        prefix = str(dest.resolve()).rstrip("/") + "/"
        self.run("checkout-index", "-a", "-f", f"--prefix={prefix}")


# ---------------------------------------------------------------------------
# Maximal conflict-free subset selection
# ---------------------------------------------------------------------------

def largest_compatible(
    names: list[str], conflicts: dict[frozenset[str], list[str]]
) -> list[str]:
    """Return the largest subset of `names` with no pairwise conflict (earlier names win ties)."""
    if len(names) <= EXACT_SEARCH_LIMIT:
        best: list[str] = []

        def _search(chosen: list[str], idx: int) -> None:
            nonlocal best
            if len(chosen) + len(names) - idx <= len(best):
                return
            if idx == len(names):
                best = list(chosen)
                return
            cand = names[idx]
            if not any(frozenset((cand, other)) in conflicts for other in chosen):
                _search(chosen + [cand], idx + 1)
            _search(chosen, idx + 1)

        _search([], 0)
        return best

    # Degree-ordered greedy fallback for very large waves (> 24 candidates).
    degrees = {
        n: sum(1 for pair in conflicts if n in pair)
        for n in names
    }
    ordered = sorted(names, key=lambda n: (degrees[n], names.index(n)))
    chosen: list[str] = []
    for cand in ordered:
        if not any(frozenset((cand, other)) in conflicts for other in chosen):
            chosen.append(cand)
    return [n for n in names if n in set(chosen)]


# ---------------------------------------------------------------------------
# Preflight planning & gated bisect
# ---------------------------------------------------------------------------

def resolve_candidates(items: list[str], patch_dir: Path | None) -> list[Candidate]:
    raw: list[str] = list(items)
    if patch_dir is not None:
        if not patch_dir.is_dir():
            raise PreflightError(f"--patch-dir {patch_dir} is not a directory")
        raw.extend(str(p) for p in sorted(patch_dir.glob("*.patch")))
    if not raw:
        raise PreflightError("no candidate patches or branches provided")

    candidates: list[Candidate] = []
    seen_names: set[str] = set()
    for item in raw:
        p = Path(item)
        if p.is_file():
            base_name = p.name
            name = base_name
            idx = 2
            while name in seen_names:
                name = f"{base_name}#{idx}"
                idx += 1
            seen_names.add(name)
            candidates.append(Candidate(name=name, kind="patch", source=str(p.resolve())))
        else:
            if item in seen_names:
                continue
            seen_names.add(item)
            candidates.append(Candidate(name=item, kind="ref", source=item))
    return candidates


def run_preflight(
    repo: Path,
    base_ref: str,
    candidates: list[Candidate],
    *,
    gate_cmd: str | None = None,
    no_bisect: bool = False,
    tmpdir_root: Path | None = None,
) -> dict:
    """Run object-database trial merges, find maximal conflict-free set, and optionally gate/bisect."""
    require_git_version()
    started = time.monotonic()
    tmp_root = Path(tmpdir_root or os.environ.get("TMPDIR") or DEFAULT_TMPDIR)
    tmp_root.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(prefix="megu-wave-preflight-", dir=str(tmp_root)) as td:
        scratch = Path(td)
        igit = IsolatedGit(repo, scratch)
        base_commit = igit.rev_parse(base_ref)
        base_tree = igit.rev_parse(f"{base_commit}^{{tree}}")

        alone_commit: dict[str, str] = {}
        clean_alone: list[str] = []
        empty_candidates: list[str] = []
        base_conflicts: dict[str, dict] = {}

        # Step 1: Individual trial-merge / apply against base_commit.
        for cand in candidates:
            if cand.kind == "patch":
                commit, err = igit.commit_for_patch(base_commit, Path(cand.source), cand.name)
                if err is not None or commit is None:
                    base_conflicts[cand.name] = {"kind": "patch", "error": err or "apply failed"}
                elif commit == base_commit:
                    empty_candidates.append(cand.name)
                else:
                    alone_commit[cand.name] = commit
                    clean_alone.append(cand.name)
            else:
                try:
                    ref_oid = igit.rev_parse(cand.source)
                except PreflightError as exc:
                    base_conflicts[cand.name] = {"kind": "ref", "error": str(exc)}
                    continue
                if igit.rev_count(f"{base_commit}..{ref_oid}") == 0:
                    empty_candidates.append(cand.name)
                    continue
                merged, _tree, files = igit.trial_merge(base_commit, ref_oid, cand.name)
                if merged is None:
                    base_conflicts[cand.name] = {"kind": "ref", "files": files}
                else:
                    alone_commit[cand.name] = merged
                    clean_alone.append(cand.name)

        # Step 2: Pairwise trial-merge among individually clean candidates.
        pairwise_conflicts: dict[frozenset[str], list[str]] = {}
        pairwise_report: list[dict] = []
        for idx, first in enumerate(clean_alone):
            for second in clean_alone[idx + 1:]:
                merged, _tree, files = igit.trial_merge(
                    alone_commit[first], alone_commit[second], f"{first}+{second}"
                )
                if merged is None:
                    pairwise_conflicts[frozenset((first, second))] = files
                    pairwise_report.append({"pair": [first, second], "files": files})

        # Step 3: Maximal conflict-free subset + sequential verification.
        maximal = largest_compatible(clean_alone, pairwise_conflicts)
        chosen: list[str] = []
        higher_order_conflicts: list[dict] = []
        head_commit = base_commit
        head_tree = base_tree
        for name in maximal:
            merged, tree, files = igit.trial_merge(head_commit, alone_commit[name], name)
            if merged is not None and tree is not None:
                chosen.append(name)
                head_commit = merged
                head_tree = tree
            else:
                higher_order_conflicts.append({"candidate": name, "against": list(chosen), "files": files})

        # Step 4: Optional gate + bisect on materialized scratch tree.
        gate_runs: list[dict] = []
        landed: list[str] = list(chosen)
        rejected: list[str] = []

        if gate_cmd and chosen:
            run_counter = 0

            def _merge_subset(subset: list[str]) -> tuple[str | None, str | None]:
                cur_commit = base_commit
                cur_tree = base_tree
                for item in subset:
                    m_commit, m_tree, _ = igit.trial_merge(cur_commit, alone_commit[item], item)
                    if m_commit is None or m_tree is None:
                        return None, None
                    cur_commit, cur_tree = m_commit, m_tree
                return cur_commit, cur_tree

            def _run_gate(subset: list[str]) -> bool:
                nonlocal run_counter
                run_counter += 1
                _commit, tree = _merge_subset(subset)
                if tree is None:
                    gate_runs.append(
                        {"run": run_counter, "subset": list(subset), "ok": False, "error": "merge failed"}
                    )
                    return False
                work_tree = scratch / f"gate-{run_counter}"
                igit.materialize_tree(tree, work_tree)
                t0 = time.monotonic()
                proc = subprocess.run(
                    gate_cmd,
                    shell=True,
                    cwd=work_tree,
                    capture_output=True,
                    text=True,
                    encoding="utf-8",
                    errors="replace",
                    check=False,
                )
                elapsed_gate = round(time.monotonic() - t0, 3)
                ok = proc.returncode == 0
                rec: dict = {
                    "run": run_counter,
                    "subset": list(subset),
                    "ok": ok,
                    "returncode": proc.returncode,
                    "elapsed_s": elapsed_gate,
                }
                if not ok:
                    combined = ((proc.stdout or "") + "\n" + (proc.stderr or "")).strip().splitlines()
                    rec["output_tail"] = "\n".join(combined[-15:])
                gate_runs.append(rec)
                return ok

            def _bisect(subset: list[str]) -> tuple[list[str], list[str]]:
                if _run_gate(subset):
                    return list(subset), []
                if len(subset) == 1 or no_bisect:
                    return [], list(subset)
                half = len(subset) // 2
                ok_l, bad_l = _bisect(subset[:half])
                ok_r, bad_r = _bisect(subset[half:])
                return ok_l + ok_r, bad_l + bad_r

            landed, rejected = _bisect(chosen)

        elapsed = round(time.monotonic() - started, 3)
        return {
            "tool": "wave_preflight.py",
            "repo": str(repo.resolve()),
            "base": base_ref,
            "base_commit": base_commit,
            "candidates": [{"name": c.name, "kind": c.kind, "source": c.source} for c in candidates],
            "empty": empty_candidates,
            "clean_alone": clean_alone,
            "base_conflicts": base_conflicts,
            "pairwise_conflicts": pairwise_report,
            "chosen": chosen,
            "higher_order_conflicts": higher_order_conflicts,
            "gate_cmd": gate_cmd,
            "gate_runs": gate_runs,
            "landed": landed,
            "rejected": rejected,
            "ok": bool(landed) and not rejected and not base_conflicts,
            "elapsed_s": elapsed,
        }


def render_report(rep: dict) -> str:
    lines = [
        f"Wave preflight against {rep['base']} ({rep['base_commit'][:9]}) in {rep['elapsed_s']:.2f}s:",
        f"  candidates ({len(rep['candidates'])}): {', '.join(c['name'] for c in rep['candidates'])}",
    ]
    if rep["empty"]:
        lines.append(f"  nothing new: {', '.join(rep['empty'])}")
    if rep["base_conflicts"]:
        for name, info in rep["base_conflicts"].items():
            detail = ", ".join(info["files"]) if "files" in info else info.get("error", "conflict")
            lines.append(f"  BASE CONFLICT {name}: {detail}")
    for pc in rep["pairwise_conflicts"]:
        lines.append(f"  PAIR CONFLICT {pc['pair'][0]} <-> {pc['pair'][1]}: {', '.join(pc['files'])}")
    for ho in rep["higher_order_conflicts"]:
        lines.append(
            f"  3-WAY CONFLICT {ho['candidate']} against {', '.join(ho['against'])}: {', '.join(ho['files'])}"
        )
    lines.append(
        f"  maximal conflict-free set ({len(rep['chosen'])}/{len(rep['candidates'])}): "
        f"{', '.join(rep['chosen']) or '(none)'}"
    )
    if rep["gate_cmd"]:
        lines.append(f"  gate: {rep['gate_cmd']} ({len(rep['gate_runs'])} run(s))")
        lines.append(f"  landed: {', '.join(rep['landed']) or '(none)'}")
        lines.append(f"  rejected: {', '.join(rep['rejected']) or '(none)'}")
    return "\n".join(lines)


# ---------------------------------------------------------------------------
# Self-test (100% isolated temporary git repo under TMPDIR)
# ---------------------------------------------------------------------------

def _git_setup(cwd: Path, *args: str) -> str:
    env = dict(os.environ)
    env["GIT_AUTHOR_NAME"] = "selftest"
    env["GIT_AUTHOR_EMAIL"] = "selftest@local"
    env["GIT_COMMITTER_NAME"] = "selftest"
    env["GIT_COMMITTER_EMAIL"] = "selftest@local"
    res = subprocess.run(["git", *args], cwd=cwd, env=env, capture_output=True, text=True, check=True)
    return res.stdout.strip()


def run_self_test(as_json: bool = False) -> int:
    checks: list[dict] = []
    tmpdir_root = Path(os.environ.get("TMPDIR") or DEFAULT_TMPDIR)
    tmpdir_root.mkdir(parents=True, exist_ok=True)

    def _record(name: str, fn) -> None:
        t0 = time.monotonic()
        try:
            detail = fn()
            checks.append(
                {"name": name, "ok": True, "elapsed_s": round(time.monotonic() - t0, 4), "detail": detail}
            )
        except Exception as exc:
            checks.append(
                {"name": name, "ok": False, "elapsed_s": round(time.monotonic() - t0, 4), "error": str(exc)}
            )

    with tempfile.TemporaryDirectory(prefix="megu-wave-preflight-selftest-", dir=str(tmpdir_root)) as td:
        tmp = Path(td)
        repo = tmp / "repo"
        repo.mkdir()
        _git_setup(repo, "init", "-b", "main")
        (repo / "a.txt").write_text("line1\nline2\n", encoding="utf-8")
        (repo / "b.txt").write_text("alpha\nbeta\n", encoding="utf-8")
        (repo / "shared.txt").write_text("base\n", encoding="utf-8")
        _git_setup(repo, "add", "-A")
        _git_setup(repo, "commit", "-m", "initial")

        # Create a clean branch `feat/branch-c` touching c.txt.
        _git_setup(repo, "checkout", "-b", "feat/branch-c")
        (repo / "c.txt").write_text("from branch c\n", encoding="utf-8")
        _git_setup(repo, "add", "c.txt")
        _git_setup(repo, "commit", "-m", "add c.txt")
        _git_setup(repo, "checkout", "main")

        # Helper to generate a unified diff patch from a throwaway edit.
        patches = tmp / "patches"
        patches.mkdir()

        def _make_patch(filename: str, edits: dict[str, str]) -> Path:
            for rel, content in edits.items():
                p = repo / rel
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_text(content, encoding="utf-8")
            _git_setup(repo, "add", "-N", *edits.keys())
            diff = _git_setup(repo, "diff")
            _git_setup(repo, "reset", "-q")
            _git_setup(repo, "checkout", "--", ".")
            for rel in edits:
                if _git_setup(repo, "ls-files", rel) == "":
                    (repo / rel).unlink(missing_ok=True)
            out = patches / filename
            out.write_text(diff + "\n", encoding="utf-8")
            return out

        p_a = _make_patch("lane_a.patch", {"a.txt": "line1\nline2-from-a\n"})
        p_b = _make_patch("lane_b.patch", {"b.txt": "alpha\nbeta-from-b\n"})
        p_ab_conflict = _make_patch(
            "lane_ab_conflict.patch",
            {"a.txt": "line1\nline2-CONFLICT-a\n", "b.txt": "alpha\nbeta-CONFLICT-b\n"},
        )
        p_bad_gate = _make_patch("lane_bad_gate.patch", {"bad.txt": "FAIL_MARKER\n"})
        p_broken = patches / "lane_broken.patch"
        p_broken.write_text(
            "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n"
            "@@ -1,2 +1,2 @@\n-nonexistent\n+boom\n",
            encoding="utf-8",
        )

        # Snapshot repo state before running any preflight checks.
        head_before = _git_setup(repo, "rev-parse", "HEAD")
        objects_before = sorted(str(p.relative_to(repo / ".git" / "objects")) for p in (repo / ".git" / "objects").rglob("*") if p.is_file())

        def test_maximal_subset_mixed() -> str:
            # lane_ab_conflict conflicts with BOTH lane_a and lane_b, while lane_a, lane_b,
            # and feat/branch-c all merge cleanly together -> maximal set size 3.
            cands = resolve_candidates([str(p_ab_conflict), str(p_a), str(p_b), "feat/branch-c"], None)
            rep = run_preflight(repo, "main", cands, tmpdir_root=tmp)
            assert set(rep["chosen"]) == {"lane_a.patch", "lane_b.patch", "feat/branch-c"}, rep
            assert len(rep["pairwise_conflicts"]) == 2
            return f"chosen={rep['chosen']} (beat conflicting single patch)"

        def test_base_conflict_detection() -> str:
            cands = resolve_candidates([str(p_broken), str(p_a)], None)
            rep = run_preflight(repo, "main", cands, tmpdir_root=tmp)
            assert "lane_broken.patch" in rep["base_conflicts"]
            assert rep["chosen"] == ["lane_a.patch"]
            return "broken patch isolated from clean patch"

        def test_gate_bisect() -> str:
            cands = resolve_candidates([str(p_a), str(p_bad_gate), str(p_b)], None)
            gate = f"{sys.executable} -c \"import pathlib, sys; sys.exit(1 if pathlib.Path('bad.txt').exists() else 0)\""
            rep = run_preflight(repo, "main", cands, gate_cmd=gate, tmpdir_root=tmp)
            assert rep["chosen"] == ["lane_a.patch", "lane_bad_gate.patch", "lane_b.patch"]
            assert set(rep["landed"]) == {"lane_a.patch", "lane_b.patch"}, rep
            assert rep["rejected"] == ["lane_bad_gate.patch"], rep
            assert len(rep["gate_runs"]) >= 3
            return f"bisected {len(rep['gate_runs'])} runs -> landed={rep['landed']} rejected={rep['rejected']}"

        def test_zero_repo_mutation() -> str:
            head_after = _git_setup(repo, "rev-parse", "HEAD")
            status_after = _git_setup(repo, "status", "--porcelain")
            objects_after = sorted(str(p.relative_to(repo / ".git" / "objects")) for p in (repo / ".git" / "objects").rglob("*") if p.is_file())
            assert head_after == head_before, f"HEAD changed: {head_before} -> {head_after}"
            assert status_after == "", f"working tree not clean: {status_after!r}"
            assert objects_after == objects_before, "target .git/objects was mutated!"
            return f"HEAD, status, and {len(objects_after)} git objects untouched"

        _record("maximal_conflict_free_mixed_patches_and_branch", test_maximal_subset_mixed)
        _record("base_conflict_detection", test_base_conflict_detection)
        _record("gate_with_binary_bisect", test_gate_bisect)
        _record("zero_target_repo_mutation", test_zero_repo_mutation)

    all_ok = all(c["ok"] for c in checks)
    payload = {"tool": "wave_preflight.py", "self_test": True, "ok": all_ok, "checks": checks}
    if as_json:
        print(json.dumps(payload, indent=2))
    else:
        for c in checks:
            status = "PASS" if c["ok"] else "FAIL"
            extra = c.get("detail") or c.get("error") or ""
            print(f"[{status}] {c['name']}: {extra}")
        print(f"wave_preflight.py --self-test: {'PASS' if all_ok else 'FAIL'} ({len(checks)} checks)")
    return 0 if all_ok else 1


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------

def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--repo", type=Path, default=DEFAULT_ROOT, help="Git repository root")
    parser.add_argument("--base", default="HEAD", help="Base commit/branch to trial-merge onto (default: HEAD)")
    parser.add_argument("--patch-dir", type=Path, help="Directory of *.patch files to include")
    parser.add_argument(
        "--gate-cmd",
        help="Shell command to run in a clean materialized merged tree (enables bisect on failure)",
    )
    parser.add_argument(
        "--static-gates",
        action="store_true",
        help="Shorthand for --gate-cmd 'python3 tools/run_ci_gates.py --phase static'",
    )
    parser.add_argument("--no-bisect", action="store_true", help="Do not bisect if the gate fails")
    parser.add_argument("--tmpdir", type=Path, default=Path(os.environ.get("TMPDIR") or DEFAULT_TMPDIR))
    parser.add_argument("--json", action="store_true", help="Emit structured JSON report")
    parser.add_argument("--self-test", action="store_true", help="Run isolated self-tests and exit")
    parser.add_argument("candidates", nargs="*", help="Patch file paths and/or git branches/refs")
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        if args.self_test:
            return run_self_test(as_json=args.json)
        gate_cmd = args.gate_cmd
        if args.static_gates and not gate_cmd:
            gate_cmd = f"{sys.executable} tools/run_ci_gates.py --phase static"
        candidates = resolve_candidates(args.candidates, args.patch_dir)
        report = run_preflight(
            args.repo,
            args.base,
            candidates,
            gate_cmd=gate_cmd,
            no_bisect=args.no_bisect,
            tmpdir_root=args.tmpdir,
        )
        if args.json:
            print(json.dumps(report, indent=2))
        else:
            print(render_report(report))
        return 0 if (report["chosen"] and not report["rejected"]) else 1
    except PreflightError as err:
        print(f"error: {err}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
