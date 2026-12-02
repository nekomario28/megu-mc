#!/usr/bin/env bash
# Keep scratch space out of the tmpfs, and keep the tmpfs from filling with ours.
#
#   tools/tmp_hygiene.sh --check [--tools DIR] [--max-pct N]
#   tools/tmp_hygiene.sh --clean [--dry-run] [--min-age-hours N] [--root DIR]
#
# Why this exists: /tmp on the workstation these fixtures run on is a 6 GiB tmpfs, and
# it repeatedly reached 82% because scripts wrote their scratch there instead of
# honoring TMPDIR. A fixture is server.jar plus `libraries/` plus a world - hundreds of
# megabytes per run - so one forgotten `DIR=/tmp/...` is an ENOSPC that surfaces as
# "the server did not become ready" three layers away from the defect. The rule these
# scripts share is therefore a shape, not a habit:
#
#   TMP_ROOT="${TMPDIR:-$([ -d /data/tmp ] && echo /data/tmp || echo /tmp)}"
#
# TMPDIR always wins, /data/tmp (disk-backed) is preferred whenever the host has it, and
# a host with neither still falls back to /tmp instead of inventing a path.
#
# `--check` (default: every active `tools/**.sh` and `tools/**.py`, `tools/archive/`
# excluded) fails closed when a script hardcodes a bare `/tmp/...` scratch path without
# that precedence. It also reports how full `/tmp` is and fails above `--max-pct`
# (default 75); the scratch root itself is reported, and warns rather than fails when it
# is the disk-backed /data/tmp.
#
# `--clean` removes only this repository's own stale scratch: entries directly under the
# scratch root, owned by the current user, at least `--min-age-hours` old (default 24),
# and matching the explicit prefix allowlist below. It never follows a name pattern
# outside that list, never touches symlinks, sockets, fifos or device nodes, and refuses
# a root that is `/` or `$HOME`. `--dry-run` prints the same decisions without removing.
#
# Exit: 0 pass, 1 violations or the scratch root is too full, 2 invalid input.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TMP_ROOT="${TMPDIR:-$([ -d /data/tmp ] && echo /data/tmp || echo /tmp)}"

MODE=""
TOOLS_DIR="$ROOT/tools"
CLEAN_ROOT=""
MAX_PCT=75
MIN_AGE_HOURS=24
DRY_RUN=0
tools_given=0
max_pct_given=0

# Only the scratch entries this repository's own tooling creates. A socket, an X11 lock,
# a systemd unit or another tool's cache is never in this list, so it can never be
# removed by `--clean`.
CLEAN_PREFIXES=(megu- carverfix- chunkfix- geodefix- kelpfix- orefix-)
CLEAN_GLOBS=(fmt_*.err rustfmt_*)

usage() { sed -n '2,5p' "$0" | sed 's/^# \{0,1\}//' >&2; }
die() { echo "tmp hygiene: $*" >&2; exit 2; }

while (($#)); do
  case "$1" in
    --check) MODE=check ;;
    --clean) MODE=clean ;;
    --dry-run) DRY_RUN=1 ;;
    --tools) (($# >= 2)) || die "--tools needs a directory"; TOOLS_DIR="$2"; tools_given=1; shift ;;
    --root) (($# >= 2)) || die "--root needs a directory"; CLEAN_ROOT="$2"; shift ;;
    --max-pct) (($# >= 2)) || die "--max-pct needs a number"; MAX_PCT="$2"; max_pct_given=1; shift ;;
    --min-age-hours) (($# >= 2)) || die "--min-age-hours needs a number"; MIN_AGE_HOURS="$2"; shift ;;
    -h|--help) usage; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
  shift
done

[ -n "$MODE" ] || die "one of --check or --clean is required"
[[ "$MAX_PCT" =~ ^[0-9]+$ ]] && ((MAX_PCT >= 1 && MAX_PCT <= 100)) \
  || die "--max-pct must be 1..100"
[[ "$MIN_AGE_HOURS" =~ ^[0-9]+$ ]] || die "--min-age-hours must be a whole number"
if [ "$MODE" = clean ]; then
  [ "$tools_given" -eq 0 ] || die "--tools belongs to --check"
  [ "$max_pct_given" -eq 0 ] || die "--max-pct belongs to --check"
else
  [ "$DRY_RUN" -eq 0 ] || die "--dry-run belongs to --clean"
  [ -z "$CLEAN_ROOT" ] || die "--root belongs to --clean"
fi

# usage_pct <path> -> integer percent full, or nothing when it cannot be read.
usage_pct() {
  local pct
  pct=$(df -P "$1" 2>/dev/null | awk 'NR == 2 { gsub(/%/, "", $5); print $5 }') || return 1
  [[ "$pct" =~ ^[0-9]+$ ]] || return 1
  printf '%s\n' "$pct"
}

# A bare scratch path, in the three spellings that actually occur:
#   */tmp/foo*    a path under the tmpfs (`DIR="/tmp/foo"`, `mktemp -d /tmp/x`)
#   *:-/tmp*      the tmpfs as a parameter default (`${TMPDIR:-/tmp}`, `get("TMPDIR",
#                 "/tmp")`), which honors TMPDIR but still lands in the tmpfs when it is
#                 unset - the shape this guard exists to migrate
#   */tmp"*       the whole tmpfs as a quoted value
# `target/tmp/`, `./tmp/` and `/data/tmp/` are directory names, not the tmpfs, and the
# leading character class excludes them. The hyphen is excluded there so `-/tmp/` can
# only be the parameter-default case above, which is matched explicitly.
BARE_TMP_RE="(^|[^-A-Za-z0-9_\$./])/tmp([/\"']|$)|:-/tmp"
# The precedence that makes a /tmp mention acceptable: TMPDIR and the /data/tmp
# preference on one line, which is what the shared TMP_ROOT assignment looks like.
CONVENTION_RE='(TMPDIR.*/data/tmp|/data/tmp.*TMPDIR)'

check_shape() {
  local dir=$1 files=() violations=0 file hits line
  [ -d "$dir" ] || die "--tools $dir is not a directory"
  mapfile -t files < <(find "$dir" -type f \( -name '*.sh' -o -name '*.py' \) \
    -not -path '*/archive/*' -not -name 'tmp_hygiene.sh' | sort)
  if [ "${#files[@]}" -eq 0 ]; then
    # A guard that finds no scripts reports success while proving nothing.
    die "no scripts found under $dir; nothing to check"
  fi
  echo "tmp hygiene: scanning ${#files[@]} script(s) under ${dir#"$ROOT"/}"
  for file in "${files[@]}"; do
    # `grep -v` drops full-line comments: prose that warns about the tmpfs is not a
    # hardcoded path, and a guard that fails on documentation is a guard people disable.
    hits=$(grep -nE "$BARE_TMP_RE" "$file" | grep -vE '^[0-9]+:[[:space:]]*#' || true)
    [ -n "$hits" ] || continue
    grep -qE "$CONVENTION_RE" "$file" && continue
    while IFS= read -r line; do
      [ -n "$line" ] || continue
      violations=$((violations + 1))
      printf 'tmp hygiene: VIOLATION %s:%s\n' "${file#"$ROOT"/}" "$line"
    done <<< "$hits"
  done
  if [ "$violations" -gt 0 ]; then
    echo
    echo "tmp hygiene: FAIL - $violations hardcoded /tmp scratch path(s) without TMPDIR precedence"
    echo '  bash:   TMP_ROOT="${TMPDIR:-$([ -d /data/tmp ] && echo /data/tmp || echo /tmp)}"'
    echo '  python: Path(os.environ.get("TMPDIR") or ("/data/tmp" if Path("/data/tmp").is_dir()'
    echo '          else tempfile.gettempdir()))'
    return 1
  fi
  echo "tmp hygiene: shape OK - no hardcoded /tmp scratch path"
}

check_usage() {
  local failed=0 pct
  # /tmp is the tmpfs this guard exists for: above --max-pct it fails, because the next
  # fixture on the same host is the one that dies with ENOSPC.
  if pct=$(usage_pct /tmp); then
    echo "tmp hygiene: /tmp at ${pct}% full (max ${MAX_PCT}%)"
    if ((pct > MAX_PCT)); then
      echo "tmp hygiene: FAIL - /tmp is ${pct}% full; run --clean or point TMPDIR elsewhere"
      failed=1
    fi
  else
    echo "tmp hygiene: WARN - cannot read usage of /tmp"
  fi
  # The scratch root is where new work lands instead. It is usually disk-backed, where a
  # high percentage is not the same emergency, so it warns rather than failing.
  if [ "$TMP_ROOT" != "/tmp" ] && pct=$(usage_pct "$TMP_ROOT"); then
    if ((pct > MAX_PCT)); then
      echo "tmp hygiene: WARN - scratch root $TMP_ROOT is ${pct}% full"
    else
      echo "tmp hygiene: scratch root $TMP_ROOT at ${pct}% full"
    fi
  fi
  return "$failed"
}

matches_allowlist() {
  local name=$1 pattern
  for pattern in "${CLEAN_PREFIXES[@]}"; do
    case "$name" in "$pattern"*) return 0 ;; esac
  done
  for pattern in "${CLEAN_GLOBS[@]}"; do
    # shellcheck disable=SC2254 # allowlist entries are intentional globs (`fmt_*.err`)
    case "$name" in $pattern) return 0 ;; esac
  done
  return 1
}

clean() {
  local root=${CLEAN_ROOT:-$TMP_ROOT} resolved uid now entries=()
  local path name mtime age_hours kind removed=0 kept=0 fresh=0
  [ -d "$root" ] || die "clean root $root is not a directory"
  resolved="$(cd "$root" && pwd -P)" || die "cannot resolve clean root $root"
  [ "$resolved" != "/" ] || die "refusing to clean /"
  [ "$resolved" != "$HOME" ] || die "refusing to clean the home directory"
  [ "$resolved" != "$ROOT" ] || die "refusing to clean the repository root"

  uid="$(id -u)"
  now="$(date +%s)"
  mapfile -t entries < <(find "$resolved" -mindepth 1 -maxdepth 1 | sort)

  echo "tmp hygiene: clean root $resolved, uid $uid, ${MIN_AGE_HOURS} h or older"
  printf 'tmp hygiene: allowlist %s %s\n' "${CLEAN_PREFIXES[*]}" "${CLEAN_GLOBS[*]}"

  for path in "${entries[@]}"; do
    name="$(basename "$path")"
    if ! matches_allowlist "$name"; then
      kept=$((kept + 1))
      continue
    fi
    # Ownership first: a same-named entry that belongs to someone else is not ours.
    if [ "$(stat -c %u -- "$path" 2>/dev/null || echo x)" != "$uid" ]; then
      echo "tmp hygiene: skip $name (not owned by uid $uid)"
      kept=$((kept + 1))
      continue
    fi
    # Never a socket, fifo, device node or symlink, whatever the name says.
    if [ -S "$path" ] || [ -p "$path" ] || [ -b "$path" ] || [ -c "$path" ] || [ -h "$path" ]; then
      echo "tmp hygiene: skip $name (not a regular file or directory)"
      kept=$((kept + 1))
      continue
    fi
    mtime="$(stat -c %Y -- "$path" 2>/dev/null || echo x)"
    if ! [[ "$mtime" =~ ^[0-9]+$ ]]; then
      echo "tmp hygiene: skip $name (cannot read its mtime)"
      kept=$((kept + 1))
      continue
    fi
    age_hours=$(( (now - mtime) / 3600 ))
    if ((age_hours < MIN_AGE_HOURS)); then
      # Counted, not printed: a host carrying thousands of live scratch entries would
      # bury the removals in "keep" lines, and the count is what the summary needs.
      fresh=$((fresh + 1))
      kept=$((kept + 1))
      continue
    fi
    kind="file"
    if [ -d "$path" ]; then kind="dir"; fi
    if [ "$DRY_RUN" -eq 1 ]; then
      echo "tmp hygiene: would remove $name ($kind, ${age_hours} h)"
    else
      rm -rf -- "$path"
      echo "tmp hygiene: removed $name ($kind, ${age_hours} h)"
    fi
    removed=$((removed + 1))
  done

  local verb="removed"
  if [ "$DRY_RUN" -eq 1 ]; then verb="would remove"; fi
  echo "tmp hygiene: $verb $removed of $((removed + kept)) entries" \
       "($fresh still inside the ${MIN_AGE_HOURS} h window, $((kept - fresh)) not in the allowlist)"
}

status=0
case "$MODE" in
  check)
    check_shape "$TOOLS_DIR" || status=1
    check_usage || status=1
    ;;
  clean) clean ;;
esac
exit "$status"
