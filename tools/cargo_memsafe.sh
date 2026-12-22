#!/usr/bin/env bash
# Optional host-wide Cargo build semaphore for memory-constrained or
# multi-worktree development machines.
#
# Serializes concurrent `cargo` invocations via kernel-released `flock` slots
# (default 1 slot; override with MEGU_CARGO_SLOTS) and bounds rustc job count
# (default CARGO_BUILD_JOBS=4).
#
# Usage: tools/cargo_memsafe.sh <cargo-args...>
#   e.g. tools/cargo_memsafe.sh test --manifest-path client-gpu/Cargo.toml

set -u
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [ -z "${TMPDIR:-}" ]; then
    if [ -w /data/tmp ] || [ -w /data ]; then
        export TMPDIR="/data/tmp"
    else
        export TMPDIR="/tmp"
    fi
fi
mkdir -p "$TMPDIR" 2>/dev/null || true
unset APPIMAGE
# Share one compiled dependency cache across the root and standalone manifests
# unless the caller supplies CARGO_TARGET_DIR.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
slots="${MEGU_CARGO_SLOTS:-1}"
if [ -n "${MEGU_CARGO_LOCKDIR:-}" ]; then
    lockdir="$MEGU_CARGO_LOCKDIR"
elif [ -w /data ]; then
    lockdir="/data/megu-build-locks"
else
    lockdir="$TMPDIR/megu-build-locks"
fi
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
