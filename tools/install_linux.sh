#!/usr/bin/env sh
# SPDX-License-Identifier: LGPL-3.0-or-later
# Megu (megu-mc) Linux installer — downloads the verified Linux release bundle,
# checks SHA-256 digests, and registers `Megu (1.21.1)` as a version in the
# Minecraft Launcher (or Prism Launcher). For normal version installs, nothing
# outside the launcher profile is left behind; `--binaries-only` / `server` /
# `portable` stage the CLI binaries under ~/.local.
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/nekomario28/megu-mc/main/tools/install_linux.sh | sh
#   sh tools/install_linux.sh [client|prism|server --dir <path>|uninstall|--binaries-only]
#
# Running with no arguments installs the Official Launcher version directly
# (`client --no-runtime-data`) from a temporary directory that is deleted on
# exit: no Desktop entries, no menu items, no ~/.local clutter, no PATH edits.
# Pass `--accept-eula --download-vanilla-server` yourself for local
# singleplayer server-data generation.
#
# Launcher binaries in `~/.minecraft/bin` are replaced with a staged copy plus
# `mv -f` (a rename), so upgrading while the old client is still running never
# hits ETXTBSY and never leaves a half-written binary. Every run also removes
# the `~/.local/share/megu/megu-v*` bundles and the `~/.local/bin` symlinks that
# pre-beta.12 versions of this script created, leaving unrelated files and
# symlinks pointing elsewhere untouched.
#
# Environment:
#   MEGU_TARGET         Override the detected release target: linux-x64 or
#                       linux-arm64 for the universal bundles, or an opt-in
#                       extra lane such as linux-x86_64-musl
#   MEGU_VERSION        Release tag to install (default: latest published GitHub release)
#   MEGU_GITHUB_REPO    owner/repo override (default: nekomario28/megu-mc)
#   MEGU_RELEASE_BASE_URL  Full base URL override for mirrors
#   MEGU_RELEASES_API_URL  GitHub Releases API URL override

set -eu

REPO="${MEGU_GITHUB_REPO:-nekomario28/megu-mc}"
FALLBACK_VERSION="v0.1.0-beta.20"
RELEASES_API_URL="${MEGU_RELEASES_API_URL:-https://api.github.com/repos/${REPO}/releases?per_page=20}"
INSTALL_ROOT="${MEGU_INSTALL_DIR:-$HOME/.local/share/megu}"
BIN_DIR="${MEGU_BIN_DIR:-$HOME/.local/bin}"

say() {
    printf '[megu-install] %s\n' "$*"
}

die() {
    printf '[megu-install] error: %s\n' "$*" >&2
    exit 1
}

need_cmd() {
    command -v "$1" >/dev/null 2>&1 || die "required command not found: $1"
}

# install_bin_atomic <src> <dst>: replace <dst> with <src> atomically.
#
# `cp -f` straight onto a binary that is currently executing fails with
# ETXTBSY on Linux, which turns an in-place upgrade of a running client into a
# hard install failure. Stage the new file beside the target and `mv -f` it
# into place: rename(2) is atomic and never opens the busy inode.
install_bin_atomic() {
    _src="$1"
    _dst="$2"
    _tmp="${_dst}.megu-tmp.$$"
    cp -f "$_src" "$_tmp" || { rm -f "$_tmp"; die "failed to stage ${_dst}"; }
    chmod 0755 "$_tmp"
    mv -f "$_tmp" "$_dst" || { rm -f "$_tmp"; die "failed to replace ${_dst}"; }
}

# symlink_target <link>: print the target of a symlink. `readlink` is in
# coreutils and BusyBox but not in POSIX, so fall back to parsing `ls -ld`.
symlink_target() {
    if command -v readlink >/dev/null 2>&1; then
        readlink "$1" 2>/dev/null || printf ''
        return 0
    fi
    ls -ld "$1" 2>/dev/null | sed 's/^.* -> //' || printf ''
    return 0
}

# http_get <url> <output> [progress]: fetch a URL with curl when available,
# otherwise wget (BusyBox wget on Alpine supports `-q -O <file> <url>`).
# Shows a progress bar on interactive terminals for large archives so the
# download never appears hung.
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

# http_get_api <url> <output>: fetch GitHub Releases JSON with a short timeout.
http_get_api() {
    _url="$1"
    _out="$2"
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL --connect-timeout 5 --max-time 15 \
            -H "Accept: application/vnd.github+json" \
            -H "User-Agent: megu-install" \
            "$_url" -o "$_out" && return 0
    fi
    if command -v wget >/dev/null 2>&1; then
        wget -q -O "$_out" "$_url" && return 0
    fi
    return 1
}

# resolve_latest_version <archive_template> <client_archive_template> <jar_name>:
# query GitHub Releases (including prereleases) and select the highest SemVer
# non-draft tag that ships this host's bundle and bootstrapper JAR.
resolve_latest_version() {
    _arch_tmpl="$1"
    _client_tmpl="$2"
    _jar="$3"
    _api_file="${WORK}/releases.json"
    if ! http_get_api "$RELEASES_API_URL" "$_api_file"; then
        return 1
    fi
    tr '{},[]' '\n' < "$_api_file" | awk \
        -v arch_tmpl="$_arch_tmpl" \
        -v client_tmpl="$_client_tmpl" \
        -v jar="$_jar" '
function extract_str(s, key,   pat, pos, rest) {
    pat = "\"" key "\""
    pos = index(s, pat)
    if (pos == 0) return ""
    rest = substr(s, pos + length(pat))
    sub(/^[[:space:]]*:[[:space:]]*"/, "", rest)
    sub(/".*$/, "", rest)
    return rest
}
function ver_gt(a, b,   ac, bc, ap, bp, am, bm, an, bn, i, maxn, ai, bi, anum, bnum) {
    if (b == "") return 1
    sub(/^v/, "", a); sub(/^v/, "", b)
    ap = ""; bp = ""
    if (index(a, "-") > 0) { ap = substr(a, index(a, "-") + 1); a = substr(a, 1, index(a, "-") - 1) }
    if (index(b, "-") > 0) { bp = substr(b, index(b, "-") + 1); b = substr(b, 1, index(b, "-") - 1) }
    split(a, am, "."); split(b, bm, ".")
    for (i = 1; i <= 3; i++) {
        if ((am[i] + 0) != (bm[i] + 0)) return (am[i] + 0) > (bm[i] + 0)
    }
    if (ap == "" && bp == "") return 0
    if (ap == "") return 1
    if (bp == "") return 0
    an = split(ap, ac, "."); bn = split(bp, bc, ".")
    maxn = (an > bn) ? an : bn
    for (i = 1; i <= maxn; i++) {
        if (i > an) return 0
        if (i > bn) return 1
        ai = ac[i]; bi = bc[i]
        if (ai == bi) continue
        anum = (ai ~ /^[0-9]+$/); bnum = (bi ~ /^[0-9]+$/)
        if (anum && bnum) return (ai + 0) > (bi + 0)
        if (anum && !bnum) return 0
        if (!anum && bnum) return 1
        return ai > bi
    }
    return 0
}
function flush_rel() {
    if (tag != "" && draft == 0 && has_arch && has_jar && (want_client == "" || has_client)) {
        if (ver_gt(tag, best)) best = tag
    }
}
/"tag_name"[[:space:]]*:/ {
    flush_rel()
    t = extract_str($0, "tag_name")
    if (t ~ /^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z][0-9A-Za-z.-]*)?$/ && index(t, "..") == 0) {
        tag = t
        draft = 1
        in_assets = 0
        has_arch = 0
        has_jar = 0
        has_client = 0
        want_arch = arch_tmpl; gsub(/%TAG%/, tag, want_arch)
        want_client = client_tmpl; gsub(/%TAG%/, tag, want_client)
    } else {
        tag = ""
    }
    next
}
tag != "" && !in_assets && /"draft"[[:space:]]*:[[:space:]]*false/ { draft = 0; next }
tag != "" && !in_assets && /"draft"[[:space:]]*:[[:space:]]*true/  { draft = 1; next }
tag != "" && /"assets"[[:space:]]*:/ { in_assets = 1; next }
tag != "" && (/"tarball_url"[[:space:]]*:/ || /"body"[[:space:]]*:/) { in_assets = 0; next }
tag != "" && in_assets && /"name"[[:space:]]*:/ {
    n = extract_str($0, "name")
    if (n == want_arch) has_arch = 1
    if (n == jar) has_jar = 1
    if (want_client != "" && n == want_client) has_client = 1
}
END {
    flush_rel()
    if (best != "") print best
}
'
}

is_musl() {
    if command -v ldd >/dev/null 2>&1; then
        if ldd --version 2>&1 | grep -qi musl; then
            return 0
        fi
    fi
    for _libc in /lib/ld-musl-*.so.1 /usr/lib/ld-musl-*.so.1 /lib/libc.musl-*.so.1; do
        if [ -e "$_libc" ]; then
            return 0
        fi
    done
    return 1
}

OS="$(uname -s)"
ARCH="$(uname -m)"
[ "$OS" = "Linux" ] || die "this installer targets Linux (detected OS: $OS)"

if [ -n "${MEGU_TARGET:-}" ]; then
    TARGET="$MEGU_TARGET"
else
    case "$ARCH" in
        x86_64|amd64) TARGET="linux-x64" ;;
        aarch64|arm64) TARGET="linux-arm64" ;;
        *) die "unsupported Linux architecture: $ARCH (supported: x86_64/amd64 -> linux-x64, aarch64/arm64 -> linux-arm64; musl and other extra lanes via MEGU_TARGET, e.g. linux-x86_64-musl)" ;;
    esac
    # The universal bundles are glibc builds; musl hosts must opt into the
    # extra lanes explicitly (those assets only exist on releases cut with
    # include_extra_targets).
    if is_musl; then
        die "musl libc detected: the universal linux-x64/linux-arm64 bundles are glibc builds and will not run here; set MEGU_TARGET to a musl lane (linux-x86_64-musl or linux-arm64-musl) on a release published with include_extra_targets"
    fi
fi

CLIENT_TARGET=""
ARCHIVE_TMPL=""
CLIENT_ARCHIVE_TMPL=""
case "$TARGET" in
    *-musl-client)
        die "MEGU_TARGET must be the server target (linux-*-musl), not the client-only target ($TARGET); the installer downloads both halves itself"
        ;;
    linux-x64|linux-arm64)
        # The four public bundles use versionless asset names, but the
        # tarball still extracts to megu-<version>-<target>/.
        ARCHIVE_TMPL="megu-${TARGET}.tar.gz"
        ;;
    *-musl)
        CLIENT_TARGET="${TARGET}-client"
        CLIENT_ARCHIVE_TMPL="megu-%TAG%-${CLIENT_TARGET}.tar.gz"
        ARCHIVE_TMPL="megu-%TAG%-${TARGET}.tar.gz"
        ;;
    *)
        # Opt-in extra lanes keep the versioned per-target asset names.
        ARCHIVE_TMPL="megu-%TAG%-${TARGET}.tar.gz"
        ;;
esac

if ! command -v curl >/dev/null 2>&1 && ! command -v wget >/dev/null 2>&1; then
    die "neither curl nor wget found; install one to download the release (e.g. apk add wget on Alpine)"
fi
need_cmd tar
need_cmd awk
need_cmd tr
need_cmd sha256sum
need_cmd mktemp

JAR="megu-bootstrapper.jar"
SUMS="SHA256SUMS.txt"

# Scratch root: TMPDIR wins, then /data/tmp when the host has it, then /tmp. The download
# staging area holds the archive, the bootstrapper and the checksum files.
TMP_ROOT="${TMPDIR:-$([ -d /data/tmp ] && echo /data/tmp || echo /tmp)}"
WORK="$(mktemp -d "$TMP_ROOT/megu-install.XXXXXXXX")"
cleanup() {
    rm -rf "$WORK" 2>/dev/null || true
}
trap cleanup EXIT INT TERM

if [ -n "${MEGU_VERSION:-}" ]; then
    VERSION="$MEGU_VERSION"
elif [ -n "${MEGU_RELEASE_BASE_URL:-}" ]; then
    VERSION="$FALLBACK_VERSION"
else
    say "Checking latest Megu release ..."
    _resolved="$(resolve_latest_version "$ARCHIVE_TMPL" "$CLIENT_ARCHIVE_TMPL" "$JAR" || true)"
    if [ -n "$_resolved" ]; then
        VERSION="$_resolved"
    else
        say "note: could not query latest release; falling back to ${FALLBACK_VERSION}"
        VERSION="$FALLBACK_VERSION"
    fi
fi

case "$VERSION" in
    *..*) die "invalid release version: $VERSION" ;;
    v[0-9]*.[0-9]*.[0-9]*) ;;
    *) die "invalid release version: $VERSION" ;;
esac

ARCHIVE="$(printf '%s' "$ARCHIVE_TMPL" | sed "s/%TAG%/${VERSION}/g")"
CLIENT_ARCHIVE=""
if [ -n "$CLIENT_ARCHIVE_TMPL" ]; then
    CLIENT_ARCHIVE="$(printf '%s' "$CLIENT_ARCHIVE_TMPL" | sed "s/%TAG%/${VERSION}/g")"
fi

BASE_URL="${MEGU_RELEASE_BASE_URL:-https://github.com/${REPO}/releases/download/${VERSION}}"

say "Downloading Megu ${VERSION} (${TARGET}) ..."
if ! http_get "${BASE_URL}/${SUMS}" "${WORK}/${SUMS}"; then
    # Older releases only published the SHA256SUMS-all.txt alias.
    SUMS="SHA256SUMS-all.txt"
    http_get "${BASE_URL}/${SUMS}" "${WORK}/${SUMS}" \
        || die "download failed: ${BASE_URL}/${SUMS}"
fi
http_get "${BASE_URL}/${ARCHIVE}" "${WORK}/${ARCHIVE}" progress || die "download failed: ${BASE_URL}/${ARCHIVE}"
if [ -n "$CLIENT_ARCHIVE" ]; then
    http_get "${BASE_URL}/${CLIENT_ARCHIVE}" "${WORK}/${CLIENT_ARCHIVE}" progress || die "download failed: ${BASE_URL}/${CLIENT_ARCHIVE}"
fi
http_get "${BASE_URL}/${JAR}" "${WORK}/${JAR}" || die "download failed: ${BASE_URL}/${JAR}"

say "Verifying SHA-256 checksums ..."
: > "${WORK}/check.sums"
for file in "$ARCHIVE" ${CLIENT_ARCHIVE:+"$CLIENT_ARCHIVE"} "$JAR"; do
    awk -v file="$file" '$2 == file { print; count++ } END { if (count != 1) exit 1 }' \
        "${WORK}/${SUMS}" >> "${WORK}/check.sums" \
        || die "exactly one checksum for ${file} not found in ${SUMS}"
done
(cd "$WORK" && sha256sum -c check.sums >/dev/null) \
    || die "SHA-256 verification failed"

# Only stage persistent binaries under ~/.local for explicit CLI/server lanes;
# normal launcher version installs extract in $WORK and leave zero clutter.
STAGE_LOCAL=0
case "${1:-client}" in
    --binaries-only|server|portable) STAGE_LOCAL=1 ;;
esac

if [ "$STAGE_LOCAL" -eq 1 ]; then
    EXTRACT_ROOT="$INSTALL_ROOT"
    mkdir -p "$INSTALL_ROOT" "$BIN_DIR"
else
    EXTRACT_ROOT="$WORK"
fi

tar -xzf "${WORK}/${ARCHIVE}" -C "$EXTRACT_ROOT"
BUNDLE_DIR="${EXTRACT_ROOT}/megu-${VERSION}-${TARGET}"
[ -d "$BUNDLE_DIR" ] || die "expected extracted directory ${BUNDLE_DIR} not found"
if [ -n "$CLIENT_ARCHIVE" ]; then
    tar -xzf "${WORK}/${CLIENT_ARCHIVE}" -C "$EXTRACT_ROOT"
    CLIENT_BUNDLE_DIR="${EXTRACT_ROOT}/megu-${VERSION}-${CLIENT_TARGET}"
    [ -f "${CLIENT_BUNDLE_DIR}/megu-client-gpu" ] \
        || die "expected dynamic musl client ${CLIENT_BUNDLE_DIR}/megu-client-gpu not found"
    cp -f "${CLIENT_BUNDLE_DIR}/megu-client-gpu" "${BUNDLE_DIR}/megu-client-gpu"
fi
cp -f "${WORK}/${JAR}" "${BUNDLE_DIR}/${JAR}"

if [ "$STAGE_LOCAL" -eq 1 ]; then
    for bin in megu megu-client-gpu megu-installer; do
        if [ -f "${BUNDLE_DIR}/${bin}" ]; then
            chmod 0755 "${BUNDLE_DIR}/${bin}"
            ln -sf "${BUNDLE_DIR}/${bin}" "${BIN_DIR}/${bin}"
        fi
    done
    say "Installed Megu binaries to ${BUNDLE_DIR} (linked in ${BIN_DIR})"
else
    for bin in megu megu-client-gpu megu-installer; do
        if [ -f "${BUNDLE_DIR}/${bin}" ]; then
            chmod 0755 "${BUNDLE_DIR}/${bin}"
        fi
    done
fi

if [ "${1:-}" = "--binaries-only" ]; then
    say "Done (--binaries-only)."
    exit 0
fi

if [ "$#" -eq 0 ]; then
    set -- client
fi

# Return the most recently modified Official Launcher runtime file inside $1
# (written exclusively by the launcher itself, never by megu-installer).
newest_launcher_marker() {
    _dir="$1"
    _best=""
    for _f in \
        launcher_log.txt \
        launcher_cef_log.txt \
        launcher_accounts.json \
        launcher_product_state.json \
        bootstrap_log.txt \
        launcher_ui_state.json; do
        _p="${_dir}/${_f}"
        if [ -f "$_p" ]; then
            if [ -z "$_best" ] || [ -n "$(find "$_p" -prune -newer "$_best" 2>/dev/null)" ]; then
                _best="$_p"
            fi
        fi
    done
    printf '%s' "$_best"
}

# Detect standard ~/.minecraft or active Flatpak ~/.var/app/com.mojang.Minecraft/.minecraft
MC_DIR="${HOME}/.minecraft"
FLATPAK_MC_DIR="${HOME}/.var/app/com.mojang.Minecraft/.minecraft"
if [ -d "$FLATPAK_MC_DIR" ]; then
    if [ ! -d "$MC_DIR" ]; then
        MC_DIR="$FLATPAK_MC_DIR"
    else
        _std_marker="$(newest_launcher_marker "$MC_DIR")"
        _fp_marker="$(newest_launcher_marker "$FLATPAK_MC_DIR")"
        if [ -n "$_fp_marker" ]; then
            if [ -z "$_std_marker" ] || [ -n "$(find "$_fp_marker" -prune -newer "$_std_marker" 2>/dev/null)" ]; then
                MC_DIR="$FLATPAK_MC_DIR"
            fi
        fi
    fi
fi

if [ "$1" = "client" ]; then
    mkdir -p "${MC_DIR}/bin"
    # The static musl server bundle ships no GPU client binary; guard
    # the copy so musl users never hit a `cp` error mid-install.
    if [ -f "${BUNDLE_DIR}/megu-client-gpu" ]; then
        install_bin_atomic "${BUNDLE_DIR}/megu-client-gpu" "${MC_DIR}/bin/megu-client-gpu"
    else
        say "note: megu-client-gpu not included in the ${TARGET} bundle; skipping GPU client copy"
    fi
    install_bin_atomic "${BUNDLE_DIR}/megu" "${MC_DIR}/bin/megu"
fi

# Complete the client/prism invocation so a fresh machine installs in one
# command. megu-installer fails closed when 1.21.1 runtime data is absent
# (it never silently installs a singleplayer-less client), so default to the
# explicit multiplayer-only flag unless the user asked for runtime data
# themselves. The bootstrapper jar and the GPU client ship inside this same
# verified bundle, so hand their paths over instead of making the user hunt
# for them.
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
            set -- "$@" --bootstrap-jar "${BUNDLE_DIR}/${JAR}"
        fi
        if [ "$_client" -eq 0 ] && [ -f "${BUNDLE_DIR}/megu-client-gpu" ]; then
            set -- "$@" --client-bin "${BUNDLE_DIR}/megu-client-gpu"
        fi
        ;;
esac

# cleanup_legacy_local_links: erase the ~/.local footprint that installer
# scripts up to v0.1.0-beta.17 created on *every* run, including plain version
# installs that should leave nothing outside the launcher profile.
#
# Only two things are touched: symlinks in $BIN_DIR whose target lives inside
# $INSTALL_ROOT (so a user's own `megu` link pointing at a distro package is
# left alone), and the versioned megu-v* bundle directories under
# $INSTALL_ROOT. A directory that still holds anything else survives, and a
# non-symlink binary in $BIN_DIR is never removed.
cleanup_legacy_local_links() {
    for _bin in megu megu-client-gpu megu-installer; do
        _link="${BIN_DIR}/${_bin}"
        [ -L "$_link" ] || continue
        _target="$(symlink_target "$_link")"
        case "$_target" in
            "${INSTALL_ROOT}"/*) rm -f "$_link" ;;
        esac
    done
    if [ -d "$INSTALL_ROOT" ]; then
        rm -rf "${INSTALL_ROOT}"/megu-v* 2>/dev/null || true
        # Only removes the directory when the removal above left it empty.
        rmdir "$INSTALL_ROOT" 2>/dev/null || true
    fi
}

"${BUNDLE_DIR}/megu-installer" "$@"

if [ "$STAGE_LOCAL" -eq 0 ]; then
    cleanup_legacy_local_links
fi

case "$1" in
    prism) say "Complete! Open Prism Launcher and launch the 'Megu (1.21.1)' instance." ;;
    uninstall) say "Complete! Removed the 'Megu (1.21.1)' version from the Minecraft Launcher." ;;
    *) say "Complete! Open the Minecraft Launcher and select 'Megu (1.21.1)'." ;;
esac
