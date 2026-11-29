#!/usr/bin/env bash
# Host-wide cargo build semaphore.
#
# Every lane on this host shares one 30 GiB memory budget: a single rustc
# instance peaks near 3 GiB on the big crates, so a handful of concurrent
# cargo invocations across worktrees is enough to trigger systemd-oomd
# (this killed two delegated lanes). All cargo build/test/clippy invocations
# in this repository — central or delegate — must go through this wrapper,
# which admits at most two concurrent cargo commands host-wide and queues
# the rest. `jobs = 1` in .cargo/config.toml caps each cargo at one rustc;
# this wrapper caps how many cargos run at all.
#
# Usage: tools/cargo_memsafe.sh <cargo-args...>
#   e.g. tools/cargo_memsafe.sh test --manifest-path client-gpu/Cargo.toml
#
# Lock slots live on /data (shared across worktrees; /tmp is a small tmpfs).
# flock is kernel-released even on kill -9, so slots can never leak.
# MEGU_CARGO_SLOTS overrides the slot count.

set -u
slots="${MEGU_CARGO_SLOTS:-2}"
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
