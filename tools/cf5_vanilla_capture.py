#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""CF-5 real Vanilla 1.21.1 client headless capture and provenance pipeline.

The Megu gallery proves pixels against its own captures; this tool is the
other engine of the same comparison: it runs the *real* Mojang 1.21.1 client
offline, headless under Xvfb, captures a frame, and stamps it with a
provenance sidecar (``megu-vanilla-client-frame/1``) so a cross-engine pixel
comparison never trusts pixels that cannot say which client jar, GL adapter
and options produced them.

Everything is pure Python 3 standard library plus this repo's
``tools/pixel_parity.py`` PNG codec. No Pillow, no network, no Cargo, no
git writes. Every check fails closed: a missing Java 21, a client jar whose
SHA-1 is not the pinned 1.21.1 build, a missing library, a blank or blown-out
frame, or a ``latest.log`` with no GL renderer line are all hard failures,
never silent fallbacks.

Modes:

  --inspect-install   Pure offline, zero process launch: discovers and
                      validates Java 21, the pinned client JAR, the version
                      manifest, the Linux library classpath (rules + natives),
                      the assets index and Xvfb. Prints a JSON report; exits
                      0 when ready, 2 when anything is missing.

  --print-options     Prints the deterministic options.txt (offline).

  --capture-gallery-scenes --server-jar PATH --out-dir DIR [--scenes NAME...]
                      The scene-pinned cross-engine capture: boots the pinned
                      Vanilla 1.21.1 *dedicated server* on an ephemeral port in
                      a fresh temporary game directory, builds the demo section
                      from the same closed-form formula the Megu fixture uses
                      (`client-gpu/src/lib.rs:1649`, via generated `setblock`
                      commands over RCON), then drives the real client under
                      Xvfb scene by scene: per-scene `options.txt`, per-scene
                      `/tp` pos+rotation, `/time set`, gamemode, HUD state,
                      verified by RCON readback before a single `F2`. Every
                      frame carries the scene block (pose, clock, dimension,
                      biome, gamerules hash, tick-frozen flag, both jar pins) so
                      a cross-engine comparison can fail on scene disagreement
                      instead of on pixels.

                      Two structural limits this mode records rather than hides:
                      the fixture's water pool is static mesh content, so a
                      `setblock`-built pool lets vanilla's scheduled
                      `FlowingFluid` tick reach one air cell at the pool edge
                      (`world_build.fluid_flow_cells`); and a survival player
                      cannot hold a mid-air pose, so `01_vanilla_hud.png` stands
                      on a generated collision block and reports the eye height
                      it actually rendered at.

                      One session-level wait is recorded instead of hidden too:
                      joining an offline server raises Vanilla's
                      `UNSECURE_SERVER_WARNING` system toast, which `F1` does
                      not hide, so each client waits `TOAST_SETTLE_SECONDS`
                      (`--toast-wait`) after the join and before its first frame
                      and the gallery summary records what it waited.

  --capture-title --out-dir DIR
  --capture-world --out-dir DIR (--world-dir PATH | --server-addr HOST:PORT)
                      Launches the real client under Xvfb in an isolated
                      gameDir, waits for the latest.log readiness markers,
                      captures a PNG (F2 -> screenshots/ when xdotool exists,
                      else a pure-Python X11 root-window capture), verifies
                      the frame is a real render, parses the GL renderer from
                      latest.log, writes <scene>.png + <scene>.meta.json.

Usage:
    python3 tools/cf5_vanilla_capture.py --inspect-install [--java PATH]
        [--client-jar PATH] [--version-json PATH] [--libraries-dir DIR]
        [--assets-dir DIR]
    python3 tools/cf5_vanilla_capture.py --capture-title --out-dir DIR
        [--scene 01_vanilla_gui.png] [--width 320] [--height 180]
    python3 tools/cf5_vanilla_capture.py --capture-world --out-dir DIR
        (--world-dir PATH | --server-addr HOST:PORT) [--scene 02_vanilla_day.png]
    python3 tools/cf5_vanilla_capture.py --capture-gallery-scenes
        --server-jar PATH --out-dir DIR [--scenes 02_vanilla_day.png ...]
        [--toast-wait SECONDS]

Exit: 0 success, 2 fail-closed (missing input, crash, bad frame, bad usage).

Self-test: ``python3 tests/cf5_vanilla_capture_test.py``.
"""

import argparse
import dataclasses
import hashlib
import json
import math
import os
from pathlib import Path
import re
import shutil
import socket
import struct
import subprocess
import sys
import time
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import pixel_parity as parity  # noqa: E402  (path set above)

# --- pinned 1.21.1 facts ---------------------------------------------------
#
# The client jar pin is the same constant `tools/prepare_vanilla_1211.py`
# pins for the extractors, and `--inspect-install` additionally requires the
# version manifest's own `downloads.client.sha1` to agree with it: two
# independent records of the same build.
VANILLA_VERSION = "1.21.1"
CLIENT_JAR_SHA1 = "30c73b1c5da787909b2f73340419fdf13b9def88"
# The dedicated server jar the gallery scenes pin against. It is the same
# bundler artifact `assets/block_states_1211.json` was extracted from
# (`jar_sha1`, checked at run time), so the world the server builds and the
# registry the harness validates block ids against are one build.
SERVER_JAR_SHA1 = "59353fb40c36d304f2035d51e7d6e6baa98dc05c"
ASSET_INDEX_ID = "17"
MAIN_CLASS = "net.minecraft.client.main.Main"
BLOCK_STATES_ASSET = ROOT / "assets/block_states_1211.json"

INSPECT_SCHEMA = "megu-cf5-vanilla-capture-inspect/1"
CAPTURE_SCHEMA = "megu-cf5-vanilla-capture/1"
FRAME_SCHEMA = "megu-vanilla-client-frame/1"
SCENE_SPEC_SCHEMA = "megu-cf5-vanilla-scene/1"
GALLERY_SCHEMA = "megu-cf5-vanilla-gallery/1"

OFFLINE_USERNAME = "MeguAudit"
OFFLINE_UUID = "00000000-0000-3000-8000-000000000000"
OFFLINE_ACCESS_TOKEN = "0"
VERSION_TYPE = "megu-cf5-vanilla-capture"

# Megu's gallery renders at these defaults (Camera::default fov is 70 deg;
# the GUI/HUD frames are 320x180).
DEFAULT_WIDTH = 320
DEFAULT_HEIGHT = 180
# `compute_gui_scale(320,180,0)` is 1 (`core/src/ui_contract.rs:353`): the
# effective scale is already 1 at these extents, so pinning 2 only recorded a
# value the engine ignored.
DEFAULT_GUI_SCALE = 1
DEFAULT_FOV = 70.0
# `Camera::default()` far plane intent and the server's `view-distance`; the
# client fog range is derived from this on both engines.
DEFAULT_RENDER_DISTANCE = 12
# `Options.fovEffectScale` default is 1.0, which multiplies the slider FOV by
# `getFieldOfViewModifier` (x1.1 while flying, plus movement and effect terms).
# Megu models no modifier, so the capture pins 0.0 (alignment spec §6.2).
DEFAULT_FOV_EFFECT_SCALE = 0.0

# Vanilla player eye height: `/tp` sets feet, every gallery camera is an eye
# pose (alignment spec §4).
EYE_HEIGHT = 1.62

# Software rasterisers report themselves as ordinary adapters, so a capture
# that lost its GPU is only visible if something names them. Marker names,
# not a capability table.
SOFTWARE_RENDERER_MARKERS = (
    "llvmpipe",
    "lavapipe",
    "softpipe",
    "swrast",
    "swiftshader",
    "software rasterizer",
    "microsoft basic render driver",
)

# latest.log readiness markers. Substrings and regexes are both accepted;
# the atlas line is the texture stitcher finishing, OpenAL is the sound
# engine (the last subsystem before the title screen can draw), and for a
# world capture the dedicated-server "Done (...)" line means the player is
# in. A capture never proceeds on a timeout: that is a fail-closed crash.
ATLAS_CREATED_RE = re.compile(r"Created: \d+x\d+x\d+ .*atlas")
SERVER_DONE_RE = re.compile(r"Done \([0-9.]+s\)")
TITLE_READY_MARKERS = ("OpenAL initialized", ATLAS_CREATED_RE)
WORLD_READY_MARKERS = TITLE_READY_MARKERS + (SERVER_DONE_RE,)

READY_TIMEOUT_SECONDS = 300.0
SCREENSHOT_TIMEOUT_SECONDS = 30.0
SETTLE_SECONDS = 5.0
SERVER_BOOT_TIMEOUT_SECONDS = 300.0
SERVER_STOP_TIMEOUT_SECONDS = 60.0
JOIN_TIMEOUT_SECONDS = 180.0
LEAVE_TIMEOUT_SECONDS = 120.0
# Vanilla owner: `SystemToast` (`net.minecraft.client.gui.components.toasts`)
# with `DISPLAY_TIME = 5000L` ms, enqueued by `ClientPacketListener.handleLogin`
# as `SystemToast.SystemToastIds.UNSECURE_SERVER_WARNING` when the client joins
# a server that cannot enforce secure chat — exactly this capture's server
# (`online-mode=false` + `enforce-secure-profile=false`, both pinned in
# `generate_server_properties`). Megu owner: the CF-5 gallery harness, which
# must hand the parity comparison a frame that is the scene and nothing else.
# F1 hides the HUD but not system toasts, so the toast was landing across the
# top half of a 160x90 frame. There is no options.txt or server.properties
# switch for it (`onlyShowSecureChat` filters unsigned chat lines, not the
# toast; both pinned files already set the permissive chat values), so the fix
# is to wait the toast out once per client session: 5.0 s of display plus the
# fade-out, with margin for the join-to-toast gap.
#
# Why this is a constant and not extracted data (recorded debt, per AGENTS.md):
# the duration lives in a client-only class, and both pinned inputs —
# `server.jar` and Mojang's server mappings — carry no client classes, so
# `tools/vanilla_bytecode_lookup.py` cannot reach `SystemToast` at all. It is a
# single recorded timing constant, not a content table, and it is recorded in
# the gallery metadata (`toast_settle_seconds`) so a frame's provenance says
# how long the capture waited for the toast to clear.
TOAST_SETTLE_SECONDS = 6.5
RCON_TIMEOUT_SECONDS = 30.0
# A RCON frame is `length|request_id|type|payload\0\0`; anything near a
# megabyte is not a command reply.
RCON_MAX_PACKET_BYTES = 1 << 20

# Source RCON packet types (the wire contract the Vanilla server speaks).
RCON_SERVERDATA_RESPONSE_VALUE = 0
RCON_SERVERDATA_EXECCOMMAND = 2
RCON_SERVERDATA_AUTH_RESPONSE = 2
RCON_SERVERDATA_AUTH = 3

# Sidecar fields every vanilla-client frame must carry.
VANILLA_REQUIRED_META = (
    "schema",
    "scene",
    "width",
    "height",
    "client_jar_sha1",
    "client_jar_sha256",
    "gl_renderer",
    "gl_vendor",
    "options_sha256",
    "rgba_sha256",
    "software_renderer",
)

# A gallery frame proves a comparison only if both engines agree on the scene,
# so a `mode: "gallery"` sidecar must carry all of these in its `scene_state`
# block (alignment spec §7.2); `camera_pose` is required alongside it.
GALLERY_SCENE_STATE_FIELDS = (
    "schema",
    "server_jar_sha1",
    "world_time_ticks",
    "daytime",
    "gametime",
    "dimension",
    "biome",
    "render_distance_chunks",
    "gamerules_sha256",
    "tick_frozen",
    "scene_spec_sha256",
)


class CaptureError(Exception):
    """A capture step failed closed: missing input, crash, or a bad frame."""


# --- digests ---------------------------------------------------------------


def _digest_file(path, algorithm):
    digest = hashlib.new(algorithm)
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def sha1_file(path):
    return _digest_file(path, "sha1")


def sha256_file(path):
    return _digest_file(path, "sha256")


# --- discovery -------------------------------------------------------------


def _home():
    return Path(os.environ.get("CF5_HOME", str(Path.home())))


def find_java(explicit=None):
    """Locate a Java 21 runtime without launching it.

    Validation is process-free: the JDK's `release` file records
    `JAVA_VERSION="21..."`. A `--java` override that cannot be proven to be
    Java 21 fails closed rather than being trusted.
    """
    if explicit:
        # An explicit override is honored or rejected; silently falling back
        # to another java would hide a bad --java behind a good system one.
        candidate = Path(explicit)
        if not (candidate.is_file() and os.access(candidate, os.X_OK)):
            return {"ok": False, "path": str(candidate), "major": None,
                    "detail": f"{candidate}: not an executable file"}
        release = candidate.parent.parent / "release"
        major = None
        if release.is_file():
            match = re.search(
                r'^JAVA_VERSION="(\d+)', release.read_text(encoding="utf-8"), re.M
            )
            if match:
                major = int(match.group(1))
        return {"ok": major == 21, "path": str(candidate), "major": major,
                "detail": f"{candidate}: JAVA_VERSION major {major}"}
    candidates = []
    jvm = Path("/usr/lib/jvm")
    if jvm.is_dir():
        for entry in sorted(jvm.iterdir(), reverse=True):
            if entry.name.startswith("java-21"):
                candidates.append(entry / "bin" / "java")
    which = shutil.which("java")
    if which:
        candidates.append(Path(which))
    seen = set()
    for candidate in candidates:
        if str(candidate) in seen:
            continue
        seen.add(str(candidate))
        if not (candidate.is_file() and os.access(candidate, os.X_OK)):
            continue
        release = candidate.parent.parent / "release"
        major = None
        if release.is_file():
            match = re.search(
                r'^JAVA_VERSION="(\d+)', release.read_text(encoding="utf-8"), re.M
            )
            if match:
                major = int(match.group(1))
        ok = major == 21
        return {
            "ok": ok,
            "path": str(candidate),
            "major": major,
            "detail": (
                f"{candidate}: JAVA_VERSION major {major}"
                if release.is_file()
                else f"{candidate}: no release file; Java 21 unproven (zero-process check)"
            ),
        }
    return {
        "ok": False,
        "path": str(candidates[0]) if candidates else None,
        "major": None,
        "detail": "no java candidate found (tried --java, /usr/lib/jvm/java-21*, PATH)",
    }


def _unique_paths(candidates):
    seen = set()
    unique = []
    for candidate in candidates:
        if str(candidate) not in seen:
            seen.add(str(candidate))
            unique.append(candidate)
    return unique


def client_jar_candidates(explicit=None, home=None):
    home = home or _home()
    candidates = []
    if explicit:
        candidates.append(Path(explicit))
    candidates.extend(
        [
            home / ".minecraft/versions/1.21.1/1.21.1.jar",
            home
            / ".local/share/PrismLauncher/libraries/com/mojang/minecraft/1.21.1"
            / "minecraft-1.21.1-client.jar",
            home / ".cache/megu-client-media-audit/client.jar",
        ]
    )
    return _unique_paths(candidates)


def _select_pinned_jar(candidates, expected_sha1, kind):
    """The first candidate whose SHA-1 is `expected_sha1`, else a fail report.

    A jar that exists but does not hash to the pin is recorded and rejected:
    a plausible-looking `kind` jar is not evidence.
    """
    report = {"pinned_sha1": expected_sha1, "kind": kind, "candidates": [],
              "ok": False, "path": None, "sha1": None, "sha256": None}
    for candidate in candidates:
        entry = {"path": str(candidate), "exists": candidate.is_file()}
        if entry["exists"]:
            entry["sha1"] = sha1_file(candidate)
            entry["ok"] = entry["sha1"] == expected_sha1
        else:
            entry["ok"] = False
        report["candidates"].append(entry)
        if entry.get("ok") and report["path"] is None:
            report["ok"] = True
            report["path"] = str(candidate)
            report["sha1"] = entry["sha1"]
            report["sha256"] = sha256_file(candidate)
    if not report["ok"]:
        report["detail"] = (
            f"no {kind} jar candidate hashes to the pinned 1.21.1 {kind} SHA-1 "
            f"{expected_sha1}"
        )
    return report


def select_client_jar(explicit=None, home=None, expected_sha1=CLIENT_JAR_SHA1):
    """The first candidate whose SHA-1 is the pinned 1.21.1 client build."""
    # An explicit --client-jar is the only candidate then: a wrong explicit
    # jar must fail, not be rescued by auto-discovery.
    if explicit:
        candidates = [Path(explicit)]
    else:
        candidates = client_jar_candidates(None, home)
    return _select_pinned_jar(candidates, expected_sha1, "client")


def server_jar_candidates(explicit=None, home=None):
    home = home or _home()
    candidates = [Path(explicit)] if explicit else []
    override = os.environ.get("MEGU_VANILLA_SERVER_JAR")
    if override and not explicit:
        candidates.append(Path(override).expanduser())
    candidates.extend([
        ROOT / "server.jar",
        home / ".cache/mc-spine-audit/load/vanilla/server.jar",
    ])
    return _unique_paths(candidates)


def select_server_jar(explicit=None, home=None, expected_sha1=SERVER_JAR_SHA1):
    """The first candidate whose SHA-1 is the pinned 1.21.1 server build."""
    if explicit:
        candidates = [Path(explicit)]
    else:
        candidates = server_jar_candidates(None, home)
    return _select_pinned_jar(candidates, expected_sha1, "server")


def find_version_json(explicit=None, home=None):
    home = home or _home()
    candidates = []
    if explicit:
        candidates.append(Path(explicit))
    candidates.extend(
        [
            home / ".minecraft/versions/1.21.1/1.21.1.json",
            home / ".cache/megu-client-media-audit/1211.json",
        ]
    )
    for candidate in candidates:
        if candidate.is_file():
            try:
                manifest = json.loads(candidate.read_text(encoding="utf-8"))
            except (OSError, ValueError) as error:
                return {"ok": False, "path": str(candidate),
                        "detail": f"unreadable version json: {error}"}
            if manifest.get("id") != VANILLA_VERSION:
                return {"ok": False, "path": str(candidate),
                        "detail": f"version json id {manifest.get('id')!r} != {VANILLA_VERSION!r}"}
            return {"ok": True, "path": str(candidate), "id": manifest["id"]}
    return {"ok": False, "path": None,
            "detail": "no 1.21.1 version json found (--version-json, "
                      "~/.minecraft/versions/1.21.1/1.21.1.json, "
                      "~/.cache/megu-client-media-audit/1211.json)"}


def find_libraries_dir(explicit=None, home=None):
    home = home or _home()
    candidates = [Path(explicit)] if explicit else []
    candidates.extend([home / ".minecraft/libraries",
                       home / ".local/share/PrismLauncher/libraries"])
    for candidate in candidates:
        if candidate.is_dir():
            return {"ok": True, "path": str(candidate)}
    return {"ok": False, "path": None,
            "detail": "no libraries directory found (--libraries-dir, "
                      "~/.minecraft/libraries, PrismLauncher libraries)"}


def find_assets_dir(explicit=None, home=None):
    home = home or _home()
    candidates = [Path(explicit)] if explicit else []
    candidates.extend([home / ".minecraft/assets",
                       home / ".local/share/PrismLauncher/assets"])
    for candidate in candidates:
        if (candidate / "indexes").is_dir():
            return {"ok": True, "path": str(candidate)}
    return {"ok": False, "path": None,
            "detail": "no assets directory with indexes/ found (--assets-dir, "
                      "~/.minecraft/assets, PrismLauncher assets)"}


# --- version manifest: rules, classpath, natives ----------------------------


def load_version_json(path):
    """Parse and validate the 1.21.1 version manifest."""
    path = Path(path)
    manifest = json.loads(path.read_text(encoding="utf-8"))
    if manifest.get("id") != VANILLA_VERSION:
        raise CaptureError(f"{path}: version id {manifest.get('id')!r} != {VANILLA_VERSION!r}")
    client = manifest.get("downloads", {}).get("client", {})
    if client.get("sha1") != CLIENT_JAR_SHA1:
        raise CaptureError(
            f"{path}: manifest pins client sha1 {client.get('sha1')!r}, "
            f"but this tool pins {CLIENT_JAR_SHA1!r}; the two records of the "
            "build disagree"
        )
    if manifest.get("mainClass") != MAIN_CLASS:
        raise CaptureError(f"{path}: unexpected mainClass {manifest.get('mainClass')!r}")
    return manifest


def _rule_allows(rule, os_name, arch):
    os_rule = rule.get("os")
    if os_rule is not None:
        if os_rule.get("name") != os_name:
            return False
        rule_arch = os_rule.get("arch")
        if rule_arch is not None and rule_arch not in (arch, "amd64"):
            return False
    return True


def library_allowed(lib, os_name="linux", arch="x86_64"):
    """Vanilla rules evaluation for one library on this host OS/arch.

    A library with no rules is allowed; otherwise the matching rules decide
    in order (a matching `disallow` beats an earlier `allow`), and no
    matching rule means not allowed — an osx-only rule never admits a
    Linux classpath entry.
    """
    rules = lib.get("rules")
    if not rules:
        return True
    allowed = False
    for rule in rules:
        if not _rule_allows(rule, os_name, arch):
            continue
        allowed = rule["action"] == "allow"
    return allowed


def linux_library_entries(manifest, os_name="linux", arch="x86_64"):
    """`(name, path)` pairs for every Linux-applicable artifact + native jar.

    Classifier jars (``natives-linux``) are selected through the manifest's
    ``natives`` mapping, exactly like the vanilla launcher does; Windows and
    macOS classifiers are never selected on this host.
    """
    entries = []
    for lib in manifest.get("libraries", ()):
        if not library_allowed(lib, os_name, arch):
            continue
        downloads = lib.get("downloads", {})
        artifact = downloads.get("artifact")
        if artifact:
            entries.append((lib["name"], artifact["path"]))
        natives = lib.get("natives", {})
        classifier = natives.get(os_name)
        if classifier:
            classifier = classifier.replace("${arch}", "64" if arch == "x86_64" else arch)
            native = downloads.get("classifiers", {}).get(classifier)
            if native:
                entries.append((f"{lib['name']}:{classifier}", native["path"]))
    return entries


def check_libraries(manifest, libraries_dir):
    """Verify every Linux classpath entry exists and natives carry `.so`s."""
    libraries_dir = Path(libraries_dir)
    entries = linux_library_entries(manifest)
    missing = []
    present = 0
    native_so_count = 0
    native_jars = 0
    for name, rel in entries:
        path = libraries_dir / rel
        if not path.is_file():
            missing.append(f"{name} -> {rel}")
            continue
        present += 1
        if rel.endswith("-natives-linux.jar"):
            native_jars += 1
            try:
                with zipfile.ZipFile(path) as archive:
                    native_so_count += sum(
                        1 for info in archive.infolist() if info.filename.endswith(".so")
                    )
            except (OSError, zipfile.BadZipFile) as error:
                missing.append(f"{name}: unreadable natives jar ({error})")
    return {
        "ok": not missing,
        "dir": str(libraries_dir),
        "required": len(entries),
        "present": present,
        "missing": missing,
        "natives_linux_jars": native_jars,
        "native_so_entries": native_so_count,
    }


def linux_classpath(manifest, libraries_dir, client_jar):
    """The full `-cp` argument: pinned client jar first, then Linux jars."""
    libraries_dir = Path(libraries_dir)
    jars = [str(Path(client_jar))]
    for _name, rel in linux_library_entries(manifest):
        path = libraries_dir / rel
        if not path.is_file():
            raise CaptureError(f"classpath jar missing: {path}")
        jars.append(str(path))
    return os.pathsep.join(jars)


def extract_natives(manifest, libraries_dir, dest):
    """Extract every LWJGL `.so` from the natives-linux jars into `dest`."""
    libraries_dir = Path(libraries_dir)
    dest = Path(dest)
    dest.mkdir(parents=True, exist_ok=True)
    count = 0
    for _name, rel in linux_library_entries(manifest):
        if not rel.endswith("-natives-linux.jar"):
            continue
        with zipfile.ZipFile(libraries_dir / rel) as archive:
            for info in archive.infolist():
                if not info.filename.endswith(".so"):
                    continue
                target = dest / Path(info.filename).name
                target.write_bytes(archive.read(info))
                count += 1
    if count == 0:
        raise CaptureError("no LWJGL native .so entries found in natives-linux jars")
    return count


def check_assets_index(manifest, assets_dir):
    """The assets index file must exist and hash to the manifest's pin."""
    assets_dir = Path(assets_dir)
    index_id = manifest.get("assetIndex", {}).get("id", ASSET_INDEX_ID)
    expected = manifest.get("assetIndex", {}).get("sha1")
    path = assets_dir / "indexes" / f"{index_id}.json"
    if not path.is_file():
        return {"ok": False, "path": str(path), "id": index_id,
                "detail": "assets index missing"}
    actual = sha1_file(path)
    return {
        "ok": expected is None or actual == expected,
        "path": str(path),
        "id": index_id,
        "sha1": actual,
        "expected_sha1": expected,
    }


# --- inspect-install --------------------------------------------------------


def inspect_install(java=None, client_jar=None, version_json=None,
                    libraries_dir=None, assets_dir=None, home=None):
    """The full offline readiness report. `ready` is the fail-closed AND."""
    home = home or _home()
    checks = {}
    checks["java"] = find_java(java)
    jar = select_client_jar(client_jar, home)
    checks["client_jar"] = jar
    version = find_version_json(version_json, home)
    checks["version_json"] = version
    libs_dir = find_libraries_dir(libraries_dir, home)
    checks["libraries_dir"] = libs_dir
    assets = find_assets_dir(assets_dir, home)
    checks["assets_dir"] = assets
    manifest = None
    if version["ok"]:
        try:
            manifest = load_version_json(version["path"])
            checks["version_json"]["client_sha1_matches_pin"] = True
        except CaptureError as error:
            checks["version_json"]["ok"] = False
            checks["version_json"]["detail"] = str(error)
    if manifest is not None and libs_dir["ok"]:
        checks["libraries"] = check_libraries(manifest, libs_dir["path"])
    else:
        checks["libraries"] = {"ok": False, "detail": "needs version json + libraries dir"}
    if manifest is not None and assets["ok"]:
        checks["assets_index"] = check_assets_index(manifest, assets["path"])
    else:
        checks["assets_index"] = {"ok": False, "detail": "needs version json + assets dir"}
    xvfb = shutil.which("Xvfb")
    checks["xvfb"] = {
        "ok": xvfb is not None,
        "path": xvfb,
        "detail": "Xvfb found" if xvfb else "Xvfb missing from PATH",
    }
    xdotool = shutil.which("xdotool")
    checks["xdotool"] = {
        "ok": xdotool is not None,
        "path": xdotool,
        "optional": True,
        "detail": ("F2 screenshot path available" if xdotool else
                   "F2 unavailable; the pure-Python X11 root capture is used"),
    }
    # The dedicated server is only needed by --capture-gallery-scenes, and a
    # clean-room checkout carries no game data at all, so it is reported here
    # (and pinned there) without gating the client-capture readiness below.
    server_jar = select_server_jar(None, home)
    checks["server_jar"] = dict(server_jar, optional=True)
    ready = all(
        checks[key]["ok"] for key in ("java", "client_jar", "version_json",
                                       "libraries", "assets_index", "xvfb")
    )
    return {
        "schema": INSPECT_SCHEMA,
        "version": VANILLA_VERSION,
        "ready": ready,
        "checks": checks,
    }


# --- deterministic options.txt ----------------------------------------------


def generate_options_text(width=DEFAULT_WIDTH, height=DEFAULT_HEIGHT,
                          gui_scale=DEFAULT_GUI_SCALE, fov=DEFAULT_FOV,
                          gamma=0.5, render_distance=DEFAULT_RENDER_DISTANCE,
                          graphics_mode=1,
                          fov_effect_scale=DEFAULT_FOV_EFFECT_SCALE,
                          panorama_scroll_speed=0.0):
    """The pinned Vanilla 1.21.1 options.txt for a capture gameDir.

    Fixed key order and fixed values make the text — and its SHA-256 — a
    deterministic function of the parameters, matching the Megu gallery:
    the scene extent, GUI scale 1 (what `compute_gui_scale` resolves to at
    these extents), FOV 70 (`Camera::default`) with `fovEffectScale:0.0` so
    no spectator/movement/effect modifier can stretch the projection,
    gamma 0.5 (Megu `gamma_pct = 100`), render distance 12 (the server's
    `view-distance`), Fancy graphics with ambient occlusion and clouds, and
    vsync, focus pause, view bobbing and entity shadows off — Megu's Vanilla
    preset models none of those camera/world couplings.
    """
    lines = [
        "version:3955",
        f"overrideWidth:{int(width)}",
        f"overrideHeight:{int(height)}",
        f"guiScale:{int(gui_scale)}",
        f"fov:{int(round(fov))}",
        f"fovEffectScale:{float(fov_effect_scale)}",
        f"gamma:{float(gamma)}",
        f"renderDistance:{int(render_distance)}",
        f"graphicsMode:{int(graphics_mode)}",
        "ao:true",
        'clouds:"true"',
        "bobView:false",
        "autoJump:false",
        "entityShadows:false",
        f"panoramaScrollSpeed:{float(panorama_scroll_speed)}",
        "enableVsync:false",
        "pauseOnLostFocus:false",
        "narrator:0",
        "onboardAccessibility:false",
        "tutorialStep:none",
        "skipMultiplayerWarning:true",
        "joinedFirstServer:true",
        "lang:en_us",
    ]
    return "\n".join(lines) + "\n"


def options_sha256(text):
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


# --- the demo section, generated ---------------------------------------------


DEMO_SECTION_SIZE = 16

# The demo section's seven content roles: exactly the `DemoBlockRole` set
# `build_demo_scene_with` builds (`client-gpu/src/lib.rs:1363-1420`). The loops
# below are fixture code; the ids they emit are checked against the extracted
# block registry before a single command is generated, so a renamed or absent
# id fails closed instead of silently building a different world.
DEMO_BLOCK_IDS = {
    "grass": "minecraft:grass_block",
    "dirt": "minecraft:dirt",
    "stone": "minecraft:stone",
    "log": "minecraft:oak_log",
    "leaves": "minecraft:oak_leaves",
    "glass": "minecraft:glass",
    "water": "minecraft:water",
}

# A collision-only block: the survival HUD scene needs a standable surface in
# the gallery camera column, and a barrier contributes no pixels of its own.
DEMO_SUPPORT_BLOCK_ID = "minecraft:barrier"


def demo_column_height(x, z):
    """`h = 6 + ((x*7 + z*11 + x*z) % 5)` — `build_demo_scene_with` (lib.rs:1662)."""
    return 6 + ((x * 7 + z * 11 + x * z) % 5)


def demo_section_blocks():
    """Every non-air demo cell as `(x, y, z, role)`, in builder order.

    These are the same loops `build_demo_scene_with` runs, so the generated
    world, the Megu fixture and the reference frame cannot drift apart
    (alignment spec §3, "Reproduction rule"). Later loops overwrite earlier
    ones exactly as the fixture's `Section::set` does: the glass panes are the
    only overwriter, and they replace the grass cell at `(5, 9, 9)` where
    `demo_column_height(5, 9)` is 10.
    """
    blocks = {}

    def put(x, y, z, role):
        blocks[(x, y, z)] = role

    for x in range(DEMO_SECTION_SIZE):
        for z in range(DEMO_SECTION_SIZE):
            height = demo_column_height(x, z)
            for y in range(height):
                if y + 1 == height:
                    put(x, y, z, "grass")
                elif y + 3 >= height:
                    put(x, y, z, "dirt")
                else:
                    put(x, y, z, "stone")
    # Water pool in the low corner, from the column top up to `y = 8`.
    for x in range(1, 4):
        for z in range(1, 4):
            height = demo_column_height(x, z)
            for y in range(height, 8):
                put(x, y, z, "water")
    # A small tree: log column at (12, 9..11, 12), leaf cube around it.
    for y in range(9, 12):
        put(12, y, 12, "log")
    for x in range(10, 15):
        for y in range(11, 14):
            for z in range(10, 15):
                if (x, y, z) != (12, 11, 12) and (x, y, z) != (12, 12, 12):
                    put(x, y, z, "leaves")
    # Stained-glass panes at (5, 9, 6..10).
    for z in range(6, 11):
        put(5, 9, z, "glass")
    return tuple((x, y, z, role) for (x, y, z), role in blocks.items())


def demo_setblock_commands(blocks=None):
    """`setblock` commands for the whole demo section, generated from the loops.

    RCON takes commands without the leading slash (the server strips one), and
    every cell is emitted exactly once, so a re-run of the build is idempotent
    instead of depending on application order.
    """
    blocks = demo_section_blocks() if blocks is None else blocks
    return tuple(
        f"setblock {x} {y} {z} {DEMO_BLOCK_IDS[role]}" for x, y, z, role in blocks
    )


def demo_expected_cells(blocks=None):
    """Every cell of the 16-cube, filled ones by block id and the rest by air.

    The section is one chunk, so a full `execute if block` sweep proves the
    server world is exactly the fixture's — not a sample of it.
    """
    blocks = demo_section_blocks() if blocks is None else blocks
    expected = {
        (x, y, z): DEMO_BLOCK_IDS[role] for x, y, z, role in blocks
    }
    complete = {}
    for y in range(DEMO_SECTION_SIZE):
        for x in range(DEMO_SECTION_SIZE):
            for z in range(DEMO_SECTION_SIZE):
                complete[(x, y, z)] = expected.get((x, y, z), "minecraft:air")
    return complete


def demo_flow_guard_cells(blocks=None):
    """Air cells a source block can flow into, derived from the same loops.

    `setblock` schedules a fluid tick for every source it places, and vanilla
    fluid ticks are *scheduled*, not random, so `randomTickSpeed 0` does not
    stop `FlowingFluid` from spreading a source into an adjacent air cell. The
    fixture's pool is a static mesh, so this is the one place where a built
    world can differ from it; the cells are derived here so the capture reports
    the divergence instead of pretending the world matches.
    """
    blocks = demo_section_blocks() if blocks is None else blocks
    occupied = {(x, y, z) for x, y, z, _role in blocks}
    guards = set()
    for x, y, z, role in blocks:
        if role != "water":
            continue
        for offset in ((1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (0, -1, 0)):
            cell = (x + offset[0], y + offset[1], z + offset[2])
            if cell not in occupied:
                guards.add(cell)
    return tuple(sorted(guards))


def registry_block_names(path=BLOCK_STATES_ASSET,
                         expected_jar_sha1=SERVER_JAR_SHA1):
    """Block ids of the extracted registry artifact, pinned to the server jar.

    `assets/block_states_1211.json` is generated from the same 1.21.1 build the
    capture boots (`jar_sha1`); a registry from any other build cannot validate
    the ids a command will use, so it is rejected rather than trusted.
    """
    path = Path(path)
    if not path.is_file():
        raise CaptureError(
            f"{path}: block registry asset missing; the demo ids cannot be "
            "validated against extracted data"
        )
    try:
        document = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise CaptureError(f"{path}: unreadable block registry: {error}") from error
    digest = document.get("jar_sha1")
    if digest != expected_jar_sha1:
        raise CaptureError(
            f"{path}: registry was extracted from jar {digest!r}, not the pinned "
            f"server jar {expected_jar_sha1!r}"
        )
    names = set()
    for entry in document.get("blocks") or ():
        if isinstance(entry, (list, tuple)) and entry:
            name = entry[0]
        elif isinstance(entry, dict):
            name = entry.get("name")
        else:
            name = entry
        if isinstance(name, str):
            names.add(name)
    if not names:
        raise CaptureError(f"{path}: block registry lists no block ids")
    return names


def verify_demo_block_ids(names=None, path=BLOCK_STATES_ASSET):
    """Every demo/support id must exist in the extracted registry."""
    names = registry_block_names(path) if names is None else set(names)
    wanted = sorted(set(DEMO_BLOCK_IDS.values()) | {DEMO_SUPPORT_BLOCK_ID})
    missing = [block_id for block_id in wanted if block_id not in names]
    if missing:
        raise CaptureError(
            "demo block ids absent from the extracted block registry: "
            + ", ".join(missing)
        )
    return wanted


# --- Megu -> vanilla camera transform ----------------------------------------


def normalize_yaw_degrees(value):
    """Wrap a yaw into `(-180, 180]`, the range vanilla prints back."""
    wrapped = math.fmod(float(value), 360.0)
    if wrapped > 180.0:
        wrapped -= 360.0
    elif wrapped <= -180.0:
        wrapped += 360.0
    return wrapped


def vanilla_pose(eye, yaw_deg, pitch_deg):
    """Megu eye pose -> the vanilla `/tp` feet position and rotation.

    Alignment spec §4, verified in the live wiring: Megu yaw 0 looks `-Z` and
    vanilla yaw 0 looks `+Z`, so `vanilla_yaw = megu_yaw + 180` (`window.rs`
    :13029); Megu pitch is positive-up while vanilla `xRot` is positive-down,
    so `vanilla_pitch = -megu_pitch` (`:13030`); `/tp` positions the feet, so
    `feet_y = eye_y - 1.62`.
    """
    if len(eye) != 3:
        raise CaptureError(f"camera eye position needs three components, got {eye!r}")
    pitch = float(pitch_deg)
    if not -90.0 <= pitch <= 90.0:
        raise CaptureError(f"camera pitch {pitch} deg is outside +/-90")
    return {
        "feet": [float(eye[0]), float(eye[1]) - EYE_HEIGHT, float(eye[2])],
        "yaw_deg": normalize_yaw_degrees(float(yaw_deg) + 180.0),
        "pitch_deg": -pitch,
    }


def tp_command(player, feet, yaw_deg, pitch_deg):
    """The `/tp` line for a pose, in the vanilla command's own coordinate space."""
    x, y, z = feet
    return f"tp {player} {x:.3f} {y:.3f} {z:.3f} {yaw_deg:.3f} {pitch_deg:.3f}"


def hash_json(value):
    """SHA-256 of a canonical JSON rendering: the digest of a data record."""
    text = json.dumps(value, sort_keys=True, separators=(",", ":"))
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


# --- gallery scene spec -------------------------------------------------------

# `05_vanilla_jar_sun.png` eye height. The Megu cloud deck is one absolute
# plane at `y = 192.33` (`world_env_pass.rs:50`), and from `y = 15` a 75 deg
# upward ray meets it at 47.5 blocks — in front of the 100-block celestial
# plane — so the "sun" frame is mostly deck texels. Alignment spec §6.5
# (option 1) moves both cameras above the deck, which turns the frame into a
# clean sun-billboard claim without a renderer change.
CLOUD_DECK_EYE_Y = 200.0


@dataclasses.dataclass(frozen=True)
class GalleryScene:
    """One pinned capture: extent, camera, clock, gamemode and HUD state."""

    name: str
    width: int
    height: int
    eye: tuple
    megu_yaw_deg: float
    megu_pitch_deg: float
    world_time_ticks: int
    gamemode: str
    hud_visible: bool
    tick_freeze: bool
    support: bool
    settle_seconds: float = SETTLE_SECONDS

    def pose(self):
        return vanilla_pose(self.eye, self.megu_yaw_deg, self.megu_pitch_deg)

    def support_cell(self):
        """The collision block under the feet, or None when the pose floats."""
        if not self.support:
            return None
        feet = self.pose()["feet"]
        return [math.floor(feet[0]), math.floor(feet[1]) - 1,
                math.floor(feet[2])]

    def expected_feet(self):
        """The feet position the server must report before a frame is taken.

        A floating pose is fully determined by the transform; a supported pose
        settles onto the support block's top face, which is derived from the
        same feet height rather than written down separately.
        """
        feet = list(self.pose()["feet"])
        cell = self.support_cell()
        if cell is not None:
            feet[1] = float(cell[1] + 1)
        return feet

    def options_text(self):
        return generate_options_text(width=self.width, height=self.height)

    @property
    def game_dir_name(self):
        """The client game directory a scene of this extent runs in."""
        return f"gameDir-{self.width}x{self.height}"

    def spec(self):
        """The deterministic scene record a comparison may fail a pair on."""
        pose = self.pose()
        return {
            "schema": SCENE_SPEC_SCHEMA,
            "scene": self.name,
            "width": self.width,
            "height": self.height,
            "fov_deg": DEFAULT_FOV,
            "fov_effect_scale": DEFAULT_FOV_EFFECT_SCALE,
            "gui_scale": DEFAULT_GUI_SCALE,
            "render_distance_chunks": DEFAULT_RENDER_DISTANCE,
            "megu_pose": {
                "eye": [float(value) for value in self.eye],
                "yaw_deg": float(self.megu_yaw_deg),
                "pitch_deg": float(self.megu_pitch_deg),
            },
            "vanilla_pose": {
                "feet": pose["feet"],
                "rotation": [pose["yaw_deg"], pose["pitch_deg"]],
                "eye_height": EYE_HEIGHT,
            },
            "world_time_ticks": int(self.world_time_ticks),
            "gamemode": self.gamemode,
            "hud_visible": bool(self.hud_visible),
            "tick_freeze": bool(self.tick_freeze),
            "support_cell": self.support_cell(),
            "options_sha256": options_sha256(self.options_text()),
        }

    def spec_sha256(self):
        return hash_json(self.spec())


# The anchor set, in capture order, at the poses of alignment spec §1.4-§1.5
# transformed by §4. `02_*` and `05_*` are one client group (160x90); `01_*`
# is the other (320x180) because the extents differ.
GALLERY_SCENES = (
    GalleryScene(
        name="01_vanilla_hud.png",
        width=320,
        height=180,
        # Same camera as `01_vanilla_gui` (visual_parity_gallery_tests.rs:1039).
        eye=(8.0, 16.0, 26.0),
        megu_yaw_deg=0.0,
        megu_pitch_deg=-12.0,
        world_time_ticks=6000,
        gamemode="survival",
        hud_visible=True,
        # A survival player cannot hold a mid-air pose: the client keeps
        # applying gravity even with ticks frozen (alignment spec §6.6), so the
        # scene stands on a generated collision block. That also rules out
        # `/tick freeze`, which stops the server applying the movement packets
        # the pose readback is read from.
        tick_freeze=False,
        support=True,
        settle_seconds=4.0,
    ),
    GalleryScene(
        name="02_vanilla_day.png",
        width=160,
        height=90,
        eye=(8.0, 15.0, 26.0),
        megu_yaw_deg=0.0,
        megu_pitch_deg=-16.0,
        world_time_ticks=6000,
        gamemode="spectator",
        hud_visible=False,
        tick_freeze=True,
        support=False,
    ),
    GalleryScene(
        name="02_vanilla_night.png",
        width=160,
        height=90,
        eye=(8.0, 15.0, 26.0),
        megu_yaw_deg=0.0,
        megu_pitch_deg=-16.0,
        world_time_ticks=18000,
        gamemode="spectator",
        hud_visible=False,
        tick_freeze=True,
        support=False,
    ),
    GalleryScene(
        name="05_vanilla_jar_sun.png",
        width=160,
        height=90,
        eye=(8.0, CLOUD_DECK_EYE_Y, 26.0),
        megu_yaw_deg=0.0,
        megu_pitch_deg=75.0,
        world_time_ticks=6000,
        gamemode="spectator",
        hud_visible=False,
        tick_freeze=True,
        support=False,
    ),
)


def select_gallery_scenes(names=None):
    """The requested scenes in capture order, or every anchor."""
    if not names:
        return GALLERY_SCENES
    known = {scene.name: scene for scene in GALLERY_SCENES}
    unknown = [name for name in names if name not in known]
    if unknown:
        raise CaptureError(
            f"unknown scene(s) {', '.join(unknown)}; known scenes: "
            + ", ".join(sorted(known))
        )
    return tuple(known[name] for name in names)


def group_scenes_by_extent(scenes):
    """Scenes in extent groups: one client launch per window size."""
    groups = {}
    for scene in scenes:
        groups.setdefault((scene.width, scene.height), []).append(scene)
    return tuple(tuple(group) for group in groups.values())


# --- Source RCON client (stdlib sockets only) ---------------------------------

# Vanilla's command-error feedback. The server is launched with
# `-Duser.language=en -Duser.country=US`, so this text is pinned; a command that
# produced an error must never be read as success.
COMMAND_ERROR_MARKERS = (
    "Unknown or incomplete command",
    "Incorrect argument for command",
    "<--[HERE]",
    "No player was found",
)


class RconClient:
    """A Source RCON client: length-prefixed frames over TCP.

    Frame layout is `int32 length | int32 request_id | int32 type | payload |
    \\0\\0`, where `length` counts everything after itself. Types used here are
    `3 = LOGIN`, `2 = COMMAND` and the server's `0 = RESPONSE_VALUE`,
    `2 = AUTH_RESPONSE`; a rejected login answers with request id -1. The
    dedicated server answers one command with one response frame, so a command
    reads one frame and skips any response carrying another request id.

    Every failure is a `CaptureError`: no response, a short frame, an
    oversized frame, a rejected password or a closed connection.
    """

    def __init__(self, host, port, password, timeout=RCON_TIMEOUT_SECONDS):
        self.host = str(host)
        self.port = int(port)
        self._password = str(password)
        self.timeout = float(timeout)
        self._socket = None
        self._request_id = 0

    # -- framing ----------------------------------------------------------

    def _next_request_id(self):
        self._request_id += 1
        return self._request_id

    def _send_frame(self, kind, body):
        if self._socket is None:
            raise CaptureError("rcon: not connected")
        payload = body.encode("utf-8")
        request_id = self._next_request_id()
        frame = struct.pack("<ii", request_id, kind) + payload + b"\x00\x00"
        if len(frame) > RCON_MAX_PACKET_BYTES:
            raise CaptureError(
                f"rcon: frame of {len(frame)} bytes exceeds "
                f"{RCON_MAX_PACKET_BYTES}"
            )
        self._socket.sendall(struct.pack("<i", len(frame)) + frame)
        return request_id

    def _read_exact(self, count):
        data = b""
        while len(data) < count:
            chunk = self._socket.recv(count - len(data))
            if not chunk:
                raise CaptureError(
                    f"rcon: server closed the connection after {len(data)} of "
                    f"{count} expected bytes"
                )
            data += chunk
        return data

    def _read_frame(self):
        length = struct.unpack("<i", self._read_exact(4))[0]
        if length < 10 or length > RCON_MAX_PACKET_BYTES:
            raise CaptureError(f"rcon: nonsensical frame length {length}")
        body = self._read_exact(length)
        request_id, kind = struct.unpack_from("<ii", body, 0)
        payload = body[8:]
        if payload.endswith(b"\x00\x00"):
            payload = payload[:-2]
        return request_id, kind, payload.decode("utf-8", errors="replace")

    # -- session ----------------------------------------------------------

    def connect(self, login_timeout=RCON_TIMEOUT_SECONDS):
        """Open the socket and log in; fail closed if either step cannot."""
        self.close()
        try:
            self._socket = socket.create_connection(
                (self.host, self.port), timeout=float(login_timeout)
            )
        except OSError as error:
            raise CaptureError(
                f"rcon: cannot reach {self.host}:{self.port}: {error}"
            ) from error
        self._socket.settimeout(self.timeout)
        try:
            self.login()
        except CaptureError:
            # A rejected password must not leave the socket open: the server
            # would keep the half-authenticated connection until it times out.
            self.close()
            raise
        return self

    def login(self):
        """Authenticate; a rejected password is a hard failure, not a retry."""
        request_id = self._send_frame(RCON_SERVERDATA_AUTH, self._password)
        for _attempt in range(8):
            reply_id, kind, _payload = self._read_frame()
            if reply_id == -1:
                raise CaptureError("rcon: password rejected by the server")
            # The login ack is the auth-response type; a leading empty
            # response-value frame (which the protocol permits) is skipped.
            if kind == RCON_SERVERDATA_AUTH_RESPONSE and reply_id == request_id:
                return True
        raise CaptureError("rcon: no auth response for the login frame")

    def command(self, command_text):
        """Run one command and return its response text."""
        text = command_text.strip().removeprefix("/")
        if not text:
            raise CaptureError("rcon: refusing to send an empty command")
        request_id = self._send_frame(RCON_SERVERDATA_EXECCOMMAND, text)
        for _attempt in range(8):
            reply_id, kind, payload = self._read_frame()
            if kind == RCON_SERVERDATA_RESPONSE_VALUE and reply_id == request_id:
                return payload
        raise CaptureError(f"rcon: no response for command {text!r}")

    def expect_ok(self, command_text):
        """Run one command, failing closed on vanilla command-error feedback."""
        response = self.command(command_text)
        marker = next(
            (mark for mark in COMMAND_ERROR_MARKERS if mark in response), None
        )
        if marker is not None:
            raise CaptureError(
                f"rcon: command {command_text!r} failed ({marker}): "
                f"{response.strip()}"
            )
        return response

    def run(self, commands):
        return [self.expect_ok(command) for command in commands]

    def close(self):
        sock, self._socket = self._socket, None
        if sock is not None:
            try:
                sock.close()
            except OSError:
                pass

    def __enter__(self):
        return self.connect()

    def __exit__(self, *_exception):
        self.close()
        return False


# --- server readback parsers --------------------------------------------------


def parse_number_list(text):
    """The floats of the last `[...]` group in `data get` output.

    A player's NBT numbers come back suffixed by type (`8.0d`, `180.0f`); the
    suffixes are stripped, everything else must parse or the readback fails.
    """
    groups = re.findall(r"\[([^\[\]]*)\]", text)
    if not groups:
        raise CaptureError(f"no numeric list in server response {text.strip()!r}")
    items = [item.strip() for item in groups[-1].split(",") if item.strip()]
    values = []
    for item in items:
        normalized = item.rstrip("dDfFsSlLbB")
        try:
            values.append(float(normalized))
        except ValueError as error:
            raise CaptureError(
                f"non-numeric list item {item!r} in server response "
                f"{text.strip()!r}"
            ) from error
    if not values:
        raise CaptureError(f"empty numeric list in server response {text.strip()!r}")
    return values


def parse_last_int(text):
    """The last integer in a server response (`time query`/`list` style)."""
    matches = re.findall(r"-?\d+", text)
    if not matches:
        raise CaptureError(f"no integer in server response {text.strip()!r}")
    return int(matches[-1])


def parse_quoted(text):
    """The first double-quoted token of a server response."""
    match = re.search(r'"([^"]*)"', text)
    if not match:
        raise CaptureError(f"no quoted value in server response {text.strip()!r}")
    return match.group(1)


def parse_tested(text):
    """`execute if` verdict: True for "Test passed", else a hard failure."""
    verdict = text.strip()
    if verdict == "Test passed":
        return True
    if verdict == "Test failed":
        return False
    raise CaptureError(f"unexpected `execute if` verdict {verdict!r}")


# --- dedicated server provisioning -------------------------------------------


def pick_free_port(exclude=()):
    """A currently free loopback TCP port, never one already in `exclude`."""
    excluded = set(exclude)
    for _attempt in range(64):
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as probe:
            probe.bind(("127.0.0.1", 0))
            port = probe.getsockname()[1]
        if port not in excluded:
            return port
    raise CaptureError("could not find a free TCP port in 64 attempts")


def generate_rcon_password():
    """A fresh RCON password; only its SHA-256 ever reaches an artifact."""
    return hashlib.sha256(os.urandom(32)).hexdigest()[:32]


def generate_server_properties(server_port, rcon_port, rcon_password,
                               level_name="cf5scene",
                               view_distance=DEFAULT_RENDER_DISTANCE,
                               simulation_distance=DEFAULT_RENDER_DISTANCE):
    """The pinned server.properties for a scene capture.

    `level-type=minecraft:flat` with empty `layers` is a void superflat: the demo
    section is the only content. `biome=minecraft:plains` is what makes both
    engines resolve the same `(120,167,255)` sky and `(192,216,255)` fog, and
    `view-distance` is the client's fog input. `online-mode=false` keeps the
    capture offline, and `max-players=1` makes a stale connection fail loudly
    instead of silently sharing the server.
    """
    lines = [
        "level-name=" + level_name,
        "level-seed=0",
        "level-type=minecraft\\:flat",
        'generator-settings={"layers":[],"biome":"minecraft:plains",'
        + '"structure_overrides":[]}',
        "gamemode=spectator",
        "difficulty=peaceful",
        "spawn-protection=0",
        f"view-distance={int(view_distance)}",
        f"simulation-distance={int(simulation_distance)}",
        "online-mode=false",
        "allow-flight=true",
        "allow-nether=false",
        "pvp=false",
        "max-players=1",
        "enable-rcon=true",
        f"rcon.port={int(rcon_port)}",
        f"rcon.password={rcon_password}",
        f"server-port={int(server_port)}",
        "sync-chunk-writes=true",
        "enforce-secure-profile=false",
        "enable-command-block=false",
    ]
    return "\n".join(lines) + "\n"


def prepare_server_dir(directory, server_port, rcon_port, rcon_password,
                       level_name="cf5scene"):
    """Create the fresh server game directory: eula, properties, nothing else."""
    directory = Path(directory)
    if directory.exists() and any(directory.iterdir()):
        raise CaptureError(
            f"{directory}: refusing to prepare a non-empty server directory "
            "(a stale world would be captured as new evidence)"
        )
    directory.mkdir(parents=True, exist_ok=True)
    (directory / "eula.txt").write_text("eula=true\n", encoding="utf-8")
    properties = generate_server_properties(
        server_port, rcon_port, rcon_password, level_name=level_name
    )
    (directory / "server.properties").write_text(properties, encoding="utf-8")
    return {
        "dir": str(directory),
        "properties_sha256": hashlib.sha256(
            properties.encode("utf-8")
        ).hexdigest(),
        "server_port": int(server_port),
        "rcon_port": int(rcon_port),
        "level_name": level_name,
    }


def server_argv(java, server_jar, memory="1G"):
    """The dedicated server command line: offline, English, bounded heap."""
    return [
        str(java),
        "-Xms256M",
        f"-Xmx{memory}",
        # Pins command-feedback language: `expect_ok` and the readback parsers
        # read the server's own English strings, so a localized server must not
        # silently change what they mean.
        "-Duser.language=en",
        "-Duser.country=US",
        "-jar",
        str(server_jar),
        "nogui",
    ]


def boot_server(java, server_jar, server_dir, log_path, memory="1G",
                timeout=SERVER_BOOT_TIMEOUT_SECONDS):
    """Start the dedicated server and wait for its `Done (...)` line."""
    log_path = Path(log_path)
    log_path.parent.mkdir(parents=True, exist_ok=True)
    argv = server_argv(java, server_jar, memory)
    with open(log_path, "wb") as log_handle:
        proc = subprocess.Popen(
            argv, cwd=str(server_dir), stdout=log_handle,
            stderr=subprocess.STDOUT,
        )
    try:
        wait_for_log_markers(log_path, (SERVER_DONE_RE,), timeout=timeout,
                             proc=proc)
    except CaptureError:
        _terminate(proc, "minecraft-server")
        raise
    return proc


# --- scene commands -----------------------------------------------------------

# The gamerules a scene capture pins (alignment spec §5.3): no clock, no
# weather, no mobs, no random ticks, no fire, no spawners of any kind, no
# announcement or message that could land in the frame.
SCENE_GAMERULES = (
    ("doDaylightCycle", "false"),
    ("doWeatherCycle", "false"),
    ("doMobSpawning", "false"),
    ("randomTickSpeed", "0"),
    ("doFireTick", "false"),
    ("mobGriefing", "false"),
    ("doInsomnia", "false"),
    ("doPatrolSpawning", "false"),
    ("doTraderSpawning", "false"),
    ("announceAdvancements", "false"),
    ("showDeathMessages", "false"),
    ("doImmediateRespawn", "true"),
)

SCENE_WEATHER_COMMAND = "weather clear 1000000"
# The demo section is one chunk: x,z 0..15 is section chunk (0, 0).
DEMO_SECTION_CHUNK = (0, 0)
SCENE_BIOME = "minecraft:plains"
SCENE_DIMENSION = "minecraft:overworld"


def scene_setup_commands():
    """The server-side prefix every scene capture starts from.

    No entity sweep: `kill @e[type=!player]` fails when there is nothing to
    kill, and an empty void superflat with `doMobSpawning false` starts empty.
    The section chunk is force-loaded so the build, the readback and the
    client's view never depend on where the player happens to be.
    """
    return tuple(f"gamerule {name} {value}" for name, value in SCENE_GAMERULES) + (
        SCENE_WEATHER_COMMAND,
        f"forceload add {DEMO_SECTION_SIZE * DEMO_SECTION_CHUNK[0]} "
        f"{DEMO_SECTION_SIZE * DEMO_SECTION_CHUNK[1]}",
    )


def scene_gamerules():
    """The gamerule record a sidecar pins (names -> values)."""
    return {name: value for name, value in SCENE_GAMERULES}


# --- pixel plumbing: raw BGRA / XWD -> RGBA -> PNG (stdlib only) -------------


def bgra_to_rgba(raw, width, height):
    """Raw X11 ZPixmap BGRA bytes -> tight RGBA (alpha forced opaque)."""
    if len(raw) < width * height * 4:
        raise CaptureError(
            f"raw BGRA buffer is {len(raw)} bytes, needs {width * height * 4}"
        )
    out = bytearray(width * height * 4)
    for i in range(0, width * height * 4, 4):
        out[i] = raw[i + 2]
        out[i + 1] = raw[i + 1]
        out[i + 2] = raw[i]
        out[i + 3] = 255
    return bytes(out)


def _mask_shift(mask):
    shift = 0
    while mask and not (mask & 1):
        mask >>= 1
        shift += 1
    return shift, mask


def _mask_to_8(value, mask):
    if not mask:
        return 0
    shift, top = _mask_shift(mask)
    bits = top.bit_length()
    scaled = (value & mask) >> shift
    if bits >= 8:
        return (scaled >> (bits - 8)) & 0xFF
    return (scaled * 255) // ((1 << bits) - 1)


def xwd_to_rgba(data):
    """Decode an X11 `xwd` dump (ZPixmap, 24/32 bpp) into `(w, h, rgba)`.

    The header byte order is auto-detected (xwd writes it in the writer's
    byte order); pixel byte order comes from the header's `byte_order`.
    """
    if len(data) < 100:
        raise CaptureError("XWD data shorter than its 100-byte header")
    header = None
    for endian in ("<", ">"):
        fields = struct.unpack_from(endian + "25I", data, 0)
        if fields[1] == 7 and 100 <= fields[0] <= len(data) and fields[11] in (24, 32):
            header = (endian,) + fields
            break
    if header is None:
        raise CaptureError("not an XWD v7 ZPixmap dump (bad magic/header)")
    (endian, header_size, _version, pixmap_format, _depth, width, height,
     _xoffset, byte_order, _bitmap_unit, _bit_order, _bitmap_pad, bpp,
     _bytes_per_line, _visual_class, red_mask, green_mask, blue_mask,
     *_rest) = header
    if pixmap_format != 2:
        raise CaptureError(f"XWD pixmap_format {pixmap_format} is not ZPixmap")
    if bpp not in (24, 32):
        raise CaptureError(f"XWD bits_per_pixel {bpp} unsupported (want 24/32)")
    if width <= 0 or height <= 0:
        raise CaptureError("XWD dimensions must be nonzero")
    pixel_order = "little" if byte_order == 0 else "big"
    step = bpp // 8
    pixels = data[header_size:]
    need = width * height * step
    if len(pixels) < need:
        raise CaptureError(
            f"XWD pixel data truncated: {len(pixels)} bytes, needs {need}"
        )
    out = bytearray(width * height * 4)
    for i in range(width * height):
        raw = pixels[i * step:(i + 1) * step]
        value = int.from_bytes(raw.ljust(4, b"\x00")[:4], pixel_order)
        at = i * 4
        out[at] = _mask_to_8(value, red_mask)
        out[at + 1] = _mask_to_8(value, green_mask)
        out[at + 2] = _mask_to_8(value, blue_mask)
        out[at + 3] = 255
    return width, height, bytes(out)


def frame_health_failures(name, width, height, rgba):
    """Scene-independent shape checks: a blank or blown-out frame is not a render.

    Same thresholds as `pixel_parity` so a frame the vanilla client produced
    is held to the same health bar as a Megu frame before any comparison.
    """
    failures = []
    pixels = width * height
    if len(rgba) != pixels * 4:
        return [f"{name}: rgba length {len(rgba)} != {pixels * 4}"]
    non_opaque = sum(1 for i in range(3, len(rgba), 4) if rgba[i] != 255)
    if non_opaque:
        failures.append(f"{name}: {non_opaque} non-opaque pixels (capture broken)")
    counts = {}
    whiteout = 0
    for i in range(0, len(rgba), 4):
        rgb = rgba[i:i + 3]
        counts[rgb] = counts.get(rgb, 0) + 1
        if (rgba[i] >= parity.WHITEOUT_LEVEL
                and rgba[i + 1] >= parity.WHITEOUT_LEVEL
                and rgba[i + 2] >= parity.WHITEOUT_LEVEL):
            whiteout += 1
    if len(counts) < parity.MIN_DISTINCT_RGB:
        failures.append(
            f"{name}: only {len(counts)} distinct colours "
            f"(< {parity.MIN_DISTINCT_RGB}) — blank frame"
        )
    if counts:
        dominant = max(counts.values()) / pixels
        if dominant > parity.MAX_FLAT_FRACTION:
            failures.append(
                f"{name}: {dominant:.3f} of pixels share one colour "
                f"(> {parity.MAX_FLAT_FRACTION}) — flat frame"
            )
    if whiteout / pixels > parity.MAX_WHITEOUT_FRACTION:
        failures.append(f"{name}: white-out ({whiteout} blown-out pixels)")
    return failures


# --- minimal pure-Python X11 root-window capture -----------------------------


def _x11_socket_path(number):
    # Xorg/Xvfb always creates Unix domain sockets under the fixed X11 namespace,
    # independent of TMPDIR scratch storage.
    return Path("/", "tmp", ".X11-unix", f"X{number}")


def _x11_lock_path(number):
    return Path("/", "tmp", f".X{number}-lock")


def _x11_connect(display):
    number = display.lstrip(":").split(".")[0]
    path = _x11_socket_path(number)
    if not path.exists():
        raise CaptureError(f"X11 socket {path} for display {display} does not exist")
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(15.0)
    sock.connect(str(path))
    return sock, int(number)


def _x11_read_exact(sock, count):
    data = b""
    while len(data) < count:
        chunk = sock.recv(count - len(data))
        if not chunk:
            raise CaptureError("X11 server closed the connection mid-reply")
        data += chunk
    return data


def x11_root_rgba(display, width, height):
    """Capture the root window via raw X11 (GetImage, ZPixmap) -> RGBA.

    Stdlib only: setup handshake, root + TrueColor visual masks from the
    screen, one GetImage request. Used when `xdotool` is unavailable; F2 ->
    `screenshots/` is the primary path.
    """
    sock, _number = _x11_connect(display)
    try:
        request = struct.pack("<BBHHHH", ord("l"), 0, 11, 0, 0, 0)
        sock.sendall(request)
        status = _x11_read_exact(sock, 8)
        if status[0] != 1:
            raise CaptureError(f"X11 setup refused (status {status[0]})")
        length = struct.unpack_from("<H", status, 6)[0]
        body = _x11_read_exact(sock, length * 4)
        vendor_len = struct.unpack_from("<H", body, 16)[0]
        screens = body[20]
        formats = body[21]
        image_byte_order = body[22]
        at = 32 + ((vendor_len + 3) & ~3) + formats * 8
        if screens < 1:
            raise CaptureError("X11 setup reported no screens")
        screen = body[at:]
        root = struct.unpack_from("<I", screen, 0)[0]
        root_visual = struct.unpack_from("<I", screen, 32)[0]
        root_depth = screen[38]
        depth_count = screen[39]
        masks = None
        at += 40
        for _ in range(depth_count):
            depth = struct.unpack_from("<I", body, at)[0] & 0xFF
            nvisuals = struct.unpack_from("<I", body, at + 4)[0]
            at += 8
            for _ in range(nvisuals):
                visual_id, _class, _bpr, _entries, rmask, gmask, bmask = struct.unpack_from(
                    "<IBBBIII", body, at
                )
                if visual_id == root_visual and depth == root_depth:
                    masks = (rmask, gmask, bmask)
                at += 24
        if masks is None:
            raise CaptureError("could not find the root visual's RGB masks")
        red_mask, green_mask, blue_mask = masks
        # GetImage: opcode 73, format ZPixmap(2), root drawable, full plane
        # mask. opcode(1) format(1) length(2) drawable(4) x(2) y(2) w(2) h(2)
        # plane-mask(4) = 20 bytes = 5 units of 4.
        request = struct.pack("<BBHHIHHHHI", 73, 2, 0, 5, root, 0, 0,
                              width, height, 0xFFFFFFFF)
        sock.sendall(request)
        reply_head = _x11_read_exact(sock, 8)
        reply_length = struct.unpack_from("<I", reply_head, 4)[0]
        reply = reply_head + _x11_read_exact(sock, reply_length * 4)
        if reply[0] != 1:
            raise CaptureError(f"X11 GetImage failed (status {reply[0]})")
        depth = reply[8]
        pixels = reply[32:]
        step = 4 if depth >= 24 else 3
        if len(pixels) < width * height * step:
            raise CaptureError("X11 GetImage returned truncated pixels")
        out = bytearray(width * height * 4)
        order = "little" if image_byte_order == 0 else "big"
        for i in range(width * height):
            raw = pixels[i * step:(i + 1) * step].ljust(4, b"\x00")[:4]
            value = int.from_bytes(raw, order)
            at = i * 4
            out[at] = _mask_to_8(value, red_mask)
            out[at + 1] = _mask_to_8(value, green_mask)
            out[at + 2] = _mask_to_8(value, blue_mask)
            out[at + 3] = 255
        return width, height, bytes(out)
    finally:
        sock.close()


# --- latest.log GL parsing ----------------------------------------------------


_GL_PATTERNS = (
    # crash-report style: "GL info: <vendor>, <renderer>, <version>"
    re.compile(r"GL info:\s*(?P<vendor>[^,]+),\s*(?P<renderer>[^,]+),\s*(?P<version>.+?)\s*$",
               re.M),
    re.compile(r"(?:OpenGL|GL)\s+renderer(?:\s+string)?:?\s*(?P<renderer>.+?)\s*$", re.M | re.I),
    re.compile(r"OpenGL:\s*(?P<renderer>.+?)\s*$", re.M),
)
_GL_VENDOR_RE = re.compile(r"(?:OpenGL|GL)\s+vendor(?:\s+string)?:?\s*(?P<vendor>.+?)\s*$", re.M | re.I)
_GL_VERSION_RE = re.compile(r"(?:OpenGL|GL)\s+version(?:\s+string)?:?\s*(?P<version>.+?)\s*$", re.M | re.I)


def probe_display_gl_info(env):
    """Query the active Xvfb display's OpenGL renderer via `glxinfo -B`.

    Vanilla 1.21.1's `latest.log` only prints `Backend library: LWJGL ...` on a
    clean startup (GL strings appear in crash reports only), so querying the
    same `DISPLAY` + Mesa env that the client runs under names the real adapter.
    """
    glxinfo = shutil.which("glxinfo")
    if not glxinfo:
        return None
    try:
        completed = subprocess.run(
            [glxinfo, "-B"],
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            errors="replace",
            timeout=10,
            check=False,
        )
    except (OSError, subprocess.SubprocessError):
        return None
    return parse_gl_info(completed.stdout)


def parse_gl_info(log_text):
    """Extract GL renderer/vendor/version from a latest.log, or None.

    A capture with no GL line in its log fails closed upstream: the sidecar
    must name the adapter that produced the pixels.
    """
    renderer = vendor = version = None
    for pattern in _GL_PATTERNS:
        match = pattern.search(log_text)
        if match:
            renderer = match.group("renderer")
            if "vendor" in match.groupdict():
                vendor = match.group("vendor")
            if "version" in match.groupdict():
                version = match.group("version")
            break
    if vendor is None:
        match = _GL_VENDOR_RE.search(log_text)
        if match:
            vendor = match.group("vendor")
    if renderer is None:
        return None
    return {
        "gl_renderer": renderer,
        "gl_vendor": vendor or "unknown",
        "gl_version": version,
    }


def software_renderer_marker(renderer):
    """The software-rasteriser marker `renderer` carries, or None."""
    folded = (renderer or "").casefold()
    return next((mark for mark in SOFTWARE_RENDERER_MARKERS if mark in folded), None)


def wait_for_log_markers(log_path, markers, timeout=READY_TIMEOUT_SECONDS,
                         poll=0.5, proc=None):
    """Block until every marker appears in `log_path`; fail closed on timeout.

    `proc` is an optional process whose exit is itself a failure: a server or
    client that died before printing its readiness line never becomes ready,
    however long the wall clock is.
    """
    log_path = Path(log_path)
    deadline = time.monotonic() + timeout
    pending = list(markers)
    while time.monotonic() < deadline:
        try:
            text = log_path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            text = ""
        pending = [
            marker for marker in pending
            if not (marker.search(text) if hasattr(marker, "search")
                    else marker in text)
        ]
        if not pending:
            return True
        # A non-zero exit is a crash: fail now. A zero exit may be the 1.21.1
        # server bundler handing its log to a re-launched main, so keep waiting
        # for the marker rather than mistaking a hand-off for a death.
        if proc is not None and proc.poll() not in (None, 0):
            tail = text.strip().splitlines()[-6:]
            raise CaptureError(
                f"{log_path}: process exited with code {proc.returncode} before "
                f"its readiness markers "
                f"({', '.join(getattr(m, 'pattern', m) for m in pending)}); "
                f"tail: {' | '.join(tail) if tail else '<empty log>'}"
            )
        time.sleep(poll)
    raise CaptureError(
        f"{log_path}: readiness markers not seen within {timeout:.0f}s "
        f"(still missing: {', '.join(getattr(m, 'pattern', m) for m in pending)})"
    )


def count_marker_occurrences(log_path, marker):
    """How many times `marker` (substring or regex) appears in `log_path`."""
    try:
        text = Path(log_path).read_text(encoding="utf-8", errors="replace")
    except OSError:
        return 0
    if hasattr(marker, "findall"):
        return len(marker.findall(text))
    return text.count(marker)


def wait_for_marker_count(log_path, marker, at_least, timeout, poll=0.5,
                          proc=None):
    """Block until `marker` appears at least `at_least` times; fail closed."""
    log_path = Path(log_path)
    deadline = time.monotonic() + timeout
    count = count_marker_occurrences(log_path, marker)
    while time.monotonic() < deadline:
        count = count_marker_occurrences(log_path, marker)
        if count >= at_least:
            return count
        if proc is not None and proc.poll() is not None:
            raise CaptureError(
                f"{log_path}: process exited with code {proc.returncode} while "
                f"waiting for {at_least} occurrence(s) of "
                f"{getattr(marker, 'pattern', marker)!r} (saw {count})"
            )
        time.sleep(poll)
    raise CaptureError(
        f"{log_path}: {getattr(marker, 'pattern', marker)!r} appeared {count} "
        f"time(s) within {timeout:.0f}s, expected at least {at_least}"
    )


# --- vanilla-client frame sidecar ---------------------------------------------


def write_vanilla_frame(out_dir, scene, width, height, rgba, *, mode,
                        client_jar, options_text, gl_info, software_renderer,
                        extra=None):
    """Write `<scene>.png` plus its `megu-vanilla-client-frame/1` sidecar."""
    out_dir = Path(out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    if len(rgba) != width * height * 4:
        raise CaptureError("rgba length does not match dimensions")
    png = parity.encode_png_rgba(width, height, rgba)
    (out_dir / scene).write_bytes(png)
    meta = {
        "schema": FRAME_SCHEMA,
        "scene": scene,
        "mode": mode,
        "width": width,
        "height": height,
        "client_jar_sha1": sha1_file(client_jar),
        "client_jar_sha256": sha256_file(client_jar),
        "gl_renderer": gl_info["gl_renderer"],
        "gl_vendor": gl_info["gl_vendor"],
        "gl_version": gl_info.get("gl_version"),
        "options_sha256": options_sha256(options_text),
        "rgba_sha256": hashlib.sha256(rgba).hexdigest(),
        "software_renderer": software_renderer,
    }
    if extra:
        meta.update(extra)
    sidecar = out_dir / (Path(scene).stem + parity.META_SUFFIX)
    sidecar.write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")
    return meta


def vanilla_frame_names(directory):
    """PNG frame names in a vanilla corpus, refusing a missing sidecar."""
    directory = Path(directory)
    if not directory.is_dir():
        raise parity.FrameError(f"{directory}: not a frame directory")
    names = sorted(path.name for path in directory.glob("*.png") if path.is_file())
    if not names:
        raise parity.FrameError(f"{directory}: contains no *.png frames")
    for name in names:
        sidecar = directory / (Path(name).stem + parity.META_SUFFIX)
        if not sidecar.is_file():
            raise parity.FrameError(
                f"{directory / name}: missing vanilla provenance sidecar "
                f"{sidecar.name}; pixels without provenance are not evidence"
            )
    return names


def verify_gallery_scene_state(meta_path, meta):
    """A gallery frame must carry its full scene block, pinned to both jars.

    A cross-engine pair is comparable only if the scene that produced the
    vanilla pixels (pose, clock, dimension, biome, gamerules, render distance,
    tick state) is recorded and pinned to the same builds, so an incomplete or
    unpinned block is stale provenance rather than partial evidence.
    """
    state = meta.get("scene_state")
    if not isinstance(state, dict):
        raise parity.FrameError(
            f"{meta_path}: gallery frame has no scene_state block"
        )
    missing = [key for key in GALLERY_SCENE_STATE_FIELDS if key not in state]
    if missing:
        raise parity.FrameError(
            f"{meta_path}: scene_state is missing {', '.join(missing)}"
        )
    if state["schema"] != SCENE_SPEC_SCHEMA:
        raise parity.FrameError(
            f"{meta_path}: stale scene_state schema {state['schema']!r} "
            f"(want {SCENE_SPEC_SCHEMA!r})"
        )
    if state["server_jar_sha1"] != SERVER_JAR_SHA1:
        raise parity.FrameError(
            f"{meta_path}: server_jar_sha1 {state['server_jar_sha1']!r} is not "
            f"the pinned 1.21.1 server {SERVER_JAR_SHA1!r}"
        )
    if state["scene_spec_sha256"] != meta.get("scene_spec_sha256"):
        raise parity.FrameError(
            f"{meta_path}: scene_state and the frame disagree on "
            "scene_spec_sha256"
        )
    for key in ("world_time_ticks", "daytime", "gametime"):
        if not isinstance(state[key], int) or isinstance(state[key], bool):
            raise parity.FrameError(f"{meta_path}: scene_state.{key} must be an int")
    if not isinstance(state["tick_frozen"], bool):
        raise parity.FrameError(
            f"{meta_path}: scene_state.tick_frozen must be a boolean"
        )
    pose = meta.get("camera_pose")
    if not isinstance(pose, dict):
        raise parity.FrameError(
            f"{meta_path}: gallery frame has no camera_pose object"
        )
    for key in ("feet", "rotation", "measured_feet", "measured_rotation"):
        if not isinstance(pose.get(key), list) or len(pose[key]) < 2:
            raise parity.FrameError(
                f"{meta_path}: camera_pose.{key} must be a position/rotation list"
            )
    if min(state["daytime"], state["gametime"]) < 0:
        raise parity.FrameError(f"{meta_path}: negative scene clock")
    if state["world_time_ticks"] % 24000 != state["daytime"] % 24000:
        raise parity.FrameError(
            f"{meta_path}: the frame records daytime {state['daytime']} but its "
            f"scene clock is {state['world_time_ticks']}"
        )
    return state


def load_vanilla_frame(directory, name):
    """Load one vanilla-client frame, failing closed on any stale metadata."""
    directory = Path(directory)
    png_path = directory / name
    meta_path = directory / (Path(name).stem + parity.META_SUFFIX)
    if not png_path.is_file():
        raise parity.FrameError(f"{png_path}: frame is missing")
    if not meta_path.is_file():
        raise parity.FrameError(f"{png_path}: missing provenance sidecar {meta_path.name}")
    try:
        meta = json.loads(meta_path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise parity.FrameError(f"{meta_path}: unreadable metadata: {error}") from error
    if not isinstance(meta, dict):
        raise parity.FrameError(f"{meta_path}: metadata is not a JSON object")
    missing = [key for key in VANILLA_REQUIRED_META if key not in meta]
    if missing:
        raise parity.FrameError(f"{meta_path}: metadata is missing {', '.join(missing)}")
    if meta["schema"] != FRAME_SCHEMA:
        raise parity.FrameError(
            f"{meta_path}: stale metadata schema {meta['schema']!r} (want {FRAME_SCHEMA!r})"
        )
    if meta["scene"] != name:
        raise parity.FrameError(
            f"{meta_path}: metadata describes scene {meta['scene']!r}, not {name!r}"
        )
    if meta["client_jar_sha1"] != CLIENT_JAR_SHA1:
        raise parity.FrameError(
            f"{meta_path}: client_jar_sha1 {meta['client_jar_sha1']!r} is not the "
            f"pinned 1.21.1 client {CLIENT_JAR_SHA1!r}"
        )
    for key in ("width", "height"):
        if not isinstance(meta[key], int) or isinstance(meta[key], bool):
            raise parity.FrameError(f"{meta_path}: {key} must be an integer")
    if not isinstance(meta["software_renderer"], bool):
        raise parity.FrameError(f"{meta_path}: software_renderer must be a boolean")
    if meta.get("mode") == "gallery":
        verify_gallery_scene_state(meta_path, meta)
    try:
        width, height, rgba = parity.decode_png_rgba(png_path.read_bytes())
    except OSError as error:
        raise parity.FrameError(f"{png_path}: unreadable frame: {error}") from error
    if (width, height) != (meta["width"], meta["height"]):
        raise parity.FrameError(
            f"{png_path}: {width}x{height} does not match its metadata "
            f"{meta['width']}x{meta['height']}"
        )
    digest = hashlib.sha256(rgba).hexdigest()
    if digest != meta["rgba_sha256"]:
        raise parity.FrameError(
            f"{meta_path}: stale metadata; sidecar digest does not describe these pixels"
        )
    return parity.Frame(name, width, height, rgba, meta)


# --- cross-engine pixel metrics -------------------------------------------------


def _luma(r, g, b):
    return 0.2126 * r + 0.7152 * g + 0.0722 * b


def compare_frames_rgba(name, width, height, rgba_a, rgba_b, tolerance=2):
    """Structural metrics between a Megu frame and a vanilla-client frame.

    `rgba_a` is the Megu gallery side, `rgba_b` the vanilla corpus side.
    Identical pixels give MAE 0 on every channel and PSNR ``inf`` (JSON
    serialises that as ``Infinity``; Python consumers read it back as
    ``math.inf``).
    """
    pixels = width * height
    if len(rgba_a) != pixels * 4 or len(rgba_b) != pixels * 4:
        raise CaptureError(f"{name}: rgba length does not match {width}x{height}")
    sum_abs = [0.0, 0.0, 0.0, 0.0]
    sum_sq = [0.0, 0.0, 0.0, 0.0]
    within = 0
    max_delta = 0
    luma_a = 0.0
    luma_b = 0.0
    for i in range(0, pixels * 4, 4):
        deltas = (
            abs(rgba_a[i] - rgba_b[i]),
            abs(rgba_a[i + 1] - rgba_b[i + 1]),
            abs(rgba_a[i + 2] - rgba_b[i + 2]),
            abs(rgba_a[i + 3] - rgba_b[i + 3]),
        )
        for channel in range(4):
            sum_abs[channel] += deltas[channel]
            sum_sq[channel] += deltas[channel] * deltas[channel]
        worst = max(deltas[:3])
        if worst > max_delta:
            max_delta = worst
        if worst <= tolerance:
            within += 1
        luma_a += _luma(rgba_a[i], rgba_a[i + 1], rgba_a[i + 2])
        luma_b += _luma(rgba_b[i], rgba_b[i + 1], rgba_b[i + 2])
    mae = {channel: sum_abs[c] / pixels for c, channel in enumerate("rgba")}
    rmse = {channel: math.sqrt(sum_sq[c] / pixels) for c, channel in enumerate("rgba")}
    mse_rgb = (sum_sq[0] + sum_sq[1] + sum_sq[2]) / (3 * pixels)
    psnr = math.inf if mse_rgb == 0.0 else 10.0 * math.log10(255.0 * 255.0 / mse_rgb)
    return {
        "frame": name,
        "width": width,
        "height": height,
        "pixels": pixels,
        "mae": mae,
        "rmse": rmse,
        "psnr": psnr,
        "max_channel_delta": max_delta,
        "within_tolerance_percent": 100.0 * within / pixels,
        "tolerance": tolerance,
        "mean_luminance_delta": (luma_b - luma_a) / pixels,
    }


# --- headless capture -----------------------------------------------------------


def pick_free_display(start=99, span=50):
    """A display number with no X lock file and no live socket."""
    for number in range(start, start + span):
        if _x11_lock_path(number).exists():
            continue
        if _x11_socket_path(number).exists():
            continue
        return number
    raise CaptureError(f"no free X display in :{start}..:{start + span - 1}")


def start_xvfb(display, width, height):
    """Start Xvfb; fail closed if the socket never appears."""
    argv = [
        "Xvfb", f":{display}", "-screen", "0", f"{width}x{height}x24",
        "-nolisten", "tcp",
    ]
    proc = subprocess.Popen(
        argv, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
    )
    socket_path = _x11_socket_path(display)
    deadline = time.monotonic() + 15.0
    while time.monotonic() < deadline:
        if socket_path.exists():
            return proc
        if proc.poll() is not None:
            raise CaptureError(f"Xvfb exited immediately with code {proc.returncode}")
        time.sleep(0.1)
    proc.terminate()
    raise CaptureError("Xvfb did not create its socket within 15s")


def build_client_argv(java, classpath, natives_dir, game_dir, assets_dir,
                      asset_index, width, height, quick_play=None):
    """The offline vanilla 1.21.1 client command line."""
    argv = [
        str(java),
        f"-Djava.library.path={natives_dir}",
        "-cp", classpath,
        MAIN_CLASS,
        "--username", OFFLINE_USERNAME,
        "--version", VANILLA_VERSION,
        "--gameDir", str(game_dir),
        "--assetsDir", str(assets_dir),
        "--assetIndex", str(asset_index),
        "--uuid", OFFLINE_UUID,
        "--accessToken", OFFLINE_ACCESS_TOKEN,
        "--userType", "legacy",
        "--versionType", VERSION_TYPE,
        "--width", str(width),
        "--height", str(height),
    ]
    if quick_play:
        argv.extend(quick_play)
    return argv


def _terminate(proc, name, timeout=10):
    if proc is None or proc.poll() is not None:
        return
    proc.terminate()
    try:
        proc.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=10)


def capture_frame_png(game_dir, display, width, height, xdotool,
                      timeout=SCREENSHOT_TIMEOUT_SECONDS):
    """One PNG frame: F2 -> screenshots/ when xdotool exists, else X11 root."""
    if xdotool:
        screenshots = Path(game_dir) / "screenshots"
        before = set(screenshots.glob("*.png")) if screenshots.is_dir() else set()
        env = dict(os.environ)
        env["DISPLAY"] = f":{display}"
        try:
            subprocess.run([xdotool, "key", "F2"], env=env, check=False,
                           capture_output=True, timeout=15)
        except (OSError, subprocess.TimeoutExpired) as error:
            raise CaptureError(f"xdotool F2 failed: {error}") from error
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if screenshots.is_dir():
                fresh = [p for p in screenshots.glob("*.png") if p not in before]
                if fresh:
                    newest = max(fresh, key=lambda p: p.stat().st_mtime)
                    data = newest.read_bytes()
                    if data.startswith(b"\x89PNG\r\n\x1a\n") and data.endswith(b"IEND\xaeB`\x82"):
                        return data
            time.sleep(0.25)
        raise CaptureError(
            f"F2 produced no new screenshot in {screenshots} within {timeout:.0f}s"
        )
    _w, _h, rgba = x11_root_rgba(f":{display}", width, height)
    return parity.encode_png_rgba(width, height, rgba)


def run_capture(mode, out_dir, *, scene, width, height, java=None,
                client_jar=None, version_json=None, libraries_dir=None,
                assets_dir=None, world_dir=None, server_addr=None,
                ready_timeout=READY_TIMEOUT_SECONDS):
    """Launch the real client headless, capture one frame, write provenance.

    Fail-closed end to end: any missing install piece, log-readiness timeout,
    GL-line absence, process crash, or blank/white-out frame raises
    CaptureError and both processes are terminated.
    """
    report = inspect_install(java, client_jar, version_json, libraries_dir,
                             assets_dir)
    if not report["ready"]:
        raise CaptureError(
            "install not ready: "
            + "; ".join(
                f"{key}: {check.get('detail', 'not ok')}"
                for key, check in report["checks"].items() if not check["ok"]
            )
        )
    checks = report["checks"]
    manifest = load_version_json(checks["version_json"]["path"])
    client_jar_path = Path(checks["client_jar"]["path"])
    assets_path = Path(checks["assets_dir"]["path"])
    libs_path = Path(checks["libraries_dir"]["path"])

    out_dir = Path(out_dir)
    if out_dir.exists() and any(out_dir.iterdir()):
        raise CaptureError(
            f"{out_dir}: refusing to capture into a non-empty directory "
            "(stale frames would be verified as new evidence)"
        )
    out_dir.mkdir(parents=True, exist_ok=True)
    game_dir = out_dir / "gameDir"
    game_dir.mkdir()
    options_text = generate_options_text(width=width, height=height)
    (game_dir / "options.txt").write_text(options_text, encoding="utf-8")

    natives_dir = out_dir / "natives"
    native_count = extract_natives(manifest, libs_path, natives_dir)
    classpath = linux_classpath(manifest, libs_path, client_jar_path)

    quick_play = None
    extra = {}
    if mode == "world":
        if server_addr:
            quick_play = ["--quickPlayMultiplayer", server_addr]
            extra["server"] = server_addr
        elif world_dir:
            world_dir = Path(world_dir).resolve()
            if not world_dir.is_dir():
                raise CaptureError(f"{world_dir}: world directory missing")
            saves = game_dir / "saves"
            saves.mkdir()
            link = saves / world_dir.name
            if not link.exists():
                os.symlink(world_dir, link)
            quick_play = ["--quickPlaySingleplayer", world_dir.name]
            extra["world"] = str(world_dir)
        else:
            raise CaptureError("--capture-world needs --world-dir or --server-addr")

    display = pick_free_display()
    xvfb = None
    client = None
    try:
        xvfb = start_xvfb(display, width, height)
        env = dict(os.environ)
        env["DISPLAY"] = f":{display}"
        argv = build_client_argv(
            checks["java"]["path"], classpath, natives_dir, game_dir, assets_path,
            manifest.get("assetIndex", {}).get("id", ASSET_INDEX_ID),
            width, height, quick_play,
        )
        client_log = out_dir / "client-console.log"
        with open(client_log, "wb") as log_handle:
            client = subprocess.Popen(argv, cwd=str(game_dir), env=env,
                                      stdout=log_handle, stderr=subprocess.STDOUT)
        log_path = game_dir / "logs" / "latest.log"
        markers = WORLD_READY_MARKERS if mode == "world" else TITLE_READY_MARKERS
        wait_for_log_markers(log_path, markers, timeout=ready_timeout)
        time.sleep(SETTLE_SECONDS)
        if client.poll() is not None:
            raise CaptureError(
                f"client exited with code {client.returncode} before capture; "
                f"see {client_log} and {log_path}"
            )
        log_text = log_path.read_text(encoding="utf-8", errors="replace")
        gl_info = parse_gl_info(log_text) or probe_display_gl_info(env)
        if gl_info is None:
            raise CaptureError(
                f"{log_path}: no OpenGL renderer line; the capture cannot name "
                "the adapter that produced the pixels"
            )
        marker = software_renderer_marker(gl_info["gl_renderer"])
        png = capture_frame_png(game_dir, display, width, height,
                                checks["xdotool"]["path"])
        frame_w, frame_h, rgba = parity.decode_png_rgba(png)
        if (frame_w, frame_h) != (width, height):
            raise CaptureError(
                f"captured frame is {frame_w}x{frame_h}, expected {width}x{height}"
            )
        failures = frame_health_failures(scene, frame_w, frame_h, rgba)
        if failures:
            raise CaptureError("; ".join(failures))
        extra.update({
            "software_renderer_marker": marker,
            "natives_extracted": native_count,
        })
        meta = write_vanilla_frame(
            out_dir, scene, frame_w, frame_h, rgba, mode=mode,
            client_jar=client_jar_path, options_text=options_text,
            gl_info=gl_info, software_renderer=marker is not None, extra=extra,
        )
        return {
            "schema": CAPTURE_SCHEMA,
            "mode": mode,
            "scene": scene,
            "frame": str(out_dir / scene),
            "meta": str(out_dir / (Path(scene).stem + parity.META_SUFFIX)),
            "width": frame_w,
            "height": frame_h,
            "gl_renderer": gl_info["gl_renderer"],
            "gl_vendor": gl_info["gl_vendor"],
            "software_renderer": meta["software_renderer"],
            "client_jar_sha1": meta["client_jar_sha1"],
            "options_sha256": meta["options_sha256"],
            "rgba_sha256": meta["rgba_sha256"],
        }
    finally:
        _terminate(client, "minecraft")
        _terminate(xvfb, "xvfb")


# --- gallery scene capture ---------------------------------------------------

# The dedicated server's own join line for the offline username. Counting
# these is how a new client session is detected: no client-side timing, no
# sleep long enough to hope the join happened.
PLAYER_JOINED_RE = re.compile(rf"{OFFLINE_USERNAME} joined the game")
ONLINE_PLAYERS_RE = re.compile(r"There are (\d+) of a max")
CHAT_CLEAR_SHORTCUT = "F3+d"
HUD_TOGGLE_KEY = "F1"
WINDOW_NAME = "Minecraft"


def parse_online_players(text):
    """The online-player count from `/list`; fail closed on unknown feedback."""
    match = ONLINE_PLAYERS_RE.search(text)
    if not match:
        raise CaptureError(f"`list` response has no player count: {text.strip()!r}")
    return int(match.group(1))


def wait_for_player_leave(rcon, timeout=LEAVE_TIMEOUT_SECONDS, poll=0.5):
    """Block until `/list` reports no players online."""
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if parse_online_players(rcon.command("list")) == 0:
            return True
        time.sleep(poll)
    raise CaptureError(
        f"the capture client did not leave the server within {timeout:.0f}s"
    )


def read_server_scene(rcon, player):
    """The facts a frame claims, read back from the server itself."""
    return {
        "pos": parse_number_list(rcon.command(f"data get entity {player} Pos")),
        "rotation": parse_number_list(
            rcon.command(f"data get entity {player} Rotation")
        ),
        "daytime": parse_last_int(rcon.command("time query daytime")),
        "gametime": parse_last_int(rcon.command("time query gametime")),
        "dimension": parse_quoted(
            rcon.command(f"data get entity {player} Dimension")
        ),
    }


def verify_scene_readback(scene, readback, position_tolerance=0.05,
                          rotation_tolerance=0.01):
    """Fail closed unless the server reports the pose and clock we asked for.

    A frame is only evidence if it was taken at the pose and clock the scene
    declares, so a mismatch is a failed capture, never a corrected sidecar.
    """
    expected = scene.expected_feet()
    pose = scene.pose()
    mismatches = []
    if len(readback["pos"]) != 3:
        raise CaptureError(
            f"{scene.name}: position readback has {len(readback['pos'])} "
            "components, expected 3"
        )
    if len(readback["rotation"]) != 2:
        raise CaptureError(
            f"{scene.name}: rotation readback has {len(readback['rotation'])} "
            "components, expected 2"
        )
    for axis, want, got in zip("xyz", expected, readback["pos"]):
        if abs(want - got) > position_tolerance:
            mismatches.append(f"pos.{axis} {got!r} != {want!r}")
    for axis, want, got in zip(
        ("yaw", "pitch"),
        (pose["yaw_deg"], pose["pitch_deg"]),
        readback["rotation"],
    ):
        delta = (
            abs(((got - want + 180.0) % 360.0) - 180.0)
            if axis == "yaw"
            else abs(want - got)
        )
        if delta > rotation_tolerance:
            mismatches.append(f"rotation.{axis} {got!r} != {want!r}")
    if readback["daytime"] % 24000 != int(scene.world_time_ticks) % 24000:
        mismatches.append(
            f"daytime {readback['daytime']} != {scene.world_time_ticks}"
        )
    if readback["dimension"] != SCENE_DIMENSION:
        mismatches.append(
            f"dimension {readback['dimension']!r} != {SCENE_DIMENSION!r}"
        )
    if mismatches:
        raise CaptureError(
            f"{scene.name}: server readback disagrees with the scene: "
            + "; ".join(mismatches)
        )
    return True


def scene_commands(scene, player):
    """The per-scene RCON sequence: pose, clock, gamemode, support, freeze.

    A frozen scene never unfreezes: the world was built with the tick running
    and the client already holds it, so leaving the tick frozen is both what the
    scene declares and what keeps a re-run identical. An unfrozen scene states
    its requirement explicitly, so it can never inherit a freeze from the group
    before it.
    """
    pose = scene.pose()
    commands = []
    if not scene.tick_freeze:
        commands.append("tick unfreeze")
    cell = scene.support_cell()
    if cell is not None:
        commands.append(
            f"setblock {cell[0]} {cell[1]} {cell[2]} {DEMO_SUPPORT_BLOCK_ID}"
        )
    commands.append(f"gamemode {scene.gamemode} {player}")
    commands.append(
        tp_command(player, pose["feet"], pose["yaw_deg"], pose["pitch_deg"])
    )
    commands.append(f"time set {int(scene.world_time_ticks)}")
    if scene.tick_freeze:
        commands.append("tick freeze")
    return tuple(commands)


def build_demo_world(rcon):
    """Build the generated demo section, then prove the world cell by cell.

    Every cell of the section is read back with `execute if block` — the filled
    ones against their generated id and the empty ones against air — so the
    capture cannot proceed on a partly applied build. The fluid guard cells are
    read back separately and reported, not repaired: a source placed next to
    air is transient in a ticking world, and hiding that would be a silent
    approximation.
    """
    blocks = demo_section_blocks()
    commands = demo_setblock_commands(blocks)
    rcon.run(commands)
    verified = 0
    for (x, y, z), block_id in demo_expected_cells(blocks).items():
        verdict = rcon.command(f"execute if block {x} {y} {z} {block_id}")
        if not parse_tested(verdict):
            raise CaptureError(
                f"demo cell [{x}, {y}, {z}] is not {block_id} after the build"
            )
        verified += 1
    flow = []
    for x, y, z in demo_flow_guard_cells(blocks):
        verdict = rcon.command(
            f"execute if block {x} {y} {z} minecraft:air"
        )
        if not parse_tested(verdict):
            flow.append({"cell": [x, y, z], "expected": "minecraft:air"})
    return {
        "schema": "megu-cf5-vanilla-demo-world/1",
        "table": "megu-demo-section/1",
        "cells": len(blocks),
        "commands": len(commands),
        "commands_sha256": hash_json(list(commands)),
        "verified_cells": verified,
        "fluid_flow_cells": flow,
        "fluid_flow": bool(flow),
    }


def focus_client_window(xdotool, display, timeout=60.0, poll=0.25):
    """Give the client's window input focus under a bare Xvfb (no WM)."""
    if not xdotool:
        raise CaptureError(
            "xdotool is required for a scene capture (F1/F2/F3+D and window focus)"
        )
    env = dict(os.environ)
    env["DISPLAY"] = f":{display}"
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            found = subprocess.run(
                [xdotool, "search", "--onlyvisible", "--name", WINDOW_NAME],
                env=env, check=False, capture_output=True, timeout=15,
            )
        except (OSError, subprocess.TimeoutExpired) as error:
            raise CaptureError(f"xdotool window search failed: {error}") from error
        window_ids = found.stdout.decode().split()
        if window_ids:
            try:
                subprocess.run(
                    [xdotool, "windowfocus", "--sync", window_ids[0]],
                    env=env, check=False, capture_output=True, timeout=15,
                )
            except (OSError, subprocess.TimeoutExpired) as error:
                raise CaptureError(
                    f"xdotool windowfocus failed: {error}"
                ) from error
            return window_ids[0]
        time.sleep(poll)
    raise CaptureError(
        f"no {WINDOW_NAME} window appeared on display :{display} within "
        f"{timeout:.0f}s"
    )


def press_keys(xdotool, display, keys):
    """Send one key chord to the focused window; a failed send is fatal."""
    if not xdotool:
        raise CaptureError("xdotool is required to drive the client's HUD/keys")
    env = dict(os.environ)
    env["DISPLAY"] = f":{display}"
    try:
        result = subprocess.run(
            [xdotool, "key", "--clearmodifiers", keys],
            env=env, check=False, capture_output=True, timeout=15,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        raise CaptureError(f"xdotool key {keys} failed: {error}") from error
    if result.returncode != 0:
        raise CaptureError(
            f"xdotool key {keys} exited {result.returncode}: "
            f"{result.stderr.decode(errors='replace').strip()}"
        )


@dataclasses.dataclass
class GalleryContext:
    """Everything one scene capture group shares, already validated."""

    out_dir: Path
    rcon: object
    player: str
    java: str
    client_jar: Path
    assets_dir: Path
    asset_index: str
    natives_dir: Path
    classpath: str
    xdotool: str
    server_jar: dict
    server_port: int
    server_log: Path
    properties_sha256: str
    world: dict
    display: str = ""


def gallery_scene_state(scene, context, readback):
    """The `scene_state` block: every input a frame's pixels depend on."""
    gamerules = scene_gamerules()
    return {
        "schema": SCENE_SPEC_SCHEMA,
        "server_jar_sha1": context.server_jar["sha1"],
        "server_jar_sha256": context.server_jar["sha256"],
        "world_time_ticks": int(scene.world_time_ticks),
        "daytime": int(readback["daytime"]),
        "gametime": int(readback["gametime"]),
        "dimension": readback["dimension"],
        "biome": SCENE_BIOME,
        "gamemode": scene.gamemode,
        "hud_visible": bool(scene.hud_visible),
        "tick_frozen": bool(scene.tick_freeze),
        "render_distance_chunks": DEFAULT_RENDER_DISTANCE,
        "view_distance_chunks": DEFAULT_RENDER_DISTANCE,
        "rain_level": 0.0,
        "thunder_level": 0.0,
        "gamerules": gamerules,
        "gamerules_sha256": hash_json(gamerules),
        "server_properties_sha256": context.properties_sha256,
        "world_build_sha256": context.world["commands_sha256"],
        "world_build_cells": context.world["cells"],
        "world_fluid_flow": bool(context.world.get("fluid_flow")),
        "world_fluid_flow_cells": context.world.get("fluid_flow_cells") or [],
        "scene_spec_sha256": scene.spec_sha256(),
        "fov_deg": DEFAULT_FOV,
        "fov_effect_scale": DEFAULT_FOV_EFFECT_SCALE,
        "gui_scale": DEFAULT_GUI_SCALE,
        "options_sha256": options_sha256(scene.options_text()),
    }


def gallery_camera_pose(scene, readback):
    """The pose record, in both coordinate spaces, plus what was measured."""
    pose = scene.pose()
    settled = scene.expected_feet()
    return {
        "coordinate_space": "vanilla_feet",
        "feet": pose["feet"],
        "rotation": [pose["yaw_deg"], pose["pitch_deg"]],
        "eye": [settled[0], settled[1] + EYE_HEIGHT, settled[2]],
        "eye_height": EYE_HEIGHT,
        "measured_feet": list(readback["pos"]),
        "measured_rotation": list(readback["rotation"]),
        "support_cell": scene.support_cell(),
        "transform": (
            "vanilla_yaw = megu_yaw + 180; vanilla_pitch = -megu_pitch; "
            "feet_y = eye_y - 1.62"
        ),
        "megu": {
            "eye": [float(value) for value in scene.eye],
            "yaw_deg": float(scene.megu_yaw_deg),
            "pitch_deg": float(scene.megu_pitch_deg),
        },
    }


def capture_scene(scene, context, gl_info, hud_hidden):
    """Drive one scene to its frame; returns `(result, hud_hidden)`."""
    rcon = context.rcon
    rcon.run(scene_commands(scene, context.player))
    if scene.hud_visible == hud_hidden:
        press_keys(context.xdotool, context.display, HUD_TOGGLE_KEY)
        hud_hidden = not hud_hidden
    # Vanilla's F3+D clears the chat, so the `/tp` and `/gamemode` echoes of
    # this scene's own commands cannot be baked into a HUD-visible frame.
    press_keys(context.xdotool, context.display, CHAT_CLEAR_SHORTCUT)
    time.sleep(scene.settle_seconds)
    readback = read_server_scene(rcon, context.player)
    verify_scene_readback(scene, readback)
    png = capture_frame_png(
        context.out_dir / scene.game_dir_name, context.display, scene.width,
        scene.height, context.xdotool,
    )
    try:
        frame_w, frame_h, rgba = parity.decode_png_rgba(png)
    except parity.FrameError as error:
        raise CaptureError(f"{scene.name}: unreadable screenshot: {error}") from error
    if (frame_w, frame_h) != (scene.width, scene.height):
        raise CaptureError(
            f"{scene.name}: captured frame is {frame_w}x{frame_h}, expected "
            f"{scene.width}x{scene.height}"
        )
    failures = frame_health_failures(scene.name, frame_w, frame_h, rgba)
    if failures:
        raise CaptureError("; ".join(failures))
    extra = {
        "server_jar_sha1": context.server_jar["sha1"],
        "server_jar_sha256": context.server_jar["sha256"],
        "camera_pose": gallery_camera_pose(scene, readback),
        "world_time_ticks": int(scene.world_time_ticks),
        "gametime": int(readback["gametime"]),
        "dimension": readback["dimension"],
        "biome": SCENE_BIOME,
        "render_distance_chunks": DEFAULT_RENDER_DISTANCE,
        "gamerules_sha256": hash_json(scene_gamerules()),
        "tick_frozen": bool(scene.tick_freeze),
        "scene_spec_sha256": scene.spec_sha256(),
        "scene_spec": scene.spec(),
        "scene_state": gallery_scene_state(scene, context, readback),
        "world_build": {
            "cells": context.world["cells"],
            "commands_sha256": context.world["commands_sha256"],
        },
        "software_renderer_marker": software_renderer_marker(
            gl_info["gl_renderer"]
        ),
    }
    meta = write_vanilla_frame(
        context.out_dir, scene.name, frame_w, frame_h, rgba, mode="gallery",
        client_jar=context.client_jar, options_text=scene.options_text(),
        gl_info=gl_info,
        software_renderer=extra["software_renderer_marker"] is not None,
        extra=extra,
    )
    return {
        "scene": scene.name,
        "frame": str(context.out_dir / scene.name),
        "meta": str(
            context.out_dir / (Path(scene.name).stem + parity.META_SUFFIX)
        ),
        "width": frame_w,
        "height": frame_h,
        "rgba_sha256": meta["rgba_sha256"],
        "options_sha256": meta["options_sha256"],
        "scene_spec_sha256": meta["scene_spec_sha256"],
        "measured_pose": readback["pos"],
        "measured_rotation": readback["rotation"],
        "daytime": readback["daytime"],
        "gametime": readback["gametime"],
        "hud_visible": scene.hud_visible,
        "tick_frozen": scene.tick_freeze,
        "software_renderer": meta["software_renderer"],
    }, hud_hidden


def validate_toast_wait(seconds):
    """The toast settle wait as a float, refusing a frame-corrupting value.

    A negative wait would capture the toast it exists to clear, so it is a
    fail-closed input error rather than a clamped zero; NaN is refused for the
    same reason (it compares false against every bound).
    """
    seconds = float(seconds)
    if not seconds >= 0.0:
        raise CaptureError(
            f"toast settle wait must be a non-negative number of seconds, "
            f"got {seconds!r}"
        )
    return seconds


def settle_client_toasts(seconds):
    """Wait out Vanilla's client system toasts: once per client session.

    Called after the client window has focus and before this session's first
    `capture_scene`, because `SystemToast.UNSECURE_SERVER_WARNING` is up from
    the moment the join completes and `F1` does not hide it.
    """
    seconds = validate_toast_wait(seconds)
    if seconds > 0.0:
        time.sleep(seconds)


def run_extent_group(group, context, ready_timeout=READY_TIMEOUT_SECONDS,
                     toast_settle_seconds=TOAST_SETTLE_SECONDS):
    """One client launch for every scene that shares this window size."""
    width, height = group[0].width, group[0].height
    game_dir = context.out_dir / f"gameDir-{width}x{height}"
    game_dir.mkdir()
    options_text = group[0].options_text()
    (game_dir / "options.txt").write_text(options_text, encoding="utf-8")
    display = pick_free_display()
    xvfb = start_xvfb(display, width, height)
    client = None
    joiner = dataclasses.replace(context, display=display)
    failed = False
    try:
        env = dict(os.environ)
        env["DISPLAY"] = f":{display}"
        joined_before = count_marker_occurrences(
            context.server_log, PLAYER_JOINED_RE
        )
        argv = build_client_argv(
            context.java, context.classpath, context.natives_dir, game_dir,
            context.assets_dir, context.asset_index, width, height,
            ["--quickPlayMultiplayer", f"127.0.0.1:{context.server_port}"],
        )
        client_log = context.out_dir / f"client-{width}x{height}.log"
        with open(client_log, "wb") as log_handle:
            client = subprocess.Popen(
                argv, cwd=str(game_dir), env=env, stdout=log_handle,
                stderr=subprocess.STDOUT,
            )
        client_latest = game_dir / "logs" / "latest.log"
        wait_for_log_markers(client_latest, TITLE_READY_MARKERS,
                             timeout=ready_timeout, proc=client)
        wait_for_marker_count(
            context.server_log, PLAYER_JOINED_RE, joined_before + 1,
            JOIN_TIMEOUT_SECONDS, proc=client,
        )
        gl_info = parse_gl_info(
            client_latest.read_text(encoding="utf-8", errors="replace")
        ) or probe_display_gl_info(env)
        if gl_info is None:
            raise CaptureError(
                f"{client_latest}: no OpenGL renderer line; the capture cannot "
                "name the adapter that produced the pixels"
            )
        focus_client_window(context.xdotool, display)
        # Once per client join, never per scene: the toast is a session event,
        # so later scenes in this group inherit the cleared screen.
        settle_client_toasts(toast_settle_seconds)
        results = []
        hud_hidden = False
        for scene in group:
            result, hud_hidden = capture_scene(scene, joiner, gl_info, hud_hidden)
            results.append(result)
        return results
    except BaseException:
        failed = True
        raise
    finally:
        _terminate(client, "minecraft-client")
        _terminate(xvfb, "xvfb")
        # The server must release the client's slot before the next group can
        # join (`max-players=1`); a lingering session is fatal, not cosmetic.
        if not failed:
            wait_for_player_leave(context.rcon)


def run_gallery_capture(out_dir, *, server_jar=None, scenes=None, java=None,
                        client_jar=None, version_json=None, libraries_dir=None,
                        assets_dir=None, server_port=None, rcon_port=None,
                        rcon_password=None, memory="1G",
                        ready_timeout=READY_TIMEOUT_SECONDS,
                        toast_wait=TOAST_SETTLE_SECONDS):
    """Boot the pinned server, drive the real client, capture every scene.

    Fail-closed end to end: the server jar pin, the block registry pin, the
    client install, every RCON command, every readback and every frame are
    checked before the next step runs, and all three processes (server, client,
    Xvfb) are torn down on any path out.

    `toast_wait` is the per-client-session wait that clears Vanilla's
    `UNSECURE_SERVER_WARNING` system toast (`TOAST_SETTLE_SECONDS`); it is
    validated before the server boots and recorded in the gallery metadata.
    """
    toast_wait = validate_toast_wait(toast_wait)
    selected = select_gallery_scenes(scenes)
    jar = select_server_jar(server_jar)
    if not jar["ok"]:
        raise CaptureError(jar.get("detail") or "no pinned 1.21.1 server jar")
    verify_demo_block_ids()
    install = inspect_install(java, client_jar, version_json, libraries_dir,
                              assets_dir)
    if not install["ready"]:
        raise CaptureError(
            "install not ready: "
            + "; ".join(
                f"{key}: {check.get('detail', 'not ok')}"
                for key, check in install["checks"].items() if not check["ok"]
            )
        )
    checks = install["checks"]
    if not checks["xdotool"]["ok"]:
        raise CaptureError(
            "a scene capture needs xdotool: F1 hides the HUD, F3+D clears the "
            "chat and F2 writes the frame, and Xvfb has no window manager to "
            "focus the client without it"
        )
    manifest = load_version_json(checks["version_json"]["path"])
    out_dir = Path(out_dir)
    if out_dir.exists() and any(out_dir.iterdir()):
        raise CaptureError(
            f"{out_dir}: refusing to capture into a non-empty directory "
            "(stale frames would be verified as new evidence)"
        )
    out_dir.mkdir(parents=True, exist_ok=True)

    server_port = int(server_port or pick_free_port())
    rcon_port = int(rcon_port or pick_free_port((server_port,)))
    rcon_password = rcon_password or generate_rcon_password()
    server_dir = out_dir / "server"
    properties = prepare_server_dir(server_dir, server_port, rcon_port,
                                    rcon_password)
    natives_dir = out_dir / "natives"
    native_count = extract_natives(
        manifest, checks["libraries_dir"]["path"], natives_dir
    )
    classpath = linux_classpath(
        manifest, checks["libraries_dir"]["path"], checks["client_jar"]["path"]
    )
    server_log = out_dir / "server-console.log"
    server = boot_server(checks["java"]["path"], jar["path"], server_dir,
                         server_log, memory=memory)
    frames = []
    world = None
    try:
        with RconClient("127.0.0.1", rcon_port, rcon_password) as rcon:
            rcon.run(scene_setup_commands())
            world = build_demo_world(rcon)
            context = GalleryContext(
                out_dir=out_dir,
                rcon=rcon,
                player=OFFLINE_USERNAME,
                java=checks["java"]["path"],
                client_jar=Path(checks["client_jar"]["path"]),
                assets_dir=Path(checks["assets_dir"]["path"]),
                asset_index=manifest.get("assetIndex", {}).get(
                    "id", ASSET_INDEX_ID
                ),
                natives_dir=natives_dir,
                classpath=classpath,
                xdotool=checks["xdotool"]["path"],
                server_jar=jar,
                server_port=server_port,
                server_log=server_log,
                properties_sha256=properties["properties_sha256"],
                world=world,
            )
            for group in group_scenes_by_extent(selected):
                frames.extend(
                    run_extent_group(group, context, ready_timeout,
                                     toast_settle_seconds=toast_wait)
                )
            rcon.command("stop")
    finally:
        _terminate(server, "minecraft-server", timeout=SERVER_STOP_TIMEOUT_SECONDS)

    summary = {
        "schema": GALLERY_SCHEMA,
        "mode": "gallery-scenes",
        "server_jar_sha1": jar["sha1"],
        "server_jar_sha256": jar["sha256"],
        "client_jar_sha1": checks["client_jar"]["sha1"],
        "server_properties_sha256": properties["properties_sha256"],
        "rcon_password_sha256": hashlib.sha256(
            rcon_password.encode("utf-8")
        ).hexdigest(),
        "natives_extracted": native_count,
        "world_build": world,
        "toast_settle_seconds": toast_wait,
        "scene_specs": {scene.name: scene.spec() for scene in selected},
        "frames": frames,
    }
    (out_dir / "gallery-scenes.json").write_text(
        json.dumps(summary, indent=2) + "\n", encoding="utf-8"
    )
    return summary


# --- CLI ------------------------------------------------------------------------


def main(argv=None):
    parser = argparse.ArgumentParser(
        description="CF-5 real Vanilla 1.21.1 client headless capture (offline, "
                    "fail-closed, stdlib only)."
    )
    parser.add_argument("--inspect-install", action="store_true",
                        help="offline readiness report (JSON); exit 0 ready / 2 missing")
    parser.add_argument("--print-options", action="store_true",
                        help="print the deterministic options.txt and exit")
    parser.add_argument("--capture-title", action="store_true",
                        help="capture the title screen frame")
    parser.add_argument("--capture-world", action="store_true",
                        help="capture an in-world frame")
    parser.add_argument("--capture-gallery-scenes", action="store_true",
                        help="capture the scene-pinned CF-5 anchor set against a "
                             "local Vanilla 1.21.1 dedicated server")
    parser.add_argument("--out-dir", help="capture output directory (must be empty/new)")
    parser.add_argument("--scene", default=None,
                        help="frame file name (default: 01_vanilla_gui.png title / "
                             "02_vanilla_day.png world)")
    parser.add_argument("--scenes", nargs="+", default=None, metavar="PNG",
                        help="scene subset for --capture-gallery-scenes")
    parser.add_argument("--toast-wait", type=float, default=TOAST_SETTLE_SECONDS,
                        metavar="SECONDS",
                        help="seconds to wait after the client joins, once per "
                             "client session and before its first frame, so "
                             "Vanilla's unsecure-chat system toast has expired "
                             f"(default {TOAST_SETTLE_SECONDS}; 0 disables the "
                             "wait)")
    parser.add_argument("--server-jar", help="pinned Vanilla 1.21.1 server.jar")
    parser.add_argument("--server-memory", default="1G",
                        help="dedicated server heap (default 1G)")
    parser.add_argument("--width", type=int, default=DEFAULT_WIDTH)
    parser.add_argument("--height", type=int, default=DEFAULT_HEIGHT)
    parser.add_argument("--world-dir", help="singleplayer world directory (--capture-world)")
    parser.add_argument("--server-addr", help="HOST:PORT for --quickPlayMultiplayer")
    parser.add_argument("--java", help="Java 21 binary override")
    parser.add_argument("--client-jar", help="vanilla 1.21.1 client jar override")
    parser.add_argument("--version-json", help="1.21.1.json manifest override")
    parser.add_argument("--libraries-dir", help="Mojang libraries root override")
    parser.add_argument("--assets-dir", help="assets root override")
    args = parser.parse_args(argv)

    modes = sum(bool(flag) for flag in
                (args.inspect_install, args.print_options,
                 args.capture_title, args.capture_world,
                 args.capture_gallery_scenes))
    if modes != 1:
        parser.error("choose exactly one of --inspect-install / --print-options / "
                     "--capture-title / --capture-world / --capture-gallery-scenes")

    if args.inspect_install:
        report = inspect_install(args.java, args.client_jar, args.version_json,
                                 args.libraries_dir, args.assets_dir)
        json.dump(report, sys.stdout, indent=2)
        sys.stdout.write("\n")
        if not report["ready"]:
            print("cf5 vanilla capture: install NOT ready (fail-closed)", file=sys.stderr)
            return 2
        return 0

    if args.print_options:
        sys.stdout.write(generate_options_text(args.width, args.height))
        return 0

    if args.capture_gallery_scenes:
        if not args.out_dir:
            parser.error("--capture-gallery-scenes needs --out-dir DIR")
        try:
            summary = run_gallery_capture(
                args.out_dir, server_jar=args.server_jar, scenes=args.scenes,
                java=args.java, client_jar=args.client_jar,
                version_json=args.version_json,
                libraries_dir=args.libraries_dir, assets_dir=args.assets_dir,
                memory=args.server_memory, toast_wait=args.toast_wait,
            )
        except CaptureError as error:
            print(f"cf5 vanilla capture: FAIL {error}", file=sys.stderr)
            return 2
        json.dump(summary, sys.stdout, indent=2)
        sys.stdout.write("\n")
        return 0

    if not args.out_dir:
        parser.error("--capture-title / --capture-world need --out-dir DIR")
    if args.capture_world and bool(args.world_dir) == bool(args.server_addr):
        parser.error("--capture-world needs exactly one of --world-dir / --server-addr")

    mode = "title" if args.capture_title else "world"
    scene = args.scene or ("01_vanilla_gui.png" if mode == "title"
                           else "02_vanilla_day.png")
    try:
        summary = run_capture(
            mode, args.out_dir, scene=scene, width=args.width, height=args.height,
            java=args.java, client_jar=args.client_jar, version_json=args.version_json,
            libraries_dir=args.libraries_dir, assets_dir=args.assets_dir,
            world_dir=args.world_dir, server_addr=args.server_addr,
        )
    except CaptureError as error:
        print(f"cf5 vanilla capture: FAIL {error}", file=sys.stderr)
        return 2
    json.dump(summary, sys.stdout, indent=2)
    sys.stdout.write("\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
