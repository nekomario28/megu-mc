#!/usr/bin/env python3
"""Zero-quota Vanilla 1.21.1 Game-Feel, Physics, Camera, Input & Anticheat X-ray.

Directly parses decompiled Vanilla 1.21.1 Java sources
(`/data/mcaudit/vanilla-1.21.1-src/net/minecraft/...`) and diffs numerical
physics constants, movement formulas, mouse sensitivity curve, FOV transitions,
view bobbing, arm swing, input cooldowns (`rightClickDelay`, `destroyDelay`,
`missTime`, `noJumpDelay`, `sprintWindow`), reach distances, pose dimensions,
and client-prediction vs server-anticheat (`server-net/src/anticheat.rs`)
movement envelopes.

Usage:
  python3 tools/feel_parity_xray.py
  python3 tools/feel_parity_xray.py --strict
  python3 tools/feel_parity_xray.py --json
"""
from __future__ import annotations

import argparse
import json
import math
import pathlib
import re
import sys
from dataclasses import dataclass, asdict
from typing import Any

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
VANILLA_SRC = pathlib.Path("/data/mcaudit/vanilla-1.21.1-src")


@dataclass
class Finding:
    category: str
    area: str
    field: str
    vanilla: Any
    megu: Any
    location: str
    severity: str = "ERROR"
    note: str = ""


def _read_vanilla(rel: str) -> str:
    p = VANILLA_SRC / rel
    if not p.is_file():
        raise FileNotFoundError(f"Vanilla 1.21.1 source missing: {p}")
    return p.read_text(encoding="utf-8", errors="replace")


def _read_megu(rel: str) -> str:
    return (REPO_ROOT / rel).read_text(encoding="utf-8", errors="replace")


def _find_line(text: str, pattern: str) -> int:
    for idx, line in enumerate(text.splitlines(), 1):
        if re.search(pattern, line):
            return idx
    return 1


def _extract_rust_num(text: str, const_name: str) -> float | None:
    m = re.search(
        rf"(?:pub(?:\([^)]*\))?\s+)?const\s+{const_name}\s*:\s*(?:f32|f64|i32|u32|u8|usize)\s*=\s*([^;]+);",
        text,
    )
    if not m:
        return None
    raw = m.group(1).strip().replace("_", "")
    # Allow simple rational expressions like `6.0 / 7.0`
    if re.fullmatch(r"-?\d+(?:\.\d+)?(?:e[+-]?\d+)?", raw, re.I):
        return float(raw)
    m_div = re.fullmatch(r"(-?\d+(?:\.\d+)?)\s*/\s*(\d+(?:\.\d+)?)", raw)
    if m_div:
        return float(m_div.group(1)) / float(m_div.group(2))
    return None


def _approx_eq(a: float | None, b: float | None, tol: float = 1e-5) -> bool:
    if a is None or b is None:
        return False
    return abs(a - b) <= tol


def _extract_java_num(text: str, pattern: str, group: int = 1) -> float | None:
    m = re.search(pattern, text, re.S)
    if not m:
        return None
    raw = m.group(group).strip().rstrip("fFdDlL")
    try:
        return float(raw)
    except ValueError:
        return None


def run_xray() -> dict[str, Any]:
    findings: list[Finding] = []
    checks_total = 0

    # Vanilla Java sources
    living_java = _read_vanilla("net/minecraft/world/entity/LivingEntity.java")
    player_java = _read_vanilla("net/minecraft/world/entity/player/Player.java")
    local_java = _read_vanilla("net/minecraft/client/player/LocalPlayer.java")
    entity_java = _read_vanilla("net/minecraft/world/entity/Entity.java")
    mouse_java = _read_vanilla("net/minecraft/client/MouseHandler.java")
    mc_java = _read_vanilla("net/minecraft/client/Minecraft.java")
    gr_java = _read_vanilla("net/minecraft/client/renderer/GameRenderer.java")
    acp_java = _read_vanilla("net/minecraft/client/player/AbstractClientPlayer.java")
    mpgm_java = _read_vanilla("net/minecraft/client/multiplayer/MultiPlayerGameMode.java")
    abil_java = _read_vanilla("net/minecraft/world/entity/player/Abilities.java")
    attr_java = _read_vanilla("net/minecraft/world/entity/ai/attributes/Attributes.java")
    blocks_java = _read_vanilla("net/minecraft/world/level/block/Blocks.java")

    # Megu Rust sources
    pp_rel = "client-kernel/src/player_physics.rs"
    gp_rel = "client-gpu/src/live_session/physics.rs"
    cam_rel = "client-gpu/src/window/camera.rs"
    inp_rel = "client-gpu/src/window/input.rs"
    frm_rel = "client-gpu/src/window/frame.rs"
    pose_rel = "core/src/pose_ray.rs"
    attr_rel = "core/src/attributes.rs"
    wld_rel = "client-app/src/world.rs"
    gpulib_rel = "client-gpu/src/lib.rs"
    ac_rel = "server-net/src/anticheat.rs"

    pp_text = _read_megu(pp_rel)
    gp_text = _read_megu(gp_rel)
    cam_text = _read_megu(cam_rel)
    inp_text = _read_megu(inp_rel)
    frm_text = _read_megu(frm_rel)
    pose_text = _read_megu(pose_rel)
    attr_text = _read_megu(attr_rel)
    wld_text = _read_megu(wld_rel)
    gpulib_text = _read_megu(gpulib_rel)
    ac_text = _read_megu(ac_rel)

    def check_num(cat: str, area: str, field: str, v_val: float | None, m_val: float | None, loc: str, tol: float = 1e-5, note: str = "") -> None:
        nonlocal checks_total
        checks_total += 1
        if v_val is None:
            findings.append(Finding(cat, area, field, "PARSE_FAIL", m_val, loc, severity="WARN", note="vanilla parser miss"))
            return
        if not _approx_eq(v_val, m_val, tol=tol):
            findings.append(Finding(cat, area, field, v_val, m_val, loc, note=note))

    # ------------------------------------------------------------------
    # Cat 1: Core Movement, Gravity, Drag, Friction & Pose Constants
    # ------------------------------------------------------------------
    v_gravity = _extract_java_num(attr_java, r'GRAVITY\s*=.*?RangedAttribute\("attribute\.name\.generic\.gravity",\s*([\d.]+),')
    v_jump = _extract_java_num(attr_java, r'JUMP_STRENGTH\s*=.*?RangedAttribute\("attribute\.name\.generic\.jump_strength",\s*([\d.]+(?:f|F)?),')
    if v_jump is None:
        v_jump = _extract_java_num(attr_java, r'JUMP_STRENGTH\s*=.*?new RangedAttribute\([^,]+,\s*([\d.]+)')
    v_step = _extract_java_num(attr_java, r'STEP_HEIGHT\s*=.*?RangedAttribute\("attribute\.name\.generic\.step_height",\s*([\d.]+),')
    v_sneak = _extract_java_num(attr_java, r'SNEAKING_SPEED\s*=.*?RangedAttribute\("attribute\.name\.player\.sneaking_speed",\s*([\d.]+),')
    v_block_reach = _extract_java_num(attr_java, r'BLOCK_INTERACTION_RANGE\s*=.*?RangedAttribute\("attribute\.name\.player\.block_interaction_range",\s*([\d.]+),')
    v_entity_reach = _extract_java_num(attr_java, r'ENTITY_INTERACTION_RANGE\s*=.*?RangedAttribute\("attribute\.name\.player\.entity_interaction_range",\s*([\d.]+),')
    v_attack_speed = _extract_java_num(attr_java, r'ATTACK_SPEED\s*=.*?RangedAttribute\("attribute\.name\.generic\.attack_speed",\s*([\d.]+),')

    v_slow_fall = _extract_java_num(living_java, r"MobEffects\.SLOW_FALLING\).*?Math\.min\([^,]+,\s*([\d.]+)\)")
    v_vert_drag = _extract_java_num(living_java, r"(0\.98f|0\.98F)")
    if v_vert_drag is None:
        v_vert_drag = _extract_java_num(living_java, r"\*\s*(0\.98)\b")
    v_ground_drag = _extract_java_num(living_java, r"\*\s*(0\.91f|0\.91F)")
    v_fric_coeff = _extract_java_num(living_java, r"(0\.21600002f|0\.21600002F)")
    v_climb_vel = _extract_java_num(living_java, r"onClimbable\(\).*?new Vec3\([^,]+,\s*(0\.2),")
    v_water_slow = _extract_java_num(living_java, r"protected float getWaterSlowDown\(\)\s*\{\s*return\s*([\d.]+f);")
    v_water_sprint = _extract_java_num(living_java, r"isSprinting\(\)\s*\?\s*(0\.9f)\s*:")
    v_dolphin = _extract_java_num(living_java, r"DOLPHINS_GRACE\)\)\s*\{\s*\$\$\d+\s*=\s*(0\.96f);")
    v_water_sneak = _extract_java_num(living_java, r"protected void goDownInWater\(\).*?add\(0\.0,\s*(-0\.04f),")
    v_fly_speed = _extract_java_num(abil_java, r"private float flyingSpeed\s*=\s*([\d.]+f);")
    v_fly_ret = _extract_java_num(player_java, r"abilities\.flying.*?multiply\(1\.0,\s*(0\.6),\s*1\.0\)")
    if v_fly_ret is None:
        v_fly_ret = _extract_java_num(player_java, r"(\b0\.6)\s*\)\s*;.*?fallDistance")
    if v_fly_ret is None:
        v_fly_ret = _extract_java_num(player_java, r"\*\s*(0\.6)\s*,")
    v_base_speed = _extract_java_num(player_java, r"Attributes\.MOVEMENT_SPEED,\s*(0\.1f|0\.1)")
    v_air_speed = _extract_java_num(player_java, r"getFlyingSpeed\(\).*?return\s*this\.isSprinting\(\)\s*\?\s*0\.025999999f\s*:\s*(0\.02f);")
    v_sprint_mod = _extract_java_num(living_java, r"SPEED_MODIFIER_SPRINTING\s*=\s*new AttributeModifier\([^,]+,\s*(0\.3f|0\.3),")
    v_sprint_jump_boost = _extract_java_num(living_java, r"isSprinting\(\)\)\s*\{\s*float \$\$\d+\s*=\s*this\.getYRot\(\).*?add\([^,]+,\s*0\.0,\s*Mth\.cos\([^)]+\)\s*\*\s*(0\.2)")
    v_vel_eps = _extract_java_num(living_java, r"Math\.abs\([^)]+\)\s*<\s*(0\.003)")
    v_no_jump_delay = _extract_java_num(living_java, r"this\.noJumpDelay\s*=\s*(\d+);")
    v_swing_dur = _extract_java_num(living_java, r"getCurrentSwingDuration\(\).*?return\s*(\d+);")

    # Block friction / speedFactor / jumpFactor
    v_ice_fric = _extract_java_num(blocks_java, r"ICE\s*=.*?\.friction\((0\.98f)\)")
    v_blue_ice_fric = _extract_java_num(blocks_java, r"BLUE_ICE\s*=.*?\.friction\((0\.989f)\)")
    v_slime_fric = _extract_java_num(blocks_java, r"SLIME_BLOCK\s*=.*?\.friction\((0\.8f)\)")
    v_soulsand_sf = _extract_java_num(blocks_java, r"SOUL_SAND\s*=.*?\.speedFactor\((0\.4f)\)")
    v_honey_jf = _extract_java_num(blocks_java, r"HONEY_BLOCK\s*=.*?\.jumpFactor\((0\.5f)\)")

    check_num("1_PHYSICS", "movement", "GRAVITY", v_gravity, _extract_rust_num(pp_text, "GRAVITY"), pp_rel)
    check_num("1_PHYSICS", "movement", "SLOW_FALLING_GRAVITY", v_slow_fall, _extract_rust_num(pp_text, "SLOW_FALLING_GRAVITY"), pp_rel)
    check_num("1_PHYSICS", "movement", "JUMP_VELOCITY", v_jump, _extract_rust_num(pp_text, "JUMP_VELOCITY"), pp_rel)
    check_num("1_PHYSICS", "movement", "STEP_HEIGHT", v_step, _extract_rust_num(pp_text, "STEP_HEIGHT"), pp_rel)
    check_num("1_PHYSICS", "movement", "VERTICAL_DRAG", v_vert_drag, _extract_rust_num(pp_text, "VERTICAL_DRAG"), pp_rel)
    check_num("1_PHYSICS", "movement", "GROUND_DRAG", v_ground_drag, _extract_rust_num(pp_text, "GROUND_DRAG"), pp_rel)
    check_num("1_PHYSICS", "movement", "FRICTION_SPEED_COEFFICIENT", v_fric_coeff, _extract_rust_num(pp_text, "FRICTION_SPEED_COEFFICIENT"), pp_rel)
    check_num("1_PHYSICS", "movement", "AIR_MOVE_SPEED", v_air_speed, _extract_rust_num(pp_text, "AIR_MOVE_SPEED"), pp_rel)
    check_num("1_PHYSICS", "movement", "BASE_MOVEMENT_SPEED", v_base_speed, _extract_rust_num(pp_text, "BASE_MOVEMENT_SPEED"), pp_rel)
    check_num("1_PHYSICS", "movement", "SNEAKING_SPEED", v_sneak, _extract_rust_num(pp_text, "SNEAKING_SPEED"), pp_rel)
    check_num("1_PHYSICS", "movement", "CLIMBABLE_VELOCITY", v_climb_vel, _extract_rust_num(pp_text, "CLIMBABLE_VELOCITY"), pp_rel)
    check_num("1_PHYSICS", "movement", "DEFAULT_FLYING_SPEED", v_fly_speed, _extract_rust_num(pp_text, "DEFAULT_FLYING_SPEED"), pp_rel)
    check_num("1_PHYSICS", "movement", "FLY_VERTICAL_RETENTION", v_fly_ret, _extract_rust_num(pp_text, "FLY_VERTICAL_RETENTION"), pp_rel)
    check_num("1_PHYSICS", "fluid", "WATER_SLOW_DOWN", v_water_slow, _extract_rust_num(pp_text, "WATER_SLOW_DOWN"), pp_rel)
    check_num("1_PHYSICS", "fluid", "WATER_SPRINT_SLOW_DOWN", v_water_sprint, _extract_rust_num(pp_text, "WATER_SPRINT_SLOW_DOWN"), pp_rel)
    check_num("1_PHYSICS", "fluid", "DOLPHINS_GRACE_SLOW_DOWN", v_dolphin, _extract_rust_num(pp_text, "DOLPHINS_GRACE_SLOW_DOWN"), pp_rel)
    check_num("1_PHYSICS", "fluid", "WATER_SNEAK_DESCENT", v_water_sneak, _extract_rust_num(pp_text, "WATER_SNEAK_DESCENT"), pp_rel)
    check_num("1_PHYSICS", "movement", "SPRINT_SPEED_MODIFIER", v_sprint_mod, _extract_rust_num(cam_text, "SPRINT_SPEED_RATIO_STEP"), cam_rel)

    # Check sprint jump horizontal boost (0.2), velocity zero-clamp (0.003), input 0.98f scale, and noJumpDelay (10)
    m_sjb = re.search(r"0\.2[^\d]*\*\s*(?:yaw|sin|cos)|(?:sin|cos)[^;]*\*\s*0\.2", pp_text)
    if not m_sjb:
        m_sjb = re.search(r"SPRINT_JUMP_BOOST.*?=\s*([\d.]+)", pp_text)
    checks_total += 1
    if v_sprint_jump_boost is not None and not m_sjb:
        findings.append(Finding("1_PHYSICS", "movement", "sprint_jump_boost_0.2", v_sprint_jump_boost, None, pp_rel))

    check_num("1_PHYSICS", "movement", "MIN_MOVEMENT_DISTANCE", v_vel_eps, _extract_rust_num(pp_text, "MIN_MOVEMENT_DISTANCE"), pp_rel)
    v_input_scale = _extract_java_num(living_java, r"this\.xxa\s*\*=\s*(0\.98f);")
    check_num("1_PHYSICS", "movement", "INPUT_IMPULSE_SCALE", v_input_scale, _extract_rust_num(pp_text, "INPUT_IMPULSE_SCALE"), pp_rel)

    # Vanilla LivingEntity.aiStep sets `noJumpDelay = 10` ticks when holding Space
    m_njd = _extract_java_num(pp_text, r"state\.jump_cooldown\s*=\s*(\d+);")
    check_num("1_PHYSICS", "movement", "noJumpDelay_ticks", v_no_jump_delay, m_njd, pp_rel)

    # Surface friction / speed / jump factors in player_physics.rs (scoped to each method)
    def _method_body(src: str, fn_name: str) -> str:
        m = re.search(rf"fn {fn_name}\(.*?\)\s*->[^{{]+\{{(.*?)\n    \}}", src, re.S)
        return m.group(1) if m else ""

    m_fric_body = _method_body(pp_text, "friction")
    m_sf_body = _method_body(pp_text, "speed_factor")
    m_jf_body = _method_body(pp_text, "jump_factor")
    m_ice = _extract_java_num(m_fric_body, r"Self::Ice\s*\|\s*Self::PackedIce\s*=>\s*([\d.]+)")
    m_bice = _extract_java_num(m_fric_body, r"Self::BlueIce\s*=>\s*([\d.]+)")
    m_slime = _extract_java_num(m_fric_body, r"Self::Slime\s*=>\s*([\d.]+)")
    m_soul = _extract_java_num(m_sf_body, r"Self::SoulSand\s*\|\s*Self::Honey\s*=>\s*([\d.]+)")
    m_honey_j = _extract_java_num(m_jf_body, r"Self::Honey\s*=>\s*([\d.]+)")
    check_num("1_PHYSICS", "surface", "ice_friction", v_ice_fric, m_ice, pp_rel)
    check_num("1_PHYSICS", "surface", "blue_ice_friction", v_blue_ice_fric, m_bice, pp_rel)
    check_num("1_PHYSICS", "surface", "slime_friction", v_slime_fric, m_slime, pp_rel)
    check_num("1_PHYSICS", "surface", "soulsand_honey_speed_factor", v_soulsand_sf, m_soul, pp_rel)
    check_num("1_PHYSICS", "surface", "honey_jump_factor", v_honey_jf, m_honey_j, pp_rel)

    # Pose dimensions (standing 0.6x1.8 eye 1.62, crouching 0.6x1.5 eye 1.27, swimming 0.6x0.6 eye 0.4)
    v_stand_w = _extract_java_num(player_java, r"STANDING_DIMENSIONS\s*=\s*EntityDimensions\.scalable\(([\d.]+f),")
    v_stand_h = _extract_java_num(player_java, r"STANDING_DIMENSIONS\s*=\s*EntityDimensions\.scalable\([\d.]+f,\s*([\d.]+f)\)")
    v_stand_e = _extract_java_num(player_java, r"STANDING_DIMENSIONS\s*=.*?withEyeHeight\(([\d.]+f)\)")
    v_crouch_h = _extract_java_num(player_java, r"Pose\.CROUCHING,\s*(?:\(Object\))?EntityDimensions\.scalable\([\d.]+f,\s*([\d.]+f)\)")
    v_crouch_e = _extract_java_num(player_java, r"Pose\.CROUCHING,\s*(?:\(Object\))?EntityDimensions\.scalable\([^)]+\)\.withEyeHeight\(([\d.]+f)\)")
    v_swim_h = _extract_java_num(player_java, r"Pose\.SWIMMING,\s*(?:\(Object\))?EntityDimensions\.scalable\([\d.]+f,\s*([\d.]+f)\)")
    v_swim_e = _extract_java_num(player_java, r"Pose\.SWIMMING,\s*(?:\(Object\))?EntityDimensions\.scalable\([^)]+\)\.withEyeHeight\(([\d.]+f)\)")

    def _pose_dims(pose_name: str) -> tuple[float | None, float | None, float | None]:
        m = re.search(rf"Self::{pose_name}[^{{=>]*=>\s*(?:\{{\s*)?PlayerPoseDimensions::new\(([\d.]+),\s*([\d.]+),\s*([\d.]+)\)", pose_text, re.S)
        if not m:
            return None, None, None
        return float(m.group(1)), float(m.group(2)), float(m.group(3))

    msw, msh, mse = _pose_dims("Standing")
    mcw, mch, mce = _pose_dims("Crouching")
    mww, mwh, mwe = _pose_dims("Swimming")
    check_num("1_PHYSICS", "pose_standing", "width", v_stand_w, msw, pose_rel)
    check_num("1_PHYSICS", "pose_standing", "height", v_stand_h, msh, pose_rel)
    check_num("1_PHYSICS", "pose_standing", "eye_height", v_stand_e, mse, pose_rel)
    check_num("1_PHYSICS", "pose_crouching", "height", v_crouch_h, mch, pose_rel)
    check_num("1_PHYSICS", "pose_crouching", "eye_height", v_crouch_e, mce, pose_rel)
    check_num("1_PHYSICS", "pose_swimming", "height", v_swim_h, mwh, pose_rel)
    check_num("1_PHYSICS", "pose_swimming", "eye_height", v_swim_e, mwe, pose_rel)

    # ------------------------------------------------------------------
    # Cat 2: Camera, Mouse Sensitivity Curve, FOV, View Bobbing, Arm Swing
    # ------------------------------------------------------------------
    # Mouse sensitivity: MouseHandler.turnPlayer -> d0 = sens * 0.6 + 0.2; d1 = d0^3; d2 = d1 * 8.0; Entity.turn -> * 0.15
    v_sens_mul = _extract_java_num(mouse_java, r"\*\s*(?:\(double\))?(0\.6f?)\s*\+")
    v_sens_add = _extract_java_num(mouse_java, r"\+\s*(?:\(double\))?(0\.2f?)")
    v_sens_scale = _extract_java_num(mouse_java, r"\*\s*(8\.0);")
    v_turn_scale = _extract_java_num(entity_java, r"public void turn\(double[^)]+\)\s*\{[^}]*\*\s*(0\.15f|0\.15)")
    # Verify Megu's `vanilla_mouse_deg_per_px` in client-gpu/src/lib.rs
    m_mouse_fn = re.search(r"pub fn vanilla_mouse_deg_per_px\(.*?\)\s*->\s*f32\s*\{(.*?)\n\}", gpulib_text, re.S)
    m_mouse_scale = _extract_rust_num(gpulib_text, "VANILLA_MOUSE_DEG_PER_PX_SCALE")
    checks_total += 1
    if v_sens_mul and v_sens_add and v_sens_scale and v_turn_scale and m_mouse_fn:
        v_coeff = v_sens_scale * v_turn_scale  # 1.2
        m_body = m_mouse_fn.group(1)
        scale_ok = _approx_eq(m_mouse_scale, v_coeff) or "1.2" in m_body
        has_curve = ("0.6" in m_body and "0.2" in m_body and "powi(3)" in m_body and scale_ok)
        if not has_curve:
            findings.append(Finding("2_CAMERA", "mouse", "sensitivity_cubic_curve", f"{v_coeff}*(0.6*s+0.2)^3", f"scale={m_mouse_scale} body={m_body.strip()[:60]}", gpulib_rel))
    else:
        findings.append(Finding("2_CAMERA", "mouse", "sensitivity_cubic_curve", "1.2*(0.6*s+0.2)^3", f"v=({v_sens_mul},{v_sens_add},{v_sens_scale},{v_turn_scale}) fn={bool(m_mouse_fn)}", gpulib_rel))

    # FOV modifiers
    v_fov_smooth = _extract_java_num(gr_java, r"this\.fov\s*\+=\s*\(\$\$\d+\s*-\s*this\.fov\)\s*\*\s*(0\.5f);")
    v_fov_min = _extract_java_num(gr_java, r"if\s*\(this\.fov\s*<\s*(0\.1f)\)")
    v_fov_max = _extract_java_num(gr_java, r"if\s*\(this\.fov\s*>\s*(1\.5f)\)")
    v_fov_fly = _extract_java_num(acp_java, r"getAbilities\(\)\.flying\)\s*\{\s*\$\$\d+\s*\*=\s*(1\.1f);")
    v_fov_bow_ticks = _extract_java_num(acp_java, r"Items\.BOW\).*?/\s*(20\.0f);")
    v_fov_bow_shrink = _extract_java_num(acp_java, r"\$\$\d+\s*\*=\s*1\.0f\s*-\s*\$\$\d+\s*\*\s*(0\.15f);")
    v_fov_spy = _extract_java_num(acp_java, r"isScoping\(\)\)\s*\{\s*return\s*(0\.1f);")
    v_fov_water = _extract_java_num(gr_java, r"Mth\.lerp\([^,]+,\s*1\.0,\s*(0\.8571428656578064|0\.85714287f|0\.85714287)\)")
    if v_fov_water is None and "FogType.LAVA" in gr_java and "FogType.WATER" in gr_java:
        v_fov_water = _extract_java_num(gr_java, r"FogType\.LAVA.*?Mth\.lerp\([^,]+,\s*1\.0,\s*([\d.]+)")

    check_num("2_CAMERA", "fov", "FOV_MODIFIER_SMOOTHING_STEP", v_fov_smooth, _extract_rust_num(cam_text, "FOV_MODIFIER_SMOOTHING_STEP"), cam_rel)
    check_num("2_CAMERA", "fov", "FOV_MODIFIER_MIN", v_fov_min, _extract_rust_num(cam_text, "FOV_MODIFIER_MIN"), cam_rel)
    check_num("2_CAMERA", "fov", "FOV_MODIFIER_MAX", v_fov_max, _extract_rust_num(cam_text, "FOV_MODIFIER_MAX"), cam_rel)
    check_num("2_CAMERA", "fov", "FLYING_FOV_BOOST", v_fov_fly, _extract_rust_num(cam_text, "FLYING_FOV_BOOST"), cam_rel)
    check_num("2_CAMERA", "fov", "BOW_FOV_DRAW_TICKS", v_fov_bow_ticks, _extract_rust_num(cam_text, "BOW_FOV_DRAW_TICKS"), cam_rel)
    check_num("2_CAMERA", "fov", "BOW_FOV_DRAW_SHRINK", v_fov_bow_shrink, _extract_rust_num(cam_text, "BOW_FOV_DRAW_SHRINK"), cam_rel)
    check_num("2_CAMERA", "fov", "SPYGLASS_FOV_MODIFIER", v_fov_spy, _extract_rust_num(cam_text, "SPYGLASS_FOV_MODIFIER"), cam_rel)
    check_num("2_CAMERA", "fov", "WATER_FOV_MODIFIER", v_fov_water, _extract_rust_num(cam_text, "WATER_FOV_MODIFIER"), cam_rel)

    # View bobbing & arm swing
    v_walk_scale = _extract_java_num(entity_java, r"this\.walkDist\s*\+=\s*\(float\)\$\$\d+\.horizontalDistance\(\)\s*\*\s*(0\.6f);")
    v_stride_max = _extract_java_num(player_java, r"Math\.min\((0\.1f),\s*\(float\)this\.getDeltaMovement\(\)\.horizontalDistance\(\)\)")
    v_stride_rate = _extract_java_num(player_java, r"this\.bob\s*\+=\s*\(\$\$\d+\s*-\s*this\.bob\)\s*\*\s*(0\.4f);")
    check_num("2_CAMERA", "view_bob", "WALK_DIST_SCALE", v_walk_scale, _extract_rust_num(gp_text, "WALK_DIST_SCALE"), gp_rel)
    check_num("2_CAMERA", "view_bob", "STRIDE_TARGET_MAX", v_stride_max, _extract_rust_num(gp_text, "STRIDE_TARGET_MAX"), gp_rel)
    check_num("2_CAMERA", "view_bob", "STRIDE_CHASE_RATE", v_stride_rate, _extract_rust_num(gp_text, "STRIDE_CHASE_RATE"), gp_rel)
    check_num("2_CAMERA", "arm_swing", "ARM_SWING_TICKS", v_swing_dur, _extract_rust_num(wld_text, "ARM_SWING_TICKS"), wld_rel)

    # GameRenderer.bobView exact coefficients & Camera.tick eye-height 0.5 smoothing
    checks_total += 2
    m_bob_fn = re.search(r"pub fn bob_view_offsets\(.*?\)\s*->\s*ViewBobOffsets\s*\{(.*?)\n\}", gp_text, re.S)
    if not (m_bob_fn and "0.5" in m_bob_fn.group(1) and "3.0" in m_bob_fn.group(1) and "0.2" in m_bob_fn.group(1) and "5.0" in m_bob_fn.group(1)):
        findings.append(Finding("2_CAMERA", "view_bob", "bobView_coefficients(0.5,3.0,0.2,5.0)", True, False, gp_rel))
    if not re.search(r"self\.eye_height\s*\+=\s*\(target_eye_height\s*-\s*self\.eye_height\)\s*\*\s*0\.5", gp_text):
        findings.append(Finding("2_CAMERA", "camera", "eye_height_0.5_smoothing", True, False, gp_rel))

    # Player.attack sprint-hit 0.6x horizontal slowdown + sprint clear
    checks_total += 1
    m_atk_fn = re.search(r"pub fn attack_entity\(.*?\)\s*\{(.*?)\n    \}", gp_text, re.S)
    if not (m_atk_fn and "0.6" in m_atk_fn.group(1) and "set_sprinting(false)" in m_atk_fn.group(1)):
        findings.append(Finding("3_INPUT", "combat", "sprint_hit_0.6x_slowdown", True, False, gp_rel))

    # ------------------------------------------------------------------
    # Cat 3: Input Cooldowns, Reach & Sprint Feel
    # ------------------------------------------------------------------
    v_rcd = _extract_java_num(mc_java, r"this\.rightClickDelay\s*=\s*(\d+);")
    v_miss = _extract_java_num(mc_java, r"this\.missTime\s*=\s*(10);")
    v_miss_scr = _extract_java_num(mc_java, r"this\.missTime\s*=\s*(10000);")
    v_dest = _extract_java_num(mpgm_java, r"this\.destroyDelay\s*=\s*(\d+);")
    v_sprint_win = _extract_java_num(local_java, r"sprintTriggerTime\s*=\s*(7);")
    v_min_food = _extract_java_num(local_java, r"getFoodLevel\(\)\s*>\s*(6)\.0f")

    check_num("3_INPUT", "cooldown", "RIGHT_CLICK_DELAY_TICKS", v_rcd, _extract_rust_num(cam_text, "RIGHT_CLICK_DELAY_TICKS"), cam_rel)
    m_miss = _extract_java_num(inp_text, r"self\.miss_time\s*=\s*(\d+);")
    check_num("3_INPUT", "cooldown", "miss_time_ticks", v_miss, m_miss, inp_rel)
    m_miss_scr = _extract_java_num(frm_text, r"self\.miss_time\s*=\s*(10_000|10000);")
    check_num("3_INPUT", "cooldown", "miss_time_screen_open", v_miss_scr, float(str(m_miss_scr).replace("_", "")) if m_miss_scr is not None else None, frm_rel)
    # destroyDelay: 5 ticks = 0.25s
    m_dest_secs = _extract_java_num(gp_text, r"self\.mining\.cooldown\s*=\s*([\d.]+);")
    check_num("3_INPUT", "cooldown", "destroy_delay_ticks", v_dest, (m_dest_secs * 20.0) if m_dest_secs is not None else None, gp_rel)
    check_num("3_INPUT", "sprint", "SPRINT_WINDOW_TICKS", v_sprint_win, _extract_rust_num(gp_text, "SPRINT_WINDOW_TICKS"), gp_rel)
    check_num("3_INPUT", "sprint", "MIN_SPRINT_FOOD", v_min_food, _extract_rust_num(gp_text, "MIN_SPRINT_FOOD"), gp_rel)
    check_num("3_INPUT", "combat", "BARE_HAND_ATTACK_SPEED", v_attack_speed, _extract_rust_num(gp_text, "BARE_HAND_ATTACK_SPEED"), gp_rel)

    # Interaction ranges in core/src/attributes.rs (which client-gpu/src/live_session/hud.rs reads)
    m_br = _extract_java_num(attr_text, r'"minecraft:player\.block_interaction_range",\s*protocol_id:\s*\d+,\s*default_value:\s*([\d.]+)')
    m_er = _extract_java_num(attr_text, r'"minecraft:player\.entity_interaction_range",\s*protocol_id:\s*\d+,\s*default_value:\s*([\d.]+)')
    check_num("3_INPUT", "reach", "block_interaction_range", v_block_reach, m_br, attr_rel)
    check_num("3_INPUT", "reach", "entity_interaction_range", v_entity_reach, m_er, attr_rel)

    # Check if client-gpu sends attack / movement / sprint-start in sync with Vanilla
    # Specifically check if `LocalPlayer.aiStep` sprint cancel on minor horizontal collision is handled
    checks_total += 1
    if "minor_horizontal_collision" not in gp_text:
        findings.append(Finding("3_INPUT", "sprint", "minor_horizontal_collision_preserve_sprint", True, False, gp_rel))

    # Check if `RightClickDelay` resets on button release (Vanilla Minecraft.java: if (!keyUse.isDown()) rightClickDelay = 0 — wait: let's check Vanilla!)
    # Check Vanilla Minecraft.handleKeybinds() for rightClickDelay behavior!
    m_v_rcd_rel = re.search(r"keyUse\.isDown\(\).*?rightClickDelay", mc_java, re.S)
    # In Vanilla Minecraft.tick(): rightClickDelay decrements once per tick regardless of press, AND startUseItem sets it to 4 ONLY when called.
    # Wait: on a fresh press (`while (options.keyUse.consumeClick()) startUseItem()`), Vanilla does NOT check `rightClickDelay == 0`!
    # Check whether Megu's fresh press checks `rightClickDelay` or fires immediately (it calls start_use_item() immediately - good!).
    # Wait: what about held right-click timing? In Megu `window/input.rs`:
    # Let's check if `use_repeat_accum` ticks on 20Hz or wall clock!
    checks_total += 1
    if "self.right_click_delay.tick()" not in inp_text:
        findings.append(Finding("3_INPUT", "cooldown", "right_click_delay_20hz_tick", True, False, inp_rel))

    # ------------------------------------------------------------------
    # Cat 4: Client Prediction vs Server Anticheat Envelope Simulation
    # ------------------------------------------------------------------
    ac_sprint_jump = _extract_rust_num(ac_text, "SPRINT_JUMP")
    ac_slack_mul = _extract_rust_num(ac_text, "SLACK_MUL")
    ac_slack_add = _extract_rust_num(ac_text, "SLACK_ADD")
    ac_ice_mul = _extract_rust_num(ac_text, "ICE_MUL")
    ac_def_speed = _extract_rust_num(ac_text, "DEFAULT_MOVEMENT_SPEED")
    ac_def_jump = _extract_rust_num(ac_text, "DEFAULT_JUMP_STRENGTH")

    check_num("4_ANTICHEAT", "defaults", "DEFAULT_MOVEMENT_SPEED", v_base_speed, ac_def_speed, ac_rel)
    check_num("4_ANTICHEAT", "defaults", "DEFAULT_JUMP_STRENGTH", v_jump, ac_def_jump, ac_rel)

    # Simulate exact Vanilla 1.21.1 movement against server-net/src/anticheat.rs token-bucket (`AcMoveState::evaluate`)
    # Extract MovementCheck default AcPolicy (slack, burst_ticks) scoped to `impl AcCheck for MovementCheck`
    m_pol = re.search(r"impl AcCheck for MovementCheck\s*\{.*?AcPreset::Standard\s*=>\s*ac_pol\(([\d.]+),\s*([\d.]+),", ac_text, re.S)
    ac_pol_slack = float(m_pol.group(1)) if m_pol else 1.0
    ac_pol_burst = float(m_pol.group(2)) if m_pol else 40.0

    if all(x is not None for x in (ac_sprint_jump, ac_slack_mul, ac_slack_add, ac_ice_mul)):
        def sim_vanilla_anticheat(
            friction: float,
            speed_mult: float,
            jumping: bool,
            ceiling_headhitter: bool,
            ac_rate_h: float,
            ticks: int = 200,
        ) -> tuple[float, float, float]:
            """Simulate Vanilla 1.21.1 LivingEntity.travel sprint/jump motion and feed each tick's dx into AcMoveState.

            Vanilla LivingEntity.aiStep -> jumpFromGround() (if onGround && noJumpDelay==0)
            -> travel(): uses `onGround` at start of tick for friction drag `f = onGround ? blockFric * 0.91 : 0.91`,
            adds `moveRelative(getFrictionInfluencedSpeed(blockFric), input)`, calls `move()`, then multiplies vx *= f.
            """
            attr_speed = 0.1 * 1.3 * speed_mult
            vx = 0.0
            vy = 0.0
            y = 0.0
            on_ground = True
            no_jump_delay = 0
            rate = ac_rate_h * ac_pol_slack
            cap = rate * ac_pol_burst
            credit = cap
            total_dx = 0.0
            max_dx = 0.0
            max_excess = 0.0
            for _ in range(ticks):
                if no_jump_delay > 0:
                    no_jump_delay -= 1
                started_on_ground = on_ground
                if jumping and on_ground and no_jump_delay == 0:
                    vy = 0.42
                    vx += 0.2
                    no_jump_delay = 10
                if started_on_ground:
                    accel = attr_speed * (0.21600002 / (friction ** 3))
                    vx += 0.98 * accel
                else:
                    vx += 0.98 * 0.025999999
                dx = abs(vx)
                total_dx += dx
                if dx > max_dx:
                    max_dx = dx
                # Advance token bucket by 1 tick
                credit = min(cap, credit + rate)
                excess = dx - credit
                if excess > max_excess:
                    max_excess = excess
                credit = max(-0.05, credit - dx)
                # Vertical move + collision
                if ceiling_headhitter and vy > 0.0:
                    # 2-block-high ceiling caps vertical ascent to 0.20 (hits ceiling on tick 1)
                    if y + vy > 0.2:
                        y = 0.2
                        vy = 0.0
                    else:
                        y += vy
                else:
                    y += vy
                if y <= 0.0:
                    y = 0.0
                    vy = 0.0
                    on_ground = True
                else:
                    on_ground = False
                # Vanilla LivingEntity.travel drag uses `started_on_ground`!
                vx *= (friction * 0.91) if started_on_ground else 0.91
                if not on_ground:
                    vy = (vy - 0.08) * 0.98
            return total_dx / ticks, max_dx, max_excess

        scenarios = [
            ("sprint_jump_normal", 0.6, 1.0, True, False, ac_sprint_jump * 1.0 * ac_slack_mul + ac_slack_add),
            ("sprint_jump_headhitter_2high", 0.6, 1.0, True, True, ac_sprint_jump * 1.0 * ac_slack_mul + ac_slack_add),
            ("sprint_jump_speed2", 0.6, 1.4, True, False, ac_sprint_jump * 1.4 * ac_slack_mul + ac_slack_add),
            ("sprint_jump_blue_ice", 0.989, 1.0, True, False, (ac_sprint_jump * 1.0 * ac_slack_mul + ac_slack_add) * ac_ice_mul),
            ("sprint_jump_blue_ice_headhitter", 0.989, 1.0, True, True, (ac_sprint_jump * 1.0 * ac_slack_mul + ac_slack_add) * ac_ice_mul),
        ]
        for sname, fric, smul, jmp, ceil, ac_h in scenarios:
            avg_dx, max_dx, max_exc = sim_vanilla_anticheat(fric, smul, jmp, ceil, ac_h)
            checks_total += 1
            if max_exc > 0.05:
                findings.append(
                    Finding(
                        "4_ANTICHEAT",
                        "envelope",
                        f"{sname} (avg_dx vs rate)",
                        f"avg={avg_dx:.3f}, max={max_dx:.3f}",
                        f"rate={ac_h * ac_pol_slack:.3f}, excess={max_exc:.3f}",
                        f"{ac_rel}:{_find_line(ac_text, 'const SPRINT_JUMP')}",
                        note="Legit Vanilla movement drains AcMoveState token bucket -> false rubberband!",
                    )
                )

        # Scenario 4: Check whether server-net/src/anticheat.rs honors Elytra/Firework boost velocity (~1.67 blocks/tick)
        checks_total += 1
        m_elytra = re.search(r"elytra|gliding|ELYTRA", ac_text)
        if not m_elytra:
            findings.append(
                Finding(
                    "4_ANTICHEAT",
                    "envelope",
                    "elytra_gliding_allowance",
                    True,
                    False,
                    ac_rel,
                    severity="WARN",
                    note="anticheat.rs has no explicit elytra gliding velocity allowance",
                )
            )

        # Scenario 5: Check whether client-side jump boost vertical velocity matches anticheat vertical allowance
        # Vanilla Jump Boost II: 0.42 + 0.1 * 2 = 0.62 blocks/tick upward
        checks_total += 1
        v_jb2_up = 0.42 + 0.2
        m_up = re.search(r"jump_strength|jump_boost", ac_text)
        if not m_up:
            findings.append(
                Finding(
                    "4_ANTICHEAT",
                    "envelope",
                    "jump_boost_vertical_allowance",
                    round(v_jb2_up, 3),
                    None,
                    ac_rel,
                    severity="WARN",
                    note="Verify Jump Boost II upward velocity (0.62) clears MovementCheck vertical limit",
                )
            )

    errors = [f for f in findings if f.severity == "ERROR"]
    warns = [f for f in findings if f.severity == "WARN"]
    return {
        "ok": len(errors) == 0,
        "checks_total": checks_total,
        "error_count": len(errors),
        "warn_count": len(warns),
        "findings": [asdict(f) for f in findings],
    }


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--strict", action="store_true", help="Exit 1 when any ERROR finding is present")
    args = ap.parse_args(argv)

    rep = run_xray()
    if args.json:
        print(json.dumps(rep, indent=2))
    else:
        print(
            f"=== FEEL PARITY X-RAY (Vanilla 1.21.1 .java vs Megu) | "
            f"checks={rep['checks_total']} errors={rep['error_count']} warns={rep['warn_count']} ==="
        )
        if not rep["findings"]:
            print("ALL CHECKS MATCH VANILLA 1.21.1")
        else:
            for f in rep["findings"]:
                note = f"  ({f['note']})" if f.get("note") else ""
                print(
                    f"  [{f['severity']}] {f['category']} | {f['area']}.{f['field']}: "
                    f"vanilla={f['vanilla']} vs megu={f['megu']}  @ {f['location']}{note}"
                )
    if args.strict and not rep["ok"]:
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
