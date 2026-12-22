#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Native launcher QA: install + atomic-upgrade matrix for `megu-installer`.

The Rust unit tests pin the installer's validators and `tools/installer_e2e.py`
drives an install against a *synthetic* runtime tree, but nothing runs the
binary the release actually ships on each native CI host and proves that a
second, newer install replaces every staged payload while leaving the user's
launcher state alone. A beta release regularly regressed exactly that seam: a
fresh install looked right while an in-place upgrade kept the old client, the
old bootstrapper jar or a stale `-Dmegu.clientSha256` pin, and left
`bin/megu-client-gpu.megu-tmp-*` debris behind.

This harness consumes a **prebuilt** installer plus the platform's **prebuilt**
`megu-client-gpu`, `megu` and `megu-bootstrapper.jar` (never cargo, rustc,
java or the network) and runs the same four-step matrix on native Windows,
macOS and Linux:

1. `client` fresh install into a sandbox `.minecraft` that already carries a
   foreign `launcher_profiles.json` (`"vanilla"` profile) and the legacy
   `megu-runtime/` cache an older beta left behind, next to the pinned
   `server-1.21.1.jar` the runtime-data lanes reuse.
2. `client` in-place atomic upgrade with the real built payload.
3. `prism` fresh install then upgrade into an isolated instances directory.
4. Cross-OS executable-bit / PE-header sanity on the staged `bin/*` payloads.

Those steps form three reported scenarios: `client-install-and-upgrade` (1+2),
`prism-install-and-upgrade` (3) and `staged-payload-executable-sanity` (4).

Every install runs with `MEGU_NO_AUTO_FETCH=1`, `HOME`/`USERPROFILE`/`APPDATA`
redirected into the sandbox and `TMPDIR`/`TEMP` inside it, so a QA run can
touch no user state and make no network call.

Upgrade direction: the fresh install stages a deterministic *previous release*
payload (synthetic bytes, canonical file names), then the upgrade stages the
real built artifacts, so "the bytes were actually replaced by this build" is
what the upgrade step proves.

Usage:

    python3 tools/native_launcher_qa.py --installer <path> --client-bin <path> \\
        --server-bin <path> --bootstrap-jar <path> [--sandbox DIR] [--json] [--keep]
    python3 tools/native_launcher_qa.py --self-test
    python3 tools/native_launcher_qa.py --write-synthetic-jar <out.jar>

`--self-test` is hermetic: it writes a contract-faithful fake installer, proves
the full matrix passes against it, then proves each sabotage class is caught
(tampered SHA-256 pin, dropped foreign `"vanilla"` profile, surviving legacy
cache, leftover `*.megu-tmp-*`).

Exit status: 0 every scenario passed, 1 any FAIL, 2 usage/input error.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import zipfile

# ---------------------------------------------------------------------------
# Contract constants - mirrored from server-files/src/installer.rs and
# server-files/src/bin/megu_installer.rs. The self-test pins the shapes.
# ---------------------------------------------------------------------------

MC_VERSION = "1.21.1"
VERSION_ID = "megu-" + MC_VERSION
BOOTSTRAP_LIBRARY_REL = Path("libraries/net/megu/bootstrapper/1.0.0/bootstrapper-1.0.0.jar")
BOOTSTRAP_LIBRARY_COORD = "net.megu:bootstrapper:1.0.0"
BOOTSTRAP_MAIN_CLASS = "net.megu.launcher.Main"
MAX_BOOTSTRAP_JAR_BYTES = 32 * 1024

PRISM_INSTANCE = "Megu-" + MC_VERSION
PRISM_PATCH = Path("patches/net.megu.bootstrapper.json")
PRISM_LIBRARY = Path("libraries/bootstrapper-1.0.0.jar")
PRISM_PATCH_UID = "net.megu.bootstrapper"

# What older betas left in `<mc>/megu-runtime`: an unpacked bundle plus its
# checksum/JAR cache. The pinned vanilla inputs are reused by the runtime-data
# lanes and must survive.
LEGACY_BUNDLE = "megu-v0.1.0-beta.11-linux-x64"
LEGACY_CACHE_FILES = ("SHA256SUMS.txt", "SHA256SUMS-all.txt", "megu-bootstrapper.jar")
PINNED_RUNTIME_INPUT = "server-1.21.1.jar"
PINNED_RUNTIME_BYTES = b"pinned vanilla 1.21.1 server jar\n"

# Atomic staging debris (`stage_binary_atomic`): a successful install must leave
# none of it behind.
STAGING_MARKERS = (".megu-tmp-", ".megu-old-")
# No install lane may create a desktop shortcut or a menu entry.
SHORTCUT_SUFFIXES = (".lnk", ".desktop", ".url", ".appref-ms", ".webloc")
SHORTCUT_FOLDER = "Desktop"

CLIENT_ENV_DROPS = (
    "MEGU_VANILLA_SERVER_JAR",
    "MEGU_BLOCKS_JSON",
    "MEGU_FABRIC_MAPPINGS",
    "MEGU_GITHUB_REPO",
    "MEGU_RELEASE_TAG",
    "APPIMAGE",
)
INSTALL_TIMEOUT_SECONDS = 180


def scratch_root():
    """Scratch base honoring this repository's TMPDIR / disk-backed convention."""
    return Path(os.environ.get("TMPDIR") or ("/data/tmp" if Path("/data/tmp").is_dir() else tempfile.gettempdir()))


def exe_suffix():
    return ".exe" if os.name == "nt" else ""


def payload_names():
    """The file names the installer stages a payload under."""
    suffix = exe_suffix()
    return {
        "client": "megu-client-gpu" + suffix,
        "server": "megu" + suffix,
        "jar": "megu-bootstrapper.jar",
    }


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def resolved(path):
    """Absolute form of a path this tool is handed.

    Every installer run uses `cwd=<sandbox>`, so a path that is still relative
    to the *caller's* cwd resolves somewhere else inside the child: CI passes
    `--sandbox launcher-qa/sandbox`, and the relative `--minecraft-dir` /
    `--client-bin` the harness then derived gained a second sandbox prefix
    (`megu-installer: cannot stage launcher-qa/sandbox/<id>/client/.minecraft/
    bin/megu-client-gpu: No such file or directory (os error 2)`). Absolutizing
    once at the boundary makes the result independent of the caller's cwd and of
    whether `tempfile.mkdtemp(dir=...)` returns a joined relative path.
    """
    return Path(path).resolve()


def read_json(path):
    """Return (document, problem) - never raise on a missing or broken file."""
    try:
        text = Path(path).read_text(encoding="utf-8")
    except OSError as exc:
        return None, f"cannot read {path}: {exc.strerror or exc}"
    try:
        return json.loads(text), None
    except ValueError as exc:
        return None, f"{path} is not valid JSON: {exc}"


def write_json(path, document):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(document, indent=2) + "\n", encoding="utf-8")


def read_json_text(text):
    """Return (document, problem) for an in-memory JSON document."""
    try:
        return json.loads(text), None
    except ValueError as exc:
        return None, f"is not valid JSON: {exc}"


def write_synthetic_jar(path, extra_entry=None):
    """A deterministic, valid bootstrapper-shaped jar (no java required).

    `extra_entry` adds one marker file, which is how a stand-in *previous*
    release jar stays byte-distinct from any build jar (including one this tool
    synthesized itself).
    """
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    entries = [
        ("META-INF/MANIFEST.MF",
         b"Manifest-Version: 1.0\r\nMain-Class: " + BOOTSTRAP_MAIN_CLASS.encode() + b"\r\n\r\n"),
        ("net/megu/launcher/Main.class", b"\xca\xfe\xba\xbe"),
    ]
    if extra_entry is not None:
        entries.append((f"previous-release/{extra_entry}", b"previous release marker\n"))
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as archive:
        for name, data in entries:
            info = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.create_system = 3
            info.external_attr = 0o644 << 16
            archive.writestr(info, data)
    return path


# ---------------------------------------------------------------------------
# Sandbox: payload staging
# ---------------------------------------------------------------------------


class Payload:
    """One release's `megu-client-gpu`, `megu` and bootstrapper jar on disk."""

    def __init__(self, root, client, server, jar):
        self.root = resolved(root)
        self.client = resolved(client)
        self.server = resolved(server)
        self.jar = resolved(jar)

    @property
    def client_sha256(self):
        return sha256_file(self.client)


def stage_previous_release(root):
    """Synthetic previous-release payload: right names, different bytes.

    The jar carries an extra entry no real build jar has, so the upgrade's
    "the bootstrapper jar was actually replaced" check can never pass just
    because both sides happen to be the tool's own synthetic jar.
    """
    root = resolved(root)
    root.mkdir(parents=True, exist_ok=True)
    names = payload_names()
    client = root / names["client"]
    client.write_bytes(b"MZ\x90\x00" + b"previous release client payload\n")
    os.chmod(client, 0o755)
    server = root / names["server"]
    server.write_bytes(b"MZ\x90\x00" + b"previous release server payload\n")
    os.chmod(server, 0o755)
    jar = write_synthetic_jar(root / names["jar"], extra_entry="marker.txt")
    return Payload(root, client, server, jar)


def stage_build(cli_root, client_bin, server_bin, bootstrap_jar):
    """Copy the real built artifacts under the names the installer expects.

    `megu-installer client` stages the client under its own file name and picks
    the sibling `megu(.exe)` up from the same directory, so the payload has to
    live in a directory of exactly that shape.
    """
    root = resolved(cli_root)
    client_bin = resolved(client_bin)
    server_bin = resolved(server_bin)
    bootstrap_jar = resolved(bootstrap_jar)
    root.mkdir(parents=True, exist_ok=True)
    names = payload_names()
    client = root / names["client"]
    shutil.copyfile(client_bin, client)
    os.chmod(client, 0o755)
    server = root / names["server"]
    shutil.copyfile(server_bin, server)
    os.chmod(server, 0o755)
    jar = root / names["jar"]
    shutil.copyfile(bootstrap_jar, jar)
    return Payload(root, client, server, jar)


# ---------------------------------------------------------------------------
# Sandbox: seeded launcher state
# ---------------------------------------------------------------------------


def seed_official_launcher_state(mc_dir):
    """Pre-existing Official Launcher state an install must preserve/prune.

    Returns the bytes/entries the post-install validation compares against.
    """
    mc_dir = Path(mc_dir)
    (mc_dir / "versions" / MC_VERSION).mkdir(parents=True, exist_ok=True)
    write_json(
        mc_dir / "versions" / MC_VERSION / f"{MC_VERSION}.json",
        {"id": MC_VERSION, "type": "release",
         "mainClass": "net.minecraft.client.main.Main"},
    )
    vanilla_entry = {
        "name": "Vanilla 1.21.1",
        "type": "latest-release",
        "lastVersionId": MC_VERSION,
        "icon": "Grass",
    }
    write_json(
        mc_dir / "launcher_profiles.json",
        {"profiles": {"vanilla": dict(vanilla_entry)},
         "selectedProfile": "vanilla",
         "version": 3},
    )
    runtime = mc_dir / "megu-runtime"
    legacy = runtime / LEGACY_BUNDLE
    legacy.mkdir(parents=True, exist_ok=True)
    (legacy / ("megu-client-gpu" + exe_suffix())).write_bytes(b"stale beta.11 client\n")
    (legacy / ("megu" + exe_suffix())).write_bytes(b"stale beta.11 server\n")
    for name in LEGACY_CACHE_FILES:
        (runtime / name).write_bytes(b"stale beta.12 cache entry\n")
    (runtime / PINNED_RUNTIME_INPUT).write_bytes(PINNED_RUNTIME_BYTES)
    return {"vanilla": vanilla_entry}


# ---------------------------------------------------------------------------
# Sandbox: running the installer
# ---------------------------------------------------------------------------


def child_env(sandbox):
    """Environment for one installer run: no network, no user home, no /tmp leak."""
    sandbox = Path(sandbox)
    home = sandbox / "home"
    tmp = sandbox / "tmp"
    home.mkdir(parents=True, exist_ok=True)
    tmp.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ)
    for key in CLIENT_ENV_DROPS:
        env.pop(key, None)
    env["MEGU_NO_AUTO_FETCH"] = "1"
    env["MEGU_HEADLESS"] = "1"
    env["HOME"] = str(home)
    env["USERPROFILE"] = str(home)
    env["APPDATA"] = str(home / "AppData" / "Roaming")
    env["LOCALAPPDATA"] = str(home / "AppData" / "Local")
    env["TMPDIR"] = str(tmp)
    env["TMP"] = str(tmp)
    env["TEMP"] = str(tmp)
    return env


class Ctx:
    def __init__(self, installer_argv, sandbox, previous, build):
        self.installer_argv = [str(part) for part in installer_argv]
        # `run()` hands `self.sandbox` to `subprocess.run(cwd=...)`; a relative
        # sandbox would make every relative argument below resolve inside it.
        self.sandbox = resolved(sandbox)
        self.previous = previous
        self.build = build

    @property
    def client_dir(self):
        return self.sandbox / "client" / ".minecraft"

    @property
    def instances_dir(self):
        return self.sandbox / "prism" / "instances"

    def run(self, args):
        argv = [*self.installer_argv, *args]
        try:
            result = subprocess.run(
                argv,
                cwd=str(self.sandbox),
                env=child_env(self.sandbox),
                text=True,
                capture_output=True,
                timeout=INSTALL_TIMEOUT_SECONDS,
                check=False,
            )
        except (OSError, subprocess.TimeoutExpired) as exc:
            return None, "", f"failed to execute installer: {exc}"
        return result.returncode, result.stdout, result.stderr


def _install(ctx, payload, target_flag, target_dir, command):
    args = [
        command,
        target_flag, str(target_dir),
        "--mc-version", MC_VERSION,
        "--client-bin", str(payload.client),
        "--bootstrap-jar", str(payload.jar),
        "--no-runtime-data",
        "--json",
    ]
    return ctx.run(args)


def _check_report(stdout, command, problems):
    """The `--json` install report must stay machine-readable."""
    text = (stdout or "").strip()
    if not text:
        problems.append("installer printed no JSON report")
        return
    document, problem = read_json_text(text)
    if problem is not None:
        problems.append(f"installer report {problem}")
        return
    if not isinstance(document, dict):
        problems.append("installer report is not a JSON object")
        return
    if document.get("command") != command:
        problems.append(f"installer report command is {document.get('command')!r}")
    if not isinstance(document.get("actions"), list):
        problems.append("installer report has no actions list")


# ---------------------------------------------------------------------------
# Validation
# ---------------------------------------------------------------------------


def _jvm_pin(doc, problems, where):
    """Extract (clientBin, clientSha256) from a version JSON / Prism patch."""
    if not isinstance(doc, dict):
        problems.append(f"{where}: not a JSON object")
        return None, None
    arguments = doc.get("arguments")
    jvm = arguments.get("jvm") if isinstance(arguments, dict) else None
    if not isinstance(jvm, list):
        jvm = doc.get("+jvmArgs")
    if not isinstance(jvm, list):
        problems.append(f"{where}: no jvm argument list")
        return None, None
    client_bin = None
    client_sha = None
    for arg in jvm:
        if not isinstance(arg, str):
            continue
        if arg.startswith("-Dmegu.clientBin="):
            client_bin = arg[len("-Dmegu.clientBin="):]
        elif arg.startswith("-Dmegu.clientSha256="):
            client_sha = arg[len("-Dmegu.clientSha256="):]
    if client_bin is None:
        problems.append(f"{where}: no -Dmegu.clientBin pin")
    if client_sha is None:
        problems.append(f"{where}: no -Dmegu.clientSha256 pin")
    return client_bin, client_sha


def _check_pin(payload, expected_bin, doc, problems, where):
    """The pin must name the staged copy and carry exactly the payload digest."""
    client_bin, client_sha = _jvm_pin(doc, problems, where)
    want = payload.client_sha256
    if client_sha is not None and client_sha != want:
        problems.append(
            f"{where}: clientSha256 {client_sha} != sha256(staged client) {want}")
    if client_bin is None:
        return
    pinned = Path(client_bin)
    if not pinned.is_file():
        problems.append(f"{where}: clientBin does not exist: {client_bin}")
    else:
        try:
            same = os.path.samefile(pinned, expected_bin)
        except OSError:
            same = (
                Path(os.path.realpath(pinned))
                == Path(os.path.realpath(expected_bin))
            )
        if not same:
            problems.append(
                f"{where}: clientBin {client_bin} is not the staged copy {expected_bin}")


def _same_bytes(expected, actual, problems, message):
    if not actual.is_file():
        problems.append(f"{message}: missing {actual}")
        return
    if actual.read_bytes() != Path(expected).read_bytes():
        problems.append(f"{message}: bytes differ from the built payload ({actual})")


def _check_vanilla_profile(mc_dir, seeded, problems):
    doc, problem = read_json(Path(mc_dir) / "launcher_profiles.json")
    if problem is not None:
        problems.append(f"launcher_profiles.json: {problem}")
        return
    profiles = doc.get("profiles") if isinstance(doc, dict) else None
    if not isinstance(profiles, dict):
        problems.append("launcher_profiles.json has no profiles object")
        return
    if "vanilla" not in profiles:
        problems.append('launcher_profiles.json dropped the foreign "vanilla" profile')
    elif profiles["vanilla"] != seeded["vanilla"]:
        problems.append('launcher_profiles.json modified the foreign "vanilla" profile')
    if isinstance(doc, dict) and doc.get("selectedProfile") != "vanilla":
        problems.append("launcher_profiles.json changed selectedProfile")
    if VERSION_ID not in profiles:
        problems.append(f"launcher_profiles.json lacks the {VERSION_ID} entry")


def _check_legacy_pruned(mc_dir, problems):
    runtime = Path(mc_dir) / "megu-runtime"
    if os.path.lexists(runtime / LEGACY_BUNDLE):
        problems.append(f"legacy bundle survived the install: megu-runtime/{LEGACY_BUNDLE}")
    for name in LEGACY_CACHE_FILES:
        if os.path.lexists(runtime / name):
            problems.append(f"legacy cache file survived the install: megu-runtime/{name}")
    pinned = runtime / PINNED_RUNTIME_INPUT
    if not pinned.is_file():
        problems.append(f"prune removed the pinned runtime input: {pinned}")
    elif pinned.read_bytes() != PINNED_RUNTIME_BYTES:
        problems.append(f"prune modified the pinned runtime input: {pinned}")


def find_staging_leftovers(root):
    found = []
    root = Path(root)
    if not root.is_dir():
        return found
    for dirpath, dirnames, filenames in os.walk(root):
        for name in list(dirnames) + list(filenames):
            if any(marker in name for marker in STAGING_MARKERS):
                found.append(Path(dirpath) / name)
    return found


def find_shortcuts(root):
    found = []
    root = Path(root)
    if not root.is_dir():
        return found
    for dirpath, dirnames, filenames in os.walk(root):
        for name in list(dirnames) + list(filenames):
            if name.lower().endswith(SHORTCUT_SUFFIXES):
                found.append(Path(dirpath) / name)
            elif name == SHORTCUT_FOLDER:
                candidate = Path(dirpath) / name
                if candidate.is_dir() and any(candidate.iterdir()):
                    found.append(candidate)
    return found


def validate_client(mc_dir, payload, seeded, problems, previous=None):
    """Official Launcher contract: version JSON, staged payloads, pins, profiles."""
    mc_dir = Path(mc_dir)
    version_json = mc_dir / "versions" / VERSION_ID / f"{VERSION_ID}.json"
    staged_client = mc_dir / "bin" / payload.client.name
    doc, problem = read_json(version_json)
    if problem is not None:
        problems.append(f"version JSON: {problem}")
    else:
        for key, want in (("id", VERSION_ID), ("inheritsFrom", MC_VERSION),
                          ("mainClass", BOOTSTRAP_MAIN_CLASS)):
            if doc.get(key) != want:
                problems.append(f"version JSON {key} is {doc.get(key)!r}, expected {want!r}")
        libraries = doc.get("libraries")
        if not isinstance(libraries, list) or not libraries:
            problems.append("version JSON libraries is empty")
        elif libraries[0].get("name") != BOOTSTRAP_LIBRARY_COORD:
            problems.append(
                f"version JSON library name is {libraries[0].get('name')!r}")
        _check_pin(payload, staged_client, doc, problems, "version JSON")
        if previous is not None:
            stale = f"-Dmegu.clientSha256={previous.client_sha256}"
            if stale in version_json.read_text(encoding="utf-8"):
                problems.append(
                    "version JSON still carries the previous release's clientSha256 pin")

    _same_bytes(payload.jar, mc_dir / BOOTSTRAP_LIBRARY_REL, problems, "bootstrapper library")
    _same_bytes(payload.client, staged_client, problems, "staged client")
    _same_bytes(payload.server, mc_dir / "bin" / payload.server.name, problems,
                "staged sibling server")
    _check_vanilla_profile(mc_dir, seeded, problems)
    _check_legacy_pruned(mc_dir, problems)


def validate_prism(instances_dir, payload, problems):
    instances_dir = Path(instances_dir)
    instance = instances_dir / PRISM_INSTANCE
    for rel in ("instance.cfg", "mmc-pack.json"):
        target = instance / rel
        if not target.is_file() or not target.read_text(encoding="utf-8").strip():
            problems.append(f"prism instance is missing {rel}")
    pack, problem = read_json(instance / "mmc-pack.json")
    if problem is not None:
        problems.append(f"mmc-pack.json: {problem}")
    else:
        components = pack.get("components") if isinstance(pack, dict) else None
        uids = [entry.get("uid") for entry in components or [] if isinstance(entry, dict)]
        for uid in ("net.minecraft", PRISM_PATCH_UID):
            if uid not in uids:
                problems.append(f"mmc-pack.json lacks the {uid} component")
    patch, problem = read_json(instance / PRISM_PATCH)
    game_dir = instance / ".minecraft"
    if problem is not None:
        problems.append(f"prism patch: {problem}")
    else:
        if patch.get("uid") != PRISM_PATCH_UID:
            problems.append(f"prism patch uid is {patch.get('uid')!r}")
        if patch.get("mainClass") != BOOTSTRAP_MAIN_CLASS:
            problems.append(f"prism patch mainClass is {patch.get('mainClass')!r}")
        _check_pin(payload, game_dir / "bin" / payload.client.name, patch, problems,
                   "prism patch")

    _same_bytes(payload.jar, instance / PRISM_LIBRARY, problems, "prism bootstrapper jar")
    _same_bytes(payload.client, game_dir / "bin" / payload.client.name, problems,
                "prism staged client")
    _same_bytes(payload.server, game_dir / "bin" / payload.server.name, problems,
                "prism staged server")
    for leftover in find_staging_leftovers(instance):
        problems.append(f"prism instance has staging debris: {leftover}")


# ---------------------------------------------------------------------------
# Scenarios
# ---------------------------------------------------------------------------


def scenario_client(ctx):
    """Fresh install then in-place atomic upgrade into one sandbox `.minecraft`."""
    name = "client-install-and-upgrade"
    mc_dir = ctx.client_dir
    mc_dir.mkdir(parents=True, exist_ok=True)
    seeded = seed_official_launcher_state(mc_dir)
    problems = []

    rc, out, err = _install(ctx, ctx.previous, "--minecraft-dir", mc_dir, "client")
    if rc is None:
        return name, "FAIL", [err]
    if rc != 0:
        return name, "FAIL", [f"fresh install exited {rc}: {err.strip()[:400]}"]
    _check_report(out, "client", problems)
    validate_client(mc_dir, ctx.previous, seeded, problems)

    rc, out, err = _install(ctx, ctx.build, "--minecraft-dir", mc_dir, "client")
    if rc is None:
        return name, "FAIL", [err]
    if rc != 0:
        return name, "FAIL", [f"upgrade install exited {rc}: {err.strip()[:400]}"]
    _check_report(out, "client", problems)
    validate_client(mc_dir, ctx.build, seeded, problems, previous=ctx.previous)

    for leftover in find_staging_leftovers(mc_dir):
        problems.append(f"upgrade left staging debris: {leftover}")
    for shortcut in find_shortcuts(ctx.sandbox):
        problems.append(f"install created a desktop shortcut: {shortcut}")
    return name, ("PASS" if not problems else "FAIL"), problems


def scenario_prism(ctx):
    """Prism Launcher fresh install then in-instance upgrade."""
    name = "prism-install-and-upgrade"
    instances_dir = ctx.instances_dir
    instances_dir.mkdir(parents=True, exist_ok=True)
    problems = []

    rc, out, err = _install(ctx, ctx.previous, "--instances-dir", instances_dir, "prism")
    if rc is None:
        return name, "FAIL", [err]
    if rc != 0:
        return name, "FAIL", [f"fresh prism install exited {rc}: {err.strip()[:400]}"]
    _check_report(out, "prism", problems)
    validate_prism(instances_dir, ctx.previous, problems)

    rc, out, err = _install(ctx, ctx.build, "--instances-dir", instances_dir, "prism")
    if rc is None:
        return name, "FAIL", [err]
    if rc != 0:
        return name, "FAIL", [f"prism upgrade exited {rc}: {err.strip()[:400]}"]
    _check_report(out, "prism", problems)
    validate_prism(instances_dir, ctx.build, problems)
    return name, ("PASS" if not problems else "FAIL"), problems


def scenario_executable_sanity(ctx):
    """Cross-OS executable-bit (POSIX) and PE-header (Windows) sanity."""
    name = "staged-payload-executable-sanity"
    problems = []
    bin_dir = ctx.client_dir / "bin"
    staged = [bin_dir / ctx.build.client.name, bin_dir / ctx.build.server.name]
    if not bin_dir.is_dir():
        return name, "FAIL", [f"no staged bin directory: {bin_dir}"]
    for path in staged:
        if not path.is_file():
            problems.append(f"staged payload is missing: {path}")
            continue
        if os.name == "posix":
            if not os.access(str(path), os.X_OK):
                problems.append(f"staged payload is not executable: {path}")
        else:
            if path.suffix.lower() != ".exe":
                problems.append(f"staged payload lacks the .exe suffix: {path}")
            source = ctx.build.client if path.name == ctx.build.client.name else ctx.build.server
            with open(source, "rb") as handle:
                head = handle.read(2)
            with open(path, "rb") as handle:
                staged_head = handle.read(2)
            if head == b"MZ" and staged_head != b"MZ":
                problems.append(f"staged payload lost the MZ PE header: {path}")
    return name, ("PASS" if not problems else "FAIL"), problems


SCENARIOS = (
    ("client-install-and-upgrade", scenario_client),
    ("prism-install-and-upgrade", scenario_prism),
    ("staged-payload-executable-sanity", scenario_executable_sanity),
)


def run_matrix(ctx):
    """Run every scenario; a harness bug fails closed instead of crashing."""
    results = []
    for name, function in SCENARIOS:
        try:
            results.append(function(ctx))
        except Exception as exc:  # noqa: BLE001 - a harness bug must not hide a FAIL
            results.append((name, "FAIL", [f"harness error: {exc!r}"]))
    return results


# ---------------------------------------------------------------------------
# Fake installer - a contract-faithful stand-in used only by --self-test
# ---------------------------------------------------------------------------

FAKE_INSTALLER = '''#!/usr/bin/env python3
"""Fake megu-installer for native_launcher_qa --self-test. Contract-faithful."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import sys

SABOTAGE = os.environ.get("MEGU_QA_SABOTAGE", "")
MC_VERSION = "1.21.1"
VERSION_ID = "megu-" + MC_VERSION
LIBRARY_REL = Path("libraries/net/megu/bootstrapper/1.0.0/bootstrapper-1.0.0.jar")
PRISM_INSTANCE = "Megu-" + MC_VERSION
LEGACY_BUNDLE = "megu-v0.1.0-beta.11-linux-x64"
LEGACY_FILES = ("SHA256SUMS.txt", "SHA256SUMS-all.txt", "megu-bootstrapper.jar")
PATCH_REL = Path("patches/net.megu.bootstrapper.json")
LIBRARY_NAME = "net.megu:bootstrapper:1.0.0"
MAIN_CLASS = "net.megu.launcher.Main"
STAMP = "2025-01-01T00:00:00+00:00"
EXE = ".exe" if os.name == "nt" else ""


def die(message):
    sys.stderr.write("megu-installer: " + message + "\\n")
    raise SystemExit(1)


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def write_json(path, document):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(document, indent=2) + "\\n", encoding="utf-8")


def stage(source, dest, executable=True):
    dest.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, dest)
    if executable:
        os.chmod(dest, 0o755)
    if SABOTAGE == "leftover-tmp":
        dest.with_name(dest.name + ".megu-tmp-4242").write_bytes(b"half written")


def stage_payload(source, bin_dir):
    """Mirror stage_into_mc_bin_dir: the client under its name, sibling megu."""
    staged = bin_dir / Path(source).name
    stage(source, staged)
    sibling = Path(source).parent / ("megu" + EXE)
    if sibling.is_file():
        stage(sibling, bin_dir / sibling.name)
    return staged


def prune(root):
    if SABOTAGE == "keep-legacy":
        return
    runtime = Path(root) / "megu-runtime"
    if not runtime.is_dir():
        return
    bundle = runtime / LEGACY_BUNDLE
    if bundle.is_dir():
        shutil.rmtree(bundle)
    for name in LEGACY_FILES:
        victim = runtime / name
        if victim.is_file():
            victim.unlink()


def pin_value(value):
    return "0" * 64 if SABOTAGE == "tamper-sha-pin" else value


def upsert_profiles(path, version_entry):
    original = path.read_bytes() if path.exists() else None
    document = {}
    if original is not None:
        try:
            document = json.loads(original.decode("utf-8"))
        except ValueError:
            document = {}
    if not isinstance(document, dict):
        document = {}
    if SABOTAGE == "drop-vanilla-profile":
        document["profiles"] = {}
    profiles = document.get("profiles")
    if not isinstance(profiles, dict):
        profiles = {}
        document["profiles"] = profiles
    profiles[VERSION_ID] = version_entry
    document["version"] = 3
    if original is not None:
        path.with_name(path.name + ".bak").write_bytes(original)
    write_json(path, document)


def profile_entry():
    return {"name": "Megu (" + MC_VERSION + ")", "type": "custom",
            "created": STAMP, "lastUsed": STAMP,
            "lastVersionId": VERSION_ID, "icon": "Furnace"}


def cmd_client(cli):
    mc = Path(cli["minecraft_dir"])
    mc.mkdir(parents=True, exist_ok=True)
    staged = None
    if cli["client_bin"]:
        staged = stage_payload(cli["client_bin"], mc / "bin")
    if cli["bootstrap_jar"]:
        stage(cli["bootstrap_jar"], mc / LIBRARY_REL, executable=False)
    client_sha = sha256_file(staged) if staged else ""
    write_json(mc / "versions" / VERSION_ID / (VERSION_ID + ".json"), {
        "id": VERSION_ID,
        "inheritsFrom": MC_VERSION,
        "type": "release",
        "mainClass": MAIN_CLASS,
        "releaseTime": STAMP,
        "time": STAMP,
        "libraries": [{"name": LIBRARY_NAME}],
        "arguments": {"jvm": ["-Dmegu.clientBin=" + str(staged),
                              "-Dmegu.clientSha256=" + pin_value(client_sha)]},
    })
    upsert_profiles(Path(mc) / "launcher_profiles.json", profile_entry())
    prune(mc)
    emit(cli, "client", str(mc), "Installed " + VERSION_ID)


def cmd_prism(cli):
    instances = Path(cli["instances_dir"])
    instance = instances / PRISM_INSTANCE
    game = instance / ".minecraft"
    staged = None
    if cli["client_bin"]:
        staged = stage_payload(cli["client_bin"], game / "bin")
    if cli["bootstrap_jar"]:
        stage(cli["bootstrap_jar"], instance / "libraries" / "bootstrapper-1.0.0.jar",
              executable=False)
    client_sha = sha256_file(staged) if staged else ""
    write_json(instance / PATCH_REL, {
        "formatVersion": 1.0,
        "uid": "net.megu.bootstrapper",
        "name": "Megu",
        "version": "1.0.0",
        "order": 5.0,
        "requires": [{"uid": "net.minecraft", "equals": MC_VERSION}],
        "mainClass": MAIN_CLASS,
        "libraries": [{"name": LIBRARY_NAME, "MMC-hint": "local",
                       "MMC-filename": "bootstrapper-1.0.0.jar"}],
        "+jvmArgs": ["-Dmegu.clientBin=" + str(staged),
                     "-Dmegu.clientSha256=" + pin_value(client_sha)],
    })
    write_json(instance / "mmc-pack.json", {"formatVersion": 1.0, "components": [
        {"uid": "net.minecraft", "version": MC_VERSION, "important": True},
        {"uid": "net.megu.bootstrapper", "version": "1.0.0", "cachedName": "Megu"},
    ]})
    (instance / "instance.cfg").write_text(
        "[General]\\nInstanceType=OneSix\\nname=Megu " + MC_VERSION + "\\n")
    prune(instances)
    emit(cli, "prism", str(instances), "Installed Prism instance")


def emit(cli, command, directory, summary):
    if cli["json"]:
        sys.stdout.write(json.dumps({"command": command, "dir": directory,
                                     "mc_version": MC_VERSION,
                                     "summary": summary,
                                     "actions": [{"path": directory, "action": "staged"}]}) + "\\n")
    else:
        sys.stdout.write(summary + "\\n")


def parse(argv):
    cli = {"command": None, "minecraft_dir": None, "instances_dir": None,
           "client_bin": None, "bootstrap_jar": None, "json": False,
           "no_runtime_data": False, "mc_version": MC_VERSION}
    index = 0
    while index < len(argv):
        arg = argv[index]
        if arg in ("client", "prism"):
            cli["command"] = arg
        elif arg in ("--minecraft-dir", "--instances-dir", "--client-bin",
                     "--bootstrap-jar", "--mc-version"):
            index += 1
            if index >= len(argv):
                die(arg + " requires a value")
            cli[arg[2:].replace("-", "_")] = argv[index]
        elif arg == "--no-runtime-data":
            cli["no_runtime_data"] = True
        elif arg == "--json":
            cli["json"] = True
        else:
            die("unrecognized argument " + arg)
        index += 1
    if cli["command"] is None:
        die("missing subcommand")
    return cli


def main():
    cli = parse(sys.argv[1:])
    if cli["command"] == "client":
        cmd_client(cli)
    else:
        cmd_prism(cli)


if __name__ == "__main__":
    main()
'''


def write_fake_installer(path):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(FAKE_INSTALLER, encoding="utf-8")
    os.chmod(path, 0o755)
    return path


# ---------------------------------------------------------------------------
# Self-test
# ---------------------------------------------------------------------------


def _self_test_payloads(root):
    """A `Payload` shaped like the real build, with MZ-prefixed bytes."""
    root = Path(root)
    root.mkdir(parents=True, exist_ok=True)
    names = payload_names()
    client = root / names["client"]
    client.write_bytes(b"MZ\x90\x00" + b"built client payload for the QA self-test\n")
    os.chmod(client, 0o755)
    server = root / names["server"]
    server.write_bytes(b"MZ\x90\x00" + b"built server payload for the QA self-test\n")
    os.chmod(server, 0o755)
    jar = write_synthetic_jar(root / names["jar"])
    return Payload(root, client, server, jar)


def _self_test_matrix(base, fake, label, sabotage=""):
    """Run the matrix against the fake installer with one sabotage setting."""
    previous = stage_previous_release(Path(base) / f"previous-{label}")
    build = _self_test_payloads(Path(base) / f"build-{label}")
    sandbox = Path(base) / f"sandbox-{label}"
    sandbox.mkdir(parents=True, exist_ok=True)
    ctx = Ctx([sys.executable, str(fake)], sandbox, previous, build)
    return _with_sabotage(sabotage, lambda: run_matrix(ctx))


def _with_sabotage(value, function):
    previous = os.environ.get("MEGU_QA_SABOTAGE")
    if value:
        os.environ["MEGU_QA_SABOTAGE"] = value
    else:
        os.environ.pop("MEGU_QA_SABOTAGE", None)
    try:
        return function()
    finally:
        if previous is None:
            os.environ.pop("MEGU_QA_SABOTAGE", None)
        else:
            os.environ["MEGU_QA_SABOTAGE"] = previous


def _expect(condition, message, failures):
    if condition:
        print(f"self-test: ok - {message}")
    else:
        print(f"self-test: FAIL - {message}")
        failures.append(message)


def self_test():
    """Hermetic proof that the matrix passes a faithful installer and catches
    every defect class it exists for."""
    failures = []
    root = scratch_root()
    root.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="megu-native-qa-self-", dir=str(root)) as tmp:
        base = Path(tmp)
        fake = write_fake_installer(base / "fakebin" / "megu-installer")

        jar = write_synthetic_jar(base / "jar" / "megu-bootstrapper.jar")
        with zipfile.ZipFile(jar) as archive:
            names = archive.namelist()
        _expect("META-INF/MANIFEST.MF" in names,
                "synthetic bootstrapper jar carries a manifest", failures)
        _expect(jar.stat().st_size < MAX_BOOTSTRAP_JAR_BYTES,
                "synthetic bootstrapper jar stays under the 32 KiB budget", failures)

        results = _self_test_matrix(base, fake, "good")
        for name, status, problems in results:
            _expect(status == "PASS", f"scenario {name}: {status} {problems[:2]}", failures)

        sabotage_cases = (
            ("tamper-sha-pin", "client-install-and-upgrade"),
            ("drop-vanilla-profile", "client-install-and-upgrade"),
            ("keep-legacy", "client-install-and-upgrade"),
            ("leftover-tmp", "client-install-and-upgrade"),
            ("tamper-sha-pin", "prism-install-and-upgrade"),
        )
        for sabotage, scenario in sabotage_cases:
            label = f"{sabotage}-{scenario.split('-')[0]}"
            results = _self_test_matrix(base, fake, label, sabotage)
            matched = [entry for entry in results if entry[0] == scenario]
            _expect(
                bool(matched) and matched[0][1] == "FAIL",
                f"sabotage {sabotage} caught by {scenario}",
                failures,
            )
    if failures:
        print(f"native launcher QA self-test: FAIL ({len(failures)})")
        return 1
    print("native launcher QA self-test: PASS")
    return 0


# ---------------------------------------------------------------------------
# Live run
# ---------------------------------------------------------------------------


def validate_inputs(installer, client_bin, server_bin, bootstrap_jar):
    problems = []
    installer = resolved(installer)
    if not installer.is_file():
        problems.append(f"--installer does not exist: {installer}")
    elif os.name == "posix" and not os.access(str(installer), os.X_OK):
        problems.append(f"--installer is not executable: {installer}")
    for flag, path in (("--client-bin", client_bin), ("--server-bin", server_bin),
                       ("--bootstrap-jar", bootstrap_jar)):
        target = resolved(path)
        if not target.is_file():
            problems.append(f"{flag} does not exist: {target}")
        elif target.stat().st_size == 0:
            problems.append(f"{flag} is empty: {target}")
    jar = resolved(bootstrap_jar)
    if jar.is_file():
        if jar.stat().st_size >= MAX_BOOTSTRAP_JAR_BYTES:
            problems.append(
                f"--bootstrap-jar must stay under {MAX_BOOTSTRAP_JAR_BYTES} bytes: {jar}")
        if not zipfile.is_zipfile(jar):
            problems.append(f"--bootstrap-jar is not a readable jar/zip: {jar}")
    return problems


def report(results, as_json, sandbox):
    if as_json:
        payload = {
            "ok": all(status == "PASS" for _name, status, _problems in results),
            "sandbox": str(sandbox),
            "scenarios": [
                {"name": name, "status": status, "problems": problems}
                for name, status, problems in results
            ],
        }
        sys.stdout.write(json.dumps(payload, indent=2) + "\n")
    else:
        for name, status, problems in results:
            print(f"native launcher QA: {name} {status}")
            for problem in problems:
                print(f"  - {problem}")
    failed = [name for name, status, _problems in results if status != "PASS"]
    if failed:
        if not as_json:
            print(f"native launcher QA: FAIL ({len(failed)}/{len(results)} scenarios)")
        return 1
    if not as_json:
        print(f"native launcher QA: PASS ({len(results)}/{len(results)} scenarios)")
    return 0


def live_run(args):
    problems = validate_inputs(args.installer, args.client_bin, args.server_bin,
                               args.bootstrap_jar)
    if problems:
        for problem in problems:
            sys.stderr.write(f"native launcher QA: {problem}\n")
        return 2
    sandbox_root = resolved(args.sandbox) if args.sandbox else scratch_root()
    sandbox_root.mkdir(parents=True, exist_ok=True)
    sandbox = resolved(tempfile.mkdtemp(prefix="megu-native-qa-", dir=str(sandbox_root)))
    try:
        previous = stage_previous_release(sandbox / "payloads" / "previous")
        build = stage_build(sandbox / "payloads" / "build", args.client_bin,
                            args.server_bin, args.bootstrap_jar)
        ctx = Ctx([str(resolved(args.installer))], sandbox, previous, build)
        results = run_matrix(ctx)
        code = report(results, args.json, sandbox)
        if code != 0 or args.keep:
            print(f"native launcher QA: sandbox {sandbox}", file=sys.stderr)
        return code
    finally:
        if not args.keep:
            shutil.rmtree(sandbox, ignore_errors=True)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--installer", help="prebuilt megu-installer(.exe)")
    parser.add_argument("--client-bin", help="prebuilt megu-client-gpu(.exe)")
    parser.add_argument("--server-bin", help="prebuilt megu(.exe)")
    parser.add_argument("--bootstrap-jar", help="prebuilt megu-bootstrapper.jar")
    parser.add_argument("--sandbox", help="scratch directory for the QA sandbox")
    parser.add_argument("--keep", action="store_true", help="keep the sandbox")
    parser.add_argument("--json", action="store_true", help="print a JSON report")
    parser.add_argument("--self-test", action="store_true",
                        help="hermetic self-test (no real installer, no network)")
    parser.add_argument("--write-synthetic-jar",
                        help="write a deterministic bootstrapper-shaped jar and exit")
    args = parser.parse_args(argv)

    # CI invokes this from the repository root with relative paths while every
    # installer run sets `cwd=<sandbox>`: resolve the path inputs once, here, so
    # no downstream step has to remember the caller's cwd.
    for attribute in ("installer", "client_bin", "server_bin", "bootstrap_jar",
                      "sandbox", "write_synthetic_jar"):
        value = getattr(args, attribute)
        if value:
            setattr(args, attribute, str(resolved(value)))

    if args.write_synthetic_jar:
        jar = write_synthetic_jar(args.write_synthetic_jar)
        print(f"{jar} ({jar.stat().st_size} bytes, sha256={sha256_file(jar)})")
        return 0
    if args.self_test:
        return self_test()
    missing = [flag for flag, value in (
        ("--installer", args.installer), ("--client-bin", args.client_bin),
        ("--server-bin", args.server_bin), ("--bootstrap-jar", args.bootstrap_jar),
    ) if not value]
    if missing:
        parser.error("missing required argument(s): " + ", ".join(missing))
    return live_run(args)


if __name__ == "__main__":
    raise SystemExit(main())
