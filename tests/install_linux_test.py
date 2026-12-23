#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Architecture/libc/HTTP-tool selection checks for tools/install_linux.sh.

Runs the installer under a fully controlled PATH: fake `uname`, `ldd`, `curl`
and `wget` scripts plus symlinks to the real tools the script needs, so the
tests are deterministic on glibc, musl and minimal hosts alike (stdlib only).
"""

import hashlib
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
INSTALLER = ROOT / "tools" / "install_linux.sh"
VERSION = "v0.1.0-beta.21"

# The four universal bundles publish under versionless asset names; every
# opt-in extra lane keeps the versioned per-target name.
UNIFIED_TARGETS = ("linux-x64", "linux-arm64")

# Real tools the script may invoke before it dies on the (failing) fake
# download; resolved from the usual binary directories at probe time. `mv`
# backs the atomic binary replacement and `readlink`/`ls` the legacy symlink
# inspection, so the sandboxed PATH must provide them too.
REAL_TOOLS = (
    "sh", "env", "grep", "mktemp", "tar", "gzip", "awk", "sha256sum",
    "mkdir", "cp", "mv", "ln", "chmod", "rm", "rmdir", "cat", "tr", "sed",
    "dirname", "sleep", "test", "date", "readlink", "ls", "find",
)
TOOL_DIRS = ("/usr/bin", "/bin", "/usr/local/bin", "/sbin", "/usr/sbin")

FAKE_UNAME = """#!/bin/sh
if [ "$1" = "-s" ]; then
    printf '%s\\n' "$FAKE_UNAME_S"
else
    printf '%s\\n' "$FAKE_UNAME_M"
fi
"""

# `ldd --version` reports the libc family; the installer greps for "musl".
FAKE_LDD = """#!/bin/sh
printf '%s\\n' "ldd ($FAKE_LIBC_STRING) $FAKE_LIBC_VERSION"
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
case "$url" in
    *SHA256SUMS*.txt)
        printf '0000000000000000000000000000000000000000000000000000000000000000  megu-bootstrapper.jar\\n' > "$out"
        ;;
    *)
        exit 1
        ;;
esac
"""

# BusyBox-style wget: `wget -q -O <out> <url>`.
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
case "$url" in
    *SHA256SUMS*.txt)
        printf '0000000000000000000000000000000000000000000000000000000000000000  megu-bootstrapper.jar\\n' > "$out"
        ;;
    *)
        exit 1
        ;;
esac
"""

# A bundle-installed megu-installer that records its own argv, one argument
# per line, so the tests can prove exactly what the wrapper script forwarded
# (and that it never repeats a flag the installer rejects as a duplicate).
FAKE_ARGV_INSTALLER = """#!/bin/sh
for arg in "$@"; do
    printf '%s\\n' "$arg"
done > "$INSTALLER_ARGV_LOG"
exit 0
"""

# Flags that make megu-installer generate or consume 1.21.1 runtime data; it
# rejects them combined with --no-runtime-data, so the wrapper only adds
# --no-runtime-data when none of these is present. Value-taking flags carry a
# sample path.
RUNTIME_DATA_ARGS = (
    ("--accept-eula",),
    ("--download-vanilla-server",),
    ("--vanilla-server-jar", "/tmp/vanilla-server.jar"),
    ("--vanilla-client-jar", "/tmp/vanilla-client.jar"),
    ("--no-runtime-data",),
)


def _link_real_tools(bin_dir):
    for tool in REAL_TOOLS:
        for directory in TOOL_DIRS:
            source = Path(directory) / tool
            if source.exists():
                os.symlink(source, bin_dir / tool)
                break


def _asset_name(target, version=VERSION):
    if target in UNIFIED_TARGETS:
        return f"megu-{target}.tar.gz"
    return f"megu-{version}-{target}.tar.gz"


def _release_url(target, version=VERSION):
    return (
        "https://github.com/nekomario28/megu-mc/releases/download/"
        f"{version}/{_asset_name(target, version)}"
    )


def _write_release_fixture(fixture_dir, target, binaries, version=VERSION):
    """Write a fake release under `fixture_dir`: the target's bundle
    tarball containing `binaries` (name/body/mode triples), a fake
    bootstrapper JAR, and SHA256SUMS.txt with *real* digests so the
    installer's `sha256sum -c` stage passes offline. Repeated calls (e.g.
    the split musl server + client halves) accumulate into one sums file.
    The tarball always extracts to `megu-<version>-<target>/` even though
    the unified bundles publish under versionless asset names.
    """
    bundle = f"megu-{version}-{target}"
    staging = fixture_dir / "_staging" / bundle
    staging.mkdir(parents=True)
    for name, body, mode in binaries:
        path = staging / name
        path.write_text(body, encoding="utf-8")
        path.chmod(mode)
    archive = fixture_dir / _asset_name(target, version)
    with tarfile.open(archive, "w:gz") as tar:
        tar.add(staging, arcname=bundle)
    jar = fixture_dir / "megu-bootstrapper.jar"
    jar.write_bytes(b"fake-jar")

    def sha256(path):
        return hashlib.sha256(path.read_bytes()).hexdigest()

    entries = {}
    for sums_name in ("SHA256SUMS.txt", "SHA256SUMS-all.txt"):
        sums = fixture_dir / sums_name
        if sums.exists():
            for line in sums.read_text(encoding="utf-8").splitlines():
                digest, _, name = line.partition("  ")
                if name:
                    entries[name] = digest
    entries[archive.name] = sha256(archive)
    entries[jar.name] = sha256(jar)
    text = "".join(f"{digest}  {name}\n" for name, digest in entries.items())
    (fixture_dir / "SHA256SUMS.txt").write_text(text, encoding="utf-8")
    (fixture_dir / "SHA256SUMS-all.txt").write_text(text, encoding="utf-8")


def run_installer(
    work,
    uname_m,
    uname_s,
    libc,
    downloader,
    megu_target,
    installer_args,
    fixtures,
    env_extra=None,
):
    """Run tools/install_linux.sh inside `work` with a fully faked PATH."""
    bin_dir = work / "bin"
    bin_dir.mkdir()
    for name, body in (("uname", FAKE_UNAME), ("ldd", FAKE_LDD)):
        path = bin_dir / name
        path.write_text(body, encoding="utf-8")
        path.chmod(0o755)
    if downloader in ("curl", "both"):
        path = bin_dir / "curl"
        path.write_text(FAKE_CURL, encoding="utf-8")
        path.chmod(0o755)
    if downloader in ("wget", "both"):
        path = bin_dir / "wget"
        path.write_text(FAKE_WGET, encoding="utf-8")
        path.chmod(0o755)
    _link_real_tools(bin_dir)

    curl_log = work / "curl.log"
    wget_log = work / "wget.log"
    env = {
        "PATH": str(bin_dir),
        "HOME": str(work / "home"),
        "CURL_LOG": str(curl_log),
        "WGET_LOG": str(wget_log),
        "FAKE_UNAME_M": uname_m,
        "FAKE_UNAME_S": uname_s,
        "FAKE_LIBC_STRING": "musl libc" if libc == "musl" else "GNU libc",
        "FAKE_LIBC_VERSION": "1.2.5" if libc == "musl" else "2.35",
    }
    if megu_target is not None:
        env["MEGU_TARGET"] = megu_target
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
        timeout=15,
    )
    curl_requests = (
        curl_log.read_text(encoding="utf-8").splitlines()
        if curl_log.exists()
        else []
    )
    wget_requests = (
        wget_log.read_text(encoding="utf-8").splitlines()
        if wget_log.exists()
        else []
    )
    return result, curl_requests, wget_requests


class InstallLinuxArchitectureTest(unittest.TestCase):
    def probe(
        self,
        uname_m,
        uname_s="Linux",
        libc="gnu",
        downloader="curl",
        megu_target=None,
        installer_args=("--binaries-only",),
        fixtures=None,
        work=None,
        env_extra=None,
    ):
        """Run the installer; return (result, curl_requests, wget_requests).

        downloader: "curl" | "wget" | "both" | "none" controls which fake
        HTTP clients exist in the sandboxed PATH. `fixtures` points the
        fake clients at a prepared release directory; `work` keeps the
        sandbox dir alive for post-run filesystem assertions.
        """
        if work is None:
            with tempfile.TemporaryDirectory(
                prefix="megu-install-arch-"
            ) as tmp:
                return run_installer(
                    Path(tmp), uname_m, uname_s, libc, downloader,
                    megu_target, installer_args, fixtures, env_extra,
                )
        return run_installer(
            Path(work), uname_m, uname_s, libc, downloader,
            megu_target, installer_args, fixtures, env_extra,
        )

    def test_installer_links_only_the_three_slim_release_binaries(self):
        text = INSTALLER.read_text(encoding="utf-8")
        self.assertIn("for bin in megu megu-client-gpu megu-installer; do", text)
        for dropped in (
            "megu-client ",
            "megu-mod-check",
            "megu-world-migrate",
            "megu-init",
            "megu-admin",
        ):
            self.assertNotIn(dropped, text)

    def test_client_binaries_are_replaced_through_the_atomic_helper(self):
        """`~/.minecraft/bin` copies must go through install_bin_atomic.

        A `cp -f` over a running megu-client-gpu is an open-for-write on an
        executing binary (ETXTBSY on Linux) and leaves a truncated file if it
        dies midway; a staged copy plus `mv -f` is a single rename(2).
        """
        text = INSTALLER.read_text(encoding="utf-8")
        self.assertIn("install_bin_atomic() {", text)
        helper = text[
            text.index("install_bin_atomic() {"):
            text.index("symlink_target() {")
        ]
        self.assertIn('cp -f "$_src" "$_tmp"', helper)
        self.assertIn('chmod 0755 "$_tmp"', helper)
        self.assertIn('mv -f "$_tmp" "$_dst"', helper)
        # Every megu-client-gpu / megu install into the launcher bin dir uses
        # the helper, and none writes into that directory with a bare cp.
        self.assertIn(
            'install_bin_atomic "${BUNDLE_DIR}/megu-client-gpu" '
            '"${MC_DIR}/bin/megu-client-gpu"',
            text,
        )
        self.assertIn(
            'install_bin_atomic "${BUNDLE_DIR}/megu" "${MC_DIR}/bin/megu"',
            text,
        )
        self.assertNotIn('cp -f "${BUNDLE_DIR}/megu" "${MC_DIR}/bin/', text)
        self.assertNotIn(
            'cp -f "${BUNDLE_DIR}/megu-client-gpu" "${MC_DIR}/bin/', text
        )

    def test_legacy_local_cleanup_is_wired_after_a_successful_install(self):
        """The ~/.local cleanup runs only after megu-installer succeeds, and
        only for non-staging installs."""
        text = INSTALLER.read_text(encoding="utf-8")
        self.assertIn("cleanup_legacy_local_links() {", text)
        invoke = text.index('"${BUNDLE_DIR}/megu-installer" "$@"')
        cleanup = text.index("cleanup_legacy_local_links\n", invoke)
        self.assertLess(invoke, cleanup)
        self.assertIn(
            'if [ "$STAGE_LOCAL" -eq 0 ]; then\n'
            "    cleanup_legacy_local_links\nfi",
            text,
        )
        # Only our own links (targets inside $INSTALL_ROOT) are removed; files
        # and foreign symlinks survive, and the root dir is only rmdir'd.
        body = text[
            text.index("cleanup_legacy_local_links() {"):
            text.index('"${BUNDLE_DIR}/megu-installer" "$@"')
        ]
        self.assertIn('[ -L "$_link" ] || continue', body)
        self.assertIn('"${INSTALL_ROOT}"/*) rm -f "$_link"', body)
        self.assertIn('rm -rf "${INSTALL_ROOT}"/megu-v*', body)
        self.assertIn('rmdir "$INSTALL_ROOT"', body)
        self.assertNotIn("rm -rf \"$BIN_DIR\"", body)
        self.assertNotIn("rm -rf \"${BIN_DIR}\"", body)

    def test_glibc_hosts_select_the_universal_bundles(self):
        for uname_m, target in (
            ("x86_64", "linux-x64"),
            ("amd64", "linux-x64"),
            ("aarch64", "linux-arm64"),
            ("arm64", "linux-arm64"),
        ):
            with self.subTest(uname_m=uname_m):
                result, curl_requests, wget_requests = self.probe(
                    uname_m, libc="gnu"
                )
                self.assertIn(f"({target})", result.stdout)
                self.assertIn(
                    _release_url(target), curl_requests + wget_requests)

    def test_musl_hosts_require_an_explicit_target_override(self):
        """The universal bundles are glibc builds; on musl the installer
        must refuse to pick one silently and point at MEGU_TARGET."""
        for uname_m in ("x86_64", "aarch64"):
            with self.subTest(uname_m=uname_m):
                result, curl_requests, wget_requests = self.probe(
                    uname_m, libc="musl"
                )
                self.assertEqual(result.returncode, 1)
                self.assertIn("musl libc detected", result.stderr)
                self.assertIn("MEGU_TARGET", result.stderr)
                self.assertIn("linux-x86_64-musl", result.stderr)
                self.assertIn("linux-arm64-musl", result.stderr)
                self.assertEqual(curl_requests + wget_requests, [])

    def test_explicit_musl_override_uses_versioned_extra_assets(self):
        """MEGU_TARGET=<lane>-musl pulls the versioned server half plus the
        matching -musl-client half and SHA256SUMS.txt — never the
        versionless universal asset names."""
        for uname_m, target in (
            ("x86_64", "linux-x86_64-musl"),
            ("aarch64", "linux-arm64-musl"),
        ):
            with self.subTest(target=target):
                with tempfile.TemporaryDirectory(
                    prefix="megu-install-musl-"
                ) as tmp:
                    work = Path(tmp)
                    fixtures = work / "fixtures"
                    fixtures.mkdir()
                    _write_release_fixture(
                        fixtures,
                        target,
                        [
                            ("megu", "#!/bin/sh\nexit 0\n", 0o755),
                            ("megu-installer", "#!/bin/sh\nexit 0\n", 0o755),
                        ],
                    )
                    _write_release_fixture(
                        fixtures,
                        f"{target}-client",
                        [
                            ("megu-client-gpu", "#!/bin/sh\nexit 0\n", 0o755),
                        ],
                    )
                    result, curl_requests, wget_requests = self.probe(
                        uname_m,
                        libc="musl",
                        megu_target=target,
                        fixtures=fixtures,
                        work=work,
                    )
                    self.assertEqual(
                        result.returncode, 0, result.stderr + result.stdout
                    )
                    self.assertIn(f"({target})", result.stdout)
                    requests = curl_requests + wget_requests
                    sums_url = (
                        "https://github.com/nekomario28/megu-mc/releases/download/"
                        f"{VERSION}/SHA256SUMS.txt"
                    )
                    self.assertIn(sums_url, requests)
                    self.assertIn(_release_url(target), requests)
                    self.assertIn(_release_url(f"{target}-client"), requests)
                    self.assertNotIn(
                        f"/{_asset_name('linux-x64')}", " ".join(requests)
                    )

    def test_wget_only_environment_downloads_release(self):
        result, curl_requests, wget_requests = self.probe(
            "x86_64", libc="gnu", downloader="wget"
        )
        self.assertIn("(linux-x64)", result.stdout)
        self.assertEqual(curl_requests, [])
        self.assertIn(_release_url("linux-x64"), wget_requests)

    def test_curl_is_preferred_and_wget_is_the_fallback(self):
        result, curl_requests, wget_requests = self.probe(
            "aarch64", downloader="both"
        )
        self.assertIn("(linux-arm64)", result.stdout)
        sums_url = (
            "https://github.com/nekomario28/megu-mc/releases/download/"
            f"{VERSION}/SHA256SUMS.txt"
        )
        # The first (sums) download succeeds via curl, so wget never sees it;
        # the failing archive fetch falls back to wget.
        self.assertIn(sums_url, curl_requests)
        self.assertNotIn(sums_url, wget_requests)
        self.assertIn(_release_url("linux-arm64"), curl_requests)
        self.assertIn(_release_url("linux-arm64"), wget_requests)

    def test_missing_http_client_fails_with_actionable_error(self):
        result, curl_requests, wget_requests = self.probe(
            "x86_64", downloader="none"
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("neither curl nor wget", result.stderr)
        self.assertIn("apk add wget", result.stderr)
        self.assertEqual(curl_requests + wget_requests, [])

    def test_megu_target_override_selects_artifact(self):
        result, curl_requests, _wget_requests = self.probe(
            "x86_64", libc="gnu", megu_target="linux-arm64"
        )
        self.assertIn("(linux-arm64)", result.stdout)
        self.assertIn(_release_url("linux-arm64"), curl_requests)

    def test_unsupported_architecture_lists_supported_targets(self):
        result, curl_requests, wget_requests = self.probe("riscv64")
        self.assertEqual(result.returncode, 1)
        self.assertIn("unsupported Linux architecture: riscv64", result.stderr)
        for needle in (
            "x86_64", "amd64", "linux-x64",
            "aarch64", "arm64", "linux-arm64",
            "linux-x86_64-musl", "MEGU_TARGET",
        ):
            self.assertIn(needle, result.stderr)
        self.assertEqual(curl_requests + wget_requests, [])

    def test_non_linux_os_is_rejected(self):
        result, curl_requests, wget_requests = self.probe("x86_64", uname_s="Darwin")
        self.assertEqual(result.returncode, 1)
        self.assertIn("this installer targets Linux", result.stderr)
        self.assertEqual(curl_requests + wget_requests, [])

    def test_musl_split_archives_install_gpu_client_from_client_half(self):
        """The static musl server bundle ships no `megu-client-gpu`; the
        installer must download the matching `-client` half and supply the
        dynamic musl GPU client from it."""
        with tempfile.TemporaryDirectory(prefix="megu-install-musl-") as tmp:
            work = Path(tmp)
            fixtures = work / "fixtures"
            fixtures.mkdir()
            _write_release_fixture(
                fixtures,
                "linux-x86_64-musl",
                [
                    ("megu", "#!/bin/sh\nexit 0\n", 0o755),
                    ("megu-installer", "#!/bin/sh\nexit 0\n", 0o755),
                ],
            )
            _write_release_fixture(
                fixtures,
                "linux-x86_64-musl-client",
                [
                    ("megu-client-gpu", "#!/bin/sh\nexit 0\n", 0o755),
                ],
            )
            result, _, _ = self.probe(
                "x86_64",
                libc="musl",
                megu_target="linux-x86_64-musl",
                installer_args=("client",),
                fixtures=fixtures,
                work=work,
            )
            self.assertEqual(
                result.returncode, 0, result.stderr + result.stdout
            )
            self.assertNotIn("megu-client-gpu not included", result.stdout)
            self.assertIn("Complete!", result.stdout)
            mc_bin = work / "home" / ".minecraft" / "bin"
            self.assertTrue((mc_bin / "megu").is_file())
            self.assertTrue((mc_bin / "megu-client-gpu").is_file())
            self.assertTrue(
                os.access(mc_bin / "megu-client-gpu", os.X_OK)
            )

    def test_musl_client_archive_missing_gpu_client_fails_clearly(self):
        """When the `-client` half of a musl release lacks
        `megu-client-gpu`, the installer must die with a clear error
        instead of silently installing a clientless bundle."""
        with tempfile.TemporaryDirectory(prefix="megu-install-musl-") as tmp:
            work = Path(tmp)
            fixtures = work / "fixtures"
            fixtures.mkdir()
            _write_release_fixture(
                fixtures,
                "linux-x86_64-musl",
                [
                    ("megu", "#!/bin/sh\nexit 0\n", 0o755),
                    ("megu-installer", "#!/bin/sh\nexit 0\n", 0o755),
                ],
            )
            _write_release_fixture(
                fixtures,
                "linux-x86_64-musl-client",
                [
                    ("megu-readme", "client half without gpu binary\n", 0o644),
                ],
            )
            result, _, _ = self.probe(
                "x86_64",
                libc="musl",
                megu_target="linux-x86_64-musl",
                installer_args=("client",),
                fixtures=fixtures,
                work=work,
            )
            self.assertEqual(result.returncode, 1)
            self.assertIn(
                "expected dynamic musl client", result.stderr
            )

    def test_bundle_without_gpu_client_skips_copy_gracefully(self):
        """A bundle that ships no `megu-client-gpu` exercises the guarded
        copy: it must note the skip and finish instead of dying on `cp`,
        while the rest of the client install still lands."""
        with tempfile.TemporaryDirectory(prefix="megu-install-nogpu-") as tmp:
            work = Path(tmp)
            fixtures = work / "fixtures"
            fixtures.mkdir()
            _write_release_fixture(
                fixtures,
                "linux-x64",
                [
                    ("megu", "#!/bin/sh\nexit 0\n", 0o755),
                    ("megu-installer", "#!/bin/sh\nexit 0\n", 0o755),
                ],
            )
            result, _, _ = self.probe(
                "x86_64",
                libc="gnu",
                installer_args=("client",),
                fixtures=fixtures,
                work=work,
            )
            self.assertEqual(
                result.returncode, 0, result.stderr + result.stdout
            )
            self.assertIn("megu-client-gpu not included", result.stdout)
            self.assertIn("Complete!", result.stdout)
            mc_bin = work / "home" / ".minecraft" / "bin"
            self.assertTrue((mc_bin / "megu").is_file())
            self.assertFalse((mc_bin / "megu-client-gpu").exists())

    def test_universal_bundle_installs_gpu_client_binary(self):
        """A universal bundle that ships `megu-client-gpu` installs it into
        `~/.minecraft/bin` executable, with no skip note."""
        with tempfile.TemporaryDirectory(prefix="megu-install-glibc-") as tmp:
            work = Path(tmp)
            fixtures = work / "fixtures"
            fixtures.mkdir()
            _write_release_fixture(
                fixtures,
                "linux-x64",
                [
                    ("megu", "#!/bin/sh\nexit 0\n", 0o755),
                    ("megu-client-gpu", "#!/bin/sh\nexit 0\n", 0o755),
                    ("megu-installer", "#!/bin/sh\nexit 0\n", 0o755),
                ],
            )
            result, _, _ = self.probe(
                "x86_64",
                libc="gnu",
                installer_args=("client",),
                fixtures=fixtures,
                work=work,
            )
            self.assertEqual(
                result.returncode, 0, result.stderr + result.stdout
            )
            self.assertNotIn("megu-client-gpu not included", result.stdout)
            mc_bin = work / "home" / ".minecraft" / "bin"
            gpu_client = mc_bin / "megu-client-gpu"
            self.assertTrue(gpu_client.is_file())
            self.assertTrue(os.access(gpu_client, os.X_OK))
            self.assertTrue((mc_bin / "megu").is_file())

    def test_resolves_latest_published_release_from_github_api(self):
        """Without MEGU_VERSION, the script queries GitHub Releases, skips
        drafts and incomplete tags, and installs the highest SemVer tag."""
        newer = "v0.1.0-beta.99"
        with tempfile.TemporaryDirectory(prefix="megu-install-latest-") as tmp:
            work = Path(tmp)
            fixtures = work / "fixtures"
            fixtures.mkdir()
            _write_release_fixture(
                fixtures,
                "linux-x64",
                [
                    ("megu", "#!/bin/sh\nexit 0\n", 0o755),
                    ("megu-client-gpu", "#!/bin/sh\nexit 0\n", 0o755),
                    ("megu-installer", "#!/bin/sh\nexit 0\n", 0o755),
                ],
                version=newer,
            )
            releases_json = work / "releases.json"
            releases_json.write_text(
                "["
                '{"tag_name":"v0.1.0-beta.120","draft":true,"assets":['
                '{"name":"megu-linux-x64.tar.gz"},{"name":"megu-bootstrapper.jar"}]},'
                '{"tag_name":"v0.1.0-beta.110","draft":false,"assets":['
                '{"name":"megu-linux-x64.tar.gz"}]},'
                f'{{"tag_name":"{newer}","draft":false,"assets":['
                '{"name":"megu-linux-x64.tar.gz"},{"name":"megu-bootstrapper.jar"}]},'
                '{"tag_name":"v0.1.0-beta.9","draft":false,"assets":['
                '{"name":"megu-linux-x64.tar.gz"},{"name":"megu-bootstrapper.jar"}]}'
                "]",
                encoding="utf-8",
            )
            result, curl_requests, _ = self.probe(
                "x86_64",
                libc="gnu",
                installer_args=("client",),
                fixtures=fixtures,
                work=work,
                env_extra={"RELEASES_JSON_FILE": str(releases_json)},
            )
            self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
            self.assertIn(f"Downloading Megu {newer} (linux-x64)", result.stdout)
            self.assertIn(_release_url("linux-x64", version=newer), curl_requests)

    def test_explicit_megu_version_skips_github_api_lookup(self):
        pinned = "v0.1.0-beta.42"
        with tempfile.TemporaryDirectory(prefix="megu-install-pin-") as tmp:
            work = Path(tmp)
            fixtures = work / "fixtures"
            fixtures.mkdir()
            _write_release_fixture(
                fixtures,
                "linux-x64",
                [
                    ("megu", "#!/bin/sh\nexit 0\n", 0o755),
                    ("megu-client-gpu", "#!/bin/sh\nexit 0\n", 0o755),
                    ("megu-installer", "#!/bin/sh\nexit 0\n", 0o755),
                ],
                version=pinned,
            )
            result, curl_requests, _ = self.probe(
                "x86_64",
                libc="gnu",
                installer_args=("client",),
                fixtures=fixtures,
                work=work,
                env_extra={"MEGU_VERSION": pinned},
            )
            self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
            self.assertFalse(
                any("/releases?" in url for url in curl_requests),
                curl_requests,
            )
            self.assertIn(_release_url("linux-x64", version=pinned), curl_requests)


class InstallLinuxLauncherArgsTest(unittest.TestCase):
    """What the wrapper forwards to megu-installer.

    The bundle's megu-installer is a fake that records its own argv, so these
    pin the single-command install path: a bare `sh install_linux.sh` must
    reach the installer as an explicit multiplayer-only client install, and an
    explicit runtime-data request must never be shadowed (megu-installer
    rejects --no-runtime-data combined with those flags).
    """

    def install(self, *installer_args, gpu_client=True):
        """Return (result, argv forwarded to megu-installer)."""
        with tempfile.TemporaryDirectory(prefix="megu-install-args-") as tmp:
            work = Path(tmp)
            fixtures = work / "fixtures"
            fixtures.mkdir()
            binaries = [
                ("megu", "#!/bin/sh\nexit 0\n", 0o755),
                ("megu-installer", FAKE_ARGV_INSTALLER, 0o755),
            ]
            if gpu_client:
                binaries.append(
                    ("megu-client-gpu", "#!/bin/sh\nexit 0\n", 0o755)
                )
            _write_release_fixture(fixtures, "linux-x64", binaries)
            argv_log = work / "installer-argv.log"
            result, _curl, _wget = run_installer(
                work,
                "x86_64",
                "Linux",
                "gnu",
                "curl",
                None,
                installer_args,
                fixtures,
                {"INSTALLER_ARGV_LOG": str(argv_log)},
            )
            argv = (
                argv_log.read_text(encoding="utf-8").splitlines()
                if argv_log.exists()
                else []
            )
            return result, argv

    def assert_flag_value(self, argv, flag, suffix):
        self.assertEqual(argv.count(flag), 1, argv)
        value = argv[argv.index(flag) + 1]
        self.assertTrue(
            value.endswith(suffix), f"{flag} -> {value!r} lacks {suffix!r}"
        )

    def test_bare_invocation_installs_verified_multiplayer_client(self):
        """No arguments on a fresh machine must not fail closed on missing
        runtime data, and must use the bundle's own jar and GPU client."""
        result, argv = self.install()
        self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
        self.assertIn("Complete!", result.stdout)
        self.assertEqual(argv[0], "client", argv)
        self.assertIn("--no-runtime-data", argv)
        self.assertIn(f"megu-{VERSION}-linux-x64", " ".join(argv))
        self.assert_flag_value(argv, "--bootstrap-jar", "/megu-bootstrapper.jar")
        self.assert_flag_value(argv, "--client-bin", "/megu-client-gpu")

    def test_explicit_runtime_data_flags_are_not_shadowed(self):
        """megu-installer rejects --no-runtime-data together with any
        runtime-data flag, so the wrapper must not add it."""
        for flags in RUNTIME_DATA_ARGS:
            with self.subTest(flags=flags):
                result, argv = self.install("client", *flags)
                self.assertEqual(
                    result.returncode, 0, result.stderr + result.stdout
                )
                self.assertEqual(argv[0], "client", argv)
                if "--no-runtime-data" in flags:
                    self.assertEqual(argv.count("--no-runtime-data"), 1, argv)
                else:
                    self.assertNotIn("--no-runtime-data", argv)

    def test_prism_installs_multiplayer_only(self):
        result, argv = self.install("prism")
        self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
        self.assertEqual(argv[0], "prism", argv)
        self.assertIn("--no-runtime-data", argv)
        self.assert_flag_value(argv, "--bootstrap-jar", "/megu-bootstrapper.jar")

    def test_user_supplied_jar_and_client_bin_are_not_duplicated(self):
        """megu-installer rejects duplicate options, so an explicit
        --bootstrap-jar/--client-bin must win untouched."""
        result, argv = self.install(
            "client", "--bootstrap-jar", "/tmp/custom.jar",
            "--client-bin", "/tmp/custom-client",
        )
        self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
        self.assert_flag_value(argv, "--bootstrap-jar", "/tmp/custom.jar")
        self.assert_flag_value(argv, "--client-bin", "/tmp/custom-client")
        self.assertIn("--no-runtime-data", argv)

    def test_uninstall_is_forwarded_untouched(self):
        """uninstall does not accept --no-runtime-data."""
        result, argv = self.install("uninstall")
        self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
        self.assertEqual(argv, ["uninstall"])

    def test_bare_version_install_leaves_no_local_share_or_bin_clutter(self):
        """Default version install must not dump binaries under ~/.local."""
        with tempfile.TemporaryDirectory(prefix="megu-install-clean-") as tmp:
            work = Path(tmp)
            fixtures = work / "fixtures"
            fixtures.mkdir()
            _write_release_fixture(
                fixtures,
                "linux-x64",
                [
                    ("megu", "#!/bin/sh\nexit 0\n", 0o755),
                    ("megu-client-gpu", "#!/bin/sh\nexit 0\n", 0o755),
                    ("megu-installer", "#!/bin/sh\nexit 0\n", 0o755),
                ],
            )
            result, _, _ = run_installer(
                work, "x86_64", "Linux", "gnu", "curl", None, (), fixtures,
            )
            self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
            home = work / "home"
            self.assertFalse((home / ".local" / "share" / "megu").exists())
            self.assertFalse((home / ".local" / "bin").exists())
            self.assertTrue((home / ".minecraft" / "bin" / "megu-client-gpu").is_file())

    def test_upgrade_replaces_existing_mc_binaries_and_cleans_legacy_local_install(self):
        """Upgrading from a beta.11-era install swaps the launcher binaries in
        place (atomic rename, so a running client never yields ETXTBSY) and
        deletes only the ~/.local footprint this script family created."""
        old = b"#!/bin/sh\necho v1\nexit 0\n"
        new = b"#!/bin/sh\necho v2\nexit 0\n"
        with tempfile.TemporaryDirectory(prefix="megu-install-upgrade-") as tmp:
            work = Path(tmp)
            home = work / "home"
            mc_bin = home / ".minecraft" / "bin"
            legacy_root = home / ".local" / "share" / "megu"
            legacy_bundle = legacy_root / "megu-v0.1.0-beta.11-linux-x64"
            user_bin = home / ".local" / "bin"
            for directory in (mc_bin, legacy_bundle, user_bin):
                directory.mkdir(parents=True)
            for name in ("megu-client-gpu", "megu"):
                (mc_bin / name).write_bytes(old)
                (mc_bin / name).chmod(0o755)
            (legacy_bundle / "megu-client-gpu").write_bytes(old)
            (legacy_bundle / "megu-client-gpu").chmod(0o755)
            (legacy_bundle / "megu").write_bytes(old)
            (legacy_bundle / "megu").chmod(0o755)
            os.symlink(
                legacy_bundle / "megu-client-gpu", user_bin / "megu-client-gpu"
            )
            os.symlink(legacy_bundle / "megu", user_bin / "megu-installer")
            # Neither of these belongs to the installer: the user's own script
            # and a `megu` link to a distro binary must both survive.
            (user_bin / "my-tool").write_text(
                "#!/bin/sh\nexit 0\n", encoding="utf-8"
            )
            os.symlink("/usr/local/bin/custom-megu", user_bin / "megu")
            stale_inodes = {
                name: (mc_bin / name).stat().st_ino
                for name in ("megu-client-gpu", "megu")
            }

            fixtures = work / "fixtures"
            fixtures.mkdir()
            _write_release_fixture(
                fixtures,
                "linux-x64",
                [
                    ("megu", new.decode(), 0o755),
                    ("megu-client-gpu", new.decode(), 0o755),
                    ("megu-installer", "#!/bin/sh\nexit 0\n", 0o755),
                ],
            )
            result, _, _ = run_installer(
                work, "x86_64", "Linux", "gnu", "curl", None, (), fixtures,
            )
            self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
            self.assertIn("Complete!", result.stdout)

            # The launcher binaries are the new build, executable.
            self.assertEqual((mc_bin / "megu-client-gpu").read_bytes(), new)
            self.assertEqual((mc_bin / "megu").read_bytes(), new)
            self.assertTrue(os.access(mc_bin / "megu-client-gpu", os.X_OK))
            self.assertTrue(os.access(mc_bin / "megu", os.X_OK))
            # Replacement must be a rename, not a write through the existing
            # inode: a busy (running) client rejects open-for-write with
            # ETXTBSY, and an interrupted in-place write leaves a truncated
            # binary behind. `cp -f` keeps the inode; `mv` swaps it.
            for name, stale_inode in stale_inodes.items():
                self.assertNotEqual(
                    (mc_bin / name).stat().st_ino,
                    stale_inode,
                    f"{name} was overwritten in place instead of replaced",
                )
            # No staging files survive a completed atomic swap.
            self.assertEqual(
                [p.name for p in mc_bin.iterdir() if ".megu-tmp." in p.name], []
            )

            # The legacy ~/.local install is gone, including its symlinks.
            self.assertFalse(legacy_root.exists())
            self.assertFalse((user_bin / "megu-client-gpu").is_symlink())
            self.assertFalse((user_bin / "megu-client-gpu").exists())
            self.assertFalse((user_bin / "megu-installer").exists())

            # Unrelated files and links are untouched.
            self.assertTrue((user_bin / "my-tool").is_file())
            self.assertFalse((user_bin / "my-tool").is_symlink())
            self.assertEqual(
                os.readlink(user_bin / "megu"), "/usr/local/bin/custom-megu"
            )

    def test_prefers_more_recently_active_flatpak_launcher_dir(self):
        """When both ~/.minecraft and Flatpak ~/.var/app/com.mojang.Minecraft/.minecraft
        exist, install_linux.sh targets Flatpak if its launcher logs are newer."""
        with tempfile.TemporaryDirectory(prefix="megu-install-flatpak-") as tmp:
            work = Path(tmp)
            home = work / "home"
            std_mc = home / ".minecraft"
            fp_mc = home / ".var" / "app" / "com.mojang.Minecraft" / ".minecraft"
            std_mc.mkdir(parents=True)
            fp_mc.mkdir(parents=True)
            old_log = std_mc / "launcher_log.txt"
            old_log.write_text("old native launcher\n", encoding="utf-8")
            os.utime(old_log, (1_700_000_000, 1_700_000_000))
            new_log = fp_mc / "launcher_log.txt"
            new_log.write_text("active flatpak launcher\n", encoding="utf-8")
            os.utime(new_log, (1_750_000_000, 1_750_000_000))

            fixtures = work / "fixtures"
            fixtures.mkdir()
            _write_release_fixture(
                fixtures,
                "linux-x64",
                [
                    ("megu", "#!/bin/sh\nexit 0\n", 0o755),
                    ("megu-client-gpu", "#!/bin/sh\nexit 0\n", 0o755),
                    ("megu-installer", "#!/bin/sh\nexit 0\n", 0o755),
                ],
            )
            result, _, _ = run_installer(
                work, "x86_64", "Linux", "gnu", "curl", None, (), fixtures,
            )
            self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
            self.assertTrue((fp_mc / "bin" / "megu").is_file())
            self.assertTrue((fp_mc / "bin" / "megu-client-gpu").is_file())
            self.assertFalse((std_mc / "bin" / "megu").exists())


if __name__ == "__main__":
    unittest.main()
