#!/usr/bin/env python3
"""Fail closed on real source edges, named debt, or an inspector that cannot fail.

Two independent guards live here:

* the default command (`tools/layers_check.sh`) ratchets the compiler-projected
  module graph against `evidence/foundation/module-layers/policy.json`;
* `check_layers.py tiers` reads `tools/layers.json` and rejects any Cargo path
  dependency that points from a lower crate tier at a higher one (engine must
  never reach platform or extras), any crate that has a manifest but no tier,
  and any Megu-only visual symbol that reaches the vanilla engine's sources.

`tiers` is a separate entry point on purpose: it needs no inspector, and it must
not be silently skipped when one is absent, so it is never folded into the
default run (whose contract is the depsgx inspector).
"""
import argparse
from collections import Counter
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tomllib
import types
from rust_module_graph import ROOT, POLICY, source_graph

DIR = ROOT / "evidence/foundation/module-layers"
# The limit only stops a hung inspector. On a loaded host the pinned inspector takes over
# 30 s, which used to fail the gate for timing alone. The env var overrides the default.
INSPECT_TIMEOUT = float(os.environ.get("MEGU_LAYERS_INSPECT_TIMEOUT", "180"))


class SpecGraph:
    """The `depsgx` module surface the three evidence specs in DIR use."""

    def __init__(self, modules=(), depends=(), roots=(), layers=(), forbidden=()):
        self.modules = [str(name) for name in modules]
        self.depends = [tuple(edge) for edge in depends]
        self.roots = list(roots)
        self.layers = [list(layer) for layer in layers]
        self.forbidden = {tuple(edge) for edge in forbidden}


def graph_problems(graph):
    """The findings the probe pins: every independent cycle, upward edge, forbidden edge."""
    rank = {name: i for i, layer in enumerate(graph.layers) for name in layer}
    adjacency = {name: set() for name in graph.modules}
    for source, target in graph.depends:
        adjacency.setdefault(source, set()).add(target)
        adjacency.setdefault(target, set())

    def reaches(start):
        seen, stack = set(), [start]
        while stack:
            for name in adjacency.get(stack.pop(), ()):
                if name not in seen:
                    seen.add(name)
                    stack.append(name)
        return seen

    forward = {name: reaches(name) for name in adjacency}
    problems, grouped = [], set()
    for name in sorted(adjacency):
        if name in grouped:
            continue
        cycle = {other for other in adjacency
                 if other in forward[name] and name in forward[other]}
        if len(cycle) > 1 or name in adjacency.get(name, ()):
            problems.append({"severity": "error", "code": "cycle", "target": min(cycle),
                             "message": "dependency cycle " + " <-> ".join(sorted(cycle))})
        grouped |= cycle or {name}
    for source, target in graph.depends:
        if (source, target) in graph.forbidden:
            problems.append({"severity": "error", "code": "forbidden-dependency",
                             "target": source,
                             "message": f"{source} may not depend on {target}"})
        if source in rank and target in rank and rank[target] < rank[source]:
            problems.append({"severity": "error", "code": "layer-violation",
                             "target": source,
                             "message": f"{source} depends upward on {target}"})
    return problems


def inspect_spec(path):
    """Execute one spec like `depsgx inspect` does, then analyze the graph it built."""
    shim = types.ModuleType("depsgx")
    shim.ModuleGraph = SpecGraph
    namespace = {"__file__": str(path), "__name__": "__main__"}
    previous = sys.modules.get("depsgx")
    sys.modules["depsgx"] = shim
    try:
        exec(compile(path.read_text(), str(path), "exec"), namespace)
    finally:
        if previous is None:
            sys.modules.pop("depsgx", None)
        else:
            sys.modules["depsgx"] = previous
    graph = namespace.get("graph")
    if not isinstance(graph, SpecGraph):
        raise ValueError(f"{path.name} did not assign a depsgx.ModuleGraph to `graph`")
    problems = graph_problems(graph)
    return {"errors": len(problems), "problems": problems}


def inspector_main(argv):
    """Bundled fallback inspector: `check_layers.py inspect FILE --json --no-storyboard`.

    A pure-Python equivalent of the pinned inspector, restricted to what this gate's
    specs exercise. It is never self-selected: `layers_check.sh` or the operator points
    MEGU_DEPSGX/--depsgx at it only when no depsgx build is installed.
    """
    parser = argparse.ArgumentParser(prog="check_layers.py inspect")
    parser.add_argument("spec")
    parser.add_argument("--json", action="store_true")
    parser.add_argument("--no-storyboard", action="store_true")
    args = parser.parse_args(argv)
    try:
        report = inspect_spec(Path(args.spec))
    except Exception as error:
        # A spec that raises or builds no graph must read as a blind inspector.
        print(f"inspect {args.spec}: {error}", file=sys.stderr)
        return 2
    print(json.dumps(report))
    return int(bool(report["errors"]))


def inspect(executable, name):
    command = [executable]
    if executable.endswith(".py"):
        command = [sys.executable, executable]
    result = subprocess.run(command + ["inspect", str(DIR / name), "--json", "--no-storyboard"],
                            capture_output=True, text=True, timeout=INSPECT_TIMEOUT)
    try:
        report = json.loads(result.stdout)
        errors = [p for p in report["problems"] if p["severity"] == "error"]
        if report["errors"] != len(errors) or result.returncode != int(bool(errors)):
            raise ValueError("exit status disagrees with the reported errors")
    except (ValueError, KeyError, TypeError) as error:
        raise ValueError(f"BLIND {name}: {error}\n{result.stdout[-2000:]}\n{result.stderr[-2000:]}") from error
    for p in errors:
        print(f"{name}: [{p['code']}] {p['target']}: {p['message']}")
    return errors


def pinned_revision():
    """The revision CI installs the inspector from (single source: the workflow)."""
    workflow = ROOT / ".github/workflows/ci.yml"
    if not workflow.is_file():
        return "unknown"
    for line in workflow.read_text().splitlines():
        if line.strip().startswith("GXKIT_REV:"):
            return line.split("GXKIT_REV:", 1)[1].strip()
    return ""


def find_inspector(override=None):
    """The inspector the operator pointed at, else the one on PATH.

    Deliberately not a search of the host's caches: a gate that picks its own
    inspector cannot be told which one it used. `tools/layers_check.sh`, the
    documented entry point, is where a host-local build of the pinned revision -
    or the bundled pure-Python fallback - is preferred; this function stays
    authoritative about the choice it is given.
    """
    explicit = override or os.environ.get("MEGU_DEPSGX")
    if explicit:
        if not Path(explicit).is_file():
            raise ValueError(
                f"depsgx is required; the explicit inspector {explicit!r} does not exist"
            )
        return explicit
    return shutil.which("depsgx")


DEP_TABLES = ("dependencies", "dev-dependencies", "build-dependencies")
# `os.walk` visits these before it knows they hold no manifest; `target` alone is
# gigabytes in a built checkout, so prune by name instead of filtering afterwards.
SKIP_DIRS = {"target", ".git", ".venv", "node_modules"}


def load_layers(path):
    """Read and shape-check `tools/layers.json`; raise ValueError, never half-accept."""
    data = json.loads(Path(path).read_text())
    order = data.get("tier_order")
    if not isinstance(order, list) or not order or not all(isinstance(t, str) for t in order):
        raise ValueError(f"{path}: tier_order must be a non-empty list of tier names")
    crates = data.get("crates")
    if not isinstance(crates, dict) or not crates:
        raise ValueError(f"{path}: crates must map a crate directory to its tier")
    for key, spec in crates.items():
        if not isinstance(spec, dict) or not isinstance(spec.get("package"), str):
            raise ValueError(f"{path}: crate {key!r} needs a package name")
        if spec.get("tier") not in order:
            raise ValueError(f"{path}: crate {key!r} has tier {spec.get('tier')!r}, "
                             f"not one of {order}")
    for entry in data.get("exceptions", []):
        if not all(isinstance(entry.get(k), str) and entry.get(k) for k in ("from", "to", "reason")):
            raise ValueError(f"{path}: every exception needs `from`, `to` and a `reason`")
    for key in ("megu_only_symbols", "vanilla_clean", "megu_symbol_exceptions"):
        if not isinstance(data.get(key, []), list):
            raise ValueError(f"{path}: {key} must be a list")
    return data


def crate_manifests(root):
    """Every `Cargo.toml` in the checkout, keyed by its repo-relative directory."""
    root = Path(root)
    found = {}
    for directory, subdirs, files in os.walk(root):
        subdirs[:] = sorted(name for name in subdirs if name not in SKIP_DIRS)
        if "Cargo.toml" in files:
            relative = Path(directory).relative_to(root)
            found["." if relative == Path(".") else relative.as_posix()] = Path(directory) / "Cargo.toml"
    return found


def package_name(manifest):
    return (tomllib.loads(Path(manifest).read_text()).get("package") or {}).get("name")


def dependency_edges(manifest, root):
    """`(target directory, table, optional)` for every path dependency of one manifest."""
    data = tomllib.loads(Path(manifest).read_text())
    tables = [(kind, data.get(kind) or {}) for kind in DEP_TABLES]
    for configuration in (data.get("target") or {}).values():
        if isinstance(configuration, dict):
            tables += [(kind, configuration.get(kind) or {}) for kind in DEP_TABLES]
    edges = []
    for kind, table in tables:
        for spec in table.values():
            if not isinstance(spec, dict) or "path" not in spec:
                continue
            try:
                relative = (Path(manifest).parent / spec["path"]).resolve().relative_to(root)
            except ValueError:
                continue  # outside the checkout: not a tier edge
            edges.append(("." if relative == Path(".") else relative.as_posix(), kind,
                          bool(spec.get("optional"))))
    return edges


def tier_problems(root, layers):
    """Classified-vs-real crate set, and every dependency that points up a tier."""
    manifests, crates = crate_manifests(root), layers["crates"]
    rank = {tier: index for index, tier in enumerate(layers["tier_order"])}
    problems = []
    for key in sorted(crates):
        if key not in manifests:
            problems.append({"code": "classified-crate-missing", "target": key,
                             "message": f"layers.json classifies the absent crate {key!r}"})
        elif package_name(manifests[key]) != crates[key]["package"]:
            problems.append({"code": "package-mismatch", "target": key,
                             "message": f"{key!r} is {package_name(manifests[key])!r}, "
                                        f"layers.json says {crates[key]['package']!r}"})
    for key in sorted(manifests):
        if key not in crates:
            problems.append({"code": "unclassified-crate", "target": key,
                             "message": f"{key!r} has a Cargo.toml but no tier; "
                                        f"classify it in tools/layers.json"})
    declared = {(entry["from"], entry["to"]) for entry in layers.get("exceptions", [])}
    used, edges = set(), []
    for key in sorted(crates):
        if key not in manifests:
            continue
        for target, kind, optional in dependency_edges(manifests[key], root.resolve()):
            edges.append((key, target, kind, optional))
            if target not in crates:
                continue  # already reported as unclassified
            source_tier, target_tier = crates[key]["tier"], crates[target]["tier"]
            if rank[target_tier] <= rank[source_tier]:
                continue
            if (key, target) in declared:
                used.add((key, target))
                continue
            problems.append({"code": "tier-violation", "target": key,
                             "message": f"{key} ({source_tier}) depends on {target} "
                                        f"({target_tier}) via a {kind} path dependency"})
    for source, target in sorted(declared - used):
        problems.append({"code": "stale-exception", "target": source,
                         "message": f"the declared {source} -> {target} exception matches no "
                                    f"upward edge any more"})
    return edges, problems


def megu_symbol_problems(root, layers):
    """Megu-only visual symbols in an engine source, or a stale declared exception."""
    symbols = {name.lower(): name for name in layers.get("megu_only_symbols", [])}
    strict = set(layers.get("vanilla_clean", []))
    exceptions = {entry["file"]: {name.lower() for name in entry["symbols"]}
                  for entry in layers.get("megu_symbol_exceptions", [])}
    problems, hits = [], {}
    for key, spec in sorted(layers["crates"].items()):
        if spec["tier"] != "engine":
            continue
        source = Path(root) / key / "src"
        for path in sorted(source.rglob("*.rs")) if source.is_dir() else ():
            text = path.read_text(errors="replace").lower()
            found = {name for lowered, name in symbols.items() if lowered in text}
            if not found:
                continue
            relative = path.relative_to(root).as_posix()
            hits[relative] = found
            if key in strict:
                problems.append({"code": "megu-symbol-in-vanilla-crate", "target": relative,
                                 "message": f"{key} is declared vanilla-clean but {relative} "
                                            f"mentions {', '.join(sorted(found))}"})
                continue
            undeclared = {name for name in found if name.lower() not in exceptions.get(relative, set())}
            if undeclared:
                problems.append({"code": "undeclared-megu-symbol", "target": relative,
                                 "message": f"{relative} mentions {', '.join(sorted(undeclared))}; "
                                            f"declare it in tools/layers.json exceptions or keep "
                                            f"it out of the engine"})
    for relative, declared in sorted(exceptions.items()):
        if not (Path(root) / relative).is_file():
            problems.append({"code": "stale-symbol-exception", "target": relative,
                             "message": f"the symbol exception names the absent file {relative}"})
        elif not declared & {name.lower() for name in hits.get(relative, set())}:
            problems.append({"code": "stale-symbol-exception", "target": relative,
                             "message": f"{relative} no longer mentions any of the declared "
                                        f"symbols {sorted(declared)}"})
    return problems


def tiers_main(argv):
    parser = argparse.ArgumentParser(prog="check_layers.py tiers",
                                     description="unidirectional crate tiers, and Megu-only "
                                                 "symbols kept out of the vanilla engine")
    parser.add_argument("--root", default=str(ROOT), help="checkout to inspect")
    parser.add_argument("--layers", help="layers.json (default <root>/tools/layers.json)")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args(argv)
    root = Path(args.root).resolve()
    try:
        layers = load_layers(Path(args.layers) if args.layers else root / "tools" / "layers.json")
        edges, problems = tier_problems(root, layers)
        problems += megu_symbol_problems(root, layers)
    except (ValueError, KeyError, OSError) as error:
        print(f"layers: FAIL: {error}", file=sys.stderr)
        return 2
    if args.json:
        print(json.dumps({"crates": len(layers["crates"]), "edges": len(edges),
                          "problems": problems}, indent=1))
        return int(bool(problems))
    counts = Counter(spec["tier"] for spec in layers["crates"].values())
    print(f"layers: {len(layers['crates'])} crates, {len(edges)} path edges, "
          f"{len(layers.get('exceptions', []))} named edge exception(s)")
    print("layers: " + " ".join(f"{tier}={counts[tier]}" for tier in layers["tier_order"]))
    for problem in problems:
        print(f"layers: [{problem['code']}] {problem['target']}: {problem['message']}")
    if problems:
        print(f"layers: FAIL ({len(problems)} problem(s))")
        return 1
    print("layers: PASS (tiers are unidirectional; the vanilla engine names no Megu-only symbol)")
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--depsgx",
                        help="inspector executable to use (else MEGU_DEPSGX, else PATH)")
    args = parser.parse_args()
    tool = find_inspector(args.depsgx)
    if not tool:
        rev = pinned_revision()
        raise ValueError(
            "depsgx is required; an absent inspector cannot satisfy the gate. Install the "
            f"pinned revision ({rev}) as CI does, set MEGU_DEPSGX to an existing build, "
            "or put one on PATH"
        )
    probe = inspect(tool, "gate_probe.py")
    expected = Counter({"cycle": 2, "layer-violation": 1, "forbidden-dependency": 1})
    if Counter(p["code"] for p in probe) != expected:
        raise ValueError("inspector probe must report both independent cycles, layer-violation and forbidden-dependency")
    policy = json.loads(POLICY.read_text())
    graph = source_graph()
    actual = set(map(tuple, graph["depends"]))
    allowed = set(map(tuple, policy["allowed_edges"]))
    failed = actual != allowed
    if failed:
        print(f"FAIL source edge ratchet: added={sorted(actual - allowed)}, removed={sorted(allowed - actual)}")
    if inspect(tool, "deps_target.py"):
        print("FAIL intended design graph")
        failed = True
    current = inspect(tool, "deps.py")
    identities = Counter((p["code"], p["target"]) for p in current)
    if identities != Counter(map(tuple, policy["accepted_errors"])):
        print(f"FAIL current error identities: {dict(identities)}; resolve debt and lock the policy")
        failed = True
    print(f"source graph: {len(graph['modules'])} modules, {len(actual)} edges, {len(current)} named errors")
    if failed:
        return 1
    print("layers check: PASS (current debt is named, not resolved)")
    return 0


if __name__ == "__main__":
    try:
        if sys.argv[1:2] == ["inspect"]:
            sys.exit(inspector_main(sys.argv[2:]))
        if sys.argv[1:2] == ["tiers"]:
            sys.exit(tiers_main(sys.argv[2:]))
        sys.exit(main())
    except (ValueError, OSError, subprocess.TimeoutExpired) as error:
        print(f"layers check: FAIL: {error}", file=sys.stderr)
        sys.exit(1)
