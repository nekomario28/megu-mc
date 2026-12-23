#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Hermetic checks for tools/install_macos.sh.

The installer is run under a fully controlled PATH: fake `uname` (Darwin),
`curl`/`wget` serving a prepared release directory, a fake `shasum` that
delegates to the host's sha256sum, and a fake `xattr` that records its calls.
That keeps the suite deterministic on a Linux test runner while still
exercising the macOS code paths (stdlib only).
"""

import hashlib
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
INSTALLER = ROOT / "tools" / "install_macos.sh"
VERSION = "v0.1.0-beta.21"
TARGET = "macos-universal"
ARCHIVE = f"megu-{TARGET}.tar.gz"
JAR = "megu-bootstrapper.jar"
API_URL = "https://api.github.com/repos/nekomario28/megu-mc/releases?per_page=20"
BASE_URL = (
    "https://github.com/nekomario28/megu-mc/releases/download/" f"{VERSION}"
)

# Real tools the script needs before it dies on a failing download or during
# extraction/verification; resolved from the usual binary directories.
REAL_TOOLS = (
    "sh", "env", "grep", "mktemp", "tar", "gzip", "awk", "sha256sum",
    "mkdir", "cp", "ln", "chmod", "rm", "cat", "tr", "sed", "dirname",
    "sleep", "date", "test",
)
TOOL_DIRS = ("/usr/bin", "/bin", "/usr/local/bin", "/sbin", "/usr/sbin")

FAKE_UNAME = """#!/bin/sh
if [ "$1" = "-s" ]; then
    printf '%s\\n' "$FAKE_UNAME_S"
else
    printf '%s\\n' "$FAKE_UNAME_M"
fi
"""

FAKE_CURL = """#!/bin/sh
out=""
url=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        -o)
            shift
            out="$1"
            ;;
        -H|--connect-timeout|--max-time)
            shift
            ;;
        http://*|https://*)
            url="$1"
            ;;
    esac
    shift
done
printf '%s\\n' "$url" >> "$CURL_LOG"
case "$url" in
    */releases\\?*)
        if [ -n "${RELEASES_JSON_FILE:-}" ] && [ -f "$RELEASES_JSON_FILE" ]; then
            cp "$RELEASES_JSON_FILE" "$out" && exit 0
        fi
        exit 1
        ;;
esac
if [ -n "${FIXTURE_DIR:-}" ] && [ -f "${FIXTURE_DIR}/${url##*/}" ]; then
    cp "${FIXTURE_DIR}/${url##*/}" "$out" && exit 0
fi
exit 1
"""

FAKE_WGET = """#!/bin/sh
out=""
url=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        -q)
            ;;
        -O)
            shift
            out="$1"
            ;;
        http://*|https://*)
            url="$1"
            ;;
    esac
    shift
done
printf '%s\\n' "$url" >> "$WGET_LOG"
case "$url" in
    */releases\\?*)
        if [ -n "${RELEASES_JSON_FILE:-}" ] && [ -f "$RELEASES_JSON_FILE" ]; then
            cp "$RELEASES_JSON_FILE" "$out" && exit 0
        fi
        exit 1
        ;;
esac
if [ -n "${FIXTURE_DIR:-}" ] && [ -f "${FIXTURE_DIR}/${url##*/}" ]; then
    cp "${FIXTURE_DIR}/${url##*/}" "$out" && exit 0
fi
exit 1
"""

# macOS ships `shasum -a 256 <file>`; the fake implements exactly that flag set
# by handing the digest work to the host's sha256sum.
FAKE_SHASUM = """#!/bin/sh
if [ "$1" != "-a" ] || [ "$2" != "256" ]; then
    printf 'fake shasum: unsupported flags: %s\\n' "$*" >&2
    exit 2
fi
shift 2
exec sha256sum "$@"
"""

# Records `xattr -dr com.apple.quarantine <bundle>` so the test can prove the
# quarantine attribute is cleared instead of leaving Gatekeeper to block the
# verified binaries.
FAKE_XATTR = """#!/bin/sh
printf '%s\\n' "$*" >> "$XATTR_LOG"
exit 0
"""

# A bundle installer that records its argv, one argument per line.
FAKE_ARGV_INSTALLER = """#!/bin/sh
for arg in "$@"; do
    printf '%s\\n' "$arg"
done > "$INSTALLER_ARGV_LOG"
exit 0
"""


def _link_real_tools(bin_dir):
    for tool in REAL_TOOLS:
        for directory in TOOL_DIRS:
            source = Path(directory) / tool
            if source.exists():
                os.symlink(source, bin_dir / tool)
                break


def _sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def _write_release_fixture(fixture_dir, binaries, jar=b"fake-jar", version=VERSION):
    """Write a fake macOS release under `fixture_dir`.

    `binaries` is a sequence of (name, body, mode) triples packed into
    `megu-macos-universal.tar.gz` under `megu-<version>-macos-universal/`,
    next to a fake bootstrapper jar and SHA256SUMS files carrying the real
    digests, so the installer's verification stage passes offline.
    """
    bundle = f"megu-{version}-{TARGET}"
    staging = fixture_dir / "_staging" / bundle
    staging.mkdir(parents=True)
    for name, body, mode in binaries:
        path = staging / name
        path.write_text(body, encoding="utf-8")
        path.chmod(mode)
    archive = fixture_dir / ARCHIVE
    with tarfile.open(archive, "w:gz") as tar:
        tar.add(staging, arcname=bundle)
    jar_path = fixture_dir / JAR
    jar_path.write_bytes(jar)
    text = (
        f"{_sha256(archive)}  {ARCHIVE}\n"
        f"{_sha256(jar_path)}  {JAR}\n"
    )
    (fixture_dir / "SHA256SUMS.txt").write_text(text, encoding="utf-8")
    (fixture_dir / "SHA256SUMS-all.txt").write_text(text, encoding="utf-8")


def _installer_body():
    return FAKE_ARGV_INSTALLER


class MacProbe:
    """Sandboxed run of tools/install_macos.sh inside `work`."""

    def probe(
        self,
        work,
        uname_s="Darwin",
        uname_m="arm64",
        downloader="curl",
        shasum=True,
        fixtures=None,
        installer_args=(),
        xattr=True,
        env_extra=None,
    ):
        bin_dir = work / "bin"
        bin_dir.mkdir()
        scripts = [("uname", FAKE_UNAME)]
        if shasum:
            scripts.append(("shasum", FAKE_SHASUM))
        if xattr:
            scripts.append(("xattr", FAKE_XATTR))
        if downloader in ("curl", "both"):
            scripts.append(("curl", FAKE_CURL))
        if downloader in ("wget", "both"):
            scripts.append(("wget", FAKE_WGET))
        for name, body in scripts:
            path = bin_dir / name
            path.write_text(body, encoding="utf-8")
            path.chmod(0o755)
        _link_real_tools(bin_dir)

        home = work / "home"
        home.mkdir()
        tmp_root = work / "tmp"
        tmp_root.mkdir()
        curl_log = work / "curl.log"
        wget_log = work / "wget.log"
        argv_log = work / "installer-argv.log"
        xattr_log = work / "xattr.log"
        env = {
            "PATH": str(bin_dir),
            "HOME": str(home),
            "TMPDIR": str(tmp_root),
            "CURL_LOG": str(curl_log),
            "WGET_LOG": str(wget_log),
            "INSTALLER_ARGV_LOG": str(argv_log),
            "XATTR_LOG": str(xattr_log),
            "FAKE_UNAME_M": uname_m,
            "FAKE_UNAME_S": uname_s,
        }
        if fixtures is not None:
            env["FIXTURE_DIR"] = str(fixtures)
        if env_extra:
            env.update(env_extra)
        result = subprocess.run(
            ["sh", str(INSTALLER), *installer_args],
            env=env,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=30,
        )

        def read(path):
            return (
                path.read_text(encoding="utf-8").splitlines()
                if path.exists()
                else []
            )

        return {
            "result": result,
            "requests": read(curl_log) + read(wget_log),
            "argv": read(argv_log),
            "xattr": read(xattr_log),
            "tmp_leftovers": list(tmp_root.iterdir()),
            "home_leftovers": list(home.iterdir()),
        }


class InstallMacosTest(unittest.TestCase, MacProbe):
    def run_script(self, **kwargs):
        with tempfile.TemporaryDirectory(prefix="megu-install-macos-") as tmp:
            work = Path(tmp)
            fixtures = work / "fixtures"
            fixtures.mkdir()
            _write_release_fixture(
                fixtures,
                [
                    ("megu", "#!/bin/sh\nexit 0\n", 0o755),
                    ("megu-client-gpu", "#!/bin/sh\nexit 0\n", 0o755),
                    ("megu-installer", _installer_body(), 0o755),
                ],
            )
            if "fixtures" not in kwargs:
                kwargs["fixtures"] = fixtures
            return self.probe(work, **kwargs)

    def test_darwin_installs_verified_universal_bundle(self):
        run = self.run_script()
        result = run["result"]
        self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
        self.assertIn(
            "Complete! Open Minecraft Launcher and select 'Megu (1.21.1)'.",
            result.stdout,
        )
        self.assertEqual(
            run["requests"],
            [
                API_URL,
                f"{BASE_URL}/SHA256SUMS.txt",
                f"{BASE_URL}/{ARCHIVE}",
                f"{BASE_URL}/{JAR}",
            ],
        )
        argv = run["argv"]
        self.assertEqual(argv[0], "client", argv)
        self.assertIn("--no-runtime-data", argv)
        self.assertEqual(argv.count("--bootstrap-jar"), 1, argv)
        self.assertTrue(
            argv[argv.index("--bootstrap-jar") + 1].endswith(
                f"/{JAR}"
            ),
            argv,
        )
        self.assertEqual(argv.count("--client-bin"), 1, argv)
        self.assertTrue(
            argv[argv.index("--client-bin") + 1].endswith(
                f"/megu-{VERSION}-{TARGET}/megu-client-gpu"
            ),
            argv,
        )

    def test_resolves_latest_published_release_from_github_api(self):
        newer = "v0.1.0-beta.99"
        with tempfile.TemporaryDirectory(prefix="megu-install-macos-latest-") as tmp:
            work = Path(tmp)
            fixtures = work / "fixtures"
            fixtures.mkdir()
            _write_release_fixture(
                fixtures,
                [
                    ("megu", "#!/bin/sh\nexit 0\n", 0o755),
                    ("megu-client-gpu", "#!/bin/sh\nexit 0\n", 0o755),
                    ("megu-installer", _installer_body(), 0o755),
                ],
                version=newer,
            )
            releases_json = work / "releases.json"
            releases_json.write_text(
                "["
                '{"tag_name":"v0.1.0-beta.120","draft":true,"assets":['
                '{"name":"megu-macos-universal.tar.gz"},{"name":"megu-bootstrapper.jar"}]},'
                f'{{"tag_name":"{newer}","draft":false,"assets":['
                '{"name":"megu-macos-universal.tar.gz"},{"name":"megu-bootstrapper.jar"}]}'
                "]",
                encoding="utf-8",
            )
            run = self.probe(
                work,
                fixtures=fixtures,
                env_extra={"RELEASES_JSON_FILE": str(releases_json)},
            )
        self.assertEqual(
            run["result"].returncode, 0,
            run["result"].stderr + run["result"].stdout,
        )
        self.assertIn(f"Downloading Megu {newer} ({TARGET})", run["result"].stdout)
        self.assertIn(
            f"https://github.com/nekomario28/megu-mc/releases/download/{newer}/{ARCHIVE}",
            run["requests"],
        )

    def test_quarantine_attribute_is_cleared(self):
        run = self.run_script()
        self.assertEqual(
            run["result"].returncode, 0, run["result"].stderr
        )
        self.assertEqual(len(run["xattr"]), 1, run["xattr"])
        call = run["xattr"][0]
        self.assertIn("-dr com.apple.quarantine", call)
        self.assertIn(f"megu-{VERSION}-{TARGET}", call)

    def test_temp_directory_and_home_are_left_clean(self):
        run = self.run_script()
        self.assertEqual(
            run["result"].returncode, 0, run["result"].stderr
        )
        self.assertEqual(run["tmp_leftovers"], [], "temp dir not cleaned up")
        self.assertEqual(
            run["home_leftovers"], [], "installer touched $HOME"
        )

    def test_checksum_mismatch_fails_closed_before_running(self):
        with tempfile.TemporaryDirectory(prefix="megu-install-macos-") as tmp:
            work = Path(tmp)
            fixtures = work / "fixtures"
            fixtures.mkdir()
            _write_release_fixture(
                fixtures,
                [("megu-installer", _installer_body(), 0o755)],
            )
            # The sums still list the original jar digest, not these bytes.
            (fixtures / JAR).write_bytes(b"tampered")
            run = self.probe(work, fixtures=fixtures)
        self.assertEqual(run["result"].returncode, 1)
        self.assertIn(
            f"SHA-256 verification failed for {JAR}", run["result"].stderr
        )
        self.assertEqual(run["argv"], [], "installer ran on unverified bytes")

    def test_checksum_lines_must_be_exactly_one(self):
        for mutate, needle in (
            (
                lambda text: text.replace(
                    f"{JAR}\n", "deadbeef  other.jar\n"
                ),
                f"exactly one checksum for {JAR}",
            ),
            (
                lambda text: text + text.splitlines()[0] + "\n",
                f"exactly one checksum for {ARCHIVE}",
            ),
        ):
            with self.subTest(needle=needle):
                with tempfile.TemporaryDirectory(
                    prefix="megu-install-macos-"
                ) as tmp:
                    work = Path(tmp)
                    fixtures = work / "fixtures"
                    fixtures.mkdir()
                    _write_release_fixture(
                        fixtures,
                        [("megu-installer", _installer_body(), 0o755)],
                    )
                    sums = fixtures / "SHA256SUMS.txt"
                    sums.write_text(
                        mutate(sums.read_text(encoding="utf-8")),
                        encoding="utf-8",
                    )
                    run = self.probe(work, fixtures=fixtures)
                self.assertEqual(run["result"].returncode, 1)
                self.assertIn(needle, run["result"].stderr)
                self.assertEqual(run["argv"], [])

    def test_non_darwin_host_is_rejected(self):
        run = self.run_script(uname_s="Linux")
        self.assertEqual(run["result"].returncode, 1)
        self.assertIn("this installer targets macOS", run["result"].stderr)
        self.assertIn("Linux", run["result"].stderr)
        self.assertEqual(run["requests"], [])

    def test_sha256sum_fallback_without_shasum(self):
        run = self.run_script(shasum=False)
        self.assertEqual(
            run["result"].returncode, 0,
            run["result"].stderr + run["result"].stdout,
        )
        self.assertIn("Complete!", run["result"].stdout)

    def test_wget_only_host_downloads_release(self):
        run = self.run_script(downloader="wget")
        self.assertEqual(
            run["result"].returncode, 0,
            run["result"].stderr + run["result"].stdout,
        )
        self.assertIn(f"{BASE_URL}/{ARCHIVE}", run["requests"])

    def test_explicit_runtime_data_flags_are_not_shadowed(self):
        for flags in (
            ("--accept-eula",),
            ("--download-vanilla-server",),
            ("--vanilla-server-jar", "/tmp/vanilla-server.jar"),
            ("--vanilla-client-jar", "/tmp/vanilla-client.jar"),
            ("--no-runtime-data",),
        ):
            with self.subTest(flags=flags):
                run = self.run_script(installer_args=("client", *flags))
                self.assertEqual(
                    run["result"].returncode, 0,
                    run["result"].stderr + run["result"].stdout,
                )
                argv = run["argv"]
                self.assertEqual(argv[0], "client", argv)
                if "--no-runtime-data" in flags:
                    self.assertEqual(argv.count("--no-runtime-data"), 1, argv)
                else:
                    self.assertNotIn("--no-runtime-data", argv)

    def test_prism_mode_reports_prism(self):
        run = self.run_script(installer_args=("prism",))
        self.assertEqual(
            run["result"].returncode, 0,
            run["result"].stderr + run["result"].stdout,
        )
        self.assertEqual(run["argv"][0], "prism", run["argv"])
        self.assertIn("--no-runtime-data", run["argv"])
        self.assertIn("Prism Launcher", run["result"].stdout)

    def test_uninstall_is_forwarded_untouched(self):
        run = self.run_script(installer_args=("uninstall",))
        self.assertEqual(
            run["result"].returncode, 0,
            run["result"].stderr + run["result"].stdout,
        )
        self.assertEqual(run["argv"], ["uninstall"])

    def test_installer_failure_is_reported_with_exit_code(self):
        with tempfile.TemporaryDirectory(prefix="megu-install-macos-") as tmp:
            work = Path(tmp)
            fixtures = work / "fixtures"
            fixtures.mkdir()
            _write_release_fixture(
                fixtures,
                [("megu-installer", "#!/bin/sh\nexit 3\n", 0o755)],
            )
            run = self.probe(work, fixtures=fixtures)
        self.assertEqual(run["result"].returncode, 1)
        self.assertIn("megu-installer failed (exit 3)", run["result"].stderr)
        self.assertNotIn("Complete!", run["result"].stdout)

    def test_bundle_without_gpu_client_omits_client_bin(self):
        with tempfile.TemporaryDirectory(prefix="megu-install-macos-") as tmp:
            work = Path(tmp)
            fixtures = work / "fixtures"
            fixtures.mkdir()
            _write_release_fixture(
                fixtures, [("megu-installer", _installer_body(), 0o755)]
            )
            run = self.probe(work, fixtures=fixtures)
        self.assertEqual(
            run["result"].returncode, 0,
            run["result"].stderr + run["result"].stdout,
        )
        self.assertNotIn("--client-bin", run["argv"])

    def test_bundle_without_installer_fails_closed(self):
        with tempfile.TemporaryDirectory(prefix="megu-install-macos-") as tmp:
            work = Path(tmp)
            fixtures = work / "fixtures"
            fixtures.mkdir()
            _write_release_fixture(
                fixtures, [("megu", "#!/bin/sh\nexit 0\n", 0o755)]
            )
            run = self.probe(work, fixtures=fixtures)
        self.assertEqual(run["result"].returncode, 1)
        self.assertIn("does not contain megu-installer", run["result"].stderr)

    def test_missing_http_client_fails_with_actionable_error(self):
        run = self.run_script(downloader="none")
        self.assertEqual(run["result"].returncode, 1)
        self.assertIn("neither curl nor wget", run["result"].stderr)

    def test_script_leaves_no_clutter_outside_the_launcher(self):
        """No application-folder copy, Dock/Desktop item or shell profile edit."""
        code = "\n".join(
            line
            for line in INSTALLER.read_text(encoding="utf-8").splitlines()
            if not line.lstrip().startswith("#")
        )
        for forbidden in (
            "/Applications",
            "Dock",
            ".zshrc",
            ".bash_profile",
            ".profile",
            "launchctl",
            "defaults write",
            "osascript",
        ):
            self.assertNotIn(forbidden, code)
        self.assertIn("trap cleanup EXIT INT TERM", code)
        self.assertIn('rm -rf "$WORK"', code)


if __name__ == "__main__":
    unittest.main()
