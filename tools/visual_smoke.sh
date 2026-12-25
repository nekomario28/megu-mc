#!/usr/bin/env bash
# Headless visual verification harness: renders real PNGs of Megu's scenes
# through the production capture path and lists them for direct inspection.
#
# Runs the `megu-client-gpu` visual test lanes with `MEGU_DUMP_GALLERY` pointed
# at a stable output directory, then prints every produced `.png` with its
# absolute path, pixel dimensions and byte size, so an agent can open the image
# immediately (`read_file`) instead of guessing from assertion output.
#
# Usage: tools/visual_smoke.sh [flags]
#   --out <dir>            output directory (default: /data/tmp/megu-visual-smoke
#                          when /data/tmp or /data is writable, else
#                          /tmp/megu-visual-smoke)
#   --filter <substring>   only run tests whose name contains <substring>
#                          (e.g. `title`, `hand`)
#   --full-gallery         also run visual_parity_gallery_tests
#   -h|--help

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CLIENT_DIR="$REPO_ROOT/client-gpu"

OUT_DIR=""
FILTER=""
FULL_GALLERY=0
START_SECONDS="$SECONDS"

say() { printf '%s\n' "$*"; }
note() { printf 'note: %s\n' "$*" >&2; }
warn() { printf 'warning: %s\n' "$*" >&2; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

usage() {
    sed -n '2,17p' "${BASH_SOURCE[0]}" | sed -e 's/^# \{0,1\}//'
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --out)
            [ "$#" -ge 2 ] || die "--out needs a directory"
            OUT_DIR="$2"
            shift 2
            ;;
        --out=*)
            OUT_DIR="${1#*=}"
            shift
            ;;
        --filter)
            [ "$#" -ge 2 ] || die "--filter needs a test-name substring"
            FILTER="$2"
            shift 2
            ;;
        --filter=*)
            FILTER="${1#*=}"
            shift
            ;;
        --full-gallery)
            FULL_GALLERY=1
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

if [ -z "$OUT_DIR" ]; then
    TMP_ROOT="${TMPDIR:-$([ -d /data/tmp ] && echo /data/tmp || echo /tmp)}"
    OUT_DIR="$TMP_ROOT/megu-visual-smoke"
fi

mkdir -p "$OUT_DIR"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"
[ -w "$OUT_DIR" ] || die "output directory is not writable: $OUT_DIR"

# Stale frames from an earlier run would be indistinguishable from this run's
# output, so clear them before capture.
find "$OUT_DIR" -maxdepth 1 -type f -name 'smoke_*.png' -delete 2>/dev/null || true

# Test target names follow the lane files. `visual_smoke_tests` is the name this
# lane is headed for; `client_visual_smoke_tests` is the file still checked in,
# so resolve from disk rather than failing on a stale name.
resolve_target() {
    local preferred="$1"
    local fallback="$2"
    if [ -f "$CLIENT_DIR/tests/$preferred.rs" ]; then
        printf '%s\n' "$preferred"
        return 0
    fi
    if [ -f "$CLIENT_DIR/tests/$fallback.rs" ]; then
        note "tests/$preferred.rs not present; using the tests/$fallback.rs lane"
        printf '%s\n' "$fallback"
        return 0
    fi
    die "neither tests/$preferred.rs nor tests/$fallback.rs exists under $CLIENT_DIR"
}

SMOKE_TARGET="$(resolve_target visual_smoke_tests client_visual_smoke_tests)"
GALLERY_TARGET=""
if [ "$FULL_GALLERY" -eq 1 ]; then
    GALLERY_TARGET="$(resolve_target visual_parity_gallery_tests visual_parity_gallery_tests)"
fi

# `-p megu-client-gpu` needs the root manifest to be a workspace containing
# client-gpu; select the manifest explicitly while unification is in flight.
if grep -q '^\[workspace\]' "$REPO_ROOT/Cargo.toml"; then
    PACKAGE_SELECTOR=(-p megu-client-gpu)
else
    PACKAGE_SELECTOR=(--manifest-path "$CLIENT_DIR/Cargo.toml")
    note "root manifest declares no [workspace]; selecting $CLIENT_DIR/Cargo.toml"
fi

run_lane() {
    local target="$1"
    local -a cmd=(bash "$REPO_ROOT/tools/cargo_memsafe.sh" test --locked
        "${PACKAGE_SELECTOR[@]}" --test "$target" --)
    # libtest takes the name filter as the leading positional argument.
    if [ -n "$FILTER" ]; then
        cmd+=("$FILTER")
    fi
    cmd+=(--test-threads=1 --nocapture)
    say "lane: $target${FILTER:+ (filter: $FILTER)}"
    MEGU_DUMP_GALLERY="$OUT_DIR" "${cmd[@]}"
}

say "output: $OUT_DIR"
say ""

status=0
run_lane "$SMOKE_TARGET" || status=$?
if [ "$status" -eq 0 ] && [ "$FULL_GALLERY" -eq 1 ]; then
    run_lane "$GALLERY_TARGET" || status=$?
fi

elapsed=$((SECONDS - START_SECONDS))

say ""
say "artifacts in $OUT_DIR"

png_count=0
if command -v python3 >/dev/null 2>&1; then
    listing="$(python3 - "$OUT_DIR" <<'PY'
import os
import struct
import sys

out_dir = sys.argv[1]
rows = []
for name in sorted(os.listdir(out_dir)):
    if not name.endswith(".png"):
        continue
    path = os.path.join(out_dir, name)
    if not os.path.isfile(path):
        continue
    size = os.path.getsize(path)
    dims = "?"
    try:
        with open(path, "rb") as handle:
            header = handle.read(24)
        # PNG: 8-byte signature, then one chunk header, then the IHDR payload.
        if header[:8] == b"\x89PNG\r\n\x1a\n" and header[12:16] == b"IHDR":
            width, height = struct.unpack(">II", header[16:24])
            dims = f"{width}x{height}"
    except OSError:
        pass
    rows.append((dims, size, path))

if rows:
    dim_col = max(len("pixels"), max(len(row[0]) for row in rows))
    size_col = max(len("bytes"), max(len(str(row[1])) for row in rows))
    print(f"{'pixels':<{dim_col}}  {'bytes':>{size_col}}  path")
    for dims, size, path in rows:
        print(f"{dims:<{dim_col}}  {size:>{size_col}}  {path}")
else:
    print("no .png files")
print(f"__COUNT__ {len(rows)}")
PY
)"
    png_count="$(printf '%s\n' "$listing" | awk '/^__COUNT__ /{print $2}')"
    printf '%s\n' "$listing" | grep -v '^__COUNT__ ' || true
else
    warn "python3 not found; listing PNGs without pixel dimensions"
    find "$OUT_DIR" -maxdepth 1 -type f -name '*.png' -printf '%s %p\n' 2>/dev/null | sort -k2 || true
    png_count="$(find "$OUT_DIR" -maxdepth 1 -type f -name '*.png' | wc -l | tr -d ' ')"
fi

say ""
if [ "$status" -ne 0 ]; then
    warn "a visual lane failed (exit $status); the frames above come from that run"
    exit "$status"
fi
if [ "${png_count:-0}" -eq 0 ]; then
    warn "the lanes passed but wrote no PNGs into $OUT_DIR; this lane has no dump hook"
    exit 3
fi
say "done in ${elapsed}s: $png_count PNG(s) ready for inspection with read_file"
