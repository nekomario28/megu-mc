#!/usr/bin/env bash
# Everything that has to pass before a commit. This was six commands typed by hand
# each time, which is six chances to skip one.
set -euo pipefail

without_mutations=0
case "${1:-}" in
  "") ;;
  --without-mutations)
    without_mutations=1
    shift
    ;;
  *)
    echo "usage: $0 [--without-mutations]" >&2
    exit 2
    ;;
esac
if (($# != 0)); then
  echo "usage: $0 [--without-mutations]" >&2
  exit 2
fi

cd "$(dirname "$0")/.."
mkdir -p target/tmp
export TMPDIR="${TMPDIR:-$PWD/target/tmp}"
export JAVA_TOOL_OPTIONS="${JAVA_TOOL_OPTIONS:--Djava.io.tmpdir=$TMPDIR -XX:-UsePerfData}"
export PYTHONDONTWRITEBYTECODE=1
# A launcher-backed checkout exports APPIMAGE pointing at the launcher, and CPython
# then reports that path as `sys.executable`. Every stage below that spawns
# `sys.executable` would run the launcher instead of the interpreter. The variable
# means nothing to these gates; `tools/cargo_memsafe.sh` and
# `tools/prepare_vanilla_1211.py` strip it for the same reason.
unset APPIMAGE
# The wire tests generate spawn chunks before the play phase. On a shared host the
# 10s default can expire under load without a code failure (observed: the mutation
# check's baseline control failed twice in one run and passed when re-run alone).
# Keep a bound, but give the server load headroom.
export MC_PROBE_DEADLINE="${MC_PROBE_DEADLINE:-30}"

echo "== portable fluid trace comparator"
python3 tests/fluid_trace_diff_test.py
python3 tests/ci_playability_gate_test.py
python3 tests/live_playability_e2e_test.py
python3 tests/fossil_chunk_acceptance_test.py
python3 tests/play_survival_basics_test.py

echo "== gate exit contracts"
python3 tests/gate_scripts.py
python3 tests/evidence_receipt_test.py
python3 tests/protocol767_test.py
python3 tests/fishing_wire_test.py
python3 tests/nbt_region_test.py
python3 tests/structure_oracle_test.py
python3 tests/template_neighbor_oracle_test.py
python3 tests/template_init_oracle_test.py
python3 tests/nofeat_pack_test.py
python3 tests/native_survival_inventory_test.py
python3 tests/native_survival_oracle_test.py
python3 tests/native_neighbor_trace_test.py
python3 tests/native_cargo_gate_test.py
python3 tests/feature_coverage_test.py
python3 tests/startup_bench_test.py
python3 tests/test_saved_tick_inventory.py
python3 tests/biome_tree_test.py
python3 tests/carver_diff_test.py
python3 tests/sculk_trace_test.py
python3 tests/sculk_gate_test.py
python3 tests/carve_agent_build_test.py
python3 tests/java_toolchain_test.py
python3 tests/vanilla_java_test.py
python3 tests/export_block_registry_assets_test.py
python3 tests/vanilla_graphics_facts_test.py
python3 tests/item_color_providers_test.py
python3 tests/vanilla_graphics_facts_gate_test.py
python3 tests/vanilla_world_facts_test.py
# The per-column facts suites: each one pins a vanilla registry/behaviour column
# against the generated artifact and its own oracle, and skips with a printed
# reason when the gitignored artifact is absent. A column that lands without a
# suite here is a fact nothing verifies.
python3 tests/block_behaviour_facts_test.py
python3 tests/item_facts_test.py
python3 tests/potion_facts_test.py
python3 tests/sound_facts_test.py
python3 tests/level_event_sounds_test.py
python3 tests/component_wire_oracle_test.py
# `set_entity_data` is the packet whose layout nothing on the wire names: the
# client resolves the index and the serializer against a per-class table, so a
# payload under the wrong serializer misparses the rest of the body. The vectors
# come from the pinned jar's own codecs; the Rust byte tests in
# `proto/tests/` and `src/play_protocol.rs` compare both encoders to them.
python3 tests/entity_metadata_wire_oracle_test.py
python3 tests/mod_tier_classifier_test.py
python3 tests/gen_shim_surface_test.py
# The two mesh/lightmap oracles read the pinned client jar's bytecode constants
# and are hermetic: they parse the extracted oracle dumps, never spawn Java.
python3 tests/vanilla_mesh_shadow_oracle_test.py
python3 tests/vanilla_lightmap_sky_oracle_test.py
# The pixel-parity comparator is only trustworthy if a broken one cannot read as
# green, so its fail-closed self-test is a gate and not a manual check.
python3 tests/pixel_parity_gate.py --self-test
# The CF-5 proof runner turns that comparator into a receipt (repeat parity,
# baseline parity, sidecars, GUI atlas evidence, hardware adapter). Its own
# cases are hermetic: `--capture` is exercised through an injected runner, so
# this gate never invokes Cargo.
python3 tests/cf5_pixel_proof_test.py
# The client visual/interaction smoke harness (glyph coverage, multi-chunk
# rasterization, player visibility, hand handedness, sprint) writes per-scene
# JSON fragments a validator must read fail-closed. Its cases are hermetic:
# `--run` is exercised through an injected runner, so this gate never
# invokes Cargo. The GPU capture itself is `tools/client_visual_smoke.py
# --run`, a central/manual mode.
python3 tests/client_visual_smoke_test.py
# Bytecode-grounded 1.21.1 gameplay specification gates: hermetic `--audit`
# plus planted-regression tests (entity physics, redstone/piston/fluid/portal,
# combat/explosion/food/leash, spawning/slime/breeding/villager/raid).
python3 tests/entity_physics_oracle_test.py
python3 tests/redstone_fluid_spec_gate_test.py
python3 tests/combat_survival_spec_gate_test.py
python3 tests/spawning_village_spec_gate_test.py
python3 tests/prepare_vanilla_1211_test.py
python3 tests/parity_corpus_test.py
python3 tests/port_ledger_test.py
python3 tests/check_layers_test.py
# The GPU-dependent visual tests are the crate's own evidence that it renders.
# A test that finds no adapter prints SKIP and passes, so the skip message has
# one owner (client-gpu/src/renderer.rs::skip_without_gpu) and this audit fails
# on a new raw message or a device gate that never reaches it. `MEGU_REQUIRE_GPU=1`
# turns every such skip into a failure for a run that was asked for pixels.
python3 tools/gpu_skip_audit.py
python3 tests/gpu_skip_audit_test.py
# The input-vector rotation has one owner (megu_kernel::player_physics::
# relative_input). A function that names a movement input and applies sin/cos to
# a yaw-named receiver is deriving it locally — the ridden-mount bug that
# steered `D` to the camera's left. The behavioural corpus in
# client-gpu/tests/movement_layering_tests.rs drives every input→world entry
# point on a yaw grid below.
python3 tools/input_basis_audit.py
python3 tests/input_basis_audit_test.py
# Every asset/datapack layer merge must keep the highest-priority layer: the
# walk direction and the admission rule decide that together, and the shipped
# catalog bug used the pair that lets the lowest layer win.
python3 tools/layer_merge_audit.py
python3 tests/layer_merge_audit_test.py
python3 tests/cargo_test_contract_test.py
python3 tests/forest_stage_check_test.py
python3 tests/container_oracle_test.py
# `container_set_content`/`set_slot`/`set_data` are rebuilt by hand at every
# emitter, and an empty slot, an absent slot and a truncated carried stack are
# each a silent off-by-one. The bodies and the `ItemStack` slot codec come from
# the pinned jar's own packet codecs; `container_wire_oracle_tests` in
# `src/menus_and_items.rs` compares the production encoders to them.
python3 tests/container_wire_oracle_test.py
python3 tests/surface_oracle_test.py
python3 tests/surface_condition_oracle_test.py
python3 tests/surface_scan_oracle_test.py
python3 tests/packet_angles_oracle_test.py
python3 tests/primitives_oracle_test.py
python3 tests/aquifer_oracle_test.py
python3 tests/biome_carver_oracle_test.py
python3 tests/nextint_oracle_test.py
python3 tests/biome_tie_oracle_test.py
python3 tests/biome_spawn_oracle_test.py
python3 tests/weird_sampler_oracle_test.py
python3 tests/suite_compare_test.py
python3 tests/fixture_suite_test.py
python3 tests/chunk_triage_test.py
python3 tests/port_triage_test.py
python3 tests/structure_capture_test.py
python3 tests/m2_worldgen_parity_test.py
python3 tests/feature_candidate_audit_test.py
python3 tests/p0_2_audit_test.py
python3 tests/public_export_test.py
python3 tests/shimcheck_test.py
python3 tests/neoforge_s1_mixin_and_caps_test.py
python3 tests/neoforge_bootstrap_test.py
python3 tests/neoforge_s1_events_test.py
python3 tests/neoforge_s2_registry_test.py
python3 tests/neoforge_s3_batch_test.py
python3 tests/neoforge_s4_network_test.py
python3 tools/mod_compat_audit/test_audit.py
python3 tests/mod_compat_matrix_test.py
python3 tests/fabric_shim_test.py
python3 tests/client_launcher_test.py
python3 tests/megu_start_test.py
python3 tests/megu_mods_test.py
python3 tests/megu_mod_dev_test.py
python3 tests/megu_port_mod_test.py
python3 tests/general_defect_audit_test.py
python3 tests/ui_consistency_audit_test.py
python3 tests/dist_feature_matrix_audit.py
python3 tests/docs_sync_audit_test.py
python3 tools/docs_sync_audit.py --strict
python3 tools/ui_consistency_audit.py --strict
python3 tests/strict_vanilla_parity_audit_test.py
python3 tests/vanilla_mechanics_coverage_audit_test.py
python3 tests/megu_tui_test.py
python3 tests/megu_shell_test.py
python3 tests/load_client_test.py
python3 tools/provenance_check.py
python3 tools/provenance_check.py --self-test
python3 tests/mod_fallback_test.py
python3 tests/culling_perf_gate.py --self-test
python3 tests/client_fork_e2e.py --self-test
# Live-protocol harnesses whose full runs need a built server and pinned
# vanilla fixtures still keep their offline contract/schema self-tests here.
python3 tests/block_shape_redstone_oracle.py --self-test
python3 tests/survival_creative_oracle_matrix.py --self-test
python3 tests/perf_bench_test.py
python3 tests/m3_worldgen_perf_test.py
python3 tests/pgo_build_test.py
python3 tools/vanilla_data/version_pack.py --self-test
python3 tools/parity_cache.py --self-test
python3 tools/release_bundle.py --self-test
python3 tests/release_bundle_test.py
python3 tools/installer_e2e.py --self-test
python3 tests/release_workflow_test.py
python3 tests/xplat_packaging_test.py
python3 tests/alpha_release_smoke.py --self-test
python3 tests/multi_mod_e2e_wire.py --self-test
python3 tests/magic_vfx_anim_live_wire.py --self-test
python3 tests/modpack_kitchen_sink_e2e.py
python3 tests/dev_check_test.py
python3 tests/megu_translate_test.py
python3 tests/megu_bench_test.py
python3 tests/mini_jre_test.py
python3 tests/vanilla_parity_audit_test.py
python3 tools/vanilla_parity_audit.py --format text --strict --min-c2s-handled 58 --min-gamerules-wired 51
python3 tests/modloader_parity_audit_test.py
python3 tools/modloader_parity_audit.py --format text --strict --min-overall-pct 100
python3 tests/vanilla_live_diff_test.py
python3 tests/live_vanilla_diff_test.py
python3 tests/wiring_audit_test.py
# The module-wiring audit is a real gate, not a report: strict fails on any
# unwired module outside the documented tolerated list (and on a tolerated
# entry whose module got wired — the exemption must be dropped).
python3 tools/wiring_audit.py --strict --tolerated-unwired tools/wiring_audit_unwired.json
python3 tests/live_parity_e2e_wire.py --self-test
python3 tests/mod_suite_live_wire.py --self-test
python3 tests/client_oracle_fuzz_wire.py --self-test
python3 tests/multiplayer_stress_wire.py --self-test
python3 tests/survival_journey_regression_wire.py --self-test
python3 tests/survival_playthrough_e2e.py --self-test
python3 tests/chaos_midplay_stress_wire.py --self-test
python3 tests/client_parity_gate_test.py
# The vertical-slice wiring audit is a real gate, not a report: it fails on any
# S2C event / C2S command / HUD field / screen that lacks a named non-test wire
# and is not explicitly waived in specs/client-vertical-wiring-waivers.json.
python3 tests/client_vertical_wiring_audit_test.py
python3 tools/client_vertical_wiring_audit.py
# The optimization hot-path wiring audit is a real gate, not a report: every
# CPU/GPU/server optimization must keep a named non-test production call
# site — a call that retreats into #[cfg(test)] or a comment fails here.
python3 tests/opt_wiring_audit_test.py
python3 tools/opt_wiring_audit.py
# The connectivity audit is a real gate, not a report: any entrypoint-shaped
# fn whose only callers live in #[cfg(test)] (dead ticks/bridges), any custom
# channel that exists on only one side, any save tag with no read path, and
# any bridge-module entrypoint with zero production callers fails here unless
# it is waived with a reason in audit/wiring_connectivity_waivers.json.
python3 tests/client_wiring_audit_test.py
python3 tools/client_wiring_audit.py
python3 tests/server_parity_audit_test.py
python3 tools/server_parity_audit.py
python3 tests/wiring_connectivity_audit_test.py
python3 tools/wiring_connectivity_audit.py
# The play wire round-trip audit is a real gate, not a report: any 1.21.1 play
# packet that gains production codecs on both wire directions must register a
# round-trip test in src/play_wire_roundtrip_tests.rs or sit in the frozen
# baseline; stale registrations and covered baseline entries fail here.
python3 tests/play_wire_roundtrip_audit_test.py
python3 tools/play_wire_roundtrip_audit.py
# The hardcode and security-invariant audits are real gates, not reports: both
# fail closed on a weakened guard or a new violation class. The hardcode guard
# reads its vanilla-identifier vocabulary from a gitignored local artifact, so
# the facts gate runs first: on a tree that has the pinned client jar but no
# artifact the rule would be off, and that is a failure rather than a pass.
python3 tools/vanilla_graphics_facts_gate.py
python3 tools/hardcode_guard_audit.py
python3 tests/hardcode_guard_test.py
python3 tests/cfg_fork_audit_test.py
python3 tests/lock_order_audit_test.py
python3 tests/registry_cell_guard_test.py
python3 tests/trademark_hygiene_audit_test.py
python3 tools/playblocker_guard_audit.py
python3 tests/playblocker_guard_test.py
# The performance anti-pattern audit is a real gate, not a report: blocking
# calls in frame paths, per-frame GPU allocations, O(n) front-removals and
# unwired shipped optimizers all fail against audit/perf_antipattern_baseline.json.
python3 tools/perf_antipattern_audit.py
python3 tests/perf_antipattern_test.py
python3 tests/tick_spike_gate_test.py
python3 tools/security_invariants_audit.py
python3 tests/security_invariants_test.py
python3 tests/docker_entrypoint_test.py
python3 tests/install_linux_test.py
python3 tests/install_macos_test.py
python3 tests/install_windows_test.py
python3 tests/installer_cross_os_test.py
python3 tests/native_launcher_qa_test.py
python3 tests/zero_setup_singleplayer_test.py --self-test
python3 tests/survival_creative_100_e2e.py --self-test
python3 tests/visual_parity_ci_gate_test.py
python3 tests/mod_compat_live_e2e.py --self-test
python3 tests/modpack_soak_e2e.py --self-test
python3 tests/item_interaction_audit_test.py
python3 tests/neoforge_s1s4_boundary_test.py
python3 tests/public_hygiene_test.py
python3 tests/score_1211_features_test.py
python3 tests/v767_total_parity_audit_test.py
python3 tests/wiring_audit_av_test.py
python3 website/check_site.py
# The licence/SPDX audit is a real gate, not a report: a retired triple-licence
# header, a stale upstream-donor attribution marker, a manifest licence drift,
# or a missing licence anchor fails the push.
python3 tools/license_spdx_audit.py
python3 tests/license_spdx_audit_test.py
python3 tests/verify_gate_coverage_test.py
python3 tests/payload_wiring_audit_test.py
python3 tools/payload_wiring_audit.py --strict
python3 tests/cf5_vanilla_capture_test.py
python3 tests/m2_chunk_diff_inspector_test.py
python3 tests/m3_worldgen_perf_proof_test.py
python3 tests/m3_order_contract_test.py
python3 tests/vanilla_bytecode_lookup_test.py
python3 tests/vanilla_block_hook_completeness_audit_test.py
python3 tools/vanilla_block_hook_completeness_audit.py
python3 tests/vanilla_mechanics_completeness_audit_test.py
python3 tools/vanilla_mechanics_completeness_audit.py
python3 tests/vanilla_interaction_completeness_audit_test.py
python3 tools/vanilla_interaction_completeness_audit.py
python3 tests/live_runtime_seam_audit_test.py
python3 tools/live_runtime_seam_audit.py
python3 tests/worldgen_parity_defect_audit_test.py
python3 tools/worldgen_parity_defect_audit.py

python3 tests/clippy_ratchet_test.py

echo "== module layering"
python3 tests/layers_gate_test.py
bash tools/layers_check.sh || exit 1

echo "== debt ratchet"
bash tools/debt_ratchet.sh || exit 1
bash tools/clippy_ratchet.sh || exit 1

# Scratch space: a script that hardcodes /tmp fills the 6 GiB tmpfs these fixtures run
# on, and the failure surfaces as "the server did not become ready" instead of as ENOSPC.
# The check also fails when /tmp itself is over 75% full.
echo "== tmp hygiene"
bash tools/tmp_hygiene.sh --check || exit 1
python3 tests/tmp_hygiene_test.py

# Keep the cargo message manifest in TMPDIR and report generated artifacts on exit. Build outputs
# are preserved so a failed standalone crate remains available for inspection or a later run.
build_manifest=$(mktemp "$TMPDIR/verify-build-manifest.XXXXXX")
report_verify_artifacts() {
  printf 'verify: preserving build manifest at %s\n' "$build_manifest"
  printf '%s\n' 'verify: preserving Cargo target directories, including standalone crate targets and target/companion-e2e'
}
trap report_verify_artifacts EXIT

echo "== standalone crates"
cargo test --manifest-path client-port/Cargo.toml --offline --locked -j 2
cargo test --manifest-path client-kernel/Cargo.toml --offline --locked -j 2
cargo test --manifest-path client-app/Cargo.toml --offline --locked -j 2
cargo test --manifest-path client-ui/Cargo.toml --offline --locked -j 2
cargo test --manifest-path client-gpu/Cargo.toml --offline --locked -j 2
cargo test --manifest-path mod-offload/Cargo.toml --offline --locked -j 2
cargo test --manifest-path mod-adapter-core/Cargo.toml --offline --locked -j 2
cargo test --manifest-path create-adapter/Cargo.toml --offline --locked -j 2
cargo test --manifest-path proto/Cargo.toml --offline --locked -j 2
cargo test --manifest-path wasm-mod-runtime/Cargo.toml --offline --locked -j 2
cargo test --manifest-path state-store/Cargo.toml --offline --locked -j 2
cargo test --manifest-path server-files/Cargo.toml --offline --locked -j 2
cargo test --manifest-path command/Cargo.toml --offline --locked -j 2
cargo test --manifest-path core/Cargo.toml --offline --locked -j 2
cargo test --manifest-path worldgen/Cargo.toml --offline --locked -j 2

echo "== graphics test contract"
# A focused filter that matches no test exits 0 (`running 0 tests`, "test result:
# ok. 0 passed"), so a renamed or deleted GPU test would read as a green stage.
# The wrapper requires the run to have executed at least the tests named here and
# to have parked none of them; MEGU_REQUIRE_GPU=1 additionally turns "no adapter,
# so skip" into a failure (client-gpu/src/renderer.rs::skip_without_gpu).
python3 tools/cargo_test_contract.py --min-executed 20 --max-ignored 0 --expect-filter gpu_ --label "client-gpu graphics" -- cargo test --manifest-path client-gpu/Cargo.toml --offline --locked -j 2 -- gpu_
# The two class guards beside the per-family GPU tests. A filter that selects
# nothing exits 0, so each of these runs through the same contract with its own
# floor: the input-basis corpus drives every input→world entry point on a yaw
# grid, and the mesh-lane corpus meshes the same sections through both the
# synchronous and the worker lane and compares the output.
python3 tools/cargo_test_contract.py --min-executed 3 --max-ignored 0 --expect-filter _entry_point --label "client-gpu input-basis corpus" -- cargo test --manifest-path client-gpu/Cargo.toml --offline --locked -j 2 --test movement_layering_tests -- _entry_point
python3 tools/cargo_test_contract.py --min-executed 2 --max-ignored 0 --expect-filter movement_wiring --label "client-gpu window movement" -- cargo test --manifest-path client-gpu/Cargo.toml --offline --locked -j 2 --lib -- movement_wiring
python3 tools/cargo_test_contract.py --min-executed 2 --max-ignored 0 --expect-filter both_mesh_lanes --label "client-gpu mesh lane equivalence" -- cargo test --manifest-path client-gpu/Cargo.toml --offline --locked -j 2 --test baked_block_meshing_tests -- both_mesh_lanes

echo "== tools crates"
cargo check --manifest-path tools/palette_bench/Cargo.toml --offline --locked -j 2
cargo check --manifest-path tools/storage_bench/Cargo.toml --offline --locked -j 2
cargo check --manifest-path tools/offload_ffi_probe/Cargo.toml --offline --locked -j 2

echo "== companion suite e2e"
python3 tests/companion_suite_e2e.py --target-dir "${CARGO_TARGET_DIR:-$PWD/target/companion-e2e}"

echo "== tests, serial"
cargo test --offline --locked -j 2 -- --test-threads=1

echo "== tests, eight threads, three times"
# The exit status has to be read from cargo, not from the pipeline. Piping through tail and grep
# made this stage unable to fail the script: grep succeeded, the pipeline reported success, and a red
# parallel run printed "test result: FAILED" and then let verify.sh continue to PASS.
for i in 1 2 3; do
  # Read the status inside an `if` so `set -e` does not exit before the failure is printed: a bare
  # `out=$(...)` aborts the script and the log ends with no failing test named.
  if ! out=$(cargo test --offline --locked -j 2 -- --test-threads=8 2>&1); then
    echo "parallel suite failed on run $i"
    if echo "$out" | grep -qE '^failures:'; then
      echo "$out" | grep -A14 '^failures:' | head -40
    else
      # A build failure has no `failures:` block; print the compiler output instead of nothing.
      echo "$out" | tail -30
    fi
    exit 1
  fi
  echo "$out" | tail -2 | grep -E 'test result'
done

CARGO_BIN=(cargo)
if [ -x tools/cargo_memsafe.sh ] && { [ -n "${MEGU_CARGO_LOCKDIR:-}" ] || [ -w /data ]; }; then
  CARGO_BIN=(bash tools/cargo_memsafe.sh)
fi

echo "== wire smoke"
"${CARGO_BIN[@]}" build --offline --locked -j 2 --message-format=json-render-diagnostics >"$build_manifest"
binary=$(python3 tools/cargo_executable.py <"$build_manifest")
timeout 180 python3 tests/wire_smoke.py "$binary"
timeout 180 python3 tests/protocol767.py "$binary"
timeout 180 python3 tests/alpha_release_smoke.py "$binary"
timeout 180 python3 tests/dimension_wire.py "$binary"
timeout 180 python3 tests/client_settings_wire.py "$binary"
timeout 180 python3 tests/gameplay_wire.py "$binary"
timeout 180 python3 tools/play_survival_basics.py "$binary"
timeout 180 python3 tests/m2_gameplay_wire.py "$binary"
timeout 240 python3 tests/portal_transit_wire.py "$binary"
timeout 180 python3 tests/fishing_wire.py "$binary"
timeout 240 python3 tests/trade_container_wire.py "$binary"
timeout 300 python3 tests/multiplayer_stress_wire.py "$binary" --clients 4
timeout 180 python3 tests/container_wire.py "$binary"
timeout 180 python3 tests/population_plan_test.py "$binary"
timeout 180 python3 tests/mineshaft_dispatch_test.py "$binary"
timeout 180 python3 tests/gp5_gp7_wire.py "$binary"
timeout 180 python3 tests/gp3_gp4_gp5_wire.py "$binary"
timeout 180 python3 tests/gp1_gp6_wire.py "$binary"
timeout 180 python3 tests/gp2_nether_spawn_wire.py "$binary"
timeout 180 python3 tests/command_brigadier_ops_wire.py "$binary"
timeout 180 python3 tests/command_datapack_wire.py
timeout 180 python3 tests/w1_w3_live_wire.py "$binary"
timeout 180 python3 tests/live_parity_e2e_wire.py "$binary"
timeout 180 python3 tests/network_limits_wire.py "$binary"
timeout 180 python3 tests/protocol_fuzz_wire.py "$binary"
timeout 180 python3 tests/creative_parity_wire.py "$binary"
timeout 180 python3 tests/real_play_parity_wire.py --server-bin "$binary" --probe all
timeout 180 python3 tests/real_play_parity_wire_ext.py --server-bin "$binary" --probe all
timeout 180 python3 tests/neoforge_config_handshake_wire.py "$binary"
timeout 180 python3 tests/fabric_config_handshake_wire.py "$binary"
# Ratchet: tolerate list is empty (LD3 fixed); drop tolerated ids as fixes land.
timeout 180 python3 tests/wire_minimality_test.py "$binary" --tolerate ''
timeout 660 python3 tools/vanilla_live_diff.py --megu-bin "$binary" --format text --strict --timeout 600
# Bounded live tick-spike gate: the server must keep max_work_ms under the
# ceiling and observed_tps over the floor while it idles loaded.
timeout 120 python3 tools/tick_spike_gate.py --server-bin "$binary" --live-seconds 30
timeout 180 python3 tests/client_prediction_wire.py --binary "$binary"
timeout 180 python3 tests/client_inventory_pickup_wire.py --binary "$binary"
timeout 180 python3 tests/client_kernel_wire.py "$binary"
timeout 180 python3 tests/client_mesh_wire.py --binary "$binary"
timeout 180 python3 tests/client_vanilla_parity.py --binary "$binary"
# The NeoForge live-wire gate needs a mod-suite-free binary built with
# --features neoforge-events plus the downloaded Java classpath, which the
# public clean-room checkout does not ship. Where the pieces exist, gate.
if [ -f compat/neoforge-events/.build/classpath.txt ] \
    && [ -x /usr/lib/jvm/java-21-openjdk/bin/javac ]; then
  "${CARGO_BIN[@]}" build --offline --locked -j 2 --features neoforge-events \
      --message-format=json-render-diagnostics >"$build_manifest"
  neoforge_binary=$(python3 tools/cargo_executable.py <"$build_manifest")
  timeout 240 python3 tests/neoforge_live_server_wire.py "$neoforge_binary"
else
  echo "neoforge_live_server_wire: skipped (classpath.txt or javac absent)"
fi

echo "== adapter checks"
"${CARGO_BIN[@]}" check --offline --locked -j 2 --features fabric-probe
"${CARGO_BIN[@]}" check --offline --locked -j 2 --features neoforge-events
"${CARGO_BIN[@]}" check --offline --locked -j 2 --features create-offload
python3 tools/cargo_test_contract.py --min-executed 1 --label "create-offload aeronautics bridge" -- "${CARGO_BIN[@]}" test --offline --locked -j 2 --features create-offload -- --test-threads=1 aeronautics_and_dim_bridge_tests
"${CARGO_BIN[@]}" check --offline --locked -j 2 --features mod-suite
"${CARGO_BIN[@]}" check --offline --locked -j 2 --features mod-suite,create-offload
python3 tools/cargo_test_contract.py --min-executed 1 --label "mod-suite wire" -- "${CARGO_BIN[@]}" test --offline --locked -j 2 --features mod-suite -- --test-threads=1 wire_mods_
python3 tools/cargo_test_contract.py --min-executed 1 --label "mod-suite live bridge" -- "${CARGO_BIN[@]}" test --offline --locked -j 2 --features mod-suite -- --test-threads=1 live_mod_bridge

# Last, because it is the slowest: prove the gates can still fail. A suite that is green over a gate
# that cannot fail reports safety it does not have, and this is the only check that would notice.
# MUTATION_STABILITY=1 is the default here because a single red run cannot tell a catch from a
# load-sensitive flake (measured 2026-11-11: three entries were recorded as proved and re-ran as
# not a gate). It costs one extra run per caught mutant. The campaign copies the tree into a
# private snapshot and builds in a private target, so this stage no longer touches the working
# tree other stages may be reading.
if ((without_mutations)); then
  echo "== full mutation campaign (not run: --without-mutations)"
  echo "verify: PASS (full mutation campaign not run)"
else
  MUTATION_STABILITY=1 bash tools/mutation_check.sh --offline || exit 1
  echo "verify: PASS"
fi
