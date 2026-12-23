#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-3.0-or-later
"""Contract checks for tools/install_windows.ps1.

The suite is static: it pins the published asset names, the fail-closed
checksum stage and the zero-clutter install shape (no shortcuts, no
$env:LOCALAPPDATA tree, no PATH edits on install), so it runs anywhere
Python does — no PowerShell required (stdlib only).
"""

from pathlib import Path
import re
import unittest


ROOT = Path(__file__).resolve().parents[1]
INSTALLER = ROOT / "tools" / "install_windows.ps1"
FALLBACK_VERSION = "v0.1.0-beta.21"


def _code_lines(text):
    """Script lines minus comments: assertions target behavior, not the docs."""
    return [
        line
        for line in text.splitlines()
        if not line.lstrip().startswith("#")
    ]


def _function_body(text, name):
    """Return `function <name> ... { ... }` by matching closing braces."""
    start = text.index(f"function {name}")
    brace = text.index("{", start)
    depth = 0
    for index in range(brace, len(text)):
        char = text[index]
        if char == "{":
            depth += 1
        elif char == "}":
            depth -= 1
            if depth == 0:
                return text[start:index + 1]
    raise AssertionError(f"unbalanced braces in function {name}")


class InstallWindowsScriptTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.text = INSTALLER.read_text(encoding="utf-8")
        cls.code = "\n".join(_code_lines(cls.text))

    def branch(self, start_marker, end_marker):
        start = self.code.index(start_marker)
        return self.code[start:self.code.index(end_marker, start)]

    def assert_order(self, region, first, second):
        """`first` must be present in `region` and execute before `second`."""
        self.assertIn(first, region)
        self.assertIn(second, region)
        self.assertLess(
            region.index(first),
            region.index(second),
            f"{first!r} must run before {second!r}",
        )

    def test_declares_license_and_resolves_latest_release_by_default(self):
        self.assertEqual(
            self.text.splitlines()[0],
            "# SPDX-License-Identifier: LGPL-3.0-or-later",
        )
        # Default -Version is empty so bare installs resolve the newest
        # published GitHub release instead of pinning a stale beta tag.
        self.assertIn("[string]$Version = ''", self.code)
        self.assertIn(f"$FallbackVersion = '{FALLBACK_VERSION}'", self.code)
        self.assertIn("Resolve-LatestVersion", self.code)
        resolve_fn = _function_body(self.code, "Resolve-LatestVersion")
        self.assertIn("/releases?per_page=20", resolve_fn)
        self.assertIn("if ($rel.draft)", resolve_fn)
        self.assertIn("Compare-SemVer", resolve_fn)

    def test_declares_the_documented_switches(self):
        for parameter in (
            "[switch]$Prism",
            "[switch]$Uninstall",
            "[string]$MinecraftDir = ''",
        ):
            self.assertIn(parameter, self.code)

    def test_uses_real_published_asset_names(self):
        # The release publishes megu-windows-x64.zip (repacked from the
        # tarball), and ARM64 keeps its versioned extra-lane name.
        self.assertIn("'megu-windows-x64.zip'", self.code)
        self.assertIn("'windows-x64'", self.code)
        self.assertIn("'megu-%TAG%-windows-arm64.tar.gz'", self.code)
        self.assertIn("$archiveTemplate.Replace('%TAG%', $Version)", self.code)
        self.assertIn("'windows-arm64'", self.code)
        for stale in ("windows-x86_64", "megu-windows-x86_64"):
            self.assertNotIn(stale, self.code)

    def test_downloads_both_assets_and_the_sums_file(self):
        self.assertIn("'megu-bootstrapper.jar'", self.code)
        sums = self.code.index("'SHA256SUMS.txt'")
        fallback = self.code.index("'SHA256SUMS-all.txt'")
        self.assertLess(sums, fallback, "SHA256SUMS.txt must be tried first")
        self.assertIn("$archivePath = Get-ReleaseAsset $archiveName", self.code)
        self.assertIn("$jarPath = Get-ReleaseAsset $JarName", self.code)

    def test_verifies_archive_and_jar_checksums_fail_closed(self):
        verify = _function_body(self.code, "Assert-Checksum")
        # Exactly one digest line per asset, and a hard throw on mismatch.
        self.assertIn("$matching.Count -ne 1", verify)
        self.assertIn("throw", verify)
        self.assertIn("SHA-256 verification failed", verify)
        self.assertIn("Get-FileHash", verify)
        install = self.branch(
            "Write-Status 'Verifying SHA-256 checksums ...'", "} finally {"
        )
        self.assertIn("Assert-Checksum $archiveName", install)
        self.assertIn("Assert-Checksum $JarName", install)

    def test_extracts_the_bundle_before_running_the_installer(self):
        self.assertIn("Expand-Archive -LiteralPath $ArchivePath", self.code)
        self.assertIn("tar.exe -xzf $ArchivePath -C $stage", self.code)
        self.assertIn('$bundle = Join-Path $stage "megu-$Version-$target"', self.code)
        self.assertIn("'megu-installer.exe'", self.code)
        self.assertIn("'megu-client-gpu.exe'", self.code)

    def test_registers_the_minecraft_version_multiplayer_only(self):
        install = self.branch("if ($Prism) {\n        $installerArgs = @(", "} finally {")
        self.assertIn("'--no-runtime-data'", install)
        self.assertIn("'--client-bin', $clientExe", install)
        self.assertIn("'--bootstrap-jar', $jarPath", install)
        self.assertIn("'--minecraft-dir', $MinecraftDir", install)
        self.assertIn("Invoke-MeguInstaller $installerExe $installerArgs", install)

    def test_prism_switch_uses_the_prism_subcommand(self):
        prism = self.branch("if ($Prism) {\n        $installerArgs = @(", "} finally {")
        self.assertIn("@('prism')", prism)
        self.assertIn("@('client')", prism)
        self.assertIn("Prism Launcher", self.code)

    def test_creates_no_shortcuts_of_any_kind(self):
        for forbidden in (
            "WScript.Shell",
            "CreateShortcut",
            ".lnk",
            "Desktop",
            "Start Menu",
            "StartMenu",
            "ShellLink",
            "GetFolderPath",
            "New-ItemProperty",
        ):
            self.assertNotIn(forbidden, self.code)

    def test_install_does_not_touch_localappdata_or_path(self):
        """The normal install path (fresh or upgrade) only ever *removes*
        legacy artifacts: it must never mkdir %LOCALAPPDATA%\\megu and never
        append to the User PATH."""
        install = self.branch(
            "Write-Status 'Verifying SHA-256 checksums ...'", "} finally {"
        )
        for forbidden in (
            "SetEnvironmentVariable",
            "Add-UserPath",
            "New-Item",
            "New-ItemProperty",
        ):
            self.assertNotIn(forbidden, install)
        # Creating the legacy tree is forbidden anywhere in the script, and
        # the only PATH write is the removal in Remove-UserPathEntry.
        for forbidden in (
            "New-Item -ItemType Directory -Path $LegacyInstallRoot",
            "New-Item -Path $LegacyInstallRoot",
            "Add-UserPath",
        ):
            self.assertNotIn(forbidden, self.code)
        self.assertEqual(self.code.count("SetEnvironmentVariable"), 1)
        self.assertIn(
            "SetEnvironmentVariable",
            _function_body(self.code, "Remove-UserPathEntry"),
        )

    def test_path_mutation_exists_only_for_legacy_uninstall(self):
        """PATH mutation is strictly removal-only and only in
        Remove-UserPathEntry, which runs from Remove-LegacyInstall."""
        path_fn = _function_body(self.code, "Remove-UserPathEntry")
        self.assertIn("SetEnvironmentVariable", path_fn)
        self.assertNotIn("Add-UserPath", self.code)
        self.assertEqual(self.code.count("SetEnvironmentVariable"), 1)
        # Remove-UserPathEntry only ever rebuilds the PATH without the entry.
        self.assertIn("$kept", path_fn)
        self.assertNotIn("kept +=", path_fn)

        install = self.branch(
            "Write-Status 'Verifying SHA-256 checksums ...'", "} finally {"
        )
        self.assert_order(
            install, "Invoke-MeguInstaller $installerExe $installerArgs",
            "Remove-LegacyInstall",
        )
        uninstall = self.branch(
            "if ($Uninstall) {", "Write-Status 'Verifying SHA-256 checksums ...'"
        )
        self.assert_order(
            uninstall, "Invoke-MeguInstaller $installerExe $installerArgs",
            "Remove-LegacyInstall",
        )
        self.assertIn("$LegacyInstallRoot", self.code)

    def test_legacy_cleanup_removes_only_the_beta11_layout(self):
        """%LOCALAPPDATA%\\megu is also where current Megu resolves its Windows
        cache root, so the legacy sweep must be surgical: the beta.11 binary
        layout goes, a non-empty root survives, and PATH is only ever cut."""
        body = _function_body(self.code, "Remove-LegacyInstall")
        for name in ("'current'", "'previous'", "'rollback-staging'"):
            self.assertIn(name, self.code)
        for name in (
            "'megu.exe'", "'megu-client-gpu.exe'", "'megu-installer.exe'"
        ):
            self.assertIn(name, self.code)
        # The root is removed only after an emptiness check, so a cache tree
        # current Megu still owns is never destroyed.
        guard = "Get-ChildItem -LiteralPath $LegacyInstallRoot -Force"
        self.assertIn(guard, body)
        self.assertIn("Remove-Item -LiteralPath $LegacyInstallRoot", body)
        self.assertLess(
            body.index(guard),
            body.index("Remove-Item -LiteralPath $LegacyInstallRoot"),
        )
        # Nothing here creates the tree or grows PATH.
        for forbidden in ("Add-UserPath", "New-Item"):
            self.assertNotIn(forbidden, body)
        self.assertIn("Remove-UserPathEntry", body)

    def test_uninstall_checks_the_installer_exit_code(self):
        uninstall = self.branch(
            "if ($Uninstall) {", "Write-Status 'Verifying SHA-256 checksums ...'"
        )
        self.assertIn("'uninstall'", uninstall)
        self.assertIn("Invoke-MeguInstaller $installerExe $installerArgs", uninstall)
        self.assertIn("megu-installer-$target.exe", uninstall)
        invoke = _function_body(self.code, "Invoke-MeguInstaller")
        self.assertIn("if ($LASTEXITCODE -ne 0)", invoke)
        self.assertIn("throw", invoke)

    def test_temp_directory_is_removed_in_finally(self):
        self.assertIn("[IO.Path]::GetTempPath()", self.code)
        finally_block = self.code[self.code.index("} finally {"):]
        self.assertIn("Remove-Item -LiteralPath $work -Recurse -Force", finally_block)

    def test_reports_one_clear_completion_line(self):
        self.assertIn(
            "Complete! Open Minecraft Launcher and select 'Megu (1.21.1)'.",
            self.code,
        )
        self.assertIn(
            "Complete! Open Prism Launcher and launch the 'Megu (1.21.1)' instance.",
            self.code,
        )

    def test_all_functions_are_brace_balanced(self):
        names = re.findall(r"^function ([A-Za-z0-9_-]+)", self.code, re.MULTILINE)
        self.assertEqual(
            sorted(names),
            sorted([
                "Write-Status",
                "Compare-SemVer",
                "Resolve-LatestVersion",
                "Get-ReleaseAsset",
                "Assert-Checksum",
                "Expand-ReleaseArchive",
                "Invoke-MeguInstaller",
                "Remove-UserPathEntry",
                "Remove-LegacyInstall",
            ]),
        )
        for name in names:
            _function_body(self.code, name)


if __name__ == "__main__":
    unittest.main()
