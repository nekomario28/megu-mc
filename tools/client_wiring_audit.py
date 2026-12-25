#!/usr/bin/env python3
"""Generic structural wiring and persistence invariant gate for Megu client crates.

Catches whole classes of silent client regressions without manual audits:
  1. `settings_persistence_symmetry`:
     Every user-persisted field of `VisualStyleSettings` (or `VisualSettings`),
     `QolSettings`, and `UiSettings` (`client-ui/src/state.rs`) must be mirrored
     in BOTH `apply_client_settings_to_ui` AND `ui_to_client_settings`
     (`client-gpu/src/window.rs`) AND backed by `ClientSettings`
     (`client-app/src/settings.rs`). Also forbids overwriting
     `persisted_settings` with `import_vanilla_options_txt(...)` (must merge
     with `apply_vanilla_options_txt`).
  2. `vanilla_options_live_wiring_ratchet`:
     Every `VanillaOptions` field (`client-ui/src/vanilla_options.rs`) exposed
     in `client-ui/src/layout.rs` is checked for non-test runtime reads across
     `client-gpu/src/`, `client-app/src/`, and `client-ui/src/` (excluding
     serialization/layout definitions). Enforces a strict ratchet ceiling on
     unwired exposed options (default: 15).
  3. `player_skin_and_model_propagation`:
     - `set_arm_model(` must have a non-test caller in `client-gpu/src/`.
     - `entity_rig_pose` (`client-gpu/src/window.rs`) must not derive
       `slim_arms` solely from `default_skin_for_uuid` without consulting
       `player_skins`.
     - `sync_local_player_render` (`client-gpu/src/live_session.rs`) must not
       hardcode `last_animation: None` unconditionally.
     - `MenuScreenKind::Inventory` must wire the paper-doll preview
       (`inventory_paper_doll_rect`).
"""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import re
import sys

DEFAULT_ROOT = Path(__file__).resolve().parents[1]
DEFAULT_VANILLA_UNWIRED_RATCHET = 0

# Explicitly non-persisted fields (nested containers whose leaf fields are
# checked separately, runtime-only UI mirrors, or legacy aliases).
NON_PERSISTED_FIELDS: dict[str, set[str]] = {
    "VisualStyleSettings": {"external_shader_pack_name"},
    "VisualSettings": {"external_shader_pack_name"},
    "QolSettings": {"blocked_chat_senders"},
    "UiSettings": {
        "video",
        "keys",
        "audio",
        "shader_quick",
        "qol",
        "fair_play",
        "visual",
        "vanilla",
        "language",
    },
}

# Known name mappings between client-ui fields and ClientSettings (or its
# nested persisted structs in client-app/src/settings.rs).
CLIENT_SETTINGS_ALIASES: dict[str, tuple[str, ...]] = {
    "fov_deg": ("fov", "fov_deg"),
    "qol_looking_at_hud": ("builtin_looking_at_hud", "qol_looking_at_hud"),
    "qol_inventory_sort": ("builtin_inventory_sort", "qol_inventory_sort"),
    "compact_debug_hud": ("compact_debug_hud_enabled", "compact_debug_hud"),
    "preset": ("visual_style_preset", "visual_preset", "preset"),
    "zoom_divisor_tenths": ("zoom_divisor", "zoom_divisor_tenths"),
    "locale_code": ("locale", "locale_code"),
}


def strip_comments_preserve_lines(source: str) -> str:
    """Strip Rust // and /* */ comments in one left-to-right pass while preserving lines."""
    token_re = re.compile(r'"(?:\\.|[^"\\])*"|//[^\n]*|/\*.*?\*/', flags=re.S)

    def _replace(match: re.Match[str]) -> str:
        tok = match.group(0)
        if tok.startswith('"'):
            return tok
        return "\n" * tok.count("\n")

    return token_re.sub(_replace, source)


def _find_matching_brace(source: str, open_pos: int) -> int:
    """Find index just past the `}` matching `source[open_pos] == '{'`, skipping strings/chars."""
    n = len(source)
    depth = 0
    k = open_pos
    while k < n:
        ch = source[k]
        if ch == '"':
            k += 1
            while k < n:
                if source[k] == "\\":
                    k += 2
                    continue
                if source[k] == '"':
                    k += 1
                    break
                k += 1
            continue
        if ch == "'" and k + 2 < n:
            if source[k + 1] == "\\" and k + 3 < n and source[k + 3] == "'":
                k += 4
                continue
            if source[k + 2] == "'":
                k += 3
                continue
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                return k + 1
        k += 1
    return n


def strip_cfg_test_preserve_lines(source: str) -> str:
    """Blank out `#[cfg(test)]` items/modules/fields while preserving line numbers."""
    out: list[str] = []
    i = 0
    n = len(source)
    while i < n:
        match = re.search(r"#\[cfg\(test\)\]", source[i:])
        if not match:
            out.append(source[i:])
            break
        start = i + match.start()
        out.append(source[i:start])
        j = i + match.end()
        # Skip whitespace and any chained `#[...]` attributes.
        while j < n:
            while j < n and source[j].isspace():
                j += 1
            if source[j : j + 2] == "#[":
                b = 0
                while j < n:
                    if source[j] == "[":
                        b += 1
                    elif source[j] == "]":
                        b -= 1
                        if b == 0:
                            j += 1
                            break
                    j += 1
                continue
            break
        # Find the item terminator: `{...}` block, `;`, or `,` (for struct fields).
        k = j
        paren = 0
        bracket = 0
        end_pos = n
        while k < n:
            ch = source[k]
            if ch == '"':
                k += 1
                while k < n:
                    if source[k] == "\\":
                        k += 2
                        continue
                    if source[k] == '"':
                        k += 1
                        break
                    k += 1
                continue
            if ch == "(":
                paren += 1
            elif ch == ")":
                paren = max(0, paren - 1)
            elif ch == "[":
                bracket += 1
            elif ch == "]":
                bracket = max(0, bracket - 1)
            elif paren == 0 and bracket == 0:
                if ch == "{":
                    end_pos = _find_matching_brace(source, k)
                    break
                if ch == ";":
                    end_pos = k + 1
                    break
                if ch == "," and not re.match(r"^(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:unsafe\s+)?(?:fn|mod|impl|struct|enum|trait|const|static|type|use)\b", source[j:]):
                    end_pos = k + 1
                    break
            k += 1
        chunk = source[start:end_pos]
        out.append("\n" * chunk.count("\n"))
        i = end_pos
    return "".join(out)

def clean_non_test(source: str) -> str:
    return strip_cfg_test_preserve_lines(strip_comments_preserve_lines(source))


def line_number_at(text: str, offset: int) -> int:
    return text.count("\n", 0, offset) + 1


def parse_struct_fields(source: str, struct_name: str) -> tuple[int | None, list[tuple[str, int]]]:
    """Return `(struct_line, [(field_name, line_no), ...])` for a Rust pub struct."""
    cleaned = strip_comments_preserve_lines(source)
    match = re.search(rf"\bpub\s+struct\s+{re.escape(struct_name)}\s*\{{", cleaned)
    if not match:
        return None, []
    struct_line = line_number_at(cleaned, match.start())
    start = match.end()
    depth = 1
    k = start
    while k < len(cleaned) and depth > 0:
        if cleaned[k] == "{":
            depth += 1
        elif cleaned[k] == "}":
            depth -= 1
        k += 1
    body = cleaned[start : k - 1]
    body_start_line = line_number_at(cleaned, start)
    fields: list[tuple[str, int]] = []
    for rel_idx, raw_line in enumerate(body.splitlines()):
        fm = re.match(r"^\s*pub(?:\([^)]*\))?\s+([A-Za-z_][A-Za-z0-9_]*)\s*:", raw_line)
        if fm:
            fields.append((fm.group(1), body_start_line + rel_idx))
    return struct_line, fields


def extract_function(source: str, fn_name: str) -> tuple[int | None, str]:
    """Return `(fn_start_line, fn_body_text)` for a named Rust function."""
    cleaned = clean_non_test(source)
    match = re.search(rf"\bfn\s+{re.escape(fn_name)}\s*(?:<[^>]*>)?\s*\(", cleaned)
    if not match:
        return None, ""
    start_line = line_number_at(cleaned, match.start())
    brace = cleaned.find("{", match.end())
    if brace < 0:
        return start_line, ""
    depth = 0
    for k in range(brace, len(cleaned)):
        if cleaned[k] == "{":
            depth += 1
        elif cleaned[k] == "}":
            depth -= 1
            if depth == 0:
                return start_line, cleaned[brace : k + 1]
    return start_line, ""


def collect_all_client_settings_fields(settings_source: str) -> set[str]:
    """Collect field names from `ClientSettings` and its nested persisted structs."""
    cleaned = clean_non_test(settings_source)
    fields: set[str] = set()
    for m in re.finditer(r"\bpub\s+struct\s+([A-Za-z_][A-Za-z0-9_]*Settings)\s*\{", cleaned):
        _, struct_fields = parse_struct_fields(cleaned, m.group(1))
        for fname, _ in struct_fields:
            fields.add(fname)
    return fields


def check_settings_persistence_symmetry(root: Path) -> dict:
    violations: list[dict] = []
    state_rel = "client-ui/src/state.rs"
    window_rel = "client-gpu/src/window.rs"
    settings_rel = "client-app/src/settings.rs"

    state_path = root / state_rel
    window_path = root / window_rel
    settings_path = root / settings_rel

    for rel, path in ((state_rel, state_path), (window_rel, window_path), (settings_rel, settings_path)):
        if not path.is_file():
            violations.append(
                {
                    "invariant": "settings_persistence_symmetry",
                    "location": f"{rel}:1",
                    "message": f"required file missing: {rel}",
                }
            )
    if violations:
        return {"name": "settings_persistence_symmetry", "ok": False, "violations": violations}

    from rust_module_files import read_rust_module_text

    state_src = read_rust_module_text(state_path)
    window_src = read_rust_module_text(window_path)
    settings_src = settings_path.read_text(encoding="utf-8")

    apply_line, apply_body = extract_function(window_src, "apply_client_settings_to_ui")
    ui_to_line, ui_to_body = extract_function(window_src, "ui_to_client_settings")
    if not apply_body:
        violations.append(
            {
                "invariant": "settings_persistence_symmetry",
                "location": f"{window_rel}:1",
                "message": "missing fn apply_client_settings_to_ui",
            }
        )
    if not ui_to_body:
        violations.append(
            {
                "invariant": "settings_persistence_symmetry",
                "location": f"{window_rel}:1",
                "message": "missing fn ui_to_client_settings",
            }
        )

    client_fields = collect_all_client_settings_fields(settings_src)
    if not client_fields:
        violations.append(
            {
                "invariant": "settings_persistence_symmetry",
                "location": f"{settings_rel}:1",
                "message": "missing pub struct ClientSettings",
            }
        )

    # Support either `VisualStyleSettings` (current) or `VisualSettings`.
    visual_line, visual_fields = parse_struct_fields(state_src, "VisualStyleSettings")
    visual_name = "VisualStyleSettings"
    if visual_line is None:
        visual_line, visual_fields = parse_struct_fields(state_src, "VisualSettings")
        visual_name = "VisualSettings"

    targets = [
        (visual_name, visual_line, visual_fields),
        ("QolSettings", *parse_struct_fields(state_src, "QolSettings")),
        ("UiSettings", *parse_struct_fields(state_src, "UiSettings")),
    ]
    checked_fields = 0
    for struct_name, struct_line, fields in targets:
        if struct_line is None:
            violations.append(
                {
                    "invariant": "settings_persistence_symmetry",
                    "location": f"{state_rel}:1",
                    "message": f"missing struct {struct_name}",
                }
            )
            continue
        exempt = NON_PERSISTED_FIELDS.get(struct_name, set())
        for field_name, field_line in fields:
            if field_name in exempt:
                continue
            checked_fields += 1
            missing: list[str] = []
            field_pat = re.compile(rf"\b{re.escape(field_name)}\b")
            if apply_body and not field_pat.search(apply_body):
                missing.append(f"apply_client_settings_to_ui ({window_rel}:{apply_line})")
            if ui_to_body and not field_pat.search(ui_to_body):
                missing.append(f"ui_to_client_settings ({window_rel}:{ui_to_line})")
            candidates = CLIENT_SETTINGS_ALIASES.get(field_name, (field_name,))
            if not any(c in client_fields for c in candidates):
                missing.append(f"ClientSettings ({settings_rel})")
            if missing:
                violations.append(
                    {
                        "invariant": "settings_persistence_symmetry",
                        "location": f"{state_rel}:{field_line}",
                        "message": f"{struct_name}.{field_name} missing persistence in: {', '.join(missing)}",
                    }
                )

    # Forbid assigning `import_vanilla_options_txt(...)` over `persisted_settings`.
    window_clean = clean_non_test(window_src)
    for match in re.finditer(
        r"\bpersisted_settings\s*=\s*[^;]*\bimport_vanilla_options_txt\s*\(",
        window_clean,
        flags=re.S,
    ):
        line_no = line_number_at(window_clean, match.start())
        violations.append(
            {
                "invariant": "settings_persistence_symmetry",
                "location": f"{window_rel}:{line_no}",
                "message": (
                    "persisted_settings must merge via apply_vanilla_options_txt, "
                    "not be overwritten by import_vanilla_options_txt"
                ),
            }
        )

    return {
        "name": "settings_persistence_symmetry",
        "ok": not violations,
        "checked_fields": checked_fields,
        "violations": violations,
    }


def check_vanilla_options_live_wiring_ratchet(root: Path, ratchet: int) -> dict:
    violations: list[dict] = []
    vo_rel = "client-ui/src/vanilla_options.rs"
    layout_rel = "client-ui/src/layout.rs"
    vo_path = root / vo_rel
    layout_path = root / layout_rel

    for rel, path in ((vo_rel, vo_path), (layout_rel, layout_path)):
        if not path.is_file():
            violations.append(
                {
                    "invariant": "vanilla_options_live_wiring_ratchet",
                    "location": f"{rel}:1",
                    "message": f"required file missing: {rel}",
                }
            )
    if violations:
        return {
            "name": "vanilla_options_live_wiring_ratchet",
            "ok": False,
            "ratchet": ratchet,
            "violations": violations,
        }

    vo_src = vo_path.read_text(encoding="utf-8")
    vo_line, vo_fields = parse_struct_fields(vo_src, "VanillaOptions")
    if vo_line is None:
        violations.append(
            {
                "invariant": "vanilla_options_live_wiring_ratchet",
                "location": f"{vo_rel}:1",
                "message": "missing pub struct VanillaOptions",
            }
        )
        return {
            "name": "vanilla_options_live_wiring_ratchet",
            "ok": False,
            "ratchet": ratchet,
            "violations": violations,
        }

    from rust_module_files import is_in_rust_module, read_rust_module_text

    layout_clean = clean_non_test(read_rust_module_text(layout_path))
    exposed = [
        (fname, fline)
        for fname, fline in vo_fields
        if re.search(rf"\b{re.escape(fname)}\b", layout_clean)
    ]

    excluded_rels = {
        "client-ui/src/vanilla_options.rs",
        "client-ui/src/layout.rs",
        "client-ui/src/state.rs",
    }
    runtime_sources: list[tuple[str, str]] = []
    for crate_src in ("client-gpu/src", "client-app/src", "client-ui/src"):
        crate_dir = root / crate_src
        if not crate_dir.is_dir():
            continue
        for rs_file in sorted(crate_dir.rglob("*.rs")):
            rel = rs_file.relative_to(root).as_posix()
            if any(is_in_rust_module(rel, ex) for ex in excluded_rels):
                continue
            runtime_sources.append((rel, clean_non_test(rs_file.read_text(encoding="utf-8"))))

    wired: list[str] = []
    unwired: list[tuple[str, int]] = []
    for fname, fline in exposed:
        pat = re.compile(rf"\.{re.escape(fname)}\b")
        if any(pat.search(src) for _, src in runtime_sources):
            wired.append(fname)
        else:
            unwired.append((fname, fline))

    if len(unwired) > ratchet:
        for fname, fline in unwired:
            violations.append(
                {
                    "invariant": "vanilla_options_live_wiring_ratchet",
                    "location": f"{vo_rel}:{fline}",
                    "message": (
                        f"unwired exposed VanillaOptions.{fname} "
                        f"(unwired={len(unwired)} exceeds ratchet={ratchet})"
                    ),
                }
            )

    return {
        "name": "vanilla_options_live_wiring_ratchet",
        "ok": not violations,
        "total_fields": len(vo_fields),
        "exposed_in_layout": len(exposed),
        "wired_count": len(wired),
        "unwired_count": len(unwired),
        "ratchet": ratchet,
        "unwired_fields": [fname for fname, _ in unwired],
        "violations": violations,
    }


def check_player_skin_and_model_propagation(root: Path) -> dict:
    violations: list[dict] = []
    gpu_dir = root / "client-gpu/src"
    window_rel = "client-gpu/src/window.rs"
    live_rel = "client-gpu/src/live_session.rs"
    viewmodel_rel = "client-gpu/src/viewmodel_pass.rs"
    container_rel = "client-ui/src/container_screen.rs"

    # 3a. `set_arm_model(` must be called in non-test code under client-gpu/src/.
    arm_callers: list[str] = []
    arm_def_loc = f"{viewmodel_rel}:1"
    if gpu_dir.is_dir():
        for rs_file in sorted(gpu_dir.rglob("*.rs")):
            rel = rs_file.relative_to(root).as_posix()
            cleaned = clean_non_test(rs_file.read_text(encoding="utf-8"))
            for m in re.finditer(r"\bset_arm_model\s*\(", cleaned):
                prefix = cleaned[max(0, m.start() - 16) : m.start()]
                if re.search(r"\bfn\s+$", prefix):
                    arm_def_loc = f"{rel}:{line_number_at(cleaned, m.start())}"
                else:
                    arm_callers.append(f"{rel}:{line_number_at(cleaned, m.start())}")
    if not arm_callers:
        violations.append(
            {
                "invariant": "player_skin_and_model_propagation",
                "location": arm_def_loc,
                "message": "set_arm_model( has zero non-test callers in client-gpu/src/ (ArmModel stays hardcoded)",
            }
        )

    # 3b. `entity_rig_pose` must not overwrite `slim_arms` solely from `default_skin_for_uuid`.
    from rust_module_files import read_rust_module_text

    window_path = root / window_rel
    if window_path.is_file():
        window_src = read_rust_module_text(window_path)
        rig_line, rig_body = extract_function(window_src, "entity_rig_pose_with_skins")
        if not rig_body:
            rig_line, rig_body = extract_function(window_src, "entity_rig_pose")
        if not rig_body:
            violations.append(
                {
                    "invariant": "player_skin_and_model_propagation",
                    "location": f"{window_rel}:1",
                    "message": "missing fn entity_rig_pose",
                }
            )
        else:
            slim_match = re.search(r"slim_arms\s*=\s*[^;]+;", rig_body, flags=re.S)
            if slim_match:
                stmt = slim_match.group(0)
                if "default_skin_for_uuid" in stmt and "player_skins" not in rig_body:
                    err_line = (rig_line or 1) + rig_body[: slim_match.start()].count("\n")
                    violations.append(
                        {
                            "invariant": "player_skin_and_model_propagation",
                            "location": f"{window_rel}:{err_line}",
                            "message": (
                                "entity_rig_pose derives slim_arms solely from default_skin_for_uuid "
                                "without consulting player_skins"
                            ),
                        }
                    )
    else:
        violations.append(
            {
                "invariant": "player_skin_and_model_propagation",
                "location": f"{window_rel}:1",
                "message": f"required file missing: {window_rel}",
            }
        )

    # 3c. `sync_local_player_render` must not hardcode `last_animation: None`.
    live_path = root / live_rel
    if live_path.is_file():
        live_src = read_rust_module_text(live_path)
        sync_line, sync_body = extract_function(live_src, "sync_local_player_render")
        if not sync_body:
            violations.append(
                {
                    "invariant": "player_skin_and_model_propagation",
                    "location": f"{live_rel}:1",
                    "message": "missing fn sync_local_player_render",
                }
            )
        else:
            anim_match = re.search(r"\blast_animation\s*:\s*None\b", sync_body)
            if anim_match:
                err_line = (sync_line or 1) + sync_body[: anim_match.start()].count("\n")
                violations.append(
                    {
                        "invariant": "player_skin_and_model_propagation",
                        "location": f"{live_rel}:{err_line}",
                        "message": "sync_local_player_render hardcodes last_animation: None",
                    }
                )
    else:
        violations.append(
            {
                "invariant": "player_skin_and_model_propagation",
                "location": f"{live_rel}:1",
                "message": f"required file missing: {live_rel}",
            }
        )

    # 3d. `MenuScreenKind::Inventory` wires the paper-doll preview (`inventory_paper_doll_rect`).
    paper_doll_calls: list[str] = []
    inventory_anchor = f"{container_rel}:1"
    for crate_src in ("client-ui/src", "client-gpu/src"):
        crate_dir = root / crate_src
        if not crate_dir.is_dir():
            continue
        for rs_file in sorted(crate_dir.rglob("*.rs")):
            rel = rs_file.relative_to(root).as_posix()
            cleaned = clean_non_test(rs_file.read_text(encoding="utf-8"))
            if rel == container_rel:
                inv_m = re.search(r"MenuScreenKind::Inventory", cleaned)
                if inv_m:
                    inventory_anchor = f"{rel}:{line_number_at(cleaned, inv_m.start())}"
            for m in re.finditer(r"\binventory_paper_doll_rect\s*\(", cleaned):
                prefix = cleaned[max(0, m.start() - 16) : m.start()]
                if not re.search(r"\bfn\s+$", prefix):
                    paper_doll_calls.append(f"{rel}:{line_number_at(cleaned, m.start())}")
    if not paper_doll_calls:
        violations.append(
            {
                "invariant": "player_skin_and_model_propagation",
                "location": inventory_anchor,
                "message": "MenuScreenKind::Inventory does not wire inventory_paper_doll_rect",
            }
        )

    return {
        "name": "player_skin_and_model_propagation",
        "ok": not violations,
        "set_arm_model_callers": arm_callers,
        "paper_doll_callers": paper_doll_calls,
        "violations": violations,
    }


def run_audit(root: Path, ratchet: int = DEFAULT_VANILLA_UNWIRED_RATCHET) -> dict:
    checks = [
        check_settings_persistence_symmetry(root),
        check_vanilla_options_live_wiring_ratchet(root, ratchet),
        check_player_skin_and_model_propagation(root),
    ]
    return {
        "root": str(root),
        "ok": all(c["ok"] for c in checks),
        "checks": checks,
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=DEFAULT_ROOT, help="Repository root to audit")
    parser.add_argument("--json", action="store_true", help="Emit structured JSON report")
    parser.add_argument(
        "--vanilla-unwired-ratchet",
        type=int,
        default=DEFAULT_VANILLA_UNWIRED_RATCHET,
        help="Maximum allowed unwired exposed VanillaOptions fields",
    )
    args = parser.parse_args(argv)

    report = run_audit(args.root.resolve(), ratchet=args.vanilla_unwired_ratchet)
    if args.json:
        print(json.dumps(report, indent=2, sort_keys=True))
    else:
        for chk in report["checks"]:
            status = "PASS" if chk["ok"] else "FAIL"
            print(f"[{status}] {chk['name']}")
            for v in chk["violations"]:
                print(f"  {v['location']}: {v['invariant']}: {v['message']}")
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
