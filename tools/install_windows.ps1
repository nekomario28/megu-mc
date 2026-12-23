# SPDX-License-Identifier: LGPL-3.0-or-later
# Megu (megu-mc) Windows installer — downloads the verified Windows release
# bundle, checks SHA-256 digests, and registers `Megu (1.21.1)` as a version in
# the Minecraft Launcher (or Prism Launcher).
#
# Install or update Megu:
#   irm https://raw.githubusercontent.com/nekomario28/megu-mc/main/tools/install_windows.ps1 | iex
#
# Options:
#   -Version <tag>       Release tag to install (default: latest published GitHub release)
#   -Prism               Register the version in Prism Launcher instead
#   -MinecraftDir <dir>  Custom .minecraft directory (Official Launcher)
#   -Uninstall           Remove `Megu (1.21.1)` from the Official Launcher and
#                        clean up the beta.11-era %LOCALAPPDATA%\megu layout
#                        plus the User PATH entry older scripts added
#
# The launcher version is the only thing this script creates. It does not add
# Desktop or Start Menu shortcuts, does not copy binaries to %LOCALAPPDATA%\megu,
# and does not modify PATH: the bundle, the bootstrapper jar and the expansion
# staging all live under a temporary directory removed on exit. Every run also
# deletes the stale %LOCALAPPDATA%\megu binary layout and dead User PATH entry
# that pre-beta.12 versions of this script created, so an upgrade leaves no
# second installation behind.
[CmdletBinding()]
param(
    [string]$Version = '',
    [switch]$Prism,
    [switch]$Uninstall,
    [string]$MinecraftDir = ''
)

$ErrorActionPreference = 'Stop'
$Repository = 'nekomario28/megu-mc'
$FallbackVersion = 'v0.1.0-beta.20'
$JarName = 'megu-bootstrapper.jar'
# Older script versions unpacked binaries here and prepended this directory to
# the User PATH; Remove-LegacyInstall removes both so nothing stale survives.
$LegacyInstallRoot = Join-Path $env:LOCALAPPDATA 'megu'
# The exact layout the beta.11-era script left behind (see this file at
# aa818c512): binaries under current/ (PATH target), the rollback pair beside
# it. Current Megu resolves %LOCALAPPDATA%\megu as its Windows cache root, so
# only this layout is removed — never the whole tree.
$LegacyInstallDirs = @('current', 'previous', 'rollback-staging')
$LegacyInstallFiles = @('megu.exe', 'megu-client-gpu.exe', 'megu-installer.exe')

function Write-Status([string]$Message) {
    Write-Host "[megu-install] $Message"
}

function Compare-SemVer([string]$Left, [string]$Right) {
    $a = $Left.TrimStart('v')
    $b = $Right.TrimStart('v')
    $aParts = $a -split '-', 2
    $bParts = $b -split '-', 2
    $aCore = @($aParts[0] -split '\.')
    $bCore = @($bParts[0] -split '\.')
    for ($i = 0; $i -lt 3; $i++) {
        $av = [int64]$aCore[$i]
        $bv = [int64]$bCore[$i]
        if ($av -ne $bv) { return [Math]::Sign($av - $bv) }
    }
    $aPre = if ($aParts.Count -gt 1) { $aParts[1] } else { '' }
    $bPre = if ($bParts.Count -gt 1) { $bParts[1] } else { '' }
    if ($aPre -eq '' -and $bPre -eq '') { return 0 }
    if ($aPre -eq '') { return 1 }
    if ($bPre -eq '') { return -1 }
    $aIds = @($aPre -split '\.')
    $bIds = @($bPre -split '\.')
    $max = [Math]::Max($aIds.Count, $bIds.Count)
    for ($i = 0; $i -lt $max; $i++) {
        if ($i -ge $aIds.Count) { return -1 }
        if ($i -ge $bIds.Count) { return 1 }
        $ai = $aIds[$i]; $bi = $bIds[$i]
        if ($ai -ceq $bi) { continue }
        $aNum = $ai -match '^[0-9]+$'
        $bNum = $bi -match '^[0-9]+$'
        if ($aNum -and $bNum) { return [Math]::Sign([int64]$ai - [int64]$bi) }
        if ($aNum -and -not $bNum) { return -1 }
        if (-not $aNum -and $bNum) { return 1 }
        return [string]::CompareOrdinal($ai, $bi)
    }
    return 0
}

function Resolve-LatestVersion([string]$Repo, [string]$ArchiveTemplate, [string]$RequiredJar) {
    $apiUrl = "https://api.github.com/repos/$Repo/releases?per_page=20"
    $headers = @{ Accept = 'application/vnd.github+json'; 'User-Agent' = 'megu-install' }
    try {
        $releases = Invoke-RestMethod -Uri $apiUrl -Headers $headers -TimeoutSec 15 -UseBasicParsing
    } catch {
        Write-Status "note: could not query latest release; falling back to $FallbackVersion"
        return $FallbackVersion
    }
    $best = ''
    foreach ($rel in @($releases)) {
        if ($rel.draft) { continue }
        $tag = [string]$rel.tag_name
        if ($tag -notmatch '^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z][0-9A-Za-z.-]*)?$' -or $tag.Contains('..')) {
            continue
        }
        $wantArchive = $ArchiveTemplate.Replace('%TAG%', $tag)
        $assetNames = @($rel.assets | ForEach-Object { [string]$_.name })
        if (($assetNames -contains $wantArchive) -and ($assetNames -contains $RequiredJar)) {
            if ($best -eq '' -or (Compare-SemVer $tag $best) -gt 0) {
                $best = $tag
            }
        }
    }
    if ($best -ne '') {
        return $best
    }
    Write-Status "note: no published release matched this host's bundle; falling back to $FallbackVersion"
    return $FallbackVersion
}

function Get-ReleaseAsset([string]$Name, [switch]$Optional) {
    $destination = Join-Path $work $Name
    try {
        Invoke-WebRequest -Uri "$releaseUrl/$Name" -OutFile $destination -UseBasicParsing
    } catch {
        if ($Optional) {
            Write-Status "note: $Name is not published for $Version; skipping"
            return $null
        }
        throw "Download failed for ${Name}: $($_.Exception.Message)"
    }
    return $destination
}

function Assert-Checksum([string]$Name) {
    $path = Join-Path $work $Name
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
        throw "Missing downloaded asset: $Name"
    }
    $pattern = '^[0-9a-f]{64}  ' + [regex]::Escape($Name) + '$'
    $matching = @(Get-Content -LiteralPath $sumsPath | Where-Object { $_ -imatch $pattern })
    if ($matching.Count -ne 1) {
        throw "Expected exactly one $sumsName entry for ${Name} (found $($matching.Count))."
    }
    $expected = ($matching[0] -split '  ', 2)[0].ToLowerInvariant()
    $actual = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -cne $expected) {
        throw "SHA-256 verification failed for ${Name} (expected $expected, got $actual)."
    }
}

function Expand-ReleaseArchive([string]$ArchivePath) {
    $stage = Join-Path $work 'stage'
    New-Item -ItemType Directory -Path $stage -Force | Out-Null
    if ($archiveKind -eq 'zip') {
        Expand-Archive -LiteralPath $ArchivePath -DestinationPath $stage -Force
    } else {
        if (-not (Get-Command tar.exe -ErrorAction SilentlyContinue)) {
            throw 'tar.exe not found; Windows 10 1803 or newer is required to extract the ARM64 bundle.'
        }
        # Keep tar's chatter off this function's pipeline: the caller assigns
        # the returned staging path.
        $null = tar.exe -xzf $ArchivePath -C $stage
        if ($LASTEXITCODE -ne 0) {
            throw 'Release archive extraction failed.'
        }
    }
    return $stage
}

function Invoke-MeguInstaller([string]$InstallerExe, [string[]]$InstallerArgs) {
    & $InstallerExe @InstallerArgs
    if ($LASTEXITCODE -ne 0) {
        throw "megu-installer failed (exit code $LASTEXITCODE)."
    }
}

function Remove-UserPathEntry([string]$Entry) {
    $current = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (-not $current) { return $false }
    $parts = @($current -split ';' | Where-Object { $_ })
    $kept = @($parts | Where-Object { $_.TrimEnd('\') -ine $Entry.TrimEnd('\') })
    if ($kept.Count -eq $parts.Count) { return $false }
    [Environment]::SetEnvironmentVariable('Path', ($kept -join ';'), 'User')
    $env:Path = (@($env:Path -split ';' | Where-Object {
        $_ -and $_.TrimEnd('\') -ine $Entry.TrimEnd('\')
    }) -join ';')
    return $true
}

function Remove-LegacyInstall {
    $removed = @()
    foreach ($name in $LegacyInstallDirs) {
        $path = Join-Path $LegacyInstallRoot $name
        if (Test-Path -LiteralPath $path) {
            Remove-Item -LiteralPath $path -Recurse -Force
            $removed += $path
        }
    }
    foreach ($name in $LegacyInstallFiles) {
        $path = Join-Path $LegacyInstallRoot $name
        if (Test-Path -LiteralPath $path -PathType Leaf) {
            Remove-Item -LiteralPath $path -Force
            $removed += $path
        }
    }
    # The root is only dropped once the legacy entries are gone and nothing
    # else lives there, so a cache tree that current Megu still owns survives.
    if ((Test-Path -LiteralPath $LegacyInstallRoot -PathType Container) -and
        @(Get-ChildItem -LiteralPath $LegacyInstallRoot -Force).Count -eq 0) {
        Remove-Item -LiteralPath $LegacyInstallRoot -Recurse -Force
        $removed += $LegacyInstallRoot
    }
    if (Remove-UserPathEntry $LegacyInstallRoot) {
        $removed += "User PATH entry $LegacyInstallRoot"
    }
    if (Remove-UserPathEntry (Join-Path $LegacyInstallRoot 'current')) {
        $removed += "User PATH entry $(Join-Path $LegacyInstallRoot 'current')"
    }
    if ($removed.Count -gt 0) {
        Write-Status "Removed legacy artifacts: $($removed -join '; ')"
    }
}

$architecture = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
switch ($architecture) {
    'X64' {
        $target = 'windows-x64'
        # The x64 bundle is repacked as a real zip under a versionless name.
        $archiveTemplate = 'megu-windows-x64.zip'
        $archiveKind = 'zip'
    }
    'Arm64' {
        $target = 'windows-arm64'
        # ARM64 is an opt-in extra lane and keeps its versioned tarball name.
        $archiveTemplate = 'megu-%TAG%-windows-arm64.tar.gz'
        $archiveKind = 'tar.gz'
    }
    default {
        throw "Unsupported Windows architecture '$architecture' (supported: x64, ARM64)."
    }
}

if (-not $Version) {
    Write-Status 'Checking latest Megu release ...'
    $Version = Resolve-LatestVersion $Repository $archiveTemplate $JarName
}

if ($Version -notmatch '^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z][0-9A-Za-z.-]*)?$' -or $Version.Contains('..')) {
    throw "Invalid release version: $Version"
}

$archiveName = $archiveTemplate.Replace('%TAG%', $Version)

$releaseUrl = "https://github.com/$Repository/releases/download/$Version"
$work = Join-Path ([IO.Path]::GetTempPath()) ("megu-install-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $work -Force | Out-Null

try {
    $sumsName = 'SHA256SUMS.txt'
    $sumsPath = Join-Path $work $sumsName
    try {
        Invoke-WebRequest -Uri "$releaseUrl/$sumsName" -OutFile $sumsPath -UseBasicParsing
    } catch {
        # Older releases only published the SHA256SUMS-all.txt alias.
        $sumsName = 'SHA256SUMS-all.txt'
        $sumsPath = Join-Path $work $sumsName
        Invoke-WebRequest -Uri "$releaseUrl/$sumsName" -OutFile $sumsPath -UseBasicParsing
    }

    if ($Uninstall) {
        $installerArgs = @('uninstall')
        if ($MinecraftDir) {
            $installerArgs += @('--minecraft-dir', $MinecraftDir)
        }
        $standalone = "megu-installer-$target.exe"
        $installerExe = Get-ReleaseAsset $standalone -Optional
        if ($installerExe) {
            Assert-Checksum $standalone
        } else {
            $archivePath = Get-ReleaseAsset $archiveName
            Assert-Checksum $archiveName
            $stage = Expand-ReleaseArchive $archivePath
            $bundle = Join-Path $stage "megu-$Version-$target"
            $installerExe = Join-Path $bundle 'megu-installer.exe'
            if (-not (Test-Path -LiteralPath $installerExe -PathType Leaf)) {
                throw "The verified $archiveName does not contain megu-installer.exe."
            }
        }
        Invoke-MeguInstaller $installerExe $installerArgs
        Remove-LegacyInstall
        Write-Host "Complete! Removed the 'Megu (1.21.1)' version from the Minecraft Launcher."
        return
    }

    $archivePath = Get-ReleaseAsset $archiveName
    $jarPath = Get-ReleaseAsset $JarName
    Write-Status 'Verifying SHA-256 checksums ...'
    Assert-Checksum $archiveName
    Assert-Checksum $JarName

    $stage = Expand-ReleaseArchive $archivePath
    $bundle = Join-Path $stage "megu-$Version-$target"
    if (-not (Test-Path -LiteralPath $bundle -PathType Container)) {
        throw "Expected archive directory is missing: $bundle"
    }
    $installerExe = Join-Path $bundle 'megu-installer.exe'
    $clientExe = Join-Path $bundle 'megu-client-gpu.exe'
    foreach ($required in @($installerExe, $clientExe)) {
        if (-not (Test-Path -LiteralPath $required -PathType Leaf)) {
            throw "The verified $archiveName does not contain $(Split-Path -Leaf $required)."
        }
    }

    if ($Prism) {
        $installerArgs = @('prism')
    } else {
        $installerArgs = @('client')
    }
    $installerArgs += '--no-runtime-data'
    $installerArgs += @('--client-bin', $clientExe)
    $installerArgs += @('--bootstrap-jar', $jarPath)
    if (-not $Prism -and $MinecraftDir) {
        $installerArgs += @('--minecraft-dir', $MinecraftDir)
    }

    Invoke-MeguInstaller $installerExe $installerArgs
    # Upgrading from a beta.11-era script leaves the stale %LOCALAPPDATA%\megu
    # binary layout and a dead User PATH entry behind; Remove-LegacyInstall is
    # a silent no-op once they are gone and never recreates either.
    Remove-LegacyInstall

    if ($Prism) {
        Write-Host "Complete! Open Prism Launcher and launch the 'Megu (1.21.1)' instance."
    } else {
        Write-Host "Complete! Open Minecraft Launcher and select 'Megu (1.21.1)'."
    }
} finally {
    if (Test-Path -LiteralPath $work) {
        Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
    }
}
