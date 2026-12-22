#!/usr/bin/env sh
# SPDX-License-Identifier: LGPL-3.0-or-later
# Megu (megu-mc) macOS installer — downloads the verified universal macOS
# release bundle, checks SHA-256 digests, and registers `Megu (1.21.1)` as a
# version in the Minecraft Launcher (or Prism Launcher). The launcher profile
# is the only thing left behind: the bundle, the bootstrapper jar and the
# staging directories all live under a temporary directory that is removed on
# exit.
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/nekomario28/megu-mc/main/tools/install_macos.sh | sh
#   sh tools/install_macos.sh [client|prism|uninstall]
#   sh tools/install_macos.sh client --accept-eula --download-vanilla-server
#
# Running with no arguments installs the Official Launcher profile as
# multiplayer-only (`client --no-runtime-data`): a fresh machine has no 1.21.1
# runtime data, and megu-installer refuses to install a client whose
# singleplayer world could not generate. Add `--accept-eula
# --download-vanilla-server` yourself for local singleplayer data.
#
# This script deliberately creates nothing else: no /Applications copy, no
# Dock or Desktop item, no shell profile or PATH edit.
#
# Environment:
#   MEGU_VERSION           Release tag to install (default: v0.1.0-beta.15)
#   MEGU_GITHUB_REPO       owner/repo override (default: nekomario28/megu-mc)
#   MEGU_RELEASE_BASE_URL  Full base URL override for mirrors

set -eu

REPO="${MEGU_GITHUB_REPO:-nekomario28/megu-mc}"
VERSION="${MEGU_VERSION:-v0.1.0-beta.15}"
TARGET="macos-universal"
ARCHIVE="megu-${TARGET}.tar.gz"
JAR="megu-bootstrapper.jar"
SUMS="SHA256SUMS.txt"

say() {
    printf '[megu-install] %s\n' "$*"
}

die() {
    printf '[megu-install] error: %s\n' "$*" >&2
    exit 1
}

# http_get <url> <output> [progress]: curl when present, otherwise wget.
# Shows a progress bar on interactive terminals for large archives.
http_get() {
    _url="$1"
    _out="$2"
    _progress="${3:-}"
    if command -v curl >/dev/null 2>&1; then
        if [ "$_progress" = "progress" ] && [ -t 2 ]; then
            curl -fL --progress-bar "$_url" -o "$_out" && return 0
        else
            curl -fsSL "$_url" -o "$_out" && return 0
        fi
    fi
    if command -v wget >/dev/null 2>&1; then
        wget -q -O "$_out" "$_url" && return 0
    fi
    return 1
}

# sha256_of <file>: FileHash-style lowercase hex digest. macOS ships shasum;
# sha256sum is accepted so the source tree installers stay testable on Linux.
sha256_of() {
    if command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{ print $1 }'
    else
        sha256sum "$1" | awk '{ print $1 }'
    fi
}

# verify_sha256 <file>: the release checksum file must list exactly one digest
# for <file>, and it must match the downloaded bytes.
verify_sha256() {
    _file="$1"
    _expected="$(awk -v file="$_file" \
        '$2 == file { print $1; count++ } END { if (count != 1) exit 1 }' \
        "${WORK}/${SUMS}")" \
        || die "exactly one checksum for ${_file} not found in ${SUMS}"
    _actual="$(sha256_of "${WORK}/${_file}")"
    [ "$_actual" = "$_expected" ] \
        || die "SHA-256 verification failed for ${_file} (expected ${_expected}, got ${_actual})"
}

OS="$(uname -s)"
[ "$OS" = "Darwin" ] || die "this installer targets macOS (detected OS: $OS); use install_linux.sh or install_windows.ps1 instead"

if ! command -v curl >/dev/null 2>&1 && ! command -v wget >/dev/null 2>&1; then
    die "neither curl nor wget found; macOS ships curl, so check that PATH is intact"
fi
if ! command -v shasum >/dev/null 2>&1 && ! command -v sha256sum >/dev/null 2>&1; then
    die "neither shasum nor sha256sum found; cannot verify release checksums"
fi
for _cmd in tar awk mktemp rm; do
    command -v "$_cmd" >/dev/null 2>&1 || die "required command not found: $_cmd"
done

BASE_URL="${MEGU_RELEASE_BASE_URL:-https://github.com/${REPO}/releases/download/${VERSION}}"
TMP_ROOT="${TMPDIR:-$([ -d /data/tmp ] && echo /data/tmp || echo /tmp)}"
WORK="$(mktemp -d "${TMP_ROOT%/}/megu-install.XXXXXXXX")"

# Everything this installer wrote lives inside $WORK; nothing survives except
# the launcher profile megu-installer registers.
cleanup() {
    rm -rf "$WORK" 2>/dev/null || true
}
trap cleanup EXIT INT TERM

say "Downloading Megu ${VERSION} (${TARGET}) ..."
if ! http_get "${BASE_URL}/${SUMS}" "${WORK}/${SUMS}"; then
    # Older releases only published the SHA256SUMS-all.txt alias.
    SUMS="SHA256SUMS-all.txt"
    http_get "${BASE_URL}/${SUMS}" "${WORK}/${SUMS}" \
        || die "download failed: ${BASE_URL}/${SUMS}"
fi
http_get "${BASE_URL}/${ARCHIVE}" "${WORK}/${ARCHIVE}" progress \
    || die "download failed: ${BASE_URL}/${ARCHIVE}"
http_get "${BASE_URL}/${JAR}" "${WORK}/${JAR}" \
    || die "download failed: ${BASE_URL}/${JAR}"

say "Verifying SHA-256 checksums ..."
verify_sha256 "$ARCHIVE"
verify_sha256 "$JAR"

tar -xzf "${WORK}/${ARCHIVE}" -C "${WORK}" \
    || die "release archive extraction failed"
BUNDLE_DIR="${WORK}/megu-${VERSION}-${TARGET}"
[ -d "$BUNDLE_DIR" ] || die "expected extracted directory ${BUNDLE_DIR} not found"
[ -f "${BUNDLE_DIR}/megu-installer" ] \
    || die "the verified ${ARCHIVE} does not contain megu-installer"
chmod 0755 "${BUNDLE_DIR}/megu-installer"

# The bundle arrives through a browser download, so it may carry the macOS
# quarantine attribute; clear it best-effort instead of leaving Gatekeeper to
# block a binary the checksum already vouched for.
if command -v xattr >/dev/null 2>&1; then
    xattr -dr com.apple.quarantine "$BUNDLE_DIR" 2>/dev/null || true
fi

if [ "$#" -eq 0 ]; then
    set -- client
fi

# Complete a client/prism invocation: the bootstrapper jar and the GPU client
# ship inside this same verified bundle, so hand their paths to the installer
# instead of making the user rediscover them, and never inject a flag the
# user already supplied (megu-installer rejects duplicates).
case "$1" in
    client|prism)
        _mode="$1"
        shift
        _runtime=0
        _jar=0
        _client=0
        for _arg in "$@"; do
            case "$_arg" in
                --accept-eula|--download-vanilla-server|--vanilla-server-jar|--vanilla-client-jar|--no-runtime-data)
                    _runtime=1
                    ;;
                --bootstrap-jar) _jar=1 ;;
                --client-bin) _client=1 ;;
            esac
        done
        set -- "$_mode" "$@"
        if [ "$_runtime" -eq 0 ]; then
            set -- "$@" --no-runtime-data
        fi
        if [ "$_jar" -eq 0 ]; then
            set -- "$@" --bootstrap-jar "${WORK}/${JAR}"
        fi
        if [ "$_client" -eq 0 ] && [ -f "${BUNDLE_DIR}/megu-client-gpu" ]; then
            set -- "$@" --client-bin "${BUNDLE_DIR}/megu-client-gpu"
        fi
        ;;
esac

status=0
"${BUNDLE_DIR}/megu-installer" "$@" || status=$?
[ "$status" -eq 0 ] || die "megu-installer failed (exit ${status})"

case "$1" in
    prism) say "Complete! Open Prism Launcher and launch the 'Megu (1.21.1)' instance." ;;
    uninstall) say "Complete! Removed the 'Megu (1.21.1)' version from the Minecraft Launcher." ;;
    *) say "Complete! Open Minecraft Launcher and select 'Megu (1.21.1)'." ;;
esac
