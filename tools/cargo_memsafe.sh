#!/usr/bin/env bash
# Host-wide cargo build semaphore (CENTRAL ONLY — delegated lanes never invoke cargo).
#
# Every lane on this host shares one 30 GiB memory budget: a single rustc
# instance peaks near 3 GiB on the big crates. Delegated lanes write code and
# rustfmt-parse only; ALL cargo build/test/clippy invocations happen centrally
# through this wrapper, which serializes cargo host-wide (default 1 slot) and
# ensures TMPDIR=/data/tmp and APPIMAGE is unset.
#
# Usage: tools/cargo_memsafe.sh <cargo-args...>
#   e.g. tools/cargo_memsafe.sh test --manifest-path client-gpu/Cargo.toml
#
# Lock slots live on /data (shared across worktrees; /tmp is a small tmpfs).
# flock is kernel-released even on kill -9, so slots can never leak.
# MEGU_CARGO_SLOTS overrides the slot count.

set -u
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export TMPDIR="${TMPDIR:-/data/tmp}"
mkdir -p "$TMPDIR" 2>/dev/null || true
unset APPIMAGE
# Share one compiled dependency cache across the root and all 13 standalone
# manifests instead of materializing separate target/ directories per crate.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
# Safe to use 4 rustc jobs here because the host-wide flock serializes cargo.
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
slots="${MEGU_CARGO_SLOTS:-1}"
lockdir="${MEGU_CARGO_LOCKDIR:-/data/megu-build-locks}"
mkdir -p "$lockdir" || {
    echo "cargo_memsafe: cannot create $lockdir" >&2
    exit 1
}

acquired=-1
fd=-1
while [ "$acquired" -lt 0 ]; do
    for ((j = 1; j <= slots; j++)); do
        lock="$lockdir/slot$j.lock"
        # Open (or create) the slot file on a free fd, then try to flock it.
        exec {fd}>>"$lock" || continue
        if flock -n "$fd"; then
            acquired=$j
            break
        fi
        exec {fd}>&-
    done
    if [ "$acquired" -lt 0 ]; then
        # All slots busy: block on the first slot's lock until it frees,
        # then loop back to grab whichever slot opens first.
        exec {wfd}>>"$lockdir/slot1.lock" || continue
        flock -w 3600 "$wfd" 2>/dev/null
        exec {wfd}>&-
    fi
done

cargo "$@"
status=$?
flock -u "$fd" 2>/dev/null
exit "$status"
