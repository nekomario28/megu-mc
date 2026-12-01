#!/usr/bin/env python3
"""Build a minimal on-demand `jlink` JRE + AppCDS instant-resume profile for Tier-3 mods.

Only needed when `mod_tier_classifier.py` reports `needs_jre == True` for a mod
set; when every JAR is Tier 1 (`tier1_data_driven`) or Tier 2
(`tier2_zero_jvm_wasm`) no image is built at all.

`--from-audit` consumes the classifier's own `megu-mod-tier-audit-v2` report and
derives the exact `--add-modules` union from the Tier-3 JARs only (audit P1-12:
the consumer and the producer now share one schema).

Produces:
- A stripped JPMS runtime image containing ONLY the required JDK modules
  (typically `java.base` alone -> ~25-35 MiB instead of a 300+ MiB full JDK).
- Low-footprint JVM launch flags (`-XX:+UseSerialGC`, tight heap ratios, AppCDS
  `-XX:SharedArchiveFile` instant-resume snapshot) and a lazy-spawn / idle-reap
  sidecar policy JSON so the JVM sleeps/exits when no Tier-3 hook is active.
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
from typing import Any

ROOT = Path(__file__).resolve().parents[1]
TOOLS_DIR = Path(__file__).resolve().parent
if str(TOOLS_DIR) not in sys.path:
    sys.path.insert(0, str(TOOLS_DIR))

from java_toolchain import resolve_java_home, tool_path
from mod_tier_classifier import (
    DEFAULT_SURFACE,
    SCHEMA_VERSION,
    TIER3_MINIMAL_JVM,
    TIER_VOCABULARY,
    classify_paths,
)

MODULE_NAME_RE = re.compile(r"^[a-z][a-z0-9_.]*$")
AUDIT_SCHEMA = "megu-mod-tier-audit"

# Known standard JDK/JPMS modules accepted by jlink (defense in depth)
KNOWN_JPMS_MODULES = frozenset({
    "java.base",
    "java.compiler",
    "java.datatransfer",
    "java.desktop",
    "java.instrument",
    "java.logging",
    "java.management",
    "java.management.rmi",
    "java.naming",
    "java.net.http",
    "java.prefs",
    "java.rmi",
    "java.scripting",
    "java.security.jgss",
    "java.security.sasl",
    "java.sql",
    "java.sql.rowset",
    "java.transaction.xa",
    "java.xml",
    "java.xml.crypto",
    "jdk.unsupported",
    "jdk.crypto.ec",
    "jdk.zipfs",
})

RECOMMENDED_LOW_RAM_JVM_FLAGS = [
    "-XX:+UseSerialGC",
    "-XX:MaxRAMPercentage=15",
    "-XX:MinHeapFreeRatio=10",
    "-XX:MaxHeapFreeRatio=20",
    "-XX:-UsePerfData",
    "-Xshare:auto",
]


def modules_from_classifier_report(report: dict[str, Any]) -> list[str]:
    """Exact `--add-modules` union across the report's Tier-3 JARs.

    Fails closed on anything but the classifier's own `megu-mod-tier-audit-v2`
    schema, and re-derives the union from the per-JAR entries instead of trusting
    the aggregate: a Tier-2 JAR that declared JVM modules, or an aggregate that
    disagrees with its JARs, is a producer bug worth stopping for.
    """
    schema = report.get("schema")
    version = report.get("schema_version")
    if not isinstance(schema, str) or not schema.startswith(AUDIT_SCHEMA):
        raise ValueError(f"not a {AUDIT_SCHEMA} report (schema={schema!r})")
    if version != SCHEMA_VERSION:
        raise ValueError(
            f"unsupported classifier schema version {version!r} (expected {SCHEMA_VERSION})"
        )
    if report.get("tier_vocabulary") != dict(TIER_VOCABULARY):
        raise ValueError(f"unexpected tier vocabulary: {report.get('tier_vocabulary')!r}")
    jars = report.get("jars")
    if not isinstance(jars, list):
        raise TypeError("classifier report has no `jars` list")

    tier3_modules: set[str] = set()
    tier3_jars = 0
    for jar in jars:
        if not isinstance(jar, dict):
            raise TypeError("classifier report contains a non-object JAR entry")
        modules = jar.get("required_jvm_modules", [])
        if not isinstance(modules, list) or not all(isinstance(m, str) for m in modules):
            raise TypeError(f"required_jvm_modules must be a string list: {jar.get('jar')!r}")
        if jar.get("tier") == TIER3_MINIMAL_JVM:
            tier3_jars += 1
            tier3_modules.update(modules)
        elif modules:
            raise ValueError(
                f"{jar.get('jar')!r} is {jar.get('tier')!r} but declares JVM modules {modules!r}"
            )

    if bool(tier3_jars) != bool(report.get("needs_jre")):
        raise ValueError("report `needs_jre` disagrees with its Tier-3 JAR count")
    declared = report.get("required_jvm_modules", [])
    if not isinstance(declared, list) or sorted(set(declared)) != sorted(tier3_modules):
        raise ValueError("report `required_jvm_modules` is not the Tier-3 union")
    return sorted(tier3_modules)


def validate_modules(modules: list[str]) -> list[str]:
    """Validate and deduplicate JPMS module names (fail closed)."""
    if not modules:
        return []
    out: set[str] = set()
    for raw in modules:
        name = raw.strip()
        if not name or not MODULE_NAME_RE.match(name) or name not in KNOWN_JPMS_MODULES:
            raise ValueError(f"invalid or unsupported JPMS module name: {raw!r}")
        out.add(name)
    out.add("java.base")
    return sorted(out)


def build_jlink_command(
    jlink_bin: Path,
    modules: list[str],
    output_dir: Path,
    compress: str = "zip-6",
) -> list[str]:
    valid = validate_modules(modules)
    if not valid:
        raise ValueError("cannot build jlink image with empty module list")
    return [
        str(jlink_bin),
        "--no-header-files",
        "--no-man-pages",
        "--strip-debug",
        f"--compress={compress}",
        "--add-modules",
        ",".join(valid),
        "--output",
        str(output_dir),
    ]


def build_runtime_plan(
    modules: list[str],
    output_dir: Path,
    cds_archive: Path | None = None,
    idle_reap_seconds: int = 300,
    java_home: Path | None = None,
) -> dict[str, Any]:
    """Build a deterministic plan for the minimal jlink JRE + AppCDS + lazy lifecycle."""
    valid = validate_modules(modules)
    needs_jvm = len(valid) > 0
    jlink_bin = (
        tool_path(java_home, "jlink")
        if java_home is not None
        else Path("jlink")
    )
    java_in_image = output_dir / "bin" / ("java.exe" if sys.platform == "win32" else "java")

    flags = list(RECOMMENDED_LOW_RAM_JVM_FLAGS)
    cds_record_flags: list[str] = []
    if cds_archive is not None:
        flags.append(f"-XX:SharedArchiveFile={cds_archive}")
        cds_record_flags = [
            *RECOMMENDED_LOW_RAM_JVM_FLAGS,
            f"-XX:ArchiveClassesAtExit={cds_archive}",
        ]

    return {
        "schema": "megu-minimal-jvm-plan-v1",
        "needs_jvm": needs_jvm,
        "skipped_reason": None if needs_jvm else "no_tier3_jars",
        "modules": valid,
        "output_dir": str(output_dir),
        "jlink_command": build_jlink_command(jlink_bin, valid, output_dir) if needs_jvm else [],
        "image_java_bin": str(java_in_image) if needs_jvm else None,
        "runtime_jvm_flags": flags if needs_jvm else [],
        "appcds_record_flags": cds_record_flags if needs_jvm else [],
        "lazy_lifecycle_policy": {
            "spawn_mode": "on_first_tier3_hook",
            "idle_reap_seconds": idle_reap_seconds,
            "zero_jvm_when_unused": True,
            "snapshot_resume": "appcds" if cds_archive is not None else "disabled",
        },
    }


def dir_size_bytes(path: Path) -> int:
    return sum(p.stat().st_size for p in path.rglob("*") if p.is_file())


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Build or plan a minimal jlink JRE + AppCDS profile for Megu Tier-3 mods"
    )
    src = parser.add_mutually_exclusive_group(required=True)
    src.add_argument("--modules", help="comma-separated JPMS modules (e.g. java.base,java.logging)")
    src.add_argument(
        "--from-audit",
        type=Path,
        help="megu-mod-tier-audit-v2 JSON report produced by mod_tier_classifier.py --json",
    )
    src.add_argument("--scan", type=Path, nargs="+", help="mod JAR(s) or directory to classify directly")

    parser.add_argument("--surface", type=Path, default=DEFAULT_SURFACE)
    parser.add_argument("--output", type=Path, default=Path("/data/tmp/megu-min-jre"))
    parser.add_argument("--cds-archive", type=Path, default=None, help="optional AppCDS .jsa archive path")
    parser.add_argument("--idle-reap-seconds", type=int, default=300)
    parser.add_argument("--java-home", type=Path, default=None)
    parser.add_argument("--force", action="store_true", help="remove existing output directory before jlink")
    parser.add_argument("--dry-run", action="store_true", help="print plan JSON without invoking jlink")
    args = parser.parse_args(argv)

    try:
        if args.modules is not None:
            modules = [m for m in args.modules.split(",") if m.strip()]
        elif args.from_audit is not None:
            audit = json.loads(args.from_audit.read_text(encoding="utf-8"))
            modules = modules_from_classifier_report(audit)
        else:
            modules = modules_from_classifier_report(classify_paths(args.scan, args.surface))

        # No Tier-3 JAR means no JRE: do not even look for jlink.
        java_home = (args.java_home or resolve_java_home()) if modules else args.java_home
        plan = build_runtime_plan(
            modules=modules,
            output_dir=args.output,
            cds_archive=args.cds_archive,
            idle_reap_seconds=args.idle_reap_seconds,
            java_home=java_home,
        )
    except (TypeError, ValueError, OSError, json.JSONDecodeError) as exc:
        print(f"jlink_minimal_jre: {exc}", file=sys.stderr)
        return 1

    if args.dry_run or not plan["needs_jvm"]:
        print(json.dumps(plan, indent=2, sort_keys=True))
        return 0

    if java_home is None:
        print("jlink_minimal_jre: JDK with jlink not found (use --java-home)", file=sys.stderr)
        return 1
    jlink_bin = tool_path(java_home, "jlink")
    if not jlink_bin.is_file():
        print(f"jlink_minimal_jre: jlink binary missing at {jlink_bin}", file=sys.stderr)
        return 1

    if args.output.exists():
        if not args.force:
            print(f"jlink_minimal_jre: output already exists: {args.output} (pass --force)", file=sys.stderr)
            return 1
        shutil.rmtree(args.output)

    cmd = plan["jlink_command"]
    proc = subprocess.run(cmd, check=False, capture_output=True, text=True)
    if proc.returncode != 0:
        print(proc.stderr or proc.stdout, file=sys.stderr)
        return proc.returncode

    size_bytes = dir_size_bytes(args.output)
    plan["built"] = True
    plan["image_size_bytes"] = size_bytes
    plan["image_size_mib"] = round(size_bytes / (1024 * 1024), 2)
    print(json.dumps(plan, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
