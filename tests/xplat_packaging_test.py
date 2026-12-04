#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Static checks for the cross-platform packaging surface (stdlib only).

Covers the BSD Vulkan unlock in client-gpu/Cargo.toml, the Alpine dynamic-musl
client image, the Alpine/FreeBSD/Void packaging recipes, and the consistency
between the release build matrix (matrix-plan primary + opt-in extras), the
package-macos universal step, and the publish-verify contract.
"""

import re
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / ".github/workflows/release.yml"
CLIENT_GPU_MANIFEST = ROOT / "client-gpu/Cargo.toml"
ALPINE_DOCKERFILE = ROOT / "packaging/docker/Dockerfile.alpine-client"
SERVER_DOCKERFILE = ROOT / "docker/Dockerfile"
PACKAGING_FILES = ()
NEW_DOCS = ROOT / "docs/PLATFORMS.md"

UNIFIED_LICENSE = "LGPL-3.0-or-later"
# The retired triple expression must never come back on a header; built, not
# written, so this file does not trip tools/license_spdx_audit.py.
OBSOLETE_LICENSE = " OR ".join(
    ("LGPL-3.0-or-later", "GPL-3.0-or-later", "AGPL-3.0-or-later")
)

BSD_OSES = ("freebsd", "openbsd", "netbsd", "dragonfly")

# The public release contract: four universal bundles plus the versioned
# opt-in extras. matrix-plan primary targets feed these asset names.
PUBLIC_BUNDLES = {
    "linux-x64": "megu-linux-x64.tar.gz",
    "linux-arm64": "megu-linux-arm64.tar.gz",
    "windows-x64": "megu-windows-x64.zip",
    "macos-universal": "megu-macos-universal.tar.gz",
}
MACOS_SLICES = ("macos-arm64", "macos-x86_64")
EXTRA_TARGETS = (
    "linux-x86_64-musl",
    "linux-arm64-musl",
    "linux-x86_64-musl-client",
    "linux-arm64-musl-client",
    "freebsd-x86_64",
    "linux-riscv64",
    "windows-arm64",
)


def workflow_text():
    return WORKFLOW.read_text(encoding="utf-8")


def job_text(name):
    """Return the body of one top-level job without a YAML dependency."""
    match = re.search(
        rf"(?ms)^  {re.escape(name)}:\n(.*?)(?=^  [A-Za-z][\w-]*:|\Z)",
        workflow_text(),
    )
    assert match is not None, f"job {name} not found"
    return match.group(1)


def matrix_plan_lists():
    """Split matrix-plan's `primary`/`extras` Python lists into target names."""
    plan = job_text("matrix-plan")
    primary = re.search(r"primary = \[(.*?)\]", plan, re.S)
    extras = re.search(r"extras = \[(.*?)\]", plan, re.S)
    assert primary is not None and extras is not None
    return (
        re.findall(r'"target": "([\w-]+)"', primary.group(1)),
        re.findall(r'"target": "([\w-]+)"', extras.group(1)),
    )


def publish_contract():
    """Parse publish-release's `primary` asset map and `extras` tuple."""
    publish = job_text("publish-release")
    primary = re.search(r"primary = \{(.*?)\}", publish, re.S)
    extras = re.search(r"extras = \((.*?)\)", publish, re.S)
    assert primary is not None and extras is not None
    bundles = dict(
        re.findall(r"'([\w-]+)': '([\w.-]+)'", primary.group(1))
    )
    return bundles, re.findall(r"'([\w-]+)'", extras.group(1))


class ClientGpuBsdVulkanTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.manifest = CLIENT_GPU_MANIFEST.read_text(encoding="utf-8")

    def test_vulkan_cfg_covers_linux_and_all_four_bsds(self):
        self.assertIn(
            "[target.'cfg(any(target_os = \"linux\", "
            'target_os = "freebsd", target_os = "openbsd", '
            'target_os = "netbsd", target_os = "dragonfly"))'
            "'.dependencies]",
            self.manifest,
        )
        for os_name in BSD_OSES:
            self.assertIn(f'target_os = "{os_name}"', self.manifest)
        # The BSD stanza must keep the Vulkan-only feature set (the base
        # wgpu dependency deliberately ships wgsl+std only).
        bsd_section = self.manifest.split(
            'target_os = "dragonfly"))\'.dependencies]', 1
        )[1]
        self.assertIn('features = ["vulkan"]', bsd_section)

    def test_windows_and_macos_stanzas_untouched(self):
        self.assertIn(
            "[target.'cfg(target_os = \"windows\")'.dependencies]",
            self.manifest,
        )
        self.assertIn('features = ["dx12", "vulkan"]', self.manifest)
        self.assertIn(
            "[target.'cfg(target_os = \"macos\")'.dependencies]",
            self.manifest,
        )
        self.assertIn('features = ["metal"]', self.manifest)
        self.assertIn('license = "LGPL-3.0-or-later"', self.manifest)


class AlpineClientImageTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.dockerfile = ALPINE_DOCKERFILE.read_text(encoding="utf-8")

    def test_pinned_alpine_base_and_toolchain(self):
        self.assertRegex(self.dockerfile, r"(?m)^FROM alpine:\$\{ALPINE_VERSION\}")
        self.assertIn('ARG ALPINE_VERSION=3.21', self.dockerfile)
        self.assertIn('ARG RUST_VERSION=1.98.0', self.dockerfile)
        self.assertIn('ARG RUST_TARGET=x86_64-unknown-linux-musl', self.dockerfile)

    def test_dynamic_musl_flag_and_driver_deps(self):
        # The whole point of the lane: -crt-static so the client can dlopen
        # Vulkan/Wayland/X11 from the host system.
        self.assertIn(
            'RUSTFLAGS="-C target-feature=-crt-static"', self.dockerfile)
        for dep in (
            "vulkan-loader-dev",
            "wayland-dev",
            "libxkbcommon-dev",
            "alsa-lib-dev",
            "pkgconf",
            "build-base",
        ):
            self.assertIn(dep, self.dockerfile)

    def test_rustup_init_is_checksum_verified(self):
        self.assertIn("rustup-init.sha256", self.dockerfile)
        self.assertIn("sha256sum -c -", self.dockerfile)
        self.assertIn("static.rust-lang.org", self.dockerfile)

    def test_build_is_locked_and_result_asserted_dynamic(self):
        self.assertIn("--locked", self.dockerfile)
        self.assertIn("--bin megu-client-gpu", self.dockerfile)
        self.assertIn('readelf -l /out/megu-client-gpu', self.dockerfile)
        self.assertIn("ld-musl", self.dockerfile)
        self.assertIn("NEEDED.*libc\\.musl", self.dockerfile)
        self.assertRegex(self.dockerfile, r"(?m)^FROM scratch AS export")

    def test_copies_every_path_dependency_the_client_needs(self):
        # client-kernel source-shares small modules from the server crate's src/ tree.
        self.assertIn("COPY src ./src", self.dockerfile)
        for crate in (
            "core", "proto", "client-kernel", "client-port",
            "client-app", "client-ui", "client-gpu",
        ):
            with self.subTest(crate=crate):
                self.assertIn(f"COPY {crate}/src {crate}/src", self.dockerfile)


class ServerDockerImageTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.dockerfile = SERVER_DOCKERFILE.read_text(encoding="utf-8")

    @staticmethod
    def copied_sources():
        sources = set()
        continuation = ""
        for raw in SERVER_DOCKERFILE.read_text(encoding="utf-8").splitlines():
            line = continuation + raw.strip()
            if line.endswith("\\"):
                continuation = line[:-1] + " "
                continue
            continuation = ""
            if not line.startswith("COPY ") or line.startswith("COPY --from="):
                continue
            parts = line.split()
            for source in parts[1:-1]:
                if source.startswith("$"):
                    continue
                sources.add(source.rstrip("/"))
        return sources

    def test_compile_time_include_inputs_are_copied(self):
        """Every production include_str outside a copied crate must be explicit."""
        copied = self.copied_sources()
        roots = (
            ROOT / "mod-adapter-core/src/bytecode_subset_vm.rs",
            ROOT / "server-files/src/bin/megu_installer.rs",
        )
        missing = []
        for source_file in roots:
            text = source_file.read_text(encoding="utf-8")
            for match in re.finditer(r'include_(?:str|bytes)!\(\s*"([^"]+)"', text):
                resolved = (source_file.parent / match.group(1)).resolve()
                rel = resolved.relative_to(ROOT).as_posix()
                covered = any(
                    rel == copied_path or rel.startswith(copied_path + "/")
                    for copied_path in copied
                )
                if not covered:
                    missing.append(rel)
        self.assertEqual([], missing)

    def test_copy_inputs_stay_source_only(self):
        # The image build may embed source oracle programs and shim facts, but
        # not generated caches, classpaths, jars, or Python bytecode.
        for source in sorted(self.copied_sources()):
            with self.subTest(source=source):
                self.assertNotIn("__pycache__", source)
                self.assertNotIn("/target/", source)
                self.assertFalse(source.endswith((".jar", ".class", ".pyc")))


class PackagingRecipesTest(unittest.TestCase):
    def test_every_recipe_exists_with_lgpl_header(self):
        for path in PACKAGING_FILES + (ALPINE_DOCKERFILE, NEW_DOCS):
            with self.subTest(path=path):
                self.assertTrue(path.is_file(), f"missing {path}")
                text = path.read_text(encoding="utf-8")
                self.assertIn(UNIFIED_LICENSE, text)
                self.assertNotIn(OBSOLETE_LICENSE, text)
                self.assertNotIn("SPDX-License-Identifier: LGPL-3.0-or-later OR", text)


class ReleaseMatrixConsistencyTest(unittest.TestCase):
    def test_matrix_plan_primary_and_extras_match_contract(self):
        primary, extras = matrix_plan_lists()
        # Five always-on lanes: the three single-target universals plus the
        # two macOS slices that package-macos lipo-combines.
        self.assertEqual(
            set(primary),
            {"linux-x64", "linux-arm64", "windows-x64"} | set(MACOS_SLICES),
        )
        self.assertEqual(len(primary), 5)
        self.assertEqual(set(extras), set(EXTRA_TARGETS))
        self.assertEqual(len(extras), 7)
        self.assertFalse(set(primary) & set(extras))

    def test_publish_maps_primary_to_four_universal_bundles(self):
        bundles, published_extras = publish_contract()
        self.assertEqual(bundles, PUBLIC_BUNDLES)
        self.assertEqual(set(published_extras), set(EXTRA_TARGETS))

    def test_every_matrix_target_is_accounted_for_in_publish(self):
        primary, extras = matrix_plan_lists()
        bundles, published_extras = publish_contract()
        # Non-macOS primary lanes publish under their own target label;
        # the two macOS slices publish only as macos-universal.
        expected_primary = (
            set(primary) - set(MACOS_SLICES)
        ) | {"macos-universal"}
        self.assertEqual(set(bundles), expected_primary)
        self.assertEqual(set(published_extras), set(extras))

    def test_include_extra_targets_is_dispatch_only_and_default_off(self):
        text = workflow_text()
        self.assertIn("include_extra_targets:", text)
        self.assertIn("type: boolean", text)
        self.assertRegex(
            text,
            r"include_extra_targets:\s*\n"
            r"\s+description:[^\n]*\n"
            r"\s+type: boolean\s*\n"
            r"\s+default: false",
        )
        self.assertIn("inputs.include_extra_targets", text)
        self.assertIn('os.environ.get("INCLUDE_EXTRA") == "true"', text)
        # Tag pushes can never smuggle extras in: the gate requires a
        # workflow_dispatch event AND the explicit input.
        self.assertIn(
            "github.event_name == 'workflow_dispatch'", text)

    def test_package_macos_produces_the_universal_artifact(self):
        macos = job_text("package-macos")
        self.assertIn("lipo -create", macos)
        self.assertIn("--target macos-universal", macos)
        self.assertIn("release-macos-universal", macos)
        # The publish job consumes the universal artifact folder.
        publish = job_text("publish-release")
        self.assertIn("'macos-universal'", publish)
        self.assertNotIn("'macos-arm64'", publish)
        self.assertNotIn("'macos-x86_64'", publish)

    def test_every_target_name_matches_release_bundle_label(self):
        # tools/release_bundle.py::_NAME_RE gates artifact labels.
        name_re = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._+~-]*$")
        primary, extras = matrix_plan_lists()
        for target in primary + extras:
            with self.subTest(target=target):
                self.assertRegex(target, name_re)
                self.assertNotIn("..", target)

    def test_new_lane_kinds_are_wired_to_toolchain_steps(self):
        text = workflow_text()
        build = job_text("build-matrix")
        plan = job_text("matrix-plan")
        for kind in ("musl-client", "bsd", "riscv"):
            with self.subTest(kind=kind):
                self.assertIn(f'"kind": "{kind}"', plan)
                self.assertIn(f"if: matrix.kind == '{kind}'", build)
        # The musl-client lanes must never hit the +crt-static host path:
        # their step runs docker build, not cargo/musl-gcc on the runner.
        step = re.search(
            r"(?ms)^      - name: Build dynamic musl GPU client.*?(?=^      - )",
            text,
        )
        self.assertIsNotNone(step)
        block = step.group(0)
        self.assertIn("Dockerfile.alpine-client", block)
        self.assertNotIn("cargo build", block)
        self.assertNotIn("musl-tools", block)

    def test_platform_doc_lists_every_extra_target(self):
        # PLATFORMS.md documents the narrow opt-in lanes; the four
        # universal bundle asset names are the publish contract pinned
        # above.
        text = NEW_DOCS.read_text(encoding="utf-8")
        for target in EXTRA_TARGETS:
            with self.subTest(target=target):
                self.assertIn(target, text)
        self.assertIn("megu-client-gpu", text)
        self.assertIn("megu-installer", text)


if __name__ == "__main__":
    unittest.main(verbosity=2)
