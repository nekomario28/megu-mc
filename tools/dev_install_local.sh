#!/usr/bin/env bash
# Fast local build & install loop for Megu client development.
#
# Rebuilds `megu-client-gpu` in seconds (`--profile fast`: optimised, no LTO,
# incremental) and installs it into every detected local Megu install, then
# re-pins the launcher JSON's `-Dmegu.clientSha256=` so the bootstrapper keeps
# verifying the freshly built binary. This is the turnaround path for testing
# live edits in the Official Launcher; it never downloads a release and never
# re-runs the installer.
#
# Installs are detected among the native launcher (`$HOME/.minecraft`) and the
# Flatpak one (`$HOME/.var/app/com.mojang.Minecraft/.minecraft`), matching the
# detection `tools/install_linux.sh` uses.
#
# Usage: tools/dev_install_local.sh [flags]
#   --profile <fast|release|dev>  build profile (default: fast)
#   --with-server                 also build/install the `megu` server binary
#   --mc-dir <path>               install target (repeatable; default: detect all)
#   --also-local-bin              also copy into ~/.local/bin when present
#   --no-build                    install the already-built artifact
#   --dry-run                     print planned commands and targets only
#   -h|--help

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CLIENT_DIR="$REPO_ROOT/client-gpu"

PROFILE="fast"
WITH_SERVER=0
ALSO_LOCAL_BIN=0
NO_BUILD=0
DRY_RUN=0
MC_DIRS=()
START_SECONDS="$SECONDS"

say() { printf '%s\n' "$*"; }
note() { printf 'note: %s\n' "$*" >&2; }
warn() { printf 'warning: %s\n' "$*" >&2; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

usage() {
    sed -n '3,22p' "${BASH_SOURCE[0]}" | sed -e 's/^# \{0,1\}//'
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --profile)
            [ "$#" -ge 2 ] || die "--profile needs a value (fast|release|dev)"
            PROFILE="$2"
            shift 2
            ;;
        --profile=*)
            PROFILE="${1#*=}"
            shift
            ;;
        --with-server)
            WITH_SERVER=1
            shift
            ;;
        --mc-dir)
            [ "$#" -ge 2 ] || die "--mc-dir needs a path"
            MC_DIRS+=("$2")
            shift 2
            ;;
        --mc-dir=*)
            MC_DIRS+=("${1#*=}")
            shift
            ;;
        --also-local-bin)
            ALSO_LOCAL_BIN=1
            shift
            ;;
        --no-build)
            NO_BUILD=1
            shift
            ;;
        --dry-run)
            DRY_RUN=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            die "unknown argument: $1 (try --help)"
            ;;
    esac
done

case "$PROFILE" in
    dev) TARGET_DIR="debug" ;;
    dev-fast) TARGET_DIR="dev-fast" ;;
    fast) TARGET_DIR="fast" ;;
    release) TARGET_DIR="release" ;;
    *) die "unknown --profile '$PROFILE' (expected fast, release, dev or dev-fast)" ;;
esac

TARGET_ROOT="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
CLIENT_BIN="$TARGET_ROOT/$TARGET_DIR/megu-client-gpu"
SERVER_BIN="$TARGET_ROOT/$TARGET_DIR/megu"

# Megu's launcher profile pins the client digest; the bootstrapper refuses to
# launch a binary whose SHA-256 does not match, so every install re-pins it.
LAUNCHER_VERSION_ID="megu-1.21.1"
CLIENT_SHA_PROPERTY="-Dmegu.clientSha256="

# The `-p megu-client-gpu` selector needs the root manifest to be a workspace
# whose members include client-gpu. Workspace unification may land after this
# script, so select the manifest explicitly instead of failing on `-p`.
if grep -q '^\[workspace\]' "$REPO_ROOT/Cargo.toml"; then
    CLIENT_SELECTOR=(-p megu-client-gpu)
    SERVER_SELECTOR=(-p megu)
else
    CLIENT_SELECTOR=(--manifest-path "$CLIENT_DIR/Cargo.toml")
    SERVER_SELECTOR=(--manifest-path "$REPO_ROOT/Cargo.toml")
    note "root manifest declares no [workspace]; building the client via $CLIENT_DIR/Cargo.toml"
fi

detect_mc_dirs() {
    local candidate
    for candidate in \
        "$HOME/.minecraft" \
        "$HOME/.var/app/com.mojang.Minecraft/.minecraft"; do
        if [ -f "$candidate/versions/$LAUNCHER_VERSION_ID/$LAUNCHER_VERSION_ID.json" ] ||
            [ -f "$candidate/bin/megu-client-gpu" ]; then
            printf '%s\n' "$candidate"
        fi
    done
}

if [ "${#MC_DIRS[@]}" -eq 0 ]; then
    detected="$(detect_mc_dirs)"
    if [ -z "$detected" ]; then
        die "no local Megu install found; expected versions/$LAUNCHER_VERSION_ID/*.json or bin/megu-client-gpu under \$HOME/.minecraft or the Flatpak data dir (pass --mc-dir)"
    fi
    while IFS= read -r line; do
        MC_DIRS+=("$line")
    done <<<"$detected"
fi

for mc_dir in "${MC_DIRS[@]}"; do
    [ -d "$mc_dir" ] || die "install target does not exist: $mc_dir"
done

build_client() {
    local cmd=(bash "$REPO_ROOT/tools/cargo_memsafe.sh" build --locked --profile "$PROFILE"
        "${CLIENT_SELECTOR[@]}" --bin megu-client-gpu)
    if [ "$DRY_RUN" -eq 1 ]; then
        say "  [dry-run] ${cmd[*]}"
        return 0
    fi
    say "building megu-client-gpu (profile $PROFILE)..."
    "${cmd[@]}"
}

build_server() {
    local cmd=(bash "$REPO_ROOT/tools/cargo_memsafe.sh" build --locked --profile "$PROFILE"
        "${SERVER_SELECTOR[@]}" --bin megu)
    if [ "$DRY_RUN" -eq 1 ]; then
        say "  [dry-run] ${cmd[*]}"
        return 0
    fi
    say "building megu server (profile $PROFILE)..."
    "${cmd[@]}"
}

# sha256_of <path>: coreutils first, hashlib as the portable fallback.
sha256_of() {
    local path="$1"
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$path" | awk '{print $1}'
        return 0
    fi
    command -v python3 >/dev/null 2>&1 ||
        die "need sha256sum or python3 to hash $path"
    python3 - "$path" <<'PY'
import hashlib
import sys

digest = hashlib.sha256()
with open(sys.argv[1], "rb") as handle:
    for chunk in iter(lambda: handle.read(1 << 20), b""):
        digest.update(chunk)
print(digest.hexdigest())
PY
}

# install_atomic <src> <dst>: stage beside the destination, then rename, so a
# running launcher never observes a half-written binary.
install_atomic() {
    local src="$1"
    local dst="$2"
    local tmp="${dst}.tmp.$$"
    if [ "$DRY_RUN" -eq 1 ]; then
        say "  [dry-run] cp $src $tmp && chmod 0755 $tmp && mv -f $tmp $dst"
        return 0
    fi
    mkdir -p "$(dirname "$dst")"
    cp -f "$src" "$tmp"
    chmod 0755 "$tmp"
    mv -f "$tmp" "$dst"
}

# repin_launcher_json <json> <sha256> <installed-binary>: rewrite the sha pin in
# `arguments.jvm` with a byte-preserving textual substitution (launcher JSON is
# hand-checked into bug reports, so formatting stays untouched) and validate the
# result parses before replacing the file atomically.
repin_launcher_json() {
    local json="$1"
    local sha="$2"
    local installed="$3"
    if [ "$DRY_RUN" -eq 1 ]; then
        say "  [dry-run] ${CLIENT_SHA_PROPERTY}<sha256> rewrite in $json"
        return 0
    fi
    command -v python3 >/dev/null 2>&1 ||
        die "python3 is required to re-pin $json"
    python3 - "$json" "$sha" "$installed" <<'PY'
import json
import os
import re
import sys

path, sha, installed = sys.argv[1], sys.argv[2].lower(), sys.argv[3]
PIN_PROPERTY = "-Dmegu.clientSha256="
BIN_PROPERTY = "-Dmegu.clientBin="

with open(path, encoding="utf-8") as handle:
    text = handle.read()

pin_re = re.compile(re.escape(PIN_PROPERTY) + r"[0-9a-fA-F]{64}")
new_text, rewritten = pin_re.subn(PIN_PROPERTY + sha, text)
if rewritten == 0:
    # No pin present: the bootstrapper would skip digest verification entirely,
    # so repair the profile by appending one.
    document = json.loads(text)
    jvm = document.setdefault("arguments", {}).setdefault("jvm", [])
    jvm.append(PIN_PROPERTY + sha)
    new_text = json.dumps(document, indent=2, ensure_ascii=False) + "\n"

try:
    json.loads(new_text)
except ValueError as error:
    sys.exit(f"error: rewritten launcher JSON does not parse: {error}")

bin_match = re.search(re.escape(BIN_PROPERTY) + r'([^"]*)', new_text)
if bin_match and os.path.realpath(bin_match.group(1)) != os.path.realpath(installed):
    print(
        f"warning: {path} clientBin points at {bin_match.group(1)}, not {installed}",
        file=sys.stderr,
    )

mode = os.stat(path).st_mode & 0o777
tmp = f"{path}.tmp.{os.getpid()}"
with open(tmp, "w", encoding="utf-8") as handle:
    handle.write(new_text)
    handle.flush()
    os.fsync(handle.fileno())
os.chmod(tmp, mode)
os.replace(tmp, path)

if rewritten:
    print(f"  pin: {rewritten} occurrence(s) rewritten")
else:
    print("  pin: absent before, appended to arguments.jvm")
PY
}

if [ "$NO_BUILD" -eq 0 ]; then
    build_client
    if [ "$WITH_SERVER" -eq 1 ]; then
        build_server
    fi
else
    say "skipping cargo build (--no-build)"
fi

if [ "$DRY_RUN" -eq 0 ] && [ ! -f "$CLIENT_BIN" ]; then
    die "client artifact missing after build: $CLIENT_BIN"
fi
if [ "$WITH_SERVER" -eq 1 ] && [ "$DRY_RUN" -eq 0 ] && [ ! -f "$SERVER_BIN" ]; then
    die "server artifact missing after build: $SERVER_BIN"
fi

client_sha=""
if [ "$DRY_RUN" -eq 0 ]; then
    client_sha="$(sha256_of "$CLIENT_BIN")"
    [ "${#client_sha}" -eq 64 ] || die "unexpected sha256 for $CLIENT_BIN: $client_sha"
fi

say ""
say "target: $REPO_ROOT/target/$TARGET_DIR (profile $PROFILE)"
say ""

for mc_dir in "${MC_DIRS[@]}"; do
    json="$mc_dir/versions/$LAUNCHER_VERSION_ID/$LAUNCHER_VERSION_ID.json"
    say "install: $mc_dir"
    install_atomic "$CLIENT_BIN" "$mc_dir/bin/megu-client-gpu"
    say "  client: $mc_dir/bin/megu-client-gpu"
    if [ -f "$json" ]; then
        repin_launcher_json "$json" "$client_sha" "$mc_dir/bin/megu-client-gpu"
    else
        note "$json absent; no sha pin to rewrite (launch profile not installed yet?)"
    fi
    if [ "$WITH_SERVER" -eq 1 ]; then
        install_atomic "$SERVER_BIN" "$mc_dir/bin/megu"
        say "  server: $mc_dir/bin/megu"
    fi
done

if [ "$ALSO_LOCAL_BIN" -eq 1 ]; then
    if [ -d "$HOME/.local/bin" ]; then
        install_atomic "$CLIENT_BIN" "$HOME/.local/bin/megu-client-gpu"
        say "local bin: $HOME/.local/bin/megu-client-gpu"
        if [ "$WITH_SERVER" -eq 1 ]; then
            install_atomic "$SERVER_BIN" "$HOME/.local/bin/megu"
            say "local bin: $HOME/.local/bin/megu"
        fi
    else
        note "\$HOME/.local/bin does not exist; nothing to copy (--also-local-bin)"
    fi
fi

elapsed=$((SECONDS - START_SECONDS))
if [ "$DRY_RUN" -eq 1 ]; then
    say ""
    say "dry-run: no build, no writes ($elapsed s)"
    exit 0
fi

client_size="$(stat -c '%s' "$CLIENT_BIN" 2>/dev/null || echo '?')"
say ""
say "done in ${elapsed}s"
say "  binary:   $CLIENT_BIN"
say "  size:     $client_size bytes"
say "  sha256:   ${client_sha:0:16}... ($client_sha)"
say "  installs: ${#MC_DIRS[@]} ($(printf '%s ' "${MC_DIRS[@]}"))"
say "launch Megu from the Official Launcher to test the new build."
say "note: if the Official Launcher was already open, restart it or press Play a second time so it reloads the updated megu-1.21.1.json SHA-256 pin."
