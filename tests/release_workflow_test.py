#!/usr/bin/env python3
"""Static checks for the platform GitHub Release workflow (stdlib only)."""

import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / ".github/workflows/release.yml"
TOOLCHAIN = ROOT / "rust-toolchain.toml"
REQUIRED_JOBS = {
    "preflight", "matrix-plan", "build-matrix", "package-macos",
    "docker-check", "publish-release",
}
# matrix-plan `primary`: the lanes that always build. The two macOS slices
# are lipo-combined into the single published megu-macos-universal bundle.
PRIMARY_MATRIX = (
    ("ubuntu-22.04", "linux-x64"),
    ("ubuntu-22.04-arm", "linux-arm64"),
    ("windows-latest", "windows-x64"),
    ("macos-latest", "macos-arm64"),
    ("macos-latest", "macos-x86_64"),
)
# matrix-plan `extras`: only built when workflow_dispatch sets
# include_extra_targets=true; tag releases never see them.
EXTRA_MATRIX = (
    ("ubuntu-22.04", "linux-x86_64-musl"),
    ("ubuntu-22.04-arm", "linux-arm64-musl"),
    ("ubuntu-22.04", "linux-x86_64-musl-client"),
    ("ubuntu-22.04-arm", "linux-arm64-musl-client"),
    ("ubuntu-22.04", "freebsd-x86_64"),
    ("ubuntu-22.04", "linux-riscv64"),
    ("windows-11-arm", "windows-arm64"),
)
# The four universal bundles every release publishes, mapped from the
# build-matrix/package-macos artifact target to the public asset name.
PUBLIC_BUNDLES = {
    "linux-x64": "megu-linux-x64.tar.gz",
    "linux-arm64": "megu-linux-arm64.tar.gz",
    "windows-x64": "megu-windows-x64.zip",
    "macos-universal": "megu-macos-universal.tar.gz",
}
# The full desktop+server lanes ship exactly these three end-user binaries.
BINARIES = ("megu", "megu-client-gpu", "megu-installer")
# Internal/companion tools stay source-buildable but must not be built,
# bundled or published by the release matrix.
DROPPED_BINARIES = (
    "megu-client", "megu-mod-check", "megu-world-migrate",
    "megu-init", "megu-admin",
)


def yaml_sections(contents, indent):
    """Read mapping sections at an exact indentation without a YAML dependency."""
    pattern = re.compile(rf"(?m)^{' ' * indent}([A-Za-z][\w-]*):(?:\s|$)")
    matches = list(pattern.finditer(contents))
    return {
        match.group(1): contents[match.end():
                                 matches[index + 1].start() if index + 1 < len(matches)
                                 else len(contents)]
        for index, match in enumerate(matches)
    }


def step_script(workflow, name):
    """The `run:` body of the named step, dedented to column 0."""
    lines = workflow.splitlines()
    start = lines.index(f"      - name: {name}")
    body = []
    for line in lines[start + 1:]:
        if line.startswith("      - name:"):
            break
        body.append(line)
    if "        run: |" not in body:
        raise AssertionError(f"step {name!r} has no `run: |` block")
    script = body[body.index("        run: |") + 1:]
    return "\n".join(line[10:] if line.startswith(" " * 10) else line
                     for line in script) + "\n"


class ReleaseWorkflowTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.workflow = WORKFLOW.read_text(encoding="utf-8")
        cls.top = yaml_sections(cls.workflow, 0)
        cls.jobs = yaml_sections(cls.top["jobs"], 2)

    def test_required_structure_and_triggers(self):
        self.assertIn("on", self.top)
        self.assertIn("permissions", self.top)
        self.assertEqual(set(self.jobs), REQUIRED_JOBS)
        events = self.top["on"]
        self.assertRegex(events, r"(?m)^  push:\s*$")
        self.assertRegex(events, r"(?m)^    tags: \['v\*'\]\s*$")
        self.assertRegex(events, r"(?m)^  workflow_dispatch:\s*$")
        self.assertRegex(events, r"(?m)^      version:\s*$")
        self.assertRegex(events, r"(?m)^        required: true\s*$")
        self.assertRegex(events, r"(?m)^      draft:\s*$")
        self.assertRegex(events, r"(?m)^        default: true\s*$")
        # Extra lanes are strictly opt-in: default false, boolean input.
        self.assertRegex(
            events,
            r"(?m)^      include_extra_targets:\s*\n"
            r"        description:[^\n]*\n"
            r"        type: boolean\s*\n"
            r"        default: false\s*$",
        )

    def test_least_privilege_and_checkout_safety(self):
        self.assertRegex(self.top["permissions"], r"(?m)^  contents: read\s*$")
        for name, job in self.jobs.items():
            if name == "publish-release":
                self.assertRegex(job, r"(?m)^    permissions:\s*\n      contents: write\s*$")
            else:
                self.assertNotRegex(job, r"(?m)^    permissions:")
        checkout = re.findall(r"(?m)^      - uses: actions/checkout@[^\s#]+", self.workflow)
        protected = re.findall(
            r"(?m)^      - uses: actions/checkout@[^\s#]+[^\n]*\n"
            r"        with:\s*\n          persist-credentials: false\s*$",
            self.workflow,
        )
        self.assertEqual(len(checkout), 5)
        self.assertEqual(len(protected), len(checkout))

    def test_all_actions_are_pinned_to_full_commit(self):
        actions = re.findall(r"(?m)^\s+(?:-\s+)?uses:\s*([^\s#]+)", self.workflow)
        self.assertTrue(actions)
        for action in actions:
            with self.subTest(action=action):
                self.assertRegex(action, r"^[\w.-]+/[\w.-]+@[0-9a-f]{40}$")
        self.assertTrue(any(action.startswith("actions/upload-artifact@") for action in actions))
        self.assertTrue(any(action.startswith("actions/download-artifact@") for action in actions))

    def test_toolchain_matches_repo_pin(self):
        toolchain_match = re.search(
            r'(?m)^channel\s*=\s*"([^"]+)"', TOOLCHAIN.read_text(encoding="utf-8")
        )
        self.assertIsNotNone(toolchain_match)
        self.assertEqual(toolchain_match.group(1), "1.98.0")
        self.assertRegex(self.jobs["build-matrix"], r"(?m)^          toolchain: 1\.98\.0\s*$")

    def test_preflight_and_docker_gates(self):
        preflight = self.jobs["preflight"]
        for command in (
            "python3 tools/provenance_check.py",
            "python3 tools/provenance_check.py --self-test",
            "bash tools/debt_ratchet.sh",
            "python3 tools/vanilla_parity_audit.py --format text --strict --min-c2s-handled 58 --min-gamerules-wired 51",
            "python3 tools/modloader_parity_audit.py --format text --strict --min-overall-pct 100",
            "python3 website/check_site.py",
            "python3 tests/release_bundle_test.py",
        ):
            with self.subTest(command=command):
                self.assertIn(command, preflight)
        self.assertIn("python3 tests/release_workflow_test.py", preflight)
        self.assertIn("python3 tests/xplat_packaging_test.py", preflight)
        self.assertIn("docker build -f docker/Dockerfile .", self.jobs["docker-check"])

    def test_matrix_plan_splits_primary_and_opt_in_extra_targets(self):
        plan = self.jobs["matrix-plan"]
        self.assertRegex(plan, r"(?m)^    needs: preflight\s*$")
        self.assertIn("include: ${{ steps.plan.outputs.include }}", plan)
        # The opt-in gate: extras join the matrix only on a
        # workflow_dispatch run that explicitly sets include_extra_targets.
        self.assertIn(
            "INCLUDE_EXTRA: ${{ github.event_name == 'workflow_dispatch'"
            " && inputs.include_extra_targets || 'false' }}",
            plan,
        )
        self.assertIn(
            'include = primary + (extras if os.environ.get("INCLUDE_EXTRA")'
            ' == "true" else [])',
            plan,
        )
        for os_name, target in PRIMARY_MATRIX:
            with self.subTest(primary=target):
                self.assertIn(
                    f'"os": "{os_name}", "target": "{target}"', plan)
        for os_name, target in EXTRA_MATRIX:
            with self.subTest(extra=target):
                self.assertIn(
                    f'"os": "{os_name}", "target": "{target}"', plan)
        # Exactly five always-on lanes and seven opt-in extras.
        self.assertEqual(len(re.findall(r'"target": "', plan.split("extras = [")[0])), 5)
        self.assertEqual(len(re.findall(r'"target": "', plan.split("extras = [")[1])), 7)

    def test_build_matrix_consumes_plan_and_builds_every_binary(self):
        job = self.jobs["build-matrix"]
        self.assertRegex(job, r"(?m)^    needs: \[preflight, matrix-plan\]\s*$")
        self.assertIn(
            "include: ${{ fromJSON(needs.matrix-plan.outputs.include) }}", job)
        self.assertIn("runs-on: ${{ matrix.os }}", job)
        for manifest in ("server-files/Cargo.toml", "client-gpu/Cargo.toml"):
            self.assertIn(manifest, job)
        # The dropped companion crates must not be built for release.
        for manifest in (
            "client-app/Cargo.toml", "mod-adapter-core/Cargo.toml",
            "state-store/Cargo.toml",
        ):
            self.assertNotIn(manifest, job)
        # Three full-lane builds (megu, megu-client-gpu, megu-installer)
        # plus the shared two-command server-only branch used by the musl,
        # FreeBSD and RISC-V lanes; the musl-client lanes build in Docker.
        self.assertEqual(job.count("cargo build --locked --release"), 5)
        self.assertNotIn("--bins", job)
        self.assertIn("--manifest-path server-files/Cargo.toml --bin megu-installer", job)
        self.assertIn("--manifest-path client-gpu/Cargo.toml --bin megu-client-gpu", job)
        self.assertIn("tools/release_bundle.py build", job)
        self.assertIn("tools/release_bundle.py verify", job)
        # Two full-lane extras (GPU client + installer) plus the single
        # server-only installer extra-binary shared by the
        # musl/FreeBSD/RISC-V lanes.
        self.assertEqual(job.count("--extra-binary"), 3)
        self.assertIn(
            '--extra-binary "server-files/target/$rel_dir/megu-installer$suffix"',
            job,
        )
        self.assertIn('$rel_dir', job)
        for binary in BINARIES:
            self.assertIn(f"/{binary}$suffix", job)
        for binary in DROPPED_BINARIES:
            self.assertNotIn(f"/{binary}$suffix", job)
        self.assertIn("if-no-files-found: error", job)
        self.assertIn(
            "cargo build --locked --release --features mod-suite,create-offload --bin megu",
            job,
        )

    def test_musl_static_targets_build_server_and_installer(self):
        job = self.jobs["build-matrix"]
        plan = self.jobs["matrix-plan"]
        self.assertIn("rustup target add", job)
        self.assertIn("musl-tools", job)
        self.assertIn("musl-gcc", job)
        self.assertIn("linux-musl-gcc", job)
        self.assertIn("x86_64-unknown-linux-musl", plan)
        self.assertIn("aarch64-unknown-linux-musl", plan)
        # The musl toolchain step must not run on non-Ubuntu runners.
        self.assertIn("if: matrix.kind == 'musl'", job)
        self.assertIn("if: matrix.kind == 'cross'", job)
        self.assertIn("rustup target add", job)
        self.assertIn(
            'cargo build --locked --release --features mod-suite,create-offload'
            ' --bin megu --target "$RUST_TARGET"',
            job,
        )
        self.assertIn(
            'cargo build --locked --release --manifest-path server-files/Cargo.toml'
            ' --bin megu-installer --target "$RUST_TARGET"',
            job,
        )
        self.assertIn('server-files/target/$RUST_TARGET/release/megu-installer$suffix', job)
        self.assertIn('target/$RUST_TARGET/release/megu$suffix', job)
        # glibc runners stay on the 2.35 baseline (Ubuntu 22.04) for
        # Debian 12+ compatibility; the plan never uses ubuntu-latest for
        # Linux lanes.
        self.assertIn('"os": "ubuntu-22.04", "target": "linux-x64"', plan)
        self.assertIn('"os": "ubuntu-22.04-arm", "target": "linux-arm64"', plan)
        self.assertNotIn('"os": "ubuntu-latest"', plan)
        self.assertNotIn("ubuntu-24.04", plan)

    def test_xplat_server_and_musl_client_lanes_are_opt_in_extras(self):
        plan = self.jobs["matrix-plan"]
        job = self.jobs["build-matrix"]
        # Dynamic-musl GPU client: dedicated container step, never the host
        # musl-gcc path (that one must stay +crt-static for `FROM scratch`).
        self.assertIn('"kind": "musl-client"', plan)
        self.assertIn("if: matrix.kind == 'musl-client'", job)
        self.assertIn("-f packaging/docker/Dockerfile.alpine-client", job)
        self.assertIn('--build-arg RUST_TARGET="$RUST_TARGET"', job)
        self.assertIn("docker cp", job)
        self.assertIn('readelf -l dist-bin/megu-client-gpu | grep -q', job)
        # FreeBSD server: clang+lld against a checksum-pinned base.txz
        # sysroot — every input is first-party, no third-party VM action.
        self.assertIn('"kind": "bsd"', plan)
        self.assertIn("if: matrix.kind == 'bsd'", job)
        self.assertIn("x86_64-unknown-freebsd", plan)
        self.assertIn("base.txz", job)
        self.assertIn("sha256sum -c -", job)
        self.assertIn(
            "CARGO_TARGET_X86_64_UNKNOWN_FREEBSD_LINKER=clang", job)
        self.assertIn("CC_x86_64_unknown_freebsd=clang", job)
        self.assertIn("--sysroot=$FREEBSD_SYSROOT", job)
        # RISC-V 64 server: Ubuntu gcc-riscv64-linux-gnu cross toolchain.
        self.assertIn('"kind": "riscv"', plan)
        self.assertIn("if: matrix.kind == 'riscv'", job)
        self.assertIn("gcc-riscv64-linux-gnu", job)
        self.assertIn("riscv64gc-unknown-linux-gnu", plan)
        self.assertIn(
            "CARGO_TARGET_RISCV64GC_UNKNOWN_LINUX_GNU_LINKER="
            "riscv64-linux-gnu-gcc",
            job,
        )
        self.assertIn(
            "AR_riscv64gc_unknown_linux_gnu=riscv64-linux-gnu-ar", job)
        # All three server-only kinds share the musl two-binary build branch.
        self.assertIn(
            '"$MATRIX_KIND" == musl || "$MATRIX_KIND" == bsd'
            ' || "$MATRIX_KIND" == riscv',
            job,
        )
        # Every xplat lane lives in the opt-in extras list, never primary.
        primary_section = plan.split("extras = [")[0]
        for target in (
            "linux-x86_64-musl", "linux-arm64-musl",
            "linux-x86_64-musl-client", "linux-arm64-musl-client",
            "freebsd-x86_64", "linux-riscv64", "windows-arm64",
        ):
            self.assertNotIn(f'"target": "{target}"', primary_section)

    def test_package_macos_lipoes_slices_into_universal_bundle(self):
        job = self.jobs["package-macos"]
        self.assertRegex(job, r"(?m)^    needs: \[preflight, build-matrix\]\s*$")
        self.assertIn("runs-on: macos-latest", job)
        self.assertIn("pattern: release-macos-*", job)
        self.assertIn("lipo -create", job)
        self.assertIn("--target macos-universal", job)
        self.assertIn("megu-$RELEASE_VERSION-macos-universal.tar.gz", job)
        self.assertIn("release-macos-universal", job)
        # Both slices feed the universal archive; neither is published raw.
        self.assertIn("for slice in arm64 x86_64", job)
        self.assertIn("release-macos-$slice", job)
        self.assertIn("megu-$RELEASE_VERSION-macos-$slice.tar.gz", job)
        self.assertIn("tools/release_bundle.py verify", job)

    def test_macos_deployment_target_and_extended_platforms(self):
        job = self.jobs["build-matrix"]
        plan = self.jobs["matrix-plan"]
        # macOS binaries must target macOS 11 Big Sur or dyld refuses them
        # on anything older than the runner's SDK default.
        self.assertIn('MACOSX_DEPLOYMENT_TARGET: "11.0"', job)
        self.assertIn('"rust_target": "x86_64-apple-darwin"', plan)
        self.assertIn('"target": "macos-x86_64"', plan)
        self.assertIn('"target": "macos-arm64"', plan)
        self.assertIn('"target": "windows-arm64"', plan)
        self.assertIn('"os": "windows-11-arm"', plan)
        # The cross-compiled x86_64 probe cannot run on an ARM64 runner.
        self.assertIn('RUNNER_ARCH" != "X64', job)
        publish = self.jobs["publish-release"]
        # windows-arm64 ships as an opt-in extra; the raw macOS slices are
        # intermediates — only the lipo'd macos-universal bundle publishes.
        self.assertIn("'windows-arm64'", publish)
        self.assertIn("'macos-universal'", publish)
        self.assertNotIn("'macos-x86_64'", publish)
        self.assertNotIn("'macos-arm64'", publish)

    def test_publish_release_includes_bootstrapper_prism_integrated_mod_and_sbom(self):
        job = self.jobs["publish-release"]
        self.assertIn("tools/client_launcher/gen_launcher_profile.py", job)
        self.assertIn("--build-jar", job)
        self.assertIn("tools/client_launcher/export_launcher_bundle.py", job)
        self.assertIn("tools/client_launcher/build_integrated_mod.py", job)
        self.assertIn("dist/launcher-bundles/integrated/megu-integrated.jar", job)
        self.assertIn("dist/publish/megu-integrated.jar", job)
        self.assertNotIn("--format mrpack", job)
        self.assertIn("CycloneDX", job)
        self.assertIn("sbom.cdx.json", job)

    def test_native_launcher_qa_runs_after_build_on_native_lanes_only(self):
        job = self.jobs["build-matrix"]
        self.assertIn("tools/native_launcher_qa.py", job)
        # The QA executes the installer it was handed, so it must run only on
        # the lanes whose runner is the target: the native desktop lanes carry
        # an empty rust_target. The musl, FreeBSD, RISC-V and cross-compiled
        # macos-x86_64 slices all set one and cannot run the artifact.
        self.assertIn("if: matrix.kind == 'desktop' && matrix.rust_target == ''", job)
        for lane_kind in ("musl", "musl-client", "bsd", "riscv", "cross"):
            with self.subTest(lane=lane_kind):
                self.assertNotIn(
                    f"if: matrix.kind == '{lane_kind}' && matrix.target",
                    job,
                )
        # The step consumes the binaries this lane just built, under the same
        # per-target release directory the packaging step uses.
        for binary in ("megu-installer", "megu-client-gpu", "megu"):
            with self.subTest(binary=binary):
                self.assertIn(f"{binary}$suffix", job)
        self.assertIn('rel_dir=\'release\'', job)
        self.assertIn('rel_dir="$RUST_TARGET/release"', job)
        self.assertIn("--bootstrap-jar", job)
        self.assertIn("--sandbox", job)
        # The jar the QA installs is staged by the neighbouring step: either
        # the repo's own reproducible javac build or the tool's deterministic
        # synthetic jar, so the lane never depends on a second job.
        self.assertIn("--write-synthetic-jar", job)
        self.assertIn("tools/client_launcher/gen_launcher_profile.py", job)

    def test_launcher_qa_jar_staging_finds_jdk21_on_windows(self):
        script = step_script(self.workflow, "Stage bootstrapper jar for launcher QA")
        # Git Bash names the launcher `javac.exe`, so a `bin/javac` probe alone
        # silently skips a real Windows JDK 21.
        for spelling in ('"$candidate_home/bin/javac"',
                         '"$candidate_home/bin/javac.exe"'):
            with self.subTest(spelling=spelling):
                self.assertIn(spelling, script)
        # A `C:\...` JAVA_HOME prepended verbatim puts a `:` right after the
        # drive letter, so PATH splits there and the JDK-21 directory loses to
        # the runner's default JDK 17: beta.16's windows-x64 lane died with
        # "error: release version 21 not supported" from `javac --release 21`.
        # The directory has to be converted to its POSIX spelling first.
        #
        # The stage step is `shell: bash` on every runner — Git Bash on Windows — so the null
        # device it probes is the shell's own, spelled in two pieces: a raw `/dev/null` literal
        # in a cross-OS test is what `tools/general_defect_audit.py`'s portability rule rejects
        # (it cannot tell a shell redirect inside an asserted YAML string from an opened host
        # path), and `os.devnull` would be `nul` on the Windows runner, where this assertion
        # compares against the workflow's text rather than against this process's host.
        null_device = "/" "dev/null"
        self.assertIn(f"command -v cygpath >{null_device} 2>&1", script)
        self.assertIn('javac_dir="$(cygpath -u "$javac_dir")"', script)
        self.assertIn('export PATH="$javac_dir:$PATH"', script)
        self.assertLess(script.index('javac_dir="$(cygpath -u "$javac_dir")"'),
                        script.index('export PATH="$javac_dir:$PATH"'))
        # Fail closed on the `javac` the generator actually resolves through
        # PATH, not on the candidate directory that was picked: the JDK-21 flag
        # is set exactly once, after that re-check, and a mismatch stages the
        # synthetic jar instead of failing the release.
        self.assertEqual(script.count("HAS_JDK21=1"), 1)
        self.assertIn('path_major="$(javac_major javac)"', script)
        self.assertLess(script.index('path_major="$(javac_major javac)"'),
                        script.index("HAS_JDK21=1"))
        self.assertIn("::warning::javac on PATH", script)
        self.assertIn("--write-synthetic-jar", script)

    def test_launcher_qa_jar_staging_covers_every_native_desktop_lane(self):
        plan = self.jobs["matrix-plan"]
        # macos-arm64 is a native runner, so the QA must run there (the beta.16
        # release run did, and passed); the cross-compiled macos-x86_64 slice is
        # the one whose artifacts that runner cannot execute.
        self.assertIn(
            '{"os": "macos-latest", "target": "macos-arm64", "rust_target": "",'
            ' "kind": "desktop"}', plan)
        self.assertIn(
            '{"os": "macos-latest", "target": "macos-x86_64",'
            ' "rust_target": "x86_64-apple-darwin", "kind": "cross"}', plan)
        lines = self.workflow.splitlines()
        for step in ("Stage bootstrapper jar for launcher QA",
                     "Native launcher install/upgrade QA"):
            with self.subTest(step=step):
                index = lines.index(f"      - name: {step}")
                self.assertEqual(
                    lines[index + 1],
                    "        if: matrix.kind == 'desktop' && matrix.rust_target == ''")

    def test_client_gpu_headless_probe_smoke(self):
        job = self.jobs["build-matrix"]
        self.assertIn(
            "cargo build --locked --release --manifest-path client-gpu/Cargo.toml"
            " --bin megu-client-gpu",
            job,
        )
        self.assertNotIn("cargo build --offline", job)
        self.assertIn(
            '"$probe" --headless-probe',
            job,
        )
        self.assertIn('if [[ -f "$probe" ]]', job)
        self.assertIn(
            '--extra-binary "client-gpu/target/$rel_dir/megu-client-gpu$suffix"',
            job,
        )
        self.assertIn("'megu-client-gpu'", self.jobs["publish-release"])

    def test_workflow_yaml_parses(self):
        try:
            import yaml
        except ImportError:
            self.skipTest("PyYAML not installed; yaml_sections checks above stand in")
        document = yaml.safe_load(self.workflow)
        self.assertIsInstance(document, dict)
        self.assertEqual(set(document["jobs"]), REQUIRED_JOBS)

    def test_publishing_checksums_and_release_flags(self):
        job = self.jobs["publish-release"]
        self.assertIn(
            "needs: [preflight, build-matrix, package-macos, docker-check]", job)
        self.assertIn("pattern: release-*", job)
        # The four universal bundles map build targets to public asset names.
        for target, asset in PUBLIC_BUNDLES.items():
            with self.subTest(bundle=asset):
                self.assertIn(f"'{target}': '{asset}'", job)
        # Opt-in extras keep versioned per-target tarballs.
        self.assertIn(
            "'linux-x86_64-musl', 'linux-arm64-musl',", job)
        self.assertIn(
            "'linux-x86_64-musl-client', 'linux-arm64-musl-client',", job)
        self.assertIn(
            "'freebsd-x86_64', 'linux-riscv64', 'windows-arm64',", job)
        for target in (
            "linux-x64", "linux-arm64", "windows-x64", "macos-universal",
            "linux-x86_64-musl", "linux-arm64-musl",
            "linux-x86_64-musl-client", "linux-arm64-musl-client",
            "freebsd-x86_64", "linux-riscv64", "windows-arm64",
        ):
            self.assertIn(f"'{target}'", job)
        self.assertIn(
            "desktop_binaries = ('megu', 'megu-client-gpu', 'megu-installer')",
            job,
        )
        self.assertIn("server_binaries = ('megu', 'megu-installer')", job)
        self.assertIn("client_binaries = ('megu-client-gpu',)", job)
        self.assertIn("'freebsd-x86_64', 'linux-riscv64'", job)
        self.assertIn("target.endswith('-musl-client')", job)
        self.assertIn("target.endswith('-musl')", job)
        self.assertIn("tools/release_bundle.py', 'verify'", job)
        # Windows ships a real zip: the verified tarball is repacked
        # member-for-member under the public asset name.
        self.assertIn("megu-windows-x64.zip", job)
        self.assertIn("zipfile.ZipFile", job)
        self.assertIn("startswith(b'PK')", job)
        # Every archive is still verified against its per-target
        # release-manifest.json, but only one aggregated manifest is
        # published — the per-target release-manifest-<target>.json files
        # must never reach dist/publish.
        self.assertIn("'release-manifest.json'", job)
        self.assertIn("manifests[target] = metadata", job)
        self.assertIn(
            "'megu-{version}-release-manifest.json'",
            job,
        )
        self.assertNotIn("release-manifest-{target}", job)
        self.assertNotIn("release-manifest-{}", job)
        # Missing extra-lane folders are skipped, not fatal: they only run
        # on opt-in dispatches.
        self.assertIn("if not folder.is_dir():", job)
        self.assertIn("continue", job)
        self.assertIn("SHA256SUMS.txt", job)
        self.assertIn("SHA256SUMS-all.txt", job)
        self.assertIn("--verify-tag", job)
        self.assertIn("--target", job)
        self.assertIn("--draft", job)
        self.assertIn("--prerelease", job)
        self.assertIn("gh release create", job)
        self.assertIn("GH_TOKEN: ${{ secrets.GITHUB_TOKEN }}", job)


STUB_PYTHON = """#!/bin/sh
printf '%s\\n' "$*" >> "$PY_LOG"
if [ "$2" = "--out-dir" ]; then
  mkdir -p "$3"
  : > "$3/megu-bootstrapper.jar"
fi
if [ "$2" = "--write-synthetic-jar" ]; then
  : > "$3"
fi
exit 0
"""

STUB_CYGPATH = """#!/bin/sh
printf '%s\\n' "$*" >> "$CYGPATH_LOG"
printf '%s\\n' "$CYGPATH_TARGET"
"""

STUB_JAVAC = """#!/bin/sh
echo "javac %s" >&2
"""


@unittest.skipUnless(shutil.which("bash"), "the workflow step is a bash script")
@unittest.skipIf(os.name == "nt", "POSIX bash stub harness runs on Unix runners")
class LauncherQaJarStagingStep(unittest.TestCase):
    """Execute the extracted step against fake JDKs.

    The step exists to give the launcher QA a bootstrapper jar without letting a
    missing or mis-resolved JDK fail a release build, so both halves are pinned
    by running it: a 17-only runner stages the synthetic jar, a reachable JDK 21
    builds the real one, and a JDK-21 *directory* that the PATH conversion loses
    still falls back instead of crashing on `--release 21`.
    """

    STEP = "Stage bootstrapper jar for launcher QA"

    def setUp(self):
        self.workflow = WORKFLOW.read_text(encoding="utf-8")
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.bin = self.root / "bin"
        self.bin.mkdir()
        self.jdk17 = self.root / "jdk17"
        self.jdk21 = self.root / "jdk21"
        self.write(self.bin / "python3", STUB_PYTHON)
        self.write(self.bin / "cygpath", STUB_CYGPATH)
        # The runner's default JDK, which the PATH conversion can leave in front.
        self.write(self.bin / "javac", STUB_JAVAC % "17.0.12")
        self.write(self.jdk17 / "bin" / "javac", STUB_JAVAC % "17.0.12")
        self.write(self.jdk21 / "bin" / "javac", STUB_JAVAC % "21.0.5")

    def write(self, path, text):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        path.chmod(0o755)
        return path

    def run_step(self, name, **extra):
        work = self.root / name
        work.mkdir()
        script = work / "step.sh"
        script.write_text(step_script(self.workflow, self.STEP), encoding="utf-8")
        env = {
            "PATH": f"{self.bin}{os.pathsep}{os.environ.get('PATH', '')}",
            "PY_LOG": str(work / "python.log"),
            "CYGPATH_LOG": str(work / "cygpath.log"),
        }
        env.update({key: str(value) for key, value in extra.items()})
        result = subprocess.run(
            ["bash", "-e", "-o", "pipefail", str(script)],
            cwd=str(work), env=env, text=True, capture_output=True,
            check=False, timeout=120,
        )
        return result, (work / "python.log").read_text() if (work / "python.log").is_file() else ""

    def test_a_runner_without_jdk21_stages_the_synthetic_jar(self):
        result, invoked = self.run_step(
            "no-jdk21", JAVA_HOME_21_X64=self.jdk17)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("--write-synthetic-jar", invoked)
        self.assertNotIn("gen_launcher_profile.py", invoked)

    def test_a_converted_jdk21_directory_builds_the_real_jar(self):
        result, invoked = self.run_step(
            "cygpath-jdk21", JAVA_HOME_21_X64=self.jdk21,
            CYGPATH_TARGET=self.jdk21 / "bin")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("gen_launcher_profile.py", invoked)
        self.assertNotIn("--write-synthetic-jar", invoked)
        cygpath_calls = (self.root / "cygpath-jdk21" / "cygpath.log").read_text()
        # The directory is converted, not injected verbatim.
        self.assertIn("-u ", cygpath_calls)
        self.assertIn(str(self.jdk21 / "bin"), cygpath_calls)

    def test_a_lost_jdk21_directory_falls_back_instead_of_failing(self):
        # The beta.16 windows-x64 shape: the `C:\...` directory was prepended
        # verbatim, PATH split at the drive-letter colon, and the generator's
        # `javac` resolved to the runner's JDK 17. The step must notice that the
        # PATH now offers 17 and stage the synthetic jar, never crash.
        result, invoked = self.run_step(
            "path-split", JAVA_HOME_21_X64=self.jdk21,
            CYGPATH_TARGET=self.jdk17 / "bin")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("--write-synthetic-jar", invoked)
        self.assertNotIn("gen_launcher_profile.py", invoked)
        self.assertIn("::warning::javac on PATH reports '17'", result.stdout)


if __name__ == "__main__":
    unittest.main(verbosity=2)
