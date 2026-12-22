#!/usr/bin/env python3
"""Run independent, zero-build CI gates concurrently, with deterministic reports."""
import concurrent.futures
import os
from pathlib import Path
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]
# `sys.executable` is `/proc/self/exe`, which reports the launcher rather than the
# interpreter when this script runs under one (an AppImage exporting `APPIMAGE`),
# so every gate would be spawned as `<launcher> tests/x.py` and fail on the node
# side instead of running. Fall back to the interpreter name on `PATH`.
PYTHON = sys.executable if Path(sys.executable).name.lower().startswith("python") else "python3"
# Keep this list in sync with the former fast step in ci.yml. Shell ratchets and
# the node check remain in the workflow; live E2E is conditional on its file.
GATES = (
    "tools/provenance_check.py --strict-zero-gl",
    "tests/public_hygiene_test.py",
    # A script that hardcodes /tmp fills the small tmpfs the fixtures run on; this
    # proves the guard catches that shape as well as the tree being clean.
    "tests/tmp_hygiene_test.py",
    "tests/release_workflow_test.py",
    "tests/ci_playability_gate_test.py",
    "tests/megu_tui_test.py",
    "tests/client_vertical_wiring_audit_test.py",
    "tools/client_vertical_wiring_audit.py",
    "tests/opt_wiring_audit_test.py",
    "tools/opt_wiring_audit.py",
    "tests/wiring_connectivity_audit_test.py",
    "tools/wiring_connectivity_audit.py",  # no --fail-on-stale, as before
    "tests/play_wire_roundtrip_audit_test.py",
    "tools/play_wire_roundtrip_audit.py",
    "tools/vanilla_mechanics_coverage_audit.py",
    "tools/docs_link_audit.py",
    # The hardcode guard's vanilla-identifier rule reads a gitignored local
    # artifact, so its gate runs first and fails when the pinned client jar is
    # present but the artifact is not.
    "tools/vanilla_graphics_facts_gate.py",
    "tests/vanilla_graphics_facts_gate_test.py",
    "tools/hardcode_guard_audit.py",
    "tests/hardcode_guard_test.py",
    "tools/gpu_skip_audit.py",
    "tests/gpu_skip_audit_test.py",
    "tests/cargo_test_contract_test.py",
    "tests/vanilla_graphics_facts_test.py",
    "tests/item_color_providers_test.py",
    # The per-column facts suites. Each pins a vanilla registry/behaviour column
    # against the generated artifact and its own oracle, and skips with a printed
    # reason when the gitignored artifact is absent, so they are safe on a
    # stripped checkout and green on one that carries the data.
    "tests/block_behaviour_facts_test.py",
    "tests/item_facts_test.py",
    "tests/potion_facts_test.py",
    "tests/sound_facts_test.py",
    "tests/mod_tier_classifier_test.py",
    "tests/vanilla_mesh_shadow_oracle_test.py",
    "tests/vanilla_lightmap_sky_oracle_test.py",
    # A broken pixel comparator must not read as green, so the fail-closed
    # self-test is a gate rather than a manual step.
    "tests/pixel_parity_gate.py --self-test",
    "tools/cfg_fork_audit.py",
    "tests/cfg_fork_audit_test.py",
    "tools/lock_order_audit.py",
    "tests/lock_order_audit_test.py",
    "tools/registry_cell_guard.py",
    "tests/registry_cell_guard_test.py",
    "tools/playblocker_guard_audit.py",
    "tests/playblocker_guard_test.py",
    "tools/trademark_hygiene_audit.py --strict",
    "tests/trademark_hygiene_audit_test.py",
    "tests/clippy_ratchet_test.py",
    "tools/perf_antipattern_audit.py",
    "tests/perf_antipattern_test.py",
    "tests/tick_spike_gate_test.py",
    "tools/version_constant_audit.py",
    "tools/registry_table_parity.py",
    "tools/server_files_parity.py",
    "tests/java_toolchain_test.py",
    "tests/verify_gate_coverage_test.py",
    "tests/installer_cross_os_test.py",
    # Hermetic self-test for the env-driven installer E2E harness: synthetic
    # artifacts only, no prebuilt installer or runtime tree required. The live
    # run is env-gated (MEGU_E2E_INSTALLER) and skips observably when unset.
    "tools/installer_e2e.py --self-test",
    "tests/wiring_audit_test.py",
    "tests/public_export_test.py",
    "tests/release_bundle_test.py",
    "tests/item_interaction_audit_test.py",
    "website/check_site.py",
    "tools/security_invariants_audit.py",
    "tests/security_invariants_test.py",
    "tools/license_spdx_audit.py",
    "tests/license_spdx_audit_test.py",
    "tests/general_defect_audit_test.py",
    "tools/general_defect_audit.py --strict",
    "tools/ui_consistency_audit.py --strict",
    "tests/ui_consistency_audit_test.py",
    "tests/dist_feature_matrix_audit.py",
    "tests/docs_sync_audit_test.py",
    "tools/docs_sync_audit.py --strict",
    "tests/strict_vanilla_parity_audit_test.py",
    "tests/vanilla_mechanics_coverage_audit_test.py",
    "tests/payload_wiring_audit_test.py",
    # The 767 source-of-truth audit was red-free but nobody ran it, so its
    # coverage rule rotted to 15% while the client decoded 122 of 124 packets
    # and its client entity-table anchor stopped matching the code. Both the
    # registry integrity check and the audit itself are gates from here on.
    "tools/v767_total_parity_audit.py --verify-registry-integrity",
    "tests/v767_total_parity_audit_test.py",
    "tools/payload_wiring_audit.py --strict",
    "tools/strict_vanilla_parity_audit.py --strict",
    "tests/megu_port_mod_test.py",
    "tests/xplat_packaging_test.py",
    "tests/install_linux_test.py",
    "tests/install_macos_test.py",
    "tests/install_windows_test.py",
    "tests/native_launcher_qa_test.py",
    "tests/zero_setup_singleplayer_test.py --self-test",
    "tests/survival_creative_100_e2e.py --self-test",
    "tests/visual_parity_ci_gate_test.py",
    "tests/mod_compat_live_e2e.py --self-test",
    "tests/modpack_soak_e2e.py --self-test",
    "tests/startup_bench_test.py",
    "tests/cf5_pixel_proof_test.py",
    "tests/client_visual_smoke_test.py",
    "tests/cf5_vanilla_capture_test.py",
    "tests/m2_chunk_diff_inspector_test.py",
    "tests/m3_worldgen_perf_proof_test.py",
    "tests/m3_order_contract_test.py",
    "tests/vanilla_bytecode_lookup_test.py",
    "tests/vanilla_block_hook_completeness_audit_test.py",
    "tools/vanilla_block_hook_completeness_audit.py",
    "tests/vanilla_mechanics_completeness_audit_test.py",
    "tools/vanilla_mechanics_completeness_audit.py",
    "tests/vanilla_interaction_completeness_audit_test.py",
    "tools/vanilla_interaction_completeness_audit.py",
    "tests/live_runtime_seam_audit_test.py",
    "tools/live_runtime_seam_audit.py",
    "tests/worldgen_parity_defect_audit_test.py",
    "tools/worldgen_parity_defect_audit.py",
    "tests/entity_physics_oracle_test.py",
    "tests/redstone_fluid_spec_gate_test.py",
    "tests/combat_survival_spec_gate_test.py",
    "tests/spawning_village_spec_gate_test.py",
)


def gate_environment():
    """The environment a gate runs in: `APPIMAGE` stripped.

    A launcher-backed checkout exports `APPIMAGE` pointing at the launcher, and
    CPython then reports that path as `sys.executable`. Every gate that spawns
    `sys.executable` (most of them run one audit script or reuse the module) runs
    the launcher instead of the interpreter and fails on a node stack trace, so
    the run reports a red that says nothing about the tree. `tools/cargo_memsafe.sh`
    and `tools/prepare_vanilla_1211.py` strip the same variable for the same
    reason.
    """
    env = dict(os.environ)
    env.pop("APPIMAGE", None)
    return env


def run(command):
    start = time.perf_counter()
    try:
        result = subprocess.run([PYTHON, *command.split()], cwd=ROOT, env=gate_environment(),
                                text=True, capture_output=True, check=False)
        return command, result.returncode, time.perf_counter() - start, result.stdout, result.stderr
    except OSError as exc:
        return command, 1, time.perf_counter() - start, "", str(exc)


def main():
    gates = list(GATES)
    if (ROOT / "tests/live_playability_e2e_test.py").is_file():
        gates.append("tests/live_playability_e2e_test.py")
    start = time.perf_counter()
    with concurrent.futures.ThreadPoolExecutor(max_workers=min(8, os.cpu_count() or 4)) as pool:
        results = sorted(pool.map(run, gates), key=lambda entry: entry[0])
    print("STATUS   MS  GATE", flush=True)
    for command, status, elapsed, _, _ in results:
        print(f"{'PASS' if status == 0 else 'FAIL':6} {elapsed * 1000:6.0f}  python3 {command}", flush=True)
    failures = [item for item in results if item[1]]
    for command, status, _, stdout, stderr in failures:
        print(f"\n--- python3 {command} (exit {status}) stdout ---\n{stdout}", flush=True)
        print(f"--- python3 {command} stderr ---\n{stderr}", file=sys.stderr, flush=True)
    print(f"{len(results) - len(failures)}/{len(results)} passed in {time.perf_counter() - start:.2f}s", flush=True)
    return 1 if failures else 0


if __name__ == "__main__":
    raise SystemExit(main())
