#!/usr/bin/env python3
"""Exercise gate exit/control contracts in an isolated tree with fake backends.

The properties every case asserts from what the fake backend saw, not from "the bytes came back":

* the campaign mutates a *private copy*. The fake cargo journals its own cwd, that cwd's
  mutated source file's hash, `CARGO_TARGET_DIR`, the wire config's hash and the presence of a probe list,
  so a run that mutated the fixture tree itself, built in the caller's target, or copied a file it
  said it excludes shows up as a journal entry.
* the tree being measured is the working tree as it is: an uncommitted edit travels with the copy,
  and a source that changes while it is being copied stops the run.
* the copy carries what the *server* reads from its cwd. `src/play_protocol.rs::load_config_packets` reads
  `config_packets.bin` from the working directory and the wire helper's `local_server` symlinks the
  repository's copy into a temporary server cwd, so a copy without it starts a server with empty
  registries and every wire gate measures different inputs. The fake wire backend resolves the
  config the way the real helper does and requires the bytes of this fixture.
* the campaign cannot be pointed back at the live tree: an inherited `MUTATION_SNAPSHOT_ROOT` and a
  snapshot parent that only *lexically* sits outside the source are both refused before anything is
  created or measured.
* a failed hash or enumeration is not a matching copy: a backend that prints a complete manifest and
  exits non-zero, or one that prints nothing and exits non-zero, stops the run before cargo is
  called.

`--script PATH` runs these cases against another copy of `mutation_check.sh` (the negative-control
harness: the pre-repair script, read out of git into a private fixture, must fail the cases added
2026-11-16). `--keep-going` reports every case instead of stopping at the first failure. Neither
option changes what the in-repo gate runs by default.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "tools/mutation_check.sh"
WIRING_AUDIT = ROOT / "tools/wiring_connectivity_audit.py"
VERSION_AUDIT = ROOT / "tools/version_constant_audit.py"
REGISTRY_PARITY = ROOT / "tools/registry_table_parity.py"
SERVER_FILES_PARITY = ROOT / "tools/server_files_parity.py"
DOCS_LINK_AUDIT = ROOT / "tools/docs_link_audit.py"
CONTROL = "running 1 test\ntest result: ok. 1 passed; 0 failed; 0 ignored"
DIRTY = "// MEGU_DIRTY_MARKER"
# The wire config the fixture plants: its bytes are what a copy has to carry, so the assertion names
# a digest rather than "a file exists".
WIRE_CONFIG = b"MEGU-CONFIG-" + bytes(range(96))
WIRE_SHA = hashlib.sha256(WIRE_CONFIG).hexdigest()
# Files the campaign must not copy even though they sit inside an input directory: the exclusion
# policy and the copy used to be separate (`find -type f` versus `tar` over the directory).
EXCLUDED = ["tools/target/cached.bin", "src/__pycache__/stray.pyc", "evidence/target/obj.o",
            "tests/cache.pyc", "tools/notes.mutation-backup"]
# Ordinary inputs, including the one the server reads from its cwd, that must travel with the copy.
# `resourcepack.zip` used to be a second one; it was removed as unprovenanced (THIRD_PARTY.md) and
# the server advertises no resource pack without it, so it is no longer a runtime input.
INCLUDED = ["Cargo.toml", "src/main.rs", "tools/mutation_check.sh", "assets/sentinel.json",
            "datapacks/sentinel.json", "evidence/sentinel.bin", "config_packets.bin"]
# The campaign refuses to start without room for a cold private target (1.5 GiB), and /tmp is a
# small tmpfs on some hosts, so the fixture's tree sits where the real snapshot parent sits and
# `TemporaryDirectory` removes it - including any residue a killed fixture left behind.
WORK = Path(os.environ.get("XDG_CACHE_HOME", Path.home() / ".cache")) / "megu"
WORK.mkdir(parents=True, exist_ok=True)


def journal_entries(path):
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


def assert_private_copy(root, before, journal, log, dirty):
    """The campaign's isolation contract, read off what the backend actually saw."""
    for entry in journal:
        assert Path(entry["cwd"]) != root, f"the campaign ran in the source tree: {entry}"
    runs = [e for e in journal if e["mutated"]]
    proved = re.search(r"mutation check: (\d+) proved", log)
    if proved and int(proved.group(1)) > 0:
        assert runs, "an entry was reported proved without any mutant run reaching the backend"
    for entry in runs:
        assert Path(entry["cwd"]).name.startswith("run."), entry
        assert entry["mutation_sha"] != before[entry["mutation_file"]], (
            f"the mutant bytes are not in the private copy: {entry}")
        assert entry["dirty_marker"] is dirty, (
            f"the copy does not carry the source's uncommitted state: {entry}")
        assert entry["target"], "cargo ran without a target dir"
        target = Path(entry["target"])
        assert target != root / "shared-target", "the campaign used the caller's shared target"
        assert Path(entry["cwd"]) in target.parents, (
            f"the build target is not inside the snapshot: {target}")
    return runs


def assert_copy_contents(journal, *, refusal=False):
    """What the copy holds, from the probe list the backend reported while it stood there."""
    for entry in journal:
        probe = entry["probe"]
        for path in EXCLUDED:
            assert not probe.get(path), (
                f"{path} was copied into {entry['cwd']} although it is excluded")
        for path in INCLUDED:
            assert probe.get(path), f"{path} is missing from the copy at {entry['cwd']}"
        assert entry["wire_sha"] == WIRE_SHA, (
            f"the copy's wire config is not this tree's bytes at {entry['cwd']}: "
            f"{entry['wire_sha']}")
    if refusal:
        assert not journal, f"a refused run must not reach cargo: {journal}"



def _source_rs_files(root):
    files = list((root / "src").glob("*.rs"))
    for sub in ("core/src", "command/src"):
        sub_src = root / sub
        if sub_src.is_dir():
            files.extend(sub_src.glob("*.rs"))
    return files


def _source_hashes(root):
    return {
        p.relative_to(root).as_posix(): hashlib.sha256(p.read_bytes()).digest()
        for p in _source_rs_files(root)
    }


def _mutation_backups(root):
    backups = list((root / "src").glob("*.mutation-backup"))
    for sub in ("core/src", "command/src"):
        sub_src = root / sub
        if sub_src.is_dir():
            backups.extend(sub_src.glob("*.mutation-backup"))
    return backups


def build_fixture(root, *, dirty=False, leftover=False, missing_anchor=False, symlink_input=False,
                  script=None):
    script = Path(script or SCRIPT)
    for folder in ["tools", "src", "bin", "tests", "assets", "datapacks", "evidence"]:
        (root / folder).mkdir()
    (root / "Cargo.toml").write_text('[package]\nname = "megu"\nversion = "0.0.0"\n')
    (root / "config_packets.bin").write_bytes(WIRE_CONFIG)
    for path in EXCLUDED:
        (root / path).parent.mkdir(parents=True, exist_ok=True)
        (root / path).write_text("excluded sentinel\n")
    (root / "assets/sentinel.json").write_text('{"sentinel": "assets"}\n')
    (root / "datapacks/sentinel.json").write_text('{"sentinel": "datapacks"}\n')
    (root / "evidence/sentinel.bin").write_bytes(b"evidence-sentinel")
    for name in ["mutation_check.sh", "cargo_executable.py"]:
        shutil.copy2(script.parent / name, root / "tools" / name)
    for source in (ROOT / "src").glob("*.rs"):
        shutil.copy2(source, root / "src" / source.name)
    for sub in ("core/src", "command/src"):
        if (ROOT / sub).is_dir():
            (root / sub).mkdir(parents=True, exist_ok=True)
            for source in (ROOT / sub).glob("*.rs"):
                shutil.copy2(source, root / sub / source.name)
    if dirty:
        with open(root / "src/main.rs", "a") as handle:
            handle.write("\n" + DIRTY + "\n")
    if missing_anchor:
        path = root / "src/main.rs"
        text = path.read_text()
        anchor = (
            "    let removed = chests()\n"
            "        .lock()\n"
            "        .unwrap_or_else(|e| e.into_inner())\n"
            "        .remove(&key);"
        )
        assert text.count(anchor) == 1
        path.write_text(
            text.replace(anchor, anchor.replace("remove(&key);", "remove(&missing_key);"), 1)
        )
    if leftover:
        (root / "src/main.rs.mutation-backup").write_text("unrestored source")
    if symlink_input:
        (root / "outside").mkdir()
        (root / "outside/origin.rs").write_text("// origin: never ours to mutate\n")
        (root / "src/linked.rs").symlink_to("../outside/origin.rs")
    for path in EXCLUDED + INCLUDED:
        assert (root / path).exists(), f"the fixture is missing its probe sentinel: {path}"


def write_wire_backends(root, artifact, *, cargo_output, wire_error, wrong_failure, markers,
                        cargo_status):
    """The fake wire gates. Each one resolves the wire config the way the real helper does."""
    for name, passed in {"client_settings_wire.py": "client settings wire: PASS",
                         "gameplay_wire.py": "gameplay wire: PASS",
                         "dimension_wire.py": "dimension wire: PASS",
                         "container_wire.py": "containers wire: PASS",
                         "population_plan_test.py": "population plan: PASS",
                         "mineshaft_dispatch_test.py": "mineshaft dispatch: PASS"}.items():
        (root / "tests" / name).write_text(f'''import hashlib, os, sys, tempfile
from pathlib import Path
assert sys.argv[1] == {str(artifact)!r}
# The real helper's `ROOT` is derived from its own module path, so this asserts the same thing it
# does: the config the server will read comes from the copy the campaign is running in.
root = Path(__file__).resolve().parents[1]
config = root / "config_packets.bin"
if not config.is_file():
    print("wire config: MISSING under", root); sys.exit(3)
got = hashlib.sha256(config.read_bytes()).hexdigest()
if got != {WIRE_SHA!r}:
    print("wire config: WRONG BYTES", got); sys.exit(3)
if not root.name.startswith("run."):
    print("wire config: helper ROOT is not the private copy:", root); sys.exit(3)
linked = Path(tempfile.mkdtemp()) / "config_packets.bin"
linked.symlink_to(config)
resolved = Path(os.path.realpath(linked))
if resolved != config.resolve() or root.resolve() not in resolved.parents:
    print("wire config: the helper's link leaves the copy:", resolved); sys.exit(3)
print("wire config: PASS", got)
if {wire_error!r}:
    print("FileNotFoundError: broken harness"); sys.exit(1)
if not (list(Path("src").glob("*.mutation-backup")) + list(Path("core/src").glob("*.mutation-backup")) + list(Path("command/src").glob("*.mutation-backup"))):
    print({passed!r}); sys.exit(0)
if "test result: FAILED" in {cargo_output!r}:
    print("gameplay wire: FAIL unrelated-assertion" if {wrong_failure!r} else "\\n".join({markers!r}))
else:
    print({cargo_output!r})
sys.exit({cargo_status})
''')


def write_cargo(root, artifact, *, cargo_output, cargo_status, empty_artifact, baseline_error,
                restored_error, repeat_output, sleep_while_mutated):
    probe = root / "bin/probe-paths.txt"
    probe.write_text("\n".join(EXCLUDED + INCLUDED) + "\n")
    event = {"reason": "compiler-artifact", "target": {"name": "megu", "kind": ["bin"]},
             "executable": str(artifact)}
    if empty_artifact:
        event = {"reason": "build-finished", "success": True}
    cargo = root / "bin/cargo"
    cargo.write_text(f'''#!{sys.executable}
import hashlib, json, os, sys, time
from pathlib import Path

def sha(path):
    p = Path(path)
    return hashlib.sha256(p.read_bytes()).hexdigest() if p.exists() else None

probe = [line for line in Path({str(probe)!r}).read_text().splitlines() if line]
backups = list(Path("src").glob("*.mutation-backup")) + list(Path("core/src").glob("*.mutation-backup")) + list(Path("command/src").glob("*.mutation-backup"))
assert len(backups) <= 1, backups
mutation = backups[0].with_suffix("") if backups else None
mutated = mutation is not None
seen = Path(".mutation-seen")
if mutated:
    seen.touch()
elif {baseline_error!r} or ({restored_error!r} and seen.exists()):
    print("positive control broken"); sys.exit(101)
is_build = sys.argv[1] == "build"
runs = Path(".mutation-runs")
count = int(runs.read_text()) if runs.exists() else 0
main = Path("src/main.rs")
if os.environ.get("GATE_JOURNAL"):
    with open(os.environ["GATE_JOURNAL"], "a") as handle:
        handle.write(json.dumps({{
            "cwd": os.getcwd(),
            "mutated": mutated,
            "target": os.environ.get("CARGO_TARGET_DIR"),
            "mutation_file": mutation.as_posix() if mutated else None,
            "mutation_sha": sha(mutation) if mutated else None,
            "dirty_marker": ({DIRTY!r} in main.read_text()) if main.exists() else None,
            "probe": {{p: Path(p).exists() for p in probe}},
            "wire_sha": sha("config_packets.bin"),
            "argv": sys.argv[1:3],
        }}) + "\\n")
if mutated and not is_build:
    runs.write_text(str(count + 1))
if is_build and not (mutated and {cargo_output.startswith("error[")!r}):
    print(json.dumps({event!r})); sys.exit(0)
if not mutated:
    print({CONTROL!r}); sys.exit(0)
out = {(repeat_output if repeat_output is not None else cargo_output)!r} if count else {cargo_output!r}
print(out)
if {sleep_while_mutated!r}:
    time.sleep({sleep_while_mutated!r})
# The exit status follows the output the way cargo's does: a run that reports ok exits 0.
sys.exit(0 if "test result: ok." in out else {cargo_status})
''')
    cargo.chmod(0o755)


def write_copy_racer(root):
    """Stand in for another writer touching the source while the campaign copies it."""
    racer = root / "bin/tar"
    racer.write_text(f'''#!/bin/sh
# Copy first, then change the source: this is a writer that lands between the campaign's two
# manifests, not a change the copy already carries.
/usr/bin/tar "$@"
status=$?
if [ ! -e "{root}/raced" ]; then
  : > "{root}/raced"
  printf '\\n// raced\\n' >> "{root}/src/main.rs"
fi
exit $status
''')
    racer.chmod(0o755)


def write_hash_failure(root, mode):
    """A deterministic failing hash backend: no unreadable file, no root privilege assumption."""
    shim = root / "bin/sha256sum"
    body = "/usr/bin/sha256sum \"$@\"\nexit 1\n" if mode == "status" else "exit 1\n"
    shim.write_text("#!/bin/sh\n" + body)
    shim.chmod(0o755)


def run_case(cargo_output, cargo_status, *, script=None, missing_anchor=False, leftover=False,
             wire_error=False, stale_artifact=False, empty_artifact=False, baseline_error=False,
             restored_error=False, wrong_failure=False, mutation_filter=None, repeat_output=None,
             stability=None, race_copy=False, dirty=False, sigkill=False, sleep_while_mutated=0.0,
             external_snapshot_root=False, snapshot_parent_alias=False, symlink_input=False,
             hash_fail=None, refusal=False, keep_logs=False):
    # The snapshot parent must live outside the tree it copies, so the fixture owns two paths:
    # the tree that is being measured and the directory the private copies go into.
    with tempfile.TemporaryDirectory(prefix="gate-selftest-", dir=WORK) as tmp, \
            tempfile.TemporaryDirectory(prefix="gate-snapshots-", dir=WORK) as snaps:
        root = Path(tmp)
        snapshot_parent = Path(snaps)
        script = Path(script or SCRIPT)
        artifact = root / "alternate-target/debug/megu"
        artifact.parent.mkdir(parents=True)
        artifact.write_text("fake executable")
        build_fixture(root, dirty=dirty, leftover=leftover, missing_anchor=missing_anchor,
                      symlink_input=symlink_input, script=script)
        script_path = root / "tools/mutation_check.sh"
        cli_calls = re.findall(r"tests/(\w+\.py) '([^']+)'", script_path.read_text())
        # Match identities, not a frozen count: a new CLI gate needs a fake backend too.
        registered = set(re.findall(r"tests/\w+\.py", script_path.read_text()))
        assert {"tests/" + name for name, _ in cli_calls} == registered
        markers = [marker for _, marker in cli_calls]
        write_wire_backends(root, artifact, cargo_output=cargo_output, wire_error=wire_error,
                            wrong_failure=wrong_failure, markers=markers,
                            cargo_status=cargo_status)
        if stale_artifact:
            text = script_path.read_text()
            anchor = 'python3 "$filter" "$executable"'
            assert text.count(anchor) == 1
            script_path.write_text(text.replace(anchor, 'python3 "$filter" target/debug/megu'))
        before = _source_hashes(root)
        write_cargo(root, artifact, cargo_output=cargo_output, cargo_status=cargo_status,
                    empty_artifact=empty_artifact, baseline_error=baseline_error,
                    restored_error=restored_error, repeat_output=repeat_output,
                    sleep_while_mutated=sleep_while_mutated)
        if race_copy:
            write_copy_racer(root)
        if hash_fail:
            write_hash_failure(root, hash_fail)
        journal = root / "journal.jsonl"
        alias = None
        if snapshot_parent_alias:
            # Lexically outside the source, physically inside it: the alias is the whole point.
            (root / "cache").mkdir()
            alias = snapshot_parent / "alias"
            alias.symlink_to(root / "cache")
        env = dict(os.environ, PATH=str(root / "bin") + os.pathsep + os.environ["PATH"])
        for name in ["MUTATION_FILTER", "MUTATION_STABILITY", "MUTATION_SNAPSHOT_PARENT",
                     "MUTATION_SNAPSHOT_ROOT", "MUTATION_LOG_DIR"]:
            env.pop(name, None)
        if mutation_filter is not None:
            env["MUTATION_FILTER"] = mutation_filter
        if stability is not None:
            env["MUTATION_STABILITY"] = str(stability)
        # The snapshot and the build target must both live in the private copy, and the caller's
        # target must not be used, so the fixture offers one and the assertions require it back.
        env["MUTATION_SNAPSHOT_PARENT"] = str(alias if alias else snapshot_parent)
        env["CARGO_TARGET_DIR"] = str(root / "shared-target")
        env["GATE_JOURNAL"] = str(journal)
        if keep_logs:
            env["MUTATION_LOG_DIR"] = str(root / "mutation-logs")
        if external_snapshot_root:
            env["MUTATION_SNAPSHOT_ROOT"] = str(root)
        argv = ["bash", "tools/mutation_check.sh", "--offline"]

        if sigkill:
            proc = subprocess.Popen(argv, cwd=root, env=env, text=True,
                                    stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                    start_new_session=True)
            deadline = time.time() + 30
            while time.time() < deadline:
                if any(e["mutated"] for e in journal_entries(journal)):
                    break
                if proc.poll() is not None:
                    break
                time.sleep(0.02)
            os.killpg(proc.pid, signal.SIGKILL)
            out, err = proc.communicate(timeout=30)
            log = out + err
            after = _source_hashes(root)
            assert before == after, "a killed run must not change the source tree"
            assert not _mutation_backups(root)
            kept = sorted(snapshot_parent.glob("run.*"))
            assert kept, "no private snapshot was retained to inspect"
            residues = _mutation_backups(kept[0])
            assert len(residues) == 1, f"the killed run should leave its residue here: {kept[0]}"
            mutant = residues[0].with_suffix("")
            assert mutant.read_bytes() != (root / mutant.relative_to(kept[0])).read_bytes(), \
                "the retained copy should hold the mutant"
            return proc.returncode, log, journal_entries(journal)

        result = subprocess.run(argv, cwd=root, env=env, capture_output=True, text=True,
                                timeout=180)
        log = result.stdout + result.stderr
        if keep_logs:
            log += "".join(p.read_text() for p in sorted((root / "mutation-logs").glob("*")))
        after = _source_hashes(root)
        if not race_copy:
            assert before == after, "source bytes must be restored on every outcome"
        if not leftover:
            assert not _mutation_backups(root), "no mutation residue"
        left = sorted(p.name for p in snapshot_parent.glob("run.*"))
        assert not left, f"the snapshot was left behind by a completed run: {left}"
        if snapshot_parent_alias:
            assert not list((root / "cache").glob("run.*")), (
                "a snapshot parent aliased into the source tree must not be created")
            assert alias.is_symlink()
        journal = journal_entries(journal)
        if refusal:
            assert result.returncode == 2, f"a refused run must exit 2, got {result.returncode}\n{log}"
            # A refusal must not have touched the caller: no build in the offered target, and no
            # directory created inside a source-aliased snapshot parent.
            assert not (root / "shared-target").exists(), "a refused run created the caller's target"
            if snapshot_parent_alias:
                assert list((root / "cache").iterdir()) == [], (
                    "a refused run created a directory inside the source tree")
        assert_private_copy(root, before, journal, log, dirty)
        assert_copy_contents(journal, refusal=refusal)
        return result.returncode, log, journal


# ---------------------------------------------------------------------------
# tools/wiring_connectivity_audit.py self-tests on synthetic Rust trees.
# Every case drives the real entry point against a private fixture so the
# assertions are about the audit's verdict, not about a fixture it was told
# to see: a dead bridge that only test code calls must exit 1, and the same
# symbol wired by one non-test call site must exit 0.
# ---------------------------------------------------------------------------

WIRING_TEST_ONLY_CALLER = """\
fn foo_bridge_tick(dt: f64) {
    let _ = dt;
}
#[cfg(test)]
mod tests {
    #[test]
    fn ticks() { super::foo_bridge_tick(1.0); }
}
"""

WIRING_WIRED_CALLER = """\
fn foo_bridge_tick(dt: f64) {
    let _ = dt;
}
fn step_world() {
    foo_bridge_tick(1.0);
}
"""

WIRING_GHOST_SERVER = """\
const GHOST_CHANNEL: &str = "megu:ghost_sync_v1";
fn ghost_frame() -> &'static str { GHOST_CHANNEL }
"""

WIRING_GHOST_CLIENT = """\
const GHOST_CLIENT_CHANNEL: &str = "megu:ghost_sync_v1";
fn handle(channel: &str) -> bool { channel == GHOST_CLIENT_CHANNEL }
"""

WIRING_TAG_WRITE_ONLY = """\
fn write_section(out: &mut Vec<u8>) {
    out.extend_from_slice(b"GHT1");
}
"""

WIRING_TAG_ROUNDTRIP = WIRING_TAG_WRITE_ONLY + """\
fn read_section(b: &[u8]) -> bool {
    b.ends_with(b"GHT1")
}
"""

# The save-tag check fails closed when src/save_v2.rs is absent, so every
# exit-0 fixture carries a symmetric minimal file.
WIRING_SAVE_V2_STUB = """\
fn roundtrip(out: &mut Vec<u8>, b: &[u8]) -> bool {
    out.extend_from_slice(b"STB1");
    b.ends_with(b"STB1")
}
"""

WIRING_GHOST_WAIVER = {
    "version": 1,
    "waivers": [{
        "check": "one_sided_channel",
        "symbol": "megu:ghost_sync_v1",
        "reason": "staged channel documented for the self-test",
        "lane": "SELFTEST",
        "date": "2026-11-24",
    }],
}

# Check 5a fixture: a `[server]` key exported to `MEGU_FOO_LIMIT`, read by
# boot into a `LIVE_*` atomic whose accessor is never called. Both the env
# var and the accessor are findings until a non-test file reads
# `live_foo_limit()`.
WIRING_SERVER_CFG_DEAD = """\
const SERVER_CONFIG_KEYS: &[(&str, &str)] = &[
    ("foo_limit", "MEGU_FOO_LIMIT"),
];
static LIVE_FOO_LIMIT: std::sync::atomic::AtomicI32 =
    std::sync::atomic::AtomicI32::new(8);
fn server_config_boot() {
    apply_runtime_server_config(
        std::env::var("MEGU_FOO_LIMIT").ok().and_then(|v| v.parse().ok()),
    );
}
pub(crate) fn apply_runtime_server_config(foo_limit: Option<i32>) {
    LIVE_FOO_LIMIT.store(foo_limit.unwrap_or(8),
        std::sync::atomic::Ordering::Relaxed);
}
#[allow(dead_code)]
pub(crate) fn live_foo_limit() -> i32 {
    LIVE_FOO_LIMIT.load(std::sync::atomic::Ordering::Relaxed)
}
"""

WIRING_SERVER_CFG_READER = """\
fn current_foo_limit() -> i32 {
    crate::server_config::live_foo_limit()
}
"""

# Check 5b fixture: `foo_enabled` only round-trips UI<->settings
# (serialized in settings.rs, copied by both bridge bodies); `bar_enabled`
# additionally reaches a live read in window.rs, so it — and its bridge
# counterpart — must stay quiet.
WIRING_CLIENT_SETTINGS = """\
pub struct ClientSettings {
    pub foo_enabled: bool,
    pub bar_enabled: bool,
}
pub fn to_toml(s: &ClientSettings) -> String {
    format!("foo={} bar={}", s.foo_enabled, s.bar_enabled)
}
"""

WIRING_UI_SETTINGS = """\
pub struct UiSettings {
    pub foo_enabled_ui: bool,
    pub bar_enabled_ui: bool,
}
"""

WIRING_BRIDGE = """\
fn apply_client_settings_to_ui(src: &ClientSettings, ui: &mut UiSettings) {
    ui.foo_enabled_ui = src.foo_enabled;
    ui.bar_enabled_ui = src.bar_enabled;
}
fn ui_to_client_settings(ui: &UiSettings, base: &ClientSettings)
    -> ClientSettings {
    let mut out = base.clone();
    out.foo_enabled = ui.foo_enabled_ui;
    out.bar_enabled = ui.bar_enabled_ui;
    out
}
fn draw(&self, ui: &UiSettings) {
    let _ = ui.bar_enabled_ui;
}
"""

WIRING_CLIENT_READER = """\
fn shade(&self, s: &ClientSettings) {
    let _ = s.foo_enabled;
}
"""


def wiring_fixture(root, files, waivers=None):
    for rel, text in files.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
    if waivers is not None:
        (root / "audit").mkdir(exist_ok=True)
        (root / "audit/wiring_connectivity_waivers.json").write_text(
            json.dumps(waivers))


def run_wiring_audit(root, *args):
    return subprocess.run(
        [sys.executable, str(WIRING_AUDIT), "--root", str(root), *args],
        capture_output=True, text=True, timeout=180)


def wiring_audit_cases(keep_going):
    """Each case asserts the audit's exit contract on a private fixture."""
    failures = []
    # (name, files, waivers, argv, want_rc, marker-or-None)
    cases = [
        ("test-only bridge call is caught",
         {"src/foo.rs": WIRING_TEST_ONLY_CALLER}, None, (), 1,
         "foo_bridge_tick"),
        ("production call site wires the bridge",
         {"src/foo.rs": WIRING_WIRED_CALLER,
          "src/save_v2.rs": WIRING_SAVE_V2_STUB}, None, (), 0,
         None),
        ("one-sided server channel is caught",
         {"src/channels.rs": WIRING_GHOST_SERVER}, None, (), 1,
         "megu:ghost_sync_v1"),
        ("client handler closes the channel",
         {"src/channels.rs": WIRING_GHOST_SERVER,
          "client-app/src/handle.rs": WIRING_GHOST_CLIENT,
          "src/save_v2.rs": WIRING_SAVE_V2_STUB}, None, (), 0,
         None),
        ("written-but-unread save tag is caught",
         {"src/save_v2.rs": WIRING_TAG_WRITE_ONLY}, None, (), 1,
         "GHT1"),
        ("read path closes the tag roundtrip",
         {"src/save_v2.rs": WIRING_TAG_ROUNDTRIP}, None, (), 0,
         None),
        ("waived finding passes default mode",
         {"src/channels.rs": WIRING_GHOST_SERVER,
          "src/save_v2.rs": WIRING_SAVE_V2_STUB}, WIRING_GHOST_WAIVER,
         (), 0, "WAIVED"),
        ("wired item makes the waiver stale (warn only)",
         {"src/channels.rs": WIRING_GHOST_SERVER,
          "client-app/src/handle.rs": WIRING_GHOST_CLIENT,
          "src/save_v2.rs": WIRING_SAVE_V2_STUB},
         WIRING_GHOST_WAIVER, (), 0, "stale waivers"),
        ("--fail-on-stale rejects a wired waiver",
         {"src/channels.rs": WIRING_GHOST_SERVER,
          "client-app/src/handle.rs": WIRING_GHOST_CLIENT},
         WIRING_GHOST_WAIVER, ("--fail-on-stale",), 1, "stale waivers"),
        ("config stored in an uncalled live_* atomic is caught",
         {"src/server_config.rs": WIRING_SERVER_CFG_DEAD}, None, (), 1,
         "MEGU_FOO_LIMIT"),
        ("live runtime read wires the config atomic",
         {"src/server_config.rs": WIRING_SERVER_CFG_DEAD,
          "src/play_protocol.rs": WIRING_SERVER_CFG_READER,
          "src/save_v2.rs": WIRING_SAVE_V2_STUB}, None, (), 0,
         None),
        ("settings field round-tripping UI<->TOML is caught",
         {"client-app/src/settings.rs": WIRING_CLIENT_SETTINGS,
          "client-ui/src/state.rs": WIRING_UI_SETTINGS,
          "client-gpu/src/window.rs": WIRING_BRIDGE}, None, (), 1,
         "ClientSettings.foo_enabled"),
        ("live renderer read wires the settings field",
         {"client-app/src/settings.rs": WIRING_CLIENT_SETTINGS,
          "client-ui/src/state.rs": WIRING_UI_SETTINGS,
          "client-gpu/src/window.rs": WIRING_BRIDGE,
          "client-app/src/render.rs": WIRING_CLIENT_READER,
          "src/save_v2.rs": WIRING_SAVE_V2_STUB}, None, (), 0,
         None),
    ]
    for name, files, waivers, argv, want_rc, marker in cases:
        with tempfile.TemporaryDirectory(prefix="wiring-audit-") as tmp:
            root = Path(tmp)
            wiring_fixture(root, files, waivers)
            try:
                result = run_wiring_audit(root, *argv)
                log = result.stdout + result.stderr
                assert result.returncode == want_rc, (
                    f"expected exit {want_rc}, got {result.returncode}\n{log}")
                if marker is not None:
                    assert marker in log, f"{marker!r} not in report\n{log}"
            except AssertionError as error:
                if not keep_going:
                    raise
                failures.append(name)
                print(f"wiring audit self-test: {name} FAIL\n{error}")
                continue
            print(f"wiring audit self-test: {name} PASS")
    return failures


# ---------------------------------------------------------------------------
# Zero-JAR structural guards (W7 version constants, W14 V767 registry tables,
# W4/W5 server-files parity). Each tool gets a synthetic --root tree that must
# pass clean and must fail on a planted drift, so a guard that can no longer
# go red is itself a red build.
# ---------------------------------------------------------------------------

STRUCTURAL_VERSION_CLEAN = {
    # The canonical registry is exempt even though it carries the pinned
    # literals; a same-valued const under cfg(test) is not production code.
    "core/src/version.rs": (
        "pub const PROTOCOL_VERSION: i32 = 767;\n"
        "pub const DATA_VERSION: i32 = 3955;\n"
    ),
    "src/lib.rs": (
        "pub const UNRELATED: i32 = 42;\n"
        "#[cfg(test)]\nmod tests {\n"
        "    const TEST_ONLY_VERSION: i32 = 3955;\n"
        "    #[test]\n    fn it_works() {}\n}\n"
    ),
}

STRUCTURAL_REGISTRY_PASS = {
    "src/menus_and_items.rs": (
        'static ITEM_NAMES: [&str; 2] = ["air", "stone"];\n'
        'static COMP_WIRE_NAMES: [&str; 2] = ["minecraft:a", "minecraft:b"];\n'
    ),
    "proto/src/data_v767.rs": (
        'pub(crate) static V767_ITEMS: [&str; 2] = '
        '["minecraft:air", "minecraft:stone"];\n'
        'pub(crate) static V767_COMPONENTS: [&str; 2] = '
        '["minecraft:a", "minecraft:b"];\n'
    ),
}

# The parity guard ratchets the *measured* key delta, so its pass fixture
# carries this tree's real tables rather than an invented minimal pair.
STRUCTURAL_SERVER_FILES_PASS = {
    rel: (ROOT / rel).read_text()
    for rel in [
        "server-net/src/server_config.rs",
        "server-files/src/properties.rs",
        "server-files/src/json.rs",
    ]
}

STRUCTURAL_SERVER_FILES_NEW_KEY = (
    STRUCTURAL_SERVER_FILES_PASS["server-files/src/properties.rs"]
    + "\nfn injected(doc: &PropertiesFile) {\n"
      "    let _ = doc.get(\"brand-new-key\");\n}\n"
)

STRUCTURAL_JSON_NON_DELEGATING = (
    "pub fn quote(s: &str) -> String { s.to_string() }\n"
)

STRUCTURAL_JSON_DRIFT = (
    "pub fn esc(s: &str) -> String {\n"
    "    let mut o = String::new();\n"
    "    o.push_str(\"\\\\\\\"\");\n"
    "    o.push_str(s);\n"
    "    o\n}\n"
)


def run_structural_audit(tool, root):
    return subprocess.run(
        [sys.executable, str(tool), "--root", str(root)],
        capture_output=True, text=True, timeout=120)


def structural_audit_cases(keep_going):
    """Each case asserts a structural guard's exit contract on a fixture."""
    failures = []
    # (name, tool, files, want_rc, marker-or-None)
    cases = [
        ("version-constant audit: clean tree passes",
         VERSION_AUDIT, STRUCTURAL_VERSION_CLEAN, 0, "PASS"),
        ("version-constant audit: new hardcoded const fails",
         VERSION_AUDIT,
         dict(STRUCTURAL_VERSION_CLEAN,
              **{"src/drift.rs": "const DRIFT_PROTOCOL_VERSION: i32 = 767;\n"}),
         1, "DRIFT_PROTOCOL_VERSION"),
        ("version-constant audit: allowlisted symbol with wrong value fails",
         VERSION_AUDIT,
         dict(STRUCTURAL_VERSION_CLEAN,
              **{"src/save_v2.rs":
                 "const SAVE_DATA_VERSION_RUNNING: i32 = 5023;\n"}),
         1, "unwaived"),
        ("registry-table parity: matching tables pass",
         REGISTRY_PARITY, STRUCTURAL_REGISTRY_PASS, 0, "PASS"),
        ("registry-table parity: name drift fails",
         REGISTRY_PARITY,
         dict(STRUCTURAL_REGISTRY_PASS,
              **{"proto/src/data_v767.rs":
                 'pub(crate) static V767_ITEMS: [&str; 2] = '
                 '["minecraft:air", "minecraft:dirt"];\n'
                 'pub(crate) static V767_COMPONENTS: [&str; 2] = '
                 '["minecraft:a", "minecraft:b"];\n'}),
         1, "index 1"),
        ("registry-table parity: length drift fails",
         REGISTRY_PARITY,
         dict(STRUCTURAL_REGISTRY_PASS,
              **{"proto/src/data_v767.rs":
                 'pub(crate) static V767_ITEMS: [&str; 1] = ["minecraft:air"];\n'
                 'pub(crate) static V767_COMPONENTS: [&str; 2] = '
                 '["minecraft:a", "minecraft:b"];\n'}),
         1, "length drift"),
        ("server-files parity: real tables pass",
         SERVER_FILES_PARITY, STRUCTURAL_SERVER_FILES_PASS, 0, "PASS"),
        ("server-files parity: new typed key fails",
         SERVER_FILES_PARITY,
         dict(STRUCTURAL_SERVER_FILES_PASS,
              **{"server-files/src/properties.rs":
                 STRUCTURAL_SERVER_FILES_NEW_KEY}),
         1, "server-files-only key set drifted"),
        ("server-files parity: non-delegating json.rs fails",
         SERVER_FILES_PARITY,
         dict(STRUCTURAL_SERVER_FILES_PASS,
              **{"server-files/src/json.rs": STRUCTURAL_JSON_NON_DELEGATING}),
         1, "canonical"),
        ("server-files parity: second JSON escaper fails",
         SERVER_FILES_PARITY,
         dict(STRUCTURAL_SERVER_FILES_PASS,
              **{"server-files/src/rogue.rs": STRUCTURAL_JSON_DRIFT}),
         1, "emits JSON string escapes"),
    ]
    for name, tool, files, want_rc, marker in cases:
        with tempfile.TemporaryDirectory(prefix="structural-audit-") as tmp:
            root = Path(tmp)
            for rel, text in files.items():
                path = root / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text)
            try:
                result = run_structural_audit(tool, root)
                log = result.stdout + result.stderr
                assert result.returncode == want_rc, (
                    f"expected exit {want_rc}, got {result.returncode}\n{log}")
                if marker is not None:
                    assert marker in log, f"{marker!r} not in report\n{log}"
            except AssertionError as error:
                if not keep_going:
                    raise
                failures.append(name)
                print(f"structural audit self-test: {name} FAIL\n{error}")
                continue
            print(f"structural audit self-test: {name} PASS")
    return failures


# ---------------------------------------------------------------------------
# Vanilla mechanics coverage audit (registry-vs-runtime). Each case plants a
# minimal registry shape and asserts the audit's exit contract, so a detector
# that stops discovering a registry, or a wiring rule that accepts a test-only
# reference, is itself a red build.
# ---------------------------------------------------------------------------

VANILLA_AUDIT = ROOT / "tools/vanilla_mechanics_coverage_audit.py"

VANILLA_MECHANICS_CLEAN = """\
const COMMAND_GAMERULE_DEFAULTS: &[(&str, bool, i32)] = &[
    ("doFoo", true, 1),
    ("doBar", false, 0),
];

const EFFECT_REGISTRY: [&str; 5] = [
    "speed",
    "poison",
    "regeneration",
    "luck",
    "wither",
];

static GR_DO_FOO: AtomicU8 = AtomicU8::new(1);
static GR_DO_BAR: AtomicU8 = AtomicU8::new(0);

fn gamerule_atomic_value(name: &str) -> Option<i32> {
    Some(match name {
        "doFoo" => GR_DO_FOO.load(Ordering::Relaxed) as i32,
        "doBar" => GR_DO_BAR.load(Ordering::Relaxed) as i32,
        _ => return None,
    })
}

fn damage_type_known(name: &str) -> bool {
    const TYPES: &[&str] = &["fall", "fly_into_wall", "cramming"];
    TYPES.contains(&name)
}

fn enchant_id(name: &str) -> Option<i64> {
    Some(match name {
        "sharpness" => 32,
        "protection" => 27,
        "unbreaking" => 39,
        "mending" => 22,
        "frost_walker" => 14,
        _ => return None,
    })
}

fn hurt(kind: &str, amount: f32) { let _ = (kind, amount); }
fn effect_named_present(ids: &[i32], name: &str) -> bool { let _ = (ids, name); true }
fn enchant_level(comps: &[i64], id: i64) -> i64 { let _ = (comps, id); 0 }
fn gamerule_live_value(name: &str) -> i32 { let _ = name; 0 }

fn apply_hit() {
    hurt("fall", 1.0);
    hurt("fly_into_wall", 2.0);
    hurt("cramming", 6.0);
}

fn gameplay_tick() {
    if gamerule_live_value("doFoo") != 0 {}
    if gamerule_live_value("doBar") != 0 {}
    let _ = effect_named_present(&[], "speed");
    let _ = effect_named_present(&[], "poison");
    let _ = effect_named_present(&[], "regeneration");
    let _ = effect_named_present(&[], "luck");
    let _ = effect_named_present(&[], "wither");
    let _ = enchant_level(&[], 32);
    let _ = enchant_level(&[], 27);
    let _ = enchant_level(&[], 39);
    let _ = enchant_level(&[], 22);
    let _ = enchant_level(&[], 14);
}
"""

VANILLA_TEST_ONLY_WIRING = """\
#[cfg(test)]
mod tests {
    use super::*;

    fn tricky_literal() -> &'static str { "{ unbalanced }([" }

    #[test]
    fn wires_in_tests_only() {
        let _ = tricky_literal();
        hurt("sonic_boom", 1.0);
        let _ = gamerule_live_value("doBaz");
        let _ = effect_named_present(&[], "blindness");
        let _ = enchant_level(&[], 41);
        let _ = Unavailable("AvoidEntityGoal<Cat>");
    }
}
"""

VANILLA_MECHANICS_WAIVERS = {
    "unimplemented_damage_type": {"sonic_boom": {"reason": "fixture gap"}},
    "unavailable_mob_ai_goal": {
        "unavailable:AvoidEntityGoal<Cat>": {"reason": "fixture gap"}},
    "unconsumed_gamerule": {"doBaz": {"reason": "fixture gap"}},
    "unapplied_status_effect": {"blindness": {"reason": "fixture gap"}},
    "unapplied_enchantment": {"wind_burst": {"reason": "fixture gap"}},
}


def vanilla_fixture(*, gaps=False, test_only=False):
    """Clean wiring, the same tree with declared gaps, or test-only wiring."""
    # Pad each category above `MIN_SCANNED_FLOOR` so the audit's extractor
    # drift guard stays unconditionally strict while testing gap detection.
    gr_names = ["doFoo", "doBar"] + [f"doPad{i}" for i in range(48)]
    if gaps or test_only:
        gr_names.append("doBaz")
    gr_decls = "\n".join(f'    ("{n}", false, 0),' for n in gr_names)
    gr_live_fns = []
    gr_active = [n for n in gr_names if n != "doBaz"]
    for i in range(0, len(gr_active), 2):
        chunk = gr_active[i:i + 2]
        body = "\n".join(f'    if gamerule_live_value("{n}") != 0 {{}}' for n in chunk)
        gr_live_fns.append(f"fn gr_tick_{i}() {{\n{body}\n}}")
    gr_live = "\n".join(gr_live_fns)

    eff_names = ["speed", "poison", "regeneration", "luck", "wither"] + [
        f"pad_eff_{i}" for i in range(30)
    ]
    if gaps or test_only:
        eff_names.append("blindness")
    eff_decls = "\n".join(f'    "{n}",' for n in eff_names)
    eff_live_fns = []
    eff_active = [n for n in eff_names if n != "blindness"]
    for i in range(0, len(eff_active), 2):
        chunk = eff_active[i:i + 2]
        body = "\n".join(f'    let _ = effect_named_present(&[], "{n}");' for n in chunk)
        eff_live_fns.append(f"fn eff_tick_{i}() {{\n{body}\n}}")
    eff_live = "\n".join(eff_live_fns)

    dmg_names = ["fall", "fly_into_wall", "cramming"] + [
        f"pad_dmg_{i}" for i in range(37)
    ]
    if gaps or test_only:
        dmg_names.append("sonic_boom")
    dmg_decls = ", ".join(f'"{n}"' for n in dmg_names)
    dmg_live_fns = []
    dmg_active = [n for n in dmg_names if n != "sonic_boom"]
    for i in range(0, len(dmg_active), 2):
        chunk = dmg_active[i:i + 2]
        body = "\n".join(f'    hurt("{n}", 1.0);' for n in chunk)
        dmg_live_fns.append(f"fn apply_hit_{i}() {{\n{body}\n}}")
    dmg_live = "\n".join(dmg_live_fns)

    ench_pairs = [
        ("sharpness", 32), ("protection", 27), ("unbreaking", 39),
        ("mending", 22), ("frost_walker", 14),
    ] + [(f"pad_ench_{i}", 100 + i) for i in range(35)]
    if gaps or test_only:
        ench_pairs.append(("wind_burst", 41))
    ench_decls = "\n".join(f'        "{n}" => {eid},' for n, eid in ench_pairs)
    ench_live = "\n".join(
        f"    let _ = enchant_level(&[], {eid});"
        for n, eid in ench_pairs if n != "wind_burst"
    )

    goal_variants = [f"PadGoal{i}" for i in range(24)]
    goal_decls = "\n".join(f"    {v}," for v in goal_variants)
    goal_live = "\n".join(
        f"    let _ = MobGoalKind::{v};" for v in goal_variants
    )

    text = f"""\
const COMMAND_GAMERULE_DEFAULTS: &[(&str, bool, i32)] = &[
{gr_decls}
];

const EFFECT_REGISTRY: [&str; {len(eff_names)}] = [
{eff_decls}
];

enum MobGoalKind {{
{goal_decls}
}}

fn damage_type_known(name: &str) -> bool {{
    const TYPES: &[&str] = &[{dmg_decls}];
    TYPES.contains(&name)
}}

fn enchant_id(name: &str) -> Option<i64> {{
    Some(match name {{
{ench_decls}
        _ => return None,
    }})
}}

fn hurt(kind: &str, amount: f32) {{ let _ = (kind, amount); }}
fn effect_named_present(ids: &[i32], name: &str) -> bool {{ let _ = (ids, name); true }}
fn enchant_level(comps: &[i64], id: i64) -> i64 {{ let _ = (comps, id); 0 }}
fn gamerule_live_value(name: &str) -> i32 {{ let _ = name; 0 }}

{dmg_live}
{gr_live}
{eff_live}

fn gameplay_tick() {{
{ench_live}
{goal_live}
}}
"""
    if test_only:
        # Every gap reference lives inside a cfg(test) module: none may count.
        text += VANILLA_TEST_ONLY_WIRING
    elif gaps:
        text += ('\nfn unavailable_goals() { let _ = '
                 'Unavailable("AvoidEntityGoal<Cat>"); }\n')
    return text


def run_vanilla_audit(root, *args):
    return subprocess.run(
        [sys.executable, str(VANILLA_AUDIT), "--root", str(root), *args],
        capture_output=True, text=True, timeout=180)


def vanilla_mechanics_audit_cases(keep_going):
    """Each case asserts a registry-vs-runtime detector's exit contract."""
    failures = []
    # (name, fixture kwargs, waivers, argv, want_rc, required, absent)
    cases = [
        ("clean registry wiring passes",
         {"gaps": False}, None, (), 0, ("PASS",), ()),
        ("declared but unwired mechanics fail",
         {"gaps": True}, None, (), 1,
         ("sonic_boom", "doBaz", "blindness", "wind_burst",
          "AvoidEntityGoal<Cat>"), ()),
        ("waived baseline passes",
         {"gaps": True}, VANILLA_MECHANICS_WAIVERS, (), 0, ("PASS",), ()),
        ("test-only wiring never satisfies a check",
         {"test_only": True}, None, (), 1,
         ("sonic_boom", "doBaz", "blindness", "wind_burst"),
         ("AvoidEntityGoal<Cat>",)),
        ("--json exposes all five categories",
         {"gaps": False}, None, ("--json",), 0,
         ("unimplemented_damage_type", "unavailable_mob_ai_goal",
          "unconsumed_gamerule", "unapplied_status_effect",
          "unapplied_enchantment"), ()),
        ("waiver for a wired mechanic warns by default",
         {"gaps": True},
         dict(VANILLA_MECHANICS_WAIVERS,
              **{"unimplemented_damage_type": {
                  "sonic_boom": {"reason": "fixture gap"},
                  "fly_into_wall": {"reason": "already wired"}}}),
         (), 0, ("stale", "fly_into_wall"), ()),
        ("--fail-on-stale rejects a wired waiver",
         {"gaps": True},
         dict(VANILLA_MECHANICS_WAIVERS,
              **{"unimplemented_damage_type": {
                  "sonic_boom": {"reason": "fixture gap"},
                  "fly_into_wall": {"reason": "already wired"}}}),
         ("--fail-on-stale",), 1, ("STALE", "fly_into_wall"), ()),
    ]
    for name, kwargs, waivers, argv, want_rc, markers, absent in cases:
        with tempfile.TemporaryDirectory(prefix="vanilla-audit-") as tmp:
            root = Path(tmp)
            (root / "src").mkdir()
            (root / "src/mechanics.rs").write_text(vanilla_fixture(**kwargs))
            if waivers is not None:
                (root / "audit").mkdir()
                (root / "audit/vanilla_mechanics_waivers.json").write_text(
                    json.dumps(waivers))
            try:
                result = run_vanilla_audit(root, *argv)
                log = result.stdout + result.stderr
                assert result.returncode == want_rc, (
                    f"expected exit {want_rc}, got {result.returncode}\n{log}")
                for marker in markers:
                    assert marker in log, f"{marker!r} not in report\n{log}"
                for marker in absent:
                    assert marker not in log, (
                        f"{marker!r} was counted although it only exists in "
                        f"cfg(test) code\n{log}")
                if "--json" in argv and result.returncode == 0:
                    parsed = json.loads(result.stdout)
                    assert parsed["ok"] is True, parsed
                    assert set(parsed["categories"]) == {
                        "unimplemented_damage_type",
                        "unavailable_mob_ai_goal",
                        "unconsumed_gamerule",
                        "unapplied_status_effect",
                        "unapplied_enchantment"}, parsed["categories"]
            except (AssertionError, ValueError) as error:
                if not keep_going:
                    raise
                failures.append(name)
                print(f"vanilla mechanics audit self-test: {name} FAIL\n{error}")
                continue
            print(f"vanilla mechanics audit self-test: {name} PASS")
    return failures


# ---------------------------------------------------------------------------
# tools/docs_link_audit.py self-tests on synthetic doc trees. The gate exists to
# make a dead reader-facing link a red build, so every case plants the defect it
# is about and asserts the audit names it at file:line - and that the decoys
# (code spans, fences, external URLs, anchors) cannot make it speak at all.
# ---------------------------------------------------------------------------

DOCS_LINK_CLEAN = {
    "README.md": (
        "# Megu\n"
        "\n"
        "[guide](docs/operator-guide.md) - [anchor](docs/operator-guide.md#install)\n"
        "[site](https://megu.megumin.tech/) - [mail](mailto:dev@example.com) - "
        "[jump](#downloads)\n"
        "[ja](README.ja.md) - <a href=\"docs/architecture.md\">architecture</a> - "
        "[dir](docs/)\n"
    ),
    "README.ja.md": "# 目次\n\n[en](README.md) - [docs](docs/operator-guide.md#install)\n",
    "docs/operator-guide.md": (
        "# Operator guide\n"
        "\n"
        "[back](../README.md) - [arch](architecture.md#crates) - [licence](../LICENSE)\n"
    ),
    "docs/architecture.md": "# Architecture\n\n## Crates\n\n[guide](operator-guide.md)\n",
    "LICENSE": "GNU LESSER GENERAL PUBLIC LICENSE\n",
}

# The `[gone]` link sits on line 4 of each README, so the assertion is a line number
# the report has to compute, not one the fixture told it.
DOCS_LINK_BROKEN = dict(DOCS_LINK_CLEAN, **{
    "README.md": "# Megu\n\n[guide](docs/operator-guide.md)\n[gone](docs/missing-guide.md)\n",
})

DOCS_LINK_BROKEN_JA = dict(DOCS_LINK_CLEAN, **{
    "README.ja.md": "# 目次\n\n[en](README.md)\n[gone](docs/missing-guide.md)\n",
})

DOCS_LINK_CODE = dict(DOCS_LINK_CLEAN, **{
    "README.md": (
        "# Megu\n"
        "\n"
        "`[inline](docs/inline-missing.md)`\n"
        "\n"
        "```md\n`[nested](docs/nested-missing.md)`\n[fenced](docs/fenced-missing.md)\n```\n"
        "\n"
        "~~~\n[tilde](docs/tilde-missing.md)\n~~~\n"
        "\n"
        "[real](docs/operator-guide.md)\n"
    ),
})

DOCS_LINK_PRE_RELEASE = dict(DOCS_LINK_CLEAN, **{
    "README.md": (
        "# Megu\n"
        "\n"
        "[Downloads](https://github.com/nekomario28/megu-mc/releases/latest)\n"
        "<a href=\"https://github.com/nekomario28/megu-mc/releases/latest\">badge</a>\n"
        "[all releases](https://github.com/nekomario28/megu-mc/releases)\n"
    ),
    # A docs page, not a README: the scan covers docs/**/*.md as well.
    "docs/operator-guide.md": (
        "# Operator guide\n"
        "\n"
        "[build](https://github.com/nekomario28/megu-mc/releases/latest/download/megu.tar.gz)\n"
    ),
})

DOCS_LINK_HTML = dict(DOCS_LINK_CLEAN, **{
    "docs/operator-guide.md": (
        "# Operator guide\n"
        "\n"
        "<a href=\"../missing.md\">stale anchor</a>\n"
    ),
})

DOCS_LINK_ESCAPE = dict(DOCS_LINK_CLEAN, **{
    "docs/operator-guide.md": (
        "# Operator guide\n"
        "\n"
        "[outside](../../outside-the-repo.md)\n"
    ),
})


def docs_fixture(root, files):
    for rel, text in files.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)


def run_docs_link_audit(root, *args):
    return subprocess.run(
        [sys.executable, str(DOCS_LINK_AUDIT), "--root", str(root), *args],
        capture_output=True, text=True, timeout=120)


def docs_link_audit_cases(keep_going):
    """Each case asserts the dead-link detector's exit and file:line contract."""
    failures = []
    # (name, files, argv, want_rc, required, absent)
    cases = [
        ("valid relative links, anchors and external URLs pass",
         DOCS_LINK_CLEAN, (), 0, ("PASS", "relative link"), ()),
        ("broken relative link is reported at file:line",
         DOCS_LINK_BROKEN, (), 1,
         ("README.md:4", "docs/missing-guide.md", "does not exist"),
         ("PASS",)),
        ("the Japanese README is scanned too",
         DOCS_LINK_BROKEN_JA, (), 1,
         ("README.ja.md:4", "docs/missing-guide.md"), ()),
        ("fenced and inline code spans are not links",
         DOCS_LINK_CODE, (), 0, ("PASS",),
         ("inline-missing.md", "nested-missing.md", "fenced-missing.md",
          "tilde-missing.md")),
        ("pre-release /releases/latest is flagged",
         DOCS_LINK_PRE_RELEASE, (), 1,
         ("README.md:3", "README.md:4", "releases/latest",
          "docs/operator-guide.md:3"),
         ("PASS",)),
        ("a broken HTML anchor is a broken link",
         DOCS_LINK_HTML, (), 1,
         ("docs/operator-guide.md:3", "../missing.md"), ()),
        ("a link leaving the repository root is flagged",
         DOCS_LINK_ESCAPE, (), 1,
         ("docs/operator-guide.md:3", "escapes the repository root"), ()),
        # A scan that finds no document reports zero broken links, so a wrong --root
        # has to be an error rather than the cleanest possible pass.
        ("a root with no documents is an error, not a pass",
         {}, (), 2, ("no documents",), ("PASS",)),
        ("--json exposes the clean report shape",
         DOCS_LINK_CLEAN, ("--json",), 0, (), ()),
        ("--json exposes every violation",
         DOCS_LINK_BROKEN, ("--json",), 1, (), ()),
    ]
    for name, files, argv, want_rc, markers, absent in cases:
        with tempfile.TemporaryDirectory(prefix="docs-link-audit-") as tmp:
            root = Path(tmp)
            docs_fixture(root, files)
            try:
                result = run_docs_link_audit(root, *argv)
                log = result.stdout + result.stderr
                assert result.returncode == want_rc, (
                    f"expected exit {want_rc}, got {result.returncode}\n{log}")
                for marker in markers:
                    assert marker in log, f"{marker!r} not in report\n{log}"
                for marker in absent:
                    assert marker not in log, (
                        f"{marker!r} was reported although it is not a link\n{log}")
                if "--json" in argv:
                    parsed = json.loads(result.stdout)
                    assert parsed["ok"] is (want_rc == 0), parsed
                    assert parsed["count"] == len(parsed["violations"]), parsed
                    assert {"root", "ok", "files", "links_checked",
                            "external_links", "violations", "count"} <= set(parsed), parsed
                    if want_rc == 0:
                        assert parsed["links_checked"] > 0, parsed
                        assert parsed["violations"] == [], parsed
                    for violation in parsed["violations"]:
                        assert {"kind", "file", "line", "target",
                                "reason"} <= set(violation), violation
                        assert isinstance(violation["line"], int), violation
            except (AssertionError, ValueError) as error:
                if not keep_going:
                    raise
                failures.append(name)
                print(f"docs link audit self-test: {name} FAIL\n{error}")
                continue
            print(f"docs link audit self-test: {name} PASS")
    return failures


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--script", default=None,
                        help="mutation_check.sh to exercise (default: this tree's)")
    parser.add_argument("--keep-going", action="store_true",
                        help="report every case instead of stopping at the first failure")
    options = parser.parse_args()

    failed = "running 1 test\ntest result: FAILED. 0 passed; 1 failed; 0 ignored"
    green = "running 1 test\ntest result: ok. 1 passed; 0 failed; 0 ignored"
    crash = "Segmentation fault (core dumped)"
    # Exactly one registered entry, so a stability scenario cannot bleed into the next entry.
    ONE = "sky_light_assembly_lights_through_an_opening"
    cases = [
        # Case 1 exercises all registered entries unfiltered against real src/*.rs anchors.
        ("assertion catches mutation", failed, 101, {}, True, "proved"),
        ("missing anchor", failed, 101,
         {"missing_anchor": True, "mutation_filter": "a_broken_chest_leaves_no_orphan_entry_across_a_save_and_load"},
         False, "SKIP"),
        ("ignored test", "test result: ok. 0 passed; 0 failed; 1 ignored", 0,
         {"mutation_filter": "pickup_"}, False, "PARK"),
        ("zero matching tests", "running 0 tests\ntest result: ok. 0 passed; 0 failed", 0,
         {"mutation_filter": "pickup_"}, False, "matched no test"),
        ("mutant stays green", green, 0,
         {"mutation_filter": "pickup_"}, False, "stayed green"),
        ("compile failure", "error[E0425]: missing function", 101,
         {"mutation_filter": "pickup_"}, False, "did not compile"),
        ("leftover mutation", failed, 101, {"leftover": True}, False, "refusing to run"),
        ("wire harness error", failed, 101,
         {"wire_error": True, "mutation_filter": "tests/gameplay_wire.py"}, False, "baseline control"),
        ("guessed executable", failed, 101,
         {"stale_artifact": True, "mutation_filter": "tests/gameplay_wire.py"}, False, "baseline control"),
        ("missing Cargo artifact", failed, 101,
         {"empty_artifact": True, "mutation_filter": "tests/gameplay_wire.py"}, False, "received 0"),
        ("unrelated failure is not proof", failed, 101,
         {"wrong_failure": True, "mutation_filter": "tests/gameplay_wire.py"}, False, "neither compiled"),
        ("red baseline", failed, 101,
         {"baseline_error": True, "mutation_filter": "pickup_"}, False, "baseline control"),
        ("red restored control", failed, 101,
         {"restored_error": True, "mutation_filter": "pickup_"}, False, "restored control"),
        ("selected mutations", failed, 101, {"mutation_filter": "pickup_"}, True, "proved"),
        ("empty mutation selection", failed, 101, {"mutation_filter": "not-a-real-contract"}, False, "0 proved"),
        # The stability re-run is classified by the same owner as the first run, so a second run
        # that did not report a failing test is an unproven result, not a catch (measured
        # 2026-11-16: a compile error and a SIGSEGV on the re-run were both recorded as proved).
        ("stable catch: fails twice", failed, 101,
         {"mutation_filter": ONE, "stability": 1, "repeat_output": failed}, True, "proved"),
        ("unstable catch: second run green", failed, 101,
         {"mutation_filter": ONE, "stability": 1, "repeat_output": green}, False,
         "the failure was a flake"),
        ("second run compile error is unproven", failed, 101,
         {"mutation_filter": ONE, "stability": 1,
          "repeat_output": "error[E0308]: mismatched types"}, False, "unproven"),
        ("second run harness crash is unproven", failed, 101,
         {"mutation_filter": ONE, "stability": 1, "repeat_output": crash}, False, "unproven"),
        ("second run selects no test is unproven", failed, 101,
         {"mutation_filter": ONE, "stability": 1,
          "repeat_output": "running 0 tests\ntest result: ok. 0 passed; 0 failed"}, False, "unproven"),
        ("stability is not a truthiness test", failed, 101,
         {"mutation_filter": ONE, "stability": 2}, False, "must be 0 or 1"),
        ("stability 0 is off, not on", failed, 101,
         {"mutation_filter": ONE, "stability": 0, "repeat_output": green}, True, "proved"),
        # Isolation: the work happens in a copy, an uncommitted source edit travels with it, and a
        # writer touching the source mid-copy stops the run instead of mixing two revisions.
        ("uncommitted source edit is carried into the copy", failed, 101,
         {"mutation_filter": "pickup_", "dirty": True}, True, "proved"),
        ("source moved while copying is refused", failed, 101,
         {"mutation_filter": "pickup_", "race_copy": True}, False,
         "changed while it was being copied"),
        # Added 2026-11-16, after the review of the isolation repair.
        #
        # R1: the copy has to carry what the *server* reads from its cwd. The wire config was not in
        # the input set, so the wire gates baselined a server with empty registries while the tree
        # they claimed to measure had the blob. The backend names the digest, so "a file exists" is
        # not enough to pass.
        ("copied wire config is the source's bytes", failed, 101,
         {"mutation_filter": "tests/gameplay_wire.py", "keep_logs": True}, True,
         "wire config: PASS " + WIRE_SHA),
        # R2: the old recursion marker was an entry point - exporting it skipped the snapshot and put
        # the campaign back on the live tree with the caller's target.
        ("an inherited snapshot root is refused", failed, 101,
         {"external_snapshot_root": True, "refusal": True}, False, "not an entry"),
        # R3: a snapshot parent that is only lexically outside the source.
        ("snapshot parent symlinked into the source is refused", failed, 101,
         {"snapshot_parent_alias": True, "refusal": True}, False, "inside the tree it copies"),
        # R3: a symlink in the inputs would let the mutant be written through the link.
        ("a symlink in the inputs is refused", failed, 101,
         {"symlink_input": True, "refusal": True}, False, "contain symlinks"),
        # R4: a hash backend that fails is not a matching copy. Two shapes: a complete-looking
        # manifest with a non-zero status, and no output at all. The old script compared the empty
        # or partial answers and started the campaign.
        ("a failed hash status is not a matching copy", failed, 101,
         {"hash_fail": "status", "refusal": True}, False, "could not be taken"),
        ("an empty failed manifest is not a matching copy", failed, 101,
         {"hash_fail": "silent", "refusal": True}, False, "could not be taken"),
    ]
    failures = []
    for name, output, status, kwargs, success, marker in cases:
        kwargs = dict(kwargs)
        kwargs.setdefault("script", options.script)
        try:
            rc, log, _ = run_case(output, status, **kwargs)
            assert (rc == 0) == success, f"unexpected exit {rc}\n{log}"
            assert marker in log, f"failure reason is not visible\n{log}"
        except AssertionError as error:
            if not options.keep_going:
                raise
            failures.append(name)
            print(f"gate self-test: {name} FAIL\n{error}")
            continue
        print(f"gate self-test: {name} PASS")

    # A killed run is the case a trap cannot cover: the mutant and its backup stay in the private
    # snapshot, and the source tree is still the one that was there before.
    try:
        rc, log, journal = run_case(failed, 101, script=options.script, mutation_filter="pickup_",
                                    sigkill=True, sleep_while_mutated=10.0)
        assert rc != 0, f"a killed run must not report success\n{log}"
        assert any(e["mutated"] for e in journal), "the kill landed before any mutant ran"
    except AssertionError as error:
        if not options.keep_going:
            raise
        failures.append("sigkill leaves residue only in the private copy")
        print(f"gate self-test: sigkill leaves residue only in the private copy FAIL\n{error}")
    else:
        print("gate self-test: sigkill leaves residue only in the private copy PASS")

    failures.extend(f"wiring: {name}"
                    for name in wiring_audit_cases(options.keep_going))
    failures.extend(f"structural: {name}"
                    for name in structural_audit_cases(options.keep_going))
    failures.extend(f"vanilla-mechanics: {name}"
                    for name in vanilla_mechanics_audit_cases(options.keep_going))
    failures.extend(f"docs-links: {name}"
                    for name in docs_link_audit_cases(options.keep_going))

    if failures:
        print(f"gate self-test: {len(failures)} case(s) failed: {', '.join(failures)}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
