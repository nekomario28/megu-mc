#!/usr/bin/env bash
# Debt that is frozen at today's count.
#
# Every entry names something the plan says should go away, pins how much of it exists now, and fails
# if the count grows. The point is not to clean it up today: it is that a number in the plan is a
# claim, and a claim with nothing checking it drifts. Reducing a count is a deliberate edit to this
# file, which is the moment to say in the commit message that the old measurement of anything
# touching it is void.
#
# Keep large, broad patterns out unless they represent a concrete regression risk. The
# lock/rwlock unwrap ceiling is intentionally narrow: it catches additional poison
# propagation paths while existing usages can be addressed incrementally.
#
# Run: bash tools/debt_ratchet.sh
set -uo pipefail
cd "$(dirname "$0")/.." || exit

# A ratchet that cannot see the source reports zero and passes. Running this from the wrong
# directory, or looking for a pattern that no longer matches, must be an error rather than a
# silent pass - the check exists to catch a number growing, and it cannot catch that by counting
# nothing.
if [ ! -d src ]; then
  echo "cannot find src/ from $(pwd); run this from the repository root" >&2
  exit 2
fi

failed=0
blind=0

# count <pattern>; counts matching occurrences across the source.
#
# grep, not rg. ripgrep is not installed on the CI runner, and because a missing tool produces no
# output rather than an error the count came back zero for every entry and the BLIND guard failed the
# job. That guard was written for exactly this and it earned its place on its first CI run - the
# alternative was a ratchet that reported "nothing left to fix" on every push.
count() {
  find src -name '*.rs' -print0 2>/dev/null \
    | xargs -0 -r grep -ohE "$1" 2>/dev/null | wc -l | tr -d ' '
}

# Exclude Rust line comments from the poison-lock count. Unlike the generic
# counter, this one only measures method-call spellings in non-comment lines.
count_noncomment() {
  find src -name '*.rs' -print0 2>/dev/null \
    | xargs -0 -r grep -hEv '^[[:space:]]*//' 2>/dev/null \
    | grep -oE "$1" | wc -l | tr -d ' '
}

# count_ws_nc <grep -E pattern> [find args...]
#
# Workspace-wide non-comment variant of count_ws(): full-line // comments are
# stripped per file before matching, so a comment that merely mentions the
# pattern cannot satisfy or inflate the count. evidence/ is excluded: its
# audit-snapshots are frozen historical copies, not live code, and counting
# them would pin the ratchet to archaeology instead of the tree.
count_ws_nc() {
  local pattern="$1"
  shift
  find . -name '*.rs' -not -path '*/target/*' -not -path './.git/*' \
      -not -path './evidence/*' "$@" -print0 2>/dev/null \
    | xargs -0 -r grep -hEv '^[[:space:]]*//' 2>/dev/null \
    | grep -ohE "$pattern" | wc -l | tr -d ' '
}

# count_ws <grep -E pattern> [find args...]
#
# Same contract as count(), but across every .rs in the repo — all standalone
# crates and tools/ — rather than only the root crate's src/. Build output and
# .git are excluded; callers pass extra find path filters (e.g.
# -not -path '*/tests/*') to scope the count. find, not git ls-files, so the
# ratchet still measures something inside a source snapshot with no .git.
count_ws() {
  local pattern="$1"
  shift
  find . -name '*.rs' -not -path '*/target/*' -not -path './.git/*' "$@" \
      -exec grep -ohE "$pattern" {} + 2>/dev/null | wc -l | tr -d ' '
}

# report <label> <now> <limit> <why> [display]
report() {
  local label="$1" now="$2" limit="$3" why="$4" display="${5:-}"
  display="${display:-$now}"
  if [ "$now" -eq 0 ] && [ "$limit" -gt 0 ]; then
    echo "BLIND $label: the pattern matches nothing, so this check proves nothing."
    echo "      Either the thing it counts was removed - lower the limit to 0 and say so - or the"
    echo "      pattern no longer describes it and the ratchet has been passing on nothing."
    blind=$((blind + 1))
  elif [ "$now" -gt "$limit" ]; then
    echo "GREW  $label: $now, limit $limit"
    echo "      $why"
    echo "      Adding one is allowed only by editing this file, so that the decision is visible."
    failed=$((failed + 1))
  elif [ "$now" -lt "$limit" ]; then
    echo "DOWN  $label: $now, limit $limit - lower the limit to lock the gain in."
  else
    echo "ok    $label: $display"
  fi
}

# ratchet <label> <pattern> <limit> <why> [noncomment]
ratchet() {
  local label="$1" pattern="$2" limit="$3" why="$4" now display
  if [ "${5:-}" = "noncomment" ]; then
    now=$(count_noncomment "$pattern")
    report "$label" "$now" "$limit" "$why" "$now / $limit"
  else
    now=$(count "$pattern")
    report "$label" "$now" "$limit" "$why"
  fi
}

# ratchet_ws <label> <pattern> <limit> <why> [find args...]
# Workspace-wide variant of ratchet(): the pattern is counted across every
# .rs outside the excluded paths, so a duplicate that lands in a standalone
# crate or tools/ is caught the same as one in src/.
ratchet_ws() {
  local label="$1" pattern="$2" limit="$3" why="$4"
  shift 4
  report "$label" "$(count_ws "$pattern" "$@")" "$limit" "$why"
}

# ratchet_ws_nc <label> <pattern> <limit> <why> [find args...]
# Non-comment workspace variant: // comment lines cannot satisfy the count.
ratchet_ws_nc() {
  local label="$1" pattern="$2" limit="$3" why="$4"
  shift 4
  report "$label" "$(count_ws_nc "$pattern" "$@")" "$limit" "$why"
}

# The clock cannot be saved, replayed or compared. Every consumer now draws from the world
# stream, which is seeded and saved. The pattern is kept near zero so re-introducing a clock read is
# a deliberate edit rather than a silent regression.
# 0 -> 1: anvil_io::anvil_region_timestamp is the one sanctioned read — the vanilla region
# format itself is a wall-clock seconds counter, so writing anything else would break parity;
# it is file metadata, never gameplay randomness. Everything else was removed: the throwaway
# seed draws process-unique entropy from RandomState, test tempdirs use an atomic counter, and
# the timestamp oracle tests read the production function instead of a second clock.
ratchet "wall-clock reads (clock RNG must not return)" 'SystemTime|subsec_nanos' 1 \
  "Randomness must draw from world_rng. A new wall-clock read needs its own decision."

# A parked gate is a named gap. Parking one is sometimes right; parking one silently is how a suite
# stops meaning anything. The mutation check counts them too, from the other side.
# Workspace-wide: a parked gate in any crate's tests/ is the same silent gap.
ratchet_ws "ignored tests (parked gates)" '#\[ignore' 1 \
  "see PLAN.md section 7; a parked gate proves nothing, so the count must not creep up." \
  -not -path './evidence/*'

# Count only direct Mutex/RwLock guard unwrap calls, excluding comment lines and
# other unwraps such as thread attachment. Workspace-wide: a poison cascade in a
# client-* or adapter crate is the same defect as one in src/. The ceiling is
# the live non-comment count outside evidence/ snapshots (17 on this tree).
# 17 -> 0: every site converted to the established poison-tolerant form
# `.unwrap_or_else(|e| e.into_inner())` — in tests this also keeps a panicking
# test's poison from cascade-failing its neighbours with misleading errors.
ratchet_ws_nc "lock/rwlock unwraps (no new poison cascades)" \
  '\.(lock|read|write)\(\)\.unwrap\(\)' 0 \
  "Poison-sensitive lock unwraps are frozen at zero; any new one needs an explicit review."

# Production `.unwrap()` / `.expect("...")` calls in root `src/*.rs`, excluding
# dedicated test files, `//` comments, and `#[cfg(test)]` blocks. Matches only
# `.unwrap()` and string-literal `.expect("...")` so parser methods like
# `StringReader::expect('@')` are not miscounted.
# 242 -> 212: Wave21 eliminated all 30 production unwrap/expect sites across
# src/fortress_monument.rs (-16), src/single_piece_structures.rs (-8), and
# src/mineshaft_layout.rs (-6).
count_prod_unwraps() {
  local files=()
  local f
  while IFS= read -r -d '' f; do
    case "$f" in
      *test*|*/tests/*) continue ;;
    esac
    files+=("$f")
  done < <(find src -name '*.rs' -print0 | sort -z)
  if [ "${#files[@]}" -eq 0 ]; then
    echo 0
    return
  fi
  awk '
    FNR == 1 { skip_depth = 0; pending_cfg_test = 0 }
    {
      line = $0
      sub(/\/\/.*/, "", line)
      if (skip_depth > 0) {
        tmp = line; o = gsub(/\{/, "", tmp)
        tmp = line; c = gsub(/\}/, "", tmp)
        skip_depth += o - c
        if (skip_depth < 0) skip_depth = 0
        next
      }
      if (line ~ /^[[:space:]]*#\[cfg\(.*test.*\)\]/) {
        pending_cfg_test = 1
        next
      }
      if (pending_cfg_test) {
        if (line ~ /\{/) {
          tmp = line; o = gsub(/\{/, "", tmp)
          tmp = line; c = gsub(/\}/, "", tmp)
          skip_depth = o - c
          if (skip_depth < 0) skip_depth = 0
          pending_cfg_test = 0
          next
        } else if (line ~ /;/) {
          pending_cfg_test = 0
          next
        } else {
          next
        }
      }
      tmp = line
      total += gsub(/\.unwrap\(\)|\.expect\("/, "", tmp)
    }
    END { print total + 0 }
  ' "${files[@]}"
}

report "production .unwrap()/.expect() calls in src/" \
  "$(count_prod_unwraps)" 112 \
  "Production paths should handle None/Err gracefully rather than panicking; lower this ceiling as sites are retired."

# Workspace-wide ratchets. These count every .rs in the repo — root src/ plus
# all standalone crates and tools/ — so a regression cannot hide in a crate the
# root-src counters never see. Baselines are the exact counts on main; lowering
# one is a deliberate edit here, raising one is a reviewed decision.

# An allow(dead_code) is a silenced warning; at this count it is load-bearing
# only because each site was accepted once. New ones must be argued here.
# 2632 -> 2644: XMOD1-CORE staged the 12 live_cap_* cross-mod bus API entry
# points (insert/extract/transfer/register families) for the menus_and_items.rs
# hopper + main.rs game_tick consumers landing in the A1-SERVER lane; each is
# waived in audit/wiring_connectivity_waivers.json until its caller lands.
# 2644 -> 2680: upstream lanes landed 36 more allows ahead of this commit
# (vanilla-mob batch 247b2f6c +19, aeronautics & client batches the rest).
# 2680 -> 2439: the deduplication & dead-code sweep merged duplicate cfg_attr
# pairs and removed or wired staged helpers across lanes.
# 2439 -> 2436: the branch-mining helpers went live through the canonical
# break-progress model and shed their silencers.
# 2436 -> 2420: removed 49 stale dead_code allowances across src/.
# 2297 -> 1912: chest_loot/workstations/fortress_monument/save_v2 cleanup removed 385 dead_code allowances.
# 1912 -> 139: workspace-wide Stage-2 parallel dead-code sweep eliminated 1,773 stale allowances across src/ and all standalone crates.
# 139 -> 49: tail dead-code sweep and anvil/worldgen/lighting/anticheat cleanup eliminated 90 more allowances across src/.
# 49 -> 48: the embedded chest-loot catalogue is gone, so its silencer went with it.
# 48 -> 49: the DispenseItemBehavior engine (live_dispense_dim + the mod-facing
# register_dispense_behavior hook) is staged in menus_and_items.rs for the
# parallel lane that delegates main.rs fire_dispenser_dim to it; the two
# allowances cover the whole subtree until that caller lands.
# 49 -> 48: inlining mod_villager_api replaced its module-level dead-code allow
# with const function-pointer pins.
# 48 -> 50: BETA3-A6 deliberately staged two production seams ahead of their
# callers: bucket-spawn persistence marking (no bucket placement path exists yet)
# and the pet teleport world snapshot (live main/play wiring is a follow-up lane).
# These are temporary parallel-lane seams, not accepted dead code; lower this again
# when the bucket/pet callers land or the unused arms are deleted.
# 50 -> 49: the 2026-12-01 cleanup removed 24 stale silencers. Most covered items
# that are dead in production but referenced from tests; they now warn openly
# instead of sitting silenced, which is the honest state until each is wired
# or deleted (register_dispense_behavior, decode_lod_v1_frame,
# evaluate_wind_charge_burst, xp_pending, the boot-config carriers).
# 49 -> 48: 2026-12-02 14-crate clippy zeroing removed another dead_code allow
# (and resolved all remaining dead-code warnings without adding any).
# 48 -> 21: the dead-code retirement lane turned 27 silencers into the cfg gate that
# actually describes the item (`#[cfg(test)]`, `#[cfg(all(test, megu_vanilla_data))]`,
# `#[cfg(feature = "java-compat")]`) or deleted the item. The 21 left are the cases where
# a silencer is the honest spelling:
#   * a `#[path]`-included module or generated file whose canonical source is shared with
#     another crate and only partly consumed here (create-adapter's `subworld_wire` twice,
#     the paletted bench's `production_palette.rs`, the proto single-source table test) —
#     per-item gates cannot prune a file another consumer compiles whole;
#   * `src/brigadier.rs`/`src/brigadier_wire.rs`, partially-live vanilla library ports whose
#     remaining test-only API has to be enumerated one item at a time;
#   * two items whose gating would only move the warning: `player_locale`/
#     `player_chat_colors` are what read `ClientInformation.locale`/`.chat_colors`, so gating
#     them leaves the decoded field unread (rustc ignores derived impls for dead-code
#     analysis, so `#[derive(Debug)]` does not count as the read).
# The other 12 were retired down to 4 by LT-DEBT-LOCK-ORDER (8 more removed across
# combat/save/commands/villager/anvil/mob/spawner).
# 21 -> 13: central tightening after LT-DEBT-LOCK-ORDER landed cleanly.
# 13 -> 11: two more retired where the silencer was the wrong spelling.
#   * `anticheat_world_tests` is a `megu_vanilla_data` fixture from its first line to its
#     last, so it now carries `#![cfg(megu_vanilla_data)]` like `container_tests` and
#     `explode_owner_tests` do in `main.rs`; `wire_states` lost the conditional allowance it
#     needed only to stay readable in a strict-public checkout.
#   * `menus_and_items::dropped_trim_component_count` had exactly one reader, the loot
#     materializer regression test, so the accessor moved into that test module instead of
#     being silenced in every production build. `tools/cfg_fork_audit.py` did not see it
#     either way (it counts `cfg(...)`, not `cfg_attr(...)`), so that baseline is unchanged.
# The 11 left are the cases below, each argued at its site; the `#[path]`-included four and
# the two brigadier ports cannot be pruned without editing a file another consumer compiles
# whole or another lane owns, and `connection_limits::MAX_PRELOGIN_FRAME_BYTES` waits on the
# one-line wire at `src/play_protocol.rs:1476` (still a literal `64 * 1024` there).
# 11 -> 10: W5-A retired the stale `#[allow(dead_code)]` on `Actor.eid`.
ratchet_ws "allow(dead_code) attributes (workspace)" 'allow\(dead_code\)' 10 \
  "Dead code should be deleted or wired, not silenced. A new allowance needs an explicit decision."

# SHA-256 keeps being re-implemented per crate (mod-adapter-core, proto,
# server-files, state-store, root) instead of shared through megu-core. The
# ceiling freezes today's duplicates; consolidation lowers it.
# 4 -> 2: server-files/installer and src/generation_math now re-export core::crypto::Sha256/sha256.
# 2 -> 1: Wave 3 routed root/crate SHA-256 helpers through megu-core.
# 1 -> 0: state-store directly re-exports megu_core::crypto::Sha256; duplicates are extinct.
ratchet_ws "duplicate sha256/Sha256 impls outside core" \
  '^(pub(\(crate\)|\(super\))? )?(struct Sha256|fn sha256)\b' 0 \
  "SHA-256 belongs in megu-core; a new copy is a new thing to keep correct." \
  -not -path '*/tests/*' -not -path './core/src/*'

# Hand-rolled JSON parsers outside core are extinct: every crate delegates to
# megu_core::json, so the ceiling is locked at 0 permanently.
ratchet_ws "duplicate JsonParser/parse_json impls outside core" \
  '^(pub(\(crate\)|\(super\))? )?(struct JsonParser|fn parse_json)\b' 0 \
  "JSON parsing belongs in megu-core; a new copy is a new parser to keep correct." \
  -not -path '*/tests/*' -not -path './core/src/*'

# CRC32 (IEEE) likewise: the canonical table lives in core/src/hash.rs; every
# other top-level copy is a duplicate. Test modules are excluded by the
# column-0 anchor and the */tests/* path filter.
# 3 -> 2: Wave 3 routed root CRC32 loops to megu_core::hash::crc32.
# 2 -> 1: offload_ffi_probe calls megu_core::hash::crc32_ieee directly.
# The one remaining copy is mod-offload's `PRTY` codec table: that crate carries no
# dependencies at all by design (`Cargo.toml` has no `[dependencies]`), so it cannot
# route through megu-core. client-gpu's duplicate went to `megu_core::hash::crc32_ieee`
# in the same pass; this ceiling stays at 1 until mod-offload's zero-dependency
# contract is revisited, and it is not lowered to 0 because that would be a lie.
ratchet_ws "duplicate crc32 impls outside core/src/hash.rs" \
  '^(pub(\(crate\)|\(super\))? )?(const )?fn crc32\(' 1 \
  "CRC32 belongs in core/src/hash.rs; a new copy is a new table to keep correct." \
  -not -path '*/tests/*' -not -path './core/src/hash.rs'

echo
if [ "$blind" -gt 0 ]; then
  echo "debt ratchet: $blind check(s) blind - the count is not being measured"
  exit 3
fi
echo "debt ratchet: $failed over limit"
[ "$failed" -eq 0 ]
